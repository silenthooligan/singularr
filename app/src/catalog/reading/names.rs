//! What the names of a library's folders and files say: which title, which episode, which edition.
use chrono::NaiveDate;
use regex::Regex;
use singularr_core::naming::parse_library_name;
use singularr_core::release;
use std::sync::LazyLock;

/// An id in brackets, as Radarr, Sonarr, Jellyfin and Emby write it: `{tmdb-603}`, `[tmdbid=603]`,
/// `[imdbid-tt0133093]`, `(tt0133093)`.
static IDS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)[\[{(]\s*(?:(tmdb|tvdb|imdb)(?:id)?\s*[-=:]\s*)?(tt\d{5,12}|\d{1,12})\s*[\]})]",
    )
    .unwrap()
});
static SEASON: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:(?:season|series|staffel|saison|temporada|stagione)[ ._-]*(\d{1,4})\b.*|s(\d{1,2})|(specials?))$")
        .unwrap()
});
/// A part of a set: a folder that says nothing of its own.
static PART: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:disc|disk|cd|dvd|part|pt|vol|volume)[ ._-]*\d{1,2}$").unwrap()
});
/// An episode numbered within its season's folder: `03 - Name`, `Episode 3`, `E03`.
static NUMBERED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(?:episode|ep|e)?[ ._-]*(\d{1,3})(?:[ ._-]|$)").unwrap());
static CROSSED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[ ._\-\[(])(\d{1,2})x(\d{2,3})(?:[ ._\-\])]|$)").unwrap()
});

/// What a name says of its title.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Says {
    pub tmdb: Option<i64>,
    pub tvdb: Option<i64>,
    pub imdb: Option<String>,
    pub title: Option<String>,
    pub year: Option<i32>,
}

impl Says {
    pub fn id(&self) -> bool {
        self.tmdb.is_some() || self.tvdb.is_some() || self.imdb.is_some()
    }

    /// Enough to know a movie by: an id, or a name with a year.
    pub fn movie(&self) -> bool {
        self.id() || (self.title.is_some() && self.year.is_some())
    }
}

/// The season, the episodes or the air date in a file's name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Episode {
    pub season: Option<i32>,
    pub numbers: Vec<i32>,
    pub aired: Option<NaiveDate>,
}

fn plausible(year: u16) -> Option<i32> {
    (1880..=2100).contains(&year).then_some(i32::from(year))
}

/// A folder's or a file's name without its extension.
pub fn says(name: &str) -> Says {
    let mut out = Says::default();
    for id in IDS.captures_iter(name) {
        let value = &id[2];
        match id
            .get(1)
            .map(|p| p.as_str().to_ascii_lowercase())
            .as_deref()
        {
            Some("tmdb") => out.tmdb = value.parse().ok().filter(|n| *n > 0),
            Some("tvdb") => out.tvdb = value.parse().ok().filter(|n| *n > 0),
            Some("imdb") | None if value.to_ascii_lowercase().starts_with("tt") => {
                out.imdb = Some(value.to_ascii_lowercase());
            }
            _ => {}
        }
    }
    let library = parse_library_name(name);
    if let (Some(title), Some(year)) = (library.title, library.year.and_then(plausible)) {
        out.title = Some(title);
        out.year = Some(year);
        return out;
    }
    let release = release::parse(name);
    out.title = release.title.filter(|t| !t.trim().is_empty());
    out.year = release.year.and_then(plausible);
    out
}

/// The same for a show, whose folder seldom has more than its name.
pub fn says_show(name: &str) -> Says {
    let mut out = says(name);
    if out.title.is_none() || (out.year.is_none() && !episodic(name)) {
        let bare = name.split(['[', '{']).next().unwrap_or(name).trim();
        out.title = Some(bare)
            .filter(|t| !t.is_empty())
            .map(str::to_string)
            .or(out.title);
    }
    out
}

/// The season a folder holds: `Season 2`, `S02`, `Specials`.
fn season(folder: &str) -> Option<i32> {
    let found = SEASON.captures(folder.trim())?;
    match (found.get(1).or(found.get(2)), found.get(3)) {
        (Some(n), _) => n.as_str().parse().ok(),
        (None, Some(_)) => Some(0),
        _ => None,
    }
}

/// The name of a release of an episode or a season.
pub fn episodic(folder: &str) -> bool {
    let release = release::parse(folder);
    release.season.is_some() || !release.episodes.is_empty() || release.air_date.is_some()
}

pub fn stem(file: &str) -> &str {
    file.rsplit_once('.').map_or(file, |(stem, _)| stem)
}

/// The folder that names the title of the file at `relative` below the library's folder, or the
/// file itself when no folder does.
pub fn unit(relative: &str, movies: bool) -> String {
    let parts: Vec<&str> = relative.split('/').collect();
    let (file, folders) = match parts.split_last() {
        Some((file, folders)) if !folders.is_empty() => (*file, folders),
        _ => return relative.to_string(),
    };
    if movies {
        // The nearest folder that names a movie. In a folder of several without one, each file
        // names its own.
        for (i, folder) in folders.iter().enumerate().rev() {
            if !PART.is_match(folder) && says(folder).movie() {
                return folders[..=i].join("/");
            }
        }
        return if says(stem(file)).movie() {
            relative.to_string()
        } else {
            folders[0].to_string()
        };
    }
    let mut at = folders.len() - 1;
    while at > 0
        && (season(folders[at]).is_some() || PART.is_match(folders[at]) || episodic(folders[at]))
    {
        at -= 1;
    }
    folders[..=at].join("/")
}

/// Which episodes the file at `relative` holds.
pub fn episode(relative: &str) -> Episode {
    let (folder, file) = relative.rsplit_once('/').unwrap_or(("", relative));
    let name = stem(file);
    let numbers = |list: &[u16]| list.iter().map(|n| i32::from(*n)).collect::<Vec<_>>();
    let (library, release) = (parse_library_name(name), release::parse(name));
    let found = if release.episodes.len() > library.episodes.len() {
        (release.season, numbers(&release.episodes))
    } else {
        (library.season, numbers(&library.episodes))
    };
    if let (Some(season), numbers) = &found
        && !numbers.is_empty()
    {
        return Episode {
            season: Some(i32::from(*season)),
            numbers: numbers.clone(),
            aired: None,
        };
    }
    if let Some(aired) = release.air_date.as_deref().and_then(|d| d.parse().ok()) {
        return Episode {
            aired: Some(aired),
            ..Episode::default()
        };
    }
    if let Some(found) = CROSSED.captures(name)
        && let (Ok(season), Ok(number)) = (found[1].parse(), found[2].parse())
    {
        return Episode {
            season: Some(season),
            numbers: vec![number],
            aired: None,
        };
    }
    // A bare number counts within a season's folder.
    let within = folder.rsplit('/').find_map(season);
    match (within, NUMBERED.captures(name)) {
        (Some(season), Some(found)) => Episode {
            season: Some(season),
            numbers: found[1].parse().into_iter().collect(),
            aired: None,
        },
        _ => Episode::default(),
    }
}

/// The edition a file's name gives, else its folder's: `{edition-Extended}`.
pub fn edition(relative: &str) -> Option<String> {
    relative
        .rsplit('/')
        .take(2)
        .find_map(|name| parse_library_name(name).edition)
        .map(|e| e.trim().to_string())
        .filter(|e| !e.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_says_its_title_and_its_ids() {
        let says = |name| {
            let s = says(name);
            (s.tmdb, s.tvdb, s.imdb, s.title, s.year)
        };
        let title = |t: &str| Some(t.to_string());
        assert_eq!(
            says("Orbit (2019) {tmdb-603}"),
            (Some(603), None, None, title("Orbit"), Some(2019))
        );
        assert_eq!(
            says("Orbit (2019) [tmdbid=603] [imdbid-tt0133093]"),
            (
                Some(603),
                None,
                title("tt0133093"),
                title("Orbit"),
                Some(2019)
            )
        );
        assert_eq!(says("Harbor Lights (2010) {tvdb-121361}").1, Some(121_361));
        assert_eq!(says("Orbit (tt0133093)").2, title("tt0133093"));
        // A year in brackets is no id.
        assert_eq!(says("Orbit (2019)").0, None);
        let release = says("Orbit.2019.1080p.WEB-DL.x264-GRP");
        assert_eq!((release.3, release.4), (title("Orbit"), Some(2019)));
        assert_eq!(says("Movies").4, None);
    }

    #[test]
    fn a_show_goes_by_its_folder_alone() {
        assert_eq!(
            says_show("Harbor Lights").title.as_deref(),
            Some("Harbor Lights")
        );
        let dated = says_show("Harbor Lights (2010)");
        assert_eq!(
            (dated.title.as_deref(), dated.year),
            (Some("Harbor Lights"), Some(2010))
        );
        let ids = says_show("Harbor Lights [tvdbid-121361]");
        assert_eq!(
            (ids.title.as_deref(), ids.tvdb),
            (Some("Harbor Lights"), Some(121_361))
        );
    }

    #[test]
    fn the_folder_that_names_a_movie() {
        for (relative, unit_is) in [
            ("Orbit (2019)/Orbit.mkv", "Orbit (2019)"),
            ("Orbit (2019)/CD1/orbit.avi", "Orbit (2019)"),
            ("Orbit (2019)/Extended/orbit.mkv", "Orbit (2019)"),
            (
                "Favorites/Orbit.2019.1080p.WEB-DL-GRP/orbit.mkv",
                "Favorites/Orbit.2019.1080p.WEB-DL-GRP",
            ),
            ("Favorites/Orbit (2019).mkv", "Favorites/Orbit (2019).mkv"),
            ("Orbit (2019).mkv", "Orbit (2019).mkv"),
            ("Unsorted/a.mkv", "Unsorted"),
        ] {
            assert_eq!(unit(relative, true), unit_is, "{relative}");
        }
    }

    #[test]
    fn the_folder_that_names_a_show() {
        for (relative, unit_is) in [
            ("Harbor Lights/Season 01/a.mkv", "Harbor Lights"),
            (
                "Harbor Lights (2010)/Specials/a.mkv",
                "Harbor Lights (2010)",
            ),
            (
                "Harbor Lights/Season 1/Harbor.Lights.S01E02.1080p.WEB-GRP/a.mkv",
                "Harbor Lights",
            ),
            ("Kids/Harbor Lights/S02/a.mkv", "Kids/Harbor Lights"),
            ("Harbor Lights/a.mkv", "Harbor Lights"),
            (
                "Harbor.Lights.S01.1080p.WEB-GRP/a.mkv",
                "Harbor.Lights.S01.1080p.WEB-GRP",
            ),
        ] {
            assert_eq!(unit(relative, false), unit_is, "{relative}");
        }
    }

    #[test]
    fn a_file_says_its_episodes() {
        for (relative, season, numbers) in [
            (
                "Harbor Lights/Season 01/Harbor Lights - S01E02 - Two.mkv",
                1,
                vec![2],
            ),
            (
                "Harbor Lights/Season 01/Harbor Lights - S01E02-E03 - Two.mkv",
                1,
                vec![2, 3],
            ),
            (
                "Harbor Lights/Harbor.Lights.S01E02E03.1080p.WEB-GRP.mkv",
                1,
                vec![2, 3],
            ),
            (
                "Harbor Lights/Specials/Harbor Lights - S00E01.mkv",
                0,
                vec![1],
            ),
            ("Harbor Lights/Season 2/03 - Three.mkv", 2, vec![3]),
            ("Harbor Lights/Season 2/Episode 4.mkv", 2, vec![4]),
            ("Harbor Lights/Harbor Lights 2x05.mkv", 2, vec![5]),
        ] {
            let found = episode(relative);
            assert_eq!(
                (found.season, found.numbers),
                (Some(season), numbers),
                "{relative}"
            );
        }
        assert_eq!(
            episode("Harbor Nightly/Harbor.Nightly.2026.12.21.1080p.WEB-GRP.mkv").aired,
            NaiveDate::from_ymd_opt(2026, 12, 21)
        );
        assert_eq!(episode("Harbor Lights/03 - Three.mkv"), Episode::default());
        assert_eq!(
            episode("Harbor Lights/Behind it all.mkv"),
            Episode::default()
        );
    }

    #[test]
    fn an_edition_is_the_one_in_braces() {
        assert_eq!(
            edition("Orbit (2019)/Orbit (2019) {edition-Extended}.mkv").as_deref(),
            Some("Extended")
        );
        assert_eq!(
            edition("Orbit (2019) {edition-IMAX}/orbit.mkv").as_deref(),
            Some("IMAX")
        );
        assert_eq!(edition("Orbit (2019)/orbit extended.mkv"), None);
    }
}
