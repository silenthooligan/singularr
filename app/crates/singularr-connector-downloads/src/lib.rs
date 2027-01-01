//! Download client registrations. The host keeps credentials, sessions and the
//! checked transport. Endpoint methods expose only the protocol of that client.

#![forbid(unsafe_code)]

pub mod deluge;
mod manifests;
pub mod nzbget;
pub mod qbit;
pub mod sabnzbd;
pub mod transmission;

use chrono::{DateTime, TimeDelta, Utc};
use singularr_sdk::http::Calls;
use singularr_sdk::kinds::{
    AddRelease, AddedDownload, AddedLookup, ClientDownload, DownloadClient,
};
use singularr_sdk::manifest::{Action, Manifest};
use std::cmp::Reverse;
use std::sync::Arc;

/// How far back a usenet client's history is read, in days. A job that finished earlier is past
/// the window.
pub const HISTORY_DAYS: i64 = 7;

/// What every mark of a grab begins with.
pub const MARK_PREFIX: &str = "singularr-";
/// The word every torrent Singularr adds carries beside its mark.
pub const TAG: &str = "singularr";
/// The action that gives a client a release.
pub const GRAB: &str = "grab";
/// The action that takes a download out of its client.
pub const REMOVE: &str = "remove-download";
/// How long an add may take where the client fetches the link before it answers.
pub const ADD_LIMIT: std::time::Duration = std::time::Duration::from_secs(45);

/// What Singularr can do to a torrent client beyond reading it: add a release, and take out one
/// it added.
pub const TORRENT_ACTIONS: &[Action] = &[
    Action {
        id: GRAB,
        label: "Add a release",
    },
    Action {
        id: REMOVE,
        label: "Remove a finished or failed download with its files",
    },
];
/// What Singularr can do to a usenet client beyond reading it: add a release.
pub const USENET_ACTIONS: &[Action] = &[Action {
    id: GRAB,
    label: "Add a release",
}];

/// A torrent's whole hash, version 1 or 2. `all`, a list or anything else names no one torrent.
pub fn is_hash(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// A grab's mark: `singularr-` and 16 hexadecimal digits in lower case. Only such a word names a
/// download, and only such a word is ever taken off one.
pub fn is_mark(word: &str) -> bool {
    word.strip_prefix(MARK_PREFIX).is_some_and(|rest| {
        rest.len() == 16
            && rest
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

/// A release's link as a client is given it, its scheme in lower case: a web address, or a
/// magnet where the client takes one. Anything else is none: Transmission reads a plain name as
/// a file on its own disk. A quotation mark or a backslash is in no link.
fn link_of(url: &str, magnets: bool) -> Option<String> {
    let schemes: &[&str] = if magnets {
        &["https://", "http://", "magnet:?"]
    } else {
        &["https://", "http://"]
    };
    if url.contains(['"', '\\']) || url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    schemes.iter().find_map(|scheme| {
        let (head, rest) = url.split_at_checked(scheme.len())?;
        (head.eq_ignore_ascii_case(scheme) && !rest.is_empty()).then(|| format!("{scheme}{rest}"))
    })
}

/// The file of a release Singularr hands over in its link's place, as its client takes it: a
/// torrent's bytes begin a dictionary, an NZB's its text. Anything else is none.
fn file_of(release: &AddRelease, first: u8) -> Option<&[u8]> {
    release
        .file
        .as_deref()
        .filter(|bytes| bytes.first() == Some(&first))
}

/// A torrent file's first byte, and an NZB's.
const TORRENT: u8 = b'd';
const NZB: u8 = b'<';

/// A torrent as its client lists it, to find the one a grab became.
struct Held<'a> {
    hash: &'a str,
    state: &'a str,
    /// The labels it carries.
    words: &'a [String],
}

/// The torrent a lookup names: the one that carries its mark; without one, the one of the id its
/// client gave, else of the hash the release names. A mark that two torrents carry names neither.
fn torrent_of(held: &[Held<'_>], lookup: &AddedLookup) -> Option<AddedDownload> {
    let found = |t: &Held<'_>| AddedDownload {
        download_id: t.hash.trim().to_ascii_uppercase(),
        state: t.state.to_string(),
    };
    if let Some(mark) = lookup.mark.as_deref().filter(|m| is_mark(m)) {
        let carrying: Vec<&Held<'_>> = held
            .iter()
            .filter(|t| t.words.iter().any(|w| w.trim() == mark))
            .collect();
        match carrying.as_slice() {
            [one] => return Some(found(one)),
            [] => {}
            _ => return None,
        }
    }
    let hash = lookup.id.as_deref().or(lookup.hash.as_deref())?.trim();
    held.iter()
        .find(|t| !hash.is_empty() && t.hash.trim().eq_ignore_ascii_case(hash))
        .map(found)
}

/// Whether any of these lookups names a torrent: with none, nothing is read.
fn names_any(lookups: &[AddedLookup]) -> bool {
    lookups
        .iter()
        .any(|l| l.mark.is_some() || l.id.is_some() || l.hash.is_some())
}

/// The jobs of a usenet client's history that its window holds, and the window's edge.
///
/// A job still being worked on (no completion time) is kept. Of the finished jobs, those that
/// completed in the last [`HISTORY_DAYS`] days are kept, newest first and at most `limit`. The
/// edge is the start of the window. When the client's answer held only part of its history
/// (`cut`) or `limit` left jobs out, the edge is the oldest finished job kept, if that is later.
pub fn history_window(
    jobs: Vec<ClientDownload>,
    now: DateTime<Utc>,
    limit: usize,
    cut: bool,
) -> (Vec<ClientDownload>, DateTime<Utc>) {
    let start = now - TimeDelta::days(HISTORY_DAYS);
    let (mut finished, mut kept): (Vec<ClientDownload>, Vec<ClientDownload>) =
        jobs.into_iter().partition(|j| j.completed_at.is_some());
    finished.retain(|j| j.completed_at.is_some_and(|t| t >= start));
    finished.sort_by_key(|j| Reverse(j.completed_at));
    let cut = cut || finished.len() > limit;
    finished.truncate(limit);
    let edge = match finished.last().and_then(|j| j.completed_at) {
        Some(oldest) if cut => oldest.max(start),
        _ => start,
    };
    kept.extend(finished);
    (kept, edge)
}

/// Where a finished torrent's own files lie, for a client that lists its save folder alone: the
/// folder or the file of the torrent's name in it. `None` until it is finished, and for a name
/// that is no single name.
fn own_content(save: Option<&str>, name: &str, progress: f64) -> Option<String> {
    let save = save.filter(|_| progress >= 1.0)?;
    let name = name.trim();
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\']) {
        return None;
    }
    let between = if save.contains('\\') && !save.contains('/') {
        '\\'
    } else {
        '/'
    };
    Some(format!(
        "{}{between}{name}",
        save.trim_end_matches(['/', '\\'])
    ))
}

/// The host supplies only the selected protocol's endpoint.
pub trait Endpoints {
    fn qbit(&self) -> Option<Arc<dyn qbit::Endpoint>>;
    fn transmission(&self) -> Option<Arc<dyn transmission::Endpoint>>;
    fn deluge(&self) -> Option<Arc<dyn deluge::Endpoint>>;
    fn sabnzbd(&self) -> Option<Arc<dyn sabnzbd::Endpoint>>;
    fn nzbget(&self) -> Option<Arc<dyn nzbget::Endpoint>>;
}

pub struct Registration {
    pub manifest: &'static Manifest,
    pub calls: fn() -> Calls,
    pub connect: fn(String, &dyn Endpoints) -> Option<Arc<dyn DownloadClient>>,
}

pub const QBITTORRENT: Registration = Registration {
    manifest: &manifests::QBITTORRENT,
    calls: qbit::calls,
    connect: |id, endpoints| Some(Arc::new(qbit::Qbit::new(id, endpoints.qbit()?))),
};

pub const TRANSMISSION: Registration = Registration {
    manifest: &manifests::TRANSMISSION,
    calls: transmission::calls,
    connect: |id, endpoints| {
        Some(Arc::new(transmission::Transmission::new(
            id,
            endpoints.transmission()?,
        )))
    },
};

pub const DELUGE: Registration = Registration {
    manifest: &manifests::DELUGE,
    calls: deluge::calls,
    connect: |id, endpoints| Some(Arc::new(deluge::Deluge::new(id, endpoints.deluge()?))),
};

pub const SABNZBD: Registration = Registration {
    manifest: &manifests::SABNZBD,
    calls: sabnzbd::calls,
    connect: |id, endpoints| Some(Arc::new(sabnzbd::Sabnzbd::new(id, endpoints.sabnzbd()?))),
};

pub const NZBGET: Registration = Registration {
    manifest: &manifests::NZBGET,
    calls: nzbget::calls,
    connect: |id, endpoints| Some(Arc::new(nzbget::Nzbget::new(id, endpoints.nzbget()?))),
};

pub const ALL: &[Registration] = &[QBITTORRENT, TRANSMISSION, DELUGE, SABNZBD, NZBGET];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_is_a_web_address_or_a_magnet_and_never_a_file() {
        for (url, magnets, link) in [
            (
                "https://t.example/dl?k=1",
                true,
                Some("https://t.example/dl?k=1"),
            ),
            ("HTTP://t.example/dl", false, Some("http://t.example/dl")),
            (
                "Magnet:?xt=urn:btih:ab",
                true,
                Some("magnet:?xt=urn:btih:ab"),
            ),
            ("magnet:?xt=urn:btih:ab", false, None),
            ("/etc/passwd", true, None),
            ("file:///etc/passwd", true, None),
            ("https://", true, None),
            ("https://t.example/a b", true, None),
            ("https://t.example/a\"b", true, None),
            ("https://t.example/a\\b", true, None),
            ("é", true, None),
        ] {
            assert_eq!(link_of(url, magnets).as_deref(), link, "{url}");
        }
    }

    #[test]
    fn a_lookup_names_a_torrent_by_its_mark_then_its_id_then_its_hash() {
        let mark = "singularr-3f9a0c1d2e4b5a6f";
        let twice = "singularr-0000000000000003";
        let words = |w: &[&str]| w.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        let (marked, doubled, none) = (
            words(&["movies", "singularr", mark]),
            words(&[twice]),
            Vec::new(),
        );
        let held: Vec<Held<'_>> = [
            ("aa01", &marked),
            ("bb02", &none),
            ("cc03", &doubled),
            ("dd04", &doubled),
        ]
        .into_iter()
        .map(|(hash, words)| Held {
            hash,
            state: "download",
            words,
        })
        .collect();
        let by = |mark: Option<&str>, id: Option<&str>, hash: Option<&str>| AddedLookup {
            mark: mark.map(str::to_string),
            id: id.map(str::to_string),
            hash: hash.map(str::to_string),
            ..AddedLookup::default()
        };
        for (lookup, hash) in [
            (by(Some(mark), Some("BB02"), None), Some("AA01")),
            (by(Some(twice), Some("BB02"), None), None),
            (
                by(
                    Some("singularr-0000000000000009"),
                    Some("BB02"),
                    Some("CC03"),
                ),
                Some("BB02"),
            ),
            (
                by(Some("singularr-0000000000000009"), None, Some("CC03")),
                Some("CC03"),
            ),
            (by(Some("movies"), None, None), None),
            (by(None, None, Some("EE05")), None),
            (by(None, None, Some("")), None),
        ] {
            assert_eq!(
                torrent_of(&held, &lookup).map(|d| d.download_id).as_deref(),
                hash,
                "{lookup:?}"
            );
        }
        assert!(!names_any(&[by(None, None, None)]));
        assert!(names_any(&[
            by(None, None, None),
            by(None, None, Some("CC03"))
        ]));
    }

    #[test]
    fn a_finished_torrent_lies_in_its_save_folder_under_its_name() {
        for (save, name, progress, content) in [
            ("/done/", "Film.2001", 1.0, Some("/done/Film.2001")),
            (r"D:\Done", "film.mkv", 1.0, Some(r"D:\Done\film.mkv")),
            ("/done", "Film.2001", 0.99, None),
            ("/done", "../Film", 1.0, None),
            ("/done", "", 1.0, None),
        ] {
            assert_eq!(
                own_content(Some(save), name, progress).as_deref(),
                content,
                "{save} {name}"
            );
        }
        assert_eq!(own_content(None, "Film", 1.0), None);
    }
}
