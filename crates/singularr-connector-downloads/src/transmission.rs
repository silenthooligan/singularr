//! The Transmission adapter (its RPC), read-only, behind [`DownloadClient`].
//!
//! The adapter lists torrents and reads the default download directory and its free space.
//! Its RPC accepts POSTs with specific method names and storage fields ([`calls`]).
//!
//! Transmission guards its RPC with a session id. A call without the right one is answered 409
//! with the id in `X-Transmission-Session-Id`. The call is then sent again with it. A user name
//! and password, when set, go as HTTP basic authentication.
//!
//! The request is the RPC form Transmission has always taken (the method `torrent-get`, the
//! fields in camel case). Transmission 4.1 also takes JSON-RPC 2.0 and keeps the older form.

use serde::Deserialize;
use serde_json::json;
use singularr_sdk::async_trait;
use singularr_sdk::http::{BodyRule, Calls, Method};
use singularr_sdk::kinds::{ClientDownload, DownloadClient, DownloadStatus, EngineError, Protocol};
use singularr_sdk::manifest::Action;
use singularr_sdk::read::{count, tracker_host, unix};

/// The type of the integration.
pub const KIND: &str = "transmission";
/// Where the RPC answers, below the address.
pub const RPC_PATH: &str = "/transmission/rpc";
/// The header that carries the session id.
pub const SESSION_HEADER: &str = "X-Transmission-Session-Id";
/// The one method sent.
pub const TORRENT_GET: &str = "torrent-get";
pub const SESSION_GET: &str = "session-get";
const STORAGE_FIELDS: &[&str] = &["download-dir", "download-dir-free-space"];

/// What Singularr can do to Transmission beyond reading it: nothing.
pub const ACTIONS: &[Action] = &[];

/// The fields `torrent-get` asks for.
const FIELDS: &[&str] = &[
    "id",
    "hashString",
    "name",
    "status",
    "percentDone",
    "totalSize",
    "sizeWhenDone",
    "leftUntilDone",
    "rateDownload",
    "rateUpload",
    "eta",
    "downloadDir",
    "addedDate",
    "doneDate",
    "error",
    "isStalled",
    "labels",
    "peersSendingToUs",
    "peersGettingFromUs",
    "uploadRatio",
    "secondsSeeding",
    "trackers",
];

/// The torrent listing and the restricted session storage query share the RPC endpoint.
pub fn calls() -> Calls {
    Calls::default()
        .read_with(
            Method::Post,
            RPC_PATH,
            BodyRule::new().one_of("/method", &[TORRENT_GET]),
        )
        .read_with(
            Method::Post,
            RPC_PATH,
            BodyRule::new()
                .one_of("/method", &[SESSION_GET])
                .only("", &["method", "arguments"])
                .only("/arguments", &["fields"])
                .equals("/arguments/fields", json!(STORAGE_FIELDS)),
        )
        .no_get()
}

#[async_trait]
pub trait Endpoint: Send + Sync {
    async fn request(&self, method: &str, fields: &[&str]) -> Result<Vec<u8>, EngineError>;
}

pub struct Transmission {
    id: String,
    endpoint: std::sync::Arc<dyn Endpoint>,
}

impl Transmission {
    pub fn new(id: String, endpoint: std::sync::Arc<dyn Endpoint>) -> Self {
        Self { id, endpoint }
    }
}

#[derive(Deserialize)]
struct Answer<T> {
    #[serde(default)]
    result: String,
    arguments: Option<T>,
}

#[derive(Deserialize)]
struct Arguments {
    #[serde(default)]
    torrents: Vec<RawTorrent>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawTorrent {
    hash_string: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    status: i64,
    #[serde(default)]
    percent_done: f64,
    total_size: Option<i64>,
    size_when_done: Option<i64>,
    left_until_done: Option<i64>,
    rate_download: Option<i64>,
    rate_upload: Option<i64>,
    eta: Option<i64>,
    download_dir: Option<String>,
    added_date: Option<i64>,
    done_date: Option<i64>,
    #[serde(default)]
    error: i64,
    #[serde(default)]
    is_stalled: bool,
    #[serde(default)]
    labels: Vec<String>,
    peers_sending_to_us: Option<i64>,
    peers_getting_from_us: Option<i64>,
    upload_ratio: Option<f64>,
    seconds_seeding: Option<i64>,
    #[serde(default)]
    trackers: Vec<RawTracker>,
}

#[derive(Deserialize)]
struct RawTracker {
    #[serde(default)]
    announce: String,
}

/// Transmission's error number for a problem with the torrent's own data. 1 and 2 are tracker
/// warnings and errors: the download stays as it is.
const LOCAL_ERROR: i64 = 3;

/// Transmission's own word for a status number (libtransmission's `TR_STATUS_*`).
pub fn state_word(status: i64) -> &'static str {
    match status {
        0 => "stopped",
        1 => "check_wait",
        2 => "check",
        3 => "download_wait",
        4 => "download",
        5 => "seed_wait",
        6 => "seed",
        _ => "unknown",
    }
}

/// Where a torrent stands, in the product's words.
pub fn status_of(status: i64, done: f64, stalled: bool, error: i64) -> DownloadStatus {
    if error == LOCAL_ERROR {
        return DownloadStatus::Failed;
    }
    match status {
        0 if done >= 1.0 => DownloadStatus::Completed,
        0 => DownloadStatus::Paused,
        1 | 2 => DownloadStatus::Checking,
        3 | 5 => DownloadStatus::Queued,
        4 if stalled => DownloadStatus::Stalled,
        4 => DownloadStatus::Downloading,
        6 => DownloadStatus::Seeding,
        _ if done >= 1.0 => DownloadStatus::Completed,
        _ => DownloadStatus::Downloading,
    }
}

fn download(t: RawTorrent) -> ClientDownload {
    let progress = t.percent_done.clamp(0.0, 1.0);
    let size = t
        .size_when_done
        .filter(|s| *s > 0)
        .or(t.total_size)
        .unwrap_or(0)
        .max(0);
    let hash = t.hash_string.trim().to_string();
    ClientDownload {
        download_id: hash.to_ascii_uppercase(),
        id: hash,
        protocol: Protocol::Torrent,
        name: t.name,
        category: t
            .labels
            .iter()
            .map(|l| l.trim())
            .find(|l| !l.is_empty())
            .map(str::to_string),
        status: status_of(t.status, progress, t.is_stalled, t.error),
        state: state_word(t.status).to_string(),
        progress,
        size_bytes: size,
        downloaded_bytes: t.left_until_done.map(|left| (size - left).max(0)),
        added_at: unix(t.added_date),
        completed_at: unix(t.done_date),
        save_path: t
            .download_dir
            .map(|d| d.trim().to_string())
            .filter(|d| !d.is_empty()),
        content_path: None,
        speed: count(t.rate_download),
        upload_speed: count(t.rate_upload),
        // -1: not known yet; -2: it cannot tell.
        eta: count(t.eta),
        tracker: t.trackers.first().and_then(|tr| tracker_host(&tr.announce)),
        seeds: count(t.peers_sending_to_us),
        peers: count(t.peers_getting_from_us),
        // -1: nothing downloaded to measure against.
        ratio: t.upload_ratio.filter(|r| *r >= 0.0),
        seeding_seconds: t.seconds_seeding.unwrap_or(0).max(0),
    }
}

impl Transmission {
    async fn arguments<T: serde::de::DeserializeOwned>(
        &self,
        method: &'static str,
        fields: &[&str],
    ) -> Result<T, EngineError> {
        let body = self.endpoint.request(method, fields).await?;
        let decode = |message: String| EngineError::Decode {
            engine: self.id.clone(),
            what: method,
            message,
        };
        let answer: Answer<T> = serde_json::from_slice(&body).map_err(|e| decode(e.to_string()))?;
        if answer.result != "success" {
            return Err(decode(format!("its answer says `{}`", answer.result)));
        }
        answer
            .arguments
            .ok_or_else(|| decode("its answer has no arguments".to_string()))
    }
}

#[async_trait]
impl DownloadClient for Transmission {
    fn id(&self) -> &str {
        &self.id
    }

    fn kind(&self) -> &'static str {
        KIND
    }

    fn protocol(&self) -> Protocol {
        Protocol::Torrent
    }

    async fn download_folder(&self) -> Result<singularr_sdk::kinds::ReportedFolder, EngineError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "kebab-case")]
        struct Storage {
            download_dir: Option<String>,
            download_dir_free_space: Option<i64>,
        }
        let storage: Storage = self.arguments(SESSION_GET, STORAGE_FIELDS).await?;
        Ok(singularr_sdk::kinds::ReportedFolder {
            path: storage.download_dir,
            accessible: None,
            available_bytes: storage
                .download_dir_free_space
                .and_then(|n| n.try_into().ok()),
        })
    }

    async fn downloads(&self) -> Result<Vec<ClientDownload>, EngineError> {
        let torrents = self
            .arguments::<Arguments>(TORRENT_GET, FIELDS)
            .await?
            .torrents;
        Ok(torrents.into_iter().map(download).collect())
    }
}
