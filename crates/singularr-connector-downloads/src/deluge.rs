//! The Deluge adapter (the Web UI's JSON-RPC), read-only, behind [`DownloadClient`].
//!
//! The adapter signs in to the Web UI, reads the torrent list and reads the three settings
//! that describe the completed download destination. When downloads stay at the default
//! location it can also read that location's free bytes.
//!
//! The web interface answers for the daemon it is connected to. An answer without that
//! daemon's torrent list is an error: no daemon is connected, or the daemon's listing failed.
//! This adapter does not connect a daemon. Connecting one is a choice of the web interface's
//! owner.
//!
//! The category is the Label plugin's label, when that plugin is on.

use serde::Deserialize;
use serde_json::{Value, json};
use singularr_sdk::async_trait;
use singularr_sdk::http::{BodyRule, Calls, Method};
use singularr_sdk::kinds::{ClientDownload, DownloadClient, DownloadStatus, EngineError, Protocol};
use singularr_sdk::manifest::Action;
use singularr_sdk::read::{count, tracker_host, unix};
use std::collections::BTreeMap;

/// The type of the integration.
pub const KIND: &str = "deluge";
/// Where the web interface answers its JSON-RPC, below the address.
pub const JSON_PATH: &str = "/json";
pub const LOGIN: &str = "auth.login";
pub const UPDATE_UI: &str = "web.update_ui";
pub const CONFIG_VALUES: &str = "core.get_config_values";
pub const DEFAULT_FREE: &str = "core.get_free_space";
const FOLDER_KEYS: &[&str] = &["download_location", "move_completed", "move_completed_path"];

/// What Singularr can do to Deluge beyond reading it: nothing.
pub const ACTIONS: &[Action] = &[];

/// The fields `web.update_ui` asks for, each torrent's.
const KEYS: &[&str] = &[
    "hash",
    "name",
    "state",
    "progress",
    "total_size",
    "total_wanted",
    "total_done",
    "download_payload_rate",
    "upload_payload_rate",
    "eta",
    "download_location",
    "save_path",
    "time_added",
    "completed_time",
    "label",
    "ratio",
    "num_seeds",
    "num_peers",
    "seeding_time",
    "tracker_host",
    "is_finished",
];

/// The Web UI reads and storage RPCs accepted by the outbound policy.
pub fn calls() -> Calls {
    Calls::default()
        .read_with(
            Method::Post,
            JSON_PATH,
            BodyRule::new().one_of("/method", &[LOGIN, UPDATE_UI]),
        )
        .read_with(
            Method::Post,
            JSON_PATH,
            BodyRule::new()
                .one_of("/method", &[CONFIG_VALUES])
                .equals("/params", json!([FOLDER_KEYS]))
                .only("", &["method", "params", "id"]),
        )
        .read_with(
            Method::Post,
            JSON_PATH,
            BodyRule::new()
                .one_of("/method", &[DEFAULT_FREE])
                .equals("/params", json!([]))
                .only("", &["method", "params", "id"]),
        )
        .no_get()
}

#[async_trait]
pub trait Endpoint: Send + Sync {
    async fn authenticated(&self, method: &str, params: Value) -> Result<Value, EngineError>;
}

pub struct Deluge {
    id: String,
    endpoint: std::sync::Arc<dyn Endpoint>,
}

impl Deluge {
    pub fn new(id: String, endpoint: std::sync::Arc<dyn Endpoint>) -> Self {
        Self { id, endpoint }
    }
}

#[derive(Deserialize)]
struct UiResult {
    #[serde(default)]
    connected: bool,
    torrents: Option<BTreeMap<String, RawTorrent>>,
}

#[derive(Deserialize)]
struct RawTorrent {
    hash: Option<String>,
    #[serde(default)]
    name: String,
    #[serde(default)]
    state: String,
    /// 0 to 100.
    #[serde(default)]
    progress: f64,
    total_size: Option<i64>,
    total_wanted: Option<i64>,
    total_done: Option<i64>,
    download_payload_rate: Option<f64>,
    upload_payload_rate: Option<f64>,
    eta: Option<f64>,
    download_location: Option<String>,
    save_path: Option<String>,
    time_added: Option<f64>,
    completed_time: Option<f64>,
    label: Option<String>,
    ratio: Option<f64>,
    num_seeds: Option<i64>,
    num_peers: Option<i64>,
    seeding_time: Option<f64>,
    tracker_host: Option<String>,
    #[serde(default)]
    is_finished: bool,
}

/// Where a torrent stands, in the product's words, from Deluge's state.
pub fn status_of(state: &str, finished: bool) -> DownloadStatus {
    match state {
        "Downloading" => DownloadStatus::Downloading,
        "Seeding" => DownloadStatus::Seeding,
        "Paused" if finished => DownloadStatus::Completed,
        "Paused" => DownloadStatus::Paused,
        "Checking" => DownloadStatus::Checking,
        "Queued" | "Allocating" => DownloadStatus::Queued,
        "Moving" => DownloadStatus::Unpacking,
        "Error" => DownloadStatus::Failed,
        _ if finished => DownloadStatus::Completed,
        _ => DownloadStatus::Downloading,
    }
}

/// A number of seconds Deluge writes as a float.
fn whole(v: Option<f64>) -> Option<i64> {
    v.filter(|n| n.is_finite()).map(|n| n.round() as i64)
}

fn download(key: String, t: RawTorrent) -> ClientDownload {
    let hash = t.hash.filter(|h| !h.trim().is_empty()).unwrap_or(key);
    let hash = hash.trim().to_string();
    let progress = (t.progress / 100.0).clamp(0.0, 1.0);
    ClientDownload {
        download_id: hash.to_ascii_uppercase(),
        id: hash,
        protocol: Protocol::Torrent,
        name: t.name,
        category: t
            .label
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty()),
        status: status_of(&t.state, t.is_finished),
        state: t.state,
        progress,
        size_bytes: t
            .total_wanted
            .filter(|s| *s > 0)
            .or(t.total_size)
            .unwrap_or(0)
            .max(0),
        downloaded_bytes: t.total_done.filter(|n| *n >= 0),
        added_at: unix(whole(t.time_added)),
        completed_at: unix(whole(t.completed_time)),
        save_path: t
            .download_location
            .or(t.save_path)
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty()),
        content_path: None,
        speed: count(whole(t.download_payload_rate)),
        upload_speed: count(whole(t.upload_payload_rate)),
        // Deluge writes 0 for a time left it cannot tell.
        eta: count(whole(t.eta).filter(|e| *e > 0)),
        tracker: t.tracker_host.as_deref().and_then(tracker_host),
        seeds: count(t.num_seeds),
        peers: count(t.num_peers),
        // -1: nothing downloaded to measure against.
        ratio: t.ratio.filter(|r| *r >= 0.0),
        seeding_seconds: whole(t.seeding_time).unwrap_or(0).max(0),
    }
}

impl Deluge {
    fn decode_error(&self, message: String) -> EngineError {
        EngineError::Decode {
            engine: self.id.clone(),
            what: "torrents",
            message,
        }
    }
}
#[async_trait]
impl DownloadClient for Deluge {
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
        let config = self
            .endpoint
            .authenticated(CONFIG_VALUES, json!([FOLDER_KEYS]))
            .await?;
        let default_location = config["download_location"].as_str();
        let path = match config["move_completed"].as_bool() {
            Some(true) => config["move_completed_path"].as_str(),
            Some(false) => default_location,
            None => None,
        };
        // The zero-argument RPC reports space at download_location. A different move destination
        // cannot inherit that capacity; the outbound policy forbids arbitrary filesystem paths.
        let available_bytes = if path.is_some_and(|p| !p.is_empty()) && path == default_location {
            tokio::time::timeout(
                std::time::Duration::from_secs(2),
                self.endpoint.authenticated(DEFAULT_FREE, json!([])),
            )
            .await
            .ok()
            .and_then(Result::ok)
            .and_then(|v| v.as_u64())
        } else {
            None
        };
        Ok(singularr_sdk::kinds::ReportedFolder {
            path: path.map(str::to_owned),
            available_bytes,
            accessible: None,
        })
    }

    async fn downloads(&self) -> Result<Vec<ClientDownload>, EngineError> {
        let data = self
            .endpoint
            .authenticated(UPDATE_UI, json!([KEYS, {}]))
            .await?;
        let result: UiResult =
            serde_json::from_value(data).map_err(|e| self.decode_error(e.to_string()))?;
        if !result.connected {
            return Err(self.decode_error(
                "its web interface is not connected to a Deluge daemon".to_string(),
            ));
        }
        // Deluge leaves the list null when its daemon's answer fails.
        let Some(torrents) = result.torrents else {
            return Err(self.decode_error("its answer holds no torrent list".to_string()));
        };
        Ok(torrents
            .into_iter()
            .map(|(key, t)| download(key, t))
            .collect())
    }
}
