//! Titles, seasons, episodes, copies and libraries: one catalog over every engine.

pub mod model;

#[cfg(feature = "ssr")]
pub mod configuration;
#[cfg(feature = "ssr")]
pub mod cuts;
#[cfg(feature = "ssr")]
pub mod defined;

#[cfg(feature = "ssr")]
pub mod edition_tags;
#[cfg(feature = "ssr")]
pub mod facts;
#[cfg(feature = "ssr")]
pub mod file_releases;
#[cfg(feature = "ssr")]
pub mod folders;
#[cfg(feature = "ssr")]
pub mod ingest;
#[cfg(feature = "ssr")]
pub mod manager_rules;
#[cfg(feature = "ssr")]
pub mod movie_imports;
#[cfg(feature = "ssr")]
/// The number each title goes by.
#[cfg(feature = "ssr")]
pub mod numbers;
#[cfg(feature = "ssr")]
pub mod origins;

pub mod own;
#[cfg(feature = "ssr")]
pub mod reading;
#[cfg(feature = "ssr")]
pub mod scan;
#[cfg(feature = "ssr")]
pub mod server_files;
#[cfg(feature = "ssr")]
mod server_identity;
#[cfg(feature = "ssr")]
pub mod service;
#[cfg(feature = "ssr")]
pub mod shelf;
#[cfg(feature = "ssr")]
pub mod sidebar;
#[cfg(feature = "ssr")]
pub mod store;
#[cfg(feature = "ssr")]
pub mod streams;
#[cfg(feature = "ssr")]
pub mod sync;
#[cfg(feature = "ssr")]
pub mod tags;
