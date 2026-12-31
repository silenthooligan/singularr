//! Metadata providers behind one port: TMDB, TVDB and TVmaze, and the rich records the
//! interface reads (titles, seasons, people, collections, lists, search), from TMDB through
//! the module's cache (`metadata_cache`).

pub mod model;
pub mod record;

#[cfg(feature = "ssr")]
pub mod artwork;
#[cfg(feature = "ssr")]
pub mod numbers;
#[cfg(feature = "ssr")]
pub mod records;
#[cfg(feature = "ssr")]
pub mod service;
#[cfg(feature = "ssr")]
mod standin;
#[cfg(feature = "ssr")]
pub mod store;
#[cfg(feature = "ssr")]
pub mod thumbhash;
#[cfg(feature = "ssr")]
pub mod tmdb;
#[cfg(feature = "ssr")]
pub mod tvdb;
#[cfg(feature = "ssr")]
pub mod tvmaze;

#[cfg(feature = "ssr")]
pub use singularr_sdk::metadata::{
    Found, MetadataError, MetadataProvider, TitleIds, seasons_from_episodes, year_of,
};

#[cfg(feature = "ssr")]
mod endpoints;
