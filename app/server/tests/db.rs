//! Tests that need a PostgreSQL: the migrations, every store, the sync and its journal, the
//! downloads reconcile, API keys, and the routes end to end.
//!
//! They run only when `SINGULARR_TEST_DATABASE_URL` names a server the tests may create
//! databases on; without it each test says so and passes. The gate (`tools/gate.sh`, the
//! Dockerfile's check stage) starts a throwaway PostgreSQL 18 and runs them with the other
//! tests. Never point the variable at a database that holds anything: every test creates a
//! database of its own and drops it afterwards.
//!
//! The engines are recorded answers (`tests/fixtures`), sent through the real outbound
//! allowlist. No test talks to a real arr, qBittorrent or metadata provider.
#![cfg(feature = "ssr")]

use axum::body::Body;
use axum::http::{Request, StatusCode};
use singularr::api::routes;
use singularr::api::state::{AppState, Inner};
use singularr::catalog::ingest::Assess;
use singularr::catalog::model::{CopyQuery, TitleQuery};
use singularr::catalog::{service as catalog, sync as catalog_sync};
use singularr::core::auth::{self, Caller};
use singularr::core::config::{ArrConfig, ArrKind, ClientKind, Config, DownloadClientConfig};
use singularr::core::config::{PortalRoleConfig, SeerrConfig};
use singularr::core::error::AppError;
use singularr::core::journal::Journal;
use singularr::core::model::{Area, EventQuery, Grant, NewApiKey, Paging, SINGULARR};
use singularr::core::outbound::recorded::Recorded;
use singularr::core::outbound::{Allowlist, Body as Sent, Method, Outbound, Transport};
use singularr::core::runtime;
use singularr::core::{db, store as core_store};
use singularr::engines::RequestSite;
use singularr::engines::arr::{ArrClient, Radarr, Sonarr};
use singularr::engines::qbit::connect as connect_qbit;
use singularr::engines::service::{EngineSet, EngineSlot, PassOk, statuses};
use singularr::engines::{ClientDownload, DownloadClient, LibraryEngine};
use singularr::homemovies::model::{InboxQuery, TapePatch, TapeQuery};
use singularr::homemovies::service::{self as homemovies, HomeMovies};
use singularr::lifecycle::claims;
use singularr::lifecycle::downloads::{Claims, reconcile};
use singularr::lifecycle::jobs::{self as runtime_jobs, Jobs, JobsDeps};
use singularr::lifecycle::model::DownloadQuery;
use singularr::lifecycle::sync::{self as lifecycle_sync, SyncDeps, SyncHandle, titles_pass};
use singularr::lifecycle::{service as downloads, store as downloads_store};
use singularr::metadata::service::ProviderSet;
use singularr::music::model::{AlbumQuery, ArtistQuery};
use singularr::music::service::{self as music, MusicLibrary};
use singularr::policy::model::SimulateRequest;
use singularr::policy::{self, ActivePolicy, BUILTIN, PolicySource};
use singularr::processing::model::{Moment, RunFilter, StateFilter};
use singularr::processing::{service as processing, store as processing_store};
use singularr::releases::assess::Assessor;
use singularr::releases::model::{ScoreRequest, ShadowQuery};
use singularr::releases::service as releases;
use singularr::requests::discover::{DiscoverCache, discover};
use singularr::requests::model::{DiscoverQuery, RequestQuery};
use singularr::requests::role::{self as portal_role, Kept};
use singularr::requests::rules::Rules;
use singularr::requests::service::{self as requests_service, Requests};
use singularr::requests::sync::{PassConfig, requests_pass};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tower::ServiceExt;

const RADARR: &str = "http://192.0.2.61:7979";
const RADARR4K: &str = "http://192.0.2.61:7978";
#[path = "db_cases/acquire.rs"]
mod acquire;
#[path = "db_cases/backup.rs"]
mod backup;
#[path = "db_cases/callers.rs"]
mod callers;
#[path = "db_cases/catalog_and_libraries.rs"]
mod catalog_and_libraries;
// The stuck, failed and finished downloads Singularr removes (#671).
#[path = "db_cases/download_cleanup.rs"]
mod download_cleanup;
#[path = "db_cases/episode_workflow.rs"]
mod episode_workflow;

// Failed downloads of Native grabs (GitHub #12).
#[path = "db_cases/failed_downloads.rs"]
mod failed_downloads;
#[path = "db_cases/failed_downloads_down.rs"]
mod failed_downloads_down;

#[cfg(target_os = "linux")]
#[path = "db_cases/library_retention.rs"]
mod library_retention;

#[cfg(target_os = "linux")]
#[path = "db_cases/compared.rs"]
mod compared;
#[path = "db_cases/comparison.rs"]
mod comparison;
#[path = "db_cases/connected_requests.rs"]
mod connected_requests;
#[cfg(target_os = "linux")]
#[path = "db_cases/folder_import.rs"]
mod folder_import;
#[path = "db_cases/import_receipts_down.rs"]
mod import_receipts_down;
#[path = "db_cases/library_configuration.rs"]
mod library_configuration;
#[path = "db_cases/library_folders.rs"]
mod library_folders;
#[path = "db_cases/library_history.rs"]
mod library_history;
#[path = "db_cases/library_readiness.rs"]
mod library_readiness;
#[path = "db_cases/library_reading.rs"]
mod library_reading;
#[path = "db_cases/library_routes.rs"]
mod library_routes;
#[path = "db_cases/library_rules_down.rs"]
mod library_rules_down;
#[path = "db_cases/library_shelf.rs"]
mod library_shelf;
#[path = "db_cases/library_types.rs"]
mod library_types;
#[path = "db_cases/manager_acts.rs"]
mod manager_acts;
#[path = "db_cases/manager_connection.rs"]
mod manager_connection;
#[path = "db_cases/manager_history.rs"]
mod manager_history;
#[path = "db_cases/manager_imports.rs"]
mod manager_imports;
#[path = "db_cases/managers.rs"]
mod managers;
#[cfg(target_os = "linux")]
#[path = "db_cases/manual_import.rs"]
mod manual_import;
#[path = "db_cases/metadata.rs"]
mod metadata;
#[path = "db_cases/monitoring_transfer.rs"]
mod monitoring_transfer;
#[path = "db_cases/movie_browse.rs"]
mod movie_browse;
#[path = "db_cases/movie_browse_index.rs"]
mod movie_browse_index;
#[path = "db_cases/movie_browse_worker.rs"]
mod movie_browse_worker;
#[path = "db_cases/music_and_search.rs"]
mod music_and_search;
#[path = "db_cases/naming_settled.rs"]
mod naming_settled;
#[path = "db_cases/native_auto_search.rs"]
mod native_auto_search;
#[path = "db_cases/native_catalog.rs"]
mod native_catalog;
#[path = "db_cases/native_decision.rs"]
mod native_decision;
#[cfg(target_os = "linux")]
#[path = "db_cases/native_editions.rs"]
mod native_editions;
#[cfg(target_os = "linux")]
#[path = "db_cases/native_files.rs"]
mod native_files;
#[path = "db_cases/native_flows_down.rs"]
mod native_flows_down;
#[cfg(target_os = "linux")]
#[path = "db_cases/native_folder_moves.rs"]
mod native_folder_moves;
#[path = "db_cases/native_fulfillments_down.rs"]
mod native_fulfillments_down;
#[path = "db_cases/native_grab.rs"]
mod native_grab;
#[path = "db_cases/native_import.rs"]
mod native_import;
#[path = "db_cases/native_jellyfin.rs"]
mod native_jellyfin;
#[path = "db_cases/native_monitoring.rs"]
mod native_monitoring;
#[path = "db_cases/native_monitoring_down.rs"]
mod native_monitoring_down;
#[path = "db_cases/native_monitoring_holds.rs"]
mod native_monitoring_holds;
#[cfg(target_os = "linux")]
#[path = "db_cases/native_place.rs"]
mod native_place;
#[path = "db_cases/native_plex_files.rs"]
mod native_plex_files;
#[path = "db_cases/native_replacements.rs"]
mod native_replacements;
#[path = "db_cases/native_requests.rs"]
mod native_requests;
#[path = "db_cases/native_requests_down.rs"]
mod native_requests_down;
#[cfg(target_os = "linux")]
#[path = "db_cases/native_server.rs"]
mod native_server;
#[path = "db_cases/native_subtitle_search.rs"]
mod native_subtitle_search;
#[path = "db_cases/native_subtitles.rs"]
mod native_subtitles;
#[path = "db_cases/outbound_calls.rs"]
mod outbound_calls;
#[path = "db_cases/outbox_and_jobs.rs"]
mod outbox_and_jobs;
#[path = "db_cases/owner_second_factor_sealed_down.rs"]
mod owner_second_factor_sealed_down;
#[path = "db_cases/pages.rs"]
mod pages;
#[path = "db_cases/path_change.rs"]
mod path_change;
#[path = "db_cases/plays.rs"]
mod plays;
#[path = "db_cases/pools.rs"]
mod pools;
#[path = "db_cases/portal_sign_in.rs"]
mod portal_sign_in;
#[path = "db_cases/processing_protections.rs"]
mod processing_protections;
#[path = "db_cases/processing_rules.rs"]
mod processing_rules;
#[path = "db_cases/processing_runs.rs"]
mod processing_runs;
#[path = "db_cases/processing_sends.rs"]
mod processing_sends;
#[path = "db_cases/processing_trials_down.rs"]
mod processing_trials_down;
#[path = "db_cases/processing_triggers_down.rs"]
mod processing_triggers_down;
#[path = "db_cases/processing_worker.rs"]
mod processing_worker;
#[path = "db_cases/push_key.rs"]
mod push_key;
#[path = "db_cases/release_inbox.rs"]
mod release_inbox;
#[path = "db_cases/request_policies.rs"]
mod request_policies;
#[path = "db_cases/requests.rs"]
mod requests;
#[path = "db_cases/requests_holds.rs"]
mod requests_holds;
#[path = "db_cases/requests_portal.rs"]
mod requests_portal;
#[path = "db_cases/requests_recovery.rs"]
mod requests_recovery;
#[path = "db_cases/requests_speed.rs"]
mod requests_speed;
#[path = "db_cases/requests_within.rs"]
mod requests_within;
#[path = "db_cases/restore_hold.rs"]
mod restore_hold;
#[path = "db_cases/rollbacks.rs"]
mod rollbacks;
#[path = "db_cases/runner_trials_down.rs"]
mod runner_trials_down;
#[path = "db_cases/service_connection.rs"]
mod service_connection;
#[path = "db_cases/settings.rs"]
mod settings;
#[path = "db_cases/show_browse.rs"]
mod show_browse;
#[path = "db_cases/subtitle_library.rs"]
mod subtitle_library;
#[path = "db_cases/support.rs"]
mod support;
#[path = "db_cases/takeover.rs"]
mod takeover;
#[path = "db_cases/title_facts.rs"]
mod title_facts;
#[path = "db_cases/title_history.rs"]
mod title_history;
#[path = "db_cases/title_lists.rs"]
mod title_lists;
#[path = "db_cases/title_numbers.rs"]
mod title_numbers;
#[path = "db_cases/viewer_access.rs"]
mod viewer_access;

use support::*;

const SONARR: &str = "http://192.0.2.61:8989";
const QBIT: &str = "http://192.0.2.62:8080";
const SEERR: &str = "http://192.0.2.62:5055";
const PLEX: &str = "http://10.0.0.30:32400";
const MEILI: &str = "http://10.0.0.9:7700";
const BRIDGE: &str = "http://10.0.0.60:8787";
const TDARR: &str = "http://10.0.0.60:8265";
const WHISPER: &str = "http://whisper.test:9000";
const AI: &str = "http://ai.test:11434";

fn fixture(name: &str) -> String {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// A database of its own for one test, dropped when the test ends.
struct TestDb {
    pool: PgPool,
    admin: PgPool,
    name: String,
}

impl TestDb {
    /// `None` when no test server is configured.
    async fn new(test: &str) -> Option<TestDb> {
        let t = TestDb::bare(test).await?;
        db::migrate(&t.pool).await.expect("the migrations apply");
        Some(t)
    }

    /// A database with no migration applied. `None` when no test server is configured.
    async fn bare(test: &str) -> Option<TestDb> {
        let Ok(url) = std::env::var("SINGULARR_TEST_DATABASE_URL") else {
            // The gate sets SINGULARR_TEST_DATABASE=required: a skip fails there.
            assert!(
                std::env::var("SINGULARR_TEST_DATABASE").as_deref() != Ok("required"),
                "{test}: no SINGULARR_TEST_DATABASE_URL (SINGULARR_TEST_DATABASE=required)"
            );
            eprintln!(
                "{test}: skipped, SINGULARR_TEST_DATABASE_URL is not set (see tools/gate.sh)"
            );
            return None;
        };
        let admin = PgPoolOptions::new()
            .max_connections(2)
            .connect(&url)
            .await
            .expect("the test database server is reachable");
        let name = format!("mq_{}_{}", test, uuid_like());
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE \"{name}\"")))
            .execute(&admin)
            .await
            .expect("create the test database");
        let base = url.rsplit_once('/').map(|(b, _)| b).unwrap_or(&url);
        let pool = PgPoolOptions::new()
            .max_connections(8)
            .connect(&format!("{base}/{name}"))
            .await
            .expect("connect to the test database");
        Some(TestDb { pool, admin, name })
    }

    async fn drop_db(self) {
        self.pool.close().await;
        let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP DATABASE IF EXISTS \"{}\" WITH (FORCE)",
            self.name
        )))
        .execute(&self.admin)
        .await;
    }
}

// Test roles are cluster-wide. Parallel tests can observe the same clock
// tick in one process, so use a counter for each process and a random suffix
// to separate independent test binaries. Keep names short for PostgreSQL.
fn uuid_like() -> String {
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    static RUN: OnceLock<u64> = OnceLock::new();
    let run = RUN.get_or_init(|| uuid::Uuid::new_v4().as_u64_pair().1);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("{n:04x}{run:016x}")
}

#[test]
fn disposable_names_are_distinct_across_parallel_workers() {
    let mut names = std::collections::HashSet::new();
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..8)
            .map(|_| scope.spawn(|| (0..1024).map(|_| uuid_like()).collect::<Vec<_>>()))
            .collect();
        for worker in workers {
            for name in worker.join().unwrap() {
                assert!(names.insert(name));
            }
        }
    });
    assert_eq!(names.len(), 8192);
}
