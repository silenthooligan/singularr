//! Notification fields and message bodies for the nine supported channels.
//! Credentials, recipients, network access and attempt ownership stay in the host.
#![forbid(unsafe_code)]

pub mod letter;
mod message;
pub mod model;
pub use message::{Draft, cut, discord, headline, html, markdown, slack, webhook};
pub use model::*;
