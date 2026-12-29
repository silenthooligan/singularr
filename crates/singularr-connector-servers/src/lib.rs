//! Media server registrations. The host keeps all credentials and checks the
//! exact registration and call class before it sends a request.

#![forbid(unsafe_code)]

pub mod jellyfin;
mod manifests;
pub mod plex;

use jellyfin::Dialect;
use plex::{Episodes, NotScanned, PlacedFile, Shown};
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

#[async_trait]
pub trait ActEndpoint: Endpoint {
    /// The one call of Jellyfin and Emby that is no read: naming folders that changed.
    async fn send(&self, path: &str, body: &serde_json::Value) -> Result<(), EngineError>;
}

/// The media server of a library Singularr runs itself: what an import asks of it once its files
/// are in place.
#[async_trait]
pub trait LibraryServer: MediaServer {
    /// The server's name as the pages write it.
    fn label(&self) -> &'static str;

    /// Whether the server names the edition of a movie.
    fn names_editions(&self) -> bool;

    /// Where a library shows a placed movie file: under the movie with the TMDB id, under
    /// another item, or nowhere yet.
    async fn movie_shown(
        &self,
        section: &str,
        tmdb: i64,
        file: PlacedFile<'_>,
    ) -> Result<Shown, EngineError>;

    /// The episodes among which [`LibraryServer::episode_shown`] looks for the placed files of a
    /// show, read once for all of them.
    async fn episodes(
        &self,
        section: &str,
        tmdb: i64,
        files: &[PlacedFile<'_>],
    ) -> Result<Episodes, EngineError>;

    /// Where those episodes show a placed file: under that episode of the show, under another
    /// one, or nowhere yet.
    async fn episode_shown(
        &self,
        listed: &Episodes,
        season: i32,
        episode: i32,
        file: PlacedFile<'_>,
    ) -> Result<Shown, EngineError>;

    /// Ask the server to look at one folder of a library, or at the whole library (`folder`
    /// none).
    async fn scan(&self, section: &str, folder: Option<&str>) -> Result<(), NotScanned>;
}

pub trait Endpoints {
    fn plex(&self) -> Option<Arc<dyn PlexEndpoint>>;
    fn alternate(&self, _dialect: Dialect) -> Option<Arc<dyn ActEndpoint>> {
        // A host supplies the credentials of these servers explicitly.
        None
    }
}

pub enum Server {
    Plex(Arc<plex::Plex>),
    Alternate(Arc<jellyfin::Jellyfin>),
}

impl Server {
    /// The Plex server, where the caller needs what only Plex has.
    pub fn plex(&self) -> Option<Arc<plex::Plex>> {
        match self {
            Self::Plex(p) => Some(p.clone()),
            Self::Alternate(_) => None,
        }
    }

    /// The server as the libraries Singularr runs itself use it.
    pub fn library(&self) -> Arc<dyn LibraryServer> {
        match self {
            Self::Plex(p) => p.clone(),
            Self::Alternate(j) => j.clone(),
        }
    }

    pub fn reader(&self) -> Arc<dyn MediaServer> {
        match self {
            Self::Plex(p) => p.clone(),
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

pub const ALL: &[Registration] = &[PLEX, JELLYFIN, EMBY];
