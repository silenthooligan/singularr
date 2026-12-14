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

use super::access::Action;
use super::clients::{history_window, number, safe_name, text, unix};
use super::{
    AddRelease, Added, AddedDownload, AddedLookup, ClientDownload, ClientListing, DownloadClient,
    DownloadStatus, EngineError, Protocol,
};
use crate::core::config::DownloadClientConfig;
use crate::core::outbound::{
    Calls, OutRequest, Outbound, QueryValue, SendCheck, encode_component, expect_ok,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde_json::Value;

/// The type of the integration.
pub const KIND: &str = "sabnzbd";
/// Where the API answers, below the address.
pub const API_PATH: &str = "/api";
/// History jobs asked for each pass, newest first. When the history holds more, the window's
/// edge is the oldest job read.
pub const HISTORY_LIMIT: u32 = 100;

/// What Singularr can do to SABnzbd beyond reading it: add a release.
pub const ACTIONS: &[Action] = &[Action {
    id: "grab",
    label: "Add a release",
}];

/// The category SABnzbd files a job under when it names none of its own.
const DEFAULT_CATEGORY: &str = "*";

/// Restrict GETs to the fields used by each read mode. The add is a GET too: it passes in its one
/// form, every key once and no other, while `grab` acts.
pub fn calls() -> Calls {
    Calls::default()
        .act_query(
            "grab",
            crate::core::outbound::Method::Get,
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

pub struct Sabnzbd {
    id: String,
    base: String,
    key: String,
    out: Outbound,
    /// The clock the history's window is measured by.
    now: fn() -> DateTime<Utc>,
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
fn seconds_left(text: &str) -> Option<i64> {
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
fn history_job(v: &Value) -> Option<ClientDownload> {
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
fn add_answer(res: &crate::core::outbound::OutResponse, secrets: &[&str]) -> Added {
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
            Added::Refused(own_words(said, secrets))
        }
        None => Added::Unclear,
    }
}

/// A service's words fit to keep: one line of 160 characters at most, with no address, no key
/// and no link in it. `Refused` when nothing fit is left.
fn own_words(said: &str, secrets: &[&str]) -> String {
    let mut line = said.to_string();
    for secret in secrets.iter().filter(|s| !s.is_empty()) {
        line = line.replace(secret, "");
    }
    let has_address = line.contains("://") || line.to_ascii_lowercase().contains("magnet:");
    match crate::core::outbox::said(&line) {
        Some(words) if !has_address && !words.to_ascii_lowercase().contains("apikey") => words,
        _ => "Refused".to_string(),
    }
}

/// How long before the send a job's time may be and the job still be the send's: SABnzbd writes
/// whole seconds, by a clock of its own.
const SEND_SLACK_SECS: i64 = 2;

/// The job a lookup names among SABnzbd's slots: by the id it gave, else by the exact name and
/// category among the jobs added since the send that no other grab names, one job alone. An
/// older job of the same release, or one another grab took, is never this one's.
fn find_added(slots: &[Value], lookup: &AddedLookup) -> Option<AddedDownload> {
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
    /// `None` when no URL or no key is configured.
    pub fn new(config: &DownloadClientConfig, out: Outbound) -> Option<Self> {
        Some(Sabnzbd {
            id: config.id.clone(),
            base: config.url.clone()?,
            key: config.secret.clone()?,
            out,
            now: Utc::now,
        })
    }

    /// An error with the key replaced, whatever produced it.
    fn scrubbed(&self, e: EngineError) -> EngineError {
        let text = e.to_string();
        if self.key.is_empty() || !text.contains(&self.key) {
            return e;
        }
        EngineError::Decode {
            engine: self.id.clone(),
            what: "answer",
            message: text.replace(&self.key, "(key)"),
        }
    }

    /// An error of an add with the key and the link replaced. One that names neither keeps its
    /// kind, so a refusal of the way out stays a clear no.
    fn scrubbed_add(&self, e: EngineError, link: &str) -> EngineError {
        let e = self.scrubbed(e);
        let text = e.to_string();
        if link.is_empty() || !text.contains(link) {
            return e;
        }
        EngineError::Decode {
            engine: self.id.clone(),
            what: "answer",
            message: text.replace(link, "(link)"),
        }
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

    async fn get(&self, mode: &str, extra: &str) -> Result<Value, EngineError> {
        let url = format!(
            "{}{API_PATH}?mode={mode}&output=json{extra}&apikey={}",
            self.base,
            encode_component(&self.key)
        );
        let res = self
            .out
            .send(OutRequest::get(&url))
            .await
            .map_err(|e| self.scrubbed(e.into()))?;
        // SABnzbd 4 and later answer 403 for a key that is missing or wrong; older ones answer
        // 200 with an error.
        if res.status == 403 || res.status == 401 {
            return Err(EngineError::Login {
                engine: self.id.clone(),
                message: "the API key is wrong".to_string(),
            });
        }
        expect_ok(&url, &res).map_err(|e| self.scrubbed(e.into()))?;
        let value: Value = res.json().map_err(|e| self.scrubbed(e.into()))?;
        if let Some(error) = value.get("error").and_then(Value::as_str) {
            return Err(if error.to_ascii_lowercase().contains("api key") {
                EngineError::Login {
                    engine: self.id.clone(),
                    message: "the API key is wrong".to_string(),
                }
            } else {
                self.scrubbed(EngineError::Decode {
                    engine: self.id.clone(),
                    what: "answer",
                    message: error.to_string(),
                })
            });
        }
        Ok(value)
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

    async fn download_folder(&self) -> Result<super::ReportedFolder, EngineError> {
        // get_config selects a single option's stored value. fullstatus resolves (and may
        // create) its directory as a side effect, so it cannot supply space for a preflight.
        let reply = self
            .get("get_config", "&section=misc&keyword=complete_dir")
            .await?;
        Ok(super::ReportedFolder {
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
        let url = format!(
            "{}{API_PATH}?mode=addurl&name={}&cat={}&nzbname={}&output=json&apikey={}",
            self.base,
            encode_component(&release.url),
            encode_component(release.category.as_deref().unwrap_or(DEFAULT_CATEGORY)),
            encode_component(&release.name),
            encode_component(&self.key)
        );
        let res = self
            .out
            .send_checked(OutRequest::get(&url), check)
            .await
            .map_err(|e| self.scrubbed_add(e.into(), &release.url))?;
        Ok(add_answer(&res, &[&self.key, &release.url]))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::config::ClientKind;
    use crate::core::outbound::recorded::Recorded;
    use crate::core::outbound::{Allowlist, Method, OutboundError};
    use std::sync::Arc;

    const BASE: &str = "http://192.0.2.66:8080";
    const KEY: &str = "1fb08498a8754c76b579a48a1e571e5e";

    fn fixture(name: &str) -> String {
        let path = format!(
            "{}/tests/fixtures/sabnzbd/{name}",
            env!("CARGO_MANIFEST_DIR")
        );
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
    }

    fn allow() -> Allowlist {
        let mut allow = Allowlist::default();
        allow.allow_integration(KIND, BASE, calls()).unwrap();
        allow
    }

    /// An hour after the fixtures were captured.
    fn captured() -> DateTime<Utc> {
        DateTime::from_timestamp(1_795_584_420, 0).unwrap()
    }

    fn client(recorded: Arc<Recorded>) -> Sabnzbd {
        let config = DownloadClientConfig {
            id: KIND.to_string(),
            kind: ClientKind::Sabnzbd,
            url: Some(BASE.to_string()),
            user: None,
            secret: Some(KEY.to_string()),
        };
        let mut client =
            Sabnzbd::new(&config, Outbound::with_transport(allow(), recorded)).unwrap();
        client.now = captured;
        client
    }

    #[tokio::test]
    async fn completed_directory_reads_only_the_stored_option_without_resolving_it() {
        for path in ["/data/done", "Downloads/complete"] {
            let records = Recorded::new();
            let reply = serde_json::json!({"config":{"misc":{"complete_dir":path}}});
            records.answer(Method::Get, "mode=get_config", 200, &reply.to_string());
            let result = client(records.clone()).download_folder().await.unwrap();
            assert_eq!(result.path.as_deref(), Some(path));
            assert_eq!(result.available_bytes, None);
            assert_eq!(records.seen.lock().unwrap().len(), 1);
            for params in [
                "mode=fullstatus",
                "mode=get_config",
                "mode=get_config&section=misc",
                "mode=get_config&section=servers&keyword=complete_dir",
                "mode=get_config&section=misc&keyword=complete_dir&keyword=api_key",
                "mode=get_config&section=misc&keyword=api_key",
            ] {
                assert!(
                    allow()
                        .check(Method::Get, &format!("{BASE}/api?{params}"))
                        .is_err()
                );
            }
        }
    }

    #[tokio::test]
    async fn it_lists_the_queue_then_the_history() {
        let recorded = Recorded::new();
        recorded.answer(Method::Get, "mode=queue", 200, &fixture("queue.json"));
        recorded.answer(Method::Get, "mode=history", 200, &fixture("history.json"));
        let s = client(recorded.clone());
        let all = s.downloads().await.unwrap();
        let names: Vec<(&str, DownloadStatus)> =
            all.iter().map(|d| (d.name.as_str(), d.status)).collect();
        assert_eq!(
            names,
            vec![
                (
                    "Tears.of.Steel.S01E01.1080p.WEB-DL.x264-FX",
                    DownloadStatus::Paused
                ),
                ("Sintel.2010.1080p.BluRay.x264-FX", DownloadStatus::Paused),
                (
                    "Tears.of.Steel.S01E03.1080p.WEB-DL.x264-FX",
                    DownloadStatus::Downloading
                ),
                (
                    "Tears.of.Steel.S01E02.1080p.WEB-DL.x264-FX",
                    DownloadStatus::Completed
                ),
                (
                    "Cosmos.Laundromat.2015.720p.WEB-DL.x264-FX",
                    DownloadStatus::Failed
                ),
            ]
        );
        // The managers name a job by its nzo_id: the download id is it, upper case.
        let paused = &all[0];
        assert_eq!(paused.id, "ecee74c5-6619-4fb7-ba9a-2ee4cf76e5f2");
        assert_eq!(paused.download_id, "ECEE74C5-6619-4FB7-BA9A-2EE4CF76E5F2");
        assert_eq!(
            (paused.category.as_deref(), paused.protocol),
            (Some("tv"), Protocol::Usenet)
        );
        assert_eq!(
            (paused.progress, paused.speed, paused.eta),
            (0.0, None, None)
        );
        assert!(paused.added_at.is_some());
        let moving = &all[2];
        assert!(
            moving.progress > 0.07 && moving.progress < 0.09,
            "{}",
            moving.progress
        );
        assert_eq!(moving.speed, Some(102_625), "the queue's 100.22 KB/s");
        assert_eq!(moving.eta, Some(56));
        assert_eq!(moving.size_bytes, 6_291_456);
        let done = &all[3];
        assert_eq!((done.progress, done.size_bytes), (1.0, 3_145_728));
        assert!(done.completed_at.is_some());
        assert!(done.save_path.as_deref().unwrap().ends_with(".mkv"));
        // A failed job is past its download too; what arrived of it is its downloaded bytes.
        let failed = &all[4];
        assert_eq!(
            (failed.progress, failed.category.as_deref()),
            (1.0, Some("movies"))
        );
        assert_eq!(failed.downloaded_bytes, Some(0));
        assert_eq!(
            (failed.seeds, failed.ratio, failed.seeding_seconds),
            (None, None, 0)
        );
        // Two GETs, each in its declared form: the key and the format, the limit on history.
        let urls = recorded.urls_seen();
        assert_eq!(urls.len(), 2);
        assert!(
            urls[0].contains("mode=queue&output=json&apikey="),
            "{}",
            urls[0]
        );
        assert!(
            urls[1].contains("mode=history&output=json&limit=100&apikey="),
            "{}",
            urls[1]
        );
    }

    /// A job still fetching its NZB is left out: its name is the indexer's link, key and all.
    /// The history is read over its window. The edge is the window's start, or the oldest job
    /// read when SABnzbd holds more than it gave.
    #[test]
    fn a_fetching_job_is_left_out_and_the_history_has_an_edge() {
        let mut queue: Value = serde_json::from_str(&fixture("queue.json")).unwrap();
        queue["queue"]["slots"][0]["status"] = serde_json::json!("Grabbing");
        queue["queue"]["slots"][0]["filename"] = serde_json::json!(
            "Trying to fetch NZB from https://indexer.example/api?t=get&id=7&apikey=K3Y"
        );
        let mut history: Value = serde_json::from_str(&fixture("history.json")).unwrap();
        let listing = jobs(&queue, &history, captured());
        assert_eq!(listing.downloads.len(), 4);
        assert!(listing.downloads.iter().all(|d| !d.name.contains("K3Y")));
        assert_eq!(
            listing.finished_since,
            Some(captured() - chrono::TimeDelta::days(7))
        );
        history["history"]["noofslots"] = serde_json::json!(500);
        let listing = jobs(&queue, &history, captured());
        assert_eq!(
            listing.finished_since,
            DateTime::from_timestamp(1_795_580_820, 0)
        );
        // Eight days on, the finished jobs are past the window.
        let later = captured() + chrono::TimeDelta::days(8);
        assert_eq!(jobs(&queue, &history, later).downloads.len(), 2);
    }

    /// A wrong key is a refused sign-in. No error repeats the key.
    #[tokio::test]
    async fn a_wrong_key_is_named_and_never_shown() {
        let recorded = Recorded::new();
        recorded.answer(Method::Get, "mode=queue", 403, "API Key Incorrect");
        let err = client(recorded).downloads().await.unwrap_err();
        assert!(matches!(err, EngineError::Login { .. }), "{err}");
        assert!(!err.to_string().contains(KEY));
        let recorded = Recorded::new();
        recorded.answer(
            Method::Get,
            "mode=queue",
            200,
            r#"{"status": false, "error": "API Key Required"}"#,
        );
        let err = client(recorded).downloads().await.unwrap_err();
        assert!(matches!(err, EngineError::Login { .. }), "{err}");
        let recorded = Recorded::new();
        recorded.fail(
            Method::Get,
            "mode=queue",
            &format!("refused for apikey={KEY}"),
        );
        let err = client(recorded).downloads().await.unwrap_err();
        assert!(!err.to_string().contains(KEY), "{err}");
    }

    #[test]
    fn every_word_has_a_status_and_times_left_are_read() {
        for (word, status) in [
            ("Downloading", DownloadStatus::Downloading),
            ("Fetching", DownloadStatus::Downloading),
            ("Paused", DownloadStatus::Paused),
            ("Checking", DownloadStatus::Checking),
            ("Queued", DownloadStatus::Queued),
            ("Propagating", DownloadStatus::Queued),
            ("Grabbing", DownloadStatus::Queued),
        ] {
            assert_eq!(queue_status(word), status, "{word}");
        }
        for (word, status) in [
            ("Completed", DownloadStatus::Completed),
            ("Failed", DownloadStatus::Failed),
            ("QuickCheck", DownloadStatus::Checking),
            ("Verifying", DownloadStatus::Checking),
            ("Repairing", DownloadStatus::Checking),
            ("Fetching", DownloadStatus::Downloading),
            ("Queued", DownloadStatus::Unpacking),
            ("Extracting", DownloadStatus::Unpacking),
            ("Moving", DownloadStatus::Unpacking),
            ("Running", DownloadStatus::Unpacking),
        ] {
            assert_eq!(history_status(word), status, "{word}");
        }
        assert_eq!(seconds_left("0:00:56"), Some(56));
        assert_eq!(seconds_left("1:02:03:04"), Some(93_784));
        assert_eq!(seconds_left("soon"), None);
        // A job in post-processing, as SABnzbd lists it while it unpacks: the completed job of
        // the captured history with its status changed.
        let history: Value = serde_json::from_str(&fixture("history.json")).unwrap();
        let mut job = history["history"]["slots"][0].clone();
        job["status"] = Value::from("Extracting");
        job["completed"] = Value::from(0);
        let unpacking = history_job(&job).unwrap();
        assert_eq!(
            (unpacking.status, unpacking.progress, unpacking.completed_at),
            (DownloadStatus::Unpacking, 1.0, None)
        );
        // Without `time_added` the job was added as long before it ended as it took.
        let mut older = history["history"]["slots"][0].clone();
        older.as_object_mut().unwrap().remove("time_added");
        older["download_time"] = Value::from(60);
        older["postproc_time"] = Value::from(40);
        let read = history_job(&older).unwrap();
        assert_eq!(
            read.completed_at.unwrap() - read.added_at.unwrap(),
            chrono::Duration::seconds(100)
        );
    }

    /// Queue and history accept only their read parameters.
    #[test]
    fn the_api_refuses_commands_disguised_as_reads() {
        let a = allow();
        let at = |q: &str| format!("{BASE}{API_PATH}?{q}&apikey={KEY}");
        assert!(a.check(Method::Get, &at("mode=queue&output=json")).is_ok());
        assert!(
            a.check(Method::Get, &at("mode=history&output=json&limit=100"))
                .is_ok()
        );
        for q in [
            "mode=queue&name=delete&value=all",
            "mode=queue&name=pause&value=SABnzbd_nzo_1",
            "mode=history&name=delete&value=all&del_files=1",
            "mode=addurl&name=http://example.invalid/x.nzb",
            "mode=pause",
            "mode=shutdown",
            "mode=restart",
            "mode=config&name=speedlimit&value=1",
            "mode=set_config&section=misc&keyword=api_key",
            "mode=retry_all",
            "mode=version",
        ] {
            let err = a.check(Method::Get, &at(q)).unwrap_err();
            assert!(
                matches!(err, OutboundError::NotListed { .. }),
                "{q}: {err:?}"
            );
            assert!(!err.to_string().contains(KEY));
        }
        assert!(
            a.check(Method::Get, &format!("{BASE}/sabnzbd/shutdown"))
                .is_err()
        );
        assert!(a.check(Method::Post, &at("mode=queue")).is_err());
        assert!(
            a.check(Method::Get, &at("mode=get_cats&output=json"))
                .is_ok()
        );
        // The add in its one form passes only while `grab` acts. Another key, a key twice or one
        // missing makes it no add.
        let add = "mode=addurl&name=https%3A%2F%2Findexer.example%2Fx.nzb&cat=movies&nzbname=X&output=json";
        assert!(matches!(
            a.check(Method::Get, &at(add)),
            Err(OutboundError::NotAllowed { .. })
        ));
        a.switch(KIND).unwrap().set_actions(["grab"]);
        assert!(a.check(Method::Get, &at(add)).is_ok());
        for q in [
            "mode=addurl&name=x&cat=movies&output=json",
            "mode=addurl&name=x&cat=movies&nzbname=X&output=json&priority=2",
            "mode=addurl&name=x&name=y&cat=movies&nzbname=X&output=json",
            "mode=addfile&name=x&cat=movies&nzbname=X&output=json",
        ] {
            let err = a.check(Method::Get, &at(q)).unwrap_err();
            assert!(!err.to_string().contains(KEY), "{q}");
        }
        assert_eq!(ACTIONS.iter().map(|a| a.id).collect::<Vec<_>>(), ["grab"]);
    }

    /// An add names its job by the release, files it under its category, and is answered with
    /// the job's id. Its words never hold the key or the link.
    #[tokio::test]
    async fn a_release_is_added_and_its_job_found_again() {
        let recorded = Recorded::new();
        recorded.answer(
            Method::Get,
            "mode=addurl",
            200,
            r#"{"status": true, "nzo_ids": ["SABnzbd_nzo_x1"]}"#,
        );
        recorded.answer(
            Method::Get,
            "mode=get_cats",
            200,
            r#"{"categories": ["*", "movies", "tv"]}"#,
        );
        let allow = allow();
        allow.switch(KIND).unwrap().set_actions(["grab"]);
        let mut s = client(recorded.clone());
        s.out = Outbound::with_transport(allow, recorded.clone());
        assert_eq!(
            s.categories().await.unwrap(),
            Some(vec!["movies".to_string(), "tv".to_string()])
        );
        let link = "https://indexer.example/api?t=get&id=7&apikey=L1NK";
        let release = AddRelease {
            url: link.to_string(),
            name: "Some.Release.2020.1080p".to_string(),
            category: Some("movies".to_string()),
            tags: vec!["singularr".to_string()],
            info_hash: None,
        };
        struct Go;
        #[async_trait]
        impl SendCheck for Go {
            async fn allows(&self) -> bool {
                true
            }
        }
        assert_eq!(
            s.add(&release, &Go).await.unwrap(),
            Added::Taken {
                id: Some("SABnzbd_nzo_x1".to_string())
            }
        );
        let url = recorded
            .urls_seen()
            .into_iter()
            .find(|u| u.contains("mode=addurl"))
            .unwrap();
        assert!(url.contains("cat=movies") && url.contains("nzbname=Some.Release.2020.1080p"));
        // A refusal in SABnzbd's words keeps neither the key nor the link.
        let res = |body: &str, status: u16| crate::core::outbound::OutResponse {
            status,
            headers: Vec::new(),
            body: body.as_bytes().to_vec(),
        };
        assert_eq!(
            add_answer(
                &res(r#"{"status": false, "error": "No space left"}"#, 200),
                &[KEY, link]
            ),
            Added::Refused("No space left".to_string())
        );
        let echoed = format!(r#"{{"status": false, "error": "Bad {link}"}}"#);
        assert_eq!(
            add_answer(&res(&echoed, 200), &[KEY, link]),
            Added::Refused("Bad".to_string())
        );
        let other = r#"{"status": false, "error": "fetch https://other.example/?apikey=Z failed"}"#;
        assert_eq!(
            add_answer(&res(other, 200), &[KEY, link]),
            Added::Refused("Refused".to_string())
        );
        assert_eq!(
            add_answer(&res("<html>", 200), &[KEY, link]),
            Added::Unclear
        );
        assert_eq!(add_answer(&res("", 502), &[KEY, link]), Added::Unclear);
        // The job is found by its id, a job still fetching its NZB included, else by its exact
        // name and category.
        let slots = vec![
            serde_json::json!({"nzo_id": "SABnzbd_nzo_x1", "status": "Grabbing", "filename": format!("Trying to fetch NZB from {link}")}),
            serde_json::json!({"nzo_id": "SABnzbd_nzo_y2", "status": "Downloading", "filename": "Other.Release", "cat": "tv"}),
            serde_json::json!({"nzo_id": "SABnzbd_nzo_z3", "status": "Completed", "name": "Other.Release", "category": "movies"}),
        ];
        let by_id = AddedLookup {
            id: Some("sabnzbd_nzo_x1".to_string()),
            ..AddedLookup::default()
        };
        assert_eq!(
            find_added(&slots, &by_id),
            Some(AddedDownload {
                download_id: "SABNZBD_NZO_X1".to_string(),
                state: "Grabbing".to_string()
            })
        );
        let by_name = |category: &str| AddedLookup {
            name: Some("Other.Release".to_string()),
            category: Some(category.to_string()),
            ..AddedLookup::default()
        };
        assert_eq!(
            find_added(&slots, &by_name("movies")).unwrap().download_id,
            "SABNZBD_NZO_Z3"
        );
        assert_eq!(find_added(&slots, &by_name("music")), None);
    }

    /// A job looked for by its name and category after a send without a clear answer: a job of
    /// that release added before the send is another's, and so is one another grab names.
    #[test]
    fn a_job_found_by_its_name_is_one_added_since_the_send_that_no_other_grab_took() {
        let base = 1_795_584_000;
        let job = |id: &str, added: i64| {
            serde_json::json!({"nzo_id": id, "status": "Queued", "filename": "Some.Release",
                "cat": "movies", "time_added": base + added})
        };
        let lookup = |taken: &[&str]| AddedLookup {
            name: Some("Some.Release".to_string()),
            category: Some("movies".to_string()),
            after: DateTime::from_timestamp(base + 100, 0),
            taken: taken.iter().map(|t| t.to_string()).collect(),
            ..AddedLookup::default()
        };
        let older = job("SABnzbd_nzo_old", 10);
        let newer = job("SABnzbd_nzo_new", 101);
        let second = job("SABnzbd_nzo_two", 102);
        // The older job alone: not this send's.
        assert_eq!(find_added(std::slice::from_ref(&older), &lookup(&[])), None);
        // A job of the same second as the send is, SABnzbd's clock writing whole seconds.
        let same = job("SABnzbd_nzo_same", 99);
        assert_eq!(
            find_added(&[older.clone(), same], &lookup(&[]))
                .unwrap()
                .download_id,
            "SABNZBD_NZO_SAME"
        );
        assert_eq!(
            find_added(&[older.clone(), newer.clone()], &lookup(&[]))
                .unwrap()
                .download_id,
            "SABNZBD_NZO_NEW"
        );
        // Of two new jobs, one another grab's: the other. The one another grab took alone: none.
        assert_eq!(
            find_added(&[newer.clone(), second], &lookup(&["sabnzbd_nzo_two"]))
                .unwrap()
                .download_id,
            "SABNZBD_NZO_NEW"
        );
        assert_eq!(
            find_added(&[older, newer], &lookup(&["SABnzbd_nzo_new"])),
            None
        );
        // An older history without `time_added`: added as long before it ended as it took.
        let ended = serde_json::json!({"nzo_id": "SABnzbd_nzo_h1", "status": "Completed",
            "name": "Some.Release", "category": "movies", "completed": base + 400,
            "download_time": 200, "postproc_time": 50});
        assert_eq!(
            find_added(&[ended], &lookup(&[])).unwrap().download_id,
            "SABNZBD_NZO_H1"
        );
    }

    /// Two jobs added since the send that could each be its own name neither: the first one
    /// listed is no more its own than the second.
    #[test]
    fn two_jobs_that_could_be_the_send_s_name_neither() {
        let base = 1_795_584_000;
        let job = |id: &str| {
            serde_json::json!({"nzo_id": id, "status": "Queued", "filename": "Some.Release",
                "cat": "movies", "time_added": base + 101})
        };
        let lookup = AddedLookup {
            name: Some("Some.Release".to_string()),
            category: Some("movies".to_string()),
            after: DateTime::from_timestamp(base + 100, 0),
            ..AddedLookup::default()
        };
        let both = [job("SABnzbd_nzo_one"), job("SABnzbd_nzo_two")];
        assert_eq!(find_added(&both, &lookup), None);
        assert_eq!(
            find_added(&both[1..], &lookup).unwrap().download_id,
            "SABNZBD_NZO_TWO"
        );
    }
}
