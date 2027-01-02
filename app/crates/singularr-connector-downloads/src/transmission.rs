//! The Transmission adapter (its RPC) behind [`DownloadClient`].
//!
//! The adapter lists torrents and reads the default download directory and its free space.
//! Its RPC accepts POSTs with specific method names and fields ([`calls`]).
//!
//! The act `grab` adds a release by its link (`torrent-add` with `filename` and `labels` alone).
//! Transmission fetches the link itself before it answers. It reads any other `filename` as a
//! file on its own disk: only a web address or a magnet passes. The labels are the category, then
//! `singularr`, then the grab's mark, which names the torrent until a read found it and is then
//! taken off (`torrent-set` with `ids` and `labels` alone). The first label is the category.
//! Transmission 4 takes labels with the add, version 3 only with a change, older ones not at all.
//! The act `remove-download` removes one torrent, by its whole hash, with its files.
//!
//! Transmission guards its RPC with a session id. A call without the right one is answered 409
//! with the id in `X-Transmission-Session-Id`. The call is then sent again with it. A user name
//! and password, when set, go as HTTP basic authentication.
//!
//! The request is the RPC form Transmission has always taken (the method `torrent-get`, the
//! fields in camel case). Transmission 4.1 also takes JSON-RPC 2.0 and keeps the older form.

use crate::{ADD_LIMIT, GRAB, Held, TAG, is_hash, is_mark};
use serde::Deserialize;
use serde_json::{Value, json};
use singularr_sdk::async_trait;
use singularr_sdk::http::{BodyRule, Calls, Method, SendCheck};
use singularr_sdk::kinds::{
    AddRelease, Added, AddedDownload, AddedLookup, ClientDownload, DownloadClient, DownloadStatus,
    EngineError, Protocol,
};
use singularr_sdk::read::{base64, count, tracker_host, unix};
use std::time::Duration;

/// The type of the integration.
pub const KIND: &str = "transmission";
/// Where the RPC answers, below the address.
pub const RPC_PATH: &str = "/transmission/rpc";
/// The header that carries the session id.
pub const SESSION_HEADER: &str = "X-Transmission-Session-Id";
/// The methods that read.
pub const TORRENT_GET: &str = "torrent-get";
pub const SESSION_GET: &str = "session-get";
/// The methods of the acts.
pub const TORRENT_ADD: &str = "torrent-add";
pub const TORRENT_SET: &str = "torrent-set";
pub const TORRENT_REMOVE: &str = "torrent-remove";
const STORAGE_FIELDS: &[&str] = &["download-dir", "download-dir-free-space"];
const VERSION_FIELDS: &[&str] = &["rpc-version"];
/// The RPC version that takes labels with an add (Transmission 4.0), and the one that takes them
/// with a change (3.00).
const LABELS_WITH_ADD: i64 = 17;
const LABELS: i64 = 16;
/// The labels a torrent of ours holds at most: the category, `singularr`, the mark, and what its
/// owner gave it.
const LABELS_MAX: usize = 50;
/// What a torrent file begins with in base64.
const FILE_START: &str = "ZD";

pub use crate::{REMOVE, TORRENT_ACTIONS as ACTIONS};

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

/// Every call goes to the one RPC endpoint, told apart by its body: the torrent listing, the two
/// session reads, and the acts in their one form each.
pub fn calls() -> Calls {
    let act = |method: &str, arguments: &[&str]| {
        BodyRule::new()
            .one_of("/method", &[method])
            .only("", &["method", "arguments"])
            .only("/arguments", arguments)
    };
    let add = |calls: Calls, scheme: &str| {
        calls.act_with(
            GRAB,
            Method::Post,
            RPC_PATH,
            act(TORRENT_ADD, &["filename", "labels"])
                .starts_with("/arguments/filename", scheme)
                .texts("/arguments/labels", LABELS_MAX),
        )
    };
    let calls = ["http://", "https://", "magnet:?"]
        .into_iter()
        .fold(Calls::default(), add);
    calls
        // A torrent file, in base64: it begins with a dictionary's `d` and a digit.
        .act_with(
            GRAB,
            Method::Post,
            RPC_PATH,
            act(TORRENT_ADD, &["metainfo", "labels"])
                .starts_with("/arguments/metainfo", FILE_START)
                .texts("/arguments/labels", LABELS_MAX),
        )
        .act_with(
            GRAB,
            Method::Post,
            RPC_PATH,
            act(TORRENT_SET, &["ids", "labels"])
                .texts("/arguments/ids", 1)
                .texts("/arguments/labels", LABELS_MAX),
        )
        // An empty list names every torrent: one hash, and the files with it.
        .act_with(
            REMOVE,
            Method::Post,
            RPC_PATH,
            act(TORRENT_REMOVE, &["ids", "delete-local-data"])
                .texts("/arguments/ids", 1)
                .equals("/arguments/delete-local-data", json!(true)),
        )
        .read_with(
            Method::Post,
            RPC_PATH,
            BodyRule::new()
                .one_of("/method", &[SESSION_GET])
                .only("", &["method", "arguments"])
                .only("/arguments", &["fields"])
                .equals("/arguments/fields", json!(VERSION_FIELDS)),
        )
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
    /// One call of the act `action`, sent once `check` allows it.
    async fn act(
        &self,
        action: &'static str,
        method: &str,
        arguments: Value,
        limit: Option<Duration>,
        check: &dyn SendCheck,
    ) -> Result<Vec<u8>, EngineError>;
    /// Transmission's words fit to keep: no key and nothing of `link`.
    fn words(&self, said: &str, link: &str) -> String;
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

/// The category of a torrent: its first label that is no word of Singularr's own.
fn category_of(labels: &[String]) -> Option<String> {
    labels
        .iter()
        .map(|l| l.trim())
        .find(|l| !l.is_empty() && *l != TAG && !is_mark(l))
        .map(str::to_string)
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
    let save_path = t
        .download_dir
        .map(|d| d.trim().to_string())
        .filter(|d| !d.is_empty());
    ClientDownload {
        download_id: hash.to_ascii_uppercase(),
        id: hash,
        protocol: Protocol::Torrent,
        category: category_of(&t.labels),
        status: status_of(t.status, progress, t.is_stalled, t.error),
        state: state_word(t.status).to_string(),
        progress,
        size_bytes: size,
        downloaded_bytes: t.left_until_done.map(|left| (size - left).max(0)),
        added_at: unix(t.added_date),
        completed_at: unix(t.done_date),
        content_path: crate::own_content(save_path.as_deref(), &t.name, progress),
        save_path,
        name: t.name,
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

/// What an add's answer holds: the torrent it became, or the one of that hash it held already.
#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
struct AddAnswer {
    torrent_added: Option<AddedTorrent>,
    torrent_duplicate: Option<AddedTorrent>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AddedTorrent {
    #[serde(default)]
    hash_string: String,
}

impl Transmission {
    fn not_sent(&self, message: String) -> EngineError {
        EngineError::NotSent {
            engine: self.id.clone(),
            message,
        }
    }

    async fn torrents(&self) -> Result<Vec<RawTorrent>, EngineError> {
        Ok(self
            .arguments::<Arguments>(TORRENT_GET, FIELDS)
            .await?
            .torrents)
    }

    /// The version of its RPC.
    async fn rpc_version(&self) -> Result<i64, EngineError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "kebab-case")]
        struct Version {
            rpc_version: i64,
        }
        let said: Version = self.arguments(SESSION_GET, VERSION_FIELDS).await?;
        Ok(said.rpc_version)
    }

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

    /// Whether an act's answer is a yes. Its no is a clear one, in its words.
    fn done(&self, body: &[u8]) -> Result<(), EngineError> {
        let answer: Answer<Value> =
            serde_json::from_slice(body).map_err(|e| EngineError::Decode {
                engine: self.id.clone(),
                what: "answer",
                message: e.to_string(),
            })?;
        if answer.result == "success" {
            return Ok(());
        }
        Err(self.not_sent(self.endpoint.words(&answer.result, "")))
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
        Ok(self.torrents().await?.into_iter().map(download).collect())
    }

    fn adds(&self) -> bool {
        true
    }

    /// The `grab` act. Two reads come first: its version, and whether it holds a torrent of the
    /// release's hash already. The answer names the torrent. Labels version 3 left out of the add
    /// follow in a call of their own.
    async fn add(&self, release: &AddRelease, check: &dyn SendCheck) -> Result<Added, EngineError> {
        let file = crate::file_of(release, crate::TORRENT).map(base64);
        let link = match &file {
            Some(_) => String::new(),
            None => crate::link_of(&release.url, true).ok_or_else(|| {
                self.not_sent("the link is no web address and no magnet".to_string())
            })?,
        };
        let not_sent = |e: EngineError| self.not_sent(e.to_string());
        let version = self.rpc_version().await.map_err(not_sent)?;
        if release.category.is_some() && version < LABELS {
            return Ok(Added::Refused(
                "Categories need Transmission 3 or later".to_string(),
            ));
        }
        if let Some(hash) = &release.info_hash {
            let held = self.torrents().await.map_err(not_sent)?;
            if held
                .iter()
                .any(|t| t.hash_string.trim().eq_ignore_ascii_case(hash))
            {
                return Ok(Added::Already);
            }
        }
        let labels: Vec<&str> = release
            .category
            .iter()
            .chain(&release.tags)
            .map(|l| l.trim())
            .filter(|l| !l.is_empty())
            .collect();
        let body = self
            .endpoint
            .act(
                GRAB,
                TORRENT_ADD,
                match &file {
                    Some(file) => json!({"metainfo": file, "labels": labels}),
                    None => json!({"filename": link, "labels": labels}),
                },
                Some(ADD_LIMIT),
                check,
            )
            .await?;
        let Ok(answer) = serde_json::from_slice::<Answer<AddAnswer>>(&body) else {
            return Ok(Added::Unclear);
        };
        if answer.result != "success" {
            return Ok(Added::Refused(self.endpoint.words(&answer.result, &link)));
        }
        let hash = match answer.arguments {
            Some(AddAnswer {
                torrent_duplicate: Some(_),
                ..
            }) => return Ok(Added::Already),
            Some(AddAnswer {
                torrent_added: Some(t),
                ..
            }) if is_hash(t.hash_string.trim()) => t.hash_string.trim().to_string(),
            _ => return Ok(Added::Unclear),
        };
        if (LABELS..LABELS_WITH_ADD).contains(&version) {
            // The torrent is in. Without its labels its import waits for its category.
            let _ = self
                .endpoint
                .act(
                    GRAB,
                    TORRENT_SET,
                    json!({"ids": [hash], "labels": labels}),
                    None,
                    check,
                )
                .await;
        }
        Ok(Added::Taken { id: Some(hash) })
    }

    /// The torrents these grabs became, each by its mark, else by the hash its add answered or
    /// its release names. One read for them all.
    async fn added(
        &self,
        lookups: &[AddedLookup],
    ) -> Result<Vec<Option<AddedDownload>>, EngineError> {
        if !crate::names_any(lookups) {
            return Ok(vec![None; lookups.len()]);
        }
        let torrents = self.torrents().await?;
        let held: Vec<Held<'_>> = torrents
            .iter()
            .map(|t| Held {
                hash: &t.hash_string,
                state: state_word(t.status),
                words: &t.labels,
            })
            .collect();
        Ok(lookups
            .iter()
            .map(|l| crate::torrent_of(&held, l))
            .collect())
    }

    /// A grab's mark taken off its torrent: every other label stays. A word that is no mark is
    /// never looked for, and a mark no torrent carries needs no call.
    async fn unmark(&self, mark: &str, check: &dyn SendCheck) -> Result<(), EngineError> {
        if !is_mark(mark) {
            return Err(self.not_sent("the label is no mark of a grab".to_string()));
        }
        let torrents = self
            .torrents()
            .await
            .map_err(|e| self.not_sent(e.to_string()))?;
        let Some(t) = torrents
            .iter()
            .find(|t| t.labels.iter().any(|l| l.trim() == mark))
        else {
            return Ok(());
        };
        let left: Vec<&str> = t
            .labels
            .iter()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty() && *l != mark)
            .collect();
        if left.is_empty() || !is_hash(t.hash_string.trim()) {
            return Ok(());
        }
        let body = self
            .endpoint
            .act(
                GRAB,
                TORRENT_SET,
                json!({"ids": [t.hash_string.trim()], "labels": left}),
                None,
                check,
            )
            .await?;
        self.done(&body)
    }

    fn removes(&self) -> bool {
        true
    }

    /// The `remove-download` act: one torrent by its whole hash, its files with it. A read first
    /// gets the session. Anything that is no whole hash is never sent.
    async fn remove(&self, id: &str, check: &dyn SendCheck) -> Result<(), EngineError> {
        if !is_hash(id) {
            return Err(self.not_sent("the download has no torrent hash".to_string()));
        }
        self.rpc_version()
            .await
            .map_err(|e| self.not_sent(e.to_string()))?;
        let body = self
            .endpoint
            .act(
                REMOVE,
                TORRENT_REMOVE,
                json!({"ids": [id], "delete-local-data": true}),
                None,
                check,
            )
            .await?;
        self.done(&body)
    }
}
