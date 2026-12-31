//! The request and response types the server and the browser share. The server writes them
//! (`app`), the browser reads them (`singularr-ui`, built for wasm32), so the two cannot drift: a
//! field added, renamed or dropped here changes both at once.
//!
//! - [`workspace`]: `GET /api/v1/workspace`, what every page of the workspace starts from.
//! - [`integration`]: one configured integration and its health, and what Singularr may do with
//!   it.
//!
//! The JSON is the API's: each type keeps its name and its serde attributes, and the app's paths
//! re-export them. A field the server leaves out when it is empty reads back as empty
//! (`#[serde(default)]`), so every answer the server writes reads back whole. With `openapi` each
//! type derives `utoipa::ToSchema` for the server's OpenAPI document. More types move here as the
//! routes that read them move to the browser.
#![forbid(unsafe_code)]

pub mod integration;
pub mod workspace;

pub use integration::{ActionView, IntegrationView};
