//! The Plex adapter (Plex Media Server HTTP API, JSON), read-only, behind [`MediaServer`].
//!
//! Endpoints used, all GET, with the token in `X-Plex-Token` and `Accept: application/json`:
//! `/` (the server's name, version and Plex Pass), `/library/sections`,
//! `/library/sections/{key}/all?includeGuids=1&type=` (paged with `X-Plex-Container-Start` and
//! `X-Plex-Container-Size`; the episodes of a show section, `type=4`, for their files),
//! `/status/sessions`, `/status/sessions/history/all` (the server's
//! own history of plays, paged the same way, newest first), `/accounts` and `/devices` (the
//! names behind that history), `/library/metadata/{key}` (the file of an item that is being
//! transcoded), and `/photo/:/transcode` (an image resized by the server, for album covers and
//! artist photos). Plex starts work on some of its GETs (a library scan, a watched mark). These
//! paths are the only GETs the way out lets through ([`calls`]).
//!
//! Optional fields may be absent. Section and item listings must be internally complete
//! before the catalog can replace its stored holdings.

use super::{
    Delivery, EngineError, EpisodeIdentity, ItemLink, ItemMedia, MediaServer, ServerAccount,
    ServerAlbum, ServerArtist, ServerDevice, ServerFile, ServerIdentity, ServerImage, ServerItem,
    ServerPlay, ServerPlayPage, ServerSection, ServerSession, ServerTrack, ServerVideo,
    height_word,
};
use crate::core::config::MediaServerConfig;
use crate::core::outbound::{Calls, OutRequest, Outbound, encode_component, expect_ok};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde_json::Value;
use singularr_sdk::kinds::EpisodeInventory;

/// The kind of engine the Plex server is, in the engine list.
pub const KIND: &str = "plex";
/// Plex's web app, where an item's link opens unless the installation names another
/// (`SINGULARR_PLEX_WEB_URL`).
pub const WEB_APP: &str = "https://app.plex.tv/desktop";

mod episode;
mod readback;

pub use readback::{
    ACTIONS, Episodes, NOT_THIS_SECTION, NotScanned, OUTSIDE, PlacedFile, SCAN, Shown,
    clean_folder, inside,
};

/// The calls the adapter sends, the only GETs Plex is sent: the paths above, each with any
/// query; and its one act, `scan`: a section's refresh with `path` alone, or with no query at
/// all (the whole section, for a destination that names no Plex folder), passed only while the
/// integration's `scan` is `act`.
pub fn calls() -> Calls {
    let reads = [
        "/",
        "/library/sections",
        "/library/sections/{id}/all",
        "/status/sessions",
        "/status/sessions/history/all",
        "/accounts",
        "/devices",
        "/library/metadata/{id}",
        "/library/metadata/{id}/allLeaves",
        "/photo/:/transcode",
    ]
    .into_iter()
    .fold(Calls::default(), |calls, path| calls.get(path));
    reads
        .act_query(
            SCAN,
            crate::core::outbound::Method::Get,
            "/library/sections/{id}/refresh",
            &[("path", crate::core::outbound::QueryValue::Text)],
        )
        .act_query(
            SCAN,
            crate::core::outbound::Method::Get,
            "/library/sections/{id}/refresh",
            &[],
        )
}

/// The address of an item in Plex's web app: the server's machine identifier and the item's
/// key under `web`.
pub fn item_link(web: &str, machine_id: &str, rating_key: &str) -> ItemLink {
    let key = format!("/library/metadata/{rating_key}");
    ItemLink {
        url: format!(
            "{}/#!/server/{}/details?key={}",
            web.trim_end_matches('/'),
            encode_component(machine_id),
            encode_component(&key)
        ),
        key,
    }
}

/// A rating key as Plex makes them: one to ten digits, as the declared paths take them.
fn is_key(rating_key: &str) -> bool {
    (1..=10).contains(&rating_key.len()) && rating_key.chars().all(|c| c.is_ascii_digit())
}
/// Accept only negotiated raster formats whose pixels decode within the owner's image budget.
fn raster_poster_type(declared: Option<&str>, bytes: &[u8]) -> Option<&'static str> {
    use image::{ImageFormat, ImageReader, Limits};
    let format = image::guess_format(bytes).ok()?;
    let mime = match format {
        ImageFormat::Jpeg => "image/jpeg",
        ImageFormat::Png => "image/png",
        ImageFormat::WebP => "image/webp",
        _ => return None,
    };
    if !declared?
        .split(';')
        .next()?
        .trim()
        .eq_ignore_ascii_case(mime)
    {
        return None;
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(32 * 1024 * 1024);
    let mut reader = ImageReader::with_format(std::io::Cursor::new(bytes), format);
    reader.limits(limits);
    reader.decode().ok()?;
    Some(mime)
}

/// Items asked for per page, and the most pages read of one section: of its movies, shows or
/// music, and of its episodes.
const PAGE: usize = 500;
const MAX_PAGES: usize = 200;
const MAX_EPISODE_PAGES: usize = 1000;

/// Plex's metadata types for `type=`: movie, show, episode, artist, album, track.
pub const TYPE_MOVIE: u32 = 1;
pub const TYPE_SHOW: u32 = 2;
pub const TYPE_EPISODE: u32 = 4;
pub const TYPE_ARTIST: u32 = 8;
pub const TYPE_ALBUM: u32 = 9;
pub const TYPE_TRACK: u32 = 10;

pub struct Plex {
    id: String,
    base: String,
    token: String,
    /// Plex's web app, for an item's link.
    web: String,
    out: Outbound,
}

fn text(v: &Value, key: &str) -> Option<String> {
    match v.get(key)? {
        Value::String(s) => Some(s.trim().to_string()).filter(|s| !s.is_empty()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn int(v: &Value, key: &str) -> Option<i64> {
    match v.get(key)? {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn float(v: &Value, key: &str) -> Option<f64> {
    match v.get(key)? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn list<'v>(v: &'v Value, key: &str) -> &'v [Value] {
    v.get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

fn tags(v: &Value, key: &str) -> Vec<String> {
    list(v, key).iter().filter_map(|t| text(t, "tag")).collect()
}

fn unix(v: &Value, key: &str) -> Option<DateTime<Utc>> {
    int(v, key)
        .filter(|s| *s > 0 && *s < 4_000_000_000)
        .and_then(|s| DateTime::from_timestamp(s, 0))
}

/// The ids in a `Guid` list: `imdb://tt0133093`, `tmdb://603`, `tvdb://81189`. A provider
/// listed with two different ids (Plex can merge two TMDB entries into one of its own) has no
/// single id; its ids come back as listed ids, and the other providers still identify the item.
fn guids(v: &Value) -> (Option<String>, Option<i64>, Option<i64>, super::ListedIds) {
    fn add<T: PartialEq>(seen: &mut Vec<T>, value: T) {
        if !seen.contains(&value) {
            seen.push(value);
        }
    }
    fn positive(value: &str) -> Option<i64> {
        value.parse::<i64>().ok().filter(|n| *n > 0)
    }
    fn single<T: Ord>(mut seen: Vec<T>) -> (Option<T>, Vec<T>) {
        if seen.len() == 1 {
            return (seen.pop(), Vec::new());
        }
        seen.sort();
        (None, seen)
    }
    let (mut imdb, mut tmdb, mut tvdb) = (Vec::new(), Vec::new(), Vec::new());
    for g in list(v, "Guid") {
        let Some(id) = text(g, "id") else { continue };
        if let Some(value) = id.strip_prefix("imdb://") {
            add(&mut imdb, value.to_owned());
        } else if let Some(n) = id.strip_prefix("tmdb://").and_then(positive) {
            add(&mut tmdb, n);
        } else if let Some(n) = id.strip_prefix("tvdb://").and_then(positive) {
            add(&mut tvdb, n);
        }
    }
    let (imdb, listed_imdb) = single(imdb);
    let (tmdb, listed_tmdb) = single(tmdb);
    let (tvdb, listed_tvdb) = single(tvdb);
    let listed = super::ListedIds {
        imdb: listed_imdb,
        tmdb: listed_tmdb,
        tvdb: listed_tvdb,
    };
    (imdb, tmdb, tvdb, listed)
}

/// The items of a `MediaContainer` answer.
fn metadata(v: &Value) -> &[Value] {
    v.get("MediaContainer")
        .map(|c| list(c, "Metadata"))
        .unwrap_or(&[])
}

pub fn identity(v: &Value) -> ServerIdentity {
    let c = v.get("MediaContainer").unwrap_or(&Value::Null);
    ServerIdentity {
        name: text(c, "friendlyName").unwrap_or_else(|| "Plex".to_string()),
        machine_id: text(c, "machineIdentifier"),
        version: text(c, "version"),
        platform: text(c, "platform"),
        plex_pass: c
            .get("myPlexSubscription")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    }
}

/// A section directory is authoritative only when every entry can be identified.
fn sections(v: &Value) -> Option<Vec<ServerSection>> {
    let container = v.get("MediaContainer").filter(|c| c.is_object())?;
    let count = |key| int(container, key);
    let rows = match container.get("Directory") {
        Some(Value::Array(rows)) => rows.as_slice(),
        None if count("size") == Some(0) => &[],
        _ => return None,
    };
    if ["size", "totalSize"]
        .iter()
        .any(|key| container.get(*key).is_some() && count(key) != Some(rows.len() as i64))
    {
        return None;
    }
    let mut seen = std::collections::HashSet::new();
    rows.iter()
        .map(|d| {
            let key = text(d, "key").filter(|s| is_key(s))?;
            if !seen.insert(key.clone()) {
                return None;
            }
            Some(ServerSection {
                key,
                kind: text(d, "type").filter(|s| !s.trim().is_empty())?,
                title: text(d, "title").filter(|s| !s.trim().is_empty())?,
                agent: text(d, "agent"),
                locations: list(d, "Location")
                    .iter()
                    .filter_map(|l| text(l, "path"))
                    .collect(),
            })
        })
        .collect()
}

/// Plex distinguishes its Tomatometer and audience badges by image and kind. All native
/// values, including percentage scores, are supplied on a ten-point scale.
pub fn rating_source(image: &str, role: &str) -> Option<&'static str> {
    match (image, role) {
        (
            "rottentomatoes://image.rating.ripe"
            | "rottentomatoes://image.rating.rotten"
            | "rottentomatoes://image.rating.certified",
            "critic",
        ) => Some("rtCritics"),
        (
            "rottentomatoes://image.rating.upright" | "rottentomatoes://image.rating.spilled",
            "audience",
        ) => Some("rtAudience"),
        ("imdb://image.rating", "audience" | "critic") => Some("imdb"),
        ("themoviedb://image.rating", "audience" | "critic") => Some("tmdb"),
        _ => None,
    }
}

fn ratings(
    v: &Value,
    imdb: Option<&str>,
    tmdb: Option<i64>,
) -> Vec<singularr_sdk::model::RatingSource> {
    use singularr_sdk::model::RatingSource;
    let kind = if v.get("type").and_then(Value::as_str) == Some("movie") {
        "movie"
    } else {
        "tv"
    };
    list(v, "Rating")
        .iter()
        .filter_map(|r| {
            let image = r.get("image")?.as_str()?;
            let source = rating_source(image, r.get("type")?.as_str()?)?;
            let mut score = float(r, "value").filter(|s| (0.0..=10.0).contains(s))?;
            let url = match source {
                "imdb" => imdb.map(|id| format!("https://www.imdb.com/title/{id}")),
                "tmdb" => tmdb.map(|id| format!("https://www.themoviedb.org/{kind}/{id}")),
                _ => {
                    score = (score * 10.0).round();
                    None
                }
            };
            use singularr_sdk::model::RtClassification::*;
            let mut reading = RatingSource::new(source, "plex", Some(score), None, url)?;
            reading.classification = match image {
                "rottentomatoes://image.rating.ripe" => Some(Fresh),
                "rottentomatoes://image.rating.certified" => Some(CertifiedFresh),
                "rottentomatoes://image.rating.rotten" => Some(Rotten),
                "rottentomatoes://image.rating.upright" => Some(Upright),
                "rottentomatoes://image.rating.spilled" => Some(Spilled),
                _ => None,
            };
            Some(reading)
        })
        .collect()
}

pub fn item(v: &Value) -> Option<ServerItem> {
    let (imdb, tmdb, tvdb, listed) = guids(v);
    let rating_key = text(v, "ratingKey")?;
    let kind = text(v, "type").unwrap_or_default();
    Some(ServerItem {
        rating_sources: ratings(v, imdb.as_deref(), tmdb),
        files: (kind == "movie").then(|| {
            let mut parts = files(v, &rating_key, None, None);
            // An ambiguous item can link an existing catalog title. It
            // cannot establish the exact movie for a request.
            if tmdb.is_none() || !listed.is_empty() {
                for part in &mut parts {
                    part.readable = false;
                }
            }
            parts
        }),
        rating_key,
        kind,
        title: text(v, "title")?,
        year: int(v, "year").and_then(|y| i32::try_from(y).ok()),
        imdb,
        tmdb,
        tvdb,
        listed,
        critic_rating: float(v, "rating"),
        critic_image: text(v, "ratingImage"),
        audience_rating: float(v, "audienceRating"),
        audience_image: text(v, "audienceRatingImage"),
        content_rating: text(v, "contentRating"),
        plays: int(v, "viewCount").unwrap_or(0),
        last_played: unix(v, "lastViewedAt"),
        edition: text(v, "editionTitle"),
        added: unix(v, "addedAt"),
        episodes: int(v, "leafCount"),
        watched_episodes: int(v, "viewedLeafCount"),
        thumb: text(v, "thumb"),
    })
}

/// The languages of a part's streams of one type (2 audio, 3 subtitle), each once, where the
/// listing gives its streams.
fn stream_languages(part: &Value, stream_type: i64) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for s in list(part, "Stream") {
        if int(s, "streamType") != Some(stream_type) {
            continue;
        }
        if let Some(language) = text(s, "language")
            && !out.iter().any(|l| l.eq_ignore_ascii_case(&language))
        {
            out.push(language);
        }
    }
    out
}

/// The files of a movie or an episode row: each part of each of its versions (`Media`), with
/// the version's facts and the movie's edition title. A row with no version lists none, and a
/// part with no id or no path is not one.
pub fn files(
    v: &Value,
    item_key: &str,
    season: Option<i32>,
    episode: Option<i32>,
) -> Vec<ServerFile> {
    let mut out = Vec::new();
    for media in list(v, "Media") {
        let parts = list(media, "Part");
        // All parts of one version must be playable. A different
        // complete version of the same edition can still qualify.
        let readable = !parts.is_empty()
            && parts.iter().all(|p| {
                int(p, "id").is_some_and(|id| id > 0)
                    && p.get("file")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.trim().is_empty())
                    && episode::flag(p, "exists") == Some(true)
                    && episode::flag(p, "accessible") == Some(true)
            });
        for part in parts {
            let (Some(id), Some(path)) = (int(part, "id").filter(|n| *n > 0), text(part, "file"))
            else {
                continue;
            };
            out.push(ServerFile {
                id,
                readable,
                item_key: item_key.to_string(),
                season,
                episodes: episode.into_iter().collect(),
                path,
                size: int(part, "size").filter(|n| *n >= 0),
                container: text(part, "container").or_else(|| text(media, "container")),
                width: int(media, "width").filter(|n| *n > 0),
                height: int(media, "height").filter(|n| *n > 0),
                video_codec: text(media, "videoCodec"),
                audio_codec: text(media, "audioCodec"),
                audio_profile: text(media, "audioProfile"),
                audio_channels: channels(media, "audioChannels"),
                bitrate: int(media, "bitrate").filter(|n| *n > 0),
                duration_ms: int(part, "duration")
                    .or_else(|| int(media, "duration"))
                    .filter(|n| *n > 0),
                frame_rate: text(media, "videoFrameRate"),
                audio_languages: stream_languages(part, 2),
                subtitle_languages: stream_languages(part, 3),
                edition: text(v, "editionTitle"),
                added: unix(v, "addedAt"),
            });
        }
    }
    out
}

/// The files of a row of a section's episode listing, under its show, season and number: none
/// for a row that names no show, season or number.
fn episode_row_files(v: &Value) -> Vec<ServerFile> {
    let number = |key| {
        int(v, key)
            .and_then(|n| i32::try_from(n).ok())
            .filter(|n| *n >= 0)
    };
    match (
        text(v, "grandparentRatingKey").filter(|k| is_key(k)),
        number("parentIndex"),
        number("index").filter(|n| *n > 0),
    ) {
        (Some(show), Some(season), Some(episode)) => files(v, &show, Some(season), Some(episode)),
        _ => Vec::new(),
    }
}

/// Inventory pages can omit availability flags. If supplied, a negative
/// or unreadable flag disqualifies that version as proof of coverage.
/// A different version with a complete set of parts is sufficient.
fn readable_episode_version(row: &Value) -> bool {
    list(row, "Media").iter().any(|media| {
        let parts = list(media, "Part");
        !parts.is_empty()
            && parts.iter().all(|part| {
                int(part, "id").is_some_and(|id| id > 0)
                    && part["file"]
                        .as_str()
                        .is_some_and(|path| !path.trim().is_empty())
                    && ["exists", "accessible"].iter().all(|key| {
                        part.get(*key).is_none() || episode::flag(part, key) == Some(true)
                    })
            })
    })
}

/// Add the files of a page of episode rows to `out`: a part listed under several episodes (one
/// file of two episodes) is one file holding each of them. `at`: where each part is in `out`.
fn add_episode_files(
    rows: &[Value],
    out: &mut Vec<ServerFile>,
    at: &mut std::collections::HashMap<i64, usize>,
    unread: &mut std::collections::HashSet<String>,
) {
    for row in rows {
        let parts = episode_row_files(row);
        if parts.is_empty() || !readable_episode_version(row) {
            // Do not let a lucky count mask an explicitly unreadable
            // episode. An unidentifiable row affects the whole section.
            unread.insert(
                text(row, "grandparentRatingKey")
                    .filter(|k| is_key(k))
                    .unwrap_or_default(),
            );
        }
        for file in parts {
            match at.get(&file.id) {
                Some(&i) => {
                    let held = &mut out[i];
                    // A file can carry multiple numbers of a single season.
                    // Do not invent a number under the first season or show.
                    if held.item_key != file.item_key
                        || held.season != file.season
                        || held.path != file.path
                    {
                        unread.insert(held.item_key.clone());
                        unread.insert(file.item_key);
                        continue;
                    }
                    for e in file.episodes {
                        if !held.episodes.contains(&e) {
                            held.episodes.push(e);
                        }
                    }
                    held.episodes.sort_unstable();
                }
                None => {
                    at.insert(file.id, out.len());
                    out.push(file);
                }
            }
        }
    }
}

pub fn artist(v: &Value) -> Option<ServerArtist> {
    Some(ServerArtist {
        rating_key: text(v, "ratingKey")?,
        name: text(v, "title")?,
        genres: tags(v, "Genre"),
        countries: tags(v, "Country"),
        summary: text(v, "summary"),
        thumb: text(v, "thumb"),
        added: unix(v, "addedAt"),
    })
}

pub fn album(v: &Value) -> Option<ServerAlbum> {
    Some(ServerAlbum {
        rating_key: text(v, "ratingKey")?,
        title: text(v, "title")?,
        artist: text(v, "parentTitle"),
        artist_key: text(v, "parentRatingKey"),
        year: int(v, "year").and_then(|y| i32::try_from(y).ok()),
        released: text(v, "originallyAvailableAt"),
        genres: tags(v, "Genre"),
        label: text(v, "studio"),
        added: unix(v, "addedAt"),
        thumb: text(v, "thumb"),
        plays: int(v, "viewCount").unwrap_or(0),
    })
}

pub fn track(v: &Value) -> Option<ServerTrack> {
    let media = list(v, "Media").first().unwrap_or(&Value::Null);
    let part = list(media, "Part").first().unwrap_or(&Value::Null);
    Some(ServerTrack {
        rating_key: text(v, "ratingKey")?,
        album_key: text(v, "parentRatingKey")?,
        number: int(v, "index").and_then(|n| i32::try_from(n).ok()),
        disc: int(v, "parentIndex").and_then(|n| i32::try_from(n).ok()),
        title: text(v, "title").unwrap_or_default(),
        artist: text(v, "originalTitle"),
        duration_ms: int(v, "duration"),
        codec: text(media, "audioCodec"),
        bitrate: int(media, "bitrate"),
        channels: int(media, "audioChannels"),
        container: text(media, "container"),
        size: int(part, "size"),
        file: text(part, "file"),
    })
}

pub fn video(v: &Value) -> Option<ServerVideo> {
    let media = list(v, "Media").first().unwrap_or(&Value::Null);
    let part = list(media, "Part").first().unwrap_or(&Value::Null);
    Some(ServerVideo {
        rating_key: text(v, "ratingKey")?,
        title: text(v, "title").unwrap_or_default(),
        year: int(v, "year").and_then(|y| i32::try_from(y).ok()),
        duration_ms: int(v, "duration").or_else(|| int(media, "duration")),
        codec: text(media, "videoCodec"),
        height: int(media, "height"),
        file: text(part, "file"),
        size: int(part, "size"),
        added: unix(v, "addedAt"),
        thumb: text(v, "thumb"),
        plays: int(v, "viewCount").unwrap_or(0),
    })
}

/// A resolution in the client's words: `4K`, `1080p`, `720p`, `SD`.
pub fn resolution_word(raw: &str) -> Option<String> {
    let t = raw.trim().to_ascii_lowercase();
    match t.as_str() {
        "" => None,
        "4k" | "2160" | "2160p" => Some("4K".to_string()),
        "sd" => Some("SD".to_string()),
        other => {
            let digits = other.trim_end_matches('p');
            if !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) {
                Some(format!("{digits}p"))
            } else {
                Some(raw.trim().to_string())
            }
        }
    }
}

/// One stream's decision in the product's words.
fn decision_word(raw: &str) -> Option<String> {
    let word = match raw.trim().to_ascii_lowercase().as_str() {
        "transcode" => "transcode",
        "copy" | "directstream" | "direct stream" => "direct stream",
        "directplay" | "direct play" => "direct play",
        _ => return None,
    };
    Some(word.to_string())
}

/// The version of an item a session plays: the one the server marks as selected, else the
/// first.
fn selected_media(v: &Value) -> &Value {
    let all = list(v, "Media");
    all.iter()
        .find(|m| m.get("selected").and_then(Value::as_bool) == Some(true))
        .or_else(|| all.first())
        .unwrap_or(&Value::Null)
}

/// An audio channel count as the server writes it: a number, or text holding one.
fn channels(v: &Value, key: &str) -> Option<i32> {
    int(v, key)
        .filter(|n| *n > 0)
        .and_then(|n| i32::try_from(n).ok())
}

/// The audio track a version plays: the selected audio stream (`streamType` 2) of its parts,
/// else its first audio stream.
fn audio_track(media: &Value) -> Option<&Value> {
    let mut audio = list(media, "Part")
        .iter()
        .flat_map(|part| list(part, "Stream"))
        .filter(|s| int(s, "streamType") == Some(2))
        .peekable();
    let first = audio.peek().copied();
    audio.find(|s| flag(s, "selected") == Some(true)).or(first)
}

/// The audio codec and channels of a version: those of the track it plays, else the version's
/// own (the first track's).
fn audio_of(media: &Value) -> (Option<String>, Option<i32>) {
    let track = audio_track(media);
    (
        track
            .and_then(|t| text(t, "codec"))
            .or_else(|| text(media, "audioCodec")),
        track
            .and_then(|t| channels(t, "channels"))
            .or_else(|| channels(media, "audioChannels")),
    )
}

/// How a session's video and audio reach the player, with the resolutions, bitrates, codecs,
/// audio channels and containers. While the server transcodes or changes the container (a
/// transcode session), the session describes what is sent. The file's own codecs then come from
/// the transcode's record of its source where it keeps one. The rest of the file is left for
/// [`MediaServer::item_media`]. The audio is the track played. Plex gives no reason for a
/// transcode.
pub fn delivery(v: &Value) -> Delivery {
    let media = selected_media(v);
    let transcode = v.get("TranscodeSession");
    let stream = |key: &str, present: bool| match transcode {
        Some(t) => text(t, key)
            .and_then(|w| decision_word(&w))
            .or_else(|| present.then(|| "direct play".to_string())),
        None => present.then(|| "direct play".to_string()),
    };
    let has_video = text(media, "videoCodec").is_some()
        || text(media, "videoResolution").is_some()
        || transcode.and_then(|t| text(t, "videoDecision")).is_some();
    let has_audio = text(media, "audioCodec").is_some()
        || transcode.and_then(|t| text(t, "audioDecision")).is_some();
    let video = stream("videoDecision", has_video);
    let audio = stream("audioDecision", has_audio);
    let resolution = text(media, "videoResolution").and_then(|r| resolution_word(&r));
    let bitrate = int(media, "bitrate").filter(|b| *b > 0);
    let transcoded = video.as_deref() == Some("transcode");
    // The session's version describes the file only when nothing is transcoded or repackaged.
    let as_is = transcode.is_none();
    let from_transcode = |key: &str| transcode.and_then(|t| text(t, key));
    let media_video = text(media, "videoCodec");
    let (media_audio, media_channels) = audio_of(media);
    let media_container = text(media, "container");
    Delivery {
        stream_resolution: if transcoded {
            transcode
                .and_then(|t| int(t, "height"))
                .and_then(height_word)
                .or_else(|| resolution.clone())
        } else {
            resolution.clone()
        },
        stream_bitrate: bitrate,
        source_resolution: resolution.filter(|_| as_is),
        source_bitrate: bitrate.filter(|_| as_is),
        source_video_codec: from_transcode("sourceVideoCodec")
            .or_else(|| media_video.clone().filter(|_| as_is)),
        source_audio_codec: from_transcode("sourceAudioCodec")
            .or_else(|| media_audio.clone().filter(|_| as_is)),
        source_audio_channels: media_channels.filter(|_| as_is),
        source_container: media_container.clone().filter(|_| as_is),
        stream_video_codec: from_transcode("videoCodec").or(media_video),
        stream_audio_codec: from_transcode("audioCodec").or(media_audio),
        stream_audio_channels: transcode
            .and_then(|t| channels(t, "audioChannels"))
            .or(media_channels),
        stream_container: from_transcode("container").or(media_container),
        transcode_reasons: Vec::new(),
        video,
        audio,
    }
}

/// A flag as the server writes it: `true`, `1` or `"1"`.
fn flag(v: &Value, key: &str) -> Option<bool> {
    match v.get(key)? {
        Value::Bool(b) => Some(*b),
        Value::Number(n) => n.as_i64().map(|n| n != 0),
        Value::String(s) => match s.trim() {
            "1" => Some(true),
            "0" => Some(false),
            other => other.to_ascii_lowercase().parse::<bool>().ok(),
        },
        _ => None,
    }
}

/// How a session plays: `direct play`, `direct stream` (the container is changed, nothing is
/// encoded again) or `transcode`.
fn decision(v: &Value) -> String {
    let Some(t) = v.get("TranscodeSession") else {
        return "direct play".to_string();
    };
    let video = text(t, "videoDecision").unwrap_or_default();
    let audio = text(t, "audioDecision").unwrap_or_default();
    if video == "transcode" || audio == "transcode" {
        "transcode".to_string()
    } else {
        "direct stream".to_string()
    }
}

pub fn session(v: &Value) -> Option<ServerSession> {
    let duration = int(v, "duration");
    let offset = int(v, "viewOffset");
    let user = v.get("User").unwrap_or(&Value::Null);
    let player = v.get("Player").unwrap_or(&Value::Null);
    let place = v.get("Session").unwrap_or(&Value::Null);
    let local = flag(player, "local")
        .or_else(|| text(place, "location").map(|l| l.eq_ignore_ascii_case("lan")));
    // The address alone, in one form: an IPv4 address mapped into IPv6 as IPv4.
    let address = if local == Some(true) {
        text(player, "address")
    } else {
        text(player, "remotePublicAddress").or_else(|| text(player, "address"))
    }
    .map(crate::core::geoip::address_text);
    Some(ServerSession {
        server: String::new(),
        kind: text(v, "type").unwrap_or_default(),
        title: text(v, "title")?,
        show: text(v, "grandparentTitle"),
        season: int(v, "parentIndex").and_then(|n| i32::try_from(n).ok()),
        episode: int(v, "index").and_then(|n| i32::try_from(n).ok()),
        person: text(user, "title"),
        player: text(player, "title").or_else(|| text(player, "product")),
        state: text(player, "state"),
        progress: match (offset, duration) {
            (Some(o), Some(d)) if d > 0 => Some(((o as f64 / d as f64) * 100.0).clamp(0.0, 100.0)),
            _ => None,
        },
        decision: decision(v),
        rating_key: text(v, "ratingKey"),
        show_key: text(v, "grandparentRatingKey"),
        session_id: text(place, "id").or_else(|| text(v, "sessionKey").map(|k| format!("key-{k}"))),
        account_id: int(user, "id"),
        library_key: text(v, "librarySectionID"),
        year: int(v, "year").and_then(|y| i32::try_from(y).ok()),
        offset_ms: offset,
        duration_ms: duration,
        device: text(player, "device"),
        platform: text(player, "platform"),
        product: text(player, "product"),
        product_version: text(player, "version"),
        platform_version: text(player, "platformVersion"),
        device_id: text(player, "machineIdentifier"),
        local,
        secure: flag(player, "secure"),
        relayed: flag(player, "relayed"),
        address,
        delivery: delivery(v),
        bandwidth: int(place, "bandwidth").filter(|b| *b > 0),
        raw: v.clone(),
    })
}

/// The last part of a server path: `8692` of `/status/sessions/history/8692`.
fn last_part(path: &str) -> Option<String> {
    path.trim_end_matches('/')
        .rsplit('/')
        .next()
        .map(str::to_string)
        .filter(|p| !p.is_empty())
}

/// One entry of the server's history. An entry without an id or a time is left out.
pub fn server_play(v: &Value) -> Option<ServerPlay> {
    let id = text(v, "historyKey")
        .and_then(|k| last_part(&k))
        .and_then(|k| k.parse::<i64>().ok())?;
    let kind = text(v, "type").unwrap_or_default();
    let episode = kind == "episode";
    let year = int(v, "year").or_else(|| {
        (kind == "movie")
            .then(|| text(v, "originallyAvailableAt"))
            .flatten()
            .and_then(|d| d.get(..4).and_then(|y| y.parse().ok()))
    });
    Some(ServerPlay {
        id,
        rating_key: text(v, "ratingKey").or_else(|| text(v, "key").and_then(|k| last_part(&k))),
        show_key: text(v, "grandparentRatingKey")
            .or_else(|| text(v, "grandparentKey").and_then(|k| last_part(&k))),
        title: text(v, "title")?,
        show: text(v, "grandparentTitle"),
        season: episode
            .then(|| int(v, "parentIndex"))
            .flatten()
            .and_then(|n| i32::try_from(n).ok()),
        episode: episode
            .then(|| int(v, "index"))
            .flatten()
            .and_then(|n| i32::try_from(n).ok()),
        year: year.and_then(|y| i32::try_from(y).ok()),
        library_key: text(v, "librarySectionID"),
        viewed_at: unix(v, "viewedAt")?,
        account_id: int(v, "accountID"),
        device_id: int(v, "deviceID"),
        kind,
        raw: v.clone(),
    })
}

/// A page of the server's history, with the number of entries it sent and the size of the
/// whole history.
pub fn history_page(v: &Value) -> ServerPlayPage {
    let c = v.get("MediaContainer").unwrap_or(&Value::Null);
    let sent = metadata(v);
    ServerPlayPage {
        plays: sent.iter().filter_map(server_play).collect(),
        received: sent.len(),
        total: int(c, "totalSize").or_else(|| int(c, "size")).unwrap_or(0),
    }
}

pub fn accounts(v: &Value) -> Vec<ServerAccount> {
    v.get("MediaContainer")
        .map(|c| list(c, "Account"))
        .unwrap_or(&[])
        .iter()
        .filter_map(|a| {
            Some(ServerAccount {
                id: int(a, "id")?,
                name: text(a, "name"),
            })
        })
        .collect()
}

pub fn devices(v: &Value) -> Vec<ServerDevice> {
    v.get("MediaContainer")
        .map(|c| list(c, "Device"))
        .unwrap_or(&[])
        .iter()
        .filter_map(|d| {
            Some(ServerDevice {
                id: int(d, "id")?,
                name: text(d, "name"),
                platform: text(d, "platform"),
            })
        })
        .collect()
}

/// What an item's file is, from its record: resolution, bitrate, codecs, audio channels and
/// container.
pub fn item_media(v: &Value) -> Option<ItemMedia> {
    let item = metadata(v).first()?;
    let media = selected_media(item);
    let (audio_codec, audio_channels) = audio_of(media);
    Some(ItemMedia {
        resolution: text(media, "videoResolution").and_then(|r| resolution_word(&r)),
        bitrate: int(media, "bitrate").filter(|b| *b > 0),
        video_codec: text(media, "videoCodec"),
        audio_codec,
        audio_channels,
        container: text(media, "container"),
    })
}

impl Plex {
    /// `None` when the integration has no address or no token.
    pub fn new(config: &MediaServerConfig, out: Outbound) -> Option<Self> {
        Some(Plex {
            id: config.id.clone(),
            base: config.endpoint()?,
            token: config.secret.clone()?,
            web: WEB_APP.to_string(),
            out,
        })
    }

    /// The same adapter with items opening in the web app at `web`.
    pub fn with_web(mut self, web: &str) -> Plex {
        self.web = web.trim_end_matches('/').to_string();
        self
    }

    fn request(&self, path: &str) -> OutRequest {
        OutRequest::get(format!("{}{path}", self.base))
            .header("X-Plex-Token", self.token.clone())
            .header("Accept", "application/json")
            .header("X-Plex-Product", "Singularr")
            .header("X-Plex-Client-Identifier", format!("singularr-{}", self.id))
    }

    async fn get(&self, what: &'static str, path: &str) -> Result<Value, EngineError> {
        let req = self.request(path);
        let url = format!("{}{path}", self.base);
        let res = self.out.send(req).await?;
        expect_ok(&url, &res)?;
        serde_json::from_slice(&res.body).map_err(|e| EngineError::Decode {
            engine: self.id.clone(),
            what,
            message: e.to_string(),
        })
    }

    fn photo_request(&self, thumb: &str, size: u32) -> OutRequest {
        let size = size.clamp(64, 1200);
        let path = format!(
            "/photo/:/transcode?url={}&width={size}&height={size}&minSize=1&upscale=1",
            encode_component(thumb)
        );
        let url = format!("{}{path}", self.base);
        OutRequest::get(&url)
            .header("X-Plex-Token", self.token.clone())
            .header("Accept", "image/jpeg,image/png,image/webp")
    }

    fn invalid_listing(&self, what: &'static str) -> EngineError {
        EngineError::Decode {
            engine: self.id.clone(),
            what,
            message: "The library listing was incomplete or inconsistent.".into(),
        }
    }

    /// Every item of one type in a section. A short or malformed reply must not retire
    /// catalog holdings. `size` is the current page length, while `totalSize` spans pages.
    async fn all(
        &self,
        what: &'static str,
        section: &str,
        kind: u32,
    ) -> Result<Vec<Value>, EngineError> {
        let ratings = if matches!(kind, TYPE_MOVIE | TYPE_SHOW) {
            "&includeOptionalElements=Rating"
        } else {
            ""
        };
        let mut out = Vec::new();
        self.pages(
            what,
            &format!(
                "/library/sections/{}/all?includeGuids=1&type={kind}",
                encode_component(section)
            ),
            ratings,
            (kind, section),
            MAX_PAGES,
            |items| out.extend_from_slice(items),
        )
        .await?;
        Ok(out)
    }

    /// A section's listing read page by page (`query`, then the page, then `suffix`), each page
    /// handed to `take` as it is read. A short or malformed reply is an error, whatever pages
    /// came before it.
    async fn pages(
        &self,
        what: &'static str,
        query: &str,
        suffix: &str,
        (kind, section): (u32, &str),
        max_pages: usize,
        mut take: impl FnMut(&[Value]) + Send,
    ) -> Result<(), EngineError> {
        let mut read = 0usize;
        let mut expected = None;
        let mut seen = std::collections::HashSet::new();
        let expected_type = match kind {
            TYPE_SHOW => Some("show"),
            TYPE_EPISODE => Some("episode"),
            _ => None,
        };
        let wrong_section = |v: &Value| {
            expected_type.is_some()
                && v.get("librarySectionID").is_some()
                && text(v, "librarySectionID").as_deref() != Some(section)
        };
        for _ in 0..max_pages {
            let start = read;
            let answer = self
                .get(
                    what,
                    &format!(
                        "{query}&X-Plex-Container-Start={start}&X-Plex-Container-Size={PAGE}{suffix}"
                    ),
                )
                .await?;
            let container = answer
                .get("MediaContainer")
                .filter(|v| v.is_object())
                .ok_or_else(|| self.invalid_listing(what))?;
            let items = match container.get("Metadata") {
                Some(Value::Array(items)) => items.as_slice(),
                None if int(container, "size") == Some(0)
                    || int(container, "totalSize") == Some(0) =>
                {
                    &[]
                }
                _ => return Err(self.invalid_listing(what)),
            };
            let total = int(container, "totalSize");
            if wrong_section(container)
                || ["size", "totalSize", "offset"]
                    .iter()
                    .any(|key| container.get(*key).is_some() && int(container, key).is_none())
                || int(container, "offset").is_some_and(|n| usize::try_from(n) != Ok(start))
                || int(container, "size").is_some_and(|n| usize::try_from(n) != Ok(items.len()))
                || expected.zip(total).is_some_and(|(a, b)| a != b)
                || total.is_some_and(|n| n < 0 || n < (start + items.len()) as i64)
                || items.iter().any(|row| {
                    wrong_section(row)
                        || expected_type.is_some_and(|t| {
                            row.get("type").is_some() && text(row, "type").as_deref() != Some(t)
                        })
                        || text(row, "ratingKey").is_none_or(|key| {
                            (matches!(kind, TYPE_MOVIE | TYPE_SHOW | TYPE_EPISODE) && !is_key(&key))
                                || !seen.insert(key)
                        })
                })
            {
                return Err(self.invalid_listing(what));
            }
            expected = expected.or(total);
            read += items.len();
            take(items);
            if expected.is_some_and(|n| n == read as i64)
                || (expected.is_none() && items.len() < PAGE)
            {
                return Ok(());
            }
            if items.is_empty() {
                return Err(self.invalid_listing(what));
            }
        }
        Err(self.invalid_listing(what))
    }
}

#[async_trait]
impl MediaServer for Plex {
    async fn holds_episode(&self, identity: EpisodeIdentity) -> Result<bool, EngineError> {
        self.available_episode(identity).await
    }
    fn id(&self) -> &str {
        &self.id
    }

    fn kind(&self) -> &'static str {
        KIND
    }

    fn keeps_history(&self) -> bool {
        true
    }

    fn item_thumb(&self, rating_key: &str) -> Option<String> {
        is_key(rating_key).then(|| format!("/library/metadata/{rating_key}/thumb"))
    }

    fn item_link(&self, machine_id: Option<&str>, rating_key: &str) -> Option<ItemLink> {
        let machine = machine_id.filter(|m| !m.is_empty())?;
        is_key(rating_key).then(|| item_link(&self.web, machine, rating_key))
    }

    async fn identity(&self) -> Result<ServerIdentity, EngineError> {
        Ok(identity(&self.get("identity", "/").await?))
    }

    async fn sections(&self) -> Result<Vec<ServerSection>, EngineError> {
        sections(&self.get("sections", "/library/sections").await?)
            .ok_or_else(|| self.invalid_listing("sections"))
    }

    async fn items(&self, section: &ServerSection) -> Result<Vec<ServerItem>, EngineError> {
        let kind = if section.kind == "show" {
            TYPE_SHOW
        } else {
            TYPE_MOVIE
        };
        self.all("items", &section.key, kind)
            .await?
            .iter()
            .map(|row| {
                item(row)
                    .filter(|r| r.kind == section.kind && !r.title.trim().is_empty())
                    .ok_or_else(|| self.invalid_listing("items"))
            })
            .collect()
    }

    async fn episode_files(
        &self,
        section: &ServerSection,
    ) -> Result<Option<Vec<ServerFile>>, EngineError> {
        Ok(self.episode_inventory(section).await?.map(|i| i.files))
    }

    async fn episode_inventory(
        &self,
        section: &ServerSection,
    ) -> Result<Option<EpisodeInventory>, EngineError> {
        // Track incomplete shows across all pages while retaining readable files.
        let mut unread = std::collections::HashSet::new();
        let mut out = Vec::new();
        let mut at = std::collections::HashMap::new();
        self.pages(
            "episodes",
            &format!(
                "/library/sections/{}/all?type={TYPE_EPISODE}",
                encode_component(&section.key)
            ),
            "",
            (TYPE_EPISODE, &section.key),
            MAX_EPISODE_PAGES,
            |rows| add_episode_files(rows, &mut out, &mut at, &mut unread),
        )
        .await?;
        let readable_shows = out
            .iter()
            .filter(|f| !unread.contains("") && !unread.contains(&f.item_key))
            .map(|f| f.item_key.clone())
            .collect();
        Ok(Some(EpisodeInventory {
            files: out,
            readable_shows,
        }))
    }

    async fn artists(&self, section: &str) -> Result<Vec<ServerArtist>, EngineError> {
        Ok(self
            .all("artists", section, TYPE_ARTIST)
            .await?
            .iter()
            .filter_map(artist)
            .collect())
    }

    async fn albums(&self, section: &str) -> Result<Vec<ServerAlbum>, EngineError> {
        Ok(self
            .all("albums", section, TYPE_ALBUM)
            .await?
            .iter()
            .filter_map(album)
            .collect())
    }

    async fn tracks(&self, section: &str) -> Result<Vec<ServerTrack>, EngineError> {
        Ok(self
            .all("tracks", section, TYPE_TRACK)
            .await?
            .iter()
            .filter_map(track)
            .collect())
    }

    async fn sessions(&self) -> Result<Vec<ServerSession>, EngineError> {
        let response = self.get("sessions", "/status/sessions").await?;
        let container = response
            .get("MediaContainer")
            .filter(|v| v.is_object())
            .ok_or_else(|| self.invalid_listing("sessions"))?;
        let size = int(container, "size");
        let rows = match container.get("Metadata") {
            Some(Value::Array(items)) => items.as_slice(),
            None if size == Some(0) => &[],
            _ => return Err(self.invalid_listing("sessions")),
        };
        if container.get("size").is_some() && size != i64::try_from(rows.len()).ok() {
            return Err(self.invalid_listing("sessions"));
        }
        Ok(rows
            .iter()
            .filter_map(session)
            .map(|s| ServerSession {
                server: self.id.clone(),
                ..s
            })
            .collect())
    }

    async fn history(&self, start: u32, size: u32) -> Result<ServerPlayPage, EngineError> {
        let size = size.clamp(1, 1000);
        Ok(history_page(
            &self
                .get(
                    "history",
                    &format!(
                        "/status/sessions/history/all?sort=viewedAt:desc&X-Plex-Container-Start={start}&X-Plex-Container-Size={size}"
                    ),
                )
                .await?,
        ))
    }

    async fn accounts(&self) -> Result<Vec<ServerAccount>, EngineError> {
        Ok(accounts(&self.get("accounts", "/accounts").await?))
    }

    async fn devices(&self) -> Result<Vec<ServerDevice>, EngineError> {
        Ok(devices(&self.get("devices", "/devices").await?))
    }

    async fn item_media(&self, rating_key: &str) -> Result<Option<ItemMedia>, EngineError> {
        if !is_key(rating_key) {
            return Ok(None);
        }
        Ok(item_media(
            &self
                .get("item", &format!("/library/metadata/{rating_key}"))
                .await?,
        ))
    }

    async fn videos(&self, section: &str) -> Result<Vec<ServerVideo>, EngineError> {
        Ok(self
            .all("videos", section, TYPE_MOVIE)
            .await?
            .iter()
            .filter_map(video)
            .collect())
    }

    async fn poster(
        &self,
        rating_key: &str,
        size: u32,
    ) -> Result<Option<ServerImage>, EngineError> {
        let Some(thumb) = self.item_thumb(rating_key) else {
            return Ok(None);
        };
        // Limit both the compressed response and concurrent decoder working sets. Keeping
        // the permit inside the blocking task also counts work after client cancellation.
        const MAX_POSTER: usize = 4 * 1024 * 1024;
        static PERMITS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(3);
        let invalid = || EngineError::Decode {
            engine: self.id.clone(),
            what: "poster",
            message: "The server returned an unsupported image.".into(),
        };
        let permit = PERMITS.acquire().await.map_err(|_| invalid())?;
        let req = self.photo_request(&thumb, size);
        let res = self.out.send_limited(req, MAX_POSTER).await?;
        if matches!(res.status, 401 | 403 | 404 | 410) {
            return Ok(None);
        }
        expect_ok(&self.base, &res)?;
        let claimed = res.header("content-type").map(str::to_string);
        let image = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let content_type = raster_poster_type(claimed.as_deref(), &res.body)?;
            Some(ServerImage {
                content_type: content_type.into(),
                bytes: res.body,
            })
        })
        .await
        .map_err(|_| invalid())?
        .ok_or_else(invalid)?;
        Ok(Some(image))
    }

    async fn photo(&self, thumb: &str, size: u32) -> Result<ServerImage, EngineError> {
        let req = self.photo_request(thumb, size);
        let url = req.url.clone();
        let res = self.out.send(req).await?;
        expect_ok(&url, &res)?;
        let content_type = res
            .headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case("content-type"))
            .map(|(_, v)| v.clone())
            .filter(|v| v.starts_with("image/"))
            .unwrap_or_else(|| "image/jpeg".to_string());
        Ok(ServerImage {
            content_type,
            bytes: res.body.to_vec(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_item_can_supply_more_ratings_than_its_two_display_badges() {
        let record = serde_json::json!({"ratingKey":"2","type":"show","title":"Recorded series","Guid":[{"id":"tmdb://42"},{"id":"imdb://tt42"}],"Rating":[
            {"image":"imdb://image.rating","type":"audience","value":8.2},
            {"image":"themoviedb://image.rating","type":"audience","value":7.5},
            {"image":"rottentomatoes://image.rating.ripe","type":"critic","value":9.1},
            {"image":"rottentomatoes://image.rating.upright","type":"audience","value":0.0},
            {"image":"rottentomatoes://image.rating.upright","type":"critic","value":5},
            {"image":"imdb://image.rating","type":"audience","value":11}
        ]});
        let item = item(&record).unwrap();
        let readings = &item.rating_sources;
        assert_eq!(readings.len(), 4);
        assert_eq!(
            (readings[0].source.as_str(), readings[0].score),
            ("imdb", 8.2)
        );
        assert_eq!(
            readings[1].url.as_deref(),
            Some("https://www.themoviedb.org/tv/42")
        );
        use singularr_sdk::model::RtClassification::*;
        assert_eq!((readings[2].score, readings[3].score), (91.0, 0.0));
        assert_eq!(readings[0].classification, None);
        assert_eq!(readings[2].classification, Some(Fresh));
        assert_eq!(readings[3].classification, Some(Upright));
    }

    #[test]
    fn a_provider_listed_twice_leaves_the_other_ids_to_match() {
        // Plex can merge two TMDB entries into one of its own, or list two TVDB ids on a movie.
        // That provider has no single id; the other providers still identify the item.
        let merged = serde_json::json!({"ratingKey":"7","type":"movie","title":"Merged entry","year":2026,"Guid":[
            {"id":"imdb://tt1001"},{"id":"tmdb://1002"},{"id":"tmdb://1003"},{"id":"tvdb://1004"}]});
        let merged = item(&merged).unwrap();
        assert_eq!(
            (merged.imdb.as_deref(), merged.tmdb, merged.tvdb),
            (Some("tt1001"), None, Some(1004))
        );
        assert_eq!(merged.listed.tmdb, vec![1002, 1003]);
        assert!(merged.listed.imdb.is_empty() && merged.listed.tvdb.is_empty());
        let two_tvdb = serde_json::json!({"ratingKey":"8","type":"movie","title":"Two TVDB ids","Guid":[
            {"id":"imdb://tt2001"},{"id":"tmdb://2002"},{"id":"tvdb://2003"},{"id":"tvdb://2004"}]});
        let two_tvdb = item(&two_tvdb).unwrap();
        assert_eq!(
            (two_tvdb.imdb.as_deref(), two_tvdb.tmdb, two_tvdb.tvdb),
            (Some("tt2001"), Some(2002), None)
        );
        assert_eq!(two_tvdb.listed.tvdb, vec![2003, 2004]);
        // The same id twice is one id; an unreadable or zero id is no id.
        let repeated = serde_json::json!({"ratingKey":"9","type":"movie","title":"Repeated","Guid":[
            {"id":"tmdb://5"},{"id":"tmdb://5"},{"id":"tmdb://0"},{"id":"tmdb://x"}]});
        let repeated = item(&repeated).unwrap();
        assert_eq!((repeated.tmdb, repeated.listed.is_empty()), (Some(5), true));
    }
    use crate::core::outbound::recorded::Recorded;
    use crate::core::outbound::{Allowlist, Method};
    use std::sync::Arc;

    const BASE: &str = "http://10.0.0.30:32400";

    fn fixture(name: &str) -> String {
        let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
    }

    #[tokio::test]
    async fn only_accessible_parts_of_the_exact_episode_prove_availability() {
        use serde_json::json;
        let target = json!({"type":"episode","ratingKey":"91","grandparentRatingKey":"90","parentIndex":1,"index":1});
        let other = json!({"type":"episode","ratingKey":"92","grandparentRatingKey":"90","parentIndex":1,"index":2,"Guid":[{"id":"tmdb://81002"},{"id":"tvdb://91002"}]});
        let other_show = json!({"type":"episode","ratingKey":"93","grandparentRatingKey":"99","parentIndex":1,"index":1});
        let part =
            json!({"exists":true,"accessible":1,"size":999,"key":"/library/parts/101/1/file.mkv"});
        for (guid, leaves, parts, status, expected) in [
            (
                "tmdb://42",
                json!([other, target, other_show]),
                json!([part]),
                200,
                Some(true),
            ),
            (
                "tmdb://42",
                json!([other, other_show]),
                json!([part]),
                200,
                Some(false),
            ),
            (
                "tmdb://43",
                json!([target]),
                json!([part]),
                200,
                Some(false),
            ),
            (
                "tmdb://42",
                json!([target]),
                json!([part,{"exists":true,"accessible":false}]),
                200,
                Some(false),
            ),
            ("tmdb://42", json!([target]), json!([]), 200, Some(false)),
            (
                "tmdb://42",
                json!([target]),
                json!([{"size":99,"key":"/library/parts/101/1/file.mkv"}]),
                200,
                None,
            ),
            ("tmdb://42", json!([target]), json!([part]), 401, None),
        ] {
            let recorded = Recorded::new();
            let mut checked = target.clone();
            checked["Media"] = json!([{"Part":parts}]);
            checked["Guid"] = json!([{"id":"tvdb://91001"},{"id":"tmdb://81001"}]);
            for (path, code, body) in [
                (
                    "/library/sections",
                    200,
                    json!({"Directory":[{"key":"2","type":"show"}]}),
                ),
                (
                    "/library/sections/2/all",
                    200,
                    json!({"Metadata":[{"type":"show","ratingKey":"90","Guid":[{"id":guid}]}]}),
                ),
                (
                    "/library/metadata/90/allLeaves",
                    200,
                    json!({"Metadata":leaves}),
                ),
                (
                    "/library/metadata/91?checkFileAvailability=1",
                    status,
                    json!({"Metadata":[checked]}),
                ),
            ] {
                recorded.answer(
                    Method::Get,
                    path,
                    code,
                    &json!({"MediaContainer":body}).to_string(),
                );
            }
            let identity = EpisodeIdentity {
                tmdb_id: 42,
                season: 1,
                episode: 1,
                tmdb_episode_id: Some(81001),
                tvdb_episode_id: Some(91001),
            };
            let held = plex(recorded.clone()).holds_episode(identity).await;
            assert_eq!(held.ok(), expected);
            if expected == Some(true) {
                let adapter = plex(recorded.clone());
                // Same show and ordinals under an alternate ordering, with one conflicting
                // canonical episode id, cannot satisfy the request.
                assert!(
                    !adapter
                        .holds_episode(EpisodeIdentity {
                            tvdb_episode_id: Some(91002),
                            ..identity
                        })
                        .await
                        .unwrap()
                );
                assert!(
                    !adapter
                        .holds_episode(EpisodeIdentity {
                            tmdb_episode_id: Some(81002),
                            ..identity
                        })
                        .await
                        .unwrap()
                );
                assert!(
                    adapter
                        .holds_episode(EpisodeIdentity {
                            tvdb_episode_id: None,
                            ..identity
                        })
                        .await
                        .unwrap()
                );
                assert!(
                    adapter
                        .holds_episode(EpisodeIdentity {
                            tmdb_episode_id: None,
                            ..identity
                        })
                        .await
                        .unwrap()
                );
                checked["Guid"] = json!([{"id":"plex://episode/local"}]);
                recorded.answer_once(
                    Method::Get,
                    "/library/metadata/91?checkFileAvailability=1&includeGuids=1",
                    200,
                    &json!({"MediaContainer":{"Metadata":[checked]}}).to_string(),
                    &[],
                );
                assert!(
                    adapter.holds_episode(identity).await.is_err(),
                    "missing canonical evidence is unconfirmed"
                );
            }
            assert!(
                recorded
                    .urls_seen()
                    .iter()
                    .all(|url| !url.contains("/metadata/92") && !url.contains("/metadata/93"))
            );
        }
    }

    #[tokio::test]
    async fn provider_episode_under_an_alternate_native_order_requires_current_detail_and_media() {
        use serde_json::json;
        let identity = EpisodeIdentity {
            tmdb_id: 42,
            season: 1,
            episode: 1,
            tmdb_episode_id: Some(81001),
            tvdb_episode_id: Some(91001),
        };
        let alternate = json!({"type":"episode","ratingKey":"93","grandparentRatingKey":"90","parentIndex":3,"index":7,"Guid":[{"id":"tvdb://91001"}]});
        let neighbor = json!({"type":"episode","ratingKey":"91","grandparentRatingKey":"90","parentIndex":1,"index":1,"Guid":[{"id":"tvdb://91002"}]});
        let other_show = json!({"type":"episode","ratingKey":"92","grandparentRatingKey":"99","parentIndex":3,"index":7,"Guid":[{"id":"tvdb://91001"}]});
        let mut checked = alternate.clone();
        checked["Guid"] = json!([{"id":"tmdb://81001"},{"id":"tvdb://91001"}]);
        checked["Media"] = json!([{"Part":[{"exists":true,"accessible":true,"size":999,"key":"/library/parts/81/file.mkv"}]}]);
        for (field, value, expected) in [
            ("index", json!(7), Some(true)),
            ("parentIndex", json!(1), None),
            ("grandparentRatingKey", json!("99"), None),
            ("ratingKey", json!("92"), None),
            (
                "Guid",
                json!([{"id":"tmdb://81001"},{"id":"tvdb://91002"}]),
                None,
            ),
            (
                "Media",
                json!([{"Part":[{"exists":false,"accessible":false}]}]),
                Some(false),
            ),
        ] {
            let recorded = Recorded::new();
            let mut detail = checked.clone();
            detail[field] = value;
            for (path, body) in [
                (
                    "/library/sections",
                    json!({"Directory":[{"key":"2","type":"show"}]}),
                ),
                (
                    "/library/sections/2/all",
                    json!({"Metadata":[{"type":"show","ratingKey":"90","Guid":[{"id":"tmdb://42"}]}]}),
                ),
                (
                    "/library/metadata/90/allLeaves?includeGuids=1",
                    json!({"Metadata":[neighbor,other_show,alternate]}),
                ),
                (
                    "/library/metadata/93?checkFileAvailability=1&includeGuids=1",
                    json!({"Metadata":[detail]}),
                ),
            ] {
                recorded.answer(
                    Method::Get,
                    path,
                    200,
                    &json!({"MediaContainer":body}).to_string(),
                );
            }
            assert_eq!(
                plex(recorded.clone()).holds_episode(identity).await.ok(),
                expected,
                "{field}"
            );
            assert!(
                recorded
                    .urls_seen()
                    .iter()
                    .all(|u| !u.contains("/metadata/91?") && !u.contains("/metadata/92?"))
            );
        }
    }

    #[tokio::test]
    async fn resolve_unidentified_leaves_in_a_bounded_number_of_native_detail_reads() {
        use serde_json::json;
        let wanted = EpisodeIdentity {
            tmdb_id: 42,
            season: 1,
            episode: 1,
            tmdb_episode_id: None,
            tvdb_episode_id: Some(91001),
        };
        for (count, matching, expected, reads) in [
            (4, 2, Some(true), 2),
            (4, 0, Some(false), 4),
            (12, 12, None, 8),
            (12, 1, Some(true), 1),
        ] {
            let recorded = Recorded::new();
            let mut leaves = Vec::new();
            // The requested ordinal has the last key; it must be checked before other unknown ordinals.
            for index in 1..=count {
                let key = if index == 1 { 999 } else { 100 + index };
                let leaf = json!({"type":"episode","ratingKey":key.to_string(),"grandparentRatingKey":"90","parentIndex":if index==1 {1} else {3},"index":index});
                leaves.push(leaf.clone());
                let mut detail = leaf;
                detail["Guid"] = json!([{"id":format!("tvdb://{}",if index==matching {91001} else {92000+index})}]);
                detail["Media"] = json!([{"Part":[{"exists":true,"accessible":true,"size":99,"key":"/library/parts/81/file.mkv"}]}]);
                recorded.answer(
                    Method::Get,
                    &format!("/library/metadata/{key}?checkFileAvailability=1&includeGuids=1"),
                    200,
                    &json!({"MediaContainer":{"Metadata":[detail]}}).to_string(),
                );
            }
            for (path, body) in [
                (
                    "/library/sections",
                    json!({"Directory":[{"key":"2","type":"show"}]}),
                ),
                (
                    "/library/sections/2/all",
                    json!({"Metadata":[{"type":"show","ratingKey":"90","Guid":[{"id":"tmdb://42"}]}]}),
                ),
                (
                    "/library/metadata/90/allLeaves?includeGuids=1",
                    json!({"Metadata":leaves}),
                ),
            ] {
                recorded.answer(
                    Method::Get,
                    path,
                    200,
                    &json!({"MediaContainer":body}).to_string(),
                );
            }
            let held = plex(recorded.clone()).holds_episode(wanted).await;
            assert_eq!(held.ok(), expected, "match at {matching} of {count}");
            let urls = recorded.urls_seen();
            let details: Vec<_> = urls
                .iter()
                .filter(|u| u.contains("checkFileAvailability=1"))
                .collect();
            assert_eq!(details.len(), reads);
            assert!(
                details[0].contains("/999?"),
                "requested native ordinal checked first"
            );
        }
    }

    #[tokio::test]
    async fn an_unidentifiable_show_keeps_a_missing_show_inconclusive() {
        use serde_json::json;
        let identity = EpisodeIdentity {
            tmdb_id: 42,
            season: 1,
            episode: 1,
            tmdb_episode_id: Some(81001),
            tvdb_episode_id: None,
        };
        for (guids, expected) in [
            (json!([{"id":"tmdb://43"}]), Some(false)),
            (json!([]), None),
            (json!([{"id":"tvdb://42"}]), None),
            (json!([{"id":"tmdb://0"}]), None),
            (json!([{"id":"tmdb://42"},{"id":"tmdb://43"}]), None),
        ] {
            let recorded = Recorded::new();
            for (path, body) in [
                (
                    "/library/sections",
                    json!({"Directory":[{"key":"2","type":"show"}]}),
                ),
                (
                    "/library/sections/2/all",
                    json!({"Metadata":[{"type":"show","ratingKey":"90","Guid":guids}]}),
                ),
            ] {
                recorded.answer(
                    Method::Get,
                    path,
                    200,
                    &json!({"MediaContainer":body}).to_string(),
                );
            }
            let held = plex(recorded.clone()).holds_episode(identity).await;
            assert_eq!(held.ok(), expected);
            assert_eq!(recorded.urls_seen().len(), 2);
        }
    }

    #[tokio::test]
    async fn another_library_with_an_unidentified_show_preserves_a_missing_copy() {
        use serde_json::json;
        let recorded = Recorded::new();
        for (path, body) in [
            (
                "/library/sections",
                json!({"Directory":[{"key":"2","type":"show"},{"key":"3","type":"show"}]}),
            ),
            (
                "/library/sections/2/all",
                json!({"Metadata":[{"type":"show","ratingKey":"90","Guid":[{"id":"tmdb://42"}]}]}),
            ),
            ("/library/metadata/90/allLeaves", json!({"size":0})),
            (
                "/library/sections/3/all",
                json!({"Metadata":[{"type":"show","ratingKey":"100"}]}),
            ),
        ] {
            recorded.answer(
                Method::Get,
                path,
                200,
                &json!({"MediaContainer":body}).to_string(),
            );
        }
        let identity = EpisodeIdentity {
            tmdb_id: 42,
            season: 1,
            episode: 1,
            tmdb_episode_id: Some(81001),
            tvdb_episode_id: None,
        };
        assert!(
            plex(recorded.clone())
                .holds_episode(identity)
                .await
                .is_err()
        );
        assert!(
            !recorded
                .urls_seen()
                .iter()
                .any(|u| u.contains("/metadata/100"))
        );
    }

    /// The files of a movie row and of the episode listing: each part with its version's facts,
    /// a part listed under two episodes one file of both, a row with no part or no place none.
    #[tokio::test]
    async fn the_files_of_movies_and_episodes_are_each_part_once() {
        use serde_json::json;
        let movie = json!({"ratingKey":"1605","type":"movie","title":"Second","editionTitle":"Director's Cut",
            "addedAt":1765000100,"Media":[{"width":1920,"height":1080,"videoCodec":"h264","audioCodec":"dca",
            "audioProfile":"ma","audioChannels":6,"videoFrameRate":"24p","container":"mkv",
            "Part":[{"id":26051,"file":"/m/Second.mkv","size":3,"duration":7200000,
                "Stream":[{"streamType":2,"language":"English"},{"streamType":2,"language":"english"},
                          {"streamType":3,"language":"Spanish"}]},
                    {"file":"/m/no-id.mkv"}]}]});
        let read = item(&movie).unwrap();
        let files = read.files.unwrap();
        assert_eq!(files.len(), 1);
        let f = &files[0];
        assert_eq!(
            (
                f.id,
                f.item_key.as_str(),
                f.path.as_str(),
                f.size,
                f.edition.as_deref()
            ),
            (
                26051,
                "1605",
                "/m/Second.mkv",
                Some(3),
                Some("Director's Cut")
            )
        );
        assert_eq!(
            (
                f.width,
                f.height,
                f.audio_profile.as_deref(),
                f.audio_channels
            ),
            (Some(1920), Some(1080), Some("ma"), Some(6))
        );
        assert_eq!(
            (f.audio_languages.clone(), f.subtitle_languages.clone()),
            (vec!["English".to_string()], vec!["Spanish".to_string()])
        );
        let show = json!({"ratingKey":"1396","type":"show","title":"Show"});
        assert_eq!(item(&show).unwrap().files, None);
        let bare = json!({"ratingKey":"1606","type":"movie","title":"Bare"});
        assert_eq!(item(&bare).unwrap().files, Some(vec![]));
        let part = |id: i64| json!([{"Part":[{"id":id,"file":format!("/t/{id}.mkv")}]}]);
        let rows = [
            json!({"ratingKey":"11","grandparentRatingKey":"1396","parentIndex":2,"index":2,"Media":part(7)}),
            json!({"ratingKey":"12","grandparentRatingKey":"1396","parentIndex":2,"index":1,"Media":part(7)}),
            json!({"ratingKey":"13","grandparentRatingKey":"1396","parentIndex":1,"index":1,"Media":part(8)}),
            json!({"ratingKey":"14","grandparentRatingKey":"1396","parentIndex":1,"index":2}),
            json!({"ratingKey":"15","parentIndex":1,"index":3,"Media":part(9)}),
            json!({"ratingKey":"16","grandparentRatingKey":"1396","parentIndex":0,"index":1,"Media":part(10)}),
        ];
        let (mut out, mut at) = (Vec::new(), std::collections::HashMap::new());
        let mut unread = std::collections::HashSet::new();
        add_episode_files(&rows, &mut out, &mut at, &mut unread);
        assert!(unread.contains("1396") && unread.contains(""));
        let read: Vec<(i64, &str, Option<i32>, Vec<i32>)> = out
            .iter()
            .map(|f| (f.id, f.item_key.as_str(), f.season, f.episodes.clone()))
            .collect();
        assert_eq!(
            read,
            vec![
                (7, "1396", Some(2), vec![1, 2]),
                (8, "1396", Some(1), vec![1]),
                (10, "1396", Some(0), vec![1])
            ]
        );
    }

    /// The measure of the read (GitHub #20): 10,000 movies are read in the 20 calls the pass
    /// sends today, their files in the same answers; 50,000 episodes in 100 more calls, mapped
    /// page by page. The time is this adapter's own over recorded answers, in the build that
    /// runs the test; Plex's time to answer is not in it.
    #[tokio::test]
    async fn movies_and_episodes_are_read_in_twenty_and_a_hundred_calls() {
        fn page(kind: &str, start: usize, total: usize, row: impl Fn(usize) -> String) -> String {
            let rows: Vec<String> = (start..(start + PAGE).min(total)).map(row).collect();
            format!(
                r#"{{"MediaContainer":{{"size":{},"totalSize":{total},"offset":{start},"librarySectionID":"{kind}","Metadata":[{}]}}}}"#,
                rows.len(),
                rows.join(",")
            )
        }
        let media = |n: usize| {
            format!(
                r#""Media":[{{"id":{n},"duration":2700000,"bitrate":9800,"width":1920,"height":1080,"audioChannels":6,"audioCodec":"eac3","videoCodec":"hevc","videoResolution":"1080","container":"mkv","videoFrameRate":"24p","Part":[{{"id":{n},"key":"/library/parts/{n}/1/file.mkv","duration":2700000,"file":"/data/library/Title {n}/Title.{n}.1080p.WEB-DL.x265-GRP.mkv","size":4294967296,"container":"mkv"}}]}}]"#
            )
        };
        let recorded = Recorded::new();
        let (movies, episodes) = (10_000, 50_000);
        for start in (0..movies).step_by(PAGE) {
            recorded.answer(
                Method::Get,
                &format!("type={TYPE_MOVIE}&X-Plex-Container-Start={start}&"),
                200,
                &page("1", start, movies, |n| {
                    format!(
                        r#"{{"ratingKey":"{}","type":"movie","title":"Title {n}","year":2001,"addedAt":1765000000,"Guid":[{{"id":"tmdb://{}"}}],{}}}"#,
                        n + 1,
                        n + 1,
                        media(n + 1)
                    )
                }),
            );
        }
        for start in (0..episodes).step_by(PAGE) {
            recorded.answer(
                Method::Get,
                &format!("type={TYPE_EPISODE}&X-Plex-Container-Start={start}&"),
                200,
                &page("2", start, episodes, |n| {
                    format!(
                        r#"{{"ratingKey":"{}","type":"episode","title":"Episode","grandparentRatingKey":"{}","parentIndex":{},"index":{},"addedAt":1765000000,{}}}"#,
                        100_000 + n,
                        1 + n / 100,
                        1 + (n % 100) / 10,
                        1 + n % 10,
                        media(100_000 + n)
                    )
                }),
            );
        }
        let plex = plex(recorded.clone());
        let section = |key: &str, kind: &str| ServerSection {
            key: key.into(),
            kind: kind.into(),
            title: "Section".into(),
            agent: None,
            locations: vec![],
        };
        let clock = std::time::Instant::now();
        let listed = plex.items(&section("1", "movie")).await.unwrap();
        let movies_took = clock.elapsed();
        let movie_calls = recorded.urls_seen().len();
        let files: usize = listed
            .iter()
            .map(|i| i.files.as_ref().map_or(0, Vec::len))
            .sum();
        assert_eq!((listed.len(), files, movie_calls), (movies, movies, 20));
        let clock = std::time::Instant::now();
        let held = plex
            .episode_files(&section("2", "show"))
            .await
            .unwrap()
            .unwrap();
        let episodes_took = clock.elapsed();
        let episode_calls = recorded.urls_seen().len() - movie_calls;
        assert_eq!((held.len(), episode_calls), (episodes, 100));
        assert!(
            recorded
                .urls_seen()
                .iter()
                .filter(|u| u.contains("type=4"))
                .all(|u| !u.contains("includeGuids")),
            "the episodes are listed without their ids"
        );
        println!(
            "MEASURE movies={movies} calls={movie_calls} took_ms={} episodes={episodes} calls={episode_calls} took_ms={}",
            movies_took.as_millis(),
            episodes_took.as_millis()
        );
    }

    /// The adapter over recorded answers, held to the calls it declares.
    fn plex(recorded: Arc<Recorded>) -> Plex {
        let mut allow = Allowlist::default();
        allow.allow_integration("plex", BASE, calls()).unwrap();
        let config = MediaServerConfig {
            id: "plex".to_string(),
            kind: crate::core::config::MediaServerKind::Plex,
            url: Some(BASE.to_string()),
            secret: Some("test-token".to_string()),
            web_url: None,
        };
        Plex::new(&config, Outbound::with_transport(allow, recorded)).unwrap()
    }

    /// The one write: a section of this server and a clean folder inside its locations, read live;
    /// any other section, a folder outside, a `..` or an encoded part sends no refresh. The
    /// allowlist still refuses every other write, and the refresh itself under read access.
    #[tokio::test]
    async fn the_scan_is_one_section_s_refresh_of_a_folder_inside_it_and_nothing_else() {
        use crate::core::outbound::Access;
        let recorded = Recorded::new();
        recorded.answer(
            Method::Get,
            &format!("{BASE}/library/sections"),
            200,
            r#"{"MediaContainer":{"size":2,"Directory":[
                {"key":"1","type":"movie","title":"Films","Location":[{"path":"/data/movies"}]},
                {"key":"2","type":"show","title":"Shows","Location":[{"path":"/data/tv/"}]}]}}"#,
        );
        recorded.answer(
            Method::Get,
            &format!("{BASE}/library/sections/1/refresh"),
            200,
            "",
        );
        let mut allow = Allowlist::default();
        allow.allow_integration("plex", BASE, calls()).unwrap();
        let switch = allow.switch("plex").unwrap();
        let config = MediaServerConfig {
            id: "plex".to_string(),
            kind: crate::core::config::MediaServerKind::Plex,
            url: Some(BASE.to_string()),
            secret: Some("test-token".to_string()),
            web_url: None,
        };
        let plex = Plex::new(
            &config,
            Outbound::with_transport(allow.clone(), recorded.clone()),
        )
        .unwrap();
        let refreshes = || {
            recorded
                .urls_seen()
                .into_iter()
                .filter(|u| u.contains("/refresh"))
                .collect::<Vec<_>>()
        };
        // Read access: the exact forms are refused at the allowlist, after the live read.
        assert!(matches!(
            plex.scan("1", Some("/data/movies/Film (1999)")).await,
            Err(NotScanned::Failed(_))
        ));
        assert!(matches!(
            plex.scan("1", None).await,
            Err(NotScanned::Failed(_))
        ));
        assert!(refreshes().is_empty());
        assert!(
            allow
                .check(Method::Get, &format!("{BASE}/library/sections/1/refresh"))
                .is_err()
        );
        switch.set(Access::Act);
        for (section, folder, why) in [
            ("3", "/data/movies/Film (1999)", NOT_THIS_SECTION),
            ("x1", "/data/movies/Film (1999)", NOT_THIS_SECTION),
            ("1", "/data/tv/Show", OUTSIDE),
            ("1", "/data/movies-old/Film", OUTSIDE),
            ("1", "/data/movies/../tv/Show", OUTSIDE),
            ("1", "/data/movies/%2e%2e/tv/Show", OUTSIDE),
            ("1", "/data/movies/%2E%2E%2Ftv", OUTSIDE),
            ("1", "/data/movies/a%2Fb", OUTSIDE),
            ("1", "data/movies/Film", OUTSIDE),
            ("2", "/data/movies/Film (1999)", OUTSIDE),
        ] {
            match plex.scan(section, Some(folder)).await {
                Err(NotScanned::Refused(refused)) => assert_eq!(refused, why, "{folder}"),
                other => panic!("{section} {folder}: {other:?}"),
            }
        }
        // The whole section: only a section of this server.
        for section in ["3", "x1"] {
            match plex.scan(section, None).await {
                Err(NotScanned::Refused(refused)) => assert_eq!(refused, NOT_THIS_SECTION),
                other => panic!("{section}: {other:?}"),
            }
        }
        assert!(refreshes().is_empty(), "nothing but reads was sent");
        plex.scan("1", Some("/data/movies/Film (1999)"))
            .await
            .unwrap();
        plex.scan("1", Some("/data/movies/100% Wolf (2020)"))
            .await
            .unwrap();
        plex.scan("1", None).await.unwrap();
        assert_eq!(
            refreshes(),
            [
                format!(
                    "{BASE}/library/sections/1/refresh?path=%2Fdata%2Fmovies%2FFilm%20%281999%29"
                ),
                format!(
                    "{BASE}/library/sections/1/refresh?path=%2Fdata%2Fmovies%2F100%25%20Wolf%20%282020%29"
                ),
                format!("{BASE}/library/sections/1/refresh"),
            ]
        );
        assert!(
            allow
                .check(Method::Get, &format!("{BASE}/library/sections/1/refresh"))
                .is_ok()
        );
        // Every other write stays refused, act or not.
        for path in [
            "/library/sections/1/refresh?path=",
            "/library/sections/1/refresh?path=%2Fdata%2Fmovies&force=1",
            "/library/sections/1/refresh?path=%2Fa&path=%2Fb",
            "/library/sections/1/refresh?force=1",
            "/library/sections/1/refresh/",
            "/library/metadata/109882/refresh?path=%2Fdata",
            "/library/metadata/109882/refresh",
            "/library/sections/all/refresh?path=%2Fdata",
            "/library/sections/all/refresh",
            "/library/sections/1/emptyTrash",
            "/library/optimize",
        ] {
            assert!(
                allow.check(Method::Get, &format!("{BASE}{path}")).is_err(),
                "{path} must be refused"
            );
        }
        for method in [Method::Post, Method::Put, Method::Delete] {
            for path in [
                "/library/sections/1/refresh?path=%2Fdata",
                "/library/sections/1/refresh",
            ] {
                assert!(
                    allow.check(method, &format!("{BASE}{path}")).is_err(),
                    "{path}"
                );
            }
        }
    }

    /// Plex starts work on some GETs: the adapter's own paths pass, those do not.
    #[tokio::test]
    async fn plex_is_sent_its_declared_reads_and_nothing_else() {
        let mut allow = Allowlist::default();
        allow.allow_integration("plex", BASE, calls()).unwrap();
        for path in [
            "/",
            "/library/sections",
            "/library/sections/6/all?includeGuids=1&type=9&X-Plex-Container-Start=0",
            "/status/sessions",
            "/status/sessions/history/all?sort=viewedAt:desc",
            "/accounts",
            "/devices",
            "/library/metadata/109882",
            "/photo/:/transcode?url=%2Flibrary%2Fmetadata%2F1%2Fthumb&width=300",
        ] {
            assert!(
                allow.check(Method::Get, &format!("{BASE}{path}")).is_ok(),
                "{path}"
            );
        }
        for path in [
            "/library/sections/1/refresh",
            "/:/scrobble?key=109882&identifier=com.plexapp.plugins.library",
            "/:/unscrobble?key=109882",
            "/library/optimize",
            "/butler/StartTasks",
            "/library/metadata/109882/refresh",
            "/library/sections/1/emptyTrash",
        ] {
            assert!(
                allow.check(Method::Get, &format!("{BASE}{path}")).is_err(),
                "{path} must be refused"
            );
        }
        for method in [Method::Post, Method::Put, Method::Delete] {
            assert!(
                allow
                    .check(method, &format!("{BASE}/library/sections"))
                    .is_err()
            );
        }
        // An image goes through the declared transcoder; a key Plex cannot have makes none.
        let recorded = Recorded::new();
        recorded.answer_with(
            Method::Get,
            &format!("{BASE}/photo/:/transcode"),
            200,
            "jpeg",
            &[("content-type", "image/jpeg")],
        );
        let p = plex(recorded.clone());
        let thumb = p.item_thumb("29499").unwrap();
        assert_eq!(thumb, "/library/metadata/29499/thumb");
        let image = p.photo(&thumb, 200).await.unwrap();
        assert_eq!(image.content_type, "image/jpeg");
        assert!(p.item_thumb("1/../x").is_none() && p.item_thumb("").is_none());
        // An item opens in Plex's web app by the server's machine identifier.
        let link = p.item_link(Some("abc123"), "77").unwrap();
        assert_eq!(link.key, "/library/metadata/77");
        assert_eq!(
            link.url,
            "https://app.plex.tv/desktop/#!/server/abc123/details?key=%2Flibrary%2Fmetadata%2F77"
        );
        assert!(p.item_link(None, "77").is_none());
        let other = plex(Recorded::new()).with_web("https://plex.example.org/web/");
        assert!(
            other
                .item_link(Some("abc123"), "77")
                .unwrap()
                .url
                .starts_with("https://plex.example.org/web/#!/server/abc123/")
        );
        assert_eq!((p.kind(), p.keeps_history()), ("plex", true));
    }

    #[tokio::test]
    async fn native_posters_require_a_matching_raster_type_and_bound_the_response() {
        let png = include_bytes!("../../tests/fixtures/native_poster.png");
        assert_eq!(
            raster_poster_type(Some("image/png; charset=binary"), png),
            Some("image/png")
        );
        for (format, mime) in [
            (image::ImageFormat::Jpeg, "image/jpeg"),
            (image::ImageFormat::WebP, "image/webp"),
        ] {
            let mut buffer = std::io::Cursor::new(Vec::new());
            image::DynamicImage::new_rgb8(2, 1)
                .write_to(&mut buffer, format)
                .unwrap();
            assert_eq!(raster_poster_type(Some(mime), buffer.get_ref()), Some(mime));
        }
        for claimed in [Some("image/jpeg"), Some("image/svg+xml"), None] {
            assert_eq!(raster_poster_type(claimed, png), None);
        }
        assert_eq!(raster_poster_type(Some("image/png"), &png[..16]), None);
        let mut corrupt = png.to_vec();
        let idat = corrupt
            .windows(4)
            .position(|chunk| chunk == b"IDAT")
            .unwrap();
        corrupt[idat + 6] ^= 0xff;
        assert_eq!(raster_poster_type(Some("image/png"), &corrupt), None);
        let mut oversized = png.to_vec();
        oversized[16..20].copy_from_slice(&50000_u32.to_be_bytes());
        assert_eq!(raster_poster_type(Some("image/png"), &oversized), None);
        let recorded = Recorded::new();
        recorded.answer_bytes_with(
            Method::Get,
            "/photo/:/transcode",
            200,
            &vec![0; 4 * 1024 * 1024 + 1],
            &[("content-type", "image/png")],
        );
        let server = plex(recorded.clone());
        assert!(server.poster("invalid", 100).await.unwrap().is_none());
        assert!(recorded.calls_sent().is_empty());
        assert!(matches!(
            server.poster("7", 1201).await,
            Err(EngineError::Outbound(
                crate::core::outbound::OutboundError::TooLarge { limit: 4194304, .. }
            ))
        ));
        assert!(recorded.calls_sent()[0].url.contains("width=1200"));
    }

    #[test]
    fn only_complete_section_directories_are_authoritative() {
        use serde_json::json;
        let movie = json!({"key":"1","title":"Movies","type":"movie"});
        let photos = json!({"key":"2","title":"Photos","type":"photo"});
        for container in [
            json!({"size":2,"Directory":[movie]}),
            json!({"size":2,"Directory":[movie,{"key":"2"}]}),
            json!({"size":2,"Directory":[movie,movie]}),
            json!({"size":"bad","Directory":[]}),
            json!({"size":1}),
            json!({"Directory":null}),
        ] {
            assert!(
                sections(&json!({"MediaContainer":container})).is_none(),
                "{container}"
            );
        }
        assert_eq!(
            sections(&json!({"MediaContainer":{"size":0}}))
                .unwrap()
                .len(),
            0
        );
        assert_eq!(
            sections(&json!({"MediaContainer":{"size":2,"Directory":[movie,photos]}}))
                .unwrap()
                .len(),
            2
        );
    }

    #[tokio::test]
    async fn incomplete_movie_pages_fail_before_inventory_reconciliation() {
        let recorded = Recorded::new();
        let uri = format!("{BASE}/library/sections/1/all?includeGuids=1&type=1");
        recorded.answer(
            Method::Get,
            &uri,
            200,
            r#"{"MediaContainer":{"size":0,"totalSize":1,"Metadata":[]}}"#,
        );
        assert!(plex(recorded).all("items", "1", TYPE_MOVIE).await.is_err());
    }

    #[tokio::test]
    async fn the_server_its_sections_and_items_are_read_with_get_alone() {
        let recorded = Recorded::new();
        recorded.answer(
            Method::Get,
            &format!("{BASE}/"),
            200,
            &fixture("plex_root.json"),
        );
        recorded.answer(
            Method::Get,
            &format!("{BASE}/library/sections"),
            200,
            &fixture("plex_library_sections.json"),
        );
        recorded.answer(
            Method::Get,
            &format!("{BASE}/library/sections/1/all?includeGuids=1&type=1"),
            200,
            &fixture("plex_section_movies.json"),
        );
        recorded.answer(
            Method::Get,
            &format!("{BASE}/status/sessions"),
            200,
            &fixture("plex_sessions.json"),
        );
        let p = plex(recorded.clone());
        let id = p.identity().await.unwrap();
        assert_eq!(
            (id.name.as_str(), id.version.as_deref(), id.plex_pass),
            ("Home Server", Some("1.43.5.11079-b3b13e506"), true)
        );
        assert_eq!(id.machine_id.as_deref(), Some("0123456789abcdef"));
        let s = p.sections().await.unwrap();
        assert_eq!(s.len(), 4);
        assert_eq!(
            (
                s[0].key.as_str(),
                s[0].kind.as_str(),
                s[0].locations.clone()
            ),
            (
                "1",
                "movie",
                vec!["/4kmovies".to_string(), "/movies".to_string()]
            )
        );
        let items = p.items(&s[0]).await.unwrap();
        assert_eq!(items.len(), 2);
        let burbs = &items[0];
        assert_eq!(
            (burbs.tmdb, burbs.imdb.as_deref(), burbs.critic_rating),
            (Some(11974), Some("tt0096734"), Some(5.7))
        );
        assert_eq!(
            burbs.critic_image.as_deref(),
            Some("rottentomatoes://image.rating.rotten")
        );
        assert_eq!(items[1].edition.as_deref(), Some("Open Matte"));
        assert_eq!(items[1].plays, 3);
        assert!(items[1].last_played.is_some());
        let sessions = p.sessions().await.unwrap();
        assert_eq!(sessions.len(), 2);
        assert!(sessions.iter().all(|s| s.server == "plex"));
        assert_eq!(
            (sessions[0].person.as_deref(), sessions[0].decision.as_str()),
            (Some("friend"), "transcode")
        );
        assert_eq!(sessions[0].progress.map(|p| p.round()), Some(50.0));
        assert_eq!(sessions[1].decision, "direct play");
        assert_eq!(sessions[1].show.as_deref(), Some("Breaking Bad"));
        assert!(recorded.methods_seen().iter().all(|m| *m == Method::Get));
        // The token travels in the header, never in the address.
        assert!(
            recorded
                .urls_seen()
                .iter()
                .all(|u| !u.contains("test-token"))
        );
    }

    #[tokio::test]
    async fn music_is_read_as_artists_albums_and_tracks() {
        let recorded = Recorded::new();
        for (kind, file) in [
            (TYPE_ARTIST, "plex_music_artists.json"),
            (TYPE_ALBUM, "plex_music_albums.json"),
            (TYPE_TRACK, "plex_music_tracks.json"),
        ] {
            recorded.answer(
                Method::Get,
                &format!("{BASE}/library/sections/6/all?includeGuids=1&type={kind}"),
                200,
                &fixture(file),
            );
        }
        let p = plex(recorded);
        let artists = p.artists("6").await.unwrap();
        assert_eq!(artists[0].name, "+44");
        assert_eq!(artists[0].genres, vec!["Pop/Rock"]);
        let albums = p.albums("6").await.unwrap();
        assert_eq!(
            (
                albums[0].title.as_str(),
                albums[0].label.as_deref(),
                albums[0].year
            ),
            (
                "When Your Heart Stops Beating",
                Some("Interscope Records"),
                Some(2006)
            )
        );
        assert_eq!(albums[0].artist_key.as_deref(), Some("120209"));
        assert!(albums[0].thumb.is_some() && albums[1].thumb.is_none());
        let tracks = p.tracks("6").await.unwrap();
        assert_eq!(
            (
                tracks[0].codec.as_deref(),
                tracks[0].bitrate,
                tracks[0].album_key.as_str()
            ),
            (Some("mp3"), Some(320), "120210")
        );
        assert!(tracks[0].file.as_deref().unwrap().ends_with(".mp3"));
    }

    #[test]
    fn a_plain_video_is_read_with_its_file() {
        let v = video(&serde_json::json!({
            "ratingKey": "29499", "title": "1986 - montana", "year": 1986, "duration": 3720000,
            "addedAt": 1695674537, "thumb": "/library/metadata/29499/thumb/1",
            "Media": [{"videoCodec": "h264", "height": 480,
                       "Part": [{"file": "/homemovies/1986 - montana.mp4", "size": 1197602196}]}]
        }))
        .unwrap();
        assert_eq!(
            (v.rating_key.as_str(), v.duration_ms, v.height),
            ("29499", Some(3_720_000), Some(480))
        );
        assert_eq!(v.file.as_deref(), Some("/homemovies/1986 - montana.mp4"));
        assert!(v.added.is_some() && v.thumb.is_some());
    }

    #[tokio::test]
    async fn the_history_its_accounts_and_devices_are_read_with_get_alone() {
        let recorded = Recorded::new();
        recorded.answer(
            Method::Get,
            &format!("{BASE}/status/sessions/history/all"),
            200,
            &fixture("plex_history.json"),
        );
        recorded.answer(
            Method::Get,
            &format!("{BASE}/accounts"),
            200,
            &fixture("plex_accounts.json"),
        );
        recorded.answer(
            Method::Get,
            &format!("{BASE}/devices"),
            200,
            &fixture("plex_devices.json"),
        );
        let p = plex(recorded.clone());
        let page = p.history(0, 40).await.unwrap();
        assert_eq!((page.plays.len(), page.total), (40, 7175));
        let first = &page.plays[0];
        assert_eq!(
            (
                first.id,
                first.rating_key.as_deref(),
                first.kind.as_str(),
                first.title.as_str()
            ),
            (8692, Some("139879"), "movie", "The Odyssey")
        );
        assert_eq!(
            (first.account_id, first.device_id, first.year),
            (Some(108_218_570), Some(161), Some(2026))
        );
        assert_eq!(first.viewed_at.timestamp(), 1_795_488_084);
        let friends = page.plays.iter().find(|p| p.id == 8677).unwrap();
        assert_eq!(
            (
                friends.show.as_deref(),
                friends.show_key.as_deref(),
                friends.season,
                friends.episode
            ),
            (Some("Friends"), Some("8565"), Some(8), Some(16))
        );
        assert_eq!(friends.library_key.as_deref(), Some("2"));
        let accounts = p.accounts().await.unwrap();
        assert_eq!(accounts.len(), 27);
        assert!(accounts.iter().any(|a| a.id == 1 && a.name.is_some()));
        // The account without a name stays, nameless.
        assert!(accounts.iter().any(|a| a.id == 0 && a.name.is_none()));
        let devices = p.devices().await.unwrap();
        let d = devices.iter().find(|d| d.id == 161).unwrap();
        assert_eq!(d.platform.as_deref(), Some("Android"));
        assert!(recorded.methods_seen().iter().all(|m| *m == Method::Get));
        // Newest first, one page at a time.
        assert!(
            recorded
                .urls_seen()
                .iter()
                .any(|u| u.contains("sort=viewedAt:desc&X-Plex-Container-Start=0"))
        );
    }

    #[test]
    fn a_session_says_who_where_and_how_it_is_delivered() {
        let v = serde_json::json!({
            "type": "movie", "title": "The 'Burbs", "ratingKey": "109882", "year": 1989,
            "librarySectionID": "1", "sessionKey": "37", "duration": 6000000, "viewOffset": 3000000,
            "User": {"id": "1", "title": "owner"},
            "Player": {"title": "Living Room TV", "state": "playing", "device": "SHIELD Android TV",
                       "platform": "Android", "product": "Plex for Android (TV)", "local": true,
                       "address": "10.0.0.20", "remotePublicAddress": "203.0.113.9"},
            "Session": {"id": "abc123", "bandwidth": 9200, "location": "lan"},
            "Media": [{"videoResolution": "1080", "bitrate": 8000, "videoCodec": "h264",
                       "audioCodec": "aac", "selected": true}],
            "TranscodeSession": {"videoDecision": "transcode", "audioDecision": "copy", "height": 720}
        });
        let s = session(&v).unwrap();
        assert_eq!(
            (
                s.session_id.as_deref(),
                s.account_id,
                s.library_key.as_deref()
            ),
            (Some("abc123"), Some(1), Some("1"))
        );
        assert_eq!(
            (s.local, s.address.as_deref(), s.bandwidth),
            (Some(true), Some("10.0.0.20"), Some(9200))
        );
        assert_eq!(
            (
                s.device.as_deref(),
                s.platform.as_deref(),
                s.product.as_deref()
            ),
            (
                Some("SHIELD Android TV"),
                Some("Android"),
                Some("Plex for Android (TV)")
            )
        );
        assert_eq!(
            s.delivery,
            Delivery {
                video: Some("transcode".into()),
                audio: Some("direct stream".into()),
                source_resolution: None,
                source_bitrate: None,
                stream_resolution: Some("720p".into()),
                stream_bitrate: Some(8000),
                stream_video_codec: Some("h264".into()),
                stream_audio_codec: Some("aac".into()),
                ..Delivery::default()
            }
        );
        // With a transcode session the file is left for the item's record, the audio copied or
        // not: an audio-only transcode's session bitrate is what is sent.
        let mut audio_only = v.clone();
        audio_only["TranscodeSession"] =
            serde_json::json!({"videoDecision": "copy", "audioDecision": "transcode"});
        let a = session(&audio_only).unwrap().delivery;
        assert_eq!(
            (
                a.source_resolution.as_deref(),
                a.source_bitrate,
                a.source_audio_codec.as_deref(),
                a.stream_bitrate
            ),
            (None, None, None, Some(8000))
        );
        // The player's app and platform with their versions, its device id, and how it is
        // connected; a transcode's own record names the file's codecs and what is sent.
        let mut full = v.clone();
        full["Player"]["version"] = serde_json::json!("8.26.2.29389");
        full["Player"]["platformVersion"] = serde_json::json!("11");
        full["Player"]["machineIdentifier"] = serde_json::json!("device-7");
        full["Player"]["secure"] = serde_json::json!(true);
        full["Player"]["relayed"] = serde_json::json!("0");
        full["TranscodeSession"] = serde_json::json!({
            "videoDecision": "transcode", "audioDecision": "transcode", "height": 720,
            "sourceVideoCodec": "hevc", "sourceAudioCodec": "truehd", "videoCodec": "h264",
            "audioCodec": "aac", "audioChannels": 2, "container": "mpegts"
        });
        let f = session(&full).unwrap();
        assert_eq!(
            (
                f.product_version.as_deref(),
                f.platform_version.as_deref(),
                f.device_id.as_deref(),
                f.secure,
                f.relayed
            ),
            (
                Some("8.26.2.29389"),
                Some("11"),
                Some("device-7"),
                Some(true),
                Some(false)
            )
        );
        let d = &f.delivery;
        assert_eq!(
            (
                d.source_video_codec.as_deref(),
                d.source_audio_codec.as_deref(),
                d.stream_video_codec.as_deref(),
                d.stream_audio_codec.as_deref(),
                d.stream_audio_channels,
                d.stream_container.as_deref(),
                d.source_container.as_deref()
            ),
            (
                Some("hevc"),
                Some("truehd"),
                Some("h264"),
                Some("aac"),
                Some(2),
                Some("mpegts"),
                None
            )
        );
        assert_eq!(
            (s.offset_ms, s.duration_ms),
            (Some(3_000_000), Some(6_000_000))
        );
        // Played directly, the file is what is sent; outside, the address is the public one.
        let mut direct = v.clone();
        direct.as_object_mut().unwrap().remove("TranscodeSession");
        direct["Player"]["local"] = serde_json::json!(false);
        direct["Media"][0]["videoResolution"] = serde_json::json!("4k");
        let d = session(&direct).unwrap();
        assert_eq!(
            (
                d.delivery.video.as_deref(),
                d.delivery.source_resolution.as_deref(),
                d.delivery.stream_resolution.as_deref()
            ),
            (Some("direct play"), Some("4K"), Some("4K"))
        );
        assert_eq!(
            (d.local, d.address.as_deref()),
            (Some(false), Some("203.0.113.9"))
        );
        // The address in one form, and the audio of the track played: the selected audio stream
        // of the part, not the version's first.
        let mut track = direct.clone();
        track["Player"]["remotePublicAddress"] = serde_json::json!("::ffff:203.0.113.9");
        track["Media"][0]["audioChannels"] = serde_json::json!(6);
        track["Media"][0]["Part"] = serde_json::json!([{"Stream": [
            {"streamType": 1, "codec": "h264"},
            {"streamType": 2, "codec": "eac3", "channels": 6},
            {"streamType": 2, "codec": "aac", "channels": 2, "selected": true},
            {"streamType": 3, "codec": "srt", "selected": true}
        ]}]);
        let t = session(&track).unwrap();
        assert_eq!(t.address.as_deref(), Some("203.0.113.9"));
        assert_eq!(
            (
                t.delivery.source_audio_codec.as_deref(),
                t.delivery.source_audio_channels,
                t.delivery.stream_audio_channels
            ),
            (Some("aac"), Some(2), Some(2))
        );
        // Without the session's id, its key stands in.
        let mut bare = direct.clone();
        bare.as_object_mut().unwrap().remove("Session");
        assert_eq!(
            session(&bare).unwrap().session_id.as_deref(),
            Some("key-37")
        );
        assert_eq!(resolution_word("sd").as_deref(), Some("SD"));
        assert_eq!(resolution_word("480").as_deref(), Some("480p"));
        assert_eq!(resolution_word(" ").as_deref(), None);
        let item = item_media(&serde_json::json!({"MediaContainer": {"Metadata": [
        {"Media": [{"videoResolution": "4k", "bitrate": 41000, "audioCodec": "truehd",
                    "audioChannels": 8, "Part": [{"Stream": [
                        {"streamType": 2, "codec": "truehd", "channels": 8},
                        {"streamType": 2, "codec": "ac3", "channels": 6, "selected": "1"}
                    ]}]}]}]}}))
        .unwrap();
        assert_eq!(
            (
                item.resolution.as_deref(),
                item.bitrate,
                item.audio_codec.as_deref(),
                item.audio_channels
            ),
            (Some("4K"), Some(41000), Some("ac3"), Some(6))
        );
    }

    #[test]
    fn a_session_without_a_transcode_is_direct_play() {
        let s = session(&serde_json::json!({"type": "movie", "title": "X"})).unwrap();
        assert_eq!((s.decision.as_str(), s.progress), ("direct play", None));
        let copy = serde_json::json!({"title": "X", "TranscodeSession": {"videoDecision": "copy", "audioDecision": "copy"}});
        assert_eq!(session(&copy).unwrap().decision, "direct stream");
    }
}
