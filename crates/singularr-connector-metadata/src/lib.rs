//! Provider protocols over a host-bound endpoint. Each connection supplies only
//! the configuration status and a checked reader. Credentials stay in the host.

#![forbid(unsafe_code)]

use singularr_sdk::async_trait;
use singularr_sdk::http::OutResponse;
use singularr_sdk::metadata::{self, MetadataError, ProviderSpec};
use std::sync::Arc;

pub mod standin;
pub mod tmdb;
pub mod tvdb;
pub mod tvmaze;

#[async_trait]
pub trait Endpoint: Send + Sync {
    /// Read at this provider. The host handles sign-in, response limits and retries.
    async fn get(&self, path: &str) -> Result<OutResponse, MetadataError>;
}

pub struct Connection {
    pub configured: bool,
    pub endpoint: Arc<dyn Endpoint>,
}

pub struct Registration<T> {
    pub spec: &'static ProviderSpec,
    pub connect: fn(Connection) -> T,
}

pub const TMDB: Registration<tmdb::Tmdb> = Registration {
    spec: &metadata::TMDB,
    connect: tmdb::Tmdb,
};

pub const TVDB: Registration<tvdb::Tvdb> = Registration {
    spec: &metadata::TVDB,
    connect: tvdb::Tvdb,
};

pub const TVMAZE: Registration<tvmaze::Tvmaze> = Registration {
    spec: &metadata::TVMAZE,
    connect: tvmaze::Tvmaze,
};
