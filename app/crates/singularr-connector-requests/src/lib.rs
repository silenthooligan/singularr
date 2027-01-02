//! Seerr API v1. The request action is disabled until explicitly granted.
//!
//! Read endpoints with the key in `X-Api-Key`: `/status`, `/request/count`,
//! `/request?take=&skip=&sort=added&filter=all`, `/user?take=&skip=&sort=created`,
//! `/settings/main` (default permissions and quotas alone), `/movie/{tmdbId}`, `/tv/{tmdbId}`, `/discover/trending`, `/discover/movies`,
//! `/discover/tv` and `/discover/movies/upcoming`.
//!
//! The second action takes the permission to ask from everyone but its administrators, and gives
//! back exactly what each had (`pause`).
//!
//! A submission uses POST /request and a separate GET /request/{id} for verification.
//! The requester is read by id and display name only. Seerr's own `displayName` falls back to the
//! account's email address when the account has no user name, so a name that holds an `@` is
//! never taken; such an account is named `user <id>`. The types here have no field for an
//! address, so none can be kept by accident.
//!
//! Answers are read leniently: a field of an unexpected shape is no value. A request without
//! an id, a kind or a date is counted as unreadable instead of failing the page; its id, when it
//! has one, is kept, so the request is known to be there still. A page without its total says
//! so: the passes never take such a listing as complete.
//!
//! Names and titles are read through `singularr_sdk::read::plain_text`: no control character
//! reaches a row, a page or a log.

#![forbid(unsafe_code)]

mod pause;
mod submit;
use chrono::{DateTime, Utc};
pub use pause::PAUSE_REQUESTS;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use singularr_sdk::async_trait;
use singularr_sdk::http::{Calls, HttpProfile, OutResponse, SendCheck};
use singularr_sdk::kinds::{
    DiscoverEntry, DiscoverPage, EngineError, EngineInfo, RequestSite, SiteHousehold, SiteMedia,
    SiteMember, SiteQuota, SiteReceipt, SiteRequest, SiteRequestCount, SiteRequestPage,
    SiteRequestView, SiteSubmission, SiteUser, SiteUserPage,
};
use singularr_sdk::manifest::{CountWords, Group, Kind, Manifest, Maturity, PassSpec, SecretSpec};
use singularr_sdk::model::{DiscoverList, RatingSource, TitleKind};
use singularr_sdk::read::{lenient, null_as_default, plain_text};
use singularr_sdk::upkeep::Pausable;
use std::sync::Arc;

pub fn calls() -> Calls {
    pause::calls(submit::calls())
}

/// `PLEXSEERR` is the older name of `SEERR` and keeps working.
pub const MANIFEST: Manifest = Manifest {
    type_id: "seerr",
    name: "Seerr",
    label: "Seerr",
    kinds: &[Kind::RequestSource],
    group: Group::Requests,
    role: "requests",
    description: "Requests made in Seerr",
    reads: &[
        "Requests and status",
        "Requester display names",
        "Account permissions and limits",
        "Title lookups",
        "Discover lists",
        "Publisher ratings",
    ],
    env_prefixes: &["SEERR", "PLEXSEERR"],
    secret: SecretSpec {
        key: "apiKey",
        label: "API key",
        env_suffix: "API_KEY",
        optional: false,
        help: None,
    },
    takes_user: false,
    web_url: false,
    default_address: "http://seerr:5055",
    max_instances: Some(1),
    actions: &[
        singularr_sdk::manifest::Action {
            id: "request",
            label: "Submit a movie or whole seasons for the requester",
        },
        singularr_sdk::manifest::Action {
            id: pause::PAUSE_REQUESTS,
            label: "Turn asking there off and on",
        },
    ],
    passes: &[PassSpec {
        field: "syncEvery",
        label: "Sync interval",
        setting: "jobs.requests",
    }],
    counts: &[
        CountWords {
            key: "requests",
            one: "request",
            many: "requests",
        },
        CountWords {
            key: "pending_on_site",
            one: "pending",
            many: "pending",
        },
    ],
    maturity: Maturity::Stable,
    http: HttpProfile::DEFAULT,
};

pub const API: &str = "/api/v1";
/// The kind of engine a Seerr site is, in the engine list.
pub const KIND: &str = "seerr";

/// TMDB's image host, with the two sizes Singularr shows.
pub const TMDB_IMAGES: &str = "https://image.tmdb.org/t/p/";
pub const POSTER_SIZE: &str = "w342";
pub const BACKDROP_SIZE: &str = "w1280";
/// The longest name kept for a requester or an account.
const NAME_MAX: usize = 80;
/// The longest title kept from a lookup or a discover list.
const TITLE_MAX: usize = 300;
/// The longest overview kept from a discover list.
const OVERVIEW_MAX: usize = 2_000;
/// The longest wait a site may ask for before its next ratings read: a day. A longer
/// `Retry-After`, or a date further out, is held to it.
pub const RATINGS_WAIT_MAX: u32 = 86_400;

/// The host checks every request against the configured site and attaches its key.
/// Receipt reads require an exact status. Ratings use a separate rate limit and timeout.
pub enum Read {
    Standard,
    Media,
    Ratings,
    Receipt,
}

#[async_trait]
pub trait Endpoint: Send + Sync {
    async fn get(&self, path: &str, read: Read) -> Result<OutResponse, EngineError>;
    async fn submit(
        &self,
        body: &serde_json::Value,
        check: &dyn SendCheck,
    ) -> Result<OutResponse, EngineError>;
    /// One call of [`PAUSE_REQUESTS`], sent once: a POST of `body`.
    async fn pause(&self, path: &str, body: &serde_json::Value)
    -> Result<OutResponse, EngineError>;
}

pub struct Connection {
    pub id: String,
    pub site: String,
    pub request_identity: String,
    pub endpoint: Arc<dyn Endpoint>,
}

pub struct Registration {
    pub manifest: &'static Manifest,
    pub calls: fn() -> Calls,
    pub connect: fn(Connection) -> Arc<dyn RequestSite>,
}

pub const REGISTRATION: Registration = Registration {
    manifest: &MANIFEST,
    calls,
    connect: |connection| {
        Arc::new(Seerr {
            id: connection.id,
            site: connection.site,
            request_identity: connection.request_identity,
            endpoint: connection.endpoint,
        })
    },
};

struct Seerr {
    id: String,
    site: String,
    request_identity: String,
    endpoint: Arc<dyn Endpoint>,
}

impl Seerr {
    async fn fetch(&self, path: &str) -> Result<OutResponse, EngineError> {
        self.endpoint.get(path, Read::Receipt).await
    }

    fn decode<T: DeserializeOwned>(
        &self,
        what: &'static str,
        body: &[u8],
    ) -> Result<T, EngineError> {
        serde_json::from_slice(body).map_err(|e| EngineError::Decode {
            engine: self.id.to_string(),
            what,
            message: e.to_string(),
        })
    }

    async fn get<T: DeserializeOwned>(
        &self,
        what: &'static str,
        path: &str,
    ) -> Result<T, EngineError> {
        let res = self.endpoint.get(path, Read::Standard).await?;
        self.decode(what, &res.body)
    }

    /// Every account with what it may do, and its name. All or nothing.
    async fn members(&self) -> Result<Vec<(SiteMember, String)>, EngineError> {
        let unread = |message: &str| EngineError::Decode {
            engine: self.id.clone(),
            what: "accounts",
            message: message.to_string(),
        };
        let mut members: Vec<(SiteMember, String)> = Vec::new();
        loop {
            let skip = members.len() as u32;
            let page: RawRequestPage = self
                .get(
                    "accounts",
                    &format!("/user?take={MEMBERS_PAGE}&skip={skip}&sort=created"),
                )
                .await?;
            let total = page
                .page_info
                .and_then(|p| p.results)
                .ok_or_else(|| unread("the list has no total"))?;
            if total > i64::from(MEMBERS_MAX) {
                return Err(unread("the list is too long"));
            }
            let listed = page.results.len();
            for value in page.results {
                let raw: RawUser = serde_json::from_value(value.clone()).unwrap_or_default();
                let member = serde_json::from_value::<RawMember>(value)
                    .ok()
                    .and_then(RawMember::member)
                    .ok_or_else(|| unread("an account could not be read"))?;
                if members
                    .iter()
                    .any(|(m, _)| m.seerr_user_id == member.seerr_user_id)
                {
                    return Err(unread("the list changed while it was read"));
                }
                members.push((member, display_name(&raw)));
            }
            if members.len() as i64 >= total {
                return Ok(members);
            }
            if listed == 0 {
                return Err(unread("the list ended early"));
            }
        }
    }
}

/// The full URL of a TMDB image path in one size.
pub fn image_url(path: Option<&str>, size: &str) -> Option<String> {
    path.map(|p| format!("{TMDB_IMAGES}{size}{p}"))
}

pub use singularr_sdk::read::tmdb_path;

/// The year of a date Seerr gives as text (`2004-05-31`).
fn year_of(date: Option<&str>) -> Option<i32> {
    let year: i32 = date?.trim().get(..4)?.parse().ok()?;
    (1850..=2200).contains(&year).then_some(year)
}

fn kind_of(media_type: Option<&str>) -> Option<TitleKind> {
    match media_type?.trim() {
        "movie" => Some(TitleKind::Movie),
        "tv" => Some(TitleKind::Show),
        _ => None,
    }
}

// What Seerr sends. Every field is optional: a field a Seerr version does not send must not
// fail the page.

#[derive(Deserialize)]
struct RawStatus {
    #[serde(default, deserialize_with = "lenient")]
    version: Option<String>,
}

#[derive(Deserialize)]
struct RawCount {
    #[serde(default, deserialize_with = "lenient")]
    total: Option<i64>,
    #[serde(default, deserialize_with = "lenient")]
    movie: Option<i64>,
    #[serde(default, deserialize_with = "lenient")]
    tv: Option<i64>,
    #[serde(default, deserialize_with = "lenient")]
    pending: Option<i64>,
    #[serde(default, deserialize_with = "lenient")]
    approved: Option<i64>,
    #[serde(default, deserialize_with = "lenient")]
    declined: Option<i64>,
    #[serde(default, deserialize_with = "lenient")]
    processing: Option<i64>,
    #[serde(default, deserialize_with = "lenient")]
    available: Option<i64>,
}

#[derive(Deserialize)]
struct RawPageInfo {
    #[serde(default, deserialize_with = "lenient")]
    results: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawRequestPage {
    #[serde(default, deserialize_with = "lenient")]
    page_info: Option<RawPageInfo>,
    #[serde(default, deserialize_with = "null_as_default")]
    results: Vec<serde_json::Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawMedia {
    #[serde(default, deserialize_with = "lenient")]
    tmdb_id: Option<i64>,
    #[serde(default, deserialize_with = "lenient")]
    tvdb_id: Option<i64>,
    #[serde(default, deserialize_with = "lenient")]
    status: Option<i32>,
    #[serde(default, deserialize_with = "lenient")]
    status4k: Option<i32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSeason {
    #[serde(default, deserialize_with = "lenient")]
    season_number: Option<i32>,
}

/// The requesting account. No address field: Seerr sends `email`, and it is not read.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct RawUser {
    #[serde(default, deserialize_with = "lenient")]
    id: Option<i64>,
    #[serde(default, deserialize_with = "lenient")]
    display_name: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    username: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    plex_username: Option<String>,
    #[serde(default, deserialize_with = "number_or_text")]
    plex_id: Option<i64>,
    #[serde(default, deserialize_with = "lenient")]
    user_type: Option<i32>,
}

/// `/settings/main`: the two fields that say what a new account may do. The answer holds the
/// site's own key too; nothing here has a field for it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawMain {
    default_permissions: u32,
    #[serde(default, deserialize_with = "null_as_default")]
    default_quotas: RawQuotas,
}

#[derive(Default, Deserialize)]
struct RawQuotas {
    #[serde(default, deserialize_with = "null_as_default")]
    movie: RawQuota,
    #[serde(default, deserialize_with = "null_as_default")]
    tv: RawQuota,
}

/// Seerr leaves both out where no limit is set.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawQuota {
    quota_limit: Option<u32>,
    quota_days: Option<u16>,
}

impl From<RawQuota> for SiteQuota {
    fn from(raw: RawQuota) -> SiteQuota {
        SiteQuota {
            limit: raw.quota_limit.unwrap_or(0),
            days: raw.quota_days.unwrap_or(0),
        }
    }
}

/// An account with what it may do. Every field of a rule has to have its own shape: a limit
/// that cannot be read is never taken for none.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawMember {
    id: i64,
    #[serde(default, deserialize_with = "number_or_text")]
    plex_id: Option<i64>,
    permissions: u32,
    movie_quota_limit: Option<u32>,
    movie_quota_days: Option<u16>,
    tv_quota_limit: Option<u32>,
    tv_quota_days: Option<u16>,
    #[serde(default, deserialize_with = "null_as_default")]
    settings: RawPreferences,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPreferences {
    #[serde(default)]
    notification_types: serde_json::Value,
    #[serde(default, deserialize_with = "lenient")]
    watchlist_sync_movies: Option<bool>,
    #[serde(default, deserialize_with = "lenient")]
    watchlist_sync_tv: Option<bool>,
}

impl RawMember {
    fn member(self) -> Option<SiteMember> {
        let told = match &self.settings.notification_types {
            serde_json::Value::Object(kinds) => kinds.values().any(|v| v.as_i64() != Some(0)),
            _ => false,
        };
        (self.id > 0).then_some(SiteMember {
            seerr_user_id: self.id,
            plex_id: self.plex_id.filter(|n| *n > 0),
            permissions: self.permissions,
            movie_limit: self.movie_quota_limit,
            movie_days: self.movie_quota_days,
            tv_limit: self.tv_quota_limit,
            tv_days: self.tv_quota_days,
            notifications: told,
            watchlist: self.settings.watchlist_sync_movies == Some(true)
                || self.settings.watchlist_sync_tv == Some(true),
        })
    }
}

/// The accounts asked for at a time, and the most a household may have.
const MEMBERS_PAGE: u32 = 100;
const MEMBERS_MAX: u32 = 10_000;

/// A number Seerr may send as a number or as text (the Plex id has been both).
fn number_or_text<'de, D>(deserializer: D) -> Result<Option<i64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(match value {
        serde_json::Value::Number(n) => n.as_i64(),
        serde_json::Value::String(s) => s.trim().parse().ok(),
        _ => None,
    })
}

/// One account as Singularr keeps it, or `None` without an id.
fn site_user(raw: RawUser) -> Option<SiteUser> {
    let seerr_user_id = raw.id.filter(|n| *n > 0)?;
    Some(SiteUser {
        seerr_user_id,
        display_name: display_name(&raw),
        plex_id: raw.plex_id.filter(|n| *n > 0),
        plex_username: raw.plex_username.as_deref().and_then(clean_name),
        user_type: raw.user_type,
    })
}

/// A name as Seerr sends it, fit to keep: no control character, at most 80 characters, not
/// empty. A value with an `@` anywhere is an address and is never taken.
fn clean_name(value: &str) -> Option<String> {
    let name = plain_text(value, usize::MAX);
    (!name.is_empty() && !name.contains('@')).then(|| plain_text(&name, NAME_MAX))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawRequest {
    #[serde(default, deserialize_with = "lenient")]
    id: Option<i64>,
    #[serde(default, deserialize_with = "lenient")]
    status: Option<i32>,
    #[serde(rename = "type", default, deserialize_with = "lenient")]
    kind: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    is4k: Option<bool>,
    #[serde(default, deserialize_with = "lenient")]
    created_at: Option<DateTime<Utc>>,
    #[serde(default, deserialize_with = "lenient")]
    updated_at: Option<DateTime<Utc>>,
    #[serde(default, deserialize_with = "lenient")]
    media: Option<RawMedia>,
    #[serde(default, deserialize_with = "lenient")]
    seasons: Option<Vec<RawSeason>>,
    #[serde(default, deserialize_with = "lenient")]
    requested_by: Option<RawUser>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawExternalIds {
    #[serde(default, deserialize_with = "lenient")]
    tvdb_id: Option<i64>,
}

/// A movie or a show: the title lookups and the discover lists share this shape.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawTitle {
    #[serde(default, deserialize_with = "lenient")]
    id: Option<i64>,
    #[serde(default, deserialize_with = "lenient")]
    media_type: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    title: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    name: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    release_date: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    first_air_date: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    overview: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    vote_average: Option<f64>,
    #[serde(default, deserialize_with = "lenient")]
    vote_count: Option<i64>,
    #[serde(default, deserialize_with = "lenient")]
    poster_path: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    backdrop_path: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    external_ids: Option<RawExternalIds>,
}

impl RawTitle {
    fn name(&self) -> Option<String> {
        self.title
            .as_deref()
            .or(self.name.as_deref())
            .map(|t| plain_text(t, TITLE_MAX))
            .filter(|t| !t.is_empty())
    }

    fn year(&self) -> Option<i32> {
        year_of(
            self.release_date
                .as_deref()
                .or(self.first_air_date.as_deref()),
        )
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawDiscover {
    #[serde(default, deserialize_with = "lenient")]
    page: Option<u32>,
    #[serde(default, deserialize_with = "lenient")]
    total_pages: Option<u32>,
    #[serde(default, deserialize_with = "lenient")]
    total_results: Option<i64>,
    #[serde(default, deserialize_with = "null_as_default")]
    results: Vec<serde_json::Value>,
}

/// The name a request shows for its requester. Seerr's display name first, then the account's
/// user names; a value with an `@` is an address and is never taken. Without a usable name the
/// account is `user <id>`.
fn display_name(user: &RawUser) -> String {
    let name = [&user.display_name, &user.username, &user.plex_username]
        .into_iter()
        .flatten()
        .find_map(|n| clean_name(n));
    match (name, user.id) {
        (Some(name), _) => name,
        (None, Some(id)) => format!("user {id}"),
        (None, None) => "unknown".to_string(),
    }
}

/// One request as Singularr keeps it, or `None` when it cannot be read.
fn site_request(raw: RawRequest) -> Option<SiteRequest> {
    let kind = kind_of(raw.kind.as_deref())?;
    let created_at = raw.created_at.or(raw.updated_at)?;
    let is_4k = raw.is4k.unwrap_or(false);
    let media = raw.media.as_ref();
    let media_status = media
        .and_then(|m| if is_4k { m.status4k } else { m.status })
        .unwrap_or(1);
    let user = raw.requested_by.unwrap_or_default();
    let mut seasons: Vec<i32> = raw
        .seasons
        .unwrap_or_default()
        .into_iter()
        .filter_map(|s| s.season_number)
        .collect();
    seasons.sort_unstable();
    seasons.dedup();
    Some(SiteRequest {
        seerr_id: raw.id?,
        kind,
        is_4k,
        request_status: raw.status.unwrap_or(0),
        media_status,
        tmdb_id: media.and_then(|m| m.tmdb_id).filter(|n| *n > 0),
        tvdb_id: media.and_then(|m| m.tvdb_id).filter(|n| *n > 0),
        requested_by: display_name(&user),
        requested_by_id: user.id,
        creation_reported: raw.created_at.is_some(),
        created_at,
        updated_at: raw.updated_at,
        seasons: if kind == TitleKind::Show {
            seasons
        } else {
            Vec::new()
        },
    })
}

fn discover_path(list: DiscoverList, page: u32) -> String {
    let base = match list {
        DiscoverList::Trending => "/discover/trending",
        DiscoverList::PopularMovies => "/discover/movies",
        DiscoverList::PopularShows => "/discover/tv",
        DiscoverList::UpcomingMovies => "/discover/movies/upcoming",
    };
    format!("{base}?page={page}")
}

/// The kind a list's entries have when an entry does not say. Trending mixes kinds, and
/// people, so an entry there must say.
fn list_kind(list: DiscoverList) -> Option<TitleKind> {
    match list {
        DiscoverList::Trending => None,
        DiscoverList::PopularMovies | DiscoverList::UpcomingMovies => Some(TitleKind::Movie),
        DiscoverList::PopularShows => Some(TitleKind::Show),
    }
}

fn discover_entry(list: DiscoverList, raw: RawTitle) -> Option<DiscoverEntry> {
    // People and collections in the trending list are not titles.
    let kind = match raw.media_type.as_deref() {
        Some(t) => kind_of(Some(t))?,
        None => list_kind(list)?,
    };
    Some(DiscoverEntry {
        kind,
        tmdb_id: raw.id.filter(|n| *n > 0)?,
        title: raw.name()?,
        year: raw.year(),
        overview: raw
            .overview
            .as_deref()
            .map(|o| plain_text(o, OVERVIEW_MAX))
            .filter(|o| !o.is_empty()),
        rating_votes: raw.vote_count,
        rating: raw
            .vote_average
            .filter(|v| v.is_finite() && (0.0..=10.0).contains(v))
            .map(|v| (v * 10.0).round() / 10.0),
        poster_path: tmdb_path(raw.poster_path),
        backdrop_path: tmdb_path(raw.backdrop_path),
    })
}

/// Accept only a direct link to the named publisher's page. Preserve no queries or credentials.
fn rating_url(raw: &serde_json::Value, host: &str, prefix: &str) -> Option<String> {
    let url = url::Url::parse(raw.get("url")?.as_str()?).ok()?;
    let slug = url.path().trim_end_matches('/').strip_prefix(prefix)?;
    (url.scheme() == "https"
        && url.host_str() == Some(host)
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && !slug.is_empty()
        && slug.len() <= 200
        && slug
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')))
    .then(|| format!("https://{host}{prefix}{slug}"))
}

// A proxy or provider may return HTTP 200 for an error envelope. Keep this out of the
// negative cache, including an explicit error for one publisher in a combined response.
fn rating_error(value: &serde_json::Value) -> bool {
    use serde_json::Value;
    let reported = |error: &Value| match error {
        Value::Null | Value::Bool(false) => false,
        Value::String(text) => !text.trim().is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(fields) => !fields.is_empty(),
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::Bool(true) => true,
    };
    value.get("error").is_some_and(reported)
        || value.get("errors").is_some_and(reported)
        || value.get("success").and_then(Value::as_bool) == Some(false)
        || ["status", "statusCode"]
            .iter()
            .filter_map(|key| value.get(*key).and_then(Value::as_u64))
            .any(|code| code >= 400)
        || matches!(
            value.get("status").and_then(Value::as_str),
            Some("error" | "failed")
        )
}

/// The seconds a `Retry-After` asks for: a number of seconds, or an HTTP date. A wait past
/// [`RATINGS_WAIT_MAX`] is held to it; a value that is neither is none.
fn retry_after(value: &str) -> Option<u32> {
    let value = value.trim();
    let seconds = match value.parse::<u64>() {
        Ok(seconds) => seconds,
        Err(_) => {
            let date = DateTime::parse_from_rfc2822(value).ok()?;
            u64::try_from((date.to_utc() - Utc::now()).num_seconds().max(1)).ok()?
        }
    };
    Some(u32::try_from(seconds.min(u64::from(RATINGS_WAIT_MAX))).unwrap_or(RATINGS_WAIT_MAX))
}

fn native_ratings(kind: TitleKind, answer: &serde_json::Value) -> Vec<RatingSource> {
    let mut readings = Vec::new();
    let (rt, prefix) = match kind {
        TitleKind::Movie => {
            if let Some(imdb) = answer.get("imdb") {
                let votes = imdb.get("criticsScoreCount").and_then(|n| n.as_i64());
                let score = imdb.get("criticsScore").and_then(|n| n.as_f64());
                if (score != Some(0.0) || votes.unwrap_or(0) > 0)
                    && let Some(score) = RatingSource::new(
                        "imdb",
                        "seerr",
                        score,
                        votes,
                        rating_url(imdb, "www.imdb.com", "/title/"),
                    )
                {
                    readings.push(score);
                }
            }
            (answer.get("rt"), "/m/")
        }
        TitleKind::Show => (Some(answer), "/tv/"),
    };
    if let Some(rt) = rt {
        let url = rating_url(rt, "www.rottentomatoes.com", prefix);
        for (source, key, rating) in [
            ("rtCritics", "criticsScore", "criticsRating"),
            ("rtAudience", "audienceScore", "audienceRating"),
        ] {
            if let Some(mut score) = RatingSource::new(
                source,
                "seerr",
                rt.get(key).and_then(|n| n.as_f64()),
                None,
                url.clone(),
            ) {
                use singularr_sdk::model::RtClassification::*;
                score.classification = match (source, rt.get(rating).and_then(|v| v.as_str())) {
                    ("rtCritics", Some("Fresh")) => Some(Fresh),
                    ("rtCritics", Some("Certified Fresh")) => Some(CertifiedFresh),
                    ("rtCritics", Some("Rotten")) => Some(Rotten),
                    ("rtAudience", Some("Upright")) => Some(Upright),
                    ("rtAudience", Some("Spilled")) => Some(Spilled),
                    _ => None,
                };
                readings.push(score);
            }
        }
    }
    readings
}

#[async_trait]
impl RequestSite for Seerr {
    fn request_endpoint(&self) -> Option<String> {
        Some(self.endpoint())
    }

    async fn requester_matches(&self, user: i64, plex: i64) -> bool {
        self.same_account(user, plex).await
    }

    async fn request_view(&self, request: &SiteSubmission) -> Result<SiteRequestView, EngineError> {
        self.before_submission(request).await
    }

    async fn recover_request(
        &self,
        request: &SiteSubmission,
        before: &SiteRequestView,
        started: DateTime<Utc>,
    ) -> Result<Option<(i64, SiteReceipt)>, EngineError> {
        self.after_interruption(request, before, started).await
    }

    async fn submit_request(
        &self,
        request: &SiteSubmission,
        check: &dyn SendCheck,
    ) -> Result<i64, EngineError> {
        self.submit(request, check).await
    }
    async fn request_status(
        &self,
        id: i64,
        request: &SiteSubmission,
    ) -> Result<SiteReceipt, EngineError> {
        self.verify(id, request).await
    }

    fn supports_ratings(&self) -> bool {
        true
    }

    async fn ratings(
        &self,
        kind: TitleKind,
        tmdb_id: i64,
    ) -> Result<Vec<RatingSource>, EngineError> {
        let path = match kind {
            TitleKind::Movie => format!("/movie/{tmdb_id}/ratingscombined"),
            TitleKind::Show => format!("/tv/{tmdb_id}/ratings"),
        };
        // The ratings cache owns retries. A single attempt also preserves Retry-After. Ratings
        // reads keep a pause of their own: when the providers behind the site fail, the site's
        // request and account reads go on.
        let res = self.endpoint.get(&path, Read::Ratings).await?;
        if res.status == 429 {
            return Err(EngineError::RateLimited {
                seconds: res
                    .header("retry-after")
                    .and_then(retry_after)
                    .unwrap_or(300)
                    .clamp(1, RATINGS_WAIT_MAX),
            });
        }
        if res.status == 404 {
            return Ok(Vec::new());
        }
        let raw: serde_json::Map<String, serde_json::Value> = self.decode("ratings", &res.body)?;
        let answer = serde_json::Value::Object(raw);
        if rating_error(&answer)
            || (kind == TitleKind::Movie
                && ["rt", "imdb"]
                    .iter()
                    .filter_map(|key| answer.get(*key))
                    .any(rating_error))
        {
            return Err(EngineError::Decode {
                engine: self.id.clone(),
                what: "ratings",
                message: "the provider reported an error".into(),
            });
        }
        Ok(native_ratings(kind, &answer))
    }

    fn id(&self) -> &str {
        &self.id
    }

    fn site(&self) -> &str {
        &self.site
    }

    async fn status(&self) -> Result<EngineInfo, EngineError> {
        let raw: RawStatus = self.get("status", "/status").await?;
        Ok(EngineInfo {
            app: Some("Seerr".to_string()),
            version: raw.version,
        })
    }

    async fn count(&self) -> Result<SiteRequestCount, EngineError> {
        let raw: RawCount = self.get("request count", "/request/count").await?;
        Ok(SiteRequestCount {
            total: raw.total.unwrap_or(0),
            movie: raw.movie,
            tv: raw.tv,
            pending: raw.pending,
            approved: raw.approved,
            declined: raw.declined,
            processing: raw.processing,
            available: raw.available,
        })
    }

    async fn requests(&self, take: u32, skip: u32) -> Result<SiteRequestPage, EngineError> {
        let raw: RawRequestPage = self
            .get(
                "requests",
                &format!("/request?take={take}&skip={skip}&sort=added&filter=all"),
            )
            .await?;
        let total = raw.page_info.and_then(|p| p.results);
        let listed = raw.results.len();
        let (mut requests, mut unreadable_ids) = (Vec::new(), Vec::new());
        for value in raw.results {
            let Ok(raw) = serde_json::from_value::<RawRequest>(value) else {
                continue;
            };
            let id = raw.id.filter(|n| *n > 0);
            match site_request(raw) {
                Some(request) => requests.push(request),
                None => unreadable_ids.extend(id),
            }
        }
        Ok(SiteRequestPage {
            unreadable: listed - requests.len(),
            unreadable_ids,
            total,
            requests,
        })
    }

    async fn users(&self, take: u32, skip: u32) -> Result<SiteUserPage, EngineError> {
        let raw: RawRequestPage = self
            .get(
                "users",
                &format!("/user?take={take}&skip={skip}&sort=created"),
            )
            .await?;
        let total = raw.page_info.and_then(|p| p.results);
        let listed = raw.results.len();
        let users: Vec<SiteUser> = raw
            .results
            .into_iter()
            .filter_map(|v| serde_json::from_value::<RawUser>(v).ok())
            .filter_map(site_user)
            .collect();
        Ok(SiteUserPage {
            unreadable: listed - users.len(),
            total,
            users,
        })
    }

    fn pausable(&self) -> Option<&dyn Pausable> {
        Some(self)
    }

    async fn household(&self) -> Result<SiteHousehold, EngineError> {
        let main: RawMain = self.get("settings", "/settings/main").await?;
        let members = self.members().await?.into_iter().map(|(m, _)| m).collect();
        Ok(SiteHousehold {
            default_permissions: main.default_permissions,
            movies: main.default_quotas.movie.into(),
            shows: main.default_quotas.tv.into(),
            members,
        })
    }

    async fn media(&self, kind: TitleKind, tmdb_id: i64) -> Result<Option<SiteMedia>, EngineError> {
        let path = match kind {
            TitleKind::Movie => format!("/movie/{tmdb_id}"),
            TitleKind::Show => format!("/tv/{tmdb_id}"),
        };
        let res = self.endpoint.get(&path, Read::Media).await?;
        if res.status == 404 {
            return Ok(None);
        }
        let raw: RawTitle = self.decode("title", &res.body)?;
        let Some(title) = raw.name() else {
            return Ok(None);
        };
        Ok(Some(SiteMedia {
            year: raw.year(),
            tvdb_id: raw
                .external_ids
                .as_ref()
                .and_then(|e| e.tvdb_id)
                .filter(|n| *n > 0),
            poster_path: tmdb_path(raw.poster_path),
            backdrop_path: tmdb_path(raw.backdrop_path),
            title,
        }))
    }

    async fn discover(&self, list: DiscoverList, page: u32) -> Result<DiscoverPage, EngineError> {
        let page = page.max(1);
        let raw: RawDiscover = self.get("discover", &discover_path(list, page)).await?;
        let entries = raw
            .results
            .into_iter()
            .filter_map(|v| serde_json::from_value::<RawTitle>(v).ok())
            .filter_map(|t| discover_entry(list, t))
            .collect();
        Ok(DiscoverPage {
            page: raw.page.unwrap_or(page),
            total_pages: raw.total_pages.unwrap_or(1),
            total_results: raw.total_results.unwrap_or(0),
            entries,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Control characters never reach a name or a title, and an address is refused wherever it
    /// stands in a name.
    #[test]
    fn names_and_titles_are_kept_without_control_characters() {
        let user = RawUser {
            id: Some(4),
            display_name: Some("maple\u{0}reed\n".into()),
            plex_username: Some("x\u{7}y".into()),
            ..RawUser::default()
        };
        assert_eq!(display_name(&user), "maplereed");
        assert_eq!(
            site_user(user).unwrap().plex_username.as_deref(),
            Some("xy")
        );
        let long = format!("{}@example.org", "a".repeat(90));
        assert_eq!(clean_name(&long), None, "an address past 80 characters");
        assert_eq!(clean_name(&"b".repeat(90)).unwrap().len(), 80);
        let title: RawTitle =
            serde_json::from_str(r#"{"title":"Fight\u0000 Club\u001b[31m","overview":"One\ntwo"}"#)
                .unwrap();
        assert_eq!(title.name().as_deref(), Some("Fight Club[31m"));
    }

    /// A `Retry-After` is held to a day, whether seconds or a date; one that is neither is none.
    #[test]
    fn a_retry_after_is_held_to_a_day() {
        assert_eq!(retry_after(" 90 "), Some(90));
        assert_eq!(retry_after("4000000000"), Some(RATINGS_WAIT_MAX));
        assert_eq!(
            retry_after("Wed, 31 Dec 2160 23:59:59 GMT"),
            Some(RATINGS_WAIT_MAX)
        );
        assert_eq!(retry_after("Thu, 01 Jan 1970 00:00:00 GMT"), Some(1));
        assert_eq!(retry_after("soon"), None);
    }

    #[test]
    fn publisher_urls_only_carry_source_page_ids() {
        for address in [
            "http://www.imdb.com/title/tt1",
            "https://10.0.0.1/title/tt1",
            concat!("https://test", "@", "www.imdb.com/title/tt1"),
            "https://www.imdb.com:8000/title/tt1",
            "https://www.imdb.com/title/secret",
            "https://www.imdb.com/search/x",
            "https://www.imdb.com/title/tt1%2Fevil",
        ] {
            assert!(
                RatingSource::new("imdb", "seerr", Some(1.0), None, Some(address.into()))
                    .unwrap()
                    .url
                    .is_none()
            );
        }
        assert_eq!(
            RatingSource::new(
                "trakt",
                "radarr",
                Some(1.0),
                None,
                Some("https://trakt.tv/search/tmdb/42?id_type=show&key=discard#x".into())
            )
            .unwrap()
            .url
            .as_deref(),
            Some("https://trakt.tv/search/tmdb/42?id_type=show")
        );
    }

    #[test]
    fn names_never_take_an_address() {
        let user = |display: Option<&str>, plex: Option<&str>, id: Option<i64>| RawUser {
            id,
            display_name: display.map(str::to_string),
            username: None,
            plex_username: plex.map(str::to_string),
            ..RawUser::default()
        };
        assert_eq!(
            display_name(&user(Some("homeowner"), None, Some(1))),
            "homeowner"
        );
        assert_eq!(
            display_name(&user(Some("friend@example.org"), Some("friend"), Some(3))),
            "friend"
        );
        assert_eq!(
            display_name(&user(Some("friend@example.org"), None, Some(3))),
            "user 3"
        );
        assert_eq!(display_name(&user(Some("  "), None, None)), "unknown");
    }

    #[test]
    fn image_paths_stay_on_tmdb() {
        assert_eq!(
            tmdb_path(Some("/abc123.jpg".into())).as_deref(),
            Some("/abc123.jpg")
        );
        for bad in [
            "https://evil.example/x.jpg",
            "/../x.jpg",
            "abc.jpg",
            "/a b.jpg",
            "/",
        ] {
            assert_eq!(tmdb_path(Some(bad.into())), None, "{bad}");
        }
        assert_eq!(
            image_url(Some("/p.jpg"), POSTER_SIZE).as_deref(),
            Some("https://image.tmdb.org/t/p/w342/p.jpg")
        );
        assert_eq!(year_of(Some("2004-05-31")), Some(2004));
        assert_eq!(year_of(Some("")), None);
        assert_eq!(year_of(Some("0000-00-00")), None);
    }
}
