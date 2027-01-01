//! `GET /api/v1/workspace`: what every page of the workspace starts from, with its parts. The
//! app's `api::pages::model` re-exports them at their old paths. The bell's removal holds
//! ([`RemovalHold`]) are a request type as well: Remove sends them back.

use crate::integration::IntegrationView;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// `GET /api/v1/workspace`: what every page of the workspace starts from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Workspace {
    /// The workspace's name (configuration).
    pub name: String,
    /// `observe` while Singularr may act on no integration: it reads them and changes nothing
    /// on them. `act` once the access of one of them is `act`.
    pub mode: String,
    /// The integrations Singularr may act on. Empty in `observe`.
    pub acting: Vec<Acting>,
    pub user: WorkspaceUser,
    /// The media server's sections, movies first, then shows, music and the rest.
    pub libraries: Vec<WorkspaceLibrary>,
    /// Every integration with its health and what Singularr may do with it.
    pub integrations: Vec<IntegrationView>,
    pub counts: WorkspaceCounts,
    /// The media server, once it has been read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server: Option<ServerName>,
    /// The request portal, when its public address is configured.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub portal: Option<Portal>,
    /// Who takes new requests: `singularr`, or the id of the connected Seerr. Absent when neither
    /// does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requests_by: Option<String>,
    /// Where Sign out leads (`SINGULARR_SIGN_OUT_URL`); absent when unset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sign_out: Option<String>,
    /// What needs attention, newest first, at most 10 (the top bar's bell).
    pub attention: Vec<Attention>,
    /// The policy's profiles.
    pub profiles: Vec<Profile>,
    /// How the interface writes dates and times (the settings of Dates and times).
    pub formats: Formats,
    pub generated: DateTime<Utc>,
}

/// An integration Singularr may act on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Acting {
    /// The integration id.
    pub id: String,
    pub name: String,
}

/// How dates and times are written, from the settings in force.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Formats {
    /// The IANA name of the zone times are shown in (`general.timeZone`); empty for the
    /// browser's own.
    pub time_zone: String,
    /// `general.dateFormat`: `D MMM YYYY`, `MMM D, YYYY`, `YYYY-MM-DD`, `DD/MM/YYYY` or
    /// `MM/DD/YYYY`.
    pub date: String,
    /// `general.timeFormat`: `24h` or `12h`.
    pub time: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct WorkspaceUser {
    /// The signed-in address, or the API key's name.
    pub name: String,
    /// `owner`, or `key` for a program with an API key.
    pub role: String,
}

/// One section of the media server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceLibrary {
    /// Explicit management choice independent of the ability to search this library.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub management: Option<String>,
    /// Revision required to search this owner-defined Native library.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_search_revision: Option<i64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub owner_defined: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sidebar_hidden: bool,
    pub id: String,
    /// `movie`, `show`, `music` or `homevideo` (a video section no manager looks after).
    pub kind: String,
    pub name: String,
    /// The section's key on the server.
    pub plex_key: Option<String>,
    /// The integration that manages the section.
    pub manager: Option<String>,
    pub locations: Vec<String>,
    /// Movies and shows: the titles its manager lists. Music: albums.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub titles: Option<i64>,
    /// Movies: titles with a file. Shows: episodes with a file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub have: Option<i64>,
    /// Bytes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<i64>,
    /// Shows: episodes counted toward completion.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub episodes: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub albums: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artists: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tracks: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceCounts {
    /// Items that need attention: stuck downloads, downloads no manager owns, integrations
    /// that stopped answering, processing runs that are stuck, failed or were refused.
    pub attention: i64,
    /// Downloads in motion: downloading, importing, or waiting for a manager to own them.
    pub queue: i64,
    /// Requests waiting for a decision.
    pub requests_pending: i64,
    /// What is wanted (missing and below the cutoff), by the managers and the libraries Singularr
    /// manages. Absent when the managers did not answer in time.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wanted: Option<i64>,
    /// Titles that moved here from a manager that is still connected: what it would take can be
    /// compared with what Singularr took. Absent when there are none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moved: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ServerName {
    /// The server's own name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Portal {
    pub name: String,
    pub url: String,
}

/// One thing that needs attention.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Attention {
    /// `q-<hash>` for a download, the integration's id for an integration, the run's id for a
    /// processing run, `act-<id>` for an act, `removals-requests` for the removals the request
    /// site's passes hold.
    pub id: String,
    /// `queue`, `integration`, `processing`, `act` or `removals` (applied with
    /// `POST /api/v1/requests/removals`).
    pub kind: String,
    /// A processing run or an act: its title's name with the episode (`S01 E03`). Its file's name
    /// when no title holds it.
    pub title: String,
    pub detail: String,
    /// `bad` or `warn`. A processing run that is stuck is `warn`; one that failed or was
    /// refused in the last seven days is `bad`. An unconfirmed act is `warn`; a send that failed
    /// after its dialog closed is `bad`.
    pub tone: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<DateTime<Utc>>,
    /// The worker's hold deadline for a processing file, when known.
    #[serde(rename = "holdUntil", skip_serializing_if = "Option::is_none")]
    pub hold_until: Option<DateTime<Utc>>,
    /// The act of an act's item (`GET /api/v1/acts/{id}`). An unconfirmed one can be marked not
    /// sent (`POST /api/v1/acts/{id}/not-sent`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub act: Option<i64>,
    /// The page of the title an act is about: `movie-603`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<String>,
    /// A `removals` item: what each pass holds, as Remove sends it back.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub holds: Vec<RemovalHold>,
}

/// Removals one pass of the request site holds, as the bell's item names them and as Remove
/// (`POST /api/v1/requests/removals`) names them back: only a hold that still holds as many
/// rows since the same times is applied.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(deny_unknown_fields)]
pub struct RemovalHold {
    /// `requests` or `accounts`.
    pub pass: String,
    /// The rows it holds.
    pub count: i64,
    /// When holding began.
    pub since: DateTime<Utc>,
    /// When the rows it holds now were first lacked together: other rows of the same number are
    /// another hold.
    pub set_since: DateTime<Utc>,
}

/// A profile of the policy (a lane in the code).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    pub id: String,
    /// The manager's profile the lane stands for, else the lane's label.
    pub name: String,
    pub label: String,
    /// `movie` or `show`, from the managers the lane stands for.
    pub kind: Option<String>,
    /// The score at which a held file is good enough. Absent: no cutoff.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cutoff: Option<i32>,
    pub min_score: i32,
    pub upgrade_step: i32,
}
