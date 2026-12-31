//! A library Singularr runs itself on Jellyfin or Emby: the files the server lists for it, what an
//! import reads of a placed file, and the one write it may send.
//!
//! **Files.** Each media source of a movie or an episode is one file: its number, its path as the
//! server sees it, its size and what the server read of it. A file is named by the number its
//! source's id makes ([`source_number`]), its movie or show by the number of the item's id
//! ([`item_number`]). An episode the server lists without a file (a missing or an unaired one) is
//! none of the library's.
//!
//! **Read-back.** A placed movie is looked for under the movies with its TMDB id, an episode under
//! the show with its TMDB id by season and number: the item's record must hold a source with the
//! placed file's name and size. The same file under another item is another title. These servers
//! name no editions and do not say whether they can open a file, so neither is compared.
//!
//! **Scan.** `POST /Library/Media/Updated` names a folder that changed, and the server looks at it
//! after its own delay; a whole library is named by its folders. A folder of a library that held
//! nothing at every scan so far is unknown to the server, and naming a folder below it leads
//! nowhere: the scan of every library (`POST /Library/Refresh`) is asked for instead. The two are
//! the only calls beyond the reads, and pass only while the integration's `scan` is allowed. The
//! libraries are read live first: the library must be this server's and the folder clean and inside
//! one of its folders, else nothing is sent.

use super::*;
use crate::LibraryServer;
use crate::plex::{
    Episodes, NOT_THIS_SECTION, NotScanned, OUTSIDE, PlacedFile, Shown, clean_folder, inside,
};
use serde_json::json;
use singularr_sdk::http::{BodyRule, Method};
use singularr_sdk::kinds::{SubtitleTrack, audio_layout};
use std::collections::{HashMap, HashSet};

/// Where a changed folder is named.
const UPDATED: &str = "/Library/Media/Updated";
/// Where a scan of every library is asked for.
const REFRESH: &str = "/Library/Refresh";
/// The most folders one scan names: the folders of one library.
const MAX_FOLDERS: usize = 64;
/// Items per page when each carries its files.
const FILES_PAGE: usize = 200;
/// The fields of a library's movies and episodes with their files.
const MOVIE_FILES: &str = "ProviderIds,DateCreated,Path,MediaSources";
const EPISODE_FILES: &str = "DateCreated,Path,MediaSources";
/// The most episodes one file is read to hold.
const MAX_SPAN: i64 = 50;

/// The act of the adapter: naming folders that changed, or a scan of every library with nothing
/// beside it.
pub(super) fn scans(calls: Calls) -> Calls {
    calls
        .act_with(
            crate::plex::SCAN,
            Method::Post,
            UPDATED,
            BodyRule::new().only("", &["Updates"]).each(
                "/Updates",
                MAX_FOLDERS,
                BodyRule::new()
                    .only("", &["Path", "UpdateType"])
                    .starts_with("/Path", "/")
                    .one_of("/UpdateType", &["Created"]),
            ),
        )
        .act_with(
            crate::plex::SCAN,
            Method::Post,
            REFRESH,
            BodyRule::new().only("", &[]),
        )
}

/// The number of an item's id: the id itself when it is one (Emby's items), else what
/// [`account_number`] makes of a hexadecimal id (Jellyfin's). The database makes the same number of
/// an item's key (`title_server.item_number`, migration 0141).
pub fn item_number(id: &str) -> Option<i64> {
    let id = id.trim();
    if (1..=15).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit()) {
        return id.parse().ok().filter(|n| *n > 0);
    }
    account_number(id)
}

/// The number of a media source's id: Emby writes its item's number after `mediasource_`.
pub fn source_number(id: &str) -> Option<i64> {
    let id = id.trim();
    item_number(id.strip_prefix("mediasource_").unwrap_or(id))
}

/// The last part of a path as the server lists it.
fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// Whether a media source is a file of the library: not an address the server plays from, nor the
/// placeholder of a disc.
fn is_file(source: &Value) -> bool {
    source.get("IsRemote").and_then(Value::as_bool) != Some(true)
        && text(source, "Protocol").is_none_or(|p| p.eq_ignore_ascii_case("File"))
        && text(source, "Type").is_none_or(|t| !t.eq_ignore_ascii_case("Placeholder"))
}

fn flag(v: &Value, key: &str) -> Option<bool> {
    v.get(key).and_then(Value::as_bool)
}

/// The streams of one kind of a source.
fn of_kind<'v>(source: &'v Value, kind: &'static str) -> impl Iterator<Item = &'v Value> {
    list(source, "MediaStreams")
        .iter()
        .filter(move |s| text(s, "Type").as_deref() == Some(kind))
}

/// The languages of a source's streams of one kind, each once; an undetermined one is none.
fn languages(source: &Value, kind: &'static str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for language in of_kind(source, kind).filter_map(|s| text(s, "Language")) {
        if !language.eq_ignore_ascii_case("und")
            && !out.iter().any(|l| l.eq_ignore_ascii_case(&language))
        {
            out.push(language);
        }
    }
    out
}

/// The dynamic range of a video stream in a manager's words: empty for SDR, `None` where the server
/// does not say. Jellyfin names the type, Emby the range and the transfer.
fn range_word(video: &Value) -> Option<String> {
    let word = match text(video, "VideoRangeType").as_deref() {
        Some("SDR" | "DOVIInvalid") => "",
        Some("HDR10") => "HDR10",
        Some("HDR10Plus") => "HDR10Plus",
        Some("HLG") => "HLG",
        Some("DOVI") => "DV",
        Some("DOVIWithHDR10" | "DOVIWithEL") => "DV HDR10",
        Some("DOVIWithHDR10Plus" | "DOVIWithELHDR10Plus") => "DV HDR10Plus",
        Some("DOVIWithHLG") => "DV HLG",
        Some("DOVIWithSDR") => "DV SDR",
        _ => {
            let range = text(video, "VideoRange")?.to_ascii_lowercase();
            let transfer = text(video, "ColorTransfer").unwrap_or_default();
            match range.replace([' ', '_'], "").as_str() {
                "sdr" => "",
                "hdr10+" | "hdr10plus" => "HDR10Plus",
                "hdr10" => "HDR10",
                "hlg" | "hyperloggamma" => "HLG",
                "dolbyvision" => "DV",
                "hdr" if transfer == "smpte2084" => "HDR10",
                "hdr" if transfer == "arib-std-b67" => "HLG",
                "hdr" => "HDR",
                _ => return None,
            }
        }
    };
    Some(word.to_string())
}

/// The files of a movie or an episode: each of its media sources that has a number and a path.
pub fn files(v: &Value, item_key: &str, season: Option<i32>, episodes: &[i32]) -> Vec<ServerFile> {
    list(v, "MediaSources")
        .iter()
        .filter(|s| is_file(s))
        .filter_map(|s| {
            let video = of_kind(s, "Video").next();
            let audio = of_kind(s, "Audio")
                .find(|a| flag(a, "IsDefault") == Some(true))
                .or_else(|| of_kind(s, "Audio").next());
            let size = int(s, "Size").filter(|n| *n > 0);
            let side = |key| video.and_then(|v| int(v, key)).filter(|n| *n > 0);
            Some(ServerFile {
                id: source_number(&text(s, "Id")?)?,
                path: text(s, "Path")?,
                // A source read in full: its size and its picture are known.
                readable: size.is_some() && side("Width").is_some() && side("Height").is_some(),
                item_key: item_key.to_string(),
                season,
                episodes: episodes.to_vec(),
                size,
                container: text(s, "Container").and_then(|c| container_word(&c)),
                width: side("Width"),
                height: side("Height"),
                video_codec: video.and_then(|v| text(v, "Codec")),
                audio_codec: audio.and_then(|a| text(a, "Codec")),
                audio_profile: audio.and_then(|a| text(a, "Profile")),
                audio_channels: audio
                    .and_then(|a| int(a, "Channels"))
                    .filter(|n| *n > 0)
                    .and_then(|n| i32::try_from(n).ok()),
                bitrate: int(s, "Bitrate").filter(|n| *n > 0).map(|n| n / 1000),
                duration_ms: ticks_ms(s, "RunTimeTicks").or_else(|| ticks_ms(v, "RunTimeTicks")),
                frame_rate: None,
                audio_languages: languages(s, "Audio"),
                main_audio_languages: None,
                main_audio: None,
                unmarked_forced: None,
                default_audio_language: audio.and_then(|a| text(a, "Language")),
                subtitle_languages: languages(s, "Subtitle"),
                subtitle_tracks: (!list(s, "MediaStreams").is_empty()).then(|| {
                    of_kind(s, "Subtitle")
                        .map(|t| SubtitleTrack {
                            language: text(t, "Language"),
                            codec: text(t, "Codec"),
                            external: flag(t, "IsExternal"),
                            forced: flag(t, "IsForced"),
                        })
                        .collect()
                }),
                bit_depth: video.and_then(|v| int(v, "BitDepth")).filter(|n| *n > 0),
                range: video.and_then(range_word),
                audio_layout: audio
                    .and_then(|a| text(a, "ChannelLayout"))
                    .and_then(|words| audio_layout(&words)),
                edition: None,
                title_tag: None,
                added: date(v, "DateCreated"),
                streams_at: None,
            })
        })
        .collect()
}

/// Whether every media source of an item is one of its files.
fn whole(v: &Value, files: &[ServerFile]) -> bool {
    let sources = list(v, "MediaSources").len();
    sources > 0 && sources == files.len()
}

/// A movie of a library with its files.
pub fn movie(v: &Value) -> Option<ServerItem> {
    let mut found = item(v)?;
    let files = files(v, &found.rating_key, None, &[]);
    found.complete_versions = whole(v, &files);
    found.files = Some(files);
    Some(found)
}

/// The season and the numbers an episode's file holds: one, or the first to the last of a file of
/// several.
fn numbers(v: &Value) -> Option<(i32, Vec<i32>)> {
    let season = i32::try_from(int(v, "ParentIndexNumber")?).ok()?;
    let first = int(v, "IndexNumber").filter(|n| *n > 0)?;
    let last = int(v, "IndexNumberEnd")
        .filter(|n| *n >= first && *n - first <= MAX_SPAN)
        .unwrap_or(first);
    let numbers: Option<Vec<i32>> = (first..=last).map(|n| i32::try_from(n).ok()).collect();
    (season >= 0).then_some((season, numbers?))
}

/// The episodes of a library, read page by page.
#[derive(Default)]
pub struct EpisodePages {
    files: Vec<ServerFile>,
    at: HashMap<i64, usize>,
    /// The shows with an episode that could not be read; an empty name for one of no show.
    unread: HashSet<String>,
    counts: HashMap<String, HashSet<(i32, i32)>>,
}

impl EpisodePages {
    pub fn add(&mut self, rows: &[Value]) {
        for row in rows {
            // Listed without a file: missing, or not aired.
            if text(row, "LocationType").is_some_and(|l| l.eq_ignore_ascii_case("Virtual")) {
                continue;
            }
            let Some(show) = text(row, "SeriesId").filter(|k| is_id(k)) else {
                self.unread.insert(String::new());
                continue;
            };
            let Some((season, episodes)) = numbers(row) else {
                self.unread.insert(show);
                continue;
            };
            self.counts
                .entry(show.clone())
                .or_default()
                .extend(episodes.iter().map(|n| (season, *n)));
            let files = files(row, &show, Some(season), &episodes);
            if !whole(row, &files) || !files.iter().any(|f| f.readable) {
                self.unread.insert(show);
            }
            for file in files {
                self.file(file);
            }
        }
    }

    /// One file, once: a second item that lists it adds its episodes, and one of another season or
    /// show leaves both unread.
    fn file(&mut self, file: ServerFile) {
        let Some(&at) = self.at.get(&file.id) else {
            self.at.insert(file.id, self.files.len());
            self.files.push(file);
            return;
        };
        let held = &mut self.files[at];
        if (&held.item_key, held.season, &held.path) != (&file.item_key, file.season, &file.path) {
            held.readable = false;
            self.unread.insert(held.item_key.clone());
            self.unread.insert(file.item_key);
            return;
        }
        for n in file.episodes {
            if !held.episodes.contains(&n) {
                held.episodes.push(n);
            }
        }
        held.episodes.sort_unstable();
    }

    pub fn inventory(self, complete: bool) -> EpisodeInventory {
        let none_unknown = !self.unread.contains("");
        EpisodeInventory {
            complete_versions: complete && self.unread.is_empty(),
            readable_shows: self
                .files
                .iter()
                .filter(|f| none_unknown && !self.unread.contains(&f.item_key))
                .map(|f| f.item_key.clone())
                .collect(),
            episode_counts: Some(
                self.counts
                    .into_iter()
                    .map(|(show, numbers)| (show, numbers.len() as i64))
                    .collect(),
            ),
            files: self.files,
        }
    }
}

/// Whether an item's own path carries the placed file's name.
fn named(row: &Value, file: PlacedFile<'_>) -> bool {
    text(row, "Path").is_some_and(|p| file_name(&p) == file.name)
}

/// The placed file among the sources of an item's record: the number of the source with its name
/// and size.
fn source_of_file(item: &Value, file: PlacedFile<'_>) -> Option<i64> {
    list(item, "MediaSources")
        .iter()
        .filter(|s| is_file(s))
        .find(|s| {
            text(s, "Path").is_some_and(|p| file_name(&p) == file.name)
                && int(s, "Size") == Some(file.size)
        })
        .and_then(|s| source_number(&text(s, "Id")?))
}

fn shown(item: String, part: i64) -> Shown {
    Shown::Held {
        item,
        part: part.to_string(),
        edition: None,
    }
}

impl Jellyfin {
    fn unreadable(&self) -> EngineError {
        EngineError::Decode {
            engine: self.id.clone(),
            what: "read-back",
            message: "The answer names no such item.".into(),
        }
    }

    /// The movies of a library with their files.
    pub(super) async fn movies(&self, library: &str) -> Result<Vec<ServerItem>, EngineError> {
        let mut out: Vec<ServerItem> = Vec::new();
        let mut seen: HashSet<i64> = HashSet::new();
        let complete = self
            .pages("items", library, "Movie", MOVIE_FILES, FILES_PAGE, |rows| {
                for mut found in rows.iter().filter_map(movie) {
                    // A file two items list is the first one's.
                    if let Some(files) = &mut found.files {
                        files.retain(|f| seen.insert(f.id));
                    }
                    out.push(found);
                }
            })
            .await?;
        if !complete {
            for found in &mut out {
                found.complete_versions = false;
            }
        }
        Ok(out)
    }

    pub(super) async fn episodes_of(&self, library: &str) -> Result<EpisodeInventory, EngineError> {
        let mut read = EpisodePages::default();
        let complete = self
            .pages(
                "episodes",
                library,
                "Episode",
                EPISODE_FILES,
                FILES_PAGE,
                |rows| read.add(rows),
            )
            .await?;
        Ok(read.inventory(complete))
    }

    /// One item with its files.
    async fn record(&self, id: &str) -> Result<Value, EngineError> {
        if !is_id(id) {
            return Err(self.unreadable());
        }
        let user = self.as_owner().await;
        let answer = self
            .get(
                "read-back",
                &format!(
                    "/Items?Ids={}&Fields={MOVIE_FILES}{user}",
                    encode_component(id)
                ),
            )
            .await?;
        match records(&answer) {
            [one] if text(one, "Id").as_deref() == Some(id) => Ok(one.clone()),
            _ => Err(self.unreadable()),
        }
    }

    /// The episodes a library took last: where a file matched to another show is found.
    async fn newest_episodes(&self, library: &str) -> Result<Vec<Value>, EngineError> {
        let user = self.as_owner().await;
        let answer = self
            .get(
                "read-back",
                &format!(
                    "/Items?ParentId={}&IncludeItemTypes=Episode&Recursive=true&Fields=Path&SortBy=DateCreated&SortOrder=Descending&StartIndex=0&Limit={PAGE}{user}",
                    encode_component(library)
                ),
            )
            .await?;
        Ok(records(&answer).to_vec())
    }
}

#[async_trait]
impl LibraryServer for Jellyfin {
    fn label(&self) -> &'static str {
        self.dialect.label()
    }

    fn names_editions(&self) -> bool {
        false
    }

    async fn movie_shown(
        &self,
        section: &str,
        tmdb: i64,
        file: PlacedFile<'_>,
    ) -> Result<Shown, EngineError> {
        if !is_id(section) {
            return Err(self.unreadable());
        }
        let mut other = false;
        for row in self
            .all("read-back", section, "Movie", "ProviderIds,Path")
            .await?
        {
            let ours = provider_ids(&row).1 == Some(tmdb);
            if !ours && !named(&row, file) {
                continue;
            }
            let id = text(&row, "Id").ok_or_else(|| self.unreadable())?;
            match source_of_file(&self.record(&id).await?, file) {
                Some(part) if ours => return Ok(shown(id, part)),
                Some(_) => other = true,
                None => {}
            }
        }
        Ok(if other { Shown::Other } else { Shown::Absent })
    }

    async fn episodes(
        &self,
        section: &str,
        tmdb: i64,
        files: &[PlacedFile<'_>],
    ) -> Result<Episodes, EngineError> {
        if !is_id(section) {
            return Err(self.unreadable());
        }
        let shows: HashSet<String> = self
            .all("read-back", section, "Series", "ProviderIds")
            .await?
            .iter()
            .filter(|row| provider_ids(row).1 == Some(tmdb))
            .filter_map(|row| text(row, "Id"))
            .collect();
        let mut rows = Vec::new();
        for show in shows.iter().filter(|s| is_id(s)) {
            rows.extend(self.all("read-back", show, "Episode", "Path").await?);
        }
        // A file the show does not list may be under another one.
        if !files
            .iter()
            .all(|file| rows.iter().any(|row| named(row, *file)))
        {
            rows.extend(self.newest_episodes(section).await?);
        }
        Ok(Episodes { shows, rows })
    }

    async fn episode_shown(
        &self,
        listed: &Episodes,
        season: i32,
        episode: i32,
        file: PlacedFile<'_>,
    ) -> Result<Shown, EngineError> {
        let ours = |row: &Value| {
            text(row, "SeriesId").is_some_and(|s| listed.shows.contains(&s))
                && numbers(row).is_some_and(|(s, all)| s == season && all.contains(&episode))
        };
        let mut other = false;
        let mut read: HashSet<String> = HashSet::new();
        for row in listed.rows.iter().filter(|row| named(row, file)) {
            let id = text(row, "Id").ok_or_else(|| self.unreadable())?;
            if !read.insert(id.clone()) {
                continue;
            }
            let item = self.record(&id).await?;
            match source_of_file(&item, file) {
                Some(part) if ours(&item) => return Ok(shown(id, part)),
                Some(_) => other = true,
                None => {}
            }
        }
        Ok(if other { Shown::Other } else { Shown::Absent })
    }

    async fn scan(&self, section: &str, folder: Option<&str>) -> Result<(), NotScanned> {
        if !is_id(section) {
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
        // The library's own folders the scan is about.
        let roots: Vec<&str> = found
            .locations
            .iter()
            .map(|l| l.trim_end_matches('/'))
            .filter(|l| clean_folder(l) && folder.is_none_or(|f| inside(f, l)))
            .take(MAX_FOLDERS)
            .collect();
        if roots.is_empty() {
            return Err(NotScanned::Refused(OUTSIDE));
        }
        let titles = self
            .all("titles", section, "Movie,Series", "Path")
            .await
            .map_err(NotScanned::Failed)?;
        let known = |root: &str| {
            titles.iter().any(|t| {
                text(t, "Path").is_some_and(|p| {
                    p.strip_prefix(root)
                        .is_some_and(|rest| rest.starts_with('/'))
                })
            })
        };
        if !roots.iter().all(|root| known(root)) {
            return self
                .out
                .send(REFRESH, &json!({}))
                .await
                .map_err(NotScanned::Failed);
        }
        let folders = folder.map_or(roots, |f| vec![f]);
        let updates: Vec<Value> = folders
            .iter()
            .map(|f| json!({"Path": f, "UpdateType": "Created"}))
            .collect();
        self.out
            .send(UPDATED, &json!({"Updates": updates}))
            .await
            .map_err(NotScanned::Failed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOVIES: &str =
        include_str!("../../../../app/tests/fixtures/jellyfin/items_versions.json");
    const EPISODES: &str =
        include_str!("../../../../app/tests/fixtures/jellyfin/items_episodes.json");
    const EMBY: &str = include_str!("../../../../app/tests/fixtures/emby/items_movies.json");

    fn rows(raw: &str) -> Vec<Value> {
        records(&serde_json::from_str(raw).unwrap()).to_vec()
    }

    #[test]
    fn an_id_makes_the_number_the_database_makes() {
        assert_eq!(item_number("4321"), Some(4321));
        assert_eq!(item_number("999999999999999"), Some(999_999_999_999_999));
        assert_eq!(
            item_number("c002f0f8d8a0b8f6e3f1a2b3c4d5e6f7"),
            Some((1 << 52) + 0xc_002f_0f8d_8a0b)
        );
        // The same id written with its dashes.
        assert_eq!(
            item_number("C002F0F8-D8A0-B8F6-E3F1-A2B3C4D5E6F7"),
            item_number("c002f0f8d8a0b8f6e3f1a2b3c4d5e6f7")
        );
        assert_eq!(source_number("mediasource_4321"), Some(4321));
        for none in ["", "0", "abc", "not-an-id-at-all"] {
            assert_eq!(item_number(none), None, "{none}");
        }
        // A browser reads each exactly.
        assert!(item_number("ffffffffffffffffffffffffffffffff").unwrap() < 1 << 53);
    }

    #[test]
    fn each_version_of_a_movie_is_a_file_of_it() {
        let dracula = rows(MOVIES)
            .iter()
            .filter_map(movie)
            .find(|m| m.title == "Dracula")
            .unwrap();
        assert!(dracula.complete_versions);
        let files = dracula.files.unwrap();
        assert_eq!(files.len(), 2);
        assert!(files.iter().all(|f| f.readable
            && f.item_key == dracula.rating_key
            && f.season.is_none()
            && f.container.as_deref() == Some("mp4")
            && f.video_codec.is_some()
            && f.height.is_some()));
        assert_ne!(files[0].id, files[1].id);
        assert!(files[0].path.ends_with("[Colourized].mp4"));
        assert_eq!(files[0].size, Some(717_056_635));
        assert_eq!(files[0].bitrate, Some(1283));

        let emby = rows(EMBY).iter().find_map(movie).unwrap();
        let file = &emby.files.unwrap()[0];
        assert_eq!((file.id, file.item_key.as_str()), (4321, "4321"));
        assert_eq!(file.audio_languages, ["eng"]);
    }

    #[test]
    fn a_dynamic_range_reads_in_a_manager_s_words() {
        for (video, word) in [
            (
                json!({"VideoRange": "SDR", "VideoRangeType": "SDR"}),
                Some(""),
            ),
            (json!({"VideoRangeType": "HDR10"}), Some("HDR10")),
            (json!({"VideoRangeType": "DOVI"}), Some("DV")),
            (json!({"VideoRangeType": "DOVIWithHDR10"}), Some("DV HDR10")),
            (
                json!({"VideoRangeType": "DOVIWithELHDR10Plus"}),
                Some("DV HDR10Plus"),
            ),
            // Emby names no type.
            (json!({"VideoRange": "SDR"}), Some("")),
            (json!({"VideoRange": "HDR 10"}), Some("HDR10")),
            (json!({"VideoRange": "HyperLogGamma"}), Some("HLG")),
            (json!({"VideoRange": "Dolby Vision"}), Some("DV")),
            (
                json!({"VideoRange": "HDR", "ColorTransfer": "smpte2084"}),
                Some("HDR10"),
            ),
            (json!({"VideoRange": "HDR"}), Some("HDR")),
            (
                json!({"VideoRange": "Unknown", "VideoRangeType": "Unknown"}),
                None,
            ),
            (json!({}), None),
        ] {
            assert_eq!(range_word(&video).as_deref(), word, "{video}");
        }
        assert_eq!(audio_layout("5.1(side)").as_deref(), Some("5.1"));
        assert_eq!(audio_layout("stereo").as_deref(), Some("2.0"));
        assert_eq!(audio_layout("quad"), None);
    }

    #[test]
    fn a_source_that_is_no_file_leaves_the_movie_incomplete() {
        let source = |more: Value| {
            let mut s = json!({"Protocol": "File", "Id": "4321", "Path": "/m/A (2001).mkv",
                "Size": 10, "MediaStreams": [{"Type": "Video", "Width": 1920, "Height": 1080}]});
            s.as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            json!({"Id": "7", "Name": "A", "Type": "Movie", "MediaSources": [s]})
        };
        assert!(movie(&source(json!({}))).unwrap().complete_versions);
        for not in [
            json!({"Protocol": "Http"}),
            json!({"IsRemote": true}),
            json!({"Type": "Placeholder"}),
            json!({"Path": ""}),
        ] {
            let m = movie(&source(not.clone())).unwrap();
            assert!(!m.complete_versions && m.files.unwrap().is_empty(), "{not}");
        }
        // Listed before the server read it.
        let m = movie(&source(json!({"MediaStreams": []}))).unwrap();
        assert!(!m.files.unwrap()[0].readable);
    }

    #[test]
    fn the_episodes_of_a_library_are_read_with_their_numbers() {
        let mut read = EpisodePages::default();
        read.add(&rows(EPISODES));
        let found = read.inventory(true);
        assert!(found.complete_versions);
        assert_eq!(found.files.len(), 6);
        let show = found.files[0].item_key.clone();
        assert_eq!(found.episode_counts.as_ref().unwrap()[&show], 6);
        assert!(found.readable_shows.contains(&show));
        assert_eq!(
            (found.files[1].season, found.files[1].episodes.as_slice()),
            (Some(1), [2].as_slice())
        );
    }

    #[test]
    fn a_file_of_two_episodes_a_missing_one_and_an_unread_one() {
        let row = |id: &str, more: Value| {
            let mut v = json!({"Id": id, "Type": "Episode", "SeriesId": "77",
                "ParentIndexNumber": 1, "IndexNumber": 1, "LocationType": "FileSystem",
                "MediaSources": [{"Protocol": "File", "Id": id, "Path": format!("/tv/A/{id}.mkv"),
                    "Size": 10, "MediaStreams": [{"Type": "Video", "Width": 1280, "Height": 720}]}]});
            v.as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            v
        };
        let mut read = EpisodePages::default();
        read.add(&[
            row("101", json!({"IndexNumberEnd": 2})),
            row(
                "102",
                json!({"IndexNumber": 3, "LocationType": "Virtual", "MediaSources": []}),
            ),
        ]);
        let found = read.inventory(true);
        assert_eq!(found.files.len(), 1);
        assert_eq!(found.files[0].episodes, [1, 2]);
        assert_eq!(found.episode_counts.as_ref().unwrap()["77"], 2);
        assert!(found.complete_versions);

        // One without a number leaves its show unread, and the others as they are.
        let mut read = EpisodePages::default();
        read.add(&[
            row("101", json!({})),
            row("103", json!({"SeriesId": "78", "IndexNumber": null})),
        ]);
        let found = read.inventory(true);
        assert!(!found.complete_versions);
        assert_eq!(
            found.readable_shows.into_iter().collect::<Vec<_>>(),
            ["77".to_string()]
        );
    }

    #[test]
    fn a_placed_file_is_the_source_with_its_name_and_size() {
        let dracula = rows(MOVIES)
            .into_iter()
            .find(|m| m["Name"] == "Dracula")
            .unwrap();
        let file = PlacedFile {
            name: "Dracula (1931) [Colourized].mp4",
            size: 717_056_635,
        };
        assert!(source_of_file(&dracula, file).is_some());
        assert_eq!(
            source_of_file(&dracula, PlacedFile { size: 1, ..file }),
            None
        );
        // The item's own path is its first version's.
        assert!(!named(&dracula, file));
    }
}
