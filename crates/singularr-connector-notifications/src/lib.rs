//! Notification fields and message bodies for the eight supported channels.
//! Credentials, recipients, network access and attempt ownership stay in the host.
#![forbid(unsafe_code)]

mod message;
pub mod model;
pub use message::{Draft, cut, discord, headline, html, markdown, slack, webhook};
pub use model::*;
