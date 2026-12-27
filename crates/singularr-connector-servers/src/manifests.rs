use singularr_sdk::http::HttpProfile;
use singularr_sdk::manifest::{CountWords, Group, Kind, Manifest, Maturity, PassSpec, SecretSpec};

const fn words(key: &'static str, one: &'static str, many: &'static str) -> CountWords {
    CountWords { key, one, many }
}

const ITEMS: CountWords = words("items", "item", "items");
const ALBUMS: CountWords = words("albums", "album", "albums");
const TRACKS: CountWords = words("tracks", "track", "tracks");
const PLAYS: CountWords = words("plays", "play", "plays");

const fn pass(field: &'static str, label: &'static str, setting: &'static str) -> PassSpec {
    PassSpec {
        field,
        label,
        setting,
    }
}

const fn secret(
    key: &'static str,
    label: &'static str,
    env_suffix: &'static str,
    optional: bool,
) -> SecretSpec {
    SecretSpec {
        key,
        label,
        env_suffix,
        optional,
        help: None,
    }
}

#[cfg(feature = "alternate-media-servers")]
const API_KEY: SecretSpec = secret("apiKey", "API key", "API_KEY", false);
const SERVER_READS_PLEX: &[&str] = &[
    "Libraries and folders",
    "Movies and shows with ratings, plays and editions",
    "Artists, albums and tracks",
    "Now playing",
    "Artwork",
];
#[cfg(feature = "alternate-media-servers")]
const SERVER_READS: &[&str] = &[
    "Libraries and folders",
    "Movies and shows with ratings and plays",
    "Artists, albums and tracks",
    "Now playing",
    "Users",
    "Artwork",
];
const SERVER_PASSES: &[PassSpec] = &[pass("syncEvery", "Sync interval", "jobs.server")];
const SERVER_COUNTS: &[CountWords] = &[ITEMS, ALBUMS, TRACKS, PLAYS];
/// A media server's artwork is read through Singularr: a page of posters asks for many at once.
const SERVER_HTTP: HttpProfile = HttpProfile {
    in_flight: 16,
    ..HttpProfile::DEFAULT
};
pub const PLEX: Manifest = Manifest {
    type_id: "plex",
    name: "Plex",
    label: "Plex Media Server",
    kinds: &[Kind::MediaServer, Kind::Player],
    group: Group::Server,
    role: "media server",
    description: "Libraries, ratings, plays, editions, music and sessions",
    reads: SERVER_READS_PLEX,
    env_prefixes: &["PLEX"],
    secret: secret("token", "Token", "TOKEN", false),
    takes_user: false,
    web_url: false,
    default_address: "http://plex:32400",
    max_instances: Some(1),
    actions: super::plex::ACTIONS,
    passes: SERVER_PASSES,
    counts: SERVER_COUNTS,
    maturity: Maturity::Stable,
    http: SERVER_HTTP,
};

#[cfg(feature = "alternate-media-servers")]
pub const JELLYFIN: Manifest = Manifest {
    type_id: "jellyfin",
    name: "Jellyfin",
    label: "Jellyfin",
    kinds: &[Kind::MediaServer, Kind::Player],
    group: Group::Server,
    role: "media server",
    description: "Libraries, ratings, plays, music and sessions",
    reads: SERVER_READS,
    env_prefixes: &["JELLYFIN"],
    secret: API_KEY,
    takes_user: false,
    web_url: true,
    default_address: "http://jellyfin:8096",
    max_instances: Some(1),
    actions: &[],
    passes: SERVER_PASSES,
    counts: SERVER_COUNTS,
    maturity: Maturity::Stable,
    http: SERVER_HTTP,
};

#[cfg(feature = "alternate-media-servers")]
pub const EMBY: Manifest = Manifest {
    type_id: "emby",
    name: "Emby",
    label: "Emby",
    env_prefixes: &["EMBY"],
    default_address: "http://emby:8096",
    maturity: Maturity::Untested,
    ..JELLYFIN
};
