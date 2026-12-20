//! Recordings: one per video file in the folders of a home video or other video library (read-only
//! mounts), with years, chapters, people, places and notes. The file names give a first reading;
//! the owner's annotations, kept in Singularr's own tables, correct it. Nothing is written to a
//! folder. No outside metadata is used and nothing about the recordings leaves the server.

#[cfg(feature = "ssr")]
pub mod facts;
pub mod model;
pub mod scan;

#[cfg(feature = "ssr")]
pub mod service;
#[cfg(feature = "ssr")]
pub mod store;
