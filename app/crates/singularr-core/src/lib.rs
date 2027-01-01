//! Singularr's pure logic. No IO, no async, no clock: everything here is a function of its inputs,
//! so the server, the tests and (later) the browser all get the same answer.
//!
//! - [`airing`]: whether a date has passed, the one rule for an episode aired.
//! - [`release`]: turn a release name into typed fields, with the evidence for each.
//! - [`policy`]: the rules model, scoring ([`policy::evaluate`]) and decisions ([`policy::decide`]).
//! - [`decision`]: one release offered by a source judged as a candidate (identity first, then
//!   the profile and the current file), and the automatic choice among them.
//! - [`naming`]: read a library's file names back into fields, and write the edition
//!   part of a name for each library.
//! - [`edition`]: the closed list of editions (`rules/editions.toml`) and which edition a name
//!   belongs to.
//! - [`profile`]: quality profiles, lists and advanced rules as a person edits them, compiled
//!   into a policy, and a policy file imported into them.
//! - [`convention`]: naming conventions: templates of tokens, the presets, the names they give.
//! - [`flow`]: processing flows as a person edits them, held to the refusals at save, read and
//!   written as TOML, and compiled into the Tdarr flow and libraries that run them.
//! - [`guide`]: the files a guide repository publishes for Radarr and Sonarr, read into types.
//! - [`media`]: what a file is, from the media info a manager reports of it: one name per codec,
//!   dynamic range and channel layout, and the words a search finds each name by.
//! - [`subtitle`]: how well an offered subtitle fits a video, and where its last line stands.
//! - [`torrent`]: what a release's file is, a torrent with its info hash or an NZB.
#![forbid(unsafe_code)]

pub mod airing;
pub mod captions;
pub mod convention;
pub mod decision;
pub mod dialogue;
pub mod edition;
pub mod flow;
pub mod guide;
pub mod media;
pub mod naming;
pub mod policy;
pub mod profile;
pub mod release;
pub mod subtitle;
pub mod timing;
pub mod torrent;
pub mod tracks;
pub mod translation;
pub mod units;

pub use edition::{Edition, EditionList, EditionRead};
pub use policy::{
    Action, Condition, Decision, EditionDecision, EvalContext, Lane, MediaInfo, Policy,
    PolicyError, Protection, SimulatedChange, TraceItem, Trait, TraitChange, Verdict,
};
pub use release::{
    AudioCodec, HdrFormat, MediaKind, ParseNote, ParsedRelease, Quality, Resolution, Source,
    VideoCodec,
};
