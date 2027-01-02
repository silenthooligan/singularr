//! The request site inside the full process: Singularr serves it itself, on a port of its own
//! (`core::config::RequestsSite`), so an installation runs one container. The address a visitor
//! comes by decides at the proxy in front which port they reach; what a signed-in person may ask
//! for is decided by their rights (`requests::access`). No header chooses between the two.
//!
//! What stays apart inside the one process:
//! - the routes: the site's router is built from its own routes alone ([`routes::router`]) and
//!   has a listener of its own. No owner route answers there, and no route of the site answers
//!   on the owner's port;
//! - who a person is: their session cookie and nothing else. The identity headers of a proxy,
//!   the edge token and `Authorization` are removed before any handler;
//! - the database: a pool of its own as the role of `deploy/requests-role.sql`, never the
//!   owner's login. The site's start check refuses a login that may do more than that role;
//! - the network: an outbound client of its own that reaches TMDB and plex.tv only;
//! - the pages: no script.
//!
//! What does not: the process that answers the site's visitors holds the engines' keys in its
//! memory. A process of its own (`SINGULARR_FACE=requests`) holds none, and stays possible.

use super::routes::{self, FaceState};
use crate::core::config::{Config, SiteConfig, SiteLogin};
use crate::core::outbound::{Allowlist, Outbound};
use crate::core::{db, http};
use crate::requests::{role, store};
use axum::Router;
use singularr_platform::credentials::KeyPlace;
use sqlx::PgPool;
use std::net::SocketAddr;

/// What the start says when no session secret is set and the installation's key cannot be read.
pub const NO_SECRET: &str = "The request site has no session secret: the installation's key could not be read. Set SINGULARR_REQUESTS_SESSION_SECRET (openssl rand -hex 32).";

/// What the start says of a database address the driver cannot read.
pub const NO_ADDRESS: &str = "SINGULARR_REQUESTS_DATABASE_URL is not a database address.";

/// The request site, ready to be served on its own listener.
pub struct Within {
    /// Where it listens.
    pub listen: SocketAddr,
    /// Its public origin.
    pub public_url: String,
    /// Its routes alone.
    pub app: Router,
    /// What those routes work with, to hand it another TMDB token.
    pub face: FaceState,
    pub limits: http::ServeLimits,
    /// Its pool, as its role. It connects at its first use.
    pub pool: PgPool,
    /// The hosts it may reach, for the start's lines.
    pub allow: Allowlist,
}

/// The site as `site` says it. `owner`: the full process's pool, whose database the role's login
/// is made for. `key`: the installation's key, from which the session secret is derived when
/// none is set. Nothing is connected or bound here.
pub fn build(
    config: &Config,
    site: &SiteConfig,
    owner: &PgPool,
    key: &KeyPlace,
) -> Result<Within, String> {
    let session_secret = match &site.session_secret {
        Some(given) => given.clone(),
        None => key
            .load(true)
            .map_err(|_| NO_SECRET.to_string())?
            .requests_session_secret(),
    };
    let pool = pool(site, owner)?;
    let allow = Allowlist::for_requests_face();
    let outbound =
        Outbound::new(allow.clone(), config.bootstrap.http_timeout).map_err(|e| e.to_string())?;
    let face = site.face(config, session_secret);
    let limits = routes::serve_limits(&face);
    let face = FaceState::new(face, pool.clone(), outbound);
    let app = routes::router(face.clone());
    Ok(Within {
        listen: site.listen,
        public_url: site.public_url.clone(),
        app,
        face,
        limits,
        pool,
        allow,
    })
}

/// The site's pool, as its role: the given address, or the role's login at the owner's database.
/// It connects at its first use.
pub fn pool(site: &SiteConfig, owner: &PgPool) -> Result<PgPool, String> {
    match &site.login {
        SiteLogin::Url(url) => {
            db::connect_lazy(url, site.db_max_connections).map_err(|e| match e {
                // The address holds a parameter the driver does not read: the words name it
                // and show the address bare.
                sqlx::Error::Configuration(why) => {
                    format!("SINGULARR_REQUESTS_DATABASE_URL cannot be used: {why}")
                }
                _ => NO_ADDRESS.to_string(),
            })
        }
        SiteLogin::Role {
            role: name,
            password,
        } => Ok(db::connect_lazy_as(
            owner,
            match name {
                Some(name) => name,
                None => role::script_role(),
            },
            password,
            site.db_max_connections,
        )),
    }
}

impl Within {
    /// The site's start check, the one it makes alone and at `/readyz`: every view it reads and
    /// every insert it makes, as its role.
    pub async fn check(&self) -> Result<(), store::FaceNotReady> {
        store::face_ready(&self.pool).await
    }
}
