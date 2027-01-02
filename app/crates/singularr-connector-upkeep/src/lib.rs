//! Bazarr, Maintainerr and Cleanuparr: how each is set to work, and what it did lately.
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
use singularr_sdk::http::{Calls, QueryEndpoint};
use singularr_sdk::kinds::EngineError;
use singularr_sdk::manifest::{Manifest, SecretSpec};
use singularr_sdk::upkeep::Upkeep;
use singularr_sdk::{DateTime, NaiveDateTime, Utc};
use std::sync::Arc;

/// The host's reader for one path of a service.
type Reader = Box<dyn Fn(&str) -> Arc<dyn QueryEndpoint> + Send + Sync>;

pub struct Registration {
    pub manifest: &'static Manifest,
    /// Every path it reads. `{id}` stands for one segment.
    paths: &'static [&'static str],
    build: fn(Service) -> Arc<dyn Upkeep>,
}

pub const BAZARR: Registration = Registration {
    manifest: &bazarr::MANIFEST,
    paths: bazarr::PATHS,
    build: |s| Arc::new(bazarr::Bazarr(s)),
};
pub const MAINTAINERR: Registration = Registration {
    manifest: &maintainerr::MANIFEST,
    paths: maintainerr::PATHS,
    build: |s| Arc::new(maintainerr::Maintainerr(s)),
};
pub const CLEANUPARR: Registration = Registration {
    manifest: &cleanuparr::MANIFEST,
    paths: cleanuparr::PATHS,
    build: |s| Arc::new(cleanuparr::Cleanuparr(s)),
};

impl Registration {
    pub fn calls(&self) -> Calls {
        self.paths
            .iter()
            .fold(Calls::default(), |calls, path| calls.get(path))
    }

    /// The host supplies an authenticated reader for a path. Its rule passes only those of
    /// [`Registration::calls`].
    pub fn connect(
        &self,
        id: String,
        reader: impl Fn(&str) -> Arc<dyn QueryEndpoint> + Send + Sync + 'static,
    ) -> Arc<dyn Upkeep> {
        (self.build)(Service {
            id,
            name: self.manifest.name,
            reader: Box::new(reader),
        })
    }
}

/// A connected service.
pub struct Service {
    id: String,
    name: &'static str,
    reader: Reader,
}

impl Service {
    async fn read<T: DeserializeOwned>(
        &self,
        path: &str,
        params: &[(&str, String)],
    ) -> Result<T, EngineError> {
        let reply = (self.reader)(path).get(params).await?;
        reply.json().map_err(|_| EngineError::Decode {
            engine: self.name.into(),
            what: "answer",
            // What it says is not repeated: it can hold a credential.
            message: "Unexpected answer".into(),
        })
    }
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
