//! The music libraries: artists, albums and tracks read from each music library's folders
//! (read-only mounts), with formats, covers, missing years and duplicate folders. File names and
//! sizes are read; tags and audio are not, and nothing is written to a folder.

pub mod model;
pub mod scan;

#[cfg(feature = "ssr")]
pub mod service;
#[cfg(feature = "ssr")]
pub mod store;
