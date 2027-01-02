//! Cleanuparr 2: which downloads it clears and when, and what it cleared. Its work is two
//! cleaners, each with a switch. The malware check and the searches are no job of Singularr's and
//! are left alone.
use crate::{PAUSE_WORK, Service, count, key, moment, not_so};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use singularr_sdk::async_trait;
use singularr_sdk::http::{Body, BodyRule, Calls, HttpProfile, Method};
use singularr_sdk::kinds::{EngineError, EngineInfo};
use singularr_sdk::manifest::{Action, Group, Kind, Manifest, Maturity};
use singularr_sdk::upkeep::{
    DownloadJob, DownloadPlan, Pausable, Upkeep, UpkeepAct, UpkeepPlan, Work,
};

pub const MANIFEST: Manifest = Manifest {
    type_id: "cleanuparr",
    name: "Cleanuparr",
    label: "Cleanuparr",
    kinds: &[Kind::Upkeep],
    group: Group::Upkeep,
    role: "download cleanup",
    description: "Rules that clear failed, stalled and finished downloads",
    reads: &["Cleanup rules", "What it cleared lately"],
    env_prefixes: &["CLEANUPARR"],
    secret: key(false, "In Cleanuparr: Settings, Account"),
    takes_user: false,
    web_url: false,
    default_address: "http://cleanuparr:11011",
    max_instances: Some(1),
    actions: &[Action {
        id: PAUSE_WORK,
        label: "Turn its queue and download cleaners off and on",
    }],
    passes: &[],
    counts: &[],
    maturity: Maturity::Stable,
    http: HttpProfile::DEFAULT,
};

const STATUS: &str = "/api/status";
const QUEUE: &str = "/api/configuration/queue_cleaner";
const STALL: &str = "/api/queue-rules/stall";
const SLOW: &str = "/api/queue-rules/slow";
const DOWNLOADS: &str = "/api/configuration/download_cleaner";
const MALWARE: &str = "/api/configuration/malware_blocker";
const SEEKER: &str = "/api/configuration/seeker";
const EVENTS: &str = "/api/events";

pub const PATHS: &[&str] = &[
    STATUS, QUEUE, STALL, SLOW, DOWNLOADS, MALWARE, SEEKER, EVENTS,
];

/// The settings of a cleaner that are not its clients' or rules'.
const CLEANER: [&str; 4] = [
    "enabled",
    "cronExpression",
    "useAdvancedScheduling",
    "ignoredDownloads",
];

/// The queue cleaner's settings are one record, sent back whole. The download cleaner's clients
/// and their rules have paths of their own and are not touched.
pub fn acts(calls: Calls) -> Calls {
    let switch = || {
        BodyRule::new()
            .flag("/enabled")
            .text("/cronExpression")
            .flag("/useAdvancedScheduling")
    };
    calls
        .act_with(PAUSE_WORK, Method::Put, QUEUE, switch())
        .act_with(
            PAUSE_WORK,
            Method::Put,
            DOWNLOADS,
            switch().only("", &CLEANER),
        )
}

/// The two cleaners, each by its path, its name and the jobs Singularr has nothing like.
const CLEANERS: [(&str, &str, &[&str]); 2] = [
    (QUEUE, "Failed, stalled and slow downloads", &["slow"]),
    (
        DOWNLOADS,
        "Finished downloads",
        &["unlinked", "dead", "orphaned"],
    ),
];

#[derive(Deserialize)]
struct Status {
    application: Application,
}

#[derive(Deserialize)]
struct Application {
    version: String,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Queue {
    enabled: bool,
    failed_import: Strikes,
    downloading_metadata_max_strikes: u64,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Strikes {
    enabled: bool,
    max_strikes: u64,
}

#[derive(Deserialize)]
struct Cleaner {
    enabled: bool,
    #[serde(default)]
    clients: Vec<Client>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Client {
    seeding_rules: Vec<Seeding>,
    unlinked_config: Option<Switch>,
    dead_torrent_config: Option<Switch>,
    orphaned_files_config: Option<Switch>,
}

/// Times in hours. Zero and less: no such limit.
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Seeding {
    max_ratio: f64,
    min_seed_time: f64,
    max_seed_time: f64,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Switch {
    enabled: bool,
}

#[derive(Deserialize)]
struct Events {
    items: Vec<Event>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Event {
    timestamp: Value,
    message: String,
    item_title: Option<String>,
    is_dry_run: bool,
}

fn job(id: &str, name: &str, shared: bool, working: bool, detail: String) -> DownloadJob {
    DownloadJob {
        id: id.into(),
        name: name.into(),
        working,
        detail: if working { detail } else { "Off".into() },
        shared,
    }
}

fn strikes(n: u64) -> String {
    format!("After {}", count(n, "strike", "strikes"))
}

/// The most strikes of the rules that are on. None: none is.
fn most(rules: &[Strikes]) -> Option<u64> {
    rules
        .iter()
        .filter(|r| r.enabled && r.max_strikes > 0)
        .map(|r| r.max_strikes)
        .max()
}

/// How long a finished torrent is shared: the longest of the rules, so a takeover shares none
/// for a shorter time than before.
fn shared_for(rules: &[&Seeding]) -> (Option<u32>, Option<f64>) {
    let hours = rules
        .iter()
        .map(|r| {
            if r.max_seed_time > 0.0 {
                r.max_seed_time
            } else {
                r.min_seed_time
            }
        })
        .filter(|h| *h > 0.0)
        .fold(0.0, f64::max);
    let ratio = rules
        .iter()
        .map(|r| r.max_ratio)
        .filter(|r| *r > 0.0)
        .fold(0.0, f64::max);
    (
        // A float cast to an integer stops at its largest value.
        (hours > 0.0).then_some(hours.ceil() as u32),
        (ratio > 0.0).then_some(ratio),
    )
}

pub struct Cleanuparr(pub(crate) Service);

impl Cleanuparr {
    async fn switched(&self, path: &str) -> Result<bool, EngineError> {
        Ok(self.0.read::<Switch>(path, &[]).await?.enabled)
    }
}

#[async_trait]
impl Pausable for Cleanuparr {
    fn action(&self) -> &'static str {
        PAUSE_WORK
    }

    async fn work(&self) -> Result<Vec<Work>, EngineError> {
        let jobs = self.plan().await?.downloads.unwrap_or_default().jobs;
        let mut all = Vec::new();
        for (path, name, alone) in CLEANERS {
            let lost: Vec<String> = jobs
                .iter()
                .filter(|j| j.working && alone.contains(&j.id.as_str()))
                .map(|j| j.name.to_lowercase())
                .collect();
            all.push(Work {
                id: path.rsplit('/').next().unwrap_or(path).into(),
                name: name.into(),
                on: self.switched(path).await?,
                also: (!lost.is_empty())
                    .then(|| format!("Singularr has nothing like: {}", lost.join(", "))),
                set: Value::Null,
            });
        }
        Ok(all)
    }

    async fn turn(&self, of: &[Work], on: bool) -> Result<Vec<String>, EngineError> {
        for (path, ..) in CLEANERS {
            if !of.iter().any(|w| path.ends_with(&format!("/{}", w.id))) {
                continue;
            }
            let mut set: Map<String, Value> = self.0.read(path, &[]).await?;
            if set.get("enabled") == Some(&json!(on)) {
                continue;
            }
            set.insert("enabled".into(), json!(on));
            if path == DOWNLOADS {
                set.retain(|key, _| CLEANER.contains(&key.as_str()));
            }
            let body = Body::Json(Value::Object(set).to_string());
            self.0.change(Method::Put, path, body).await?;
        }
        Ok(not_so(of, &self.work().await?, on))
    }
}

#[async_trait]
impl Upkeep for Cleanuparr {
    fn id(&self) -> &str {
        &self.0.id
    }

    async fn status(&self) -> Result<EngineInfo, EngineError> {
        let status: Status = self.0.read(STATUS, &[]).await?;
        Ok(EngineInfo {
            app: Some(MANIFEST.name.into()),
            version: Some(status.application.version),
        })
    }

    async fn working(&self) -> Result<bool, EngineError> {
        // The jobs Singularr does too. The others are no reason to call it the one who does them.
        Ok(self.plan().await?.working)
    }

    async fn plan(&self) -> Result<UpkeepPlan, EngineError> {
        let queue: Queue = self.0.read(QUEUE, &[]).await?;
        let stall: Vec<Strikes> = self.0.read(STALL, &[]).await?;
        let slow: Vec<Strikes> = self.0.read(SLOW, &[]).await?;
        let cleaner: Cleaner = self.0.read(DOWNLOADS, &[]).await?;
        // Jobs Singularr has no part in: an older version without them is no reason to fail.
        let on = |read: Result<Switch, EngineError>| read.is_ok_and(|s| s.enabled);
        let malware = on(self.0.read(MALWARE, &[]).await);
        let seeker = on(self.0.read(SEEKER, &[]).await);

        let rules: Vec<&Seeding> = cleaner
            .clients
            .iter()
            .flat_map(|c| &c.seeding_rules)
            .collect();
        let (seed_hours, seed_ratio) = shared_for(&rules);
        let stuck = queue.downloading_metadata_max_strikes;
        let stalled = most(&stall).or((stuck > 0).then_some(stuck));
        let failed = queue.failed_import.max_strikes;
        let slow = most(&slow);
        let finished = match (seed_hours, seed_ratio) {
            (Some(h), Some(r)) => format!(
                "Shared for {}, or up to ratio {r}",
                count(h.into(), "hour", "hours")
            ),
            (Some(h), None) => format!("Shared for {}", count(h.into(), "hour", "hours")),
            (None, Some(r)) => format!("Shared up to ratio {r}"),
            (None, None) => "Removed at once".into(),
        };
        let any = |pick: fn(&Client) -> &Option<Switch>| {
            cleaner.enabled
                && cleaner
                    .clients
                    .iter()
                    .any(|c| pick(c).as_ref().is_some_and(|s| s.enabled))
        };
        let jobs = vec![
            job(
                "failed",
                "Failed imports",
                true,
                queue.enabled && failed > 0,
                strikes(failed),
            ),
            job(
                "stalled",
                "Stalled downloads",
                true,
                queue.enabled && stalled.is_some(),
                strikes(stalled.unwrap_or_default()),
            ),
            job(
                "finished",
                "Finished downloads",
                true,
                cleaner.enabled && !rules.is_empty(),
                finished,
            ),
            job(
                "slow",
                "Slow downloads",
                false,
                queue.enabled && slow.is_some(),
                strikes(slow.unwrap_or_default()),
            ),
            job(
                "malware",
                "Malware check",
                false,
                malware,
                "Blocks downloads with unwanted files".into(),
            ),
            job(
                "unlinked",
                "Downloads without a file in the library",
                false,
                any(|c| &c.unlinked_config),
                "Moved to a category of their own".into(),
            ),
            job(
                "dead",
                "Dead torrents",
                false,
                any(|c| &c.dead_torrent_config),
                "Moved to a category of their own".into(),
            ),
            job(
                "orphaned",
                "Files no download uses",
                false,
                any(|c| &c.orphaned_files_config),
                "Moved out of the download folder".into(),
            ),
            job(
                "seeker",
                "Searches in Radarr and Sonarr",
                false,
                seeker,
                "Looks for missing and better versions there".into(),
            ),
        ];
        Ok(UpkeepPlan {
            working: jobs.iter().any(|j| j.working && j.shared),
            downloads: Some(DownloadPlan {
                jobs,
                seed_hours,
                seed_ratio,
            }),
            ..UpkeepPlan::default()
        })
    }

    async fn lately(&self, limit: u32) -> Result<Vec<UpkeepAct>, EngineError> {
        let page = [("page", "1".to_string()), ("pageSize", limit.to_string())];
        let events: Events = self.0.read(EVENTS, &page).await?;
        Ok(events
            .items
            .into_iter()
            .take(limit as usize)
            .map(|e| UpkeepAct {
                at: moment(&e.timestamp),
                when: None,
                title: e.item_title.unwrap_or_default(),
                what: e.message,
                trial: e.is_dry_run,
            })
            .collect())
    }
}
