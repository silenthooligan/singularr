//! The NZBGet adapter (its JSON-RPC) behind [`DownloadClient`].
//!
//! Three calls read, each a `POST /jsonrpc` with a method in its body: `listgroups` (the queue),
//! `history` (what left the queue: completed, failed, deleted) and `status` (the download
//! rate: a job's speed and time left come from it). A user name and password, when set, go as
//! HTTP basic authentication.
//!
//! The act `grab` adds a release by its web address (`append`): NZBGet answers at once and
//! fetches the link itself. The grab's mark goes with the job as its `drone` parameter, so the
//! mark is the job's download id, whatever the answer. NZBGet's own look for duplicates is off
//! for the job (`force`): the release was chosen already.
//!
//! NZBGet takes every method on that one path. It takes them as a GET of `/jsonrpc/<method>`
//! too. Its host takes the three reads and the add in its one form, and no GET at all
//! ([`calls`]).
//!
//! A manager that grabs a release with NZBGet gives the job a `drone` parameter and names the
//! download by it. A job's download id is its `drone`. A job added by hand has none: its
//! download id is its `NZBID`.
//!
//! The history is read over the window of [`HISTORY_DAYS`](crate::HISTORY_DAYS)
//! days. A job still fetching its NZB from a link is left out. It holds no download yet. Its
//! name is the link. One whose link gave no NZB is a failed download when it has a `drone`.

use crate::{GRAB, MARK_PREFIX, history_window, is_mark};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use singularr_sdk::async_trait;
use singularr_sdk::http::{BodyRule, Calls, Method, SendCheck};
use singularr_sdk::kinds::{
    AddRelease, Added, AddedDownload, AddedLookup, ClientDownload, ClientListing, DownloadClient,
    DownloadStatus, EngineError, Protocol,
};
use singularr_sdk::read::{base64, safe_name, text, unix};

/// The type of the integration.
pub const KIND: &str = "nzbget";
/// Where the JSON-RPC answers, below the address.
pub const RPC_PATH: &str = "/jsonrpc";
/// The methods that only read.
pub const METHODS: &[&str] = &["listgroups", "history", "status"];
/// The method of the `grab` act.
pub const APPEND: &str = "append";
/// History jobs kept each pass, newest first. When the window holds more, its edge is the
/// oldest job kept.
pub const HISTORY_LIMIT: usize = 100;

pub use crate::USENET_ACTIONS as ACTIONS;

/// The parameter a manager names its downloads by.
const DRONE: &str = "drone";

/// The calls NZBGet is sent: its JSON-RPC with one of the three reading methods, the add of a
/// web address that carries a grab's mark, and no GET. Any other append, editing the queue,
/// pausing, saving the configuration or shutting down through the same path is refused. So is a
/// method named in a GET's path.
///
/// NZBGet finds the method by searching the body's text for the first `"method"`. A body
/// passes with `method`, `params` and `id` alone, its parameters plain values, `"method"`
/// written once, and no escape: the method NZBGet finds is then the one the rule read.
pub fn calls() -> Calls {
    let of = |methods: &[&str], params: usize| {
        BodyRule::new()
            .one_of("/method", methods)
            .only("", &["method", "params", "id"])
            .scalars("/params", params)
            .written_once("\"method\"")
            .plain()
    };
    ["http://", "https://", FILE_START]
        .into_iter()
        .fold(Calls::default(), |calls, scheme| {
            calls.act_with(
                GRAB,
                Method::Post,
                RPC_PATH,
                of(&[APPEND], 11)
                    .starts_with("/params/1", scheme)
                    .equals("/params/8", json!(FORCE))
                    .equals("/params/9", json!(DRONE))
                    .starts_with("/params/10", MARK_PREFIX),
            )
        })
        .read_with(Method::Post, RPC_PATH, of(METHODS, 2))
        .no_get()
}

/// What an NZB begins with in base64: its first byte is `<`.
const FILE_START: &str = "P";

/// How NZBGet judges a job it may hold already: not at all.
const FORCE: &str = "force";

/// A release's name as its job's: no quotation mark, no backslash and no control character,
/// which NZBGet's reader would need an escape for.
fn job_name(name: &str) -> String {
    let plain: String = name
        .chars()
        .map(|c| {
            if c.is_control() || c == '"' || c == '\\' {
                ' '
            } else {
                c
            }
        })
        .collect();
    format!("{}.nzb", plain.trim())
}

/// The job of either list that carries a grab's mark, whatever became of it.
pub fn find_added(jobs: &[&Value], mark: &str) -> Option<AddedDownload> {
    jobs.iter()
        .find(|v| drone(v).is_some_and(|d| d.eq_ignore_ascii_case(mark)))
        .map(|v| AddedDownload {
            download_id: mark.to_ascii_uppercase(),
            state: text(v.get("Status")).unwrap_or_default(),
        })
}

#[async_trait]
pub trait Endpoint: Send + Sync {
    async fn request(&self, method: &str, params: Value) -> Result<Value, EngineError>;
    /// One call of the act `action`, sent once `check` allows it.
    async fn act(
        &self,
        action: &'static str,
        method: &str,
        params: Value,
        check: &dyn SendCheck,
    ) -> Result<Value, EngineError>;
    /// NZBGet's words fit to keep: no password and nothing of `link`.
    fn words(&self, said: &str, link: &str) -> String;
}

pub struct Nzbget {
    id: String,
    endpoint: std::sync::Arc<dyn Endpoint>,
    pub now: fn() -> chrono::DateTime<chrono::Utc>,
}

impl Nzbget {
    pub fn new(id: String, endpoint: std::sync::Arc<dyn Endpoint>) -> Self {
        Self {
            id,
            endpoint,
            now: chrono::Utc::now,
        }
    }
}

/// A 64-bit size NZBGet gives as two 32-bit halves: `FileSizeHi` and `FileSizeLo`.
pub fn size(v: &Value, name: &str) -> i64 {
    let half = |part: &str| {
        v.get(format!("{name}{part}"))
            .and_then(Value::as_u64)
            .unwrap_or(0)
    };
    i64::try_from((half("Hi") << 32) | half("Lo")).unwrap_or(i64::MAX)
}

/// A job's `drone` parameter.
fn drone(v: &Value) -> Option<String> {
    v["Parameters"].as_array().and_then(|params| {
        params
            .iter()
            .find(|p| p["Name"].as_str() == Some(DRONE))
            .and_then(|p| text(p.get("Value")))
    })
}

/// The download id of a job: its `drone` parameter, else its `NZBID`, upper case.
fn download_id(v: &Value, nzb_id: &str) -> String {
    drone(v)
        .unwrap_or_else(|| nzb_id.to_string())
        .to_ascii_uppercase()
}

/// Where a queue job stands, from NZBGet's word for it.
pub fn queue_status(word: &str) -> DownloadStatus {
    match word {
        "DOWNLOADING" => DownloadStatus::Downloading,
        "PAUSED" => DownloadStatus::Paused,
        "LOADING_PARS" | "VERIFYING_SOURCES" | "REPAIRING" | "VERIFYING_REPAIRED" => {
            DownloadStatus::Checking
        }
        "PP_QUEUED"
        | "RENAMING"
        | "UNPACKING"
        | "MOVING"
        | "EXECUTING_SCRIPT"
        | "POST_UNPACK_RENAMING"
        | "PP_FINISHED" => DownloadStatus::Unpacking,
        // Waiting its turn, or fetching its NZB from a URL.
        _ => DownloadStatus::Queued,
    }
}

/// Where a history job stands, from the first part of NZBGet's status: `SUCCESS/ALL`.
pub fn history_status(word: &str) -> DownloadStatus {
    match word.split('/').next().unwrap_or_default() {
        "SUCCESS" | "WARNING" => DownloadStatus::Completed,
        _ => DownloadStatus::Failed,
    }
}

/// The parts of a job both lists share.
fn job(v: &Value, status: DownloadStatus, word: String) -> Option<ClientDownload> {
    let nzb_id = v.get("NZBID").and_then(Value::as_i64)?.to_string();
    Some(ClientDownload {
        download_id: download_id(v, &nzb_id),
        id: nzb_id,
        protocol: Protocol::Usenet,
        name: safe_name(
            &text(v.get("NZBName"))
                .or_else(|| text(v.get("Name")))
                .unwrap_or_default(),
        ),
        category: text(v.get("Category")),
        status,
        state: word,
        progress: 0.0,
        size_bytes: size(v, "FileSize"),
        downloaded_bytes: None,
        added_at: None,
        completed_at: None,
        save_path: text(v.get("FinalDir")).or_else(|| text(v.get("DestDir"))),
        content_path: None,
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

/// One job of the queue. `rate` is NZBGet's download rate, given to the job that downloads
/// when it is the only one. A job still fetching its NZB from a link (`Kind` `URL`) is none
/// yet.
pub fn queue_job(v: &Value, rate: Option<i64>) -> Option<ClientDownload> {
    if v.get("Kind").and_then(Value::as_str) == Some("URL") {
        return None;
    }
    let word = text(v.get("Status")).unwrap_or_default();
    let status = queue_status(&word);
    let mut d = job(v, status, word)?;
    let left = size(v, "RemainingSize").min(d.size_bytes);
    let done = (d.size_bytes - left).max(0);
    d.downloaded_bytes = Some(done);
    // Past the download, the job holds all it needs; what is left are par2 files kept for a
    // repair.
    d.progress = match status {
        DownloadStatus::Checking | DownloadStatus::Unpacking => 1.0,
        _ if d.size_bytes > 0 => done as f64 / d.size_bytes as f64,
        _ => 0.0,
    };
    if status == DownloadStatus::Downloading
        && let Some(rate) = rate.filter(|r| *r > 0)
    {
        d.speed = Some(i32::try_from(rate).unwrap_or(i32::MAX));
        d.eta = Some(i32::try_from(left / rate).unwrap_or(i32::MAX));
    }
    Some(d)
}

/// One job of the history. A job deleted by hand is gone for good, as the managers read it,
/// and is left out. So is a link that never became a job, unless whoever added it named it.
pub fn history_job(v: &Value) -> Option<ClientDownload> {
    let word = text(v.get("Status")).unwrap_or_default();
    let status = history_status(&word);
    let a_job = match v.get("Kind").and_then(Value::as_str) {
        None | Some("NZB") => true,
        Some("URL") => status == DownloadStatus::Failed && drone(v).is_some(),
        Some(_) => false,
    };
    if word == "DELETED/MANUAL" || !a_job {
        return None;
    }
    let mut d = job(v, status, word)?;
    // A job in the history is past its download, completed or failed. What arrived of a
    // failed one is `downloaded_bytes`.
    d.progress = 1.0;
    d.downloaded_bytes = Some(size(v, "DownloadedSize").min(d.size_bytes));
    d.completed_at = unix(v.get("HistoryTime").and_then(Value::as_i64));
    // The folder a finished job ends in is its own.
    d.content_path = d
        .save_path
        .clone()
        .filter(|_| status == DownloadStatus::Completed);
    Some(d)
}

/// The jobs of the three answers' results: the queue's, then those of the history's window.
/// NZBGet gives its whole history.
pub fn jobs(groups: &Value, history: &Value, status: &Value, now: DateTime<Utc>) -> ClientListing {
    let groups = groups.as_array().map(Vec::as_slice).unwrap_or_default();
    let downloading = groups
        .iter()
        .filter(|g| g["Status"].as_str() == Some("DOWNLOADING"))
        .count();
    let rate = status
        .get("DownloadRate")
        .and_then(Value::as_i64)
        .filter(|_| downloading == 1 && status["DownloadPaused"].as_bool() != Some(true));
    let mut out: Vec<ClientDownload> = groups.iter().filter_map(|g| queue_job(g, rate)).collect();
    let (done, edge) = history_window(
        history
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .filter_map(history_job)
            .collect(),
        now,
        HISTORY_LIMIT,
        false,
    );
    for d in done {
        if !out.iter().any(|o| o.id == d.id) {
            out.push(d);
        }
    }
    ClientListing {
        downloads: out,
        finished_since: Some(edge),
    }
}

impl Nzbget {
    /// One method's result.
    async fn call(&self, method: &str, params: Value) -> Result<Value, EngineError> {
        let mut answer = self.endpoint.request(method, params).await?;
        if let Some(error) = answer.get("error").filter(|e| !e.is_null()) {
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("an error")
                .to_string();
            return Err(EngineError::Decode {
                engine: self.id.clone(),
                what: "answer",
                message: format!("{method} answered {message}"),
            });
        }
        Ok(answer
            .get_mut("result")
            .map(Value::take)
            .unwrap_or(Value::Null))
    }
}

pub fn nzb_free_bytes(status: &Value) -> Option<u64> {
    let hi = status["FreeDiskSpaceHi"]
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())?;
    let lo = status["FreeDiskSpaceLo"].as_i64()?;
    // Some RPC implementations serialize the low word as a signed 32-bit integer.
    let lo = u32::try_from(lo)
        .ok()
        .or_else(|| i32::try_from(lo).ok().map(|n| n as u32))?;
    Some((u64::from(hi) << 32) | u64::from(lo))
}

#[async_trait]
impl DownloadClient for Nzbget {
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
        // Status reports space on DestDir. Reading the entire configuration for its name
        // would also retrieve unrelated credentials.
        let status = self.call("status", json!([])).await?;
        let available_bytes = nzb_free_bytes(&status);
        Ok(singularr_sdk::kinds::ReportedFolder {
            available_bytes,
            ..Default::default()
        })
    }

    fn adds(&self) -> bool {
        true
    }

    /// The `grab` act: the release's web address with its name, its category and its mark. The
    /// answer is the job's number.
    async fn add(&self, release: &AddRelease, check: &dyn SendCheck) -> Result<Added, EngineError> {
        let not_sent = |message: &str| EngineError::NotSent {
            engine: self.id.clone(),
            message: message.to_string(),
        };
        // NZBGet reads what is no web address as the NZB itself, in base64.
        let (content, link) = match crate::file_of(release, crate::NZB) {
            Some(file) => (base64(file), String::new()),
            None => {
                let link = crate::link_of(&release.url, false)
                    .ok_or_else(|| not_sent("the link is no web address"))?;
                (link.clone(), link)
            }
        };
        if !is_mark(&release.mark) {
            return Err(not_sent("the release has no mark"));
        }
        let category = release.category.as_deref().unwrap_or_default().trim();
        if category.contains(['"', '\\']) || category.chars().any(char::is_control) {
            return Err(not_sent("the category holds a character it cannot take"));
        }
        let params = json!([
            job_name(&release.name),
            content,
            category,
            0,
            false,
            false,
            "",
            0,
            FORCE,
            DRONE,
            release.mark,
        ]);
        let answer = self.endpoint.act(GRAB, APPEND, params, check).await?;
        if let Some(error) = answer.get("error").filter(|e| !e.is_null()) {
            let said = error.get("message").and_then(Value::as_str);
            return Ok(Added::Refused(
                self.endpoint.words(said.unwrap_or_default(), &link),
            ));
        }
        Ok(match answer.get("result").and_then(Value::as_i64) {
            Some(1..) => Added::Taken {
                id: Some(release.mark.clone()),
            },
            Some(_) => Added::Refused("Not added".to_string()),
            None => Added::Unclear,
        })
    }

    /// The jobs these grabs became, each by its mark, a job still fetching its link included. One
    /// read of the queue and the history for them all.
    async fn added(
        &self,
        lookups: &[AddedLookup],
    ) -> Result<Vec<Option<AddedDownload>>, EngineError> {
        let marks: Vec<Option<&str>> = lookups
            .iter()
            .map(|l| l.mark.as_deref().filter(|m| is_mark(m)))
            .collect();
        if marks.iter().all(Option::is_none) {
            return Ok(vec![None; lookups.len()]);
        }
        let groups = self.call("listgroups", json!([0])).await?;
        let history = self.call("history", json!([false])).await?;
        let jobs: Vec<&Value> = [&groups, &history]
            .into_iter()
            .filter_map(Value::as_array)
            .flatten()
            .collect();
        Ok(marks
            .into_iter()
            .map(|mark| find_added(&jobs, mark?))
            .collect())
    }

    async fn downloads(&self) -> Result<Vec<ClientDownload>, EngineError> {
        Ok(self.listing().await?.downloads)
    }

    async fn listing(&self) -> Result<ClientListing, EngineError> {
        let groups = self.call("listgroups", json!([0])).await?;
        let history = self.call("history", json!([false])).await?;
        let status = self.call("status", json!([])).await?;
        if !groups.is_array() || !history.is_array() {
            return Err(EngineError::Decode {
                engine: self.id.clone(),
                what: "queue",
                message: "the queue or the history is no list".to_string(),
            });
        }
        Ok(jobs(&groups, &history, &status, (self.now)()))
    }
}
