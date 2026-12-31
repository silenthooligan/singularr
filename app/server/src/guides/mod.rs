//! The guide catalog: the files a guide publishes for Radarr and Sonarr, fetched whole, kept in
//! three tables and held in memory, read.
//!
//! One source is built: TRaSH Guides (`trash`). Its files come from GitHub at a commit, or
//! from a folder of the operator's in the same layout (`source`). A pass lists the source,
//! fetches the files it lacks, checks each against its git blob id and replaces the items of
//! the catalog in one transaction (`pass`). `singularr_core::guide` reads the files and answers
//! the pages. Nothing here changes a quality profile, a list or a naming convention.
//!
//! The download is on by default. The setting `jobs.guides.download` or
//! `SINGULARR_GUIDES_DOWNLOAD=off` turns it off. Nothing is sent while it is off or while the
//! sync is off (`SINGULARR_SYNC_ENABLED=false` reads no service). A folder is read either way.
//! One function says where the catalog of this process comes from ([`reads`]): the pass, the
//! routes and the allowlist go by the same configuration.

pub mod pass;
pub mod source;
pub mod store;

pub use pass::{GuideDeps, GuidesJob};

use crate::settings::Settings;
use singularr_core::guide::catalog::{Catalog, Entry};
use singularr_core::guide::layout::{Role, Wanted};
use singularr_core::guide::view::Tables;
use singularr_core::guide::{App, Kind, Problem};
use sqlx::PgPool;
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

/// The one source: its id and its name.
pub const SOURCE: &str = "trash";
pub const LABEL: &str = "TRaSH Guides";
/// The job's kind, the key of its schedule and the name the Jobs page lists it by.
pub const KIND: &str = "guides.sync";
pub const JOB: &str = "singularr:guides";
pub const PASS: &str = "guides";
/// The setting that downloads the catalog.
pub const DOWNLOAD: &str = "jobs.guides.download";
/// How often the job runs.
pub const EVERY: Duration = Duration::from_secs(24 * 3600);
/// How long after a start the job's first run comes.
pub const FIRST_WAIT: Duration = Duration::from_secs(90);

/// The version of the readers of `singularr_core::guide`: how a file is read and what files
/// of a listing are read. Add one whenever a reading changes: a key, a name, a reason, a kind
/// of file. A source's row records the version that wrote its items. A build of another
/// version reads the stored texts again at its start and takes its next pass in full, whatever
/// the source answers: no migration is written for a change of the readers.
pub const READERS: i32 = 1;

/// Where the catalog of this process comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reads<'a> {
    /// A folder of the operator's, read in place: nothing is sent.
    Folder(&'a str),
    /// GitHub.
    Download,
    /// Nothing is fetched: the download is off. The switch in Settings, the environment, or
    /// a setting of the catalog's place that does not hold.
    Off,
    /// Nothing is fetched: the sync is off.
    SyncOff,
}

impl Reads<'_> {
    /// The catalog is fetched: a folder is read or the download is on.
    pub fn fetches(self) -> bool {
        matches!(self, Reads::Folder(_) | Reads::Download)
    }
}

/// The place the catalog comes from, by the configuration and the owner's switch. The pass and
/// the routes ask here. The allowlist lists GitHub by the same configuration
/// (`GuidesConfig::may_download`).
pub fn reads(settings: &Settings) -> Reads<'_> {
    let config = settings.config();
    if let Some(folder) = config.guides.reads_folder() {
        return Reads::Folder(folder);
    }
    if !config.guides.may_download() || !settings.value(DOWNLOAD).as_bool().unwrap_or(true) {
        return Reads::Off;
    }
    if !config.sync.enabled {
        return Reads::SyncOff;
    }
    Reads::Download
}

/// The catalog a process holds: the items of one revision, read. Beside them the tables a page
/// asks for, computed once for that revision.
#[derive(Debug, Default)]
pub struct Held {
    pub catalog: Catalog,
    /// The rows of each table and the summary.
    pub tables: Tables,
    /// The revision the items are of. None before the first pass.
    pub revision: Option<String>,
    /// The address the revision's files are shown under, ending `/`. None for a folder and
    /// before the first pass.
    pub base: Option<String>,
}

impl Held {
    /// The catalog of a revision as a process holds it.
    pub fn of(catalog: Catalog, revision: Option<String>, base: Option<String>) -> Held {
        Held {
            tables: Tables::of(&catalog),
            catalog,
            revision,
            base,
        }
    }
}

/// The catalog in memory. A pass swaps it whole after its commit: a reader sees the items of
/// one revision.
#[derive(Clone, Default)]
pub struct Guides(Arc<RwLock<Arc<Held>>>);

impl Guides {
    pub fn current(&self) -> Arc<Held> {
        self.0
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn put(&self, held: Held) {
        *self.0.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(held);
    }
}

/// The repository of a source on GitHub: `TRaSH-Guides/Guides` of `TRaSH-Guides/Guides@master`.
/// None for a folder.
pub fn repository_of<'a>(kind: &str, location: &'a str) -> Option<&'a str> {
    (kind == "github")
        .then(|| location.split_once('@').map(|(repository, _)| repository))
        .flatten()
}

/// The address a revision's files are shown under on GitHub, ending `/`.
pub fn base_of(kind: &str, location: &str, revision: Option<&str>) -> Option<String> {
    let repository = repository_of(kind, location)?;
    revision.map(|revision| format!("https://github.com/{repository}/blob/{revision}/"))
}

/// The catalog as the tables hold it, read by this build: what a start puts in memory. Every
/// stored file is read again, without the network: the reading in memory is this build's
/// whatever build wrote the rows. An item of which no text is held stands as its row has it.
///
/// The rows' `key`, `name` and `problem` are the reading of the build that ran the pass. A
/// build whose readers are of another version ([`READERS`]) takes its next pass in full and
/// writes them again. Two files that carry one key under this build's reading are named in
/// the log: the first by path stands until that pass.
pub async fn load(pool: &PgPool) -> Result<Held, sqlx::Error> {
    let Some(source) = store::source(pool, SOURCE).await? else {
        return Ok(Held::default());
    };
    let entries = store::files(pool, SOURCE)
        .await?
        .iter()
        .filter_map(|file| {
            let kind = Kind::from_key(&file.kind)?;
            // `shared` is no manager: a description.
            let app = App::from_key(&file.app);
            match (&file.blob, &file.body) {
                (Some(blob), Some(body)) => Entry::read(
                    &Wanted {
                        app,
                        role: Role::Item(kind),
                        path: file.path.clone(),
                        blob: blob.clone(),
                        bytes: body.len() as u64,
                    },
                    body.as_bytes(),
                ),
                _ => Some(Entry::kept(
                    app,
                    kind,
                    &file.key,
                    &file.name,
                    &file.path,
                    Problem::new(file.problem.as_deref().unwrap_or("No text held")),
                )),
            }
        })
        .collect();
    let catalog = Catalog::build(entries);
    if source.revision.is_some() && source.readers != Some(READERS) {
        tracing::info!(
            wrote = ?source.readers,
            reads = READERS,
            "the guide catalog was written by other readers: its stored files are read again, its next pass is taken in full"
        );
    }
    for twice in catalog.twice() {
        tracing::warn!(
            key = %twice.key,
            kept = %twice.kept,
            other = %twice.other,
            "two stored files of the guide catalog carry one key under this build's reading"
        );
    }
    Ok(Held::of(
        catalog,
        source.revision.clone(),
        base_of(&source.kind, &source.location, source.revision.as_deref()),
    ))
}
