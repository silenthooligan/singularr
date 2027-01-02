//! The answers of the page routes, in the shapes of the web client's sample files
//! (`web/data/*.json`). Field names are the client's; a fact Singularr does not know is left
//! out or null, never made up.

use chrono::{DateTime, NaiveDate, Utc};
use serde::Serialize;
use utoipa::ToSchema;

// Shared pieces ---------------------------------------------------------------------------------

/// A title as a card or a table row shows it. `id` is `movie-<tmdb>` or `show-<tmdb>`, null
/// when the title has no TMDB id; `state` is absent when nothing is known of it.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct TitleCard {
    pub id: Option<String>,
    /// `movie`, `show`, or `track` for music that plays.
    pub kind: String,
    pub title: String,
    pub year: Option<i32>,
    /// A TMDB image path (`/abc.jpg`) or the full address the manager gives.
    pub poster: Option<String>,
    /// 0 to 10.
    pub rating: Option<f64>,
    #[serde(rename = "ratingSources")]
    pub rating_sources: Vec<crate::metadata::record::RatingSource>,
    /// A word of the status vocabulary: `available`, `partial`, `inPlex`, `downloading`, `importing`,
    /// `attention`, `requested`, `missing`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
}

/// An episode of a show.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct EpisodeLine {
    pub season: i32,
    pub number: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

// Workspace ---------------------------------------------------------------------------------------

/// `GET /api/v1/workspace` and its parts: the API crate's, which the browser reads too, at their
/// old paths.
pub use singularr_api::workspace::{
    Acting, Attention, Formats, Portal, Profile, RemovalHold, ServerName, Workspace,
    WorkspaceCounts, WorkspaceLibrary, WorkspaceUser,
};

// Library tables -----------------------------------------------------------------------------

/// `GET /api/v1/library/movies` and `/library/shows`: one row per title, the values in the
/// order of `columns`.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct LibraryTable {
    /// Movie count across all pages when the response is the opening poster window.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<i64>,
    pub columns: Vec<String>,
    #[schema(value_type = Vec<Vec<Object>>)]
    pub rows: Vec<Vec<serde_json::Value>>,
    /// The words a search finds a name of what a file is by, beside its own: `H.264` by `h264`,
    /// `x264` and `avc`.
    pub words: std::collections::BTreeMap<String, Vec<String>>,
}

// Activity ----------------------------------------------------------------------------------------

/// The answer of `GET /api/v1/activity/queue` and `/wanted`: the part asked for, each row with its
/// kind; the other part is absent.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct Activity {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue: Option<Vec<QueueRow>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wanted: Option<Vec<WantedRow>>,
}

/// The answer of `GET /api/v1/activity/compared`.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Compared {
    /// The first day compared. A title that moved later is compared from its move.
    pub since: DateTime<Utc>,
    /// The connected managers whose titles moved here. None: there is nothing to compare.
    pub managers: Vec<ComparedManager>,
    pub counts: ComparedCounts,
    /// Newest first, at most 500; the episodes one release brings are one row.
    pub compared: Vec<ComparedRow>,
    /// There are more rows than these.
    pub more: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ComparedManager {
    pub id: String,
    pub name: String,
    /// How many of its titles are managed here now.
    pub titles: i64,
    /// When its history was last read.
    pub read_at: Option<DateTime<Utc>>,
}

/// How many movies and episodes ended each way.
#[derive(Debug, Clone, Default, PartialEq, Serialize, ToSchema)]
pub struct ComparedCounts {
    pub same: i64,
    pub equal: i64,
    pub better: i64,
    pub lower: i64,
    pub manager: i64,
    pub singularr: i64,
}

impl ComparedCounts {
    pub fn add(&mut self, outcome: &str) {
        match outcome {
            "same" => self.same += 1,
            "equal" => self.equal += 1,
            "better" => self.better += 1,
            "lower" => self.lower += 1,
            "manager" => self.manager += 1,
            _ => self.singularr += 1,
        }
    }
}

/// One movie, or the episodes of a season one release brings.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ComparedRow {
    pub id: String,
    /// The newer of both grabs.
    pub at: DateTime<Utc>,
    pub kind: String,
    pub title: TitleCard,
    pub tmdb_id: i64,
    /// The manager's id.
    pub manager: String,
    pub library_id: String,
    pub library: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub season: Option<i32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub episodes: Vec<i32>,
    /// `same` (one release), `equal` (another of the same worth in the profile), `better` or `lower`
    /// (what Singularr took, against the manager's), `manager` (the manager's alone) or `singularr`
    /// (Singularr's alone).
    pub outcome: String,
    /// What the manager would take.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theirs: Option<ComparedSide>,
    /// What Singularr took.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub own: Option<ComparedSide>,
    /// Why Singularr did not take the manager's release.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ComparedSide {
    pub release: String,
    pub quality: Option<String>,
    /// Its points in the title's quality profile here.
    pub score: i32,
    /// Of one movie or one episode.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub indexer: Option<String>,
    pub at: DateTime<Utc>,
    /// How often this side took a release for it. A manager whose client fetches nothing takes the
    /// same one again.
    pub times: usize,
    /// Singularr's act.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub act: Option<i64>,
}

/// Status of the latest removal for this specific download.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum QueueRemoval {
    Pending,
    Unconfirmed,
    Failed,
    Cancelled,
    StillListed,
}

/// One download the server tracks.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct QueueRow {
    /// Integration ids for joining a queue row without comparing service display names.
    #[serde(rename = "managerId", skip_serializing_if = "Option::is_none")]
    pub manager_id: Option<String>,
    #[serde(rename = "clientId")]
    pub client_id: String,
    /// Destination of a Native grab, absent for downloads owned by a manager.
    #[serde(rename = "nativeLibraryId", skip_serializing_if = "Option::is_none")]
    pub native_library_id: Option<String>,
    /// The exact grab on the same client instance, when unique.
    #[serde(rename = "deliveryAct", skip_serializing_if = "Option::is_none")]
    pub delivery_act: Option<i64>,
    #[serde(rename = "reportedAt", skip_serializing_if = "Option::is_none")]
    pub reported_at: Option<DateTime<Utc>>,
    /// Opaque identity of this client's copy. Pass to DELETE to guard against ID reuse.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
    /// `q-<download id>`: a torrent's hash, a usenet client's job id, lower case.
    pub id: String,
    /// `movie` or `show`.
    pub kind: String,
    pub title: TitleCard,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub episode: Option<EpisodeLine>,
    /// A whole season.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pack: Option<Pack>,
    /// The edition the release name states.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edition: Option<String>,
    /// The release name.
    pub release: String,
    /// `1080p WEB-DL`.
    pub quality: Option<String>,
    /// Lines: 1080, 2160.
    pub resolution: Option<i32>,
    pub source: Option<String>,
    pub codec: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hdr: Option<String>,
    pub group: Option<String>,
    /// The indexer the release came from, as the manager's queue named it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub indexer: Option<String>,
    /// The download client's name.
    pub client: Option<String>,
    /// The manager that owns the download.
    pub manager: Option<String>,
    /// `downloading`, `importing`, `seeding` (a torrent that is done), `completed` and `failed`
    /// (a usenet download its client is done with), or `unassigned` (no manager owns it).
    pub stage: String,
    /// A sent removal is pending until confirmed. A newer client listing can still show the download.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub removal: Option<QueueRemoval>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attention: Option<QueueAttention>,
    /// A finished download its manager refused to import: who refused, why, and the two
    /// scores and custom formats when the manager's message gives them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refusal: Option<crate::acquire::model::Refusal>,
    /// 0 to 100.
    pub progress: f64,
    pub size: i64,
    /// Bytes downloaded.
    pub done: i64,
    /// While it downloads, as the client last said: bytes per second, seconds left, and the
    /// seeds and peers a torrent is connected to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speed: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub eta: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seeds: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub peers: Option<i64>,
    pub added: Option<DateTime<Utc>>,
    /// The manager's profile of the title.
    pub profile: Option<String>,
    /// The release's score in the title's profile, with the rules that gave it.
    pub score: Option<i32>,
    pub trace: Vec<TraceStep>,
    /// What the journal saw happen to the download, oldest first.
    pub timeline: Vec<TimelineStep>,
    /// `r-<id>`: an open request for the title.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request: Option<String>,
    /// The Native import of the download: its state, what it waits for, its files and what the
    /// owner can do with it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub import: Option<crate::import::model::ImportView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Pack {
    pub season: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct QueueAttention {
    /// What needs attention, in the interface's words: `Radarr refused the import · 300
    /// against 600`.
    pub reason: String,
    pub since: Option<DateTime<Utc>>,
    /// The manager's own sentence, where `reason` is Singularr's reading of it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct TraceStep {
    pub label: String,
    pub points: i32,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct TimelineStep {
    pub at: DateTime<Utc>,
    /// A word of the status vocabulary.
    pub stage: String,
    pub detail: String,
}

/// One page of the history, newest first.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct HistoryPage {
    pub history: Vec<HistoryRow>,
    /// What to ask for the next page with, as `before`. None: these were the last rows.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
}

/// A file a row is about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct HistoryFile {
    pub name: String,
    /// Its name since then.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
}

/// One thing that happened to a library: what Singularr did, what others did in its folders, or a
/// record of a manager's history.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct HistoryRow {
    /// `h-<integration>-<the manager's record id>`, or `h-singularr-<what>-<its id>`.
    pub id: String,
    pub at: DateTime<Utc>,
    pub kind: String,
    pub title: TitleCard,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub episode: Option<EpisodeLine>,
    /// `grabbed`, `imported`, `upgraded`, `processed`, `changed`, `renamed`, `moved`, `removed`,
    /// `restored`, `found`, `read` (a folder's first reading), `taken` (a library taken over from a
    /// manager), `returned` (and given back), `declined` (an import the library did not need, or one
    /// a person canceled) or `failed`.
    pub event: String,
    /// How it came about: `download`, `person` (by hand), `flow`, `cleanup`, `outside` (not by
    /// Singularr) or `manager`.
    pub by: String,
    /// The manager's or the flow's name, or the cleanup rule's reason.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
    /// The library's name, of a library Singularr manages.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub library: Option<String>,
    /// The manager's quality name: `WEBDL-1080p`.
    pub quality: Option<String>,
    /// For an upgrade: the quality of the file it replaced.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    pub source: Option<String>,
    pub detail: String,
    /// The files, at most 50 of them, of a row about several or with a new name.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<HistoryFile>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub indexer: Option<String>,
    /// The delivery it belongs to (`GET /api/v1/activity/deliveries?act=`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub act: Option<i64>,
    /// For an import of Singularr's: the client that still seeds the download.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seeding: Option<String>,
}

/// One entry of a manager's wanted lists, or of what a library Singularr manages wants.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WantedRow {
    /// `w-<integration>-<missing|cutoff>-<the manager's id>`, or `w-singularr-<id>`.
    pub id: String,
    pub kind: String,
    pub title: TitleCard,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub episode: Option<EpisodeLine>,
    /// The movie's edition that is wanted, where one is chosen or several are held.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edition: Option<String>,
    /// `missing`, or `upgrade` (held below the profile's cutoff).
    pub why: String,
    /// When the movie came out for a home library, or the episode aired.
    pub released: Option<NaiveDate>,
    pub profile: Option<String>,
    /// The manager's quality name of the file held.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub have: Option<String>,
    /// What the profile wants: its cutoff quality, as the manager names qualities.
    pub want: Option<String>,
    pub last_search: Option<DateTime<Utc>>,
    pub monitored: bool,
}

// Requests ----------------------------------------------------------------------------------------

/// `GET /api/v1/requests`: every request, newest first, and the people who ask.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct RequestsPage {
    /// Page totals and display order when selecting an inbox window.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window: Option<InboxWindow>,
    pub requests: Vec<RequestItem>,
    pub people: Vec<Person>,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct InboxCount {
    pub kind: String,
    pub bucket: String,
    pub overall: i64,
    pub matched: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema, sqlx::FromRow)]
pub struct InboxEpisode {
    pub id: i64,
    pub kind: String,
    pub tmdb_id: i64,
    pub title: Option<String>,
    pub year: Option<i32>,
    pub seasons: Vec<i32>,
    pub episode_number: i32,
    pub requested_by: String,
    pub asked_at: DateTime<Utc>,
    #[serde(rename = "episodeState")]
    pub state: String,
}

/// Only the fields the owner needs for this page. Never project the full intake outcome.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema, sqlx::FromRow)]
pub struct InboxNative {
    pub id: i64,
    #[serde(rename = "is4k")]
    pub is_4k: bool,
    pub destination: Option<String>,
    #[serde(rename = "chooseLibrary")]
    pub choose_library: bool,
    pub kind: String,
    pub tmdb_id: i64,
    pub title: Option<String>,
    pub year: Option<i32>,
    pub seasons: Vec<i32>,
    pub episode_number: Option<i32>,
    pub requested_by: String,
    pub asked_at: DateTime<Utc>,
    pub state: String,
    #[serde(rename = "nativeState")]
    pub native_state: String,
    #[serde(rename = "nativeReason")]
    pub native_reason: Option<String>,
    #[serde(rename = "nativeSeasons")]
    pub native_seasons: Option<Vec<i32>>,
    #[serde(rename = "nativeEdition")]
    pub native_edition: Option<String>,
    #[serde(rename = "preferredEdition", skip_serializing_if = "Option::is_none")]
    pub preferred_edition: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub withdrawn: bool,
    #[serde(rename = "managerChoice")]
    pub manager_choice: bool,
    pub trimmed: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct InboxWindow {
    /// Present only in an owner's combined Native window, even on an empty page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native: Option<Vec<InboxNative>>,
    pub counts: Vec<InboxCount>,
    pub order: Vec<String>,
    pub episodes: Vec<InboxEpisode>,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct RequestItem {
    /// `r-<id>`.
    pub id: String,
    pub title: TitleCard,
    pub what: What,
    /// `HD` or `4K`.
    pub target: String,
    pub by: By,
    pub at: DateTime<Utc>,
    /// `requested` (waiting for a decision), `approved`, `downloading`, `importing`,
    /// `attention`, `partial`, `available`, `missing` (it left the library), `declined`,
    /// `failed`.
    pub status: String,
    /// It ended without a decision: with the service it was made in.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub withdrawn: bool,
    /// 0 to 100, while it downloads.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress: Option<f64>,
    /// One sentence a rule adds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub rules: Vec<RuleLine>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub counts: Option<SeasonCount>,
    /// `q-<hash>`: the downloads for the title.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub queue: Vec<String>,
}

/// What was asked for: `{type: "movie"}` or `{type: "seasons", seasons: [1, 2]}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct What {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seasons: Option<Vec<i32>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct By {
    /// `u-<the request site's account id>`.
    pub id: Option<String>,
    /// A display name, never an address.
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct RuleLine {
    pub label: String,
    /// `pass`, `fail` or `skip`.
    pub result: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct SeasonCount {
    pub seasons: i64,
}

/// Someone who can request, or did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Person {
    /// `u-<the request site's account id>`.
    pub id: String,
    pub name: String,
    /// `owner` or `member`.
    pub role: String,
    pub requests: i64,
}

// Calendar ----------------------------------------------------------------------------------------

/// `GET /api/v1/calendar`: episodes airing and movies releasing, from the managers'
/// calendars.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct Calendar {
    pub from: NaiveDate,
    pub to: NaiveDate,
    pub today: NaiveDate,
    pub items: Vec<CalendarItem>,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct CalendarItem {
    pub date: NaiveDate,
    /// When an episode airs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time: Option<DateTime<Utc>>,
    pub kind: String,
    pub title: TitleCard,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub episode: Option<EpisodeLine>,
    /// Movies: `theaters`, `digital` or `physical`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release: Option<String>,
    /// `available`, `downloading`, `importing`, `attention`, `unaired`, `unreleased`,
    /// `missing`.
    pub state: String,
}

// Home --------------------------------------------------------------------------------------------

/// `GET /api/v1/home`: the state of the server on one page.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Home {
    pub stats: Vec<Stat>,
    /// Requests waiting, downloads that need attention, integrations that stopped answering,
    /// processing runs that are stuck, failed or were refused, newest first.
    pub attention: Vec<HomeAttention>,
    pub added: Added,
    /// The next seven days of the calendar.
    pub upcoming: Vec<CalendarItem>,
    /// Downloads in motion, by kind.
    pub queue: QueueCounts,
    /// `r-<id>` of the requests waiting for a decision, newest first.
    pub requests: Vec<String>,
    /// What plays on the media server now.
    pub now_playing: Vec<Playing>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Stat {
    pub id: String,
    pub label: String,
    pub value: i64,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct HomeAttention {
    pub id: String,
    /// `request`, `queue`, `integration`, `processing`, `act` or `removals`.
    pub kind: String,
    pub title: String,
    pub reason: String,
    pub since: Option<DateTime<Utc>>,
    /// `bad` or `warn`, as the list of the workspace gives it. Null for a request.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tone: Option<String>,
    /// The worker's hold deadline for a processing file, when known.
    #[serde(rename = "holdUntil", skip_serializing_if = "Option::is_none")]
    pub hold_until: Option<DateTime<Utc>>,
    /// The act of an act's item. An unconfirmed one can be marked not sent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub act: Option<i64>,
    /// The page of the title an act is about: `movie-603`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<String>,
    /// A `removals` item: what each pass holds, as Remove sends it back.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub holds: Vec<RemovalHold>,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct Added {
    pub movies: Vec<AddedMovie>,
    pub episodes: Vec<AddedEpisode>,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct AddedMovie {
    #[serde(flatten)]
    pub card: TitleCard,
    pub added: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct AddedEpisode {
    pub added: DateTime<Utc>,
    pub episode: EpisodeLine,
    pub title: TitleCard,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct QueueCounts {
    pub movies: i64,
    pub shows: i64,
}

/// Something that plays on the media server.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct Playing {
    /// `s-<n>`.
    pub id: String,
    pub title: TitleCard,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub episode: Option<EpisodeLine>,
    /// Who watches, by their name on the media server.
    pub user: Option<PlayingUser>,
    pub player: Option<String>,
    /// 0 to 100.
    pub progress: Option<f64>,
    /// `Direct play`, `Direct stream` or `Transcode`.
    pub stream: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct PlayingUser {
    pub name: String,
}
