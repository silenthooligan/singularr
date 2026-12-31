//! The match: each video of a download to the title, its exact episodes and its cut. A movie's
//! feature is the longest video near the title's running time; a show's files are the episodes
//! of the grab's scope, every other one set aside so a neighboring episode is never placed. A
//! name that names no title is read through the grab's release name. What cannot be told is
//! left `unmatched`: it decides nothing.

use super::model::{FileRow, HAND, ImportRow};
use crate::catalog::reading::names;
use singularr_core::decision::{self, MatchedBy, Offer, Status, Wanted};
use singularr_core::edition::{EditionList, EditionRead, lengths};
use singularr_core::naming::parse_library_name;
use singularr_core::release::{self, MediaKind, ParsedRelease};

pub const NEEDS_MATCH: &str = "Needs a match";
pub const TOO_SHORT: &str = "Running time too short";
pub const NOT_REQUESTED: &str = "Not requested";

/// What the import is for, as the match reads it.
#[derive(Debug, Clone, Default)]
pub struct Title {
    /// The title and year, its ids, its namesakes, its language and its tags.
    pub wanted: Wanted,
    /// A movie's running time in minutes, as its record gives it.
    pub runtime: Option<i32>,
    /// The episodes the season's record lists, for a show.
    pub listed: Vec<i32>,
}

/// What the match made of the files.
#[derive(Debug)]
pub enum Matched {
    /// The files to import matched; every other one set aside with why.
    Files(Vec<FileRow>),
    /// A video could be what was grabbed, but which or as what cannot be told: why.
    Unmatched(&'static str, Vec<FileRow>),
}

/// The provider ids a library name carries: `{tmdb-603}`, `{imdb-tt0133093}`, `{tvdb-81189}`.
fn tagged(name: &str) -> (Option<i64>, Option<i64>, Option<i64>) {
    let n = parse_library_name(name);
    (
        n.tmdb.and_then(|v| i64::try_from(v).ok()),
        n.imdb
            .as_deref()
            .and_then(|i| i.trim_start_matches("tt").parse().ok()),
        n.tvdb.and_then(|v| i64::try_from(v).ok()),
    )
}

/// A name that names no title: no year, no quality, no season or episode.
fn obfuscated(p: &ParsedRelease) -> bool {
    p.year.is_none() && p.quality().is_none() && p.season.is_none() && p.episodes.is_empty()
}

/// A name as a release of one episode, for the title's identity alone: its first episode.
fn one_episode(mut p: ParsedRelease) -> ParsedRelease {
    p.episodes.truncate(1);
    if p.season.is_some() && !p.episodes.is_empty() {
        p.kind = MediaKind::Episode;
    }
    p
}

/// How a file's title was told.
struct Told {
    by: &'static str,
    /// The name the file is read by: its own, or the release's.
    parsed: ParsedRelease,
    release: bool,
}

/// The title of a file: by its own name, else (a name that names no title, or one that leaves
/// it open) by the grab's release name when that tells it and does not contradict the file.
fn told(
    file: &FileRow,
    row: &ImportRow,
    title: &Title,
    editions: &EditionList,
    episode: Option<(i32, i32)>,
) -> Result<Told, String> {
    let name = file.name();
    let own = release::parse(name);
    // The owner said which title the files of a folder are.
    if row.from_folder() {
        let hidden = obfuscated(&own);
        return Ok(Told {
            by: HAND,
            parsed: if hidden {
                release::parse(&row.release)
            } else {
                own
            },
            release: hidden,
        });
    }
    let (tmdb, imdb, tvdb) = tagged(name);
    let mut wanted = title.wanted.clone();
    wanted.episode = episode;
    // The cut is the match's own step: any cut is the title here.
    wanted.edition = None;
    let by = |i: &decision::Identity| match i.by {
        MatchedBy::Id => "id",
        MatchedBy::Name => "name",
    };
    let offer = Offer {
        name: name.to_string(),
        tmdb,
        imdb,
        tvdb,
        ..Offer::default()
    };
    let read = if episode.is_some() {
        one_episode(own.clone())
    } else {
        own.clone()
    };
    // An episode's name seldom carries its show's year: for a show, a year left open alone is
    // no doubt of the title.
    let settled = |i: &decision::Identity| {
        i.status == Status::Matched
            || (episode.is_some()
                && i.status == Status::Ambiguous
                && !i.reasons.is_empty()
                && i.reasons.iter().all(|r| r.code == "unconfirmed_year"))
    };
    let mine = decision::identify(&wanted, &offer, &read, editions, &[]);
    if settled(&mine) {
        return Ok(Told {
            by: by(&mine),
            parsed: own,
            release: false,
        });
    }
    let hidden = obfuscated(&own);
    let rel = release::parse(&row.release);
    // The release was taken for this title, by one of its names: a file that goes by the same
    // name is that title too.
    if let Some(name) = rel.title.as_ref().filter(|_| !hidden && !row.by_hand()) {
        let taken = Wanted {
            title: name.clone(),
            year: rel.year.map(i32::from),
            namesake_years: Vec::new(),
            known: None,
            ..wanted.clone()
        };
        if settled(&decision::identify(&taken, &offer, &read, editions, &[])) {
            return Ok(Told {
                by: "release",
                parsed: own,
                release: false,
            });
        }
    }
    if hidden || mine.status == Status::Ambiguous {
        let read = if episode.is_some() {
            one_episode(rel.clone())
        } else {
            rel.clone()
        };
        let theirs = decision::identify(
            &wanted,
            &Offer {
                name: row.release.clone(),
                ..Offer::default()
            },
            &read,
            editions,
            &[],
        );
        let same = hidden
            || decision::title_words(own.title.as_deref().unwrap_or(""))
                == decision::title_words(rel.title.as_deref().unwrap_or(""));
        if settled(&theirs) && same {
            return Ok(Told {
                by: "release",
                parsed: if hidden { rel } else { own },
                release: hidden,
            });
        }
    }
    Err(mine.label)
}

/// The match of an import the owner started, as a suggestion: each file keeps what its name says
/// it is, and waits for the owner.
pub fn suggested(matched: Matched) -> Vec<FileRow> {
    let (Matched::Files(mut files) | Matched::Unmatched(_, mut files)) = matched;
    for f in files.iter_mut().filter(|f| f.state == "matched") {
        f.state = "unmatched".to_string();
    }
    files
}

fn unmatch(f: &mut FileRow, why: &str) {
    f.state = "unmatched".to_string();
    f.reason = Some(why.to_string());
}

/// Why a movie's download is refused as too short, with both running times in minutes.
pub fn too_short(files: &[FileRow], runtime: Option<i32>) -> String {
    let longest = files
        .iter()
        .filter_map(|f| f.probed().and_then(|p| p.seconds))
        .fold(0.0, f64::max);
    match runtime {
        Some(minutes) => format!("{TOO_SHORT}: {:.0} of {minutes} minutes", longest / 60.0),
        None => TOO_SHORT.to_string(),
    }
}

/// Match the examined files of an import.
pub fn match_files(
    row: &ImportRow,
    files: Vec<FileRow>,
    title: &Title,
    editions: &EditionList,
) -> Matched {
    if row.show() {
        episodes(row, files, title, editions)
    } else {
        movie(row, files, title, editions)
    }
}

/// `cd1`, `part2`, `disc 1`: a part of one movie.
fn part_of(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    words.iter().enumerate().any(|(i, w)| {
        let numbered = |prefix: &str| {
            w.strip_prefix(prefix).is_some_and(|n| {
                !n.is_empty() && n.len() <= 2 && n.chars().all(|c| c.is_ascii_digit())
            })
        };
        let next_number = || {
            words
                .get(i + 1)
                .is_some_and(|n| n.len() <= 2 && n.chars().all(|c| c.is_ascii_digit()))
        };
        ["cd", "part", "pt", "disc", "disk"]
            .iter()
            .any(|p| numbered(p) || (*w == *p && next_number()))
    })
}

fn movie(
    row: &ImportRow,
    mut files: Vec<FileRow>,
    title: &Title,
    editions: &EditionList,
) -> Matched {
    let videos: Vec<usize> = (0..files.len())
        .filter(|i| files[*i].state == "examined")
        .collect();
    let seconds = |f: &FileRow| f.probed().and_then(|p| p.seconds).unwrap_or(0.0);
    // When the record gives an hour or more, the feature runs at least 0.7 of it.
    let minimum = title
        .runtime
        .filter(|m| *m >= 60)
        .map(|m| f64::from(m) * 60.0 * 0.7);
    let long: Vec<usize> = videos
        .iter()
        .copied()
        .filter(|i| minimum.is_none_or(|m| seconds(&files[*i]) >= m))
        .collect();
    if long.is_empty() {
        for i in videos {
            unmatch(&mut files[i], TOO_SHORT);
        }
        return Matched::Unmatched(TOO_SHORT, files);
    }
    for i in videos.iter().filter(|i| !long.contains(i)) {
        files[*i].skip(NOT_REQUESTED);
    }
    if long.len() > 1 && long.iter().any(|i| part_of(files[*i].name())) {
        for i in &long {
            unmatch(&mut files[*i], "Parts of one movie");
        }
        return Matched::Unmatched(NEEDS_MATCH, files);
    }
    // The title of each.
    let mut found: Vec<(usize, &'static str, EditionRead)> = Vec::new();
    for i in &long {
        match told(&files[*i], row, title, editions, None) {
            Ok(t) => {
                let cut = if t.release {
                    editions.read_release(&t.parsed)
                } else {
                    editions.read_file(files[*i].name())
                };
                // Neither name says it: the edition that runs as long, where they are listed.
                let runs = files[*i].probed().and_then(|p| p.seconds);
                let runs = runs.filter(|_| !cut.marked).map(|s| s as i64);
                let cut = lengths::read(editions, title.wanted.tmdb, runs).unwrap_or(cut);
                found.push((*i, t.by, cut));
            }
            Err(why) => unmatch(&mut files[*i], &why),
        }
    }
    if found.len() < long.len() {
        return Matched::Unmatched(NEEDS_MATCH, files);
    }
    // The cut: the grab's, else each file's own.
    let asked = Wanted {
        edition: row.edition.clone(),
        ..Wanted::default()
    }
    .cut(editions);
    let take: Vec<usize> = match &asked {
        Some(key) => {
            let of_cut: Vec<usize> = (0..found.len())
                .filter(|k| found[*k].2.key == *key)
                .collect();
            match of_cut.len() {
                1 => of_cut,
                0 => {
                    for (i, _, _) in &found {
                        unmatch(&mut files[*i], "Different edition");
                    }
                    return Matched::Unmatched(NEEDS_MATCH, files);
                }
                _ => {
                    for k in of_cut {
                        unmatch(&mut files[found[k].0], "Two files of one edition");
                    }
                    return Matched::Unmatched(NEEDS_MATCH, files);
                }
            }
        }
        None if found.len() == 1 => vec![0],
        None => {
            // Several features: one per cut, each naming its own.
            let mut keys: Vec<&str> = found.iter().map(|(_, _, c)| c.key.as_str()).collect();
            keys.sort_unstable();
            keys.dedup();
            if keys.len() != found.len() || found.iter().any(|(_, _, c)| !c.marked) {
                for (i, _, _) in &found {
                    unmatch(&mut files[*i], "Two feature-length files");
                }
                return Matched::Unmatched(NEEDS_MATCH, files);
            }
            (0..found.len()).collect()
        }
    };
    for (k, (i, by, cut)) in found.into_iter().enumerate() {
        let f = &mut files[i];
        if take.contains(&k) {
            f.state = "matched".to_string();
            f.reason = None;
            f.cut = Some(cut.key);
            f.cut_label = Some(cut.label);
            f.matched_by = Some(by.to_string());
        } else {
            f.skip(NOT_REQUESTED);
        }
    }
    Matched::Files(files)
}

fn episodes(
    row: &ImportRow,
    mut files: Vec<FileRow>,
    title: &Title,
    editions: &EditionList,
) -> Matched {
    let videos: Vec<usize> = (0..files.len())
        .filter(|i| files[*i].state == "examined")
        .collect();
    let single = videos.len() == 1;
    let scope_season = row.season.unwrap_or(0);
    let mut candidates: Vec<(usize, &'static str, i32, Vec<i32>)> = Vec::new();
    for i in videos {
        let (season, mut numbers) = if row.from_folder() {
            // Its folder may say the season: `Season 2/03 - Name.mkv`.
            let named = names::episode(&files[i].source);
            (named.season, named.numbers)
        } else {
            let own = release::parse(files[i].name());
            // A name that names no episode is read through the release, when it is the one video.
            let read = if own.season.is_none() && own.episodes.is_empty() && single {
                release::parse(&row.release)
            } else {
                own
            };
            let numbers = read.episodes.iter().map(|e| i32::from(*e)).collect();
            (read.season.map(i32::from), numbers)
        };
        let (Some(season), false) = (season, numbers.is_empty()) else {
            unmatch(&mut files[i], "Episode unconfirmed");
            continue;
        };
        numbers.sort_unstable();
        numbers.dedup();
        if numbers.windows(2).any(|w| w[1] != w[0] + 1) {
            unmatch(&mut files[i], "Episodes not in sequence");
            continue;
        }
        let asked = |n: &i32| season == scope_season && row.episodes.contains(n);
        if !numbers.iter().any(asked) {
            files[i].skip(NOT_REQUESTED);
            continue;
        }
        if !numbers.iter().all(asked) {
            unmatch(&mut files[i], "Includes other episodes");
            continue;
        }
        match told(&files[i], row, title, editions, Some((season, numbers[0]))) {
            Ok(t) => {
                if let Some(n) = numbers.iter().find(|n| !title.listed.contains(n)) {
                    unmatch(&mut files[i], &format!("Episode {n} not listed"));
                    continue;
                }
                candidates.push((i, t.by, season, numbers));
            }
            Err(why) => unmatch(&mut files[i], &why),
        }
    }
    // Two files for one episode: neither is taken.
    let mut doubled: Vec<usize> = Vec::new();
    for (a, (_, _, _, ea)) in candidates.iter().enumerate() {
        for (b, (_, _, _, eb)) in candidates.iter().enumerate() {
            if a != b && ea.iter().any(|e| eb.contains(e)) {
                doubled.push(a);
            }
        }
    }
    let mut taken = 0;
    for (k, (i, by, season, numbers)) in candidates.into_iter().enumerate() {
        let f = &mut files[i];
        if doubled.contains(&k) {
            unmatch(f, "Two files for one episode");
            continue;
        }
        f.state = "matched".to_string();
        f.reason = None;
        f.season = Some(season);
        f.episodes = numbers;
        f.matched_by = Some(by.to_string());
        taken += 1;
    }
    // One file of several that cannot be told waits for nobody: the others come in, and its
    // episode stays missing.
    if row.episodes.len() > 1 && taken > 0 {
        for f in files.iter_mut().filter(|f| f.state == "unmatched") {
            f.state = "skipped".to_string();
        }
    }
    if files.iter().any(|f| f.state == "unmatched") || taken == 0 {
        return Matched::Unmatched(NEEDS_MATCH, files);
    }
    Matched::Files(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_of_one_movie_are_told_by_their_names() {
        for name in [
            "Film.2020.CD1.mkv",
            "Film 2020 part2.mkv",
            "Film.2020.Disc.1.mkv",
            "film-pt1.mkv",
        ] {
            assert!(part_of(name), "{name}");
        }
        for name in [
            "Film.2020.1080p.WEB-DL-GRP.mkv",
            "Particle.Fever.2013.mkv",
            "Discovery.2020.mkv",
        ] {
            assert!(!part_of(name), "{name}");
        }
    }
}
