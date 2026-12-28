//! Requests from both Seerr sites in one list, with the season gate and the friend-request
//! cleanup that apply to each, and the discover lists with what Singularr holds of each title.
//!
//! Stage 1 reads: every request on both sites every few minutes, each title looked up once,
//! the discover lists on demand (kept 30 minutes). Approving, declining and requesting are
//! stage 2. Seerr stays the interface outside users reach.

pub mod diff;
pub mod model;
pub mod rules;

#[cfg(feature = "ssr")]
pub use store::{approvals, targets};
#[cfg(feature = "ssr")]
pub mod connected;
#[cfg(feature = "ssr")]
pub mod discover;
#[cfg(feature = "ssr")]
pub mod fulfillment;
#[cfg(feature = "ssr")]
pub mod intents;
#[cfg(feature = "ssr")]
pub mod migration;
/// Requests fulfilled by Singularr on a Native library (#66).
#[cfg(feature = "ssr")]
pub mod native;
#[cfg(feature = "ssr")]
pub mod policy;
#[cfg(feature = "ssr")]
pub mod ratings;
/// The portal's database role, kept by the full process at each start.
#[cfg(feature = "ssr")]
pub mod role;
#[cfg(feature = "ssr")]
pub mod service;
/// The portal's sessions, pruned by a job of the full process.
#[cfg(feature = "ssr")]
pub mod sessions;
#[cfg(feature = "ssr")]
pub mod store;
#[cfg(feature = "ssr")]
pub mod sync;
