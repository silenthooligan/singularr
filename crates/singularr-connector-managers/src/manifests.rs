use singularr_sdk::http::HttpProfile;
use singularr_sdk::manifest::{CountWords, Group, Kind, Manifest, Maturity, PassSpec, SecretSpec};

const fn words(key: &'static str, one: &'static str, many: &'static str) -> CountWords {
    CountWords { key, one, many }
}

const TITLES: CountWords = words("titles", "title", "titles");
const QUEUE: CountWords = words("queue", "in queue", "in queue");
const GRABS: CountWords = words("grabs_known", "grab", "grabs");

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

const API_KEY: SecretSpec = secret("apiKey", "API key", "API_KEY", false);
const MANAGER_PASSES: &[PassSpec] = &[
    pass("syncEvery", "Sync interval", "jobs.titles"),
    pass("queueEvery", "Queue sync interval", "jobs.queue"),
    pass("historyEvery", "Grab history sync interval", "jobs.history"),
];
const MANAGER_COUNTS: &[CountWords] = &[TITLES, QUEUE, GRABS];

pub const RADARR: Manifest = Manifest {
    type_id: "radarr",
    name: "Radarr",
    label: "Radarr",
    kinds: &[Kind::Manager],
    group: Group::Managers,
    role: "movies",
    description: "Movies, files, editions, queue and history",
    reads: &[
        "Movies, files and custom formats",
        "Quality profiles and tags",
        "Queue",
        "Grab history",
        "Release name parsing",
    ],
    env_prefixes: &["RADARR"],
    secret: API_KEY,
    takes_user: false,
    web_url: false,
    default_address: "http://radarr:7878",
    max_instances: None,
    actions: super::RADARR_ACTIONS,
    passes: MANAGER_PASSES,
    counts: MANAGER_COUNTS,
    maturity: Maturity::Stable,
    // A manager's whole list of titles is one answer: Radarr's of a large library passes 20 MB.
    http: HttpProfile {
        max_body: 256 << 20,
        ..HttpProfile::DEFAULT
    },
};

pub const SONARR: Manifest = Manifest {
    type_id: "sonarr",
    name: "Sonarr",
    label: "Sonarr",
    role: "shows",
    description: "Shows, episodes, files, queue and history",
    reads: &[
        "Series, seasons and episode files",
        "Quality profiles and tags",
        "Queue",
        "Grab history",
        "Release name parsing",
    ],
    env_prefixes: &["SONARR"],
    default_address: "http://sonarr:8989",
    actions: super::SONARR_ACTIONS,
    ..RADARR
};
