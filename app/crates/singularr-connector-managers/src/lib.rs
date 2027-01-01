//! The Radarr and Sonarr adapters (API v3): read, and act where the owner allows it.
//!
//! Endpoints read, all GET: `/rootfolder`, `/remotepathmapping`, `/system/status`, `/tag`, `/qualityprofile`, `/movie`,
//! `/moviefile?movieId=` (repeated), `/series`, `/episodefile?seriesId=`, `/queue`,
//! `/history?eventType=1`, `/parse?title=`, for naming `/config/naming` and `/customformat`,
//! and for the pages (asked on demand, kept a short
//! time by the caller) `/calendar`, `/history`, `/wanted/missing` and `/wanted/cutoff`. On a
//! person's click: `/release?movieId=`, `?episodeId=` or `?seriesId=&seasonNumber=` (the
//! interactive search, which asks every indexer), `/episode?seriesId=`, `/manualimport?downloadId=`.
//!
//! The acts ([`RADARR_ACTIONS`], [`SONARR_ACTIONS`], each in the one form [`calls`] declares,
//! passed by `core::outbound` only while the integration's access for it is `act`): grab a
//! release (`POST /release`), search (`POST /command` with a search command and its ids, nothing
//! else), import a refused download as it is (`POST /command` with the manual import), remove a
//! download from the queue (`DELETE /queue/{id}`), import one processed file (`import-file`: the
//! manual import of one path with the title's ids, the processing controller's hand-back), and on
//! Radarr change a movie's profile, folder, tags or monitoring (`edit`: `PUT /movie/{id}` with
//! `moveFiles`). Import rules also require `import-edit`. Never, whatever is asked: shutting down, restarting or restoring the manager,
//! deleting a movie or series, editing a series or a file, any setting or profile.
//! A separate import permission is required for each single movie file
//! recycling call and each failed grab report. Neither is a bulk action.
//!
//! The `/movie` and `/series` lists also give what a title is (overview, genres, runtime,
//! certification, studio or network, rating, images, dates, and a show's seasons with their
//! episode counts). Those are read leniently: a surprise in one of them is no value, never a
//! failed listing.
//!
//! Radarr's `/movie` list carries each movie's file but not the file's custom formats or
//! their score. Those come from `/moviefile`, asked in batches and only for files that are
//! new or changed since the last pass, with a full refresh every few hours.

#![forbid(unsafe_code)]

mod manifests;
use chrono::{DateTime, Datelike, NaiveDate, Utc};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use singularr_core::guide::{App, tables};
use singularr_core::naming::parse_library_name;
use singularr_sdk::async_trait;
use singularr_sdk::http::{
    Body, BodyRule, Calls, Method, OutResponse, QueryValue, SendCheck, encode_component,
};
use singularr_sdk::kinds::{
    ArrNaming, CalendarEntry, CompanionFile, DownloadPathMapping, EngineError, EngineInfo,
    EpisodeRef, Excluded, FormatBook, FormatChanges, FoundRelease, GrabPage, HistoryEntry,
    ImportFile, ImportMode, KnownFormats, LibraryEngine, ManagerAct, ManagerActed, ManagerCommand,
    ManagerEpisode, QueueEntry, QueueItem, ReleaseScope, ReportedFolder, WantedEntry, WantedPage,
};
use singularr_sdk::manifest::{Action, Manifest};
use singularr_sdk::model::ArrParse;
use singularr_sdk::model::RatingSource;
use singularr_sdk::model::{EngineRef, FileFacts, SeasonFacts, TitleAbout, TitleFacts, TitleKind};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

mod acts;
mod client;
mod facts;
mod folders;
pub use folders::*;
mod import_edit;
mod import_recovery;
mod movies;
mod outline;
mod releases;
mod series;

pub use acts::*;
pub use client::*;
pub use movies::*;
pub use outline::*;
pub use releases::*;
pub use series::*;

use facts::*;

/// The lenient readers: the SDK's, at their old paths.
use singularr_sdk::read::{lenient, null_as_default};

// What the arrs send. Every field is optional or defaulted: a field an arr version does not
// send must not fail the whole listing.

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawStatus {
    app_name: Option<String>,
    version: Option<String>,
}

#[derive(Deserialize)]
struct RawTag {
    id: i64,
    #[serde(default, deserialize_with = "null_as_default")]
    label: String,
}

#[derive(Deserialize)]
struct RawProfile {
    id: i64,
    #[serde(default, deserialize_with = "null_as_default")]
    name: String,
}

/// `/config/naming`: Radarr's fields or Sonarr's, every one optional.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct RawNaming {
    rename_movies: Option<bool>,
    rename_episodes: Option<bool>,
    /// Radarr writes a word (`smart`), Sonarr a number (`4`).
    colon_replacement_format: Option<serde_json::Value>,
    replace_illegal_characters: Option<bool>,
    standard_movie_format: Option<String>,
    movie_folder_format: Option<String>,
    standard_episode_format: Option<String>,
    series_folder_format: Option<String>,
    season_folder_format: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawFormat {
    #[serde(default, deserialize_with = "null_as_default")]
    name: String,
    include_custom_format_when_renaming: Option<bool>,
}

#[derive(Deserialize, Default)]
struct Named {
    name: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawImage {
    cover_type: Option<String>,
    remote_url: Option<String>,
}

/// One source's rating. The arrs write 0 for "not rated".
#[derive(Deserialize, Default)]
struct RawRating {
    #[serde(default, deserialize_with = "lenient")]
    votes: Option<i64>,
    #[serde(default, deserialize_with = "lenient")]
    value: Option<f64>,
}

/// Radarr's native fields use two scales. Its Rotten Tomatoes field is the Tomatometer.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct RawMovieRatings {
    #[serde(default, deserialize_with = "lenient")]
    imdb: Option<RawRating>,
    #[serde(default, deserialize_with = "lenient")]
    tmdb: Option<RawRating>,
    #[serde(default, deserialize_with = "lenient")]
    trakt: Option<RawRating>,
    #[serde(default, deserialize_with = "lenient")]
    metacritic: Option<RawRating>,
    #[serde(default, deserialize_with = "lenient")]
    rotten_tomatoes: Option<RawRating>,
}

/// The collection a movie belongs to. Newer Radarr versions call its name `title`, older
/// ones `name`.
#[derive(Deserialize, Default)]
struct RawCollection {
    title: Option<String>,
    name: Option<String>,
    #[serde(default, rename = "tmdbId")]
    tmdb_id: Option<i64>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct RawRevision {
    version: Option<i32>,
    is_repack: Option<bool>,
}

#[derive(Deserialize, Default)]
struct RawQuality {
    quality: Option<Named>,
    revision: Option<RawRevision>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawFile {
    id: i64,
    #[serde(default)]
    indexer_flags: Value,
    season_number: Option<i32>,
    relative_path: Option<String>,
    path: Option<String>,
    size: Option<i64>,
    date_added: Option<String>,
    scene_name: Option<String>,
    release_group: Option<String>,
    /// Radarr sends a string, empty for no edition. Sonarr does not send the field.
    edition: Option<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    languages: Vec<Named>,
    quality: Option<RawQuality>,
    #[serde(default, deserialize_with = "null_as_default")]
    custom_formats: Vec<Named>,
    custom_format_score: Option<i32>,
    media_info: Option<serde_json::Value>,
    original_file_path: Option<String>,
}

/// A command as `/api/v3/command/{id}` answers it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawCommand {
    id: Option<i64>,
    name: Option<String>,
    status: Option<String>,
    message: Option<String>,
    #[serde(default)]
    body: Value,
    queued: Option<String>,
}

/// A command as the manager answers it. `id` stands in when it names none.
fn manager_command(raw: RawCommand, id: i64) -> ManagerCommand {
    let queued = date(&raw.queued);
    ManagerCommand {
        id: raw.id.unwrap_or(id),
        name: raw.name.unwrap_or_default(),
        status: raw.status.unwrap_or_default().to_ascii_lowercase(),
        message: raw.message.filter(|m| !m.trim().is_empty()),
        body: raw.body,
        queued,
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawMovie {
    id: i64,
    #[serde(default, deserialize_with = "null_as_default")]
    title: String,
    sort_title: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    original_title: Option<String>,
    year: Option<i32>,
    tmdb_id: Option<i64>,
    imdb_id: Option<String>,
    original_language: Option<Named>,
    status: Option<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    monitored: bool,
    quality_profile_id: Option<i64>,
    tags: Option<Vec<i64>>,
    path: Option<String>,
    added: Option<String>,
    size_on_disk: Option<i64>,
    #[serde(default, deserialize_with = "null_as_default")]
    images: Vec<RawImage>,
    movie_file: Option<RawFile>,
    #[serde(default, deserialize_with = "lenient")]
    overview: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    genres: Option<Vec<String>>,
    #[serde(default, deserialize_with = "lenient")]
    runtime: Option<i32>,
    #[serde(default, deserialize_with = "lenient")]
    certification: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    studio: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    collection: Option<RawCollection>,
    #[serde(default, deserialize_with = "lenient")]
    ratings: Option<RawMovieRatings>,
    #[serde(default, deserialize_with = "lenient")]
    in_cinemas: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    digital_release: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct RawStats {
    episode_file_count: Option<i32>,
    /// Monitored and aired, or held: what the arr counts toward completion.
    episode_count: Option<i32>,
    total_episode_count: Option<i32>,
    size_on_disk: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSeason {
    season_number: i32,
    #[serde(default, deserialize_with = "null_as_default")]
    monitored: bool,
    statistics: Option<RawStats>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSeries {
    id: i64,
    #[serde(default, deserialize_with = "null_as_default")]
    title: String,
    sort_title: Option<String>,
    year: Option<i32>,
    tvdb_id: Option<i64>,
    tmdb_id: Option<i64>,
    imdb_id: Option<String>,
    original_language: Option<Named>,
    status: Option<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    monitored: bool,
    quality_profile_id: Option<i64>,
    #[serde(default, deserialize_with = "null_as_default")]
    tags: Vec<i64>,
    path: Option<String>,
    added: Option<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    images: Vec<RawImage>,
    #[serde(default, deserialize_with = "null_as_default")]
    seasons: Vec<RawSeason>,
    statistics: Option<RawStats>,
    #[serde(default, deserialize_with = "lenient")]
    overview: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    genres: Option<Vec<String>>,
    #[serde(default, deserialize_with = "lenient")]
    runtime: Option<i32>,
    #[serde(default, deserialize_with = "lenient")]
    certification: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    network: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    ratings: Option<RawRating>,
    #[serde(default, deserialize_with = "lenient")]
    first_aired: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    next_airing: Option<String>,
}

#[derive(Deserialize)]
struct RawStatusMessage {
    title: Option<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    messages: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawQueueItem {
    id: i64,
    episode_id: Option<i64>,
    movie_id: Option<i64>,
    series_id: Option<i64>,
    title: Option<String>,
    status: Option<String>,
    tracked_download_status: Option<String>,
    tracked_download_state: Option<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    status_messages: Vec<RawStatusMessage>,
    error_message: Option<String>,
    download_id: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    indexer: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    protocol: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    download_client: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    download_client_has_post_import_category: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawQueuePage {
    #[serde(default, deserialize_with = "null_as_default")]
    records: Vec<RawQueueItem>,
    total_records: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawHistoryRecord {
    id: Option<i64>,
    download_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawHistoryPage {
    #[serde(default, deserialize_with = "null_as_default")]
    records: Vec<RawHistoryRecord>,
    total_records: Option<i64>,
}

/// An episode as the calendar, the history and the wanted lists send it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawEpisode {
    id: Option<i64>,
    series_id: Option<i64>,
    tvdb_id: Option<i64>,
    season_number: Option<i32>,
    episode_number: Option<i32>,
    title: Option<String>,
    air_date: Option<String>,
    air_date_utc: Option<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    has_file: bool,
    #[serde(default, deserialize_with = "null_as_default")]
    monitored: bool,
    #[serde(default, deserialize_with = "lenient")]
    last_search_time: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    episode_file: Option<RawFileQuality>,
    #[serde(default, deserialize_with = "lenient")]
    episode_file_id: Option<i64>,
}

/// A file record, read for its quality alone.
#[derive(Deserialize)]
struct RawFileQuality {
    #[serde(default, deserialize_with = "lenient")]
    quality: Option<RawQuality>,
}

/// A movie as the calendar and the wanted lists send it, read for its dates and file.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawMovieDates {
    id: i64,
    #[serde(default, deserialize_with = "null_as_default")]
    monitored: bool,
    #[serde(default, deserialize_with = "null_as_default")]
    has_file: bool,
    #[serde(default, deserialize_with = "lenient")]
    in_cinemas: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    digital_release: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    physical_release: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    release_date: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    last_search_time: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    movie_file: Option<RawFileQuality>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawMoviePage {
    #[serde(default, deserialize_with = "null_as_default")]
    records: Vec<RawMovieDates>,
    total_records: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawEpisodePage {
    #[serde(default, deserialize_with = "null_as_default")]
    records: Vec<RawEpisode>,
    total_records: Option<i64>,
}

/// One record of the full history. `data` holds the event's details, all as text.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawHistoryItem {
    #[serde(default, deserialize_with = "lenient")]
    download_id: Option<String>,
    id: i64,
    movie_id: Option<i64>,
    series_id: Option<i64>,
    source_title: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    quality: Option<RawQuality>,
    date: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    event_type: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    data: Option<HashMap<String, serde_json::Value>>,
    #[serde(default, deserialize_with = "lenient")]
    episode: Option<RawEpisode>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawHistoryList {
    #[serde(default, deserialize_with = "null_as_default")]
    records: Vec<RawHistoryItem>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct RawParsedInfo {
    #[serde(default, deserialize_with = "null_as_default")]
    movie_titles: Vec<String>,
    series_title: Option<String>,
    year: Option<i32>,
    season_number: Option<i32>,
    #[serde(default, deserialize_with = "null_as_default")]
    episode_numbers: Vec<i32>,
    quality: Option<RawQuality>,
    release_group: Option<String>,
    edition: Option<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    languages: Vec<Named>,
}

#[derive(Deserialize, Default)]
struct RawTitled {
    title: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawParse {
    parsed_movie_info: Option<RawParsedInfo>,
    parsed_episode_info: Option<RawParsedInfo>,
    movie: Option<RawTitled>,
    series: Option<RawTitled>,
    #[serde(default, deserialize_with = "null_as_default")]
    custom_formats: Vec<Named>,
    custom_format_score: Option<i32>,
}

/// Only the host can attach credentials, enforce live access or send a call.
#[async_trait]
pub trait Endpoint: Send + Sync {
    async fn read(&self, path: &str, kind: Read) -> Result<OutResponse, EngineError>;
    async fn act(
        &self,
        action: &'static str,
        method: Method,
        path: &str,
        body: Body,
    ) -> Result<OutResponse, EngineError>;
    async fn save_folder(&self, movie: Option<i64>, record: Value) -> Result<(), EngineError>;
    fn may_edit_import(&self) -> bool;
    async fn edit_import(
        &self,
        path: &str,
        record: Value,
        check: &dyn SendCheck,
    ) -> Result<(), EngineError>;
    fn may_recover(&self, action: &'static str, method: Method, path: &str) -> bool;
    async fn recover(
        &self,
        action: &'static str,
        method: Method,
        path: &str,
        check: &dyn SendCheck,
    ) -> Result<u16, EngineError>;
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Read {
    Required,
    Optional,
    Interactive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArrKind {
    Radarr,
    Sonarr,
}

impl ArrKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ArrKind::Radarr => "radarr",
            ArrKind::Sonarr => "sonarr",
        }
    }
}

/// Construct a library reader for a configured manager and its library.
pub type Connect = fn(String, String, Arc<dyn Endpoint>) -> Arc<dyn LibraryEngine>;

pub struct Registration {
    pub manifest: &'static Manifest,
    pub calls: fn() -> Calls,
    pub connect: Connect,
}
pub const RADARR: Registration = Registration {
    manifest: &manifests::RADARR,
    calls: || calls(ArrKind::Radarr),
    connect: |id, library, out| {
        Arc::new(Radarr::new(ArrClient::new(
            id,
            library,
            ArrKind::Radarr,
            out,
        )))
    },
};
pub const SONARR: Registration = Registration {
    manifest: &manifests::SONARR,
    calls: || calls(ArrKind::Sonarr),
    connect: |id, library, out| Arc::new(Sonarr(ArrClient::new(id, library, ArrKind::Sonarr, out))),
};
pub const ALL: &[Registration] = &[RADARR, SONARR];
pub fn registration(kind: ArrKind) -> &'static Registration {
    match kind {
        ArrKind::Radarr => &RADARR,
        ArrKind::Sonarr => &SONARR,
    }
}

pub fn valid_tag(label: &str) -> bool {
    label
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
        && label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn radarr_ratings_keep_native_scales_counts_and_independent_missing_fields() {
        let ratings: RawMovieRatings = serde_json::from_value(serde_json::json!({
            "imdb": {"value":0,"votes":2}, "trakt":{"value":8.6,"votes":30},
            "tmdb":{"value":0,"votes":0}, "metacritic":{"value":83,"votes":0},
            "rottenTomatoes":{"value":"not a score"}
        }))
        .unwrap();
        let scores = ratings.observations(Some(2), Some("not-a-title"));
        assert_eq!(scores.len(), 3);
        assert_eq!(
            (
                scores[0].source.as_str(),
                scores[0].score,
                scores[0].url.as_ref()
            ),
            ("imdb", 0.0, None)
        );
        assert_eq!(
            (scores[1].source.as_str(), scores[1].scale, scores[1].votes),
            ("trakt", 10, Some(30))
        );
        assert_eq!(
            (scores[2].score, scores[2].scale, scores[2].votes),
            (83.0, 100, None)
        );
    }

    #[test]
    fn episode_names_and_dates_are_read() {
        assert_eq!(
            episode_name(
                "Shoresy (2022) - S01E03 - Know Your Role [HDTV-1080p][EAC3 5.1][h264]-NTb.mkv"
            )
            .as_deref(),
            Some("Know Your Role")
        );
        assert_eq!(
            episode_name("Show - S01E01 - A - B [WEBDL-1080p]-G.mkv").as_deref(),
            Some("A - B")
        );
        assert_eq!(episode_name("Movie (2000) [Bluray-1080p]-G.mkv"), None);
        assert!(date(&Some("2026-09-21T20:20:00Z".to_string())).is_some());
        assert!(date(&Some("0001-01-01T00:00:00Z".to_string())).is_none());
        assert!(date(&Some("yesterday".to_string())).is_none());
        assert!(date(&None).is_none());
    }
}
