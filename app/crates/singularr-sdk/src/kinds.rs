//! The kinds of engine a connector fills, each a trait, with the items each hands over: a
//! manager (`LibraryEngine`), a download client, a request site, a media server, a play history
//! and a processing service. Every call an adapter makes goes through the way out (`crate::http`).

use crate::error::OutboundError;
use crate::http::SendCheck;
use crate::model::{ArrParse, DiscoverList, EngineRef, FileFacts, TitleFacts, TitleKind};
use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, Utc};
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EngineError {
    #[error(transparent)]
    Outbound(#[from] OutboundError),
    #[error("{engine} sent an answer that could not be read ({what}): {message}")]
    Decode {
        engine: String,
        what: &'static str,
        message: String,
    },
    /// A provider asked for a pause. Other lookups against it share this deadline.
    #[error("the provider limited requests for {seconds} seconds")]
    RateLimited { seconds: u32 },
    #[error("{engine} refused the sign-in: {message}")]
    Login { engine: String, message: String },
    /// An act was not sent: a read it needs first failed. Nothing of the act reached the service.
    #[error("the act was not sent to {engine}: {message}")]
    NotSent { engine: String, message: String },
}

impl EngineError {
    /// An act that ended in this error surely did not take place. The way out refused it, it
    /// reached nothing or the service said no ([`crate::error::ConnectorError::act_settled_no`]).
    /// A refused sign-in or a failed read comes before the act ([`EngineError::NotSent`]). Any
    /// other error may have come after the service took the act. An answer too large to read is
    /// one: it came after the call went out.
    pub fn act_settled_no(&self) -> bool {
        match self {
            EngineError::Outbound(OutboundError::TooLarge { .. }) => false,
            EngineError::Outbound(e) => e.taxonomy().act_settled_no(),
            EngineError::Login { .. }
            | EngineError::NotSent { .. }
            | EngineError::RateLimited { .. } => true,
            EngineError::Decode { .. } => false,
        }
    }
}

/// What `/system/status` says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineInfo {
    pub app: Option<String>,
    pub version: Option<String>,
}

/// One item of an arr's download queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueItem {
    pub queue_id: i64,
    /// The arr's id of the movie or series. `None`: the arr does not know what this
    /// download belongs to.
    pub engine_title_id: Option<i64>,
    pub title: String,
    /// The download client's id of the download, upper case: a torrent's hash, a usenet
    /// client's job id ([`ClientDownload::download_id`]).
    pub download_id: Option<String>,
    pub status: Option<String>,
    /// `downloading`, `importPending`, `importBlocked`, `failedPending`, ...
    pub tracked_state: Option<String>,
    /// `ok`, `warning` or `error`.
    pub tracked_status: Option<String>,
    pub messages: Vec<String>,
    /// The indexer the release came from, as the arr names it.
    pub indexer: Option<String>,
}

/// One page of an arr's grab history, newest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrabPage {
    /// Download ids (torrent hashes, usenet job ids), upper case.
    pub download_ids: Vec<String>,
    /// The ids of the page's history records, as the arr numbers them.
    pub record_ids: Vec<i64>,
    pub records: usize,
    pub total_records: i64,
}

/// What a manager said of one file's custom formats (Radarr's `/moviefile`), kept between titles
/// reads: the facts of the file it was said about (`key`), the formats and their score.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownFormats {
    /// Canonical flag names. An empty list is an explicit report of no flags.
    pub indexer_flags: Option<Vec<String>>,
    pub key: String,
    pub formats: Vec<String>,
    pub score: Option<i32>,
}

/// The custom formats Singularr keeps of one manager's files, by the manager's file id, with the
/// time every file was last asked about. A manager that reads them apart asks only about the
/// files the book does not know or whose facts changed ([`LibraryEngine::titles_with`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FormatBook {
    pub files: BTreeMap<i64, KnownFormats>,
    /// `None`: never.
    pub refreshed_at: Option<DateTime<Utc>>,
}

/// Which manager labels on a title came from complete, unambiguous records.
/// A missing entry means the adapter cannot attest to either field.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedLabels {
    pub profile: bool,
    pub tags: bool,
}

/// What one titles read changed in a [`FormatBook`]: the entries it wrote or replaced, the files
/// whose entries go, the new time of a read that asked about every file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FormatChanges {
    pub put: BTreeMap<i64, KnownFormats>,
    pub gone: Vec<i64>,
    pub refreshed_at: Option<DateTime<Utc>>,
}

/// An episode as a manager names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EpisodeRef {
    pub season: i32,
    pub number: i32,
    pub title: Option<String>,
}

/// One entry of a manager's calendar: an episode that airs, or one release of a movie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarEntry {
    /// The manager's id of the movie or the series.
    pub engine_title_id: i64,
    pub episode: Option<EpisodeRef>,
    /// Movies: `theaters`, `digital` or `physical`.
    pub release: Option<&'static str>,
    /// The day, as the manager gives it.
    pub date: NaiveDate,
    /// When an episode airs.
    pub airs_at: Option<DateTime<Utc>>,
    pub has_file: bool,
    pub monitored: bool,
}

/// One record of a manager's history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryEntry {
    pub download_id: Option<String>,
    pub release_guid: Option<String>,
    /// The manager's id of the record.
    pub id: i64,
    /// The manager's id of the movie or the series.
    pub engine_title_id: Option<i64>,
    pub episode: Option<EpisodeRef>,
    /// The event as the manager names it: `grabbed`, `downloadFolderImported`,
    /// `downloadFailed`, `movieFileDeleted`, `episodeFileDeleted`, ...
    pub event: String,
    pub at: DateTime<Utc>,
    /// The release name.
    pub source_title: Option<String>,
    /// The manager's quality name: `WEBDL-1080p`.
    pub quality: Option<String>,
    pub group: Option<String>,
    pub size: Option<i64>,
    pub indexer: Option<String>,
    /// Why: the reason a file was deleted (`Upgrade`), the message of a failed download.
    pub reason: Option<String>,
    /// Where an import put the file.
    pub imported_path: Option<String>,
    /// The manager's id of the file an import brought.
    pub file_id: Option<i64>,
    /// The name an imported file had in its download, without its folders.
    pub source_file: Option<String>,
}

/// One entry of a manager's wanted list: a monitored movie or episode it is missing, or
/// one it holds below the cutoff of its profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WantedEntry {
    /// The manager's id of the movie or the episode.
    pub id: i64,
    /// The manager's id of the movie or the series.
    pub engine_title_id: i64,
    pub episode: Option<EpisodeRef>,
    /// When the movie came out for a home library, or the episode aired.
    pub released: Option<DateTime<Utc>>,
    pub monitored: bool,
    /// The manager's quality name of the file held (below the cutoff).
    pub have: Option<String>,
    pub last_search: Option<DateTime<Utc>>,
}

/// The first entries of a wanted list, and how many there are in all.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WantedPage {
    pub entries: Vec<WantedEntry>,
    pub total: i64,
}

/// How a manager names files: its naming settings (`/config/naming`). The custom formats it
/// writes into names are asked apart ([`LibraryEngine::named_formats`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ArrNaming {
    /// Whether it renames files at all.
    pub rename: bool,
    pub movie_folder: Option<String>,
    pub movie_file: Option<String>,
    pub series_folder: Option<String>,
    pub season_folder: Option<String>,
    pub episode_file: Option<String>,
    /// Its colon replacement as it says it: `smart` (Radarr), `4` (Sonarr).
    pub colon: Option<String>,
    /// Whether it replaces the characters a file system refuses. `false`: it leaves them out,
    /// a colon too, whatever its colon replacement says.
    pub replace_illegal: Option<bool>,
}

/// What an interactive search is for: a movie, one episode, or one season of a series.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleaseScope {
    Movie { movie: i64 },
    Episode { episode: i64 },
    Season { series: i64, season: i32 },
}

/// One release a search found, with what the manager made of it: its reading, its custom
/// formats and score, and whether it would take it and why not.
#[derive(Debug, Clone, PartialEq)]
pub struct FoundRelease {
    /// Canonical flag names. An empty list is an explicit report of no flags.
    pub indexer_flags: Option<Vec<String>>,
    /// Native torrent identity when the indexer supplies it.
    pub info_hash: Option<String>,
    /// The indexer's id of the release: with `indexer_id`, what a grab names.
    pub guid: String,
    pub indexer_id: i64,
    pub indexer: Option<String>,
    /// The release name.
    pub name: String,
    /// `torrent` or `usenet`.
    pub protocol: Option<String>,
    /// The manager's quality name: `Bluray-1080p`.
    pub quality: Option<String>,
    pub size: Option<i64>,
    /// Days since it was posted.
    pub age_days: Option<i64>,
    pub published: Option<DateTime<Utc>>,
    pub seeders: Option<i64>,
    pub leechers: Option<i64>,
    pub grabs: Option<i64>,
    pub languages: Vec<String>,
    pub group: Option<String>,
    pub edition: Option<String>,
    /// A show's season and episodes as the manager mapped them.
    pub season: Option<i32>,
    pub episodes: Vec<i32>,
    pub full_season: bool,
    /// The manager's custom formats and their score.
    pub formats: Vec<String>,
    pub score: Option<i32>,
    /// The manager would take it.
    pub approved: bool,
    /// Why it would not, in the manager's words.
    pub rejections: Vec<String>,
    /// Only for now: a delay, a download client that is down.
    pub temporarily_rejected: bool,
}

/// A specific episode in the request's numbering and its provider identities.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EpisodeIdentity {
    /// The show's TMDB id.
    pub tmdb_id: i64,
    pub season: i32,
    pub episode: i32,
    pub tmdb_episode_id: Option<i64>,
    pub tvdb_episode_id: Option<i64>,
}

impl EpisodeIdentity {
    pub fn valid(self) -> bool {
        self.tmdb_id > 0
            && self.season >= 0
            && self.episode > 0
            && (self.tmdb_episode_id.is_some() || self.tvdb_episode_id.is_some())
            && self.tmdb_episode_id.is_none_or(|id| id > 0)
            && self.tvdb_episode_id.is_none_or(|id| id > 0)
    }
}

/// An episode as the manager numbers it, with its id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagerEpisode {
    pub id: i64,
    pub series_id: Option<i64>,
    pub tvdb_id: Option<i64>,
    pub season: i32,
    pub number: i32,
    pub has_file: bool,
    pub monitored: bool,
    /// The file that holds it, by the manager's id.
    pub file_id: Option<i64>,
}

/// Only the fields needed to compare a manager snapshot with local monitoring.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MovieWatch {
    pub id: i64,
    pub tmdb_id: Option<i64>,
    pub monitored: Option<bool>,
}
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EpisodeWatch {
    pub id: i64,
    pub series_id: i64,
    pub tvdb_id: Option<i64>,
    pub season_number: i32,
    pub episode_number: i32,
    pub monitored: bool,
}

/// The manager's queue entry of one download, as it answers now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueEntry {
    pub queue_id: i64,
    pub engine_title_id: Option<i64>,
    pub episode_id: Option<i64>,
    pub status: Option<String>,
    /// Upper case.
    pub download_id: String,
    /// The download id as the manager wrote it. The manager's own lookups (the manual
    /// import, the download a command names) match it exactly. Usenet ids are lower case.
    pub download_id_as_written: String,
    pub title: String,
    /// `torrent` or `usenet`.
    pub protocol: Option<String>,
    pub download_client: Option<String>,
    /// The download client moves a download to another category once it is imported, so
    /// its files stay where they are.
    pub post_import_category: bool,
    pub tracked_state: Option<String>,
    pub messages: Vec<String>,
}

/// One file a manual import offers for a download, with what the manager read of it. The
/// quality and the languages are kept as the manager wrote them and sent back unchanged.
#[derive(Debug, Clone, PartialEq)]
pub struct ImportFile {
    pub path: String,
    pub size: Option<i64>,
    /// The movie or the series the manager matched it to.
    pub title_id: Option<i64>,
    /// A show's episodes, by the manager's ids, and their season.
    pub episode_ids: Vec<i64>,
    pub season: Option<i32>,
    pub quality: Option<Value>,
    pub languages: Value,
    pub release_group: Option<String>,
    /// As the manager wrote it.
    pub download_id: Option<String>,
    pub indexer_flags: i64,
    /// Sonarr's word for what the release holds: `singleEpisode`, `seasonPack`.
    pub release_type: Option<String>,
    /// Why the manager would not import it, in its words.
    pub rejections: Vec<String>,
}

/// How a manual import puts files in the library.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportMode {
    /// The manager decides by what its download client allows.
    Auto,
    Move,
    /// A hardlink where the file system allows one, else a copy: the download keeps its
    /// files.
    Copy,
}

impl ImportMode {
    pub const ALL: [ImportMode; 3] = [ImportMode::Auto, ImportMode::Move, ImportMode::Copy];

    /// The managers' word.
    pub fn as_str(self) -> &'static str {
        match self {
            ImportMode::Auto => "auto",
            ImportMode::Move => "move",
            ImportMode::Copy => "copy",
        }
    }
}

/// A change asked of a manager (Radarr, Sonarr). Each is an act: `core::outbound` lets it
/// through only while the integration's access is `act`, and only in the one form its
/// adapter declares.
#[derive(Debug, Clone, PartialEq)]
pub enum ManagerAct {
    /// Grab a release a search found, by its guid and its indexer.
    Grab {
        guid: String,
        indexer_id: i64,
    },
    /// Search for these movies.
    SearchMovies {
        movies: Vec<i64>,
    },
    /// Search for these episodes, by the manager's ids.
    SearchEpisodes {
        episodes: Vec<i64>,
    },
    /// Search for one season of a series.
    SearchSeason {
        series: i64,
        season: i32,
    },
    /// Search for a whole series.
    SearchSeries {
        series: i64,
    },
    /// Import files of a download the manager refused, as they are.
    Import {
        files: Vec<ImportFile>,
        mode: ImportMode,
    },
    /// Take a download out of the queue and the download client, and with `blocklist` keep
    /// its release from being grabbed again.
    Remove {
        queue_id: i64,
        blocklist: bool,
    },
    /// Import one processed file into its title (the processing controller's hand-back): the
    /// manual import of one path with the title's ids, its quality, languages and release group,
    /// as the manager takes one file of a manual import (`file`), moved or copied.
    ImportFile {
        file: Value,
        mode: ImportMode,
    },
    /// Re-read exactly one library title after the dedicated writer placed its file.
    RescanMovie {
        movie: i64,
    },
    RescanSeries {
        series: i64,
    },
    /// Change a movie: its record as the manager holds it with the changes laid over it, and
    /// whether the manager moves its files to the record's path.
    Edit {
        movie: i64,
        record: Value,
        move_files: bool,
    },
}

impl ManagerAct {
    /// What it is, in the word of the adapter's actions.
    pub fn word(&self) -> &'static str {
        match self {
            ManagerAct::Grab { .. } => "grab",
            ManagerAct::SearchMovies { .. }
            | ManagerAct::SearchEpisodes { .. }
            | ManagerAct::SearchSeason { .. }
            | ManagerAct::SearchSeries { .. } => "search",
            ManagerAct::Import { .. } => "import",
            ManagerAct::Remove { .. } => "remove",
            ManagerAct::ImportFile { .. }
            | ManagerAct::RescanMovie { .. }
            | ManagerAct::RescanSeries { .. } => "import-file",
            ManagerAct::Edit { .. } => "edit",
        }
    }
}

/// How an act on a manager ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManagerActed {
    /// The manager took it; `command` is the id of the command it queued, when it queued
    /// one.
    Done { command: Option<i64> },
    /// The manager offers no such act.
    NotOffered,
    /// The manager said no, in its own words.
    Refused(String),
}

/// A command a manager queued (a search, an import), as it answers now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagerCommand {
    pub id: i64,
    /// `MoviesSearch`, `EpisodeSearch`, `ManualImport`.
    pub name: String,
    /// `queued`, `started`, `completed`, `failed`, `aborted`, `cancelled` or `orphaned`.
    pub status: String,
    /// The manager's message, when it gives one.
    pub message: Option<String>,
    /// What it was asked, as the manager keeps it: `{"movieIds": [500]}`.
    pub body: Value,
    /// When the manager queued it.
    pub queued: Option<DateTime<Utc>>,
}

impl ManagerCommand {
    /// It ran to its end.
    pub fn completed(&self) -> bool {
        self.status == "completed"
    }

    /// It waits to run or runs now.
    pub fn open(&self) -> bool {
        matches!(self.status.as_str(), "queued" | "started")
    }

    /// It ran and failed: a clear no, in the manager's message.
    pub fn failed(&self) -> bool {
        self.status == "failed"
    }
}

/// The exact settings a rule evaluated. File id zero means no file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportMovie {
    pub integration: String,
    pub movie_id: i64,
    pub tmdb_id: i64,
    pub file_id: i64,
    pub relative_path: Option<String>,
    pub monitored: bool,
    pub tags: Vec<i64>,
    pub profile_id: i64,
    pub root: String,
    pub path: String,
}

/// Evidence for a single Radarr import. Dates and sizes must still
/// match that manager's history and movie file at submission time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportEvidence {
    pub before: ImportMovie,
    /// Persist this operation start before sending. Reuse it during recovery.
    pub started: DateTime<Utc>,
    pub bytes: i64,
    pub added: DateTime<Utc>,
    pub import_id: i64,
    pub imported: DateTime<Utc>,
    pub grab_id: i64,
    pub grabbed: DateTime<Utc>,
    pub download_id: String,
}

/// These are separate operations with independent permissions and
/// receipts. A missing answer must be resolved with a read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportRecovery {
    Recycle,
    MarkFailed(RecoveryReceipt),
}

/// Exact history record observed after a submission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecoveryReceipt {
    pub id: i64,
    pub at: DateTime<Utc>,
}

/// A tag change names the precise additions and removals. Monitoring can only be enabled.
/// A folder change keeps the name and uses a configured root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportEdit {
    Monitor,
    AddTags(Vec<(i64, String)>),
    /// Remove only explicit mapped labels and apply any additions in the same update.
    ChangeTags {
        add: Vec<(i64, String)>,
        remove: Vec<(i64, String)>,
    },
    Folder {
        root: String,
        profile: Option<(i64, String)>,
    },
}

/// Storage facts reported by a connector in its own filesystem namespace.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ReportedFolder {
    pub path: Option<String>,
    pub accessible: Option<bool>,
    pub available_bytes: Option<u64>,
}

/// A manager's configured translation for paths supplied by one download host.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadPathMapping {
    pub host: String,
    pub remote_path: String,
    pub local_path: String,
}

/// A title a manager's import lists never add.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Excluded {
    pub tmdb: Option<i64>,
    pub tvdb: Option<i64>,
    pub title: String,
    pub year: Option<i32>,
}

/// A companion file reported by a catalog connector, relative to the title folder.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct CompanionFile {
    pub relative_path: String,
    pub kind: String,
    pub extension: Option<String>,
    pub languages: Vec<String>,
}

/// A manager (Radarr, Sonarr): titles, files, queue, grab history, its own parser for the
/// shadow comparison; its interactive search, its manual import offer; and the acts its
/// adapter declares ([`LibraryEngine::act`]), which pass only with write access.
#[async_trait]
pub trait LibraryEngine: Send + Sync {
    /// Separate subtitles, metadata and other files. None means this connector has no inventory.
    async fn companion_files(
        &self,
        _title: i64,
    ) -> Result<Option<Vec<CompanionFile>>, EngineError> {
        Ok(None)
    }
    /// Configured roots, with access and free space as seen by the manager.
    async fn storage_roots(&self) -> Result<Vec<ReportedFolder>, EngineError> {
        Ok(Vec::new())
    }
    /// Configured remote-to-local translations. These do not attest that the files match.
    async fn download_path_mappings(&self) -> Result<Vec<DownloadPathMapping>, EngineError> {
        Ok(Vec::new())
    }
    /// The titles its import lists never add.
    async fn exclusions(&self) -> Result<Vec<Excluded>, EngineError> {
        Ok(Vec::new())
    }
    fn engine(&self) -> &EngineRef;
    async fn status(&self) -> Result<EngineInfo, EngineError>;
    /// Every title, with tags and profiles resolved to names and the lane mapped.
    /// Movies carry their file; shows do not (see [`LibraryEngine::files`]).
    async fn titles(&self) -> Result<Vec<TitleFacts>, EngineError>;
    /// [`LibraryEngine::titles`] with the formats Singularr keeps of the manager's files (`book`).
    /// A manager that reads its files' custom formats apart asks only about the files the book
    /// does not know or whose facts changed. It returns what changed in the book. The default
    /// reads the titles and changes nothing.
    async fn titles_with(
        &self,
        _book: &FormatBook,
    ) -> Result<(Vec<TitleFacts>, FormatChanges), EngineError> {
        Ok((self.titles().await?, FormatChanges::default()))
    }
    /// Read the same titles, optionally keeping which labels were resolved on
    /// each engine title id. No additional manager reads are required.
    async fn titles_with_labels(
        &self,
        book: &FormatBook,
        _labels: Option<&mut BTreeMap<i64, ResolvedLabels>>,
    ) -> Result<(Vec<TitleFacts>, FormatChanges), EngineError> {
        self.titles_with(book).await
    }
    /// The files of one title. Used for shows.
    async fn files(&self, engine_title_id: i64) -> Result<Vec<FileFacts>, EngineError>;
    async fn queue(&self) -> Result<Vec<QueueItem>, EngineError>;
    async fn grabs(&self, page: u32, page_size: u32) -> Result<GrabPage, EngineError>;
    /// Ask the arr to parse a release name.
    async fn parse(&self, name: &str) -> Result<ArrParse, EngineError>;
    /// The manager's calendar from `start` to `end`, both days included: its monitored
    /// titles' episodes and releases.
    async fn calendar(
        &self,
        start: NaiveDate,
        end: NaiveDate,
    ) -> Result<Vec<CalendarEntry>, EngineError>;
    /// The newest `limit` records of the manager's history, every kind of event, newest
    /// first.
    async fn history(&self, limit: u32) -> Result<Vec<HistoryEntry>, EngineError> {
        self.history_page(1, limit).await
    }
    /// One page of that history, counted from 1. A page with fewer records than asked for
    /// is the last.
    async fn history_page(&self, page: u32, size: u32) -> Result<Vec<HistoryEntry>, EngineError>;
    /// Acknowledgment alone cannot verify a change. Never repeat a
    /// submission to recover a lost response. Use import_edit_confirmed.
    async fn edit_import(
        &self,
        _before: &ImportMovie,
        _edit: &ImportEdit,
        _check: &dyn SendCheck,
    ) -> Result<ManagerActed, EngineError> {
        Ok(ManagerActed::NotOffered)
    }

    /// Re-read the same movie and compare the entire intended settings.
    async fn import_edit_confirmed(
        &self,
        _before: &ImportMovie,
        _edit: &ImportEdit,
    ) -> Result<bool, EngineError> {
        Ok(false)
    }

    /// First check the original media, rule approval and eligibility
    /// in the caller. Never treat a history match as proof of file contents.
    async fn recover_import(
        &self,
        _source: &ImportEvidence,
        _operation: ImportRecovery,
        _check: &dyn SendCheck,
    ) -> Result<ManagerActed, EngineError> {
        Ok(ManagerActed::NotOffered)
    }

    /// Evidence in the manager alone. File absence cannot establish
    /// physical recovery from a recycle bin.
    async fn import_recovery_confirmed(
        &self,
        _source: &ImportEvidence,
        _operation: ImportRecovery,
    ) -> Result<Option<RecoveryReceipt>, EngineError> {
        Ok(None)
    }

    /// Whether the movie manager reports a recycle bin location. A location
    /// is not evidence that a file can be moved there or recovered.
    async fn movie_recycle_bin(&self) -> Result<Option<bool>, EngineError> {
        Ok(None)
    }
    /// A complete first page for comparing movie imports. A display history
    /// may skip incomplete rows and cannot establish that a match is unique.
    async fn movie_import_history(
        &self,
        _limit: u32,
    ) -> Result<Option<Vec<HistoryEntry>>, EngineError> {
        Ok(None)
    }
    /// The manager's wanted list: monitored titles it is missing, or with `cutoff` the
    /// ones it holds below the cutoff of their profile. At most `limit` entries.
    async fn wanted(&self, cutoff: bool, limit: u32) -> Result<WantedPage, EngineError>;
    /// How the manager names files. None from an engine that has nothing to say.
    async fn naming(&self) -> Result<Option<ArrNaming>, EngineError> {
        Ok(None)
    }
    /// The custom formats the manager writes into file names (`/customformat`, those included
    /// when renaming). Asked apart from [`LibraryEngine::naming`]: a long list of formats does
    /// not hold the naming back. None from an engine that names no custom formats.
    async fn named_formats(&self) -> Result<Option<Vec<String>>, EngineError> {
        Ok(None)
    }
    /// An interactive search: every release the manager's indexers offer for the scope,
    /// with the manager's word on each. It asks every indexer and can take a minute, so it
    /// is asked on a person's click alone, never by a job. `None`: not offered.
    async fn releases(
        &self,
        _scope: ReleaseScope,
    ) -> Result<Option<Vec<FoundRelease>>, EngineError> {
        Ok(None)
    }
    /// A series' episodes with the manager's ids: one season's, or all.
    async fn episodes(
        &self,
        _series: i64,
        _season: Option<i32>,
    ) -> Result<Vec<ManagerEpisode>, EngineError> {
        Ok(Vec::new())
    }
    /// The queue entries of one download (a pack can be one per episode), read now. The
    /// id matches in any case.
    async fn queue_entries(&self, _download_id: &str) -> Result<Vec<QueueEntry>, EngineError> {
        Ok(Vec::new())
    }
    /// Live series ids matching this show's external TMDB identity.
    async fn series_for_tmdb(&self, _tmdb_id: i64) -> Result<Vec<i64>, EngineError> {
        Ok(Vec::new())
    }
    /// Queue rows with episode and as-written download identities for exact import preparation.
    async fn episode_queue(&self) -> Result<Vec<QueueEntry>, EngineError> {
        Ok(Vec::new())
    }
    /// The manager's imported history for this exact episode and queued download.
    async fn episode_import_history(
        &self,
        _episode_id: i64,
        _download_id: &str,
    ) -> Result<Vec<Value>, EngineError> {
        Ok(Vec::new())
    }
    /// What a manual import offers for one download: its files, each with the manager's
    /// reading and why it would not import it. The id goes as the manager wrote it.
    async fn import_offer(&self, _download_id: &str) -> Result<Vec<ImportFile>, EngineError> {
        Ok(Vec::new())
    }
    /// Manual import with contradictory native episode-number mappings marked unusable.
    async fn episode_import_offer(
        &self,
        download_id: &str,
        _episode: &ManagerEpisode,
    ) -> Result<Vec<ImportFile>, EngineError> {
        self.import_offer(download_id).await
    }
    /// Change something in the manager. This is an act: refused on the way out unless the
    /// integration's access is `act`.
    async fn act(&self, _act: &ManagerAct) -> Result<ManagerActed, EngineError> {
        Ok(ManagerActed::NotOffered)
    }
    /// A command the manager queued, read now: the read that confirms a search or an import.
    /// `None`: the manager knows no command of this id.
    async fn command(&self, _id: i64) -> Result<Option<ManagerCommand>, EngineError> {
        Ok(None)
    }
    /// The commands the manager keeps now, lately queued ones among them. Each says what it was
    /// asked. The read that finds a search sent without a clear answer.
    async fn commands(&self) -> Result<Vec<ManagerCommand>, EngineError> {
        Ok(Vec::new())
    }
    /// The newest `limit` grab records of the manager's history, newest first: the read that
    /// confirms a grab. Records of other kinds are left out.
    async fn grab_records(&self, _limit: u32) -> Result<Vec<HistoryEntry>, EngineError> {
        Ok(Vec::new())
    }
    /// The files a title holds now, read now: a movie's file, a series' episode files. The read
    /// that confirms an import.
    async fn title_files(&self, _engine_title_id: i64) -> Result<Vec<FileFacts>, EngineError> {
        Ok(Vec::new())
    }
    /// The file records of a title as the manager writes them, read now (`/moviefile?movieId=`,
    /// `/episodefile?seriesId=`): each with its path, size, names, quality, languages, custom
    /// formats and score. `None`: not offered.
    async fn file_records(&self, _engine_title_id: i64) -> Result<Option<Vec<Value>>, EngineError> {
        Ok(None)
    }
    /// The manager's parse of a name as it writes it (`/parse?title=`): the title it matched, its
    /// custom formats and score under that title's profile, its quality and languages. `None`: not
    /// offered.
    async fn parse_record(&self, _name: &str) -> Result<Option<Value>, EngineError> {
        Ok(None)
    }
    /// The quality profiles as the manager writes them (`/qualityprofile`). `None`: not offered.
    async fn profile_records(&self) -> Result<Option<Vec<Value>>, EngineError> {
        Ok(None)
    }
    /// Strict monitoring reads. Missing flags must remain unknown during transfer.
    async fn monitoring_movies(&self) -> Result<Option<Vec<MovieWatch>>, EngineError> {
        Ok(None)
    }
    async fn monitoring_episodes(
        &self,
        _series: i64,
    ) -> Result<Option<Vec<EpisodeWatch>>, EngineError> {
        Ok(None)
    }
    /// The current catalog record for this movie or series, including its library directory.
    async fn title_record(&self, title: i64) -> Result<Option<Value>, EngineError> {
        self.movie_record(title).await
    }
    /// One movie's record as the manager writes it (`/movie/{id}`). `None`: not offered, or no
    /// such movie.
    async fn movie_record(&self, _movie: i64) -> Result<Option<Value>, EngineError> {
        Ok(None)
    }
}

/// How a download travels: a torrent from its peers, or a usenet download from news
/// servers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    Torrent,
    Usenet,
}

impl Protocol {
    /// The managers' word. A release and a queue entry carry it too.
    pub fn as_str(self) -> &'static str {
        match self {
            Protocol::Torrent => "torrent",
            Protocol::Usenet => "usenet",
        }
    }
}

/// Where a download stands in its client, in the product's words. The client's own word
/// stays beside it ([`ClientDownload::state`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadStatus {
    /// It waits for its turn.
    Queued,
    Downloading,
    /// It wants data and none arrives.
    Stalled,
    Paused,
    /// The client checks the data it holds: a hash check, a par2 verify or repair.
    Checking,
    /// The client works on what it downloaded: unpacks, renames, moves it, or runs a
    /// script on it.
    Unpacking,
    /// Complete, and shared with peers.
    Seeding,
    /// Complete, with nothing left to do in the client.
    Completed,
    /// The client gave up on it, or reports an error with its files.
    Failed,
}

impl DownloadStatus {
    pub const ALL: [DownloadStatus; 9] = [
        DownloadStatus::Queued,
        DownloadStatus::Downloading,
        DownloadStatus::Stalled,
        DownloadStatus::Paused,
        DownloadStatus::Checking,
        DownloadStatus::Unpacking,
        DownloadStatus::Seeding,
        DownloadStatus::Completed,
        DownloadStatus::Failed,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            DownloadStatus::Queued => "queued",
            DownloadStatus::Downloading => "downloading",
            DownloadStatus::Stalled => "stalled",
            DownloadStatus::Paused => "paused",
            DownloadStatus::Checking => "checking",
            DownloadStatus::Unpacking => "unpacking",
            DownloadStatus::Seeding => "seeding",
            DownloadStatus::Completed => "completed",
            DownloadStatus::Failed => "failed",
        }
    }
}

/// One download as its client lists it: a torrent, or a usenet download. What only a
/// torrent has (seeds, peers, a ratio, time seeding) is absent, or 0, for a usenet one.
#[derive(Debug, Clone, PartialEq)]
pub struct ClientDownload {
    /// The client's own id of it, as the client writes it: a torrent's hash, SABnzbd's
    /// `nzo_id`, NZBGet's `NZBID`.
    pub id: String,
    /// The id a manager knows it by, upper case: what the manager's queue and grab history
    /// name as `downloadId`. A torrent's hash, SABnzbd's `nzo_id`, and for NZBGet the
    /// `drone` parameter a manager gives the downloads it grabs, else the `NZBID`.
    pub download_id: String,
    pub protocol: Protocol,
    pub name: String,
    /// The client's category or label.
    pub category: Option<String>,
    pub status: DownloadStatus,
    /// The client's own word for where it stands: `stalledDL`, `seed`, `Paused`,
    /// `PP_QUEUED`.
    pub state: String,
    /// 0 to 1.
    pub progress: f64,
    pub size_bytes: i64,
    /// The bytes of it the client holds, when it says.
    pub downloaded_bytes: Option<i64>,
    pub added_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    pub save_path: Option<String>,
    /// Where its content is: a torrent's root folder, or the file of a torrent of one file
    /// (qBittorrent's `content_path`); a usenet job's folder (SABnzbd's `storage`). Absent where
    /// the client does not say.
    pub content_path: Option<String>,
    /// Bytes per second down and up, and seconds left; absent when the client cannot tell.
    pub speed: Option<i32>,
    pub upload_speed: Option<i32>,
    pub eta: Option<i32>,
    /// Where it comes from as the client knows it: a torrent's tracker, by host.
    pub tracker: Option<String>,
    /// The seeds and peers a torrent is connected to, its share ratio, and how long it
    /// seeded.
    pub seeds: Option<i32>,
    pub peers: Option<i32>,
    pub ratio: Option<f64>,
    pub seeding_seconds: i64,
}

/// What a download client lists in one pass: its downloads, and the edge of the history it
/// is read over. A finished download that completed before `finished_since` is past that
/// edge. It is not listed. Its absence is no removal. A torrent client lists every
/// torrent it holds and has no edge.
#[derive(Debug, Clone, Default)]
pub struct ClientListing {
    pub downloads: Vec<ClientDownload>,
    pub finished_since: Option<DateTime<Utc>>,
}

impl From<Vec<ClientDownload>> for ClientListing {
    fn from(downloads: Vec<ClientDownload>) -> Self {
        ClientListing {
            downloads,
            finished_since: None,
        }
    }
}

/// A release given to a download client: its file, or the link the client fetches itself. The link
/// can carry an indexer's key: `Debug` leaves it out, and no adapter puts it in an error.
#[derive(Clone, PartialEq, Eq)]
pub struct AddRelease {
    /// An `http`, `https` or `magnet` address.
    pub url: String,
    /// The release's own file as Singularr fetched it, a torrent or an NZB: it is handed over in
    /// the link's place, so the client needs no way to the indexer. `None`: a magnet, or a link
    /// Singularr could not reach itself.
    pub file: Option<Vec<u8>>,
    /// The release's name. A usenet job is named by it.
    pub name: String,
    /// The category the client files it under. `None`: the client's default.
    pub category: Option<String>,
    /// The tags a torrent carries: `singularr`, and the mark of its grab, which alone names it.
    pub tags: Vec<String>,
    /// The grab's mark, `singularr-` and 16 hexadecimal digits: what names the download in its
    /// client, for a client that keeps such a word with it.
    pub mark: String,
    /// A torrent's info hash, upper case, when its magnet or its indexer names it: a torrent of
    /// that hash the client holds already is not added again.
    pub info_hash: Option<String>,
}

impl std::fmt::Debug for AddRelease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AddRelease")
            .field("name", &self.name)
            .field("category", &self.category)
            .field("tags", &self.tags)
            .field("info_hash", &self.info_hash)
            .field("file", &self.file.as_ref().map(Vec::len))
            .finish_non_exhaustive()
    }
}

/// What a download client answered when it was given a release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Added {
    /// It took it. `id`: the id its downloads list names the download by (SABnzbd's `nzo_id`, a
    /// torrent's hash), when the answer gives one.
    Taken { id: Option<String> },
    /// It holds the release already: nothing was sent.
    Already,
    /// It said no, in its own words: one line, no address.
    Refused(String),
    /// An answer that cannot tell whether it took it.
    Unclear,
}

/// What names a download a client was given, to find it again.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AddedLookup {
    /// The id the client returned for it.
    pub id: Option<String>,
    /// The mark a grab's download carries: it alone names the download in a client that keeps it.
    pub mark: Option<String>,
    /// A torrent's info hash, for a client that keeps no mark. The client did not hold a torrent
    /// of that hash right before the send ([`DownloadClient::add`]).
    pub hash: Option<String>,
    /// The exact name and category a usenet job was given, when the client returned no id.
    pub name: Option<String>,
    pub category: Option<String>,
    /// A job looked for by its name was added at or after this, by the client's clock: the
    /// send's start. An older job of that name is another's.
    pub after: Option<DateTime<Utc>>,
    /// The downloads other grabs name: a job looked for by its name is never one of these.
    pub taken: Vec<String>,
}

/// A download found again by what names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddedDownload {
    /// The id the downloads list names it by, upper case ([`ClientDownload::download_id`]).
    pub download_id: String,
    /// The client's own word for where it stands.
    pub state: String,
}

/// A download client: torrents (qBittorrent, Transmission, Deluge) or usenet downloads
/// (SABnzbd, NZBGet). It lists its downloads. Each adapter declares the calls it sends
/// ([`crate::http::Calls`]). Each declares the action `grab`: adding a release the client fetches
/// itself, passed only while that action's access is `act`. The torrent clients declare
/// `remove-download` too.
#[async_trait]
pub trait DownloadClient: Send + Sync {
    /// Whether the adapter adds releases ([`DownloadClient::add`]): it declares `grab`.
    fn adds(&self) -> bool {
        false
    }
    /// The client's own categories, by name. `None`: it does not list them.
    async fn categories(&self) -> Result<Option<Vec<String>>, EngineError> {
        Ok(None)
    }
    /// Whether the client makes a category it does not have when a release comes with one.
    fn makes_categories(&self) -> bool {
        false
    }
    /// Give the client a release to fetch: the `grab` act, sent once. `check` is asked once more
    /// right before the add goes out, after every wait: when it refuses, nothing is sent. An
    /// error is a no only for [`EngineError::act_settled_no`].
    async fn add(
        &self,
        _release: &AddRelease,
        _check: &dyn SendCheck,
    ) -> Result<Added, EngineError> {
        Err(EngineError::NotSent {
            engine: self.id().to_string(),
            message: "adding a release is not supported".to_string(),
        })
    }
    /// The downloads these releases became, each found by what names it, in the order asked:
    /// one read of the client for them all. `None` for one not seen now, which proves nothing.
    async fn added(
        &self,
        lookups: &[AddedLookup],
    ) -> Result<Vec<Option<AddedDownload>>, EngineError> {
        Ok(vec![None; lookups.len()])
    }
    /// Take a grab's mark off the client once a read named its download, sent once while
    /// `check` allows it. Nothing for a client without marks.
    async fn unmark(&self, _mark: &str, _check: &dyn SendCheck) -> Result<(), EngineError> {
        Ok(())
    }
    /// Whether the adapter takes a download out of its client ([`DownloadClient::remove`]).
    fn removes(&self) -> bool {
        false
    }
    /// Take one download out of the client, with the files it downloaded: the `remove-download`
    /// act, sent once while `check` allows it. `id` is the client's own ([`ClientDownload::id`]).
    async fn remove(&self, _id: &str, _check: &dyn SendCheck) -> Result<(), EngineError> {
        Err(EngineError::NotSent {
            engine: self.id().to_string(),
            message: "removing a download is not supported".to_string(),
        })
    }
    /// Whether the client reaches its network. `None`: it does not say.
    async fn connected(&self) -> Result<Option<bool>, EngineError> {
        Ok(None)
    }
    /// Default completed-download folder and space, where the service exposes them.
    async fn download_folder(&self) -> Result<ReportedFolder, EngineError> {
        Ok(ReportedFolder::default())
    }
    /// The integration id.
    fn id(&self) -> &str;
    /// The integration type: `qbittorrent`, `transmission`, `deluge`, `sabnzbd`, `nzbget`.
    fn kind(&self) -> &'static str;
    fn protocol(&self) -> Protocol;
    /// Every download it lists now: a torrent client's torrents; a usenet client's queue
    /// and the jobs of its history that finished in the last
    /// `HISTORY_DAYS` days (the app's `engines::clients`). The managers
    /// import from that history.
    async fn downloads(&self) -> Result<Vec<ClientDownload>, EngineError>;
    /// The same downloads with the edge of the history read. A torrent client has none.
    async fn listing(&self) -> Result<ClientListing, EngineError> {
        Ok(self.downloads().await?.into())
    }
}

/// One request on a Seerr site. The requester is a display name: the adapter never
/// reads an email address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiteRequest {
    pub seerr_id: i64,
    pub kind: TitleKind,
    pub is_4k: bool,
    /// Seerr's request status: 1 pending, 2 approved, 3 declined, 4 failed, 5 completed.
    pub request_status: i32,
    /// Seerr's media status for the request's tier (the 4K status for a 4K request):
    /// 1 unknown, 2 pending, 3 processing, 4 partially available, 5 available,
    /// 6 blocklisted, 7 deleted.
    pub media_status: i32,
    pub tmdb_id: Option<i64>,
    pub tvdb_id: Option<i64>,
    pub requested_by: String,
    /// Seerr's id of the requesting account.
    pub requested_by_id: Option<i64>,
    /// False when only an update time was available for ordinary sync.
    pub creation_reported: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: Option<DateTime<Utc>>,
    /// Seasons asked for, sorted. Empty for a movie.
    pub seasons: Vec<i32>,
}

/// One page of a site's request list, newest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiteRequestPage {
    pub requests: Vec<SiteRequest>,
    /// Results on the page that could not be read: no id, kind or date.
    pub unreadable: usize,
    /// The ids of the unreadable results that carry one: requests the site still holds.
    pub unreadable_ids: Vec<i64>,
    /// Requests on the site, over all pages. `None` when the page does not say: a listing
    /// without its total is never taken as complete.
    pub total: Option<i64>,
}

/// One account on a Seerr site, read only to know who may sign in to Singularr Requests and
/// which Seerr account a request goes out as. No address is read: the display name is the
/// first name without an `@`, as for requesters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiteUser {
    pub seerr_user_id: i64,
    pub display_name: String,
    /// The plex.tv account id of a Plex user.
    pub plex_id: Option<i64>,
    pub plex_username: Option<String>,
    /// Seerr's account type: 1 Plex, 2 local, 3 Jellyfin, 4 Emby.
    pub user_type: Option<i32>,
}

/// A rolling limit of a request site: at most `limit` in `days` days. Zero: no limit.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SiteQuota {
    pub limit: u32,
    pub days: u16,
}

/// What one account of a request site may do, in numbers alone: no name and no address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiteMember {
    pub seerr_user_id: i64,
    pub plex_id: Option<i64>,
    /// The site's own permission flags.
    pub permissions: u32,
    pub movie_limit: Option<u32>,
    pub movie_days: Option<u16>,
    pub tv_limit: Option<u32>,
    pub tv_days: Option<u16>,
    /// The account is told of its requests, or follows a watchlist, on the site.
    pub notifications: bool,
    pub watchlist: bool,
}

/// The rules a request site works by: what a new account gets and what each account has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiteHousehold {
    pub default_permissions: u32,
    pub movies: SiteQuota,
    pub shows: SiteQuota,
    pub members: Vec<SiteMember>,
}

/// One page of a site's accounts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiteUserPage {
    pub users: Vec<SiteUser>,
    /// Results on the page that could not be read (no id).
    pub unreadable: usize,
    /// Accounts on the site, over all pages. `None` when the page does not say.
    pub total: Option<i64>,
}

/// What a site's title lookup says a title is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiteMedia {
    pub title: String,
    pub year: Option<i32>,
    /// TMDB image paths, `/abc.jpg`.
    pub poster_path: Option<String>,
    pub backdrop_path: Option<String>,
    pub tvdb_id: Option<i64>,
}

/// Seerr's own request counts (`/request/count`).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct SiteRequestCount {
    pub total: i64,
    pub movie: Option<i64>,
    pub tv: Option<i64>,
    pub pending: Option<i64>,
    pub approved: Option<i64>,
    pub declined: Option<i64>,
    pub processing: Option<i64>,
    pub available: Option<i64>,
}

/// One title of a discover list.
#[derive(Debug, Clone, PartialEq)]
pub struct DiscoverEntry {
    pub kind: TitleKind,
    pub tmdb_id: i64,
    pub title: String,
    pub year: Option<i32>,
    pub overview: Option<String>,
    /// TMDB's vote average, 0 to 10.
    pub rating: Option<f64>,
    pub rating_votes: Option<i64>,
    pub poster_path: Option<String>,
    pub backdrop_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DiscoverPage {
    pub page: u32,
    pub total_pages: u32,
    pub total_results: i64,
    pub entries: Vec<DiscoverEntry>,
}

/// What the media server says it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerIdentity {
    pub name: String,
    /// The server's own identifier: the address of an item in the server's web app names
    /// it (Plex's machine identifier, the server id of Jellyfin and Emby).
    pub machine_id: Option<String>,
    pub version: Option<String>,
    pub platform: Option<String>,
    /// The server's owner has Plex Pass (editions in one item need it). False for every
    /// other server.
    pub plex_pass: bool,
}

/// One library section of the media server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerSection {
    pub key: String,
    /// `movie`, `show`, `music`, `homevideo` or `photo`; Plex says `artist` for music and
    /// marks personal media by its agent (`lifecycle::server::section_kind` reads both).
    pub kind: String,
    pub title: String,
    pub agent: Option<String>,
    /// The folders, as the server names them.
    pub locations: Vec<String>,
}

/// The ids of each provider a media server lists with two or more different values for one
/// item: Plex can merge two TMDB entries into one of its own. Such a provider has no single id
/// on the item; the catalog links the item only to a title whose id for that provider, if it has
/// one, is one of these.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListedIds {
    pub imdb: Vec<String>,
    pub tmdb: Vec<i64>,
    pub tvdb: Vec<i64>,
}

impl ListedIds {
    /// No provider was listed with two different ids.
    pub fn is_empty(&self) -> bool {
        self.imdb.is_empty() && self.tmdb.is_empty() && self.tvdb.is_empty()
    }
}

/// One movie or show of a section, with its provider ids and what the server knows of it.
#[derive(Debug, Clone, PartialEq)]
pub struct ServerItem {
    /// For movie inventory, every version supplied valid part identities.
    /// A known playable copy alone cannot prove another edition is missing.
    pub complete_versions: bool,
    pub rating_sources: Vec<crate::model::RatingSource>,
    pub rating_key: String,
    pub kind: String,
    pub title: String,
    pub year: Option<i32>,
    pub imdb: Option<String>,
    pub tmdb: Option<i64>,
    pub tvdb: Option<i64>,
    /// A provider listed with two or more different ids: its ids, and `None` above.
    pub listed: ListedIds,
    /// The critic rating, 0 to 10, and its source's image key
    /// (`rottentomatoes://image.rating.ripe`).
    pub critic_rating: Option<f64>,
    pub critic_image: Option<String>,
    pub audience_rating: Option<f64>,
    pub audience_image: Option<String>,
    pub content_rating: Option<String>,
    pub plays: i64,
    pub last_played: Option<DateTime<Utc>>,
    /// The edition title of a movie item (`Director's Cut`).
    pub edition: Option<String>,
    pub added: Option<DateTime<Utc>>,
    /// A show's episodes, and those watched.
    pub episodes: Option<i64>,
    pub watched_episodes: Option<i64>,
    pub thumb: Option<String>,
    /// A movie's files, as the listing names them: `None` when the adapter does not read them
    /// (and for a show, whose files are its episodes'), empty when the server lists none.
    pub files: Option<Vec<ServerFile>>,
}

/// Readable files and the shows for which every listed episode could be
/// associated with a part. The catalog still checks the reported episode
/// count before using this evidence to establish a missing episode.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EpisodeInventory {
    /// Every episode supplied valid part identities for every version.
    pub complete_versions: bool,
    pub files: Vec<ServerFile>,
    pub readable_shows: std::collections::HashSet<String>,
    /// The episodes of each show that have a file, by the show's key: for a server whose shows do
    /// not count them so themselves.
    pub episode_counts: Option<std::collections::HashMap<String, i64>>,
}

/// Only the subtitle facts needed by the library. Never retain the server's stream URL.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct SubtitleTrack {
    pub language: Option<String>,
    pub codec: Option<String>,
    /// None when the listing cannot distinguish a separate file from an embedded track.
    pub external: Option<bool>,
    pub forced: Option<bool>,
}

/// One file of a movie or of episodes, as a media server's listing names it (Plex's `Part` of a
/// `Media`): where it is, its size and what the server read of it. A file Plex lists under two
/// or more episodes is one file holding each of them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ServerFile {
    /// The server's id of the file: Plex's part id.
    pub id: i64,
    /// This part belongs to an identified version the server can open in full.
    pub readable: bool,
    /// The movie or the show the file belongs to, by the server's key.
    pub item_key: String,
    /// The season and the episodes an episode's file holds; none for a movie.
    pub season: Option<i32>,
    pub episodes: Vec<i32>,
    /// The path as the server sees it.
    pub path: String,
    pub size: Option<i64>,
    pub container: Option<String>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub video_codec: Option<String>,
    /// The audio codec and Plex's profile of it (`dca` with `ma` is DTS-HD Master Audio).
    pub audio_codec: Option<String>,
    pub audio_profile: Option<String>,
    pub audio_channels: Option<i32>,
    /// kbit/s.
    pub bitrate: Option<i64>,
    pub duration_ms: Option<i64>,
    pub frame_rate: Option<String>,
    /// The languages of the audio and subtitle streams, where the listing gives them.
    pub audio_languages: Vec<String>,
    /// The languages of the sound tracks that are no commentary or description, where Singularr read
    /// the file itself.
    pub main_audio_languages: Option<Vec<String>>,
    /// The codec of each audio track with its profile, commentary and the like aside; none: not read.
    pub main_audio: Option<Vec<(String, Option<String>)>>,
    /// A language may have a forced track that is not marked as one, where Singularr read the file
    /// itself.
    pub unmarked_forced: Option<bool>,
    /// The language of the audio track that plays by default, where Singularr read the file itself or
    /// the listing says it.
    pub default_audio_language: Option<String>,
    pub subtitle_languages: Vec<String>,
    pub subtitle_tracks: Option<Vec<SubtitleTrack>>,
    pub bit_depth: Option<i64>,
    /// The dynamic range in a manager's words (`DV HDR10`, `HDR10Plus`, `HLG`): empty for SDR,
    /// `None` when the server does not say.
    pub range: Option<String>,
    /// The channels as a layout (`5.1`).
    pub audio_layout: Option<String>,
    /// The edition title of the movie it belongs to (`Director's Cut`).
    pub edition: Option<String>,
    /// The title written inside the file, where Singularr read the file itself.
    pub title_tag: Option<String>,
    pub added: Option<DateTime<Utc>>,
    /// Where the listing leaves out the file's streams: what [`MediaServer::file_streams`] reads
    /// them by.
    pub streams_at: Option<StreamsAt>,
}

/// The server's own item of a file, and when the server last changed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamsAt {
    pub key: String,
    pub changed: Option<i64>,
}

/// What a file's streams say beyond a listing without them, as [`ServerFile`] has it.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct FileStreams {
    pub bit_depth: Option<i64>,
    pub range: Option<String>,
    pub audio_profile: Option<String>,
    pub audio_layout: Option<String>,
    pub audio_languages: Vec<String>,
    pub subtitle_languages: Vec<String>,
    pub subtitle_tracks: Option<Vec<SubtitleTrack>>,
}

impl ServerFile {
    /// Add what its streams say.
    pub fn read_streams(&mut self, s: &FileStreams) {
        self.bit_depth = s.bit_depth;
        self.range = s.range.clone();
        if s.audio_profile.is_some() {
            self.audio_profile = s.audio_profile.clone();
        }
        self.audio_layout = s.audio_layout.clone();
        self.audio_languages = s.audio_languages.clone();
        self.subtitle_languages = s.subtitle_languages.clone();
        self.subtitle_tracks = s.subtitle_tracks.clone();
    }
}

/// The most items one [`MediaServer::file_streams`] asks for.
pub const STREAM_ITEMS: usize = 50;

/// An audio layout as a manager counts channels (`5.1`), from a server's words: `5.1(side)`,
/// `stereo`, `mono`.
pub fn audio_layout(words: &str) -> Option<String> {
    let words = words.split('(').next().unwrap_or("").trim();
    match words.to_ascii_lowercase().as_str() {
        "mono" => Some("1.0".into()),
        "stereo" | "downmix" => Some("2.0".into()),
        w => {
            let (main, low) = w.split_once('.')?;
            let number = |n: &str| (n.len() == 1).then(|| n.parse::<u8>().ok()).flatten();
            number(main).zip(number(low)).map(|_| w.to_string())
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerArtist {
    pub rating_key: String,
    pub name: String,
    pub genres: Vec<String>,
    pub countries: Vec<String>,
    pub summary: Option<String>,
    /// The server's image path; the photo is served through Singularr.
    pub thumb: Option<String>,
    pub added: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerAlbum {
    pub rating_key: String,
    pub title: String,
    pub artist: Option<String>,
    pub artist_key: Option<String>,
    pub year: Option<i32>,
    pub released: Option<String>,
    pub genres: Vec<String>,
    /// The record label.
    pub label: Option<String>,
    pub added: Option<DateTime<Utc>>,
    pub thumb: Option<String>,
    pub plays: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerTrack {
    pub rating_key: String,
    pub album_key: String,
    pub number: Option<i32>,
    pub disc: Option<i32>,
    pub title: String,
    pub artist: Option<String>,
    pub duration_ms: Option<i64>,
    pub codec: Option<String>,
    /// kbit/s.
    pub bitrate: Option<i64>,
    pub channels: Option<i64>,
    pub container: Option<String>,
    pub size: Option<i64>,
    /// The file, as the server names it.
    pub file: Option<String>,
}

/// How a stream reaches its player: for the video and the audio, `direct play`,
/// `direct stream` (the container changes, nothing is encoded again) or `transcode`, and the
/// file next to what is sent: resolution, bitrate, codecs, audio channels and container.
/// Absent where the server does not say.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Delivery {
    pub video: Option<String>,
    pub audio: Option<String>,
    /// `4K`, `1080p`, `720p`, `SD`.
    pub source_resolution: Option<String>,
    /// kbit/s.
    pub source_bitrate: Option<i64>,
    pub stream_resolution: Option<String>,
    pub stream_bitrate: Option<i64>,
    /// The file's video and audio codecs (`hevc`, `eac3`), audio channels and container.
    pub source_video_codec: Option<String>,
    pub source_audio_codec: Option<String>,
    pub source_audio_channels: Option<i32>,
    pub source_container: Option<String>,
    /// What is sent: the same, after the server's transcode or change of container.
    pub stream_video_codec: Option<String>,
    pub stream_audio_codec: Option<String>,
    pub stream_audio_channels: Option<i32>,
    pub stream_container: Option<String>,
    /// Why the server transcodes, in its own words (`ContainerNotSupported`), where it says.
    pub transcode_reasons: Vec<String>,
}

/// Something playing now.
#[derive(Debug, Clone, PartialEq)]
pub struct ServerSession {
    /// The media server it plays on, by its integration id: its keys are that server's.
    /// The adapter sets it; a session read from an answer alone has none.
    pub server: String,
    /// `movie`, `episode`, `track`.
    pub kind: String,
    pub title: String,
    /// The show of an episode, and its season and episode numbers.
    pub show: Option<String>,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    /// The person watching, by their name on the server.
    pub person: Option<String>,
    pub player: Option<String>,
    /// `playing`, `paused`, `buffering`.
    pub state: Option<String>,
    /// 0 to 100.
    pub progress: Option<f64>,
    /// `direct play`, `direct stream` or `transcode`.
    pub decision: String,
    pub rating_key: Option<String>,
    /// An episode's show, by the server's key of the show.
    pub show_key: Option<String>,
    /// Album cover for a music session, scoped to this server.
    pub album_key: Option<String>,
    /// The server's id of the session, unique while it plays.
    pub session_id: Option<String>,
    /// The person's account on the server, by the server's id of it.
    pub account_id: Option<i64>,
    /// The section the item is in, by the server's key.
    pub library_key: Option<String>,
    pub year: Option<i32>,
    /// Where the player is in the item, and how long the item is, in milliseconds.
    pub offset_ms: Option<i64>,
    pub duration_ms: Option<i64>,
    /// The player's device, platform and app.
    pub device: Option<String>,
    pub platform: Option<String>,
    pub product: Option<String>,
    /// The app's version and the platform's.
    pub product_version: Option<String>,
    pub platform_version: Option<String>,
    /// The device's own id on the server: Plex's machine identifier, Jellyfin's device id.
    pub device_id: Option<String>,
    /// The player is on the server's own network.
    pub local: Option<bool>,
    /// The connection is encrypted.
    pub secure: Option<bool>,
    /// The server's vendor relays the connection (Plex).
    pub relayed: Option<bool>,
    /// The player's address as the server sees it.
    pub address: Option<String>,
    pub delivery: Delivery,
    /// What the stream takes, kbit/s.
    pub bandwidth: Option<i64>,
    /// The whole entry as the server gave it.
    pub raw: Value,
}

/// One entry of the media server's own history: an item it marked as played, with who and
/// on which device. It has no durations and nothing of the delivery.
#[derive(Debug, Clone, PartialEq)]
pub struct ServerPlay {
    /// The server's id of the entry.
    pub id: i64,
    pub rating_key: Option<String>,
    /// An episode's show, by the server's key of the show.
    pub show_key: Option<String>,
    /// `movie`, `episode`, `track`.
    pub kind: String,
    pub title: String,
    pub show: Option<String>,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub year: Option<i32>,
    pub library_key: Option<String>,
    /// When the server marked it as played.
    pub viewed_at: DateTime<Utc>,
    pub account_id: Option<i64>,
    pub device_id: Option<i64>,
    /// The entry as the server gave it.
    pub raw: Value,
}

/// One page of the media server's history, newest first.
#[derive(Debug, Clone, PartialEq)]
pub struct ServerPlayPage {
    pub plays: Vec<ServerPlay>,
    /// Entries the server sent, before those that could not be read were left out. Used for
    /// paging: a page that cannot be read is no end of the history.
    pub received: usize,
    /// Entries in the whole history.
    pub total: i64,
}

/// An account of the media server: the owner and the people it is shared with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerAccount {
    pub id: i64,
    pub name: Option<String>,
}

/// A device that has played from the media server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerDevice {
    pub id: i64,
    pub name: Option<String>,
    pub platform: Option<String>,
}

/// The resolution a picture of this height reads as: `4K`, `1080p`, `720p`, `SD`.
pub fn height_word(height: i64) -> Option<String> {
    let word = match height {
        h if h >= 1500 => "4K",
        h if h >= 900 => "1080p",
        h if h >= 650 => "720p",
        h if h > 0 => "SD",
        _ => return None,
    };
    Some(word.to_string())
}

/// What an item's own file is: resolution, bitrate, codecs, audio channels and container.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ItemMedia {
    pub resolution: Option<String>,
    /// kbit/s.
    pub bitrate: Option<i64>,
    pub video_codec: Option<String>,
    pub audio_codec: Option<String>,
    pub audio_channels: Option<i32>,
    pub container: Option<String>,
}

/// One item of a plain video library (a movie section without a metadata agent).
#[derive(Debug, Clone, PartialEq)]
pub struct ServerVideo {
    pub rating_key: String,
    pub title: String,
    pub year: Option<i32>,
    pub duration_ms: Option<i64>,
    /// `h264`, `hevc`, as the server names it.
    pub codec: Option<String>,
    pub height: Option<i64>,
    /// The file as the server names it.
    pub file: Option<String>,
    pub size: Option<i64>,
    pub added: Option<DateTime<Utc>>,
    pub thumb: Option<String>,
    pub plays: i64,
}

/// An image the server made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerImage {
    pub content_type: String,
    pub bytes: Vec<u8>,
}

/// Where an item of the media server opens in the server's own web app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemLink {
    /// The item as the server's web app names it: Plex's `/library/metadata/109882`, the
    /// item id of Jellyfin and Emby.
    pub key: String,
    pub url: String,
}

/// A media server (Plex, Jellyfin, Emby), read-only: what it is, its libraries and their
/// items with their provider ids and files, music, what is playing, its accounts, and
/// images resized by the server. Each server has an adapter of its own behind this port;
/// the passes, the pages and the plays read every server the same way. What only some
/// servers keep (a history of plays, the devices behind it) has a default of none.
#[async_trait]
pub trait MediaServer: Send + Sync {
    /// True only when the exact episode of the specified show has accessible media.
    async fn holds_episode(&self, _identity: EpisodeIdentity) -> Result<bool, EngineError> {
        Err(EngineError::Decode {
            engine: self.id().to_owned(),
            what: "episode availability",
            message: "This server does not offer an exact episode check.".into(),
        })
    }
    /// The integration id.
    fn id(&self) -> &str;
    /// The integration type: `plex`, `jellyfin`, `emby`.
    fn kind(&self) -> &'static str;
    async fn identity(&self) -> Result<ServerIdentity, EngineError>;
    async fn sections(&self) -> Result<Vec<ServerSection>, EngineError>;
    /// The movies or shows of a movie or show section.
    async fn items(&self, section: &ServerSection) -> Result<Vec<ServerItem>, EngineError>;
    /// The same for a section a library Singularr runs itself stands for: each movie with its
    /// files, which an adapter may leave out of [`MediaServer::items`].
    async fn library_items(&self, section: &ServerSection) -> Result<Vec<ServerItem>, EngineError> {
        self.items(section).await
    }
    /// The files of the episodes of a show section, each under its show's key, in one listing
    /// of the section's episodes. `None` for a server whose adapter does not read them.
    async fn episode_files(
        &self,
        _section: &ServerSection,
    ) -> Result<Option<Vec<ServerFile>>, EngineError> {
        Ok(None)
    }
    /// Adapters without episode coverage evidence still contribute their files.
    async fn episode_inventory(
        &self,
        section: &ServerSection,
    ) -> Result<Option<EpisodeInventory>, EngineError> {
        Ok(self
            .episode_files(section)
            .await?
            .map(|files| EpisodeInventory {
                files,
                ..EpisodeInventory::default()
            }))
    }
    /// The streams of the files of these items, at most [`STREAM_ITEMS`], by the file's id. For a
    /// server whose listings leave them out ([`ServerFile::streams_at`]).
    async fn file_streams(&self, _keys: &[String]) -> Result<Vec<(i64, FileStreams)>, EngineError> {
        Ok(Vec::new())
    }
    async fn artists(&self, section: &str) -> Result<Vec<ServerArtist>, EngineError>;
    async fn albums(&self, section: &str) -> Result<Vec<ServerAlbum>, EngineError>;
    async fn tracks(&self, section: &str) -> Result<Vec<ServerTrack>, EngineError>;
    async fn sessions(&self) -> Result<Vec<ServerSession>, EngineError>;
    /// The server keeps a history of plays that can be read ([`MediaServer::history`],
    /// with [`MediaServer::devices`] behind it). Plays are recorded from the sessions of
    /// every server, whether or not it keeps one.
    fn keeps_history(&self) -> bool {
        false
    }
    /// One page of the server's history of plays, newest first. Empty for a server that
    /// keeps none.
    async fn history(&self, _start: u32, _size: u32) -> Result<ServerPlayPage, EngineError> {
        Ok(ServerPlayPage {
            plays: Vec::new(),
            received: 0,
            total: 0,
        })
    }
    /// The server's accounts, by id and name.
    async fn accounts(&self) -> Result<Vec<ServerAccount>, EngineError>;
    /// The devices that have played from the server. Empty for a server whose history
    /// names none.
    async fn devices(&self) -> Result<Vec<ServerDevice>, EngineError> {
        Ok(Vec::new())
    }
    /// What an item's own file is: the source of a stream that is transcoded. `None` when
    /// the server has no such item.
    async fn item_media(&self, rating_key: &str) -> Result<Option<ItemMedia>, EngineError>;
    /// The items of a plain video library, with their files.
    async fn videos(&self, section: &str) -> Result<Vec<ServerVideo>, EngineError>;
    /// A verified raster poster for a server item. Unsupported media servers have no poster.
    async fn poster(
        &self,
        _rating_key: &str,
        _size: u32,
    ) -> Result<Option<ServerImage>, EngineError> {
        Ok(None)
    }

    /// An image of the server (`thumb` as an item names it), resized to `size` pixels.
    async fn photo(&self, thumb: &str, size: u32) -> Result<ServerImage, EngineError>;
    /// The image of an item by its key, as [`MediaServer::photo`] takes it. `None` for a
    /// key the server cannot have.
    fn item_thumb(&self, rating_key: &str) -> Option<String>;
    /// Where an item opens in the server's own web app; `machine_id` is the server's own
    /// identifier, when its identity named one. `None` when no address can be made.
    fn item_link(&self, machine_id: Option<&str>, rating_key: &str) -> Option<ItemLink>;
}

/// A person as a play history names them. `admin`: the media server's owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryUser {
    pub id: i64,
    pub name: Option<String>,
    pub admin: bool,
}

/// One play a play history kept: one sitting, from its start to its stop.
#[derive(Debug, Clone, PartialEq)]
pub struct HistoryPlay {
    /// The history's id of the play.
    pub id: i64,
    /// The first play of the viewing this one continues, by the history's id.
    pub reference_id: Option<i64>,
    pub user_id: Option<i64>,
    pub user: Option<String>,
    pub rating_key: Option<String>,
    pub show_key: Option<String>,
    /// `movie`, `episode`, `track`.
    pub kind: String,
    pub title: String,
    pub show: Option<String>,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub year: Option<i32>,
    pub started: DateTime<Utc>,
    pub stopped: Option<DateTime<Utc>>,
    /// Seconds it played, pauses left out, and seconds it was paused.
    pub played_secs: Option<i64>,
    pub paused_secs: Option<i64>,
    /// 0 to 100.
    pub percent: Option<f64>,
    pub player: Option<String>,
    pub platform: Option<String>,
    pub product: Option<String>,
    /// The device's own id on the media server.
    pub device_id: Option<String>,
    pub address: Option<String>,
    /// On the server's own network.
    pub local: Option<bool>,
    /// The connection was encrypted.
    pub secure: Option<bool>,
    /// The server's vendor relayed the connection.
    pub relayed: Option<bool>,
    /// `direct play`, `direct stream` or `transcode`.
    pub decision: Option<String>,
    /// The play as the history gave it.
    pub raw: Value,
}

/// One page of a play history, newest first.
#[derive(Debug, Clone, PartialEq)]
pub struct HistoryPage {
    pub plays: Vec<HistoryPlay>,
    /// Source rows received before incomplete records were discarded. Used for paging.
    pub received: usize,
    /// Plays the question matches, over every page.
    pub total: i64,
}

/// A history of the media server's plays that keeps more than the server does (Tautulli):
/// read-only, GET alone.
#[async_trait]
pub trait PlayHistory: Send + Sync {
    /// The integration id.
    fn id(&self) -> &str;
    async fn status(&self) -> Result<EngineInfo, EngineError>;
    /// The people it knows, with the owner marked.
    async fn users(&self) -> Result<Vec<HistoryUser>, EngineError>;
    /// One page of plays, newest first; with `after`, the plays that started on that day
    /// or later.
    async fn plays(
        &self,
        start: u32,
        length: u32,
        after: Option<NaiveDate>,
    ) -> Result<HistoryPage, EngineError>;
}

/// A standard request for one movie or a set of whole seasons.
/// A single episode cannot be converted to a season here.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SiteScope {
    Movie,
    Seasons(Vec<i32>),
}

/// The mapped account and exact title a request belongs to.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SiteSubmission {
    pub user_id: i64,
    pub tmdb_id: i64,
    pub scope: SiteScope,
}

/// The newest receipt, if any, for the selected account before a submit.
/// Store with the original intent before sending. Contains no account details
/// beyond the numeric requester already required for that submission.
#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SiteRequestView {
    pub integration: String,
    pub site: String,
    pub endpoint: String,
    pub request: SiteSubmission,
    pub total: u32,
    pub newest: Option<(i64, DateTime<Utc>)>,
    pub observed_at: DateTime<Utc>,
}

/// The verified request status and any distinct decisions for its seasons.
/// A missing season decision cannot be inferred from the overall status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiteReceipt {
    pub request_status: i32,
    pub season_statuses: BTreeMap<i32, Option<i32>>,
}

/// A request site. A submission returns a number for later verification.
/// A read of that number must confirm the selected scope and account.
#[async_trait]
pub trait RequestSite: Send + Sync {
    /// The integration id.
    fn id(&self) -> &str;
    /// The media server the requests are for (`plex`): a request's `site`.
    fn site(&self) -> &str;
    async fn status(&self) -> Result<EngineInfo, EngineError>;
    async fn count(&self) -> Result<SiteRequestCount, EngineError>;
    /// The configured submission endpoint, without its raw address.
    fn request_endpoint(&self) -> Option<String> {
        None
    }

    /// Require direct evidence from this endpoint before relying on a local mapping.
    async fn requester_matches(&self, _user: i64, _plex: i64) -> bool {
        false
    }

    /// Capture the requester's latest receipt before a submission.
    async fn request_view(
        &self,
        _request: &SiteSubmission,
    ) -> Result<SiteRequestView, EngineError> {
        Err(EngineError::NotSent {
            engine: self.id().to_string(),
            message: "This site cannot check earlier requests.".into(),
        })
    }

    /// Recover an exact new request without submitting. This establishes
    /// that the request exists, not which client created it.
    async fn recover_request(
        &self,
        _request: &SiteSubmission,
        _before: &SiteRequestView,
        _started: DateTime<Utc>,
    ) -> Result<Option<(i64, SiteReceipt)>, EngineError> {
        Err(EngineError::NotSent {
            engine: self.id().to_string(),
            message: "This site cannot check interrupted requests.".into(),
        })
    }

    /// Send at most once. A receipt number alone does not confirm the request.
    async fn submit_request(
        &self,
        _request: &SiteSubmission,
        _check: &dyn SendCheck,
    ) -> Result<i64, EngineError> {
        Err(EngineError::NotSent {
            engine: self.id().to_string(),
            message: "This site cannot submit requests.".into(),
        })
    }
    /// Read a receipt without resubmitting. Only return the status of an
    /// exact match to the request, including the requesting account.
    async fn request_status(
        &self,
        _id: i64,
        _request: &SiteSubmission,
    ) -> Result<SiteReceipt, EngineError> {
        Err(EngineError::NotSent {
            engine: self.id().to_string(),
            message: "This site cannot verify requests.".into(),
        })
    }
    /// One page of every request, newest first.
    async fn requests(&self, take: u32, skip: u32) -> Result<SiteRequestPage, EngineError>;
    /// One page of the site's accounts, oldest first.
    async fn users(&self, take: u32, skip: u32) -> Result<SiteUserPage, EngineError>;
    /// Who may ask there, turned off and on again. None: this site has no such switch.
    fn pausable(&self) -> Option<&dyn crate::upkeep::Pausable> {
        None
    }
    /// The rules of the site and of every account, for taking its job over. All or nothing: an
    /// account that could not be read fails the read, so nobody is left out unseen.
    async fn household(&self) -> Result<SiteHousehold, EngineError> {
        Err(EngineError::NotSent {
            engine: self.id().to_string(),
            message: "This site cannot say what its accounts may do.".into(),
        })
    }
    /// `None` when the site does not know the title.
    async fn media(&self, kind: TitleKind, tmdb_id: i64) -> Result<Option<SiteMedia>, EngineError>;
    async fn discover(&self, list: DiscoverList, page: u32) -> Result<DiscoverPage, EngineError>;
    /// Native source-labelled ratings when the site supports an enrichment read.
    fn supports_ratings(&self) -> bool {
        false
    }
    /// Mark each outbound ratings read with `CallKind::Ratings` so a provider
    /// outage leaves the site's request and account reads available.
    async fn ratings(
        &self,
        _kind: TitleKind,
        _tmdb_id: i64,
    ) -> Result<Vec<crate::model::RatingSource>, EngineError> {
        Ok(Vec::new())
    }
}

/// How many workers of each kind: a node's limits, or the lengths of its queues.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WorkerCounts {
    pub transcode_gpu: i64,
    pub transcode_cpu: i64,
    pub health_gpu: i64,
    pub health_cpu: i64,
}

/// One node of a worker service: a machine that runs its workers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessorNode {
    pub id: String,
    pub name: String,
    pub paused: bool,
    /// Workers busy now.
    pub busy: i64,
    pub limits: WorkerCounts,
    pub queue: WorkerCounts,
}

/// What a processing service says about itself.
#[derive(Debug, Clone, PartialEq)]
pub struct ProcessorStatus {
    pub version: Option<String>,
    /// One line about its state, in its adapter's words.
    pub detail: String,
    /// A bridge's own facts, as a small JSON object.
    pub facts: Option<serde_json::Value>,
    /// A worker service's nodes.
    pub nodes: Option<Vec<ProcessorNode>>,
}

/// A file a job names: where it is and, when the service says, its size in bytes.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ProcessorFile {
    pub path: String,
    pub size: Option<i64>,
}

/// A file an imported result replaced.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProcessorReplaced {
    pub path: String,
    #[serde(default)]
    pub size: Option<i64>,
    /// Whether the replaced file was still on disk when the service looked.
    #[serde(default)]
    pub still_there: Option<bool>,
}

/// One event of a job, in the service's words.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProcessorEvent {
    pub at: DateTime<Utc>,
    pub event: String,
    #[serde(default)]
    pub actor: Option<String>,
    /// The first of the service's note, reason, error or detail that is set.
    #[serde(default)]
    pub note: Option<String>,
}

/// One job of a processing service's own history, with its state in the product's words:
/// `staged` (waiting for a worker), `verifying` (the output is being checked), `imported`,
/// `failed`, `refused`, `pruned`, `superseded`.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ProcessorRun {
    /// The service's own id of the job.
    pub job_id: String,
    /// The flow, by the service's id of it.
    pub flow: String,
    /// What started it, as the service words it.
    pub trigger: String,
    pub state: String,
    pub created: DateTime<Utc>,
    pub updated: Option<DateTime<Utc>>,
    /// When it closed. `None` while it is open.
    pub finished: Option<DateTime<Utc>>,
    /// Where the file waits for a worker.
    pub queue_path: Option<String>,
    pub source: Option<ProcessorFile>,
    /// What the worker made, before it is imported.
    pub output: Option<ProcessorFile>,
    /// The imported file.
    pub result: Option<ProcessorFile>,
    /// The manager's id of the imported file, when the service names it.
    pub manager_file_id: Option<i64>,
    pub replaced: Vec<ProcessorReplaced>,
    /// Why it was refused or failed, in the service's words.
    pub detail: Option<String>,
    pub events: Vec<ProcessorEvent>,
    /// The job exactly as the service gave it.
    pub raw: serde_json::Value,
}

/// Something a worker is on now. Every field is as the service reports it and absent when
/// it does not.
#[derive(Debug, Clone, PartialEq)]
pub struct ProcessorWorker {
    /// The worker's own id, by which the service is asked to cancel what it is on.
    pub id: Option<String>,
    /// The node it runs on, by the service's id of the node.
    pub node_id: Option<String>,
    /// The node it runs on, by name.
    pub node: Option<String>,
    /// The path it works on.
    pub file: Option<String>,
    /// 0 to 100.
    pub percent: Option<f64>,
    pub fps: Option<f64>,
    /// The time left, as the service writes it.
    pub eta: Option<String>,
    pub status: Option<String>,
    /// The kind of worker, as the service names it.
    pub kind: Option<String>,
    pub started_at: Option<DateTime<Utc>>,
    /// The service's own mark of the file it is on, when it names one. A worker that runs
    /// a flow works on a copy of the file, so `file` is not where the file waits: the
    /// mark is what its record of the waiting file carries too ([`WorkerFile::footprint`]).
    pub footprint: Option<String>,
    /// The whole entry as the service gave it.
    pub raw: serde_json::Value,
}

/// What a file must be for a flow to make sense. The interface greys a flow out with it;
/// nothing is enforced with it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FlowNeeds {
    /// The fewest lines the file must have: 2160.
    pub min_resolution: Option<i32>,
    /// Video codecs the file must not already be in, in the product's words: `HEVC`.
    pub not_codec: Vec<String>,
}

/// One flow a person would choose: what a processing service can do to a file. A service
/// may run one flow under several ids of its own (`modes`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessorFlow {
    /// The first of its modes.
    pub id: String,
    pub label: String,
    /// One line about what it changes.
    pub about: Option<String>,
    /// The manager tag that starts it, where there is one.
    pub tag: Option<String>,
    /// Every id the service runs it under.
    pub modes: Vec<String>,
    pub needs: Option<FlowNeeds>,
}

/// What started a job, in the product's words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TriggerWords {
    /// `rule`, `backlog`, `tag`, `manual`, `api` (sent on demand) or `other`.
    pub kind: &'static str,
    pub label: String,
}

/// What a service says it would do with one file for one of its flows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageOption {
    /// The flow, by the id a caller sends it under.
    pub flow: String,
    /// What the service would run for this file under that flow, by its own id of it.
    pub mode: Option<String>,
    /// It would take the file.
    pub would_stage: bool,
    /// The queue folder the file would go under, and the path it would get there.
    pub queue: Option<String>,
    pub queue_path: Option<String>,
    /// Why it would not, in the service's word: `already_staged`, `outside_roots`,
    /// `no_mode`, `not_found`.
    pub reason: Option<String>,
    /// The service's id of the job that has the file: an open one, or one that is over
    /// and whose file still lies in a queue.
    pub job: Option<String>,
}

/// What a service says it would do with one file, flow by flow. Asking changes nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageOptions {
    /// The service finds the file.
    pub exists: bool,
    pub flows: Vec<StageOption>,
}

/// Why a service did not take a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// It does not find the file.
    NotFound,
    /// The file is in a queue already, or an open job has it.
    AlreadyStaged,
    /// It will not take this file for this flow: outside what it serves, or its own
    /// guards said no.
    Refused,
    /// It did not accept the key it was sent.
    Unauthorized,
    /// It answered something else.
    Failed,
}

/// How handing a file to a flow ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sent {
    /// The service takes no file on demand.
    NotOffered,
    /// The file is staged.
    Staged {
        /// What the service runs, by its own id of it.
        mode: Option<String>,
        /// Its id of the job it opened, when it opened one.
        job: Option<String>,
        /// Where the file waits now.
        queue_path: Option<String>,
    },
    /// The service did not take it.
    Refused {
        why: Refusal,
        /// Its reason, in its own word.
        reason: Option<String>,
        /// Its own words for it.
        detail: Option<String>,
        /// Its id of the job that has the file: an open one, or one that is over and
        /// whose file still lies in a queue.
        job: Option<String>,
    },
    /// No clear answer: the call went out and nothing says whether the service took the file
    /// (no answer in time, a connection that broke, an error status without the service's own
    /// words). That is not a no: it may have taken the file. The call is never made a second
    /// time.
    Unanswered,
}

/// The jobs a service was asked for by id.
#[derive(Debug, Clone, PartialEq)]
pub struct JobsById {
    pub jobs: Vec<ProcessorRun>,
    /// The ids it has no job for.
    pub missing: Vec<String>,
}

/// One page of a service's jobs, newest first.
#[derive(Debug, Clone, PartialEq)]
pub struct JobsPage {
    pub jobs: Vec<ProcessorRun>,
    /// What to ask the next, older page with. `None`: there is no older job.
    pub next: Option<String>,
}

/// One library of a worker service: a folder it watches, and the flow it runs on the files
/// that appear there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerLibrary {
    pub id: String,
    pub name: String,
    /// The folder it watches, without a trailing separator.
    pub folder: String,
    /// The id of the flow it runs.
    pub flow_id: Option<String>,
    pub priority: Option<i64>,
    /// New files are held back for a while before a worker takes them.
    pub held: bool,
    /// It watches its folder for new files.
    pub watching: bool,
    /// Files it transcoded and checked, and the bytes its transcodes saved. A counter the
    /// worker has not started is 0, as the worker itself shows it.
    pub transcodes: i64,
    pub health_checks: i64,
    pub saved_bytes: i64,
}

/// One flow of a worker service: the steps a file goes through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerFlow {
    pub id: String,
    pub name: String,
    /// What it does, in its author's words.
    pub about: Option<String>,
    /// The names of its steps, in the order the worker lists them.
    pub steps: Vec<String>,
}

/// A worker service's own configuration: its libraries and its flows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkerSetup {
    pub libraries: Vec<WorkerLibrary>,
    pub flows: Vec<WorkerFlow>,
    /// The same libraries and flows, each document whole as the service holds it: what a
    /// controller of the service compares with what it writes.
    pub documents: SetupDocuments,
    /// The newest version of Singularr's step runner the service has. `None`: it has none.
    pub step_runner: Option<String>,
}

/// A worker service's configuration documents, whole, as its record store gave them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SetupDocuments {
    pub libraries: Vec<Value>,
    pub flows: Vec<Value>,
}

/// The document of a list whose `_id` is this.
fn by_id<'a>(documents: &'a [Value], id: &str) -> Option<&'a Value> {
    documents
        .iter()
        .find(|d| d.get("_id").and_then(Value::as_str) == Some(id))
}

impl WorkerSetup {
    /// A library's document, whole, by its id.
    pub fn library_document(&self, id: &str) -> Option<&Value> {
        by_id(&self.documents.libraries, id)
    }

    /// A flow's document, whole, by its id.
    pub fn flow_document(&self, id: &str) -> Option<&Value> {
        by_id(&self.documents.flows, id)
    }

    /// The library whose folder holds this path: the one with the longest folder that
    /// the path lies below.
    pub fn library_of(&self, path: &str) -> Option<&WorkerLibrary> {
        let path = path.trim();
        self.libraries
            .iter()
            .filter(|l| {
                !l.folder.is_empty()
                    && path
                        .strip_prefix(l.folder.as_str())
                        .is_some_and(|rest| rest.starts_with(['/', '\\']))
            })
            .max_by_key(|l| l.folder.len())
    }

    pub fn flow(&self, id: &str) -> Option<&WorkerFlow> {
        self.flows.iter().find(|f| f.id == id)
    }
}

/// How many files a worker service has in each of its tables.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WorkerTables {
    /// Waiting to be transcoded.
    pub queue: i64,
    /// Transcoded, or not in need of it.
    pub done: i64,
    /// The transcode failed.
    pub failed: i64,
    /// Waiting for a health check.
    pub health_queue: i64,
    pub healthy: i64,
    /// The health check failed.
    pub health_failed: i64,
}

/// A worker service in numbers, over everything it ever did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WorkerTotals {
    /// Files it holds a record of now.
    pub files: i64,
    pub transcodes: i64,
    pub health_checks: i64,
    /// Bytes its transcodes saved.
    pub saved_bytes: i64,
    pub tables: WorkerTables,
}

/// What a worker service's own records say of one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerFile {
    /// The library it is in, by the worker's id of it.
    pub library: Option<String>,
    /// Where its transcode stands, in the product's words: `queued`, `done`, `failed` or
    /// `notRequired`. `None` for words the adapter does not know.
    pub state: Option<&'static str>,
    /// The same in the worker's own words.
    pub words: Option<String>,
    /// Its health check, in the worker's own words.
    pub health: Option<String>,
    /// Its size before and after the transcode, in bytes.
    pub old_size: Option<i64>,
    pub new_size: Option<i64>,
    pub transcoded_at: Option<DateTime<Utc>>,
    /// The worker holds it back until then.
    pub hold_until: Option<DateTime<Utc>>,
    /// The service's own mark of the file. A busy worker that names the same mark is on
    /// this file ([`ProcessorWorker::footprint`]).
    pub footprint: Option<String>,
}

/// The answer to a question about one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileAnswer {
    /// The service keeps no records of files that can be asked for.
    NotOffered,
    /// It has no record of that file.
    Absent,
    Known(WorkerFile),
}

/// The kinds of a worker service's configuration documents that a controller writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentKind {
    Flow,
    Library,
}

impl DocumentKind {
    /// Its word in the API: `flow`, `library`.
    pub fn as_str(self) -> &'static str {
        match self {
            DocumentKind::Flow => "flow",
            DocumentKind::Library => "library",
        }
    }
}

/// The answer to a question about one configuration document, by its id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocumentAnswer {
    /// The service keeps no such documents that can be asked for.
    NotOffered,
    /// It holds no document of that id.
    Absent,
    /// The document whole, as the service holds it.
    Known(Value),
}

/// One report a worker service keeps of one job it ran on a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerReport {
    /// The report's own name: what its text is asked for by.
    pub id: String,
    /// The job it reports, by the service's id of it.
    pub job: Option<String>,
    /// What the job was, in the service's word: `transcode`, `healthcheck`.
    pub kind: Option<String>,
    /// When the job started.
    pub at: Option<DateTime<Utc>>,
    /// The version of the service that ran it.
    pub version: Option<String>,
}

/// The text of one report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportText {
    pub text: String,
    /// The job is still running, so the text still grows.
    pub running: bool,
    /// False: the service has no such report.
    pub exists: bool,
}

/// One file in a worker service's queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedFile {
    pub path: String,
    /// The library it is in, by the worker's id of it.
    pub library: Option<String>,
    pub size: Option<i64>,
    /// The video codec and resolution, in the worker's own words: `h264`, `1080p`.
    pub codec: Option<String>,
    pub resolution: Option<String>,
    /// Moved to the front of the queue.
    pub bumped: bool,
    /// The worker holds it back until then.
    pub hold_until: Option<DateTime<Utc>>,
    /// When the worker first recorded it.
    pub added: Option<DateTime<Utc>>,
}

/// The first files of a worker service's queue in the order it gives them, and how many it
/// holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerQueue {
    pub total: i64,
    pub files: Vec<QueuedFile>,
    /// When it was read.
    pub read_at: DateTime<Utc>,
}

/// What the server of a worker service uses now. Absent when it does not say.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WorkerResources {
    /// The machine's processor, 0 to 100.
    pub cpu_percent: Option<f64>,
    /// The machine's memory in use and in all, in bytes.
    pub memory_used: Option<i64>,
    pub memory_total: Option<i64>,
    /// The server process: its memory now and at its peak, in bytes, and how long it runs.
    pub process_memory: Option<i64>,
    pub process_memory_peak: Option<i64>,
    pub uptime_seconds: Option<i64>,
}

/// One period of a worker service's history of space saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedBucket {
    /// The period, in the service's own words.
    pub bucket: String,
    pub saved_bytes: i64,
}

/// One period of a worker service's history of verdicts: how its jobs ended.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VerdictBucket {
    pub bucket: String,
    pub transcoded: i64,
    pub transcode_failed: i64,
    pub not_required: i64,
    pub healthy: i64,
    pub health_failed: i64,
}

/// A worker service's history, as it keeps it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkerHistory {
    pub saved: Vec<SavedBucket>,
    pub verdicts: Vec<VerdictBucket>,
}

/// The four kinds of worker a node runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerKind {
    TranscodeGpu,
    TranscodeCpu,
    HealthGpu,
    HealthCpu,
}

impl WorkerKind {
    pub const ALL: [WorkerKind; 4] = [
        WorkerKind::TranscodeGpu,
        WorkerKind::TranscodeCpu,
        WorkerKind::HealthGpu,
        WorkerKind::HealthCpu,
    ];

    /// The API's word: `transcodeGpu`, as the limits are named in every answer.
    pub fn as_str(self) -> &'static str {
        match self {
            WorkerKind::TranscodeGpu => "transcodeGpu",
            WorkerKind::TranscodeCpu => "transcodeCpu",
            WorkerKind::HealthGpu => "healthGpu",
            WorkerKind::HealthCpu => "healthCpu",
        }
    }

    pub fn parse(word: &str) -> Option<WorkerKind> {
        WorkerKind::ALL
            .into_iter()
            .find(|k| k.as_str().eq_ignore_ascii_case(word.trim()))
    }

    /// This kind's number of a node's limits or queue lengths.
    pub fn of(self, counts: &WorkerCounts) -> i64 {
        match self {
            WorkerKind::TranscodeGpu => counts.transcode_gpu,
            WorkerKind::TranscodeCpu => counts.transcode_cpu,
            WorkerKind::HealthGpu => counts.health_gpu,
            WorkerKind::HealthCpu => counts.health_cpu,
        }
    }
}

/// A change to a worker service. Each is an act: `core::outbound` lets it through only
/// while the integration's access is `act`, and only in the form its adapter declares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerAct {
    /// One worker more, or one fewer, of one kind on a node.
    Limit {
        node: String,
        kind: WorkerKind,
        up: bool,
    },
    /// Pause a node, or resume it.
    Pause { node: String, paused: bool },
    /// Cancel what one worker is on.
    Cancel { node: String, worker: String },
    /// Put one file back in the transcode queue.
    Requeue { path: String },
    /// Look for new files in a library's folder.
    Scan { library: String, folder: String },
    /// Watch a library's folder for new files, or stop.
    Watch {
        library: String,
        folder: String,
        on: bool,
    },
    /// Run this flow in a library.
    Flow { library: String, flow: String },
    /// Write one of a controller's flows whole: insert it when the service holds no flow of its
    /// id, else update it.
    FlowWrite {
        id: String,
        document: Value,
        insert: bool,
    },
    /// Write one of a controller's libraries whole, as a flow is written.
    LibraryWrite {
        id: String,
        document: Value,
        insert: bool,
    },
    /// Remove one of a controller's flows.
    FlowRemove { id: String },
    /// Remove one of a controller's libraries. The files in its folder stay where they are.
    LibraryRemove { id: String },
    /// Hand files to a controller's library at once, as its folder watcher would on finding
    /// them.
    Enqueue { library: String, paths: Vec<String> },
    /// Forget the service's record of one file of a controller's library.
    RecordRemove { path: String },
    /// Have every node copy the plugins the service holds now, before a flow that needs a new one
    /// is written. A node does it by itself once an hour.
    PluginSync,
}

impl WorkerAct {
    /// What it is, in the word the journal and the adapter's actions use.
    pub fn word(&self) -> &'static str {
        match self {
            WorkerAct::Limit { .. } => "limits",
            WorkerAct::Pause { .. } => "pause",
            WorkerAct::Cancel { .. } => "cancel",
            WorkerAct::Requeue { .. } => "requeue",
            WorkerAct::Scan { .. } => "scan",
            WorkerAct::Watch { .. } => "watch",
            WorkerAct::Flow { .. } => "flow",
            WorkerAct::FlowWrite { .. } => "flow-write",
            WorkerAct::LibraryWrite { .. } => "library-write",
            WorkerAct::FlowRemove { .. } => "flow-remove",
            WorkerAct::LibraryRemove { .. } => "library-remove",
            WorkerAct::Enqueue { .. } => "enqueue",
            WorkerAct::RecordRemove { .. } => "record-remove",
            // A part of writing a flow, with its access.
            WorkerAct::PluginSync => "flow-write",
        }
    }
}

/// A worker's plugin catalog, as read: its version and the plugins it offers, by name, each at
/// the newest version it runs, with the inputs the plugin declares at that version.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FlowPlugins {
    pub server: String,
    pub versions: BTreeMap<String, String>,
    /// Each plugin's inputs at its version, as the worker answers them:
    /// `[{name, type, inputUI: {options}}]`.
    pub inputs: BTreeMap<String, serde_json::Value>,
}

/// How an act on a worker service ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Acted {
    /// The service took it.
    Done,
    /// The service offers no such act.
    NotOffered,
    /// The service said no, in its own words.
    Refused(String),
}

/// A processing service: a worker that rewrites files, or a bridge that hands files to
/// one and imports the results. The words for its flows and triggers are its adapter's.
/// What only some services offer (a worker's own records; a bridge's jobs by id, its word
/// on what it would do with a file, and taking one) has a default of "not offered", so a
/// service without it is unaffected. One method changes something in the service:
/// [`Processor::send`], which `core::outbound` lets through only while the integration's
/// access is `act`.
#[async_trait]
pub trait Processor: Send + Sync {
    /// Verify that the worker offers the installed Community plugins for a check-only flow.
    async fn check_health_plugins(&self, _mode: &str) -> Result<(), EngineError> {
        Err(EngineError::Decode {
            engine: self.id().to_string(),
            what: "flow plugins",
            message: "This worker does not offer a stock health check catalog".into(),
        })
    }

    /// The worker's version and, for each plugin named that it offers, the newest version of
    /// it this worker runs. A plugin it lacks is left out. Read only.
    async fn flow_plugins(&self, _names: &[&str]) -> Result<FlowPlugins, EngineError> {
        Err(EngineError::Decode {
            engine: self.id().to_string(),
            what: "flow plugins",
            message: "This worker does not offer a plugin catalog".into(),
        })
    }

    /// The integration id.
    fn id(&self) -> &str;
    /// The integration type: `bridge`, `tdarr`.
    fn kind(&self) -> &'static str;
    /// What it is in the pipeline: `bridge` or `worker`.
    fn role(&self) -> &'static str;
    /// Whether it answers, with its version when it has one, a line about its state and
    /// its facts.
    async fn status(&self) -> Result<ProcessorStatus, EngineError>;
    /// The newest `limit` jobs of its own history, newest first. Empty for a service
    /// whose history cannot be read with GET.
    async fn runs(&self, limit: u32) -> Result<Vec<ProcessorRun>, EngineError>;
    /// What it works on now. Empty for a service that does no work itself.
    async fn workers(&self) -> Result<Vec<ProcessorWorker>, EngineError>;
    /// The flows it offers, in the order a person chooses from.
    fn flows(&self) -> Vec<ProcessorFlow>;
    /// The label of a flow by one of its ids; the id itself for one it does not know.
    fn flow_label(&self, flow: &str) -> String {
        self.flows()
            .into_iter()
            .find(|f| f.modes.iter().any(|m| m == flow))
            .map(|f| f.label)
            .unwrap_or_else(|| flow.to_string())
    }
    /// What started a job, from the service's own text.
    fn trigger(&self, raw: &str) -> TriggerWords {
        TriggerWords {
            kind: "other",
            label: raw.to_string(),
        }
    }
    /// The tag on a title in its manager with which the owner keeps that title away from
    /// this service. A file of a title that carries it is never handed over, whatever the
    /// service itself would do with it. `None`: the service knows no such tag.
    fn protecting_tag(&self) -> Option<&'static str> {
        None
    }
    /// Read the service's own configuration (a worker's libraries and flows) and keep it
    /// in memory, for [`Processor::setup`]. It is configuration: read at start and with
    /// every whole read, never for a page. Nothing to do for a service that has none.
    async fn read_setup(&self) -> Result<(), EngineError> {
        Ok(())
    }
    /// The configuration last read. `None`: the service has none, or it was not read yet.
    fn setup(&self) -> Option<Arc<WorkerSetup>> {
        None
    }
    /// Read the service's totals and keep them in memory, for [`Processor::totals`].
    async fn read_totals(&self) -> Result<(), EngineError> {
        Ok(())
    }
    /// The totals last read. `None`: the service has none, or they were not read yet.
    fn totals(&self) -> Option<WorkerTotals> {
        None
    }
    /// What the service's own records say of one file, by the path it knows the file
    /// under.
    async fn file(&self, _path: &str) -> Result<FileAnswer, EngineError> {
        Ok(FileAnswer::NotOffered)
    }
    /// One of the service's configuration documents by its id, read now and whole: what a
    /// controller of the service compares with what it wrote. It only reads.
    async fn document(
        &self,
        _kind: DocumentKind,
        _id: &str,
    ) -> Result<DocumentAnswer, EngineError> {
        Ok(DocumentAnswer::NotOffered)
    }
    /// What the service would do with one file, for each of its flows. Asking changes
    /// nothing. `None`: it does not say.
    async fn options(&self, _path: &str) -> Result<Option<StageOptions>, EngineError> {
        Ok(None)
    }
    /// Hand one file to one flow. This is an act: it is refused on the way out unless the
    /// integration's access is `act`. `requested_by` names the caller in the service's
    /// own record of the job. A call that went out with no clear answer is
    /// [`Sent::Unanswered`]. An error is a no only for [`EngineError::act_settled_no`]. The
    /// caller reads any other error as no clear answer.
    async fn send(
        &self,
        _path: &str,
        _flow: &str,
        _requested_by: &str,
    ) -> Result<Sent, EngineError> {
        Ok(Sent::NotOffered)
    }
    /// The jobs with these ids of the service's own. `None`: it cannot be asked by id.
    async fn jobs_by_id(&self, _ids: &[String]) -> Result<Option<JobsById>, EngineError> {
        Ok(None)
    }
    /// At most `limit` of its jobs that are older than the job `before`, newest first.
    /// `None`: it lists no more than [`Processor::runs`] gives.
    async fn jobs_before(
        &self,
        _before: &str,
        _limit: u32,
    ) -> Result<Option<JobsPage>, EngineError> {
        Ok(None)
    }
    /// The reports a worker keeps of the jobs it ran on the file that carries this
    /// footprint, newest first. `None`: it keeps none that can be asked for.
    async fn reports(&self, _footprint: &str) -> Result<Option<Vec<WorkerReport>>, EngineError> {
        Ok(None)
    }
    /// The text of one of those reports. `None`: it keeps none that can be asked for.
    async fn report(
        &self,
        _footprint: &str,
        _report: &WorkerReport,
    ) -> Result<Option<ReportText>, EngineError> {
        Ok(None)
    }
    /// Read the first files of its queue and keep them, for [`Processor::queue`].
    async fn read_queue(&self) -> Result<(), EngineError> {
        Ok(())
    }
    /// Its queue as last read. `None`: it has none, or it was not read yet.
    fn queue(&self) -> Option<WorkerQueue> {
        None
    }
    /// What its server uses now. `None`: it does not say.
    async fn resources(&self) -> Result<Option<WorkerResources>, EngineError> {
        Ok(None)
    }
    /// Its history of space saved and of verdicts. `None`: it keeps none.
    async fn history(&self) -> Result<Option<WorkerHistory>, EngineError> {
        Ok(None)
    }
    /// Change something in a worker service. This is an act: refused on the way out unless
    /// the integration's access is `act`.
    async fn act(&self, _act: &WorkerAct) -> Result<Acted, EngineError> {
        Ok(Acted::NotOffered)
    }
}
