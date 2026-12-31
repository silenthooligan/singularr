//! Subtitles offered by a provider outside the house.

use crate::error::OutboundError;
use crate::http::{Calls, Method};
use crate::model::TitleKind;
use async_trait::async_trait;
use chrono::{DateTime, Utc};

/// OpenSubtitles.com: its id, and the label of the hosts its key and account go to.
pub const OPENSUBTITLES: &str = "opensubtitles";
pub const OPENSUBTITLES_NAME: &str = "OpenSubtitles.com";
/// The label of the host its subtitle files are read from, without a key or an account.
pub const OPENSUBTITLES_FILES: &str = "opensubtitles-files";
pub const OPENSUBTITLES_HOST: &str = "api.opensubtitles.com";
/// Where a sign-in can send an account of its paid plan.
pub const OPENSUBTITLES_VIP_HOST: &str = "vip-api.opensubtitles.com";
pub const OPENSUBTITLES_FILES_HOST: &str = "www.opensubtitles.com";

/// The act that spends one of the account's downloads.
pub const DOWNLOAD_SUBTITLES: &str = "download-subtitles";

/// The largest subtitle file read, in bytes.
pub const SUBTITLE_MAX: usize = 5 * 1024 * 1024;

pub const SEARCH_PATH: &str = "/api/v1/subtitles";
pub const ACCOUNT_PATH: &str = "/api/v1/infos/user";
/// The formats a subtitle can have: asked only to see whether a key is taken.
pub const FORMATS_PATH: &str = "/api/v1/infos/formats";
pub const LOGIN_PATH: &str = "/api/v1/login";
pub const DOWNLOAD_PATH: &str = "/api/v1/download";
/// A file's address: an identifier, then its name.
pub const FILE_PATH: &str = "/download/{any}/subfile/{any}";

/// What the two API hosts are asked.
pub fn calls() -> Calls {
    Calls::default()
        .get(SEARCH_PATH)
        .get(ACCOUNT_PATH)
        .get(FORMATS_PATH)
        .read(Method::Post, LOGIN_PATH)
        .act(DOWNLOAD_SUBTITLES, Method::Post, DOWNLOAD_PATH)
}

/// The subtitles of one movie or one episode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubtitleQuery {
    pub kind: TitleKind,
    pub tmdb: i64,
    /// IMDb's number, for a show TMDB has no record of.
    pub imdb: Option<i64>,
    /// The season and the episode of a show.
    pub episode: Option<(i32, i32)>,
    /// The languages, as this program writes them: `en`, `pt-BR`.
    pub languages: Vec<String>,
    /// Only the foreign parts, or everything but those.
    pub forced: bool,
    /// Also those a machine translated.
    pub machine: bool,
    /// The video's hash, 16 hexadecimal digits.
    pub hash: Option<String>,
}

/// Whether an offer names the title that was asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OfferTitle {
    Same,
    Other,
    /// It carries no id that could tell.
    Unknown,
}

/// One subtitle a provider has.
#[derive(Debug, Clone, PartialEq)]
pub struct SubtitleOffer {
    /// What a download names.
    pub file: i64,
    /// `en`, or `pt-BR`.
    pub language: String,
    /// The releases its uploader says it fits, as written.
    pub release: String,
    pub title: OfferTitle,
    /// For the same file, by its hash.
    pub same_file: bool,
    pub forced: bool,
    pub sdh: bool,
    pub machine: bool,
    pub trusted: bool,
    pub fps: Option<f64>,
    /// How many files it is split into.
    pub parts: usize,
    pub downloads: i64,
    pub uploaded_at: Option<DateTime<Utc>>,
}

/// What the account may still download.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Allowance {
    pub remaining: i64,
    /// Downloads a day.
    pub allowed: Option<i64>,
    pub resets_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubtitleFile {
    pub name: String,
    pub content: Vec<u8>,
}

/// What a download came to. The allowance is known, and spent, even where the file could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Downloaded {
    pub allowance: Allowance,
    pub file: Result<SubtitleFile, SubtitleError>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SubtitleError {
    #[error(transparent)]
    Outbound(#[from] OutboundError),
    #[error("the provider's answer could not be read: {0}")]
    Decode(String),
    #[error("{0} is not set")]
    NotSet(&'static str),
    /// The key is refused, or the account. Neither is tried again as it is.
    #[error("{0}")]
    Refused(String),
    /// No downloads are left.
    #[error("no downloads are left")]
    Spent(Allowance),
    /// Too many requests: nothing is asked for so long.
    #[error("the provider asked for a pause")]
    Pause(Option<u64>),
    /// The file is at an address that is not the provider's.
    #[error("the provider named an address that is not its own")]
    Elsewhere,
}

#[async_trait]
pub trait SubtitleProvider: Send + Sync {
    /// Everything it has for a video, in no order. Spends nothing.
    async fn search(&self, wanted: &SubtitleQuery) -> Result<Vec<SubtitleOffer>, SubtitleError>;
    /// The allowance after a new sign-in, also when the last one was refused. For the owner's test.
    async fn check(&self) -> Result<Option<Allowance>, SubtitleError>;
    /// What the account may still download. Spends nothing. None: a key without an account, whose
    /// allowance is named only with a download.
    async fn allowance(&self) -> Result<Option<Allowance>, SubtitleError>;
    /// One subtitle. Spends one download.
    async fn download(&self, file: i64) -> Result<Downloaded, SubtitleError>;
}
