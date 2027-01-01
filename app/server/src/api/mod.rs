//! The API: `/api/v1` routes, the OpenAPI document, the event stream, API keys and what each key
//! may do (`gates`).
//! Long answers leave compressed (`compress`).

pub mod model;

#[cfg(feature = "ssr")]
pub mod acquire;
#[cfg(feature = "ssr")]
pub mod acts;
#[cfg(feature = "ssr")]
mod artwork;
#[cfg(feature = "ssr")]
pub mod compress;
#[cfg(feature = "ssr")]
pub mod config;
#[cfg(feature = "ssr")]
pub mod connection;
mod defined_libraries;
#[cfg(feature = "ssr")]
pub mod demand;
mod direct_indexers;
#[cfg(feature = "ssr")]
pub mod episode_requests;
#[cfg(feature = "ssr")]
pub mod failed_releases;
#[cfg(feature = "ssr")]
pub mod gates;
#[cfg(feature = "ssr")]
pub mod guides;
#[cfg(feature = "ssr")]
pub mod hold;
pub mod impact;
#[cfg(feature = "ssr")]
pub mod imports;
#[cfg(feature = "ssr")]
pub mod journal;
mod library_configuration;
#[cfg(feature = "ssr")]
mod library_readiness;
mod library_routes;
pub mod manager_connection;
mod manager_folders;
#[cfg(feature = "ssr")]
pub mod metadata;
#[cfg(feature = "ssr")]
pub mod monitoring;
pub mod naming;
#[cfg(feature = "ssr")]
pub mod native_auto;
mod native_grab;
#[cfg(feature = "ssr")]
pub mod native_requests;
mod native_search;
#[cfg(feature = "ssr")]
pub mod notifications;
#[cfg(feature = "ssr")]
pub mod origin;
#[cfg(feature = "ssr")]
pub mod pages;
#[cfg(feature = "ssr")]
pub mod panels;
#[cfg(feature = "ssr")]
pub mod portal_viewers;
#[cfg(feature = "ssr")]
pub mod processing;
#[cfg(feature = "ssr")]
pub mod processing_flows;
#[cfg(feature = "ssr")]
pub mod processing_protections;
#[cfg(feature = "ssr")]
pub mod processing_rules;
pub mod processing_runs;
pub mod profiles;
mod provider_accounts;
pub mod request_letters;
pub mod request_transfer;
pub mod request_updates;
#[cfg(feature = "ssr")]
pub mod routes;
#[cfg(feature = "ssr")]
pub mod rules;
#[cfg(feature = "ssr")]
pub mod search;
#[cfg(feature = "ssr")]
pub mod sections;
#[cfg(feature = "ssr")]
pub mod server;
pub mod service_connection;
#[cfg(feature = "ssr")]
pub mod setup;
#[cfg(feature = "ssr")]
pub mod state;
#[cfg(feature = "ssr")]
pub mod stats;
#[cfg(feature = "ssr")]
pub mod storage;
mod takeover;
#[cfg(feature = "ssr")]
mod title_folders;
pub mod worker;
