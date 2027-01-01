//! Processing connectors. Each registration supplies the complete service description,
//! the calls checked by the host, and the constructor used after configuration.

#![forbid(unsafe_code)]

use singularr_sdk::error::OutboundError;
use singularr_sdk::http::{Calls, HttpProfile, OutResponse};
use singularr_sdk::kinds::Processor;
use singularr_sdk::manifest::{CountWords, Group, Kind, Manifest, Maturity, PassSpec, SecretSpec};
use singularr_sdk::{Value, async_trait};
use std::sync::Arc;

pub mod bridge;
pub mod tdarr;

/// A service may use a non-2xx response as a documented answer.
pub enum Status {
    Success,
    Or(&'static [u16]),
    Any,
}

impl Status {
    pub fn accepts(&self, code: u16) -> bool {
        (200..300).contains(&code)
            || match self {
                Self::Or(list) => list.contains(&code),
                Self::Success => false,
                Self::Any => true,
            }
    }
}

/// The host binds each endpoint to one origin. It supplies the credential, checks
/// each declared call and its grant, and handles transport errors and retries.
#[async_trait]
pub trait Endpoint: Send + Sync {
    async fn get(&self, path: &str, status: Status) -> Result<OutResponse, OutboundError>;
    async fn post(
        &self,
        path: &str,
        body: &Value,
        status: Status,
    ) -> Result<OutResponse, OutboundError>;
}

#[derive(Clone, Copy)]
pub enum Authentication {
    ApiKey,
    BearerOnPost,
}

/// The host supplies one bound sender and the historic identities it used for processing.
pub struct Connection<'a> {
    pub id: &'a str,
    pub endpoint: Arc<dyn Endpoint>,
    pub earlier_senders: &'static [&'static str],
}

pub struct Registration {
    pub manifest: &'static Manifest,
    pub calls: fn() -> Calls,
    pub authentication: Authentication,
    pub connect: fn(Connection<'_>) -> Arc<dyn Processor>,
}

pub const WORKER: Registration = Registration {
    manifest: &TDARR,
    calls: tdarr::calls,
    authentication: Authentication::ApiKey,
    connect: |c| Arc::new(tdarr::Tdarr::new(c.id, c.endpoint)),
};

pub const BRIDGE: Registration = Registration {
    manifest: &BRIDGE_SERVICE,
    calls: bridge::calls,
    authentication: Authentication::BearerOnPost,
    connect: |c| Arc::new(bridge::Bridge::new(c)),
};

pub const ALL: &[&Registration] = &[&WORKER, &BRIDGE];

/// The name Singularr gives a service for itself when it hands a file over, so the
/// service's own record of the job says who asked.
pub const SENDER: &str = "singularr";

const fn words(key: &'static str, one: &'static str, many: &'static str) -> CountWords {
    CountWords { key, one, many }
}

const fn pass(field: &'static str, label: &'static str, setting: &'static str) -> PassSpec {
    PassSpec {
        field,
        label,
        setting,
    }
}

const fn secret(
    key: &'static str,
    label: &'static str,
    env_suffix: &'static str,
    optional: bool,
) -> SecretSpec {
    SecretSpec {
        key,
        label,
        env_suffix,
        optional,
        help: None,
    }
}

const RUNS: CountWords = words("runs", "run", "runs");
const RUNS_OPEN: CountWords = words("runs_open", "open", "open");
const NODES: CountWords = words("nodes", "node", "nodes");
const BUSY: CountWords = words("workers_busy", "busy", "busy");
const PROCESSING_PASSES: &[PassSpec] = &[pass(
    "syncEvery",
    "Sync interval",
    "jobs.processing.syncEvery",
)];
const PROCESSING_COUNTS: &[CountWords] = &[RUNS, RUNS_OPEN, NODES, BUSY];

/// Tdarr can run without a key.
pub const TDARR: Manifest = Manifest {
    type_id: "tdarr",
    name: "Tdarr",
    label: "Tdarr",
    kinds: &[Kind::Processor],
    group: Group::Processing,
    role: "processing",
    description: "Worker nodes, queues, active workers, libraries and flows",
    reads: &[
        "Version",
        "Nodes, worker limits and queue lengths",
        "Active workers",
        "Libraries and flows",
        "Statistics",
        "File status of open runs",
    ],
    env_prefixes: &["TDARR"],
    secret: secret("apiKey", "API key", "API_KEY", true),
    takes_user: false,
    // Its own screen, where a flow's Open in Tdarr goes, when it is not at the address Singularr
    // reads it at (the server port, 8266).
    web_url: true,
    default_address: "http://tdarr:8265",
    max_instances: None,
    actions: tdarr::ACTIONS,
    passes: PROCESSING_PASSES,
    counts: PROCESSING_COUNTS,
    maturity: Maturity::Stable,
    http: HttpProfile::DEFAULT,
};

/// A service that stages files for a worker and imports what the worker made. Singularr does that
/// itself, so no page offers it and it goes with the code behind it. It has no port of its own to
/// name, and needs a key only when it is set up to ask for one.
pub const BRIDGE_SERVICE: Manifest = Manifest {
    type_id: "bridge",
    name: "Bridge",
    label: "Bridge",
    description: "Processing runs, their results and imports",
    reads: &[
        "Runs: flow, trigger, state, source, output and result",
        "Run events",
        "Ledger and watcher status",
        "Flow options for a file",
    ],
    env_prefixes: &["BRIDGE"],
    secret: SecretSpec {
        help: Some("Needed only when the service requires a key"),
        ..secret("apiKey", "API key", "API_KEY", true)
    },
    default_address: "http://bridge",
    actions: bridge::ACTIONS,
    maturity: Maturity::Retired,
    ..TDARR
};
