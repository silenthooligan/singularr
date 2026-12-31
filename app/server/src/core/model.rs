//! The app's records beside the platform's: the folder scans and the kinds of event the
//! journal holds. The platform's (pages, grants, journal events, API keys) keep their paths here.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[cfg(feature = "ssr")]
pub use singularr_platform::model::{
    ApiKeyInfo, Area, CreatedApiKey, DEFAULT_PER_PAGE, Event, EventQuery, Grant, Grantable,
    GrantableAction, GrantableArea, GrantableIntegration, Listing, MAX_PER_PAGE, Need, NewApiKey,
    Page, Paging, SAVE_SETTINGS, SINGULARR, Whoami,
};

/// The kinds of event the journal holds, for filters and for stream listeners.
pub const EVENT_KINDS: [&str; 40] = [
    "title_added",
    "title_removed",
    "monitoring_changed",
    "title_profile_changed",
    "title_editions_changed",
    "title_number_changed",
    "title_tags_changed",
    "copy_added",
    "copy_replaced",
    "copy_removed",
    "copy_changed",
    "score_changed",
    "download_added",
    "download_completed",
    "download_stuck",
    "download_orphaned",
    "download_removed",
    "import_started",
    "import_moved",
    "import_waiting",
    "import_unmatched",
    "import_refused",
    "import_failed",
    "import_closed",
    "file_imported",
    "engine_down",
    "engine_up",
    "policy_loaded",
    "key_created",
    "key_revoked",
    "request_added",
    "request_status_changed",
    "request_removed",
    "request_fulfilled",
    "album_added",
    "album_removed",
    "tape_added",
    "tape_missing",
    "tape_moved",
    "tape_annotated",
];

/// The last scan of a library whose folders Singularr reads: a music, home video or other video
/// library.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ssr", derive(utoipa::ToSchema))]
pub struct FolderScan {
    /// The scan that reads it: `music`, or `home_movies` for home videos and other videos.
    pub folder: String,
    /// The library's first folder in the container.
    pub root: String,
    /// The library's id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library: Option<String>,
    /// The library's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Every folder of the library, in its order.
    #[serde(default)]
    pub folders: Vec<String>,
    /// The last scan succeeded. False before the first scan.
    pub ok: bool,
    pub last_scan_at: Option<DateTime<Utc>>,
    pub last_ok_at: Option<DateTime<Utc>>,
    pub took_ms: Option<i64>,
    /// Why the last scan failed.
    pub error: Option<String>,
    /// What the last scan that succeeded found, for example `{"albums": 1345, "tracks": 15210}`.
    #[cfg_attr(feature = "ssr", schema(value_type = Object))]
    pub counts: serde_json::Value,
}

/// What one scan of the music libraries, of the home video and other video libraries, or of a
/// movie or show library's folders did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ssr", derive(utoipa::ToSchema))]
pub struct ScanReport {
    /// `music`, `home_movies` or `library_files`.
    pub folder: String,
    /// Albums, recordings or files in the libraries' folders.
    pub found: i64,
    pub added: i64,
    /// Albums or files deleted from the catalog, or tapes marked missing.
    pub removed: i64,
    /// Items whose files changed, or tapes that were moved or renamed.
    pub changed: i64,
    pub events: i64,
    pub took_ms: i64,
}
