//! Native import, part 3: what the import reads of Plex for a placed file, and the one write it
//! may send.
//!
//! The read-back looks for the placed file's part under the expected item. A movie: the
//! section's items with the title's TMDB guid, then each one's record with its media, parts and
//! edition title (`/library/metadata/{id}`). An episode: the section's shows with the show's
//! TMDB guid and the section's episodes, read once for all the files of a step
//! ([`Plex::episodes`]), then the record of the episode that lists the file, as `holds_episode`
//! reads one. A part is the placed file's when its file name and size are. A part with them
//! under another item is another title (or another episode). The record is read with the files'
//! availability: the part counts only when Plex says it exists and is accessible; one Plex cannot
//! open waits with its words, and one without both flags decides nothing. A listing that is
//! incomplete, or Plex not answering, is an error: it decides nothing.
//!
//! The scan (`scan`) is the section's refresh of one folder,
//! `GET /library/sections/{id}/refresh?path=<folder>`, or of the whole section,
//! `GET /library/sections/{id}/refresh`, for a destination that names no Plex folder: the only
//! forms the allowlist admits while the integration's `scan` is `act`. Before it is sent, the
//! sections are read live: the section must be this server's and the folder clean and inside
//! one of its locations, else nothing is sent.

use super::*;
use singularr_sdk::manifest::Action;
use std::collections::HashSet;

/// The one act of the adapter: a section's refresh of one folder.
pub const SCAN: &str = "scan";

/// The acts the manifest declares.
pub const ACTIONS: &[Action] = &[Action {
    id: SCAN,
    label: "Scan a library folder",
}];

/// Plex's type of an episode in a section's listing.
pub const TYPE_EPISODE: u32 = 4;

/// A scan of a section that is not this server's.
pub const NOT_THIS_SECTION: &str = "Library not on this server";
/// A scan of a folder no location of the section holds, or one that is not a clean absolute
/// path.
pub const OUTSIDE: &str = "Folder outside the server's library";

/// A placed file as the read-back looks for it: its name and size.
#[derive(Debug, Clone, Copy)]
pub struct PlacedFile<'a> {
    pub name: &'a str,
    pub size: i64,
}

/// What Plex shows of a placed file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Shown {
    /// The expected item lists it: the item, the part and the item's edition title.
    Held {
        item: String,
        part: String,
        edition: Option<String>,
    },
    /// Another item lists it: another title, or another episode.
    Other,
    /// The expected item lists it, but Plex says the file does not exist or is not accessible.
    Unopened,
    /// No item of the section lists it.
    Absent,
}

/// Why a scan was not sent, or failed.
#[derive(Debug)]
pub enum NotScanned {
    /// Refused before anything was sent: the words say why.
    Refused(&'static str),
    /// The read of the sections or the refresh failed.
    Failed(EngineError),
}

/// A folder Plex may be asked to scan: absolute, `/` between its parts, no part empty, `.` or
/// `..`, no backslash, no control character, and no part that percent-decodes to `.` or `..` or
/// holds an encoded slash or backslash. A `%` is otherwise a name's own (`100% Wolf`): the
/// folder goes to Plex encoded, so it reaches Plex as written.
pub fn clean_folder(folder: &str) -> bool {
    folder.len() > 1
        && folder.starts_with('/')
        && !folder.chars().any(|c| c.is_control() || c == '\\')
        && folder[1..].split('/').all(|p| {
            let decoded = percent_decoded(p);
            !p.is_empty()
                && !matches!(decoded.as_str(), "." | "..")
                && !decoded.contains(['/', '\\'])
        })
}

/// A part with each `%` and two hex digits read as the byte they encode; any other `%` stays.
fn percent_decoded(part: &str) -> String {
    let bytes = part.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| char::from(b).to_digit(16);
        if bytes[i] == b'%'
            && let (Some(hi), Some(lo)) = (
                bytes.get(i + 1).copied().and_then(hex),
                bytes.get(i + 2).copied().and_then(hex),
            )
        {
            out.push((hi * 16 + lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Whether `folder` is `location` or lies below it; both clean.
pub fn inside(folder: &str, location: &str) -> bool {
    let location = location.trim_end_matches('/');
    clean_folder(folder)
        && clean_folder(location)
        && (folder == location
            || folder
                .strip_prefix(location)
                .is_some_and(|rest| rest.starts_with('/')))
}

/// The last part of a path as Plex lists it.
fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// The parts of an item's media that are the placed file: their ids.
fn parts_of(item: &Value, file: PlacedFile<'_>) -> Vec<String> {
    placed_parts(item, file)
        .filter_map(|p| text(p, "id"))
        .collect()
}

fn placed_parts<'a>(item: &'a Value, file: PlacedFile<'a>) -> impl Iterator<Item = &'a Value> + 'a {
    list(item, "Media")
        .iter()
        .flat_map(|m| list(m, "Part"))
        .filter(move |p| {
            text(p, "file").is_some_and(|f| file_name(&f) == file.name)
                && int(p, "size") == Some(file.size)
        })
}

/// The placed file's part in an item's record, read with its availability: its id, and whether
/// Plex can open it: `Some(true)` when it says the file exists and is accessible, `Some(false)`
/// when it says either is not, `None` when a flag is missing. A part Plex can open comes first.
/// `None` when no part is the placed file.
fn opened(item: &Value, file: PlacedFile<'_>) -> Option<(String, Option<bool>)> {
    placed_parts(item, file)
        .filter_map(|p| {
            let state = match (episode::flag(p, "exists"), episode::flag(p, "accessible")) {
                (Some(false), _) | (_, Some(false)) => Some(false),
                (Some(true), Some(true)) => Some(true),
                _ => None,
            };
            Some((text(p, "id")?, state))
        })
        .min_by_key(|(_, state)| match state {
            Some(true) => 0,
            Some(false) => 1,
            None => 2,
        })
}

/// What the record of the expected item shows of the placed file, with the item's key.
fn shown_in(key: String, item: &Value, file: PlacedFile<'_>, movie: bool) -> Option<Shown> {
    let (part, state) = opened(item, file)?;
    Some(match state {
        Some(true) => Shown::Held {
            item: key,
            part,
            edition: movie
                .then(|| text(item, "editionTitle"))
                .flatten()
                .filter(|e| !e.trim().is_empty()),
        },
        Some(false) => Shown::Unopened,
        // A part without both flags: Plex did not say, and nothing is decided.
        None => return None,
    })
}

/// The episodes of the matched show, or of the section when several shows
/// match or one file might have been placed under a different show.
#[derive(Debug, Clone)]
pub struct Episodes {
    pub(crate) shows: HashSet<String>,
    pub(crate) rows: Vec<Value>,
}

impl Plex {
    fn unreadable(&self) -> EngineError {
        self.invalid_listing("read-back")
    }

    /// An item's record with its media and parts: the one item of that key, else an error.
    async fn record(&self, key: &str) -> Result<Value, EngineError> {
        if !is_key(key) {
            return Err(self.unreadable());
        }
        let body = self
            .get(
                "read-back",
                &format!("/library/metadata/{key}?checkFileAvailability=1&includeGuids=1"),
            )
            .await?;
        match metadata(&body) {
            [item] if text(item, "ratingKey").as_deref() == Some(key) => Ok(item.clone()),
            _ => Err(self.unreadable()),
        }
    }

    /// Where the section shows a placed movie file: under the item with the title's TMDB guid
    /// (with its edition title), under another item, or nowhere yet.
    pub async fn movie_shown(
        &self,
        section: &str,
        tmdb: i64,
        file: PlacedFile<'_>,
    ) -> Result<Shown, EngineError> {
        if !is_key(section) {
            return Err(self.unreadable());
        }
        let mut other = false;
        for row in self.all("read-back", section, TYPE_MOVIE).await? {
            if guids(&row).1 != Some(tmdb) {
                other |= !parts_of(&row, file).is_empty();
                continue;
            }
            let key = text(&row, "ratingKey").ok_or_else(|| self.unreadable())?;
            let item = self.record(&key).await?;
            if opened(&item, file).is_some() {
                return shown_in(key, &item, file, true).ok_or_else(|| self.unreadable());
            }
        }
        Ok(if other { Shown::Other } else { Shown::Absent })
    }

    /// The section's shows with the TMDB guid and its episodes, for [`Plex::episode_shown`]:
    /// read once for the placed files of a step.
    pub async fn episodes(
        &self,
        section: &str,
        tmdb: i64,
        files: &[PlacedFile<'_>],
    ) -> Result<Episodes, EngineError> {
        if !is_key(section) {
            return Err(self.unreadable());
        }
        let shows: HashSet<String> = self
            .all("read-back", section, TYPE_SHOW)
            .await?
            .iter()
            .filter(|row| guids(row).1 == Some(tmdb))
            .filter_map(|row| text(row, "ratingKey"))
            .collect();
        let mut rows = Vec::new();
        if shows.len() == 1
            && let Some(show) = shows.iter().next().filter(|key| is_key(key))
        {
            self.pages(
                "read-back",
                &format!("/library/metadata/{show}/allLeaves?includeGuids=1"),
                "",
                (TYPE_EPISODE, section),
                MAX_PAGES,
                |items| rows.extend_from_slice(items),
            )
            .await?;
            // Select one listing before confirming any part of the pack.
            // A missing file may be under another title in the section.
            if files
                .iter()
                .all(|file| rows.iter().any(|row| !parts_of(row, *file).is_empty()))
            {
                return Ok(Episodes { shows, rows });
            }
        }
        rows = self.all("read-back", section, TYPE_EPISODE).await?;
        Ok(Episodes { shows, rows })
    }

    /// Where the section's listing (`listed`, [`Plex::episodes`]) shows a placed episode file:
    /// under that episode of the show with the TMDB guid, under another episode or show, or
    /// nowhere yet. Only the record of an episode that lists the file is read.
    pub async fn episode_shown(
        &self,
        listed: &Episodes,
        season: i32,
        episode: i32,
        file: PlacedFile<'_>,
    ) -> Result<Shown, EngineError> {
        let order = Some((i64::from(season), i64::from(episode)));
        let mut other = false;
        for row in &listed.rows {
            if parts_of(row, file).is_empty() {
                continue;
            }
            let ours = text(row, "grandparentRatingKey").is_some_and(|s| listed.shows.contains(&s))
                && episode::native_order(row) == order;
            if !ours {
                other = true;
                continue;
            }
            let key = text(row, "ratingKey").ok_or_else(|| self.unreadable())?;
            let item = self.record(&key).await?;
            // Some servers omit the show key on detail. A contradictory
            // key means the listing changed while we were reading it.
            if item["type"] != "episode"
                || episode::native_order(&item) != order
                || (item.get("grandparentRatingKey").is_some()
                    && text(&item, "grandparentRatingKey") != text(row, "grandparentRatingKey"))
            {
                return Err(self.unreadable());
            }
            if opened(&item, file).is_some() {
                return shown_in(key, &item, file, false).ok_or_else(|| self.unreadable());
            }
        }
        Ok(if other { Shown::Other } else { Shown::Absent })
    }

    /// Ask Plex to scan one folder of one section, or the whole section (`folder` none: a
    /// destination that names no Plex folder): only a section of this server, and a clean folder
    /// inside one of its locations, read live; else nothing is sent.
    pub async fn scan(&self, section: &str, folder: Option<&str>) -> Result<(), NotScanned> {
        if !is_key(section) {
            return Err(NotScanned::Refused(NOT_THIS_SECTION));
        }
        if folder.is_some_and(|f| !clean_folder(f)) {
            return Err(NotScanned::Refused(OUTSIDE));
        }
        let sections = MediaServer::sections(self)
            .await
            .map_err(NotScanned::Failed)?;
        let Some(found) = sections.iter().find(|s| s.key == section) else {
            return Err(NotScanned::Refused(NOT_THIS_SECTION));
        };
        if folder.is_some_and(|f| !found.locations.iter().any(|l| inside(f, l))) {
            return Err(NotScanned::Refused(OUTSIDE));
        }
        let path = match folder {
            Some(folder) => format!(
                "/library/sections/{section}/refresh?path={}",
                encode_component(folder)
            ),
            None => format!("/library/sections/{section}/refresh"),
        };
        self.out.scan(&path).await.map_err(NotScanned::Failed)
    }
}

#[async_trait]
impl crate::LibraryServer for Plex {
    fn label(&self) -> &'static str {
        "Plex"
    }

    fn names_editions(&self) -> bool {
        true
    }

    async fn movie_shown(
        &self,
        section: &str,
        tmdb: i64,
        file: PlacedFile<'_>,
    ) -> Result<Shown, EngineError> {
        Plex::movie_shown(self, section, tmdb, file).await
    }

    async fn episodes(
        &self,
        section: &str,
        tmdb: i64,
        files: &[PlacedFile<'_>],
    ) -> Result<Episodes, EngineError> {
        Plex::episodes(self, section, tmdb, files).await
    }

    async fn episode_shown(
        &self,
        listed: &Episodes,
        season: i32,
        episode: i32,
        file: PlacedFile<'_>,
    ) -> Result<Shown, EngineError> {
        Plex::episode_shown(self, listed, season, episode, file).await
    }

    async fn scan(&self, section: &str, folder: Option<&str>) -> Result<(), NotScanned> {
        Plex::scan(self, section, folder).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_to_scan_is_clean_and_inside_a_location() {
        for clean in [
            "/media/movies/Film (1999)",
            "/m",
            "/media/movies/100% Wolf (2020)",
            "/media/movies/3%",
            "/media/movies/50%25 Off",
        ] {
            assert!(clean_folder(clean), "{clean}");
        }
        for unclean in [
            "",
            "/",
            "relative/path",
            "/media/movies/",
            "/media//movies",
            "/media/./movies",
            "/media/movies/../tv",
            "/media/movies/%2e%2e/tv",
            "/media/movies/%2E%2E%2Ftv",
            "/media/movies/%2e/tv",
            "/media/movies/a%2fb",
            "/media/movies/a%5Cb",
            "/media\\movies",
            "/media/movies\n/x",
        ] {
            assert!(!clean_folder(unclean), "{unclean:?}");
        }
        assert!(inside("/media/movies/Film (1999)", "/media/movies"));
        assert!(inside("/media/movies/Film (1999)", "/media/movies/"));
        assert!(inside("/media/movies", "/media/movies"));
        assert!(!inside("/media/movies-old/Film", "/media/movies"));
        assert!(!inside("/media/tv/Show", "/media/movies"));
        assert!(!inside("/media/movies/../tv", "/media/movies"));
        assert!(!inside("/media/movies/Film", "/"));
        assert!(inside("/media/movies/100% Wolf (2020)", "/media/movies"));
    }

    /// A part counts only when Plex says the file exists and is accessible: false waits, a
    /// missing flag decides nothing.
    #[test]
    fn a_part_counts_only_when_plex_can_open_it() {
        let film = PlacedFile {
            name: "Film (1999).mkv",
            size: 1000,
        };
        let item = |flags: serde_json::Value| {
            let mut part = serde_json::json!({"id": 601,
                "file": "/data/movies/Film (1999)/Film (1999).mkv", "size": 1000});
            if let (Some(p), Some(f)) = (part.as_object_mut(), flags.as_object()) {
                p.extend(f.clone());
            }
            serde_json::json!({"ratingKey": "501", "Media": [{"Part": [part]}]})
        };
        let open = item(serde_json::json!({"exists": 1, "accessible": true}));
        assert_eq!(
            shown_in("501".to_string(), &open, film, false),
            Some(Shown::Held {
                item: "501".to_string(),
                part: "601".to_string(),
                edition: None
            })
        );
        for closed in [
            serde_json::json!({"exists": 0, "accessible": 1}),
            serde_json::json!({"exists": 1, "accessible": false}),
            serde_json::json!({"exists": false}),
        ] {
            assert_eq!(
                shown_in("501".to_string(), &item(closed.clone()), film, false),
                Some(Shown::Unopened),
                "{closed}"
            );
        }
        for unsaid in [
            serde_json::json!({}),
            serde_json::json!({"exists": 1}),
            serde_json::json!({"accessible": 1}),
            serde_json::json!({"exists": "yes", "accessible": 1}),
        ] {
            assert_eq!(
                shown_in("501".to_string(), &item(unsaid.clone()), film, false),
                None,
                "{unsaid}"
            );
        }
    }

    #[test]
    fn a_part_is_the_placed_file_by_its_name_and_size() {
        let item = serde_json::json!({"Media": [{"Part": [
            {"id": 601, "file": "/data/movies/Film (1999)/Film (1999).mkv", "size": 1000},
            {"id": 602, "file": "C:\\\\Movies\\\\Other.mkv", "size": 1000},
        ]}]});
        let film = PlacedFile {
            name: "Film (1999).mkv",
            size: 1000,
        };
        assert_eq!(parts_of(&item, film), ["601"]);
        assert!(parts_of(&item, PlacedFile { size: 999, ..film }).is_empty());
        assert_eq!(
            parts_of(
                &item,
                PlacedFile {
                    name: "Other.mkv",
                    size: 1000
                }
            ),
            ["602"]
        );
    }
}
