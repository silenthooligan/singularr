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

use crate::{PlexEndpoint, Read};
use chrono::{DateTime, Utc};
use serde_json::Value;
use singularr_sdk::async_trait;
use singularr_sdk::http::{Calls, encode_component};
use singularr_sdk::kinds::{
    Delivery, EngineError, EpisodeIdentity, ItemLink, ItemMedia, MediaServer, ServerAccount,
    ServerAlbum, ServerArtist, ServerDevice, ServerFile, ServerIdentity, ServerImage, ServerItem,
    ServerPlay, ServerPlayPage, ServerSection, ServerSession, ServerTrack, ServerVideo,
    height_word,
};
use singularr_sdk::kinds::{EpisodeInventory, FileStreams, StreamsAt, SubtitleTrack, audio_layout};
use std::sync::Arc;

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
        "/library/metadata/{ids}",
        "/library/metadata/{id}/allLeaves",
        "/photo/:/transcode",
    ]
    .into_iter()
    .fold(Calls::default(), |calls, path| calls.get(path));
    reads
        .act_query(
            SCAN,
            singularr_sdk::http::Method::Get,
            "/library/sections/{id}/refresh",
            &[("path", singularr_sdk::http::QueryValue::Text)],
        )
        .act_query(
            SCAN,
            singularr_sdk::http::Method::Get,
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
pub fn raster_poster_type(declared: Option<&str>, bytes: &[u8]) -> Option<&'static str> {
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

/// Share the raster and resource limits across media server dialects.
pub(crate) async fn verified_poster(
    id: &str,
    endpoint: &dyn crate::Endpoint,
    path: &str,
) -> Result<Option<ServerImage>, EngineError> {
    // Limit both the compressed response and concurrent decoder working sets. Keeping
    // the permit inside the blocking task also counts work after client cancellation.
    static PERMITS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(3);
    let invalid = || EngineError::Decode {
        engine: id.to_string(),
        what: "poster",
        message: "The server returned an unsupported image.".into(),
    };
    let permit = PERMITS.acquire().await.map_err(|_| invalid())?;
    let res = endpoint.read(path, Read::Poster).await?;
    if matches!(res.status, 401 | 403 | 404 | 410) {
        return Ok(None);
    }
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

/// Items asked for per page, and the most pages read of one section: of its movies, shows or
/// music, and of its episodes.
pub const PAGE: usize = 500;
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
    /// Plex's web app, for an item's link.
    web: String,
    out: Arc<dyn PlexEndpoint>,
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
/// Whether a row is the title of this number.
fn is(row: &Value, number: i64) -> bool {
    let (_, tmdb, tvdb, _) = guids(row);
    singularr_sdk::numbers::same(number, tmdb, tvdb)
}

fn guids(
    v: &Value,
) -> (
    Option<String>,
    Option<i64>,
    Option<i64>,
    singularr_sdk::kinds::ListedIds,
) {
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
    let listed = singularr_sdk::kinds::ListedIds {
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
pub fn sections(v: &Value) -> Option<Vec<ServerSection>> {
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

fn complete_versions(row: &Value) -> bool {
    let media = list(row, "Media");
    !media.is_empty()
        && media.iter().all(|version| {
            let parts = list(version, "Part");
            !parts.is_empty()
                && parts.iter().all(|p| {
                    int(p, "id").is_some_and(|id| id > 0)
                        && p["file"]
                            .as_str()
                            .is_some_and(|path| !path.trim().is_empty())
                })
        })
}

pub fn item(v: &Value) -> Option<ServerItem> {
    let (imdb, tmdb, tvdb, listed) = guids(v);
    let rating_key = text(v, "ratingKey")?;
    let kind = text(v, "type").unwrap_or_default();
    Some(ServerItem {
        complete_versions: kind == "movie" && complete_versions(v),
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

/// The dynamic range of a video stream in a manager's words: empty for SDR.
fn range_word(s: &Value) -> String {
    let base = match text(s, "colorTrc").as_deref() {
        Some("smpte2084") if flag(s, "HDR10PlusPresent") == Some(true) => "HDR10Plus",
        Some("smpte2084") => "HDR10",
        Some("arib-std-b67") => "HLG",
        _ => "",
    };
    if flag(s, "DOVIPresent") != Some(true) {
        return base.to_string();
    }
    // What a player without Dolby Vision shows of it.
    let base = match int(s, "DOVIBLCompatID") {
        Some(1 | 6) if base.is_empty() => "HDR10",
        Some(2) => "SDR",
        Some(4) => "HLG",
        Some(0) => "",
        _ => base,
    };
    format!("DV {base}").trim_end().to_string()
}

/// What the streams of a part say, where the answer has them. Its audio is the track the version
/// is listed with.
fn streams(media: &Value, part: &Value) -> Option<FileStreams> {
    let all = list(part, "Stream");
    let of = |kind| {
        all.iter()
            .filter(move |s| int(s, "streamType") == Some(kind))
    };
    let video = of(1).next();
    if video.is_none() && of(2).next().is_none() {
        return None;
    }
    let (codec, count) = (text(media, "audioCodec"), channels(media, "audioChannels"));
    let audio = of(2).find(|s| text(s, "codec") == codec && channels(s, "channels") == count);
    Some(FileStreams {
        bit_depth: video.and_then(|s| int(s, "bitDepth")).filter(|n| *n > 0),
        range: video.map(range_word),
        audio_profile: audio.and_then(|s| text(s, "profile")),
        audio_layout: audio
            .and_then(|s| text(s, "audioChannelLayout"))
            .and_then(|words| audio_layout(&words)),
        audio_languages: stream_languages(part, 2),
        subtitle_languages: stream_languages(part, 3),
        subtitle_tracks: subtitle_tracks(part),
    })
}

/// The streams of the files of an answer's items, by part.
pub fn file_streams(rows: &[Value]) -> Vec<(i64, FileStreams)> {
    let mut out = Vec::new();
    for media in rows.iter().flat_map(|row| list(row, "Media")) {
        for part in list(media, "Part") {
            if let (Some(id), Some(read)) = (int(part, "id"), streams(media, part)) {
                out.push((id, read));
            }
        }
    }
    out
}

fn subtitle_tracks(part: &Value) -> Option<Vec<SubtitleTrack>> {
    let streams = part.get("Stream")?.as_array()?;
    if streams.is_empty() || streams.iter().any(|s| int(s, "streamType").is_none()) {
        return None;
    }
    Some(
        streams
            .iter()
            .filter(|s| int(s, "streamType") == Some(3))
            .map(|s| SubtitleTrack {
                language: stream_language(s),
                codec: text(s, "codec"),
                external: flag(s, "external").or_else(|| {
                    if text(s, "key").is_some_and(|key| key.starts_with("/library/streams/")) {
                        Some(true)
                    } else if int(s, "index").is_some_and(|n| n >= 0) {
                        Some(false)
                    } else {
                        None
                    }
                }),
                forced: flag(s, "forced"),
            })
            .collect(),
    )
}

/// A stream's language by its code (`ger`). Plex writes the name beside it in that language's own
/// words ("Deutsch") or with a region ("English (UK)"), so the name only stands in for a code Plex
/// leaves out.
fn stream_language(s: &Value) -> Option<String> {
    text(s, "languageCode").or_else(|| text(s, "language"))
}

/// The languages of a part's streams of one type (2 audio, 3 subtitle), each once, where the
/// listing gives its streams.
fn stream_languages(part: &Value, stream_type: i64) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for s in list(part, "Stream") {
        if int(s, "streamType") != Some(stream_type) {
            continue;
        }
        if let Some(language) = stream_language(s)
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
            let read = streams(media, part);
            let mut file = ServerFile {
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
                edition: text(v, "editionTitle"),
                added: unix(v, "addedAt"),
                streams_at: text(v, "ratingKey")
                    .filter(|key| read.is_none() && is_key(key))
                    .map(|key| StreamsAt {
                        key,
                        changed: int(v, "updatedAt"),
                    }),
                ..ServerFile::default()
            };
            if let Some(read) = &read {
                file.read_streams(read);
            }
            out.push(file);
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
pub fn add_episode_files(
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
                        held.readable = false;
                        unread.insert(held.item_key.clone());
                        unread.insert(file.item_key);
                        continue;
                    }
                    held.readable &= file.readable;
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
    .map(singularr_sdk::read::address_text);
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
        album_key: text(v, "parentRatingKey"),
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
    pub fn new(id: String, web: &str, out: Arc<dyn PlexEndpoint>) -> Self {
        Plex {
            id,
            web: web.trim_end_matches('/').to_owned(),
            out,
        }
    }

    /// The same adapter with items opening in the web app at `web`.
    pub fn with_web(mut self, web: &str) -> Plex {
        self.web = web.trim_end_matches('/').to_string();
        self
    }

    async fn get(&self, what: &'static str, path: &str) -> Result<Value, EngineError> {
        let res = self.out.read(path, Read::Json).await?;
        serde_json::from_slice(&res.body).map_err(|e| EngineError::Decode {
            engine: self.id.clone(),
            what,
            message: e.to_string(),
        })
    }

    fn photo_path(thumb: &str, size: u32) -> String {
        let size = size.clamp(64, 1200);
        format!(
            "/photo/:/transcode?url={}&width={size}&height={size}&minSize=1&upscale=1",
            encode_component(thumb)
        )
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
    pub async fn all(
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
            TYPE_MOVIE => Some("movie"),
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
        let mut complete = true;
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
            |rows| {
                complete &= rows.iter().all(complete_versions);
                add_episode_files(rows, &mut out, &mut at, &mut unread);
            },
        )
        .await?;
        let readable_shows = out
            .iter()
            .filter(|f| !unread.contains("") && !unread.contains(&f.item_key))
            .map(|f| f.item_key.clone())
            .collect();
        Ok(Some(EpisodeInventory {
            complete_versions: complete && unread.is_empty(),
            files: out,
            readable_shows,
            // Each show's own record counts its episodes.
            episode_counts: None,
        }))
    }

    async fn file_streams(&self, keys: &[String]) -> Result<Vec<(i64, FileStreams)>, EngineError> {
        let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
        if keys.is_empty() || !keys.iter().all(|k| is_key(k)) {
            return Ok(Vec::new());
        }
        let answer = self
            .get("streams", &format!("/library/metadata/{}", keys.join(",")))
            .await?;
        Ok(file_streams(list(&answer["MediaContainer"], "Metadata")))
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
        verified_poster(&self.id, self.out.as_ref(), &Self::photo_path(&thumb, size)).await
    }

    async fn photo(&self, thumb: &str, size: u32) -> Result<ServerImage, EngineError> {
        let res = self
            .out
            .read(&Self::photo_path(thumb, size), Read::Photo)
            .await?;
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
mod number_tests {
    use serde_json::json;
    use singularr_sdk::numbers::Source;

    /// Plex names a show by TMDB's and by TVDB's id: a number of either source finds it.
    #[test]
    fn a_row_is_found_by_the_source_of_the_number() {
        let row = json!({"Guid": [{"id": "tmdb://72844"}, {"id": "tvdb://345246"}]});
        assert!(super::is(&row, 72844));
        assert!(super::is(&row, Source::Tvdb(345246).number()));
        assert!(!super::is(&row, Source::Tvdb(72844).number()));
        assert!(!super::is(&row, Source::Tvmaze(345246).number()));
    }
}

#[cfg(test)]
mod track_tests {
    use super::{stream_languages, subtitle_tracks};
    use serde_json::json;

    #[test]
    fn subtitle_origin_requires_stream_evidence() {
        assert!(subtitle_tracks(&json!({})).is_none());
        assert!(subtitle_tracks(&json!({"Stream":[]})).is_none());
        assert_eq!(
            subtitle_tracks(&json!({"Stream":[{"streamType":2}]})),
            Some(vec![])
        );
        let part = json!({"Stream":[
            {"streamType":1},
            {"streamType":3,"language":"French","codec":"srt","index":2},
            {"streamType":3,"languageCode":"eng","forced":1,"key":"/library/streams/7"},
            {"streamType":3,"codec":"pgs"}
        ]});
        let named = json!({"Stream":[
            {"streamType":2,"language":"Deutsch","languageCode":"ger","languageTag":"de"},
            {"streamType":2,"language":"English (UK)","languageCode":"eng","languageTag":"en-GB"},
            {"streamType":2,"language":"English","languageCode":"eng","languageTag":"en"},
            {"streamType":2,"codec":"aac"},
            {"streamType":3,"language":"Español","languageCode":"spa","languageTag":"es"}
        ]});
        assert_eq!(stream_languages(&named, 2), ["ger", "eng"]);
        assert_eq!(stream_languages(&named, 3), ["spa"]);
        assert_eq!(
            subtitle_tracks(&named).unwrap()[0].language.as_deref(),
            Some("spa")
        );
        let tracks = subtitle_tracks(&part).unwrap();
        assert_eq!(tracks.len(), 3);
        assert_eq!(tracks[0].external, Some(false));
        assert_eq!(tracks[1].external, Some(true));
        assert_eq!(tracks[1].forced, Some(true));
        assert_eq!(tracks[2].external, None);
        assert!(!serde_json::to_string(&tracks).unwrap().contains("/library"));
    }
}
