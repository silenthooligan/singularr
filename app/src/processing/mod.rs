//! Processing: what happens to a file after its import. The processing services (a worker
//! that rewrites files, a bridge that hands files to it and has the results imported) keep
//! their own history. This module reads it, keeps every run it has seen, links each run to the
//! title whose folder its files lie in, and says which runs are open, which a worker is on,
//! and which are stuck.
//!
//! The pass and the pages only read the services: they ask them through the `Processor` port
//! (`engines`), with GET and with the reads a service takes in a POST (a worker's own
//! records: its libraries, its flows, its totals, a file by its path). A file is handed to one of
//! a bridge's flows, an act of the outbox (`sends`), when the owner or a rule asks for it. The
//! owner changes a worker, an act of the outbox too (`worker_acts`), and the processing
//! controller writes its own flows and libraries into the worker the same way
//! (`controller_acts`, `controller`), and hands a run's output back through the title's manager
//! (`handback`). Each is done while the integration's access for it is `act`. The words for a
//! service's flows and triggers are its adapter's. So is the tag that
//! keeps a title away from it: this module knows the states of a run and nothing of any one
//! service.

pub mod controller;
pub mod controller_acts;
pub mod flows;
pub mod handback;
pub mod model;
pub mod protections;
pub mod rules;
pub mod runs;
pub mod sends;
pub mod service;
pub mod setup;
pub mod speech;
pub mod store;
pub mod triggers;
pub mod worker_acts;
