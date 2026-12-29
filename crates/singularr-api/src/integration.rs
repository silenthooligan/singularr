//! One configured integration and its health, as the workspace record names it, and what
//! Singularr can do to it beyond reading it. The app's `engines::model` and the platform's
//! `access` re-export them at their old paths.

use serde::{Deserialize, Serialize};

/// One thing Singularr can do to an integration beyond reading it: `{id, label, access}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ActionView {
    /// `send`.
    pub id: String,
    /// `Send a file to a flow`.
    pub label: String,
    /// What Singularr may do with this action: `read` (it is not done) or `act`.
    pub access: String,
}

/// One configured integration and its health, as the workspace record names it:
/// `{id, type, name, role, state, version, detail, access, accessSource, actions}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct IntegrationView {
    pub id: String,
    /// `plex`, `radarr`, `sonarr`, a download client's (`qbittorrent`,
    /// `transmission`, `deluge`, `sabnzbd`, `nzbget`), `prowlarr`, `jackett`, `tdarr`, `hush`,
    /// `seerr` or `tautulli`.
    #[serde(rename = "type")]
    pub kind: String,
    pub name: String,
    /// What it does here: `media server`, `movies`, `shows`, `downloads`, `indexers`,
    /// `processing`, `requests`.
    pub role: String,
    /// `ok` (its last call succeeded), `warn` (not configured, not contacted yet, or a type
    /// this version lists without reading) or `down` (its last call failed).
    pub state: String,
    pub version: Option<String>,
    /// The state in words: why it is `warn` or `down`, or what the last pass read.
    pub detail: String,
    /// What Singularr may do with it: `read`, or `act` while at least one of its `actions` has
    /// the access `act`.
    pub access: String,
    /// Where `access` comes from, in the words of a setting's source: `default`,
    /// `environment`, `file` or `saved`. The environment and the file fix it.
    pub access_source: String,
    /// What Singularr can do to an integration of this type beyond reading it. Empty: it can
    /// only be read, and `access` is `read` whatever is asked.
    pub actions: Vec<ActionView>,
}
