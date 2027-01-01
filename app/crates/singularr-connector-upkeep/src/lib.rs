//! Bazarr, Maintainerr and Cleanuparr: how each is set to work, and what it did lately, and its
//! own work turned off and on again.
//!
//! Each answers a closed list of reads. Maintainerr changes things on some of its GETs, so no
//! path passes that is not named here. Bazarr's settings hold passwords: the fields read are
//! named one by one, and nothing else of an answer is kept.
#![forbid(unsafe_code)]

pub mod bazarr;
pub mod cleanuparr;
pub mod maintainerr;

use serde::de::DeserializeOwned;
use serde_json::Value;
use singularr_sdk::http::{Body, Calls, Method, OutResponse};
use singularr_sdk::kinds::EngineError;
use singularr_sdk::manifest::{Manifest, SecretSpec};
use singularr_sdk::upkeep::{Upkeep, Work};
use singularr_sdk::{DateTime, NaiveDateTime, Utc, async_trait};
use std::sync::Arc;

/// The action that turns a service's own work off and on again.
pub const PAUSE_WORK: &str = "pause-work";

/// The host's way to a service. It owns the address and the key, and it passes only what
/// [`Registration::calls`] lists.
#[async_trait]
pub trait Endpoint: Send + Sync {
    async fn get(&self, path: &str, params: &[(&str, String)]) -> Result<OutResponse, EngineError>;
    /// One call of [`PAUSE_WORK`], sent once.
    async fn pause(
        &self,
        method: Method,
        path: &str,
        body: Body,
    ) -> Result<OutResponse, EngineError>;
}

pub struct Registration {
    pub manifest: &'static Manifest,
    /// Every path it reads. `{id}` stands for one segment.
    paths: &'static [&'static str],
    acts: fn(Calls) -> Calls,
    build: fn(Service) -> Arc<dyn Upkeep>,
}

pub const BAZARR: Registration = Registration {
    manifest: &bazarr::MANIFEST,
    paths: bazarr::PATHS,
    acts: bazarr::acts,
    build: |s| Arc::new(bazarr::Bazarr(s)),
};
pub const MAINTAINERR: Registration = Registration {
    manifest: &maintainerr::MANIFEST,
    paths: maintainerr::PATHS,
    acts: maintainerr::acts,
    build: |s| Arc::new(maintainerr::Maintainerr(s)),
};
pub const CLEANUPARR: Registration = Registration {
    manifest: &cleanuparr::MANIFEST,
    paths: cleanuparr::PATHS,
    acts: cleanuparr::acts,
    build: |s| Arc::new(cleanuparr::Cleanuparr(s)),
};

impl Registration {
    pub fn calls(&self) -> Calls {
        let reads = self
            .paths
            .iter()
            .fold(Calls::default(), |calls, path| calls.get(path));
        (self.acts)(reads)
    }

    pub fn connect(&self, id: String, endpoint: Arc<dyn Endpoint>) -> Arc<dyn Upkeep> {
        (self.build)(Service {
            id,
            name: self.manifest.name,
            endpoint,
        })
    }
}

/// A connected service.
pub struct Service {
    id: String,
    name: &'static str,
    endpoint: Arc<dyn Endpoint>,
}

impl Service {
    async fn read<T: DeserializeOwned>(
        &self,
        path: &str,
        params: &[(&str, String)],
    ) -> Result<T, EngineError> {
        let reply = self.endpoint.get(path, params).await?;
        reply.json().map_err(|_| EngineError::Decode {
            engine: self.name.into(),
            what: "answer",
            // What it says is not repeated: it can hold a credential.
            message: "Unexpected answer".into(),
        })
    }

    async fn change(&self, method: Method, path: &str, body: Body) -> Result<(), EngineError> {
        let reply = self.endpoint.pause(method, path, body).await?;
        if (200..300).contains(&reply.status) {
            return Ok(());
        }
        Err(EngineError::NotSent {
            engine: self.id.clone(),
            message: format!("{} answered {}", self.name, reply.status),
        })
    }
}

/// The names of those that are not on, or off, as asked. One the service no longer has is neither.
fn not_so(of: &[Work], now: &[Work], on: bool) -> Vec<String> {
    of.iter()
        .filter(|w| now.iter().any(|n| n.id == w.id && n.on != on))
        .map(|w| w.name.clone())
        .collect()
}

const fn key(optional: bool, help: &'static str) -> SecretSpec {
    SecretSpec {
        key: "apiKey",
        label: "API key",
        env_suffix: "API_KEY",
        optional,
        help: Some(help),
    }
}

/// A moment as a service writes it: with its zone, or in UTC without one.
fn moment(value: &Value) -> Option<DateTime<Utc>> {
    let text = value.as_str()?.trim();
    text.parse().ok().or_else(|| {
        ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S%.f"]
            .iter()
            .find_map(|form| NaiveDateTime::parse_from_str(text, form).ok())
            .map(|at| at.and_utc())
    })
}

/// `1 day`, `3 days`.
fn days(n: u64) -> String {
    count(n, "day", "days")
}

fn count(n: u64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}
