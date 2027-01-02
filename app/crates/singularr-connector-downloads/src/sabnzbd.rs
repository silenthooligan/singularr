//! The SABnzbd adapter (its API) behind [`DownloadClient`].
//!
//! The adapter reads the queue, recent history, the categories and the configured completed
//! folder from the shared API path. The outbound policy limits the query keys for each mode. One
//! act, `grab`: a release added by its link (`mode=addurl` with `name`, `cat`, `nzbname`,
//! `output` and `apikey` alone), passed only while the action's access is `act`. SABnzbd fetches
//! the link itself.
//!
//! The key travels in the query string, as SABnzbd wants it, and so does an added release's link.
//! Neither reaches a log line or an error. `core::outbound` logs the path without the query.
//! Every error this adapter returns has the key and the link replaced.

use crate::history_window;
use chrono::{DateTime, Utc};
use serde_json::Value;
use singularr_sdk::async_trait;
use singularr_sdk::http::{Calls, QueryValue, SendCheck};
use singularr_sdk::kinds::{
    AddRelease, Added, AddedDownload, AddedLookup, ClientDownload, ClientListing, DownloadClient,
    DownloadStatus, EngineError, Protocol,
};
use singularr_sdk::read::{number, safe_name, text, unix};

/// The type of the integration.
pub const KIND: &str = "sabnzbd";
/// Where the API answers, below the address.
pub const API_PATH: &str = "/api";
/// History jobs asked for each pass, newest first. When the history holds more, the window's
/// edge is the oldest job read.
pub const HISTORY_LIMIT: u32 = 100;

pub use crate::USENET_ACTIONS as ACTIONS;

/// The category SABnzbd files a job under when it names none of its own.
pub const DEFAULT_CATEGORY: &str = "*";

/// The part an NZB goes in.
pub const FILE_PART: &str = "name";

/// Restrict GETs to the fields used by each read mode. The add by its link is a GET too: it passes
/// in its one form, every key once and no other, while `grab` acts. An NZB goes by a POST with the
/// same keys but the link.
pub fn calls() -> Calls {
    Calls::default()
        .act_query(
            "grab",
            singularr_sdk::http::Method::Get,
            API_PATH,
            &[
                ("mode", QueryValue::OneOf(&["addurl"])),
                ("name", QueryValue::Text),
                ("cat", QueryValue::Text),
                ("nzbname", QueryValue::Text),
                ("output", QueryValue::OneOf(&["json"])),
                ("apikey", QueryValue::Text),
            ],
        )
        .act_file_with(
            "grab",
            singularr_sdk::http::Method::Post,
            API_PATH,
            FILE_PART,
            &[],
            &[
                ("mode", QueryValue::OneOf(&["addfile"])),
                ("cat", QueryValue::Text),
                ("nzbname", QueryValue::Text),
                ("output", QueryValue::OneOf(&["json"])),
                ("apikey", QueryValue::Text),
            ],
        )
        .get_only(
            API_PATH,
            "mode",
            &["queue", "history", "get_cats"],
            &["output", "apikey", "limit"],
        )
        .get_exact(
            API_PATH,
            &[
                ("mode", "get_config"),
                ("section", "misc"),
                ("keyword", "complete_dir"),
            ],
            &["output", "apikey"],
        )
}

#[async_trait]
pub trait Endpoint: Send + Sync {
    async fn get(&self, mode: &str, extra: &str) -> Result<Value, EngineError>;
    async fn add(&self, release: &AddRelease, check: &dyn SendCheck) -> Result<Added, EngineError>;
}

pub struct Sabnzbd {
    id: String,
    endpoint: std::sync::Arc<dyn Endpoint>,
    pub now: fn() -> chrono::DateTime<chrono::Utc>,
}

impl Sabnzbd {
    pub fn new(id: String, endpoint: std::sync::Arc<dyn Endpoint>) -> Self {
        Self {
            id,
            endpoint,
            now: chrono::Utc::now,
        }
    }
}

/// What SABnzbd's "MB" is: a mebibyte.
const MB: f64 = 1_048_576.0;

/// Where a queue job stands, from SABnzbd's word for it.
pub fn queue_status(word: &str) -> DownloadStatus {
    match word {
        "Downloading" | "Fetching" => DownloadStatus::Downloading,
        "Paused" => DownloadStatus::Paused,
        "Checking" => DownloadStatus::Checking,
        // Waiting its turn, waiting to be propagated to the servers, fetching its NZB.
        _ => DownloadStatus::Queued,
    }
}

/// Where a history job stands, from SABnzbd's word for it.
pub fn history_status(word: &str) -> DownloadStatus {
    match word {
        "Completed" => DownloadStatus::Completed,
        "Failed" => DownloadStatus::Failed,
        "QuickCheck" | "Verifying" | "Repairing" => DownloadStatus::Checking,
        // Extra par2 files of a repair.
        "Fetching" => DownloadStatus::Downloading,
        // Waiting for post-processing, unpacking, moving, its script running.
        _ => DownloadStatus::Unpacking,
    }
}

/// `H:MM:SS`, or `D:HH:MM:SS`, as seconds.
pub fn seconds_left(text: &str) -> Option<i64> {
    let mut total: i64 = 0;
    let parts: Vec<&str> = text.trim().split(':').collect();
    if !(3..=4).contains(&parts.len()) {
        return None;
    }
    let scale: &[i64] = if parts.len() == 4 {
        &[86_400, 3_600, 60, 1]
    } else {
        &[3_600, 60, 1]
    };
    for (part, unit) in parts.iter().zip(scale) {
        total += part.parse::<i64>().ok()? * unit;
    }
    Some(total)
}

fn int(v: &Value, key: &str) -> Option<i64> {
    v.get(key).and_then(number).map(|n| n as i64)
}

fn category(v: &Value, key: &str) -> Option<String> {
    // `*` is SABnzbd's default category: no category of its own.
    text(v.get(key)).filter(|c| c != "*")
}

/// One job of the queue. `speed` is the queue's rate, given to the job that downloads when it
/// is the only one. A job still fetching its NZB (`Grabbing`) is none yet.
fn queue_job(v: &Value, speed: Option<i64>) -> Option<ClientDownload> {
    let id = text(v.get("nzo_id"))?;
    let word = text(v.get("status")).unwrap_or_default();
    if word == "Grabbing" {
        return None;
    }
    let status = queue_status(&word);
    let mb = v.get("mb").and_then(number).unwrap_or(0.0).max(0.0);
    let left = v
        .get("mbleft")
        .and_then(number)
        .unwrap_or(mb)
        .clamp(0.0, mb);
    let progress = if mb > 0.0 {
        (mb - left) / mb
    } else {
        v.get("percentage").and_then(number).unwrap_or(0.0) / 100.0
    };
    let downloading = status == DownloadStatus::Downloading;
    Some(ClientDownload {
        download_id: id.to_ascii_uppercase(),
        id,
        protocol: Protocol::Usenet,
        name: safe_name(&text(v.get("filename")).unwrap_or_default()),
        category: category(v, "cat"),
        status,
        state: word,
        progress: progress.clamp(0.0, 1.0),
        size_bytes: (mb * MB).round() as i64,
        downloaded_bytes: Some(((mb - left) * MB).round() as i64),
        added_at: unix(int(v, "time_added")),
        completed_at: None,
        save_path: None,
        content_path: None,
        speed: speed
            .filter(|_| downloading)
            .map(|s| i32::try_from(s).unwrap_or(i32::MAX)),
        upload_speed: None,
        eta: text(v.get("timeleft"))
            .and_then(|t| seconds_left(&t))
            .filter(|s| downloading && *s > 0)
            .map(|s| i32::try_from(s).unwrap_or(i32::MAX)),
        tracker: None,
        seeds: None,
        peers: None,
        ratio: None,
        seeding_seconds: 0,
    })
}

/// When SABnzbd added a job: its `time_added`. Older versions do not say it of a job in the
/// history: it was added as long before it ended as it took.
fn added_at(v: &Value) -> Option<DateTime<Utc>> {
    unix(int(v, "time_added")).or_else(|| {
        let completed = unix(int(v, "completed"))?;
        let spent = int(v, "download_time").unwrap_or(0) + int(v, "postproc_time").unwrap_or(0);
        Some(completed - chrono::Duration::seconds(spent.max(0)))
    })
}

/// One job of the history.
pub fn history_job(v: &Value) -> Option<ClientDownload> {
    let id = text(v.get("nzo_id"))?;
    let word = text(v.get("status")).unwrap_or_default();
    let status = history_status(&word);
    let size = int(v, "bytes").unwrap_or(0).max(0);
    let completed = unix(int(v, "completed"));
    let added = added_at(v);
    Some(ClientDownload {
        download_id: id.to_ascii_uppercase(),
        id,
        protocol: Protocol::Usenet,
        name: safe_name(&text(v.get("name")).unwrap_or_default()),
        category: category(v, "category"),
        status,
        state: word,
        // A job in the history is past its download: completed, failed, or being worked on.
        // What arrived of a failed one is `downloaded_bytes`.
        progress: 1.0,
        size_bytes: size,
        downloaded_bytes: int(v, "downloaded").filter(|n| *n >= 0),
        added_at: added,
        completed_at: completed
            .filter(|_| matches!(status, DownloadStatus::Completed | DownloadStatus::Failed)),
        save_path: text(v.get("storage")).or_else(|| text(v.get("path"))),
        // Where the job's files are once it is done: its `storage`, never the folder it was
        // downloaded in.
        content_path: text(v.get("storage")),
        speed: None,
        upload_speed: None,
        eta: None,
        tracker: None,
        seeds: None,
        peers: None,
        ratio: None,
        seeding_seconds: 0,
    })
}

/// The jobs of both answers: the queue's, then those of the history's window that the queue
/// does not hold. The history held only part of SABnzbd's when it counts more jobs
/// (`noofslots`) than it lists.
pub fn jobs(queue: &Value, history: &Value, now: DateTime<Utc>) -> ClientListing {
    let q = &queue["queue"];
    let slots = q["slots"].as_array().cloned().unwrap_or_default();
    let downloading = slots
        .iter()
        .filter(|s| s["status"].as_str() == Some("Downloading"))
        .count();
    // The queue's rate is in KB/s; it is one job's when one job downloads.
    let speed = q
        .get("kbpersec")
        .and_then(number)
        .filter(|_| downloading == 1)
        .map(|kb| (kb * 1024.0).round() as i64);
    let mut out: Vec<ClientDownload> = slots.iter().filter_map(|s| queue_job(s, speed)).collect();
    let listed = history["history"]["slots"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let cut = history["history"]
        .get("noofslots")
        .and_then(number)
        .is_some_and(|total| total > listed.len() as f64);
    let (done, edge) = history_window(
        listed.iter().filter_map(history_job).collect(),
        now,
        HISTORY_LIMIT as usize,
        cut,
    );
    for job in done {
        if !out.iter().any(|o| o.id == job.id) {
            out.push(job);
        }
    }
    ClientListing {
        downloads: out,
        finished_since: Some(edge),
    }
}

/// What SABnzbd answered an add with. `status: true` with the job's id is a yes; `status: false`
/// is its no, in its words with the key and the link left out; a 5xx or an answer that is not
/// its JSON cannot tell.
pub fn parse_add(
    res: &singularr_sdk::http::OutResponse,
    redact: impl FnOnce(&str) -> String,
) -> Added {
    if res.status == 401 || res.status == 403 {
        return Added::Refused("API key refused".to_string());
    }
    if res.status >= 500 {
        return Added::Unclear;
    }
    if !res.ok() {
        return Added::Refused(format!("Refused ({})", res.status));
    }
    let Ok(answer) = serde_json::from_slice::<Value>(&res.body) else {
        return Added::Unclear;
    };
    match answer.get("status").and_then(Value::as_bool) {
        Some(true) => Added::Taken {
            id: answer["nzo_ids"]
                .as_array()
                .and_then(|ids| ids.first())
                .and_then(Value::as_str)
                .map(str::to_string)
                .filter(|id| !id.trim().is_empty()),
        },
        Some(false) => {
            let said = answer
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or_default();
            Added::Refused(redact(said))
        }
        None => Added::Unclear,
    }
}

/// How long before the send a job's time may be and the job still be the send's: SABnzbd writes
/// whole seconds, by a clock of its own.
const SEND_SLACK_SECS: i64 = 2;

/// The job a lookup names among SABnzbd's slots: by the id it gave, else by the exact name and
/// category among the jobs added since the send that no other grab names, one job alone. An
/// older job of the same release, or one another grab took, is never this one's.
pub fn find_added(slots: &[Value], lookup: &AddedLookup) -> Option<AddedDownload> {
    let found = |v: &Value| AddedDownload {
        download_id: text(v.get("nzo_id"))
            .unwrap_or_default()
            .to_ascii_uppercase(),
        state: text(v.get("status")).unwrap_or_default(),
    };
    if let Some(id) = &lookup.id {
        return slots
            .iter()
            .find(|v| text(v.get("nzo_id")).is_some_and(|n| n.eq_ignore_ascii_case(id)))
            .map(found);
    }
    let name = lookup.name.as_deref()?;
    let wanted = lookup.category.as_deref().unwrap_or(DEFAULT_CATEGORY);
    let since = lookup
        .after
        .map(|at| at - chrono::Duration::seconds(SEND_SLACK_SECS));
    let named: Vec<&Value> = slots
        .iter()
        .filter(|v| {
            let Some(id) = text(v.get("nzo_id")) else {
                return false;
            };
            let job = text(v.get("filename")).or_else(|| text(v.get("name")));
            let cat = text(v.get("cat"))
                .or_else(|| text(v.get("category")))
                .unwrap_or_else(|| DEFAULT_CATEGORY.to_string());
            let new = since.is_none_or(|since| added_at(v).is_some_and(|at| at >= since));
            let free = !lookup.taken.iter().any(|t| t.eq_ignore_ascii_case(&id));
            job.as_deref() == Some(name) && cat == wanted && new && free
        })
        .collect();
    match named.as_slice() {
        [one] => Some(found(one)),
        _ => None,
    }
}

impl Sabnzbd {
    async fn get(&self, mode: &str, extra: &str) -> Result<Value, EngineError> {
        self.endpoint.get(mode, extra).await
    }
    /// Every job SABnzbd lists now, a job still fetching its NZB included: its queue's slots, then
    /// its history's.
    async fn slots(&self) -> Result<Vec<Value>, EngineError> {
        let queue = self.get("queue", "").await?;
        let history = self
            .get("history", &format!("&limit={HISTORY_LIMIT}"))
            .await?;
        let mut out: Vec<Value> = queue["queue"]["slots"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        out.extend(
            history["history"]["slots"]
                .as_array()
                .cloned()
                .unwrap_or_default(),
        );
        Ok(out)
    }
}

#[async_trait]
impl DownloadClient for Sabnzbd {
    fn id(&self) -> &str {
        &self.id
    }

    fn kind(&self) -> &'static str {
        KIND
    }

    fn protocol(&self) -> Protocol {
        Protocol::Usenet
    }

    async fn download_folder(&self) -> Result<singularr_sdk::kinds::ReportedFolder, EngineError> {
        // get_config selects a single option's stored value. fullstatus resolves (and may
        // create) its directory as a side effect, so it cannot supply space for a preflight.
        let reply = self
            .get("get_config", "&section=misc&keyword=complete_dir")
            .await?;
        Ok(singularr_sdk::kinds::ReportedFolder {
            path: reply["config"]["misc"]["complete_dir"]
                .as_str()
                .map(str::to_owned),
            ..Default::default()
        })
    }

    async fn downloads(&self) -> Result<Vec<ClientDownload>, EngineError> {
        Ok(self.listing().await?.downloads)
    }

    fn adds(&self) -> bool {
        true
    }

    async fn categories(&self) -> Result<Option<Vec<String>>, EngineError> {
        let reply = self.get("get_cats", "").await?;
        Ok(reply["categories"].as_array().map(|cats| {
            cats.iter()
                .filter_map(Value::as_str)
                .filter(|c| *c != DEFAULT_CATEGORY)
                .map(str::to_string)
                .collect()
        }))
    }

    /// The `grab` act: SABnzbd fetches the link and names the job by the release. Its answer
    /// names the job's id. It goes once `check` allows it.
    async fn add(&self, release: &AddRelease, check: &dyn SendCheck) -> Result<Added, EngineError> {
        self.endpoint.add(release, check).await
    }

    /// The jobs these releases became, each by the id SABnzbd gave it, else by its exact name
    /// and category among the jobs added since its send that no other grab names. One read of
    /// the queue and the history for them all.
    async fn added(
        &self,
        lookups: &[AddedLookup],
    ) -> Result<Vec<Option<AddedDownload>>, EngineError> {
        if lookups.iter().all(|l| l.id.is_none() && l.name.is_none()) {
            return Ok(vec![None; lookups.len()]);
        }
        let slots = self.slots().await?;
        Ok(lookups.iter().map(|l| find_added(&slots, l)).collect())
    }

    async fn listing(&self) -> Result<ClientListing, EngineError> {
        let queue = self.get("queue", "").await?;
        let history = self
            .get("history", &format!("&limit={HISTORY_LIMIT}"))
            .await?;
        if !queue["queue"]["slots"].is_array() || !history["history"]["slots"].is_array() {
            return Err(EngineError::Decode {
                engine: self.id.clone(),
                what: "queue",
                message: "the queue or the history has no list of jobs".to_string(),
            });
        }
        Ok(jobs(&queue, &history, (self.now)()))
    }
}
