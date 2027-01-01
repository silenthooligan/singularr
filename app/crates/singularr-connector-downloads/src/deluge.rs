//! The Deluge adapter (the Web UI's JSON-RPC) behind [`DownloadClient`].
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
//!
//! The act `grab` adds a release by its web address (`core.add_torrent_url`: Deluge fetches it
//! before it answers) or its magnet (`core.add_torrent_magnet`), with no option of its own, and
//! files it under its category's label (`label.set_torrent`), made first when Deluge has none of
//! that name (`label.add`). A label is in lower case, of letters, digits, `-`, `_` and `.`. A
//! torrent has one label alone, so none can hold a grab's mark: the answer's id names the
//! torrent, else the release's hash. The act `remove-download` removes one torrent, by its whole
//! hash, with its files (`core.remove_torrent`).

use crate::{ADD_LIMIT, GRAB, Held, is_hash};
use serde::Deserialize;
use serde_json::{Value, json};
use singularr_sdk::async_trait;
use singularr_sdk::http::{BodyRule, Calls, Method, SendCheck};
use singularr_sdk::kinds::{
    AddRelease, Added, AddedDownload, AddedLookup, ClientDownload, DownloadClient, DownloadStatus,
    EngineError, Protocol,
};
use singularr_sdk::read::{base64, count, tracker_host, unix};
use std::collections::BTreeMap;
use std::time::Duration;

/// The type of the integration.
pub const KIND: &str = "deluge";
/// Where the web interface answers its JSON-RPC, below the address.
pub const JSON_PATH: &str = "/json";
pub const LOGIN: &str = "auth.login";
pub const UPDATE_UI: &str = "web.update_ui";
pub const CONFIG_VALUES: &str = "core.get_config_values";
pub const DEFAULT_FREE: &str = "core.get_free_space";
/// The labels of its Label plugin. Unknown to it while the plugin is off.
pub const GET_LABELS: &str = "label.get_labels";
/// The methods of the acts.
pub const ADD_URL: &str = "core.add_torrent_url";
pub const ADD_MAGNET: &str = "core.add_torrent_magnet";
pub const ADD_FILE: &str = "core.add_torrent_file";
pub const ADD_LABEL: &str = "label.add";
pub const SET_LABEL: &str = "label.set_torrent";
pub const REMOVE_TORRENT: &str = "core.remove_torrent";
const FOLDER_KEYS: &[&str] = &["download_location", "move_completed", "move_completed_path"];

pub use crate::{REMOVE, TORRENT_ACTIONS as ACTIONS};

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

/// The Web UI's reads and acts accepted by the outbound policy, each in its one form.
pub fn calls() -> Calls {
    let of = |method: &str| {
        BodyRule::new()
            .one_of("/method", &[method])
            .only("", &["method", "params", "id"])
    };
    let act = |calls: Calls, action: &'static str, rule: BodyRule| {
        calls.act_with(action, Method::Post, JSON_PATH, rule)
    };
    let mut calls = Calls::default();
    for (method, scheme) in [
        (ADD_URL, "http://"),
        (ADD_URL, "https://"),
        (ADD_MAGNET, "magnet:?"),
    ] {
        let rule = of(method)
            .starts_with("/params/0", scheme)
            .equals("/params/1", json!({}));
        calls = act(calls, GRAB, rule);
    }
    // A torrent file by a name of its own and in base64: it begins with a dictionary's `d` and a
    // digit.
    let file = of(ADD_FILE)
        .starts_with("/params/0", crate::MARK_PREFIX)
        .starts_with("/params/1", "ZD")
        .equals("/params/2", json!({}));
    calls = act(calls, GRAB, file);
    calls = act(calls, GRAB, of(ADD_LABEL).texts("/params", 1));
    calls = act(calls, GRAB, of(SET_LABEL).texts("/params", 2));
    let one = of(REMOVE_TORRENT)
        .scalars("/params", 2)
        .text("/params/0")
        .equals("/params/1", json!(true));
    calls = act(calls, REMOVE, one);
    calls
        .read_with(
            Method::Post,
            JSON_PATH,
            of(GET_LABELS).equals("/params", json!([])),
        )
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
    /// One call of the act `action` with the session of the last read, sent once `check` allows
    /// it: its result, or the message of its error.
    async fn act(
        &self,
        action: &'static str,
        method: &str,
        params: Value,
        limit: Option<Duration>,
        check: &dyn SendCheck,
    ) -> Result<Result<Value, String>, EngineError>;
    /// Deluge's words fit to keep: no password and nothing of `link`.
    fn words(&self, said: &str, link: &str) -> String;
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

/// The label a category is filed under: in lower case. `None` for one the Label plugin refuses.
pub fn label_of(category: &str) -> Option<String> {
    let label = category.trim().to_lowercase();
    (!label.is_empty()
        && label
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_.".contains(&b)))
    .then_some(label)
}

/// What an error of Deluge says: it wraps the message in the class of the failure and, for some,
/// a trace. The text after the class, to the end of its line.
pub fn error_text(message: &str) -> &str {
    message
        .split_once("'>: ")
        .map_or(message, |(_, said)| said)
        .lines()
        .next()
        .unwrap_or_default()
        .trim()
        .trim_end_matches('.')
}

/// A number of seconds Deluge writes as a float.
fn whole(v: Option<f64>) -> Option<i64> {
    v.filter(|n| n.is_finite()).map(|n| n.round() as i64)
}

fn download(key: String, t: RawTorrent) -> ClientDownload {
    let hash = t.hash.filter(|h| !h.trim().is_empty()).unwrap_or(key);
    let hash = hash.trim().to_string();
    let progress = (t.progress / 100.0).clamp(0.0, 1.0);
    let save_path = t
        .download_location
        .or(t.save_path)
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty());
    ClientDownload {
        download_id: hash.to_ascii_uppercase(),
        id: hash,
        protocol: Protocol::Torrent,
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
        content_path: crate::own_content(save_path.as_deref(), &t.name, progress),
        save_path,
        name: t.name,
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

    fn not_sent(&self, message: String) -> EngineError {
        EngineError::NotSent {
            engine: self.id.clone(),
            message,
        }
    }

    /// Every torrent of the daemon the web interface is connected to, by its key.
    async fn torrents(&self) -> Result<BTreeMap<String, RawTorrent>, EngineError> {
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
        result
            .torrents
            .ok_or_else(|| self.decode_error("its answer holds no torrent list".to_string()))
    }

    /// The label is there: made when Deluge has none of its name. `Err` with why not, in words.
    async fn ready_label(
        &self,
        label: &str,
        check: &dyn SendCheck,
    ) -> Result<Result<(), String>, EngineError> {
        let labels = match self.endpoint.authenticated(GET_LABELS, json!([])).await {
            Ok(labels) => labels,
            // It answers a method it does not know with an error.
            Err(EngineError::Decode { .. }) => {
                return Ok(Err("Categories need Deluge's Label plugin".to_string()));
            }
            Err(e) => return Err(self.not_sent(e.to_string())),
        };
        let has = labels
            .as_array()
            .is_some_and(|all| all.iter().any(|l| l.as_str() == Some(label)));
        if has {
            return Ok(Ok(()));
        }
        let made = self
            .endpoint
            .act(GRAB, ADD_LABEL, json!([label]), None, check)
            .await
            .map_err(|e| self.not_sent(e.to_string()))?;
        Ok(made
            .map(|_| ())
            .map_err(|_| "Deluge did not make the label".to_string()))
    }
}

/// The hash a torrent of the list goes by.
fn hash_of<'a>(key: &'a str, t: &'a RawTorrent) -> &'a str {
    t.hash
        .as_deref()
        .map(str::trim)
        .filter(|h| !h.is_empty())
        .unwrap_or(key)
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
        Ok(self
            .torrents()
            .await?
            .into_iter()
            .map(|(key, t)| download(key, t))
            .collect())
    }

    fn adds(&self) -> bool {
        true
    }

    /// The `grab` act. Its reads come first: the torrents it holds, then its labels. A category
    /// it cannot file the torrent under is a no before anything is added. The answer names the
    /// torrent. Its label follows in a call of its own.
    async fn add(&self, release: &AddRelease, check: &dyn SendCheck) -> Result<Added, EngineError> {
        let file = crate::file_of(release, crate::TORRENT).map(base64);
        let link = match &file {
            Some(_) => String::new(),
            None => crate::link_of(&release.url, true).ok_or_else(|| {
                self.not_sent("the link is no web address and no magnet".to_string())
            })?,
        };
        let label = match release.category.as_deref() {
            None => None,
            Some(category) => match label_of(category) {
                Some(label) => Some(label),
                None => {
                    return Ok(Added::Refused(
                        "A Deluge label takes a-z, 0-9, - and _ alone".to_string(),
                    ));
                }
            },
        };
        let held = self
            .torrents()
            .await
            .map_err(|e| self.not_sent(e.to_string()))?;
        if let Some(hash) = &release.info_hash
            && held
                .iter()
                .any(|(key, t)| hash_of(key, t).eq_ignore_ascii_case(hash))
        {
            return Ok(Added::Already);
        }
        if let Some(label) = &label
            && let Err(why) = self.ready_label(label, check).await?
        {
            return Ok(Added::Refused(why));
        }
        let (method, params) = match &file {
            Some(file) => {
                let name = format!("{}.torrent", release.mark);
                (ADD_FILE, json!([name, file, {}]))
            }
            None if link.starts_with("magnet:") => (ADD_MAGNET, json!([link, {}])),
            None => (ADD_URL, json!([link, {}])),
        };
        let added = self
            .endpoint
            .act(GRAB, method, params, Some(ADD_LIMIT), check)
            .await?;
        let id = match added {
            Ok(Value::String(id)) if is_hash(id.trim()) => id.trim().to_string(),
            // Deluge 1 answers so for one it did not take.
            Ok(Value::Null) => return Ok(Added::Refused("Not added".to_string())),
            Ok(_) => return Ok(Added::Unclear),
            Err(message) => {
                let said = error_text(&message);
                // `Torrent already in session`, `Torrent already being added`.
                return Ok(if said.starts_with("Torrent already") {
                    Added::Already
                } else {
                    Added::Refused(self.endpoint.words(said, &link))
                });
            }
        };
        if let Some(label) = label {
            // The torrent is in. Without its label its import waits for its category.
            let _ = self
                .endpoint
                .act(GRAB, SET_LABEL, json!([id, label]), None, check)
                .await;
        }
        Ok(Added::Taken { id: Some(id) })
    }

    /// The torrents these grabs became, each by the id its add answered, else by the hash its
    /// release names. One read for them all.
    async fn added(
        &self,
        lookups: &[AddedLookup],
    ) -> Result<Vec<Option<AddedDownload>>, EngineError> {
        if lookups.iter().all(|l| l.id.is_none() && l.hash.is_none()) {
            return Ok(vec![None; lookups.len()]);
        }
        let torrents = self.torrents().await?;
        let held: Vec<Held<'_>> = torrents
            .iter()
            .map(|(key, t)| Held {
                hash: hash_of(key, t),
                state: &t.state,
                words: &[],
            })
            .collect();
        Ok(lookups
            .iter()
            .map(|l| crate::torrent_of(&held, l))
            .collect())
    }

    fn removes(&self) -> bool {
        true
    }

    /// The `remove-download` act: one torrent by its whole hash, its files with it. A read first
    /// signs in. Anything that is no whole hash is never sent.
    async fn remove(&self, id: &str, check: &dyn SendCheck) -> Result<(), EngineError> {
        if !is_hash(id) {
            return Err(self.not_sent("the download has no torrent hash".to_string()));
        }
        self.torrents()
            .await
            .map_err(|e| self.not_sent(e.to_string()))?;
        let removed = self
            .endpoint
            .act(REMOVE, REMOVE_TORRENT, json!([id, true]), None, check)
            .await?;
        match removed {
            Ok(Value::Bool(false)) => Err(self.not_sent("it removed nothing".to_string())),
            Ok(_) => Ok(()),
            Err(message) => Err(self.not_sent(self.endpoint.words(error_text(&message), ""))),
        }
    }
}
