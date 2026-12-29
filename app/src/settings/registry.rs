//! The registry: every setting the server describes, as data. A setting is one [`Field`] entry
//! in [`SECTIONS`]; adding a setting is adding an entry. The types are the platform's
//! (`singularr_platform::settings::registry`). Each entry says its type, its default,
//! the variables and the instance file key that fix it, how its value in force is read from the
//! configuration, and whether it can be saved here.
//!
//! A field that `saves` can be changed in the interface (`PATCH /api/v1/settings`) as long as no
//! variable and no instance file key fixes it. Every other field is a read-only view of the
//! configuration, shown with its source, so the Settings page shows the whole configuration.

use crate::acquire::cleanup;
use crate::catalog::movie_imports as imports;
use crate::core::config::{Config, redact_url};
use crate::processing::setup;
use serde_json::{Value, json};
use singularr_platform::settings::registry as kit;
pub use singularr_platform::settings::registry::{
    Cell, Check, Choice, Column, Kind, choice, column,
};

/// The registry's types over the app's configuration.
pub type Field = kit::Field<Config>;
pub type Group = kit::Group<Config>;
pub type Section = kit::Section<Config>;
pub type Fallback = kit::Fallback<Config>;
pub type Read = kit::Read<Config>;

/// Every field, in the order of the sections and groups.
pub fn fields() -> impl Iterator<Item = &'static Field> {
    kit::fields::<Config>()
}

pub fn field(key: &str) -> Option<&'static Field> {
    kit::field::<Config>(key)
}

/// `file` when `SINGULARR_FLOWS` names a flows folder, `saved` otherwise.
fn flows_source(c: &Config) -> Value {
    json!(if c.flows_path.is_some() {
        "file"
    } else {
        "saved"
    })
}

/// `file` when `SINGULARR_POLICY` names a policy file, `saved` otherwise.
fn policy_source(c: &Config) -> Value {
    json!(if c.policy_pinned { "file" } else { "saved" })
}

// Reading the configuration --------------------------------------------------------------------

fn secs(d: std::time::Duration) -> Value {
    json!(d.as_secs())
}

fn opt(v: &Option<String>) -> Value {
    v.as_ref().map(|s| json!(s)).unwrap_or(Value::Null)
}

/// Two ASCII letters, upper case: `US`, `DE`.
fn region(text: &str) -> Result<String, String> {
    let t = text.trim().to_ascii_uppercase();
    if t.len() == 2 && t.chars().all(|c| c.is_ascii_uppercase()) {
        Ok(t)
    } else {
        Err("Two-letter country code, such as US, GB or DE".to_string())
    }
}

const MANAGEMENT_PATHS: &[Choice] = &[
    choice("native", "Singularr Native"),
    choice("connected", "Connected stack"),
];

const DATE_FORMATS: &[Choice] = &[
    choice("D MMM YYYY", "23 Nov 2026"),
    choice("MMM D, YYYY", "Nov 23, 2026"),
    choice("YYYY-MM-DD", "2026-11-23"),
    choice("DD/MM/YYYY", "23/11/2026"),
    choice("MM/DD/YYYY", "11/23/2026"),
];

const TIME_FORMATS: &[Choice] = &[
    choice("24h", "24-hour (14:05)"),
    choice("12h", "12-hour (2:05 PM)"),
];

const THEMES: &[Choice] = &[
    choice("horizon", "Event Horizon"),
    choice("mocha", "Mocha"),
    choice("graphite", "Graphite"),
];

const POLICY_SOURCES: &[Choice] = &[choice("saved", "Saved"), choice("file", "Policy file")];

const FLOW_SOURCES: &[Choice] = &[choice("saved", "Saved"), choice("file", "Flows folder")];

const DENSITIES: &[Choice] = &[
    choice("comfortable", "Comfortable"),
    choice("compact", "Compact"),
];

/// The pages a person can start on, by the client's page names.
const START_PAGES: &[Choice] = &[
    choice("index", "Home"),
    choice("discover", "Discover"),
    choice("movies", "Movies"),
    choice("shows", "Shows"),
    choice("music", "Music"),
    choice("requests", "Requests"),
    choice("activity", "Activity"),
    choice("calendar", "Calendar"),
];

const SIDEBARS: &[Choice] = &[
    choice("full", "Names and icons"),
    choice("rail", "Icons only"),
];

const PORTAL_QUALITY: &[Choice] = &[choice("HD", "HD")];

/// How long plays are kept, in days.
const PLAYS_KEPT: &[Choice] = &[
    choice("forever", "Forever"),
    choice("90", "90 days"),
    choice("365", "1 year"),
    choice("730", "2 years"),
    choice("1825", "5 years"),
];

const PORTAL_SIGN_IN: &[Choice] = &[choice("plex", "Plex")];

/// A queue root's columns: the id its libraries are named by, the folder runs wait in for
/// Tdarr, and Tdarr's cache on the same volume.
const MOVIE_PROFILE: &[Column] = &[
    column("profile", "Quality profile", Cell::Text),
    column("root", "Root folder", Cell::Path),
];

const MOVIE_APPROVAL: &[Column] = &[
    column("manager", "Radarr ID", Cell::Text),
    column("profile", "Quality profile", Cell::Text),
    column("root", "Root folder", Cell::Path),
];

const MOVIE_TAG: &[Column] = &[
    column("group", "Release group", Cell::Text),
    column("tag", "Tag", Cell::Text),
];

const EDITION_TAG: &[Column] = &[
    column("edition", "Edition", Cell::Text),
    column("tag", "Tag", Cell::Text),
];

const QUEUE_ROOT: &[Column] = &[
    column("id", "ID", Cell::Text),
    column("path", "Path", Cell::Path),
    column("cache", "Cache", Cell::Path),
];

/// The sections, in the order of the Settings page's sub-pages. The words follow
/// `docs/copy.md`: a label is a noun phrase, a help text is one line of twelve words at most
/// or empty, and neither ends with a period.
pub static SECTIONS: &[Section] = &[
    Section {
        id: "general",
        label: "General",
        summary: "Names, language, dates and times",
        panels: &["server"],
        groups: &[
            Group {
                id: "names",
                label: "Names",
                help: "",
                fields: &[
                    Field::new(
                        "general.name",
                        "Workspace name",
                        Kind::Text,
                        "Shown in the sidebar and the browser tab",
                    )
                    .by_default(Fallback::Text("Singularr"))
                    .env(&["SINGULARR_WORKSPACE_NAME"])
                    .file("workspace.name")
                    .read(|c| json!(c.workspace.name))
                    .saves(),
                    Field::new(
                        "general.url",
                        "Workspace address",
                        Kind::Url { relative: false },
                        "Public address, linked from the portal",
                    )
                    .env(&["SINGULARR_OWNER_URL"])
                    .file("workspace.url")
                    .read(|c| opt(&c.workspace.url))
                    .saves(),
                    Field::new(
                        "general.signOutUrl",
                        "Sign-out address",
                        Kind::Url { relative: true },
                        "Where Sign out leads, for example /oauth2/sign_out",
                    )
                    .env(&["SINGULARR_SIGN_OUT_URL"])
                    .read(|c| opt(&c.workspace.sign_out_url))
                    .saves(),
                ],
            },
            Group {
                id: "locale",
                label: "Language and region",
                help: "",
                fields: &[
                    Field::new(
                        "general.language",
                        "Metadata language",
                        Kind::Language,
                        "Language of titles, overviews and taglines",
                    )
                    .by_default(Fallback::Text("en-US"))
                    .saves(),
                    Field::new(
                        "general.region",
                        "Region",
                        Kind::Text,
                        "Country for release dates, certifications and where to watch",
                    )
                    .by_default(Fallback::Text("US"))
                    .env(&["SINGULARR_WATCH_REGION"])
                    .read(|c| json!(c.watch_region))
                    .check(region)
                    .saves(),
                ],
            },
            Group {
                id: "time",
                label: "Dates and times",
                help: "",
                fields: &[
                    Field::new(
                        "general.timeZone",
                        "Time zone",
                        Kind::Timezone,
                        "Defaults to the server's time zone",
                    )
                    .by_default(Fallback::TimeZone)
                    .saves(),
                    Field::new(
                        "general.dateFormat",
                        "Date format",
                        Kind::Select(DATE_FORMATS),
                        "",
                    )
                    .by_default(Fallback::Text("D MMM YYYY"))
                    .saves(),
                    Field::new(
                        "general.timeFormat",
                        "Time format",
                        Kind::Select(TIME_FORMATS),
                        "",
                    )
                    .by_default(Fallback::Text("24h"))
                    .saves(),
                ],
            },
            Group {
                id: "management",
                label: "Library management",
                help: "Who decides what to grab and who writes the files",
                fields: &[Field::new(
                    "general.managementPath",
                    "Management path",
                    Kind::Select(MANAGEMENT_PATHS),
                    "A configured Radarr or Sonarr selects the Connected stack",
                )
                .by_default(Fallback::Text("native"))
                .env(&["SINGULARR_MANAGEMENT_PATH"])
                .read(|c| json!(c.management_path))
                .saves()],
            },
        ],
    },
    Section {
        id: "integrations",
        label: "Integrations",
        summary: "Services and metadata providers",
        panels: &["integrations"],
        groups: &[
            Group {
                id: "metadata",
                label: "Metadata providers",
                help: "",
                fields: &[
                    Field::new(
                        "integrations.tmdbToken",
                        "TMDB read access token",
                        Kind::Secret,
                        "",
                    )
                    .env(&["SINGULARR_TMDB_TOKEN"])
                    .restart(),
                    Field::new(
                        "integrations.tvdbKey",
                        "TVDB API key",
                        Kind::Secret,
                        "TVDB v4 key, for comparing episode order",
                    )
                    .env(&["SINGULARR_TVDB_KEY"])
                    .restart(),
                ],
            },
            Group {
                id: "subtitles",
                label: "Subtitle provider",
                help: "",
                fields: &[
                    Field::new(
                        "integrations.opensubtitlesKey",
                        "OpenSubtitles.com API key",
                        Kind::Secret,
                        "",
                    )
                    .env(&["SINGULARR_OPENSUBTITLES_API_KEY"])
                    .restart(),
                    Field::new(
                        "integrations.opensubtitlesUser",
                        "OpenSubtitles.com user name",
                        Kind::Secret,
                        "",
                    )
                    .env(&["SINGULARR_OPENSUBTITLES_USER"])
                    .restart(),
                    Field::new(
                        "integrations.opensubtitlesPassword",
                        "OpenSubtitles.com password",
                        Kind::Secret,
                        "",
                    )
                    .env(&["SINGULARR_OPENSUBTITLES_PASSWORD"])
                    .restart(),
                    Field::new(
                        "integrations.whisperAddress",
                        "Whisper address",
                        Kind::Url { relative: false },
                        "",
                    )
                    .env(&["SINGULARR_WHISPER_URL"])
                    .restart(),
                    Field::new(
                        "integrations.whisperKey",
                        "Whisper API key",
                        Kind::Secret,
                        "",
                    )
                    .env(&["SINGULARR_WHISPER_API_KEY"])
                    .restart(),
                    Field::new(
                        "integrations.whisperModel",
                        "Whisper model",
                        Kind::Text,
                        "",
                    )
                    .env(&["SINGULARR_WHISPER_MODEL"])
                    .by_default(Fallback::Text("whisper-1"))
                    .restart(),
                    Field::new(
                        "integrations.aiAddress",
                        "AI service address",
                        Kind::Url { relative: false },
                        "With OpenAI's interface",
                    )
                    .env(&["SINGULARR_AI_URL"])
                    .restart(),
                    Field::new(
                        "integrations.aiKey",
                        "AI service API key",
                        Kind::Secret,
                        "",
                    )
                    .env(&["SINGULARR_AI_API_KEY"])
                    .restart(),
                    Field::new(
                        "integrations.aiModel",
                        "AI model",
                        Kind::Text,
                        "Needed when the service has several",
                    )
                    .env(&["SINGULARR_AI_MODEL"])
                    .restart(),
                ],
            },
            Group {
                id: "connections",
                label: "Connections",
                help: "",
                fields: &[
                    Field::new(
                        "integrations.instanceFile",
                        "Instance file",
                        Kind::Path,
                        "Lists integrations; secrets stay in the environment",
                    )
                    .env(&["SINGULARR_INSTANCE"])
                    .read(|c| opt(&c.bootstrap.instance_path))
                    .restart(),
                    Field::new(
                        "integrations.timeout",
                        "Request timeout",
                        Kind::Duration { min: 5 },
                        "",
                    )
                    .by_default(Fallback::Int(30))
                    .env(&["SINGULARR_HTTP_TIMEOUT_SECS"])
                    .read(|c| secs(c.bootstrap.http_timeout))
                    .restart(),
                    Field::new(
                        "integrations.plexWebUrl",
                        "Plex web app address",
                        Kind::Url { relative: false },
                        "Base address for links that open a title in Plex",
                    )
                    .by_default(Fallback::Text("https://app.plex.tv/desktop"))
                    .env(&["SINGULARR_PLEX_WEB_URL"])
                    .read(|c| json!(c.plex_web_url))
                    .restart(),
                ],
            },
            // Processing setup (app/src/processing/setup.rs): the queue roots and the library
            // defaults the Tdarr libraries of the flows start from. The flows folder's controller
            // file pins what it names.
            Group {
                id: "processing",
                label: "Processing",
                help: "Queue roots and library defaults for Tdarr",
                fields: &[
                    Field::new(
                        setup::ROOTS,
                        "Queue roots",
                        Kind::Rows {
                            columns: QUEUE_ROOT,
                            max: setup::MOST_ROOTS,
                        },
                        "Folders runs wait in for Tdarr, one per volume",
                    )
                    .by_default(Fallback::List(&[]))
                    .saves(),
                    Field::new(
                        setup::CONTAINERS,
                        "Containers scanned",
                        Kind::List,
                        "Up to 64 different file extensions for the library to scan",
                    )
                    .by_default(Fallback::List(setup::CONTAINERS_DEFAULT))
                    .check(setup::container)
                    .distinct(setup::MOST_CONTAINERS)
                    .saves(),
                    Field::new(
                        setup::SCAN_THREADS,
                        "Scanner threads",
                        Kind::Number {
                            min: 1,
                            max: 16,
                            unit: Some("threads"),
                        },
                        "",
                    )
                    .by_default(Fallback::Int(setup::SCAN_THREADS_DEFAULT))
                    .saves(),
                    Field::new(setup::EXIF_TOOL, "ExifTool scan", Kind::Bool, "")
                        .by_default(Fallback::Bool(true))
                        .saves(),
                    Field::new(setup::MEDIA_INFO, "MediaInfo scan", Kind::Bool, "")
                        .by_default(Fallback::Bool(true))
                        .saves(),
                    Field::new(
                        setup::CLOSED_CAPTIONS,
                        "Closed caption scan",
                        Kind::Bool,
                        "",
                    )
                    .by_default(Fallback::Bool(false))
                    .saves(),
                ],
            },
            // What becomes of the downloads Singularr added (`acquire::cleanup`).
            Group {
                id: "downloads",
                label: "Download cleanup",
                help: "Only for torrents added here. Needs the Remove permission of qBittorrent",
                fields: &[
                    Field::new(
                        cleanup::STUCK,
                        "Give up on stuck downloads",
                        Kind::Bool,
                        "Removes the download and all files, then searches for another release",
                    )
                    .by_default(Fallback::Bool(false))
                    .saves(),
                    Field::new(
                        cleanup::STUCK_HOURS,
                        "Without progress for",
                        Kind::Number {
                            min: 1,
                            max: 720,
                            unit: Some("hours"),
                        },
                        "Paused and queued time does not count",
                    )
                    .by_default(Fallback::Int(cleanup::STUCK_HOURS_DEFAULT))
                    .saves(),
                    Field::new(
                        cleanup::FAILED,
                        "Remove failed downloads",
                        Kind::Bool,
                        "With their files, once a new search has run",
                    )
                    .by_default(Fallback::Bool(false))
                    .saves(),
                    Field::new(
                        cleanup::FINISHED,
                        "Remove finished downloads",
                        Kind::Bool,
                        "With their files, once imported and done seeding",
                    )
                    .by_default(Fallback::Bool(false))
                    .saves(),
                    Field::new(
                        cleanup::SEED_DAYS,
                        "Seed for",
                        Kind::Number {
                            min: 0,
                            max: 365,
                            unit: Some("days"),
                        },
                        "",
                    )
                    .by_default(Fallback::Int(cleanup::SEED_DAYS_DEFAULT))
                    .saves(),
                    Field::new(
                        cleanup::SEED_RATIO,
                        "Or until this share ratio",
                        Kind::Number {
                            min: 0,
                            max: 100,
                            unit: None,
                        },
                        "0: only the days count",
                    )
                    .by_default(Fallback::Int(0))
                    .saves(),
                ],
            },
            Group {
                id: "movieImports",
                label: "Movie import checks",
                help: "Preview Radarr imports and 4K approvals without changing movies or tags",
                fields: &[
                    Field::new(
                        imports::RUNTIME,
                        "Check movie length",
                        Kind::Bool,
                        "Report unusually short files using the duration from Radarr",
                    )
                    .by_default(Fallback::Bool(false))
                    .saves(),
                    Field::new(
                        imports::MINIMUM,
                        "Minimum movie length",
                        Kind::Number {
                            min: 1,
                            max: 1440,
                            unit: Some("minutes"),
                        },
                        "Skip shorter movies",
                    )
                    .by_default(Fallback::Int(imports::MINIMUM_MINUTES as i64))
                    .saves(),
                    Field::new(
                        imports::PERCENT,
                        "Short file threshold",
                        Kind::Number {
                            min: 1,
                            max: 99,
                            unit: Some("%"),
                        },
                        "Report files below this share of the expected length",
                    )
                    .by_default(Fallback::Int(imports::SHORT_PERCENT as i64))
                    .saves(),
                    Field::new(
                        imports::PROFILES,
                        "Profile folders",
                        Kind::Rows { columns: MOVIE_PROFILE, max: 64 },
                        "Preview folder changes for these profiles only",
                    )
                    .by_default(Fallback::List(&[]))
                    .saves(),
                    Field::new(
                        imports::APPROVAL,
                        "4K movie approvals",
                        Kind::Rows { columns: MOVIE_APPROVAL, max: 1 },
                        "Preview profile, folder and search changes. Remove the row to disable",
                    )
                    .by_default(Fallback::List(&[]))
                    .saves(),
                    Field::new(
                        imports::GROUPS,
                        "Release group tags",
                        Kind::Rows { columns: MOVIE_TAG, max: 64 },
                        "Preview tags for matching release groups",
                    )
                    .by_default(Fallback::List(&[]))
                    .saves(),
                    Field::new(
                        imports::EDITIONS,
                        "Edition tags",
                        Kind::Rows { columns: EDITION_TAG, max: 64 },
                        "Preview tags for matching editions",
                    )
                    .by_default(Fallback::List(&[]))
                    .saves(),
                ],
            },
        ],
    },
    Section {
        id: "indexers",
        label: "Indexers",
        summary: "Native sources, search preferences and collection limits",
        panels: &["native-indexers"],
        groups: &[],
    },
    Section {
        id: "libraries",
        label: "Libraries",
        summary: "Libraries and their folders",
        panels: &["libraries"],
        groups: &[Group {
            id: "editions",
            label: "Editions",
            help: "",
            fields: &[Field::new(
                "libraries.editionsFile",
                "Edition list",
                Kind::Path,
                "Falls back to the built-in list when missing",
            )
            .by_default(Fallback::Text("/app/rules/editions.toml"))
            .env(&["SINGULARR_EDITIONS"])
            .read(|c| json!(c.editions_path))
            .restart()],
        }],
    },
    Section {
        id: "people",
        label: "People and access",
        summary: "Sign-in, roles and request rules",
        panels: &["people", "roles"],
        groups: &[
            Group {
                id: "signIn",
                label: "Sign-in",
                help: "",
                fields: &[
                    Field::new(
                        "people.ownerEmails",
                        "Owner email addresses",
                        Kind::List,
                        "Accounts that sign in as the owner",
                    )
                    .by_default(Fallback::List(&[]))
                    .env(&["SINGULARR_OWNER_EMAILS"])
                    .read(|c| {
                        json!(
                            c.bootstrap
                                .owner_emails
                                .split(',')
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .collect::<Vec<_>>()
                        )
                    })
                    .private()
                    .restart(),
                    Field::new(
                        "people.trustedProxies",
                        "Trusted proxies",
                        Kind::List,
                        "Proxy addresses whose identity headers are accepted",
                    )
                    .by_default(Fallback::List(&[]))
                    .env(&["SINGULARR_TRUSTED_PROXY_IPS"])
                    .read(|c| {
                        json!(
                            c.bootstrap
                                .trusted_proxies
                                .as_deref()
                                .unwrap_or("")
                                .split(',')
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .collect::<Vec<_>>()
                        )
                    })
                    .restart(),
                    Field::new(
                        "people.edgeToken",
                        "Edge token",
                        Kind::Secret,
                        "Sent by the proxy as X-Edge-Token; without it identity headers are refused",
                    )
                    .env(&["SINGULARR_EDGE_TOKEN"])
                    .restart(),
                    Field::new(
                        "people.metricsToken",
                        "Metrics token",
                        Kind::Secret,
                        "The bearer token /metrics answers to; unset, it answers anyone",
                    )
                    .env(&["SINGULARR_METRICS_TOKEN"])
                    .restart(),
                    Field::new(
                        "people.passwordSignIn",
                        "Password sign-in",
                        Kind::Bool,
                        "Email and password sign-in for the owner; off leaves the proxy only",
                    )
                    .by_default(Fallback::Bool(true))
                    .env(&["SINGULARR_PASSWORD_SIGN_IN"])
                    .read(|c| json!(c.bootstrap.password_sign_in))
                    .restart(),
                    Field::new(
                        "people.sessionIdle",
                        "Idle limit",
                        Kind::Duration { min: 300 },
                        "A session not used this long ends",
                    )
                    .by_default(Fallback::Int(43_200))
                    .env(&["SINGULARR_SESSION_IDLE_SECS"])
                    .read(|c| secs(c.bootstrap.session_idle))
                    .restart(),
                    Field::new(
                        "people.sessionLimit",
                        "Session limit",
                        Kind::Duration { min: 3600 },
                        "A session ends this long after sign-in, used or not",
                    )
                    .by_default(Fallback::Int(2_592_000))
                    .env(&["SINGULARR_SESSION_MAX_SECS"])
                    .read(|c| secs(c.bootstrap.session_limit))
                    .restart(),
                ],
            },
            Group {
                id: "requestRules",
                label: "Request rules",
                help: "",
                fields: &[
                    Field::new(
                        "people.requestOwners",
                        "Owner accounts on Seerr",
                        Kind::List,
                        "Seerr user IDs exempt from the season limit and retention",
                    )
                    .by_default(Fallback::List(&["1"]))
                    .env(&["SINGULARR_REQUEST_OWNERS"])
                    .read(|c| {
                        json!(
                            c.request_rules
                                .owners
                                .iter()
                                .map(|id| id.to_string())
                                .collect::<Vec<_>>()
                        )
                    })
                    .restart(),
                    Field::new(
                        "people.seasonGate",
                        "Season limit",
                        Kind::Bool,
                        "Limits the seasons of one show a member holds at once",
                    )
                    .by_default(Fallback::Bool(true))
                    .env(&[
                        "SINGULARR_REQUEST_SEASON_GATE",
                        "SINGULARR_REQUEST_GATED_SITES",
                    ])
                    .read(|c| json!(c.request_rules.season_gate))
                    .restart(),
                    Field::new(
                        "people.maxSeasons",
                        "Maximum seasons per show",
                        Kind::Number {
                            min: 1,
                            max: 100,
                            unit: Some("seasons"),
                        },
                        "",
                    )
                    .by_default(Fallback::Int(2))
                    .env(&["SINGULARR_REQUEST_MAX_SEASONS"])
                    .read(|c| json!(c.request_rules.max_seasons))
                    .restart(),
                ],
            },
        ],
    },
    Section {
        id: "portal",
        label: "Portal",
        summary: "Request portal name, address and requests",
        panels: &[],
        groups: &[
            Group {
                id: "portal",
                label: "Portal",
                help: "",
                fields: &[
                    Field::new(
                        "portal.name",
                        "Portal name",
                        Kind::Text,
                        "Shown to requesters",
                    )
                    .by_default(Fallback::Text("Singularr Requests"))
                    .env(&["SINGULARR_PORTAL_NAME"])
                    .file("workspace.portal")
                    .read(|c| json!(c.workspace.portal))
                    .saves(),
                    Field::new(
                        "portal.url",
                        "Portal address",
                        Kind::Url { relative: false },
                        "Public address, linked from the workspace",
                    )
                    .env(&["SINGULARR_REQUESTS_PUBLIC_URL"])
                    .file("workspace.portal_url")
                    .read(|c| opt(&c.workspace.portal_url))
                    .saves(),
                ],
            },
            Group {
                id: "requests",
                label: "Portal requests",
                help: "",
                fields: &[
                    Field::new(
                        "portal.quality",
                        "Quality",
                        Kind::Select(PORTAL_QUALITY),
                        "4K is requested from the workspace",
                    )
                    .by_default(Fallback::Text("HD")),
                    Field::new(
                        "portal.signIn",
                        "Sign-in",
                        Kind::Select(PORTAL_SIGN_IN),
                        "Plex accounts the media server is shared with",
                    )
                    .by_default(Fallback::Text("plex")),
                ],
            },
        ],
    },
    Section {
        id: "notifications",
        label: "Notifications",
        summary: "Channels and events",
        panels: &["channels"],
        groups: &[],
    },
    Section {
        id: "appearance",
        label: "Appearance",
        summary: "Theme, density and start page",
        panels: &[],
        groups: &[Group {
            id: "look",
            label: "Look",
            help: "",
            fields: &[
                Field::new("appearance.theme", "Theme", Kind::Select(THEMES), "")
                    .by_default(Fallback::Text("horizon"))
                    .per_user()
                    .saves(),
                Field::new(
                    "appearance.density",
                    "Table density",
                    Kind::Select(DENSITIES),
                    "",
                )
                .by_default(Fallback::Text("comfortable"))
                .per_user()
                .saves(),
                Field::new(
                    "appearance.startPage",
                    "Start page",
                    Kind::Select(START_PAGES),
                    "",
                )
                .by_default(Fallback::Text("index"))
                .per_user()
                .saves(),
                Field::new("appearance.sidebar", "Sidebar", Kind::Select(SIDEBARS), "")
                    .by_default(Fallback::Text("full"))
                    .per_user()
                    .saves(),
            ],
        }],
    },
    Section {
        id: "jobs",
        label: "Jobs",
        summary: "Schedules and cache",
        panels: &["jobs", "cache"],
        groups: &[
            Group {
                id: "sync",
                label: "Sync intervals",
                help: "",
                fields: &[
                    Field::new(
                        "jobs.syncEnabled",
                        "Integration sync",
                        Kind::Bool,
                        "Off serves stored data; folders are still scanned",
                    )
                    .by_default(Fallback::Bool(true))
                    .env(&["SINGULARR_SYNC_ENABLED"])
                    .read(|c| json!(c.sync.enabled))
                    .restart(),
                    Field::new(
                        "jobs.titles",
                        "Titles and files",
                        Kind::Duration { min: 60 },
                        "",
                    )
                    .by_default(Fallback::Int(900))
                    .env(&["SINGULARR_SYNC_TITLES_SECS"])
                    .read(|c| secs(c.sync.titles))
                    .restart(),
                    Field::new(
                        "jobs.filesFull",
                        "Full episode file scan",
                        Kind::Duration { min: 600 },
                        "Every show's files, changed or not",
                    )
                    .by_default(Fallback::Int(21_600))
                    .env(&["SINGULARR_SYNC_FILES_FULL_SECS"])
                    .read(|c| secs(c.sync.files_full))
                    .restart(),
                    Field::new(
                        "jobs.filesConcurrency",
                        "Concurrent show reads",
                        Kind::Number {
                            min: 1,
                            max: 4,
                            unit: Some("shows"),
                        },
                        "",
                    )
                    .by_default(Fallback::Int(2))
                    .env(&["SINGULARR_SYNC_FILES_CONCURRENCY"])
                    .read(|c| json!(c.sync.files_concurrency))
                    .restart(),
                    Field::new(
                        "jobs.queue",
                        "Download queues",
                        Kind::Duration { min: 15 },
                        "",
                    )
                    .by_default(Fallback::Int(60))
                    .env(&["SINGULARR_SYNC_QUEUE_SECS"])
                    .read(|c| secs(c.sync.queue))
                    .restart(),
                    Field::new(
                        "jobs.downloads",
                        "Download clients",
                        Kind::Duration { min: 10 },
                        "",
                    )
                    .by_default(Fallback::Int(30))
                    .env(&["SINGULARR_SYNC_DOWNLOADS_SECS", "SINGULARR_SYNC_QBIT_SECS"])
                    .read(|c| secs(c.sync.downloads))
                    .restart(),
                    Field::new(
                        "jobs.history",
                        "Grab history",
                        Kind::Duration { min: 60 },
                        "",
                    )
                    .by_default(Fallback::Int(900))
                    .env(&["SINGULARR_SYNC_HISTORY_SECS"])
                    .read(|c| secs(c.sync.history))
                    .restart(),
                    Field::new(
                        "jobs.historyPages",
                        "Grab history pages per read",
                        Kind::Number {
                            min: 1,
                            max: 400,
                            unit: Some("pages"),
                        },
                        "At most; 250 grabs per page",
                    )
                    .by_default(Fallback::Int(40))
                    .env(&["SINGULARR_SYNC_HISTORY_MAX_PAGES"])
                    .read(|c| json!(c.sync.history_max_pages))
                    .restart(),
                    Field::new(
                        "jobs.requests",
                        "Requests",
                        Kind::Duration { min: 60 },
                        "Requests and accounts",
                    )
                    .by_default(Fallback::Int(300))
                    .env(&["SINGULARR_SYNC_REQUESTS_SECS"])
                    .read(|c| secs(c.sync.requests))
                    .restart(),
                    Field::new(
                        "jobs.server",
                        "Media server",
                        Kind::Duration { min: 300 },
                        "Libraries, ratings, plays and music",
                    )
                    .by_default(Fallback::Int(3600))
                    .env(&["SINGULARR_SYNC_SERVER_SECS"])
                    .read(|c| secs(c.sync.server))
                    .restart(),
                    Field::new(
                        "jobs.processing.syncEvery",
                        "Processing services",
                        Kind::Duration { min: 15 },
                        "Status and newest runs; a full read every 30 min",
                    )
                    .by_default(Fallback::Int(60))
                    .env(&["SINGULARR_SYNC_PROCESSING_SECS"])
                    .read(|c| secs(c.sync.processing))
                    .restart(),
                    Field::new(
                        "jobs.jitter",
                        "Startup delay",
                        Kind::Duration { min: 0 },
                        "Random delay before each first sync, up to this long",
                    )
                    .by_default(Fallback::Int(20))
                    .env(&["SINGULARR_SYNC_JITTER_SECS"])
                    .read(|c| secs(c.sync.jitter))
                    .restart(),
                ],
            },
            Group {
                id: "scans",
                label: "Folder scans",
                help: "",
                fields: &[
                    Field::new(
                        "jobs.libraryScan",
                        "Movie and show libraries",
                        Kind::Duration { min: 600 },
                        "New and changed files in managed libraries",
                    )
                    .by_default(Fallback::Int(3600))
                    .env(&["SINGULARR_LIBRARY_SCAN_SECS"])
                    .read(|c| secs(c.library_scan))
                    .restart(),
                    Field::new(
                        "jobs.musicScan",
                        "Music libraries",
                        Kind::Duration { min: 600 },
                        "",
                    )
                    .by_default(Fallback::Int(21_600))
                    .env(&["SINGULARR_MUSIC_SCAN_SECS"])
                    .read(|c| secs(c.music.interval))
                    .restart(),
                    Field::new(
                        "jobs.homeMoviesScan",
                        "Video libraries",
                        Kind::Duration { min: 600 },
                        "Home videos and other videos",
                    )
                    .by_default(Fallback::Int(21_600))
                    .env(&["SINGULARR_HOME_MOVIES_SCAN_SECS"])
                    .read(|c| secs(c.home_movies.interval))
                    .restart(),
                    Field::new(
                        "jobs.movieScan",
                        "Movie scan folders",
                        Kind::Duration { min: 600 },
                        "Files no manager tracks",
                    )
                    .by_default(Fallback::Int(21_600))
                    .env(&["SINGULARR_MOVIE_SCAN_SECS"])
                    .read(|c| secs(c.movie_folders.interval))
                    .restart(),
                ],
            },
            Group {
                id: "processing",
                label: "Processing",
                help: "",
                fields: &[
                    Field::new(
                        "jobs.processing.stuckAfter",
                        "Stuck threshold",
                        Kind::Duration { min: 60 },
                        "An open run with no worker is Stuck after this long",
                    )
                    .by_default(Fallback::Int(21_600))
                    .saves(),
                    // The processing controller's queue (.agent/topics/processing-controller.md,
                    // section 8): runs in Tdarr per class and in all, and its pauses.
                    Field::new(
                        "jobs.processing.limitHand",
                        "Runs in Tdarr, by hand",
                        Kind::Number {
                            min: 1,
                            max: 32,
                            unit: Some("runs"),
                        },
                        "",
                    )
                    .by_default(Fallback::Int(2))
                    .saves(),
                    Field::new(
                        "jobs.processing.limitRule",
                        "Runs in Tdarr, by rule",
                        Kind::Number {
                            min: 1,
                            max: 32,
                            unit: Some("runs"),
                        },
                        "",
                    )
                    .by_default(Fallback::Int(3))
                    .saves(),
                    Field::new(
                        "jobs.processing.limitBatch",
                        "Runs in Tdarr, by batch",
                        Kind::Number {
                            min: 1,
                            max: 32,
                            unit: Some("runs"),
                        },
                        "",
                    )
                    .by_default(Fallback::Int(2))
                    .saves(),
                    Field::new(
                        "jobs.processing.limitAll",
                        "Runs in Tdarr",
                        Kind::Number {
                            min: 0,
                            max: 64,
                            unit: Some("runs"),
                        },
                        "0: the node's workers plus one",
                    )
                    .by_default(Fallback::Int(0))
                    .saves(),
                    Field::new("jobs.processing.paused", "Queue paused", Kind::Bool, "")
                        .by_default(Fallback::Bool(false))
                        .saves(),
                    Field::new(
                        "jobs.processing.pausedHand",
                        "Paused, by hand",
                        Kind::Bool,
                        "",
                    )
                    .by_default(Fallback::Bool(false))
                    .saves(),
                    Field::new(
                        "jobs.processing.pausedRule",
                        "Paused, by rule",
                        Kind::Bool,
                        "",
                    )
                    .by_default(Fallback::Bool(false))
                    .saves(),
                    Field::new(
                        "jobs.processing.pausedBatch",
                        "Paused, by batch",
                        Kind::Bool,
                        "",
                    )
                    .by_default(Fallback::Bool(false))
                    .saves(),
                    Field::new(
                        "jobs.processing.keepFailed",
                        "Failed run folders kept",
                        Kind::Duration { min: 3600 },
                        "For Retry",
                    )
                    .by_default(Fallback::Int(604_800))
                    .saves(),
                    Field::new(
                        "jobs.processing.keepOriginals",
                        "Replaced originals kept",
                        Kind::Duration { min: 0 },
                        "0: kept until a time is set",
                    )
                    .by_default(Fallback::Int(0))
                    .saves(),
                ],
            },
            Group {
                id: "plays",
                label: "Play history",
                help: "",
                fields: &[
                    Field::new(
                        "jobs.plays.historyEvery",
                        "Sync interval",
                        Kind::Duration { min: 300 },
                        "Media server history and Tautulli",
                    )
                    .by_default(Fallback::Int(900))
                    .saves(),
                    Field::new(
                        "jobs.plays.keepFor",
                        "Retention",
                        Kind::Select(PLAYS_KEPT),
                        "",
                    )
                    .by_default(Fallback::Text("forever"))
                    .saves(),
                    Field::new(
                        "jobs.plays.keepAddresses",
                        "Keep IP addresses",
                        Kind::Bool,
                        "Off: local or remote only",
                    )
                    .by_default(Fallback::Bool(true))
                    .saves(),
                    Field::new(
                        "jobs.plays.locations",
                        "Location database download",
                        Kind::Bool,
                        "DB-IP City Lite, monthly, into the data folder",
                    )
                    .by_default(Fallback::Bool(true))
                    .env(&["SINGULARR_GEOIP_DOWNLOAD"])
                    .read(|c| json!(c.geoip.download.unwrap_or(true)))
                    .saves(),
                    Field::new(
                        "jobs.plays.locationsFile",
                        "Location database file",
                        Kind::Path,
                        "Replaces the download",
                    )
                    .env(&["SINGULARR_GEOIP_PATH"])
                    .read(|c| opt(&c.geoip.path))
                    .restart(),
                ],
            },
            Group {
                id: "guides",
                label: "Guides",
                help: "",
                fields: &[
                    Field::new(
                        "jobs.guides.download",
                        "Guide catalog download",
                        Kind::Bool,
                        "TRaSH Guides, daily, from GitHub",
                    )
                    .by_default(Fallback::Bool(true))
                    .env(&["SINGULARR_GUIDES_DOWNLOAD"])
                    .read(|c| json!(c.guides.download.unwrap_or(true)))
                    .saves(),
                    Field::new(
                        "jobs.guides.repository",
                        "Guide repository",
                        Kind::Text,
                        "GitHub owner and repository",
                    )
                    .by_default(Fallback::Text("TRaSH-Guides/Guides"))
                    .env(&["SINGULARR_GUIDES_REPOSITORY"])
                    .read(|c| json!(c.guides.repository))
                    .restart(),
                    Field::new("jobs.guides.branch", "Guide branch", Kind::Text, "")
                        .by_default(Fallback::Text("master"))
                        .env(&["SINGULARR_GUIDES_BRANCH"])
                        .read(|c| json!(c.guides.branch))
                        .restart(),
                    Field::new(
                        "jobs.guides.folder",
                        "Guide folder",
                        Kind::Path,
                        "Replaces the download",
                    )
                    .env(&["SINGULARR_GUIDES_PATH"])
                    .read(|c| opt(&c.guides.folder))
                    .restart(),
                ],
            },
        ],
    },
    Section {
        id: "api",
        label: "API",
        summary: "API keys and reference",
        panels: &["keys"],
        groups: &[Group {
            id: "reference",
            label: "Reference",
            help: "",
            fields: &[
                Field::new(
                    "api.reference",
                    "API reference",
                    Kind::Url { relative: true },
                    "",
                )
                .by_default(Fallback::Text("/api/docs")),
                Field::new(
                    "api.document",
                    "OpenAPI document",
                    Kind::Url { relative: true },
                    "OpenAPI 3.1",
                )
                .by_default(Fallback::Text("/api/v1/openapi.json")),
            ],
        }],
    },
    Section {
        id: "system",
        label: "System",
        summary: "Database, search, files and build",
        panels: &["services", "about"],
        groups: &[
            Group {
                id: "database",
                label: "Database",
                help: "",
                fields: &[
                    Field::new(
                        "system.database",
                        "Database address",
                        Kind::Text,
                        "Shown without the user, password or query",
                    )
                    .env(&["DATABASE_URL"])
                    .read(|c| json!(redact_url(&c.bootstrap.database_url)))
                    .private()
                    .restart(),
                    Field::new(
                        "system.connectionKey",
                        "Deployment connection key",
                        Kind::Secret,
                        "Encrypts saved connection credentials when set by the deployment",
                    )
                    .env(&["SINGULARR_CONNECTION_KEY"])
                    .restart(),
                    Field::new(
                        "system.databaseConnections",
                        "Connection pool size",
                        Kind::Number {
                            min: 2,
                            max: 50,
                            unit: Some("connections"),
                        },
                        "",
                    )
                    .by_default(Fallback::Int(10))
                    .env(&["SINGULARR_DB_MAX_CONNECTIONS"])
                    .read(|c| json!(c.bootstrap.db_max_connections))
                    .restart(),
                    Field::new(
                        "system.dataDir",
                        "Data folder",
                        Kind::Path,
                        "Downloaded files",
                    )
                    .by_default(Fallback::Text("/data"))
                    .env(&["SINGULARR_DATA_DIR"])
                    .read(|c| json!(c.geoip.data_dir))
                    .restart(),
                ],
            },
            Group {
                id: "search",
                label: "Search",
                help: "",
                fields: &[
                    Field::new(
                        "system.searchUrl",
                        "Meilisearch address",
                        Kind::Url { relative: false },
                        "Needs the API key; empty uses built-in search",
                    )
                    .env(&["SINGULARR_SEARCH_URL"])
                    .read(|c| json!(c.search.url.as_deref().map(redact_url)))
                    .restart(),
                    Field::new(
                        "system.searchKey",
                        "Meilisearch API key",
                        Kind::Secret,
                        "Needs read and write access to the prefixed indexes",
                    )
                    .env(&["SINGULARR_SEARCH_KEY"])
                    .restart(),
                    Field::new("system.searchPrefix", "Index prefix", Kind::Text, "")
                        .by_default(Fallback::Text("singularr_"))
                        .env(&["SINGULARR_SEARCH_PREFIX"])
                        .read(|c| json!(c.search.prefix))
                        .restart(),
                    Field::new(
                        "system.searchIndexEvery",
                        "Full index interval",
                        Kind::Duration { min: 60 },
                        "Changes are indexed shortly after each sync",
                    )
                    .by_default(Fallback::Int(900))
                    .env(&["SINGULARR_SEARCH_INDEX_SECS"])
                    .read(|c| secs(c.search.interval))
                    .restart(),
                ],
            },
            Group {
                id: "files",
                label: "Files",
                help: "",
                fields: &[
                    Field::new(
                        "system.policyFile",
                        "Policy file",
                        Kind::Path,
                        "Falls back to the built-in policy when missing",
                    )
                    .by_default(Fallback::Text("/app/rules/policy.toml"))
                    .env(&["SINGULARR_POLICY"])
                    .read(|c| json!(c.policy_path))
                    .restart(),
                    Field::new(
                        "system.policySource",
                        "Policy source",
                        Kind::Select(POLICY_SOURCES),
                        "Saved profiles and lists, or the policy file read-only",
                    )
                    .by_default(Fallback::Of(policy_source))
                    .env(&["SINGULARR_POLICY_SOURCE"])
                    .saves(),
                    Field::new(
                        "system.flowsFolder",
                        "Flows folder",
                        Kind::Path,
                        "Processing flows pinned in files, read-only, with Import",
                    )
                    .env(&["SINGULARR_FLOWS"])
                    .read(|c| opt(&c.flows_path))
                    .restart(),
                    Field::new(
                        "system.placementSocket",
                        "Library placement worker",
                        Kind::Path,
                        "Local socket for the worker that writes approved library files",
                    )
                    .env(&["SINGULARR_PLACEMENT_SOCKET"])
                    .read(|c| opt(&c.placement_socket))
                    .restart(),
                    Field::new(
                        "system.flowsSource",
                        "Flows source",
                        Kind::Select(FLOW_SOURCES),
                        "Saved flows, or the flows folder read-only",
                    )
                    .by_default(Fallback::Of(flows_source))
                    .env(&["SINGULARR_FLOWS_SOURCE"])
                    .saves(),
                    Field::new("system.webDir", "Web client folder", Kind::Path, "")
                        .by_default(Fallback::Text("/app/web"))
                        .env(&["SINGULARR_WEB_DIR"])
                        .restart(),
                ],
            },
        ],
    },
];
