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
use singularr_core::decision::{
    self, HeldFile, Holding, Judge, Kind, Offer, cuts_named, title_words,
};
use singularr_core::edition::EditionList;
use singularr_core::naming::parse_library_name;
use singularr_core::policy::{EvalContext, Lane, Policy};
use singularr_core::release::{self, MediaKind, ParsedRelease, Source};
use singularr_platform::placement::sampled_print;
use singularr_platform::storage::tree::{self, Entry, EntryKind, Link};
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

    /// What a held video's probe read, kept while the video's version stands. `None`: it cannot be
    /// probed.
    pub(super) async fn read(
        &self,
        file: &std::fs::File,
        full: &Path,
        version: &str,
    ) -> Option<Probed> {
        let key = full.display().to_string();
        if let Some(probed) = self.get(&key, version) {
            return Some(probed);
        }
        let probed = examine::summarize(&examine::probe(file, full).await.ok()?)?;
        self.put(key, version.to_string(), probed.clone());
        Some(probed)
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

pub(super) fn join(a: &str, b: &str) -> String {
    if a.is_empty() {
        b.to_string()
    } else {
        format!("{a}/{b}")
    }
}

pub(super) async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> io::Result<T> {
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
    let read = blocking(move || tree::held::list(Path::new(&r), &b, FOLDERS))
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

/// The season and the episodes a held video's own name gives.
pub(super) fn slot_of(file: &str) -> (Option<i32>, Vec<i32>) {
    let name = parse_library_name(file);
    let parsed = release::parse(file);
    let numbers = if name.episodes.is_empty() {
        &parsed.episodes
    } else {
        &name.episodes
    };
    let mut episodes: Vec<i32> = numbers.iter().map(|n| i32::from(*n)).collect();
    episodes.sort_unstable();
    (name.season.or(parsed.season).map(i32::from), episodes)
}

/// Whether a folder's name carries a provider's id.
pub(super) fn tagged(name: &str) -> bool {
    IDS.is_match(name)
}

/// The videos of a title's folder (a show's: in its season folders too), each opened and probed,
/// a probe kept while the video's version stands. `None`: a folder or a file could not be read,
/// or a season's folder or a video is a link.
pub async fn held_files(folder: &Folder, show: bool, probes: &Probes) -> Option<Vec<Held>> {
    let mut places: Vec<(String, Option<i32>)> = vec![(folder.below.clone(), None)];
    let listed = |below: String| {
        let root = folder.root.clone();
        blocking(move || tree::held::list(Path::new(&root), &below, examine::ENTRIES))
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
                // A link whose file is gone holds nothing: an import takes its place.
                EntryKind::Link if e.link == Some(Link::Gone) => continue,
                // Any other link that leads to no file, or no regular file: what the library
                // holds is not known.
                EntryKind::Link | EntryKind::Special => return None,
                EntryKind::Folder => continue,
            }
            let path = join(&below, &e.relative);
            let (named, episodes) = slot_of(&e.relative);
            let (root, at) = (folder.root.clone(), path.clone());
            let file = blocking(move || tree::held::open(Path::new(&root), &at))
                .await
                .ok()?
                .ok()?;
            let meta = file.metadata().ok()?;
            let version = version(&meta);
            let full = Path::new(&folder.root).join(&path);
            let probed = probes.read(&file, &full, &version).await?;
            out.push(Held {
                root: folder.root.clone(),
                below: path,
                name: e.relative.clone(),
                size: i64::try_from(meta.len()).unwrap_or(i64::MAX),
                version,
                probed: Some(probed),
                season: named.or(season),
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
/// the grab's release where it names no quality. A file that names no title is the release. One the
/// owner imports is completed by what it shows ([`complete`]).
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
    let shown = file.probed().and_then(|p| p.media().resolution);
    p.resolution = p
        .resolution
        .or(shown.filter(|_| row.from_folder()))
        .or(rel.resolution);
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
    if row.by_hand() {
        complete(&mut p, file, row);
    }
    (p, format!("{} ({})", file.name(), row.release))
}

/// What the names of the owner's own files leave out. The picture's size is the file's own. Where
/// it came from, the owner said, or a folder it lies in is named for it; what nothing says is
/// television, as Radarr and Sonarr have it.
fn complete(p: &mut ParsedRelease, file: &FileRow, row: &ImportRow) {
    p.resolution = p
        .resolution
        .or_else(|| file.probed().and_then(|p| p.media().resolution));
    p.source = p
        .source
        .or(match row.origin.as_deref() {
            Some("bluray") => Some(Source::BluRay),
            Some("dvd") => Some(Source::Dvd),
            Some("web") => Some(Source::WebDl),
            Some("tv") => Some(Source::Tv),
            _ => None,
        })
        .or_else(|| {
            let mut folders = file.source.rsplit('/').skip(1).take(3);
            folders.find_map(|name| {
                release::parse(name)
                    .source
                    .filter(|s| !s.is_prerelease() && *s != Source::Disc)
            })
        })
        .or(Some(Source::Tv));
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

/// What the name says of the title, its episodes and its cut, set to what the match settled: a
/// file the owner matched by hand is what the owner says, whatever its name; a file of several
/// episodes the match took is judged as its first, for the title's identity alone.
fn settled(
    mut p: ParsedRelease,
    file: &FileRow,
    row: &ImportRow,
    editions: &EditionList,
) -> ParsedRelease {
    let number = |n: i32| u16::try_from(n).ok();
    if !file.by_hand() {
        let named: Vec<i32> = p.episodes.iter().map(|e| i32::from(*e)).collect();
        if row.show() && file.episodes.len() > 1 && named == file.episodes {
            p.episodes.truncate(1);
        }
        return p;
    }
    p.title = Some(row.title.clone());
    p.year = row.year.and_then(number);
    if row.show() {
        p.kind = MediaKind::Episode;
        p.season = file.season.and_then(number);
        p.episodes = file
            .episodes
            .first()
            .and_then(|n| number(*n))
            .into_iter()
            .collect();
        return p;
    }
    p.kind = MediaKind::Movie;
    p.season = None;
    p.episodes.clear();
    let read = editions.read_release(&p);
    if file.cut.as_deref() != Some(read.key.as_str()) || cuts_named(editions, &read).len() > 1 {
        let default = &editions.default_edition().key;
        p.editions = file
            .cut_label
            .clone()
            .filter(|_| file.cut.as_ref() != Some(default))
            .into_iter()
            .collect();
    }
    p
}

fn names_season(name: &str, season: i32) -> bool {
    static SEASON: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)(?:s([0-9]{1,4})e|(?:^|[^a-z0-9])([0-9]{1,2})x)[0-9]").unwrap()
    });
    SEASON.captures_iter(name).any(|m| {
        m.get(1)
            .or_else(|| m.get(2))
            .and_then(|n| n.as_str().parse().ok())
            == Some(season)
    })
}

/// A conservative span, used only to hold a placement. Neither parser's
/// first episode alone rules out a second copy elsewhere in this range.
fn episode_range(name: &str) -> Option<std::ops::RangeInclusive<i32>> {
    // Both parsers may stop at the first full marker in S01E02-S01E03.
    // Count E markers even with a version suffix. Only NxNN needs a
    // left boundary and a short season, to avoid dimensions like 1280x720.
    static MARKER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)e[0-9]+|(?:^|[^a-z0-9])[0-9]{1,2}x[0-9]{2,3}").unwrap());
    // The second number of a range can omit the marker entirely.
    static RANGE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(?:v[0-9]+)?[ ._]*(?:[\p{Pd}+&~,]|to)[ ._]*([0-9][a-z0-9]*)").unwrap()
    });
    static RESOLUTION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(?:[0-9]{3,4}x[0-9]{3,4}|(?:480|576|720|1080|2160|4320)[pi])$").unwrap()
    });
    // In 1x09-1x10 the second 1 is the season. Read the episode here
    // too since "to1x10" has no separator for the outer scanner.
    static NUMBERED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^[0-9]{1,2}x([0-9]{2,3})").unwrap());
    let mut numbers = Vec::new();
    for marker in MARKER.find_iter(name) {
        let first = marker.as_str().rsplit(['e', 'E', 'x', 'X']).next()?;
        numbers.push(first.parse::<i32>().unwrap_or(i32::MAX));
        let mut rest = &name[marker.end()..];
        while let Some(m) = RANGE.captures(rest) {
            if RESOLUTION.is_match(&m[1]) {
                break;
            }
            let next = if let Some(token) = NUMBERED.captures(&m[1]) {
                token[1].parse()
            } else {
                m[1].split(|c: char| !c.is_ascii_digit()).next()?.parse()
            };
            numbers.push(next.unwrap_or(i32::MAX));
            rest = &rest[m.get(0)?.end()..];
        }
    }
    if numbers.len() < 2 {
        return None;
    }
    Some(*numbers.iter().min()?..=*numbers.iter().max()?)
}

/// A more permissive parser must not turn an episode range into one
/// episode. Multiple edition markers cannot prove one cut either.
pub(super) fn unambiguous_name(name: &str, file: &FileRow, row: &ImportRow) -> bool {
    if !row.show() {
        let lower = name.to_ascii_lowercase();
        return lower.matches("{edition-").count() <= 1
            && (!lower.contains("{edition-") || parse_library_name(name).edition.is_some());
    }
    if episode_range(name).is_some() {
        return false;
    }
    let a = parse_library_name(name);
    let b = release::parse(name);
    let single = |episodes: &[u16]| {
        episodes.is_empty() || (episodes.len() == 1 && file.episodes == [i32::from(episodes[0])])
    };
    single(&a.episodes)
        && single(&b.episodes)
        && [a.season, b.season]
            .into_iter()
            .flatten()
            .all(|n| Some(i32::from(n)) == file.season)
}

fn replacement<'a>(
    mine: &[&'a Held],
    row: &ImportRow,
    file: &FileRow,
    title: &Title,
    editions: &EditionList,
) -> Option<&'a Held> {
    let candidate = if row.show() {
        let [only] = mine else {
            return None;
        };
        if file.episodes.len() != 1
            || only.episodes != file.episodes
            || only.season != file.season
            || file.season != row.season
            || !row.episodes.contains(&file.episodes[0])
        {
            return None;
        }
        *only
    } else {
        let cut = file.cut.as_deref()?;
        let incoming = if file.matched_by.as_deref() == Some("release") {
            editions.read_release(&release::parse(&row.release))
        } else {
            editions.read_file(file.name())
        };
        if cut.starts_with("other:")
            || (!file.by_hand() && (incoming.key != cut || !incoming.also.is_empty()))
        {
            return None;
        }
        // A release fallback supplies missing evidence only. An obfuscated
        // filename can still explicitly identify a different cut.
        let own = editions.read_file(file.name());
        let release = editions.read_release(&release::parse(&row.release));
        if !file.by_hand()
            && [own, release]
                .iter()
                .any(|read| !read.also.is_empty() || (read.marked && read.key != cut))
        {
            return None;
        }
        let mut same = mine.iter().copied().filter(|h| {
            let read = editions.read_file(&h.name);
            read.key == cut || read.also.iter().any(|key| key == cut)
        });
        let one = same.next()?;
        if same.next().is_some() || !editions.read_file(&one.name).also.is_empty() {
            return None;
        }
        one
    };
    if !unambiguous_name(&candidate.name, file, row)
        || (!file.by_hand()
            && (!unambiguous_name(file.name(), file, row)
                || (!row.show() && !unambiguous_name(&row.release, file, row))))
    {
        return None;
    }
    // A directory match alone cannot authorize moving a file for another title.
    let parsed = release::parse(&candidate.name);
    if !parsed
        .title
        .as_deref()
        .is_some_and(|s| title_words(s) == title_words(&title.wanted.title))
        || parsed
            .year
            .is_some_and(|y| Some(i32::from(y)) != title.wanted.year)
        || (!row.show() && parsed.year.is_none() && !IDS.is_match(&candidate.name))
    {
        return None;
    }
    if ![
        candidate.below.as_str(),
        file.relative.as_str(),
        row.release.as_str(),
    ]
    .iter()
    .all(|s| consistent_ids(s, title))
    {
        return None;
    }
    Some(candidate)
}

pub(super) fn consistent_ids(name: &str, title: &Title) -> bool {
    for c in IDS.captures_iter(name) {
        let Ok(value) = c[2].trim_start_matches("tt").parse::<i64>() else {
            return false;
        };
        let ours = match c[1].to_ascii_lowercase().as_str() {
            "tmdb" => title.wanted.tmdb,
            "tvdb" => title.wanted.tvdb,
            _ => title.wanted.imdb,
        };
        if ours != Some(value) {
            return false;
        }
    }
    true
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
        // A parser may return only the first episode or none at all. Check
        // the whole span before either normal placement or replacement.
        if held.iter().any(|h| {
            episode_range(&h.name)
                .is_some_and(|span| file.episodes.iter().any(|e| span.contains(e)))
                && (h.season.is_none_or(|s| s == season) || names_season(&h.name, season))
        }) {
            return Err(io::Error::other(UNKNOWN));
        }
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
    let vacant = if row.show() {
        mine.is_empty()
    } else {
        !mine.iter().any(|h| {
            let read = editions.read_file(&h.name);
            file.cut
                .as_ref()
                .is_none_or(|cut| read.key == *cut || read.also.contains(cut))
        })
    };
    let holding = if mine.is_empty() {
        Holding::Nothing
    } else {
        Holding::Files(mine.iter().map(|h| held_file(h, title, editions)).collect())
    };
    let (parsed, read) = read_name(file, row);
    let parsed = settled(parsed, file, row, editions);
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
        // A pass may suggest an upgrade with incomplete evidence. Only expose a
        // replacement target when exactly one unambiguous file is eligible.
        let same = replacement(&mine, row, file, title, editions);
        match same {
            Some(h) => {
                let (root, below) = (h.root.clone(), h.below.clone());
                let print = blocking(move || {
                    tree::held::open(Path::new(&root), &below).and_then(|f| sampled_print(&f))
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
            vacant,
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
    fn dimensions_after_the_episode_are_not_ranges() {
        for name in [
            "1x09-1x10",
            "1x09-1x10v2",
            "S01E09-10",
            "1x09 to1x10",
            "S01E09 to1x10",
        ] {
            assert_eq!(super::episode_range(name), Some(9..=10), "{name}");
        }
        let span = super::episode_range("S01E01-S01E03").unwrap();
        assert!(span.contains(&2) && span.contains(&3) && !span.contains(&4));
        for name in ["S01E02-1080p", "S01E02 - 1280x720", "1x02-720P"] {
            assert!(super::episode_range(name).is_none(), "{name}");
        }
        for name in ["S01E02-03v2", "S01E02-03-1080p", "1x02-03", "S01E02-E03"] {
            assert!(super::episode_range(name).is_some(), "{name}");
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
