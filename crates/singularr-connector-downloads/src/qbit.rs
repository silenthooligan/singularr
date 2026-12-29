//! The qBittorrent adapter (Web API v2) behind [`DownloadClient`].
//!
//! Reads torrents, the categories, the default save path, and the free space reported in the
//! main-data snapshot. One act, `grab`, in two calls, each passed only while the action's
//! access is `act`: a release added by its link (`POST /api/v2/torrents/add`, a multipart body
//! of `urls`, `category` and `tags` alone), and its grab's mark deleted once a read named the
//! torrent (`POST /api/v2/torrents/deleteTags`, `tags` alone). qBittorrent fetches the link
//! itself. The act `remove-download` deletes one torrent, by its whole hash, with its files
//! (`POST /api/v2/torrents/delete`, `hashes` and `deleteFiles` alone). Every torrent of a grab carries its mark, `singularr-` and 16 hexadecimal digits: the
//! mark alone names the torrent, whatever its hash.

use serde::Deserialize;
use singularr_sdk::async_trait;
use singularr_sdk::http::{Body, Calls, Method, OutResponse, Part, SendCheck, encode_component};
use singularr_sdk::kinds::{
    AddRelease, Added, AddedDownload, AddedLookup, ClientDownload, DownloadClient, DownloadStatus,
    EngineError, Protocol,
};
use singularr_sdk::manifest::Action;
use singularr_sdk::read::{count, null_as_default, tracker_host, unix};

/// The type of the download client integration, and the id of the environment form's.
pub const ENGINE_ID: &str = "qbittorrent";
pub const LOGIN_PATH: &str = "/api/v2/auth/login";
pub const TORRENTS_PATH: &str = "/api/v2/torrents/info";
/// Where a release is added: the `grab` act.
pub const ADD_PATH: &str = "/api/v2/torrents/add";
/// Where a grab's mark is deleted once a read named its torrent: the tag goes from the torrent
/// and from qBittorrent's list of tags. Part of the `grab` act.
pub const DELETE_TAGS_PATH: &str = "/api/v2/torrents/deleteTags";
/// Where a torrent is deleted, with its files: the `remove-download` act.
pub const DELETE_PATH: &str = "/api/v2/torrents/delete";
/// The parts of a deletion.
pub const DELETE_PARTS: [&str; 2] = ["hashes", "deleteFiles"];
/// Whether it is connected: `connected`, `firewalled` or `disconnected`.
pub const TRANSFER_PATH: &str = "/api/v2/transfer/info";
/// The categories qBittorrent files torrents under.
pub const CATEGORIES_PATH: &str = "/api/v2/torrents/categories";
pub const SAVE_PATH: &str = "/api/v2/app/defaultSavePath";
pub const MAIN_DATA: &str = "/api/v2/sync/maindata";
/// The parts of an add, each once and no other. A torrent gets a folder of its own whatever the
/// client's layout: qBittorrent 4.3.2 and later read `contentLayout` alone, earlier versions
/// `root_folder` alone.
pub const ADD_PARTS: [&str; 5] = ["urls", "category", "tags", "contentLayout", "root_folder"];
/// What every mark of a grab begins with.
pub const MARK_PREFIX: &str = "singularr-";

/// What Singularr can do to qBittorrent beyond reading it: add a release, and take out one it
/// added.
pub const ACTIONS: &[Action] = &[
    Action {
        id: "grab",
        label: "Add a release",
    },
    Action {
        id: REMOVE,
        label: "Remove a finished or failed download with its files",
    },
];
/// The action that takes a download out of its client.
pub const REMOVE: &str = "remove-download";

/// A torrent's whole hash, version 1 or 2. `all`, a list or anything else names no one torrent.
pub fn is_hash(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The calls qBittorrent is sent beyond GET: the sign-in, and the `grab` act in its two forms,
/// the add and the deletion of its mark.
pub fn calls() -> Calls {
    Calls::default()
        .read(Method::Post, LOGIN_PATH)
        .get(TORRENTS_PATH)
        .get(CATEGORIES_PATH)
        .get(SAVE_PATH)
        .get(MAIN_DATA)
        .get(TRANSFER_PATH)
        .act_parts("grab", Method::Post, ADD_PATH, &ADD_PARTS)
        .act_parts("grab", Method::Post, DELETE_TAGS_PATH, &["tags"])
        .act_parts(REMOVE, Method::Post, DELETE_PATH, &DELETE_PARTS)
}

/// A grab's mark: `singularr-` and 16 hexadecimal digits in lower case. Only such a tag names a
/// torrent, and only such a tag is ever deleted.
pub fn is_mark(tag: &str) -> bool {
    tag.strip_prefix(MARK_PREFIX).is_some_and(|rest| {
        rest.len() == 16
            && rest
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

/// A field of a multipart body: no file name, no content type.
pub fn field(name: &str, value: &str) -> Part {
    Part {
        name: name.to_string(),
        file_name: None,
        content_type: None,
        bytes: value.as_bytes().to_vec(),
    }
}

#[async_trait]
pub trait Endpoint: Send + Sync {
    async fn read(&self, path: &str) -> Result<OutResponse, EngineError>;
    async fn add(&self, body: Body, check: &dyn SendCheck) -> Result<OutResponse, EngineError>;
    async fn unmark(&self, mark: &str, check: &dyn SendCheck) -> Result<(), EngineError>;
    async fn remove(&self, hash: &str, check: &dyn SendCheck) -> Result<(), EngineError>;
}

pub struct Qbit {
    id: String,
    endpoint: std::sync::Arc<dyn Endpoint>,
}

impl Qbit {
    pub fn new(id: String, endpoint: std::sync::Arc<dyn Endpoint>) -> Self {
        Self { id, endpoint }
    }
}

#[derive(Deserialize)]
struct RawTorrent {
    hash: String,
    #[serde(default, deserialize_with = "null_as_default")]
    name: String,
    category: Option<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    state: String,
    #[serde(default, deserialize_with = "null_as_default")]
    progress: f64,
    size: Option<i64>,
    completed: Option<i64>,
    added_on: Option<i64>,
    completion_on: Option<i64>,
    seeding_time: Option<i64>,
    save_path: Option<String>,
    /// The torrent's root folder, or its one file.
    content_path: Option<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    tags: String,
    dlspeed: Option<i64>,
    upspeed: Option<i64>,
    eta: Option<i64>,
    num_seeds: Option<i64>,
    num_leechs: Option<i64>,
    ratio: Option<f64>,
    tracker: Option<String>,
}

/// qBittorrent writes 8640000 seconds (100 days) for a time left it cannot tell.
const ETA_UNKNOWN: i64 = 8_640_000;

/// Where a torrent stands, in the product's words, from qBittorrent's state. A state this
/// adapter does not know reads by the progress. The title page reads these as it read
/// qBittorrent's states before.
pub fn status_of(state: &str, progress: f64) -> DownloadStatus {
    match state {
        "downloading" | "forcedDL" | "forcedMetaDL" => DownloadStatus::Downloading,
        // A torrent waiting for its metadata, or checking the data of a download not complete
        // yet, waits as a queued one does.
        "metaDL" | "queuedDL" | "queuedUP" | "checkingDL" => DownloadStatus::Queued,
        "stalledDL" => DownloadStatus::Stalled,
        "pausedUP" | "stoppedUP" if progress >= 1.0 => DownloadStatus::Completed,
        "pausedDL" | "stoppedDL" | "pausedUP" | "stoppedUP" => DownloadStatus::Paused,
        "uploading" | "forcedUP" | "stalledUP" => DownloadStatus::Seeding,
        "checkingUP" | "checkingResumeData" => DownloadStatus::Checking,
        "moving" => DownloadStatus::Unpacking,
        "error" | "missingFiles" => DownloadStatus::Failed,
        _ if progress >= 1.0 => DownloadStatus::Completed,
        _ => DownloadStatus::Downloading,
    }
}

/// What qBittorrent answered an add with. `Fails.` and a 4xx are its no; a 2xx is a yes; a 409
/// or a 5xx cannot tell.
pub fn add_answer(res: &OutResponse) -> Added {
    match res.status {
        200..=299 if res.text().trim().eq_ignore_ascii_case("fails.") => {
            Added::Refused("Not added".to_string())
        }
        200..=299 => Added::Taken { id: None },
        403 => Added::Refused("Sign-in refused".to_string()),
        415 => Added::Refused("Not a torrent".to_string()),
        409 | 500..=599 => Added::Unclear,
        status => Added::Refused(format!("Refused ({status})")),
    }
}

fn download(t: RawTorrent) -> ClientDownload {
    let progress = t.progress.clamp(0.0, 1.0);
    let hash = t.hash.trim().to_string();
    ClientDownload {
        download_id: hash.to_ascii_uppercase(),
        id: hash,
        protocol: Protocol::Torrent,
        name: t.name,
        category: t
            .category
            .map(|c| c.trim().to_string())
            .filter(|c| !c.is_empty()),
        status: status_of(&t.state, progress),
        state: t.state,
        progress,
        size_bytes: t.size.unwrap_or(0),
        downloaded_bytes: t.completed.filter(|n| *n >= 0),
        added_at: unix(t.added_on),
        completed_at: unix(t.completion_on),
        save_path: t
            .save_path
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty()),
        content_path: t
            .content_path
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty()),
        speed: count(t.dlspeed),
        upload_speed: count(t.upspeed),
        eta: count(t.eta.filter(|e| *e < ETA_UNKNOWN)),
        tracker: t.tracker.as_deref().and_then(tracker_host),
        seeds: count(t.num_seeds),
        peers: count(t.num_leechs),
        ratio: t.ratio.filter(|r| *r >= 0.0),
        seeding_seconds: t.seeding_time.unwrap_or(0).max(0),
    }
}

#[async_trait]
impl DownloadClient for Qbit {
    fn id(&self) -> &str {
        &self.id
    }

    fn kind(&self) -> &'static str {
        ENGINE_ID
    }

    fn protocol(&self) -> Protocol {
        Protocol::Torrent
    }

    async fn download_folder(&self) -> Result<singularr_sdk::kinds::ReportedFolder, EngineError> {
        #[derive(Deserialize)]
        struct Snapshot {
            server_state: Disk,
        }
        #[derive(Deserialize)]
        struct Disk {
            free_space_on_disk: Option<i64>,
        }

        let reply = self.endpoint.read(SAVE_PATH).await?;
        let path = std::str::from_utf8(&reply.body)
            .ok()
            .map(str::trim)
            .map(str::to_owned);
        // Deserialize only server_state. The torrent list and tracker records are discarded.
        let available_bytes = match tokio::time::timeout(
            std::time::Duration::from_secs(2),
            self.endpoint.read(MAIN_DATA),
        )
        .await
        {
            Ok(Ok(reply)) => serde_json::from_slice::<Snapshot>(&reply.body)
                .ok()
                .and_then(|s| s.server_state.free_space_on_disk)
                .and_then(|n| n.try_into().ok()),
            _ => None,
        };
        Ok(singularr_sdk::kinds::ReportedFolder {
            path,
            available_bytes,
            accessible: None,
        })
    }

    async fn downloads(&self) -> Result<Vec<ClientDownload>, EngineError> {
        let raw = self.torrents(TORRENTS_PATH).await?;
        Ok(raw.into_iter().map(download).collect())
    }

    fn adds(&self) -> bool {
        true
    }

    async fn categories(&self) -> Result<Option<Vec<String>>, EngineError> {
        let res = self.endpoint.read(CATEGORIES_PATH).await?;
        let listed: serde_json::Map<String, serde_json::Value> = serde_json::from_slice(&res.body)
            .map_err(|e| EngineError::Decode {
                engine: self.id.clone(),
                what: "categories",
                message: e.to_string(),
            })?;
        Ok(Some(listed.keys().cloned().collect()))
    }

    /// The `grab` act. A read first: it signs in when the session ended, and it finds a torrent
    /// of the release's hash that qBittorrent holds already, which is not added again. A read
    /// that fails sends nothing. The add goes once, with a session, once `check` allows it.
    async fn add(&self, release: &AddRelease, check: &dyn SendCheck) -> Result<Added, EngineError> {
        let not_sent = |e: EngineError| EngineError::NotSent {
            engine: self.id.clone(),
            message: e.to_string(),
        };
        match &release.info_hash {
            Some(hash) => {
                let path = format!("{TORRENTS_PATH}?hashes={}", hash.to_ascii_lowercase());
                let held = self.torrents(&path).await.map_err(not_sent)?;
                if held
                    .iter()
                    .any(|t| t.hash.trim().eq_ignore_ascii_case(hash))
                {
                    return Ok(Added::Already);
                }
            }
            None => {
                self.endpoint
                    .read(CATEGORIES_PATH)
                    .await
                    .map_err(not_sent)?;
            }
        }
        let body = Body::Multipart(vec![
            field("urls", &release.url),
            field("category", release.category.as_deref().unwrap_or_default()),
            field("tags", &release.tags.join(",")),
            field("contentLayout", "Subfolder"),
            field("root_folder", "true"),
        ]);
        let res = self.endpoint.add(body, check).await?;
        Ok(add_answer(&res))
    }

    /// The torrents these grabs became, each by the mark it carries alone: a torrent without a
    /// grab's mark names no grab, whatever its hash. One read for them all: the torrents of the
    /// one mark asked, else every torrent. A mark that two torrents carry names neither.
    async fn added(
        &self,
        lookups: &[AddedLookup],
    ) -> Result<Vec<Option<AddedDownload>>, EngineError> {
        let marks: Vec<Option<&str>> = lookups
            .iter()
            .map(|l| l.mark.as_deref().filter(|m| is_mark(m)))
            .collect();
        let asked: Vec<&str> = marks.iter().flatten().copied().collect();
        let path = match asked.as_slice() {
            [] => return Ok(vec![None; lookups.len()]),
            [one] => format!("{TORRENTS_PATH}?tag={}", encode_component(one)),
            _ => TORRENTS_PATH.to_string(),
        };
        let listed = self.torrents(&path).await?;
        Ok(marks
            .iter()
            .map(|mark| {
                let mark = (*mark)?;
                let carrying: Vec<&RawTorrent> = listed
                    .iter()
                    .filter(|t| t.tags.split(',').any(|tag| tag.trim() == mark))
                    .collect();
                match carrying.as_slice() {
                    [one] => Some(AddedDownload {
                        download_id: one.hash.trim().to_ascii_uppercase(),
                        state: one.state.clone(),
                    }),
                    _ => None,
                }
            })
            .collect())
    }

    /// A grab's mark deleted once a read named its torrent: the tag goes from the torrent and
    /// from qBittorrent's list of tags. A read first signs in. A tag that is no mark is never
    /// sent.
    async fn unmark(&self, mark: &str, check: &dyn SendCheck) -> Result<(), EngineError> {
        let not_sent = |message: String| EngineError::NotSent {
            engine: self.id.clone(),
            message,
        };
        if !is_mark(mark) {
            return Err(not_sent("the tag is no mark of a grab".to_string()));
        }
        self.endpoint
            .read(CATEGORIES_PATH)
            .await
            .map_err(|e| not_sent(e.to_string()))?;
        self.endpoint.unmark(mark, check).await?;
        Ok(())
    }

    fn removes(&self) -> bool {
        true
    }

    /// The `remove-download` act: one torrent by its whole hash, its files with it. A read first
    /// signs in. Anything that is no whole hash is never sent: qBittorrent reads `all` as every
    /// torrent it holds.
    async fn remove(&self, id: &str, check: &dyn SendCheck) -> Result<(), EngineError> {
        let not_sent = |message: String| EngineError::NotSent {
            engine: self.id.clone(),
            message,
        };
        if !is_hash(id) {
            return Err(not_sent("the download has no torrent hash".to_string()));
        }
        self.endpoint
            .read(TRANSFER_PATH)
            .await
            .map_err(|e| not_sent(e.to_string()))?;
        self.endpoint.remove(id, check).await
    }

    async fn connected(&self) -> Result<Option<bool>, EngineError> {
        #[derive(Deserialize)]
        struct Transfer {
            connection_status: Option<String>,
        }
        let res = self.endpoint.read(TRANSFER_PATH).await?;
        let said: Transfer =
            serde_json::from_slice(&res.body).map_err(|e| EngineError::Decode {
                engine: self.id.clone(),
                what: "connection",
                message: e.to_string(),
            })?;
        Ok(said.connection_status.map(|s| s != "disconnected"))
    }
}

impl Qbit {
    async fn torrents(&self, path: &str) -> Result<Vec<RawTorrent>, EngineError> {
        let res = self.endpoint.read(path).await?;
        serde_json::from_slice(&res.body).map_err(|e| EngineError::Decode {
            engine: self.id.clone(),
            what: "torrents",
            message: e.to_string(),
        })
    }
}
