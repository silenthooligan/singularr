//! Singularr's platform: the runtime every module of the app stands on.
//!
//! - `db`: the pool and the migration runner. The migrations are the app's: it hands its
//!   migrator over.
//! - `journal` and `store`: the events and the API keys. An event is appended in the
//!   transaction that makes its change. It is published after the commit.
//! - `auth` and `identity`: who is calling (through the edge or with a key) and what they may do.
//! - `error` and `http`: problem documents, request ids, the health routes, the stop signal, the
//!   extractors that answer a malformed request with a problem. `api`: the platform's routes
//!   under `/api/v1` (the health, the caller, the journal, the keys) and their part of the
//!   OpenAPI document.
//! - `outbound` sends every HTTP call over the SDK's rules. `smtp` sends every mail.
//! - `push`: Web Push for one device. The notice encrypted for it and the token that names this
//!   installation to its push service. No I/O.
//! - `checks`: the recent checks of each integration, this process's own. `observe`: the names
//!   of the metrics.
//! - `runtime`: the durable jobs. Schedules, a tick, workers with leases and a heartbeat, the
//!   reaper, wake-ups, a supervisor. A run proves its lease where it writes. `markers`: what a
//!   pass knows across starts.
//! - `hold`: the hold after a restore. While it is open nothing is sent outward and every key is
//!   refused, until the owner resumes.
//! - `outbox`: the acts. An act is a row before it is sent. It is sent once by compare and set.
//!   Its answer or a read confirms it. The domains deliver their actions' acts.
//! - `media`: ffmpeg and ffprobe runs. `model`: pages, scopes, events and keys as the API
//!   answers them.
//! - `settings`: the settings mechanism over the fields the app describes (the sources of a
//!   value, the saved values, the save). `access`: what Singularr may do with each action of
//!   each integration. `integrations`: the integrations' rows (health, state, access).
//! - `config`: the bootstrap, read before anything else. The database login and its pool, the
//!   instance file, the owners and the edge, the time limit of a call and the face.
//!
//! The platform knows no domain module and no connector type. The app re-exports its modules at
//! their old paths: most from its `core`, `settings` from its `settings`, `access` and
//! `integrations` from its `engines`.
#![forbid(unsafe_code)]

pub mod access;
pub mod api;
pub mod auth;
pub mod checks;
pub mod config;
pub mod credentials;
pub mod db;
pub mod error;
pub mod hold;
pub mod http;
pub mod identity;
pub mod integrations;
pub mod journal;
pub mod markers;
/// ffmpeg and ffprobe: a run without a shell, capped and timed, and a file's probe.
pub mod media;
pub mod model;
pub mod observe;
pub mod outbound;
pub mod outbox;
pub mod placement;
pub mod push;
pub mod queue_directory;
pub mod runtime;
pub mod sealed_box;
pub mod settings;
pub mod signin;
pub mod smtp;
pub mod storage;
pub mod store;
