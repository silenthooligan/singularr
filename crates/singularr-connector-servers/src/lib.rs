//! Media server registrations. The host keeps all credentials and checks the
//! exact registration and call class before it sends a request.

#![forbid(unsafe_code)]

#[cfg(feature = "alternate-media-servers")]
pub mod jellyfin;
mod manifests;
pub mod plex;

#[cfg(feature = "alternate-media-servers")]
use jellyfin::Dialect;
use singularr_sdk::{
    async_trait,
    http::{Calls, OutResponse},
    kinds::{EngineError, MediaServer},
    manifest::Manifest,
};
use std::sync::Arc;

#[derive(Clone, Copy)]
pub enum Read {
    Json,
    Photo,
    Poster,
}

#[async_trait]
pub trait Endpoint: Send + Sync {
    /// The only response header needed by either protocol is the content type.
    async fn read(&self, path: &str, kind: Read) -> Result<OutResponse, EngineError>;
}

#[async_trait]
pub trait PlexEndpoint: Endpoint {
    /// The existing Plex scan is separate from all reads.
    async fn scan(&self, path: &str) -> Result<(), EngineError>;
}

pub trait Endpoints {
    fn plex(&self) -> Option<Arc<dyn PlexEndpoint>>;
    #[cfg(feature = "alternate-media-servers")]
    fn alternate(&self, _dialect: Dialect) -> Option<Arc<dyn Endpoint>> {
        // Another workspace package can enable this feature independently.
        // A host must explicitly supply the credentials for these servers.
        None
    }
}

pub enum Server {
    Plex(Arc<plex::Plex>),
    #[cfg(feature = "alternate-media-servers")]
    Alternate(Arc<jellyfin::Jellyfin>),
}

impl Server {
    /// Only a Plex reader can perform the host's existing native handoff.
    pub fn plex(&self) -> Option<Arc<plex::Plex>> {
        match self {
            Self::Plex(p) => Some(p.clone()),
            #[cfg(feature = "alternate-media-servers")]
            Self::Alternate(_) => None,
        }
    }

    pub fn reader(&self) -> Arc<dyn MediaServer> {
        match self {
            Self::Plex(p) => p.clone(),
            #[cfg(feature = "alternate-media-servers")]
            Self::Alternate(j) => j.clone(),
        }
    }
}

pub struct Registration {
    pub manifest: &'static Manifest,
    pub root: fn(&str) -> String,
    pub calls: fn() -> Calls,
    pub connect: fn(String, &str, &dyn Endpoints) -> Option<Server>,
}

pub const PLEX: Registration = Registration {
    manifest: &manifests::PLEX,
    root: str::to_owned,
    calls: plex::calls,
    connect: |id, web, out| {
        Some(Server::Plex(Arc::new(plex::Plex::new(
            id,
            web,
            out.plex()?,
        ))))
    },
};

#[cfg(feature = "alternate-media-servers")]
pub const JELLYFIN: Registration = Registration {
    manifest: &manifests::JELLYFIN,
    root: |base| jellyfin::api_root(base, Dialect::Jellyfin),
    calls: || jellyfin::calls(Dialect::Jellyfin),
    connect: |id, web, out| {
        Some(Server::Alternate(Arc::new(jellyfin::Jellyfin::new(
            id,
            web,
            Dialect::Jellyfin,
            out.alternate(Dialect::Jellyfin)?,
        ))))
    },
};

#[cfg(feature = "alternate-media-servers")]
pub const EMBY: Registration = Registration {
    manifest: &manifests::EMBY,
    root: |base| jellyfin::api_root(base, Dialect::Emby),
    calls: || jellyfin::calls(Dialect::Emby),
    connect: |id, web, out| {
        Some(Server::Alternate(Arc::new(jellyfin::Jellyfin::new(
            id,
            web,
            Dialect::Emby,
            out.alternate(Dialect::Emby)?,
        ))))
    },
};

pub const ALL: &[Registration] = &[
    PLEX,
    #[cfg(feature = "alternate-media-servers")]
    JELLYFIN,
    #[cfg(feature = "alternate-media-servers")]
    EMBY,
];
