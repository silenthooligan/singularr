//! Singularr, a self-hosted workspace for media management on Plex, Jellyfin or Emby. One binary, a
//! modular monolith.
//!
//! The modules are layers, lowest first: `core`, `settings`, `policy`, `guides`, `catalog`, `releases`,
//! `engines`, `metadata`, `lifecycle`, `acquire`, `processing`, `plays`, `requests`, `import`, `music`,
//! `homemovies`, `search`, `notify`, `backup`, `face`, `workflows`, `api`, `client`. A module imports only the modules before it in that
//! list, `singularr-core`, `singularr-sdk`, `singularr-platform` and `singularr-api`; `client` also imports `singularr-ui`, the
//! Leptos interface it renders. SQL lives only in a module's own `store.rs`. Every outbound HTTP
//! call goes through `core::outbound`. See DESIGN.md.
//!
//! The interface is not in this crate: it is the web client in `web/`, static files that read
//! `/api/v1`, which `client` hands out; and, behind a flag that is off by default, the Leptos
//! interface of `singularr-ui`, which `client` renders.
#![forbid(unsafe_code)]
#![recursion_limit = "512"]

pub mod core;

/// Every setting described as data, where each value comes from, and the values saved here.
#[cfg(feature = "ssr")]
pub mod settings;

pub mod policy;

/// The guide catalog: what a guide publishes for Radarr and Sonarr, fetched whole and read.
#[cfg(feature = "ssr")]
pub mod guides;

pub mod catalog;

pub mod releases;

pub mod engines;

pub mod metadata;

pub mod lifecycle;

/// Search, grab and import through the managers: every release a search found with Singularr's
/// verdict beside the manager's, and the managers' acts, each journaled.
#[cfg(feature = "ssr")]
pub mod acquire;

/// What the processing services did to each file after its import: their runs, kept and linked
/// to titles.
#[cfg(feature = "ssr")]
pub mod processing;

/// Who played what, when, where and how: the media server's sessions and history, and
/// Tautulli, as one row per play.
#[cfg(feature = "ssr")]
pub mod plays;

pub mod requests;

/// Native import: a finished download a grab names, examined, matched, decided and named for its
/// Native library.
#[cfg(feature = "ssr")]
pub mod import;

/// Missing subtitles of the Native libraries: what is wanted, the search at a provider, the choice and
/// the download.
#[cfg(feature = "ssr")]
pub mod subtitles;

/// Movies and seasons of the Native libraries removed by the owner's rules: watched, or not played for a
/// long time.
#[cfg(feature = "ssr")]
pub mod retention;
#[cfg(feature = "ssr")]
pub mod title_lists;

pub mod music;

pub mod homemovies;

/// Search over what the library has: built in (PostgreSQL), or Meilisearch when configured.
pub mod search;

/// Notifications: channels, the events they subscribe to, and the messages they are sent.
#[cfg(feature = "ssr")]
pub mod notify;

/// Backups of the workspace's database, their restore into an empty database, and the check that
/// proves one restores (`singularrd backup`, `restore`, `restore-check`).
#[cfg(feature = "ssr")]
pub mod backup;

/// Singularr Requests, the public face (`SINGULARR_FACE=requests`).
#[cfg(feature = "ssr")]
pub mod face;

/// Native acquisition shared by owner commands, request fulfillment and recovery.
#[cfg(feature = "ssr")]
pub mod workflows;

pub mod api;

/// The web client's files (`web/` in the repository), handed out at clean addresses.
#[cfg(feature = "ssr")]
pub mod client;

/// The router the owner's process serves: the routes that outlast a connection change, the
/// request metrics, and the hand-off to the workspace in force. Above `api` and `client`, which
/// it assembles.
#[cfg(feature = "ssr")]
pub mod front;
