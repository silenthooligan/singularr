//! The processing pass, and how stored runs are read.
//!
//! The pass asks every processing service for its state and its jobs (GET, through its port),
//! links each job to the title whose folder its files lie in, and writes the jobs that are new
//! or changed. A job the service no longer lists stays: the table is the history. A file that
//! lies in no title's folder (its title moved since the run) is linked by the ids its path
//! names: `{tmdb-N}` or `{tvdb-N}` in a folder's name, then `{imdb-ttN}`.
//!
//! A pass reads at one of two cadences ([`Read`]). Every pass asks for the newest jobs alone,
//! which is light for the service. The whole list is asked for when no whole read stands: the
//! marker `ledger.whole_at` of the last one that ended well is missing or older than
//! [`WHOLE_READ_EVERY`] ([`ProcessingJob`]).
//!
//! A service lists its newest jobs and no more than so many at once. Where it can be asked
//! for more, two things keep the table whole: every pass asks it by id for the stored open
//! runs its read did not carry, so an old open run closes within a pass instead of never; and
//! a whole read that came back full reads on, page by page, into the older jobs.
//!
//! One thing is done to a service: a file is handed to one of its flows ([`send`]), as an act of
//! the outbox (`super::sends`), when the owner or a rule asks for it and `core::outbound` lets the
//! call through.
//!
//! What is being worked on is never stored. It is asked of the services when a page needs it
//! ([`live`]) and joined to the stored runs when they are read ([`Reading`]): a staged run a
//! worker is on is `working`, and an open run that started long ago with no worker on it is
//! stuck. A worker is on a run when its file is the run's queue path, or when it names the
//! footprint that the worker's own record of the run's queue file carries: a worker that runs
//! a flow works on a copy of the file in its own cache folder.
//!
//! A worker service has records of its own. Its libraries and flows are configuration: the
//! adapter reads them with every whole read and with any pass of a process that holds none. It
//! keeps them in memory. A run is placed in the library whose folder its queue path lies below
//! ([`placed`]). Where the file of an open run stands in the worker's records is asked with the
//! live state ([`live_files`]). It is never stored. It says why a stuck run is stuck.
//!
//! The processing job looks for runs that went stuck right after a pass ([`ProcessingJob`]). It
//! then confirms the open sends whose runs the service shows now: the run a send opened confirms
//! its act ([`super::sends::confirm_by_runs`]).

use super::model::{
    FlowStat, IMPORTED, Link, LiveFile, LiveWorker, Run, STUCK_AFTER, STUCK_AFTER_DEFAULT,
    file_name, fingerprint, is_stuck, queue_of, saved, shown_state, stuck_why, took,
    worker_by_footprint, worker_of,
};
use super::store;
use super::{controller, model, rules, sends};
use crate::catalog::store as catalog_store;
use crate::core::journal::{Journal, event};
use crate::core::runtime::{Cx, Done, Failed, Handler};
use crate::core::units;
use crate::engines::service::{EngineSet, PassOk};
use crate::engines::{
    EngineError, FileAnswer, Processor, ProcessorFlow, ProcessorRun, ProcessorStatus, Refusal,
    SENDER, Sent, TriggerWords, WorkerFile, WorkerFlow, WorkerLibrary, WorkerReport,
};
use crate::lifecycle::claims;
use crate::lifecycle::sync::{Last, Run as PassRun, end_run};
use crate::metadata::record::{
    EpisodeRef, ProcessingRun, RunEvent, RunFile, RunFlow, RunInWorker, RunLibrary, RunReplaced,
    RunTrigger, RunWorker,
};
use crate::settings::Settings;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures::future::join_all;
use serde_json::json;
use singularr_core::naming::parse_library_name;
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

mod flows;
mod jobs;
mod ledger;
mod linking;
mod reading;
mod workers;

pub use flows::*;
pub use jobs::*;
pub use ledger::*;
pub use linking::*;
pub use reading::*;
pub use workers::*;

#[cfg(test)]
mod tests;
