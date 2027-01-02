//! Services that do one of Singularr's own jobs beside it: they fetch subtitles, remove watched
//! titles, or clear a download queue. Singularr reads how each is set and what it did lately,
//! shows it, and can take the job over. It changes nothing in them.

use crate::kinds::{EngineError, EngineInfo};
use crate::{DateTime, Utc, async_trait};
use serde::{Deserialize, Serialize};

/// What a service is set to do. One of the three parts is given: the one for its job.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct UpkeepPlan {
    /// It does its job by itself now. False: it only answers what it is asked.
    pub working: bool,
    pub subtitles: Option<SubtitlePlan>,
    pub removals: Option<RemovalPlan>,
    pub downloads: Option<DownloadPlan>,
}

/// Movies, or shows with their seasons and episodes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "lowercase")]
pub enum UpkeepKind {
    Movie,
    Show,
}

/// How a service fetches subtitles.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct SubtitlePlan {
    /// One for movies and one for shows, as far as the service looks after them.
    pub scopes: Vec<SubtitleScope>,
    /// For how many days a better subtitle replaces one it fetched. None: it never does.
    pub upgrade_days: Option<u16>,
    /// Which subtitles inside a file count: `any`, `text` or `none`.
    pub embedded: String,
    /// Where it looks, by name.
    pub sources: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct SubtitleScope {
    pub kind: UpkeepKind,
    /// It looks for them by itself.
    pub working: bool,
    /// The least score a subtitle needs, in percent.
    pub least: u8,
    /// Files that miss a subtitle, by its own count.
    pub missing: u32,
    /// The lists of languages its titles use, the one with the most titles first.
    pub profiles: Vec<SubtitleProfile>,
    /// Titles it does not look after.
    pub without: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct SubtitleProfile {
    pub name: String,
    pub titles: u32,
    pub wants: Vec<SubtitleWish>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct SubtitleWish {
    /// The language as the service writes it: `en`, `pt-BR`.
    pub language: String,
    /// `full`, `sdh` or `forced`.
    pub form: String,
}

/// By which rules a service removes titles.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RemovalPlan {
    pub rules: Vec<RemovalRule>,
    /// Titles it never removes.
    pub kept: Vec<KeptThere>,
}

/// Why a rule removes a title, as far as Singularr has the same reason.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "lowercase")]
pub enum RemovalReason {
    /// It was watched.
    Watched,
    /// Nobody has played it for a time.
    Unplayed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RemovalRule {
    pub name: String,
    pub active: bool,
    pub kind: UpkeepKind,
    /// What has to be true, in words.
    pub conditions: Vec<String>,
    /// What happens to a title it finds, in words.
    pub action: String,
    /// It removes files. False: it only watches or tags.
    pub removes: bool,
    /// None: Singularr has no such reason, and the rule stays where it is.
    pub reason: Option<RemovalReason>,
    /// It takes only titles somebody requested.
    pub requested: bool,
    /// How long nobody has to have played it.
    pub idle_days: Option<u16>,
    /// How long it waits between finding a title and removing it.
    pub wait_days: u16,
    /// Conditions Singularr has nothing like. The reason covers the others.
    pub left_out: Vec<String>,
    /// Titles it found and has not removed yet.
    pub waiting: u32,
}

/// A title a service never removes, by the numbers it knows it under.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct KeptThere {
    /// The media server's own number of it.
    pub server_item: Option<String>,
    pub tmdb: Option<i64>,
}

/// How a service clears the downloads.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct DownloadPlan {
    pub jobs: Vec<DownloadJob>,
    /// How many hours a finished torrent is shared before it is removed.
    pub seed_hours: Option<u32>,
    /// How many times its size a finished torrent is shared before it is removed.
    pub seed_ratio: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct DownloadJob {
    /// `stalled`, `failed` or `finished` for the jobs Singularr does too, else the service's own.
    pub id: String,
    pub name: String,
    pub working: bool,
    /// How it is set, in words.
    pub detail: String,
    /// Singularr does the same.
    pub shared: bool,
}

/// One thing a service did.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct UpkeepAct {
    pub at: Option<DateTime<Utc>>,
    /// The service's own words for when it was, where it gives no time zone.
    pub when: Option<String>,
    pub title: String,
    pub what: String,
    /// It only said what it would do.
    pub trial: bool,
}

/// A service that does one of Singularr's jobs beside it: read-only.
#[async_trait]
pub trait Upkeep: Send + Sync {
    /// The integration id.
    fn id(&self) -> &str;
    async fn status(&self) -> Result<EngineInfo, EngineError>;
    /// Whether it does its job by itself now: the same as its plan says, read with as few calls as
    /// the service allows.
    async fn working(&self) -> Result<bool, EngineError>;
    async fn plan(&self) -> Result<UpkeepPlan, EngineError>;
    /// What it did last, newest first, at most `limit`.
    async fn lately(&self, limit: u32) -> Result<Vec<UpkeepAct>, EngineError>;
}
