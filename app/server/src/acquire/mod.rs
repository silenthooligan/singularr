//! Native acquisition and permitted actions through Connected managers. The Native
//! paths share the same library checks, discovery and release decisions.
//!
//! - `eligibility`: the Native library and profile required to start acquisition.
//! - `verdict`: Singularr's verdict on each release, against the file held now (pure).
//! - `refusal`: what a manager's refusal of an import says, in Singularr's terms (pure).
//! - `model`: the answers.
//! - `service`: the searches, grabs, imports and removals, each made into an act.
//! - `acts`: their delivery through the outbox: the send, the read that confirms it, the events.
//! - `grabs`: a release a Native search found, sent to a download client as an act, and the
//!   record of what it was grabbed for.
//! - `wanted`: what a Native library's monitoring choices cover and the state each scope of a
//!   title reads; what the library holds, and whether an episode has aired.
//! - `schedule`: when a Native library searches by itself, what is wanted, and what each search
//!   came to.
//! - `cleanup`: a stuck download given up on, a failed or finished one taken out of its client.
//! - `failed`: a grab's download its client lists as Failed, recorded once; its release refused
//!   for the title's scope.

pub mod acts;
pub mod cleanup;
pub mod eligibility;
pub mod episode;
pub mod explanation;
pub mod failed;
pub mod grabs;
pub mod inbox;
pub mod model;
pub mod native;
pub mod readiness;
pub mod refusal;
pub mod schedule;
pub mod service;
pub mod verdict;
pub mod wanted;
