//! The decision: what the library holds for the title, read now from the destinations of the
//! import's library revision, read-only and following no link, and `decision::assess_file` on
//! each file to import under the import's quality profile and the policy in force. A folder or a
//! file that cannot be read decides nothing, and neither does a link where the title's folder, a
//! season's folder or a held video would be: what it holds is not read. A pass lists each
//! destination once, and a held video is probed again only when its version changed.

use super::examine::{self, version};
use super::matching::Title;
use super::model::{Decided, FileRow, ImportRow, Probed, ReasonWords, Replaced, ScorePart};
use crate::catalog::defined::LibraryDestination;
use regex::Regex;
use singularr_core::decision::{self, HeldFile, Holding, Judge, Kind, Offer, title_words};
use singularr_core::edition::EditionList;
use singularr_core::naming::parse_library_name;
use singularr_core::policy::{EvalContext, Lane, Policy};
use singularr_core::release::{self, ParsedRelease};
use singularr_platform::placement::sampled_print;
use singularr_platform::storage::tree::{self, Entry, EntryKind};
use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};

pub const UNKNOWN: &str = crate::acquire::wanted::UNKNOWN;
pub const SEVERAL: &str = "Several folders for this title";
pub const UPGRADE_HELD: &str = "Upgrade held";
pub const PROTECTED: &str = "Protected";

/// Folders a destination may hold that are read at most.
const FOLDERS: usize = 200_000;

/// Held videos' probes kept at most: past it, they are read again.
const PROBES: usize = 4096;

/// What one pass read of the destinations: each folder listed once, `None` where nothing is.
pub type Listings = Mutex<HashMap<(String, String), Option<Arc<Vec<Entry>>>>>;

/// The probes of held videos by path, each with the version it was read at.
#[derive(Clone, Default)]
pub struct Probes(Arc<Mutex<HashMap<String, (String, Probed)>>>);

impl Probes {
    fn get(&self, path: &str, version: &str) -> Option<Probed> {
        let held = self.0.lock().ok()?;
        held.get(path)
            .filter(|(v, _)| v == version)
            .map(|(_, p)| p.clone())
    }

    fn put(&self, path: String, version: String, probed: Probed) {
        if let Ok(mut held) = self.0.lock() {
            if held.len() >= PROBES {
                held.clear();
            }
            held.insert(path, (version, probed));
        }
    }
}

/// The provider ids a folder or file name tags: `{tmdb-603}`, `[tmdbid-603]`, `[tvdbid=81189]`,
/// `{imdb-tt0133093}`.
static IDS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)[\[{](tmdb|tvdb|imdb)(?:id)?[-=](tt\d+|\d+)[\]}]").expect("the id pattern")
});

/// The title's folder in one destination.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    /// The destination's root, and the folder below it.
    pub root: String,
    pub below: String,
    pub name: String,
}

/// Where a title's folder is among the destinations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    /// In none.
    None,
    One(Folder),
    /// More than one folder is this title's.
    Several,
    /// A destination could not be read.
    Unread,
}

/// A folder name is this title's: an id tag of the title, or no tag that names another title and
/// the title and year of the name.
fn is_title_folder(name: &str, title: &Title) -> bool {
    let w = &title.wanted;
    let mut tagged = false;
    for c in IDS.captures_iter(name) {
        tagged = true;
        // As numbers: an IMDb id is written with its leading zeros (`tt0000042`).
        let value: Option<i64> = c[2].trim_start_matches("tt").parse().ok();
        let ours = match c[1].to_ascii_lowercase().as_str() {
            "tmdb" => w.tmdb,
            "tvdb" => w.tvdb,
            _ => w.imdb,
        };
        if value.is_some() && value == ours {
            return true;
        }
    }
    if tagged {
        return false;
    }
    let n = parse_library_name(name);
    n.title
        .as_deref()
        .is_some_and(|t| title_words(t) == title_words(&w.title))
        && n.year.map(i32::from) == w.year
        && w.year.is_some()
}

/// The path of a destination below its root.
fn destination_below(d: &LibraryDestination) -> String {
    d.relative.trim_matches('/').to_string()
}

fn join(a: &str, b: &str) -> String {
    if a.is_empty() {
        b.to_string()
    } else {
        format!("{a}/{b}")
    }
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> io::Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(io::Error::other)
}

/// A destination's folder as this pass read it, listed once.
async fn listing(listings: &Listings, root: &str, below: &str) -> Option<Option<Arc<Vec<Entry>>>> {
    let key = (root.to_string(), below.to_string());
    if let Some(read) = listings.lock().ok().and_then(|l| l.get(&key).cloned()) {
        return Some(read);
    }
    let (r, b) = key.clone();
    let read = blocking(move || tree::list(Path::new(&r), &b, FOLDERS))
        .await
        .ok()?
        .ok()?
        .map(Arc::new);
    if let Ok(mut l) = listings.lock() {
        l.insert(key, read.clone());
    }
    Some(read)
}

/// The title's folder among the destinations, each listed once a pass.
pub async fn find_folder(
    destinations: &[LibraryDestination],
    title: &Title,
    listings: &Listings,
) -> Found {
    let mut found: Vec<Folder> = Vec::new();
    for d in destinations {
        let below = destination_below(d);
        let Some(listed) = listing(listings, &d.root, &below).await else {
            return Found::Unread;
        };
        // A destination's folder that is not there under a root that is: it holds nothing.
        let Some(entries) = listed else {
            continue;
        };
        for e in entries.iter() {
            if !is_title_folder(&e.relative, title) {
                continue;
            }
            match e.kind {
                EntryKind::Folder => found.push(Folder {
                    root: d.root.clone(),
                    below: join(&below, &e.relative),
                    name: e.relative.clone(),
                }),
                // The title's folder as a link (to another disk, say): what it holds is not read.
                EntryKind::Link | EntryKind::Special => return Found::Unread,
                EntryKind::File => {}
            }
        }
    }
    match found.len() {
        0 => Found::None,
        1 => Found::One(found.remove(0)),
        _ => Found::Several,
    }
}

/// A video the library holds for the title.
#[derive(Debug, Clone)]
pub struct Held {
    pub root: String,
    pub below: String,
    pub name: String,
    pub size: i64,
    pub version: String,
    pub probed: Option<Probed>,
    pub season: Option<i32>,
    pub episodes: Vec<i32>,
}

/// A season's folder in a show's folder: `Season 01`, `Season 1`, `S01`, `Specials` for 0.
pub fn season_of_folder(name: &str) -> Option<i32> {
    let lower = name.trim().to_ascii_lowercase();
    if lower == "specials" {
        return Some(0);
    }
    let digits = lower
        .strip_prefix("season")
        .or_else(|| lower.strip_prefix('s'))?
        .trim();
    (!digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()))
        .then(|| digits.parse().ok())
        .flatten()
}

/// The videos of a title's folder (a show's: in its season folders too), each opened and probed,
/// a probe kept while the video's version stands. `None`: a folder or a file could not be read,
/// or a season's folder or a video is a link.
pub async fn held_files(folder: &Folder, show: bool, probes: &Probes) -> Option<Vec<Held>> {
    let mut places: Vec<(String, Option<i32>)> = vec![(folder.below.clone(), None)];
    let listed = |below: String| {
        let root = folder.root.clone();
        blocking(move || tree::list(Path::new(&root), &below, examine::ENTRIES))
    };
    let top = listed(folder.below.clone()).await.ok()?.ok()??;
    if show {
        for e in &top {
            let Some(season) = season_of_folder(&e.relative) else {
                continue;
            };
            match e.kind {
                EntryKind::Folder => places.push((join(&folder.below, &e.relative), Some(season))),
                EntryKind::Link | EntryKind::Special => return None,
                EntryKind::File => {}
            }
        }
    }
    let mut out = Vec::new();
    for (below, season) in places {
        let entries = if below == folder.below {
            top.clone()
        } else {
            listed(below.clone()).await.ok()?.ok()??
        };
        for e in entries {
            if examine::kind_of(&e.relative) != "video" {
                continue;
            }
            match e.kind {
                EntryKind::File => {}
                // A held video that is a link or no regular file: what the library holds is not
                // known.
                EntryKind::Link | EntryKind::Special => return None,
                EntryKind::Folder => continue,
            }
            let path = join(&below, &e.relative);
            let name = parse_library_name(&e.relative);
            let parsed = release::parse(&e.relative);
            let file_season = name.season.or(parsed.season).map(i32::from).or(season);
            let mut episodes: Vec<i32> = if name.episodes.is_empty() {
                parsed.episodes.iter().map(|n| i32::from(*n)).collect()
            } else {
                name.episodes.iter().map(|n| i32::from(*n)).collect()
            };
            episodes.sort_unstable();
            let (root, at) = (folder.root.clone(), path.clone());
            let file = blocking(move || tree::open(Path::new(&root), &at))
                .await
                .ok()?
                .ok()?;
            let meta = file.metadata().ok()?;
            let version = version(&meta);
            let full = Path::new(&folder.root).join(&path);
            let key = full.display().to_string();
            let probed = match probes.get(&key, &version) {
                Some(probed) => probed,
                None => {
                    let probe = examine::probe(&file, &full).await;
                    let probed = examine::summarize(&probe.ok()?)?;
                    probes.put(key, version.clone(), probed.clone());
                    probed
                }
            };
            out.push(Held {
                root: folder.root.clone(),
                below: path,
                name: e.relative.clone(),
                size: i64::try_from(meta.len()).unwrap_or(i64::MAX),
                version,
                probed: Some(probed),
                season: file_season,
                episodes,
            });
        }
    }
    Some(out)
}

/// A held video as the decision reads it: its library name, its size and its probe.
fn held_file(h: &Held, title: &Title, editions: &EditionList) -> HeldFile {
    HeldFile {
        name: h.name.clone(),
        parsed: parse_library_name(&h.name).to_release(),
        ctx: EvalContext {
            size_bytes: u64::try_from(h.size).ok().filter(|n| *n > 0),
            title_tags: title.wanted.tags.clone(),
            original_language: title.wanted.language.clone(),
            media: h.probed.as_ref().map(Probed::media),
            ..EvalContext::default()
        },
        edition: editions.read_file(&h.name),
    }
}

/// A file's name as the decision reads it: its own, with the quality, picture, sound and group of
/// the grab's release where it names no quality. A file that names no title is the release.
pub fn read_name(file: &FileRow, row: &ImportRow) -> (ParsedRelease, String) {
    let own = release::parse(file.name());
    let rel = release::parse(&row.release);
    if file.matched_by.as_deref() == Some("release") && own.year.is_none() && own.season.is_none() {
        return (rel, row.release.clone());
    }
    if own.quality().is_some() {
        return (own, file.name().to_string());
    }
    let mut p = own;
    p.resolution = p.resolution.or(rel.resolution);
    p.source = p.source.or(rel.source);
    p.video_codec = p.video_codec.or(rel.video_codec);
    p.bit_depth = p.bit_depth.or(rel.bit_depth);
    if p.hdr.is_empty() {
        p.hdr = rel.hdr.clone();
    }
    p.audio_codec = p.audio_codec.or(rel.audio_codec);
    p.audio_channels = p.audio_channels.or_else(|| rel.audio_channels.clone());
    p.atmos |= rel.atmos;
    p.service = p.service.or_else(|| rel.service.clone());
    p.proper |= rel.proper;
    p.repack |= rel.repack;
    p.group = p.group.or_else(|| rel.group.clone());
    if p.languages.is_empty() {
        p.languages = rel.languages.clone();
    }
    (p, format!("{} ({})", file.name(), row.release))
}

/// What the decision made of one file.
#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    /// Into an empty slot: `no_file`, `edition_not_held`.
    Place,
    /// A replacement, or a protected title: the file waits, with why.
    Wait(&'static str),
    /// Nothing is placed: not better than the library's.
    NotNeeded,
    /// Refused by the profile.
    Refused,
    /// The decision reads another title, episode or cut.
    Unmatched,
}

/// Decide one matched file against what the library holds.
pub async fn decide_file(
    file: &FileRow,
    row: &ImportRow,
    title: &Title,
    held: &[Held],
    policy: (&Policy, &str),
    lane: &Lane,
    editions: &EditionList,
) -> io::Result<(Verdict, Decided)> {
    let (policy, policy_hash) = policy;
    let mut wanted = title.wanted.clone();
    let mine: Vec<&Held> = if row.show() {
        let season = file.season.unwrap_or(0);
        wanted.episode = Some((season, file.episodes.first().copied().unwrap_or(0)));
        wanted.edition = None;
        held.iter()
            .filter(|h| {
                h.season == Some(season) && h.episodes.iter().any(|e| file.episodes.contains(e))
            })
            .collect()
    } else {
        wanted.episode = None;
        // The file competes only with the library's file of its own cut.
        wanted.edition = file.cut.clone();
        held.iter().collect()
    };
    let holding = if mine.is_empty() {
        Holding::Nothing
    } else {
        Holding::Files(mine.iter().map(|h| held_file(h, title, editions)).collect())
    };
    let (parsed, read) = read_name(file, row);
    // The match settled the title: the file is judged as the title's, by its ids, and its
    // episode and cut are checked again.
    let offer = Offer {
        name: file.name().to_string(),
        size: file.size_bytes.and_then(|n| u64::try_from(n).ok()),
        tmdb: wanted.tmdb,
        imdb: wanted.imdb,
        tvdb: wanted.tvdb,
        ..Offer::default()
    };
    let judge = Judge {
        wanted: &wanted,
        policy,
        policy_hash,
        lane,
        editions,
        holding: &holding,
    };
    let media = file.probed().map(|p| p.media());
    let c = decision::assess_file(&judge, &offer, parsed, media);
    let first = c.reasons.first();
    let (verdict, reason) = match (&c.outcome, first) {
        (Some(o), _) if c.accepted => (
            match o.code.as_str() {
                "no_file" | "edition_not_held" => Verdict::Place,
                _ => Verdict::Wait(UPGRADE_HELD),
            },
            o.clone(),
        ),
        (_, Some(r)) => (
            match (r.kind, r.code.as_str()) {
                (Kind::Identity, _) => Verdict::Unmatched,
                (Kind::Current, "protected") => Verdict::Wait(PROTECTED),
                (Kind::Current, _) => Verdict::NotNeeded,
                _ => Verdict::Refused,
            },
            r.clone(),
        ),
        _ => (
            Verdict::Unmatched,
            decision::Reason {
                kind: Kind::Identity,
                code: "ambiguous".to_string(),
                label: "Identity unconfirmed".to_string(),
                detail: None,
            },
        ),
    };
    // The current file a replacement names: of the same cut, or holding the episode.
    let replaced = if matches!(verdict, Verdict::Wait(UPGRADE_HELD)) {
        let cut = file.cut.as_deref();
        let same = mine
            .iter()
            .find(|h| row.show() || cut.is_none_or(|k| editions.read_file(&h.name).key == k));
        match same {
            Some(h) => {
                let (root, below) = (h.root.clone(), h.below.clone());
                let print = blocking(move || {
                    tree::open(Path::new(&root), &below).and_then(|f| sampled_print(&f))
                })
                .await??;
                Some(Replaced {
                    path: format!("{}/{}", h.root, h.below),
                    size: h.size,
                    version: h.version.clone(),
                    print,
                })
            }
            None => None,
        }
    } else {
        None
    };
    Ok((
        verdict,
        Decided {
            outcome: reason.code.clone(),
            label: reason.label.clone(),
            detail: reason.detail.clone(),
            accepted: c.accepted,
            score: c.score,
            quality: c.quality.clone(),
            lane: c.lane.clone(),
            name: read,
            parts: c
                .parts
                .iter()
                .map(|p| ScorePart {
                    label: p.label.clone(),
                    points: p.points,
                    counted: p.counted,
                })
                .collect(),
            reasons: c
                .reasons
                .iter()
                .map(|r| ReasonWords {
                    code: r.code.clone(),
                    label: r.label.clone(),
                    detail: r.detail.clone(),
                })
                .collect(),
            policy: c.basis.policy.clone(),
            held: c.basis.held.clone(),
            replaced,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use singularr_core::decision::Wanted;

    fn title(year: Option<i32>) -> Title {
        Title {
            wanted: Wanted {
                title: "Fixture Film".to_string(),
                year,
                tmdb: Some(4242),
                imdb: Some(42),
                ..Wanted::default()
            },
            ..Title::default()
        }
    }

    #[test]
    fn a_title_s_folder_is_told_by_its_id_else_its_name_and_year() {
        let t = title(Some(1999));
        assert!(is_title_folder("Fixture Film (1999) {tmdb-4242}", &t));
        assert!(is_title_folder("Fixture Film (1999) [tmdbid-4242]", &t));
        assert!(is_title_folder("Other Name (2001) {imdb-tt0000042}", &t));
        assert!(is_title_folder("Fixture Film (1999)", &t));
        // A tag that names another title wins over the name.
        assert!(!is_title_folder("Fixture Film (1999) {tmdb-1}", &t));
        assert!(!is_title_folder("Fixture Film (2000)", &t));
        assert!(!is_title_folder("Fixture Film", &t));
        assert_eq!(season_of_folder("Season 01"), Some(1));
        assert_eq!(season_of_folder("Season 1"), Some(1));
        assert_eq!(season_of_folder("S02"), Some(2));
        assert_eq!(season_of_folder("Specials"), Some(0));
        assert_eq!(season_of_folder("Extras"), None);
    }
}
