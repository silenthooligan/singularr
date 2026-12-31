use singularr_sdk::http::HttpProfile;
use singularr_sdk::manifest::{CountWords, Group, Kind, Manifest, Maturity, PassSpec, SecretSpec};

const fn words(key: &'static str, one: &'static str, many: &'static str) -> CountWords {
    CountWords { key, one, many }
}

const TORRENTS: CountWords = words("torrents", "torrent", "torrents");
const DOWNLOADS: CountWords = words("downloads", "download", "downloads");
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
const PASSWORD: SecretSpec = secret("password", "Password", "PASS", false);
/// qBittorrent can trust its subnet, Transmission and NZBGet can run without a password.
const OPTIONAL_PASSWORD: SecretSpec = secret("password", "Password", "PASS", true);

const TORRENT_READS: &[&str] = &[
    "Torrent state, progress and folder",
    "Speeds, seeds, peers and ratio",
    "Category and tracker",
];
const DOWNLOAD_PASSES: &[PassSpec] = &[pass("syncEvery", "Sync interval", "jobs.downloads")];
pub const QBITTORRENT: Manifest = Manifest {
    type_id: "qbittorrent",
    name: "qBittorrent",
    label: "qBittorrent",
    kinds: &[Kind::DownloadClient],
    group: Group::Downloads,
    role: "downloads",
    description: "Torrents, progress and unassigned downloads",
    reads: TORRENT_READS,
    env_prefixes: &["QBIT"],
    secret: OPTIONAL_PASSWORD,
    takes_user: true,
    web_url: false,
    default_address: "http://qbittorrent:8080",
    max_instances: None,
    actions: super::qbit::ACTIONS,
    passes: DOWNLOAD_PASSES,
    counts: &[TORRENTS],
    maturity: Maturity::Stable,
    http: HttpProfile::DEFAULT,
};

pub const TRANSMISSION: Manifest = Manifest {
    type_id: "transmission",
    name: "Transmission",
    label: "Transmission",
    env_prefixes: &["TRANSMISSION"],
    default_address: "http://transmission:9091",
    actions: super::transmission::ACTIONS,
    ..QBITTORRENT
};

pub const DELUGE: Manifest = Manifest {
    type_id: "deluge",
    name: "Deluge",
    label: "Deluge",
    env_prefixes: &["DELUGE"],
    secret: PASSWORD,
    takes_user: false,
    default_address: "http://deluge:8112",
    actions: super::deluge::ACTIONS,
    ..QBITTORRENT
};

pub const SABNZBD: Manifest = Manifest {
    type_id: "sabnzbd",
    name: "SABnzbd",
    label: "SABnzbd",
    kinds: &[Kind::DownloadClient],
    group: Group::Downloads,
    role: "downloads",
    description: "Usenet downloads, progress and unassigned downloads",
    reads: &[
        "Queue: state, progress, speed and time left",
        "History: completed, failed and in post-processing",
        "Category and folder",
    ],
    env_prefixes: &["SABNZBD"],
    secret: API_KEY,
    takes_user: false,
    web_url: false,
    default_address: "http://sabnzbd:8080",
    max_instances: None,
    actions: super::sabnzbd::ACTIONS,
    passes: DOWNLOAD_PASSES,
    counts: &[DOWNLOADS],
    maturity: Maturity::Stable,
    http: HttpProfile::DEFAULT,
};

pub const NZBGET: Manifest = Manifest {
    type_id: "nzbget",
    name: "NZBGet",
    label: "NZBGet",
    reads: &[
        "Queue: state, progress, speed and time left",
        "History: completed, failed and deleted",
        "Category and folder",
    ],
    env_prefixes: &["NZBGET"],
    secret: OPTIONAL_PASSWORD,
    takes_user: true,
    default_address: "http://nzbget:6789",
    actions: super::nzbget::ACTIONS,
    ..SABNZBD
};
