//! The Jellyfin and Emby adapter (their HTTP APIs, JSON), behind [`MediaServer`], and behind
//! [`crate::LibraryServer`] for a library Singularr runs itself (`library`: its files, the
//! read-back of an import, and the one call that is no read, naming a folder that changed).
//!
//! Jellyfin and Emby share a lineage and most of an API. What differs is the [`Dialect`]: the
//! header that carries the key (Jellyfin: `Authorization: MediaBrowser Token="..."`; Emby:
//! `X-Emby-Token`), where the API is (Emby's under `/emby`), the routes that list the
//! libraries and the users, and the address of an item in the web app.
//!
//! Endpoints read, all GET, with the key in its header and never in an address:
//! `/System/Info` (the server's name, id and version), the libraries
//! (`/Library/VirtualFolders`, Emby's `/Library/VirtualFolders/Query`), `/Items` (a library's
//! movies, shows, music and videos with their provider ids, files and media sources, paged with
//! `StartIndex` and `Limit`; one item by `Ids`), `/Sessions` (what plays now), the users
//! (`/Users`, Emby's `/Users/Query`), and `/Items/{id}/Images/{type}` (an image resized by the
//! server). Both servers start work on some GETs (a stream starts a transcode, a download sends
//! a file). These paths are the only GETs the way out lets through ([`calls`]).
//!
//! Neither server keeps a history of plays that these calls read: plays come from its sessions
//! (`plays::service`). A user is named by a hexadecimal id. The layer counts accounts by number:
//! each user is counted by the number [`account_number`] makes of that id. The items of a
//! library are asked as the first administrator sees them. They carry that person's play
//! counts, the way a Plex server's items carry its owner's.
//!
//! The Emby dialect is written from Emby's API reference and has not been tried against a real
//! Emby server: its tests read answers made from that reference (`tests/fixtures/emby`).
//!
//! Answers are read leniently: a field of an unexpected shape is no value. An item without an
//! id is left out.

use crate::{ActEndpoint, Read};
use chrono::{DateTime, NaiveDateTime, Utc};
use serde_json::Value;
use singularr_sdk::kinds::{
    Delivery, EngineError, EpisodeInventory, ItemLink, ItemMedia, MediaServer, ServerAccount,
    ServerAlbum, ServerArtist, ServerFile, ServerIdentity, ServerImage, ServerItem, ServerSection,
    ServerSession, ServerTrack, ServerVideo, height_word,
};
use singularr_sdk::{
    async_trait,
    error::OutboundError,
    http::{Calls, encode_component},
};
use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::sync::Arc;
use std::sync::{Mutex, PoisonError};

mod library;
pub use library::{item_number, source_number};

/// Items asked for per page, and the most pages read of one library.
const PAGE: usize = 500;
const MAX_PAGES: usize = 200;
/// Ticks of the servers' clocks per millisecond: a tick is 100 ns.
const TICKS_PER_MS: i64 = 10_000;
/// Sessions active within this many seconds, as Jellyfin's own dashboard asks for them.
const ACTIVE_WITHIN: u32 = 960;
/// The image keys that name the Rotten Tomatoes critics' score, fresh and rotten. A critic
/// rating of these servers is that score, 0 to 100, from their metadata provider.
pub const RT_FRESH: &str = "rottentomatoes://image.rating.ripe";
pub const RT_ROTTEN: &str = "rottentomatoes://image.rating.rotten";

pub const DIRECT_PLAY: &str = "direct play";
pub const DIRECT_STREAM: &str = "direct stream";
pub const TRANSCODE: &str = "transcode";

/// The fields asked for with each kind of item, beyond the ones every answer carries.
const TITLE_FIELDS: &str = "ProviderIds,DateCreated,RecursiveItemCount";
const ARTIST_FIELDS: &str = "Genres,Overview,ProductionLocations,DateCreated";
const ALBUM_FIELDS: &str = "Genres,Studios,DateCreated";
const TRACK_FIELDS: &str = "Path,MediaSources";
const VIDEO_FIELDS: &str = "Path,MediaSources,DateCreated";

/// Which of the two servers an adapter talks to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    Jellyfin,
    Emby,
}

impl Dialect {
    /// The integration type.
    pub fn kind(self) -> &'static str {
        match self {
            Dialect::Jellyfin => "jellyfin",
            Dialect::Emby => "emby",
        }
    }

    /// The name a server takes when it gives none.
    fn label(self) -> &'static str {
        match self {
            Dialect::Jellyfin => "Jellyfin",
            Dialect::Emby => "Emby",
        }
    }

    /// The route that lists the libraries.
    pub fn libraries(self) -> &'static str {
        match self {
            Dialect::Jellyfin => "/Library/VirtualFolders",
            Dialect::Emby => "/Library/VirtualFolders/Query",
        }
    }

    /// The route that lists the users.
    pub fn users(self) -> &'static str {
        match self {
            Dialect::Jellyfin => "/Users",
            Dialect::Emby => "/Users/Query",
        }
    }

    /// The query of an image of `size` pixels on its longer side.
    fn image_size(self, size: u32) -> String {
        match self {
            Dialect::Jellyfin => format!("maxWidth={size}&maxHeight={size}&quality=90"),
            Dialect::Emby => format!("MaxWidth={size}&MaxHeight={size}&Quality=90"),
        }
    }
}

/// Where the API is, from the integration's address: Jellyfin's at the address, Emby's under
/// `/emby`. An address that ends there already is taken as it is.
pub fn api_root(address: &str, dialect: Dialect) -> String {
    let address = address.trim_end_matches('/');
    match dialect {
        Dialect::Emby if !address.ends_with("/emby") => format!("{address}/emby"),
        _ => address.to_string(),
    }
}

/// Where the web app is: the integration's web address (`web_url`) when it has one, else its
/// address. Emby's `/emby` and a `/web` at the end are left out, as the links add the app's path.
fn web_root(address: &str, dialect: Dialect) -> String {
    let address = address.trim_end_matches('/');
    let address = address.strip_suffix("/web").unwrap_or(address);
    match dialect {
        Dialect::Emby => address.strip_suffix("/emby").unwrap_or(address).to_string(),
        Dialect::Jellyfin => address.to_string(),
    }
}

/// The calls the adapter sends, below the API's root ([`api_root`]): the only GETs the server
/// is sent, each with any query, and its one act, `scan`.
pub fn calls(dialect: Dialect) -> Calls {
    let reads = [
        "/System/Info",
        dialect.libraries(),
        dialect.users(),
        "/Items",
        "/Items/{any}/Images/{any}",
        "/Sessions",
    ]
    .into_iter()
    .fold(Calls::default(), |calls, path| calls.get(path));
    library::scans(reads)
}

/// The number an account is counted by: 2^52 plus the first 13 hexadecimal digits of the
/// user's id. It is none of the small numbers another server counts its accounts by. It is
/// below 2^53: a browser reads it exactly. A version 4 GUID's 13th digit is its version digit:
/// 48 of the 52 bits are random. Two users of one server are unlikely to share a number. The
/// adapter logs a warning when two do ([`shared_numbers`]). `None` for an id that is not
/// hexadecimal.
pub fn account_number(user_id: &str) -> Option<i64> {
    let hex: String = user_id.trim().chars().filter(|c| *c != '-').collect();
    if hex.len() < 13 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let low = u64::from_str_radix(&hex[..13], 16).ok()?;
    i64::try_from((1u64 << 52) | low).ok()
}

/// The account numbers that two or more users of one answer share ([`account_number`]): their
/// plays count as one person's. A list of users (Jellyfin) or a page of them (Emby).
pub fn shared_numbers(v: &Value) -> Vec<i64> {
    let mut seen: BTreeMap<i64, BTreeSet<String>> = BTreeMap::new();
    for u in records(v) {
        if let Some(id) = text(u, "Id")
            && let Some(number) = account_number(&id)
        {
            seen.entry(number)
                .or_default()
                .insert(id.to_ascii_lowercase().replace('-', ""));
        }
    }
    seen.into_iter()
        .filter(|(_, ids)| ids.len() > 1)
        .map(|(number, _)| number)
        .collect()
}

/// An id as the servers make them: letters, digits and `-`, at most 64 of them. A Jellyfin id is
/// 32 hexadecimal digits, an Emby item id a number.
fn is_id(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// An image path as the adapter makes them: `/Items/{id}/Images/{type}`.
fn is_image_path(thumb: &str) -> bool {
    let parts: Vec<&str> = thumb.split('/').collect();
    matches!(
        parts.as_slice(),
        ["", "Items", id, "Images", kind]
            if is_id(id) && !kind.is_empty() && kind.chars().all(|c| c.is_ascii_alphabetic())
    )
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
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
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

/// The names of a list: its texts, or the `Name` of each of its records.
fn names(v: &Value, key: &str) -> Vec<String> {
    list(v, key)
        .iter()
        .filter_map(|n| match n {
            Value::String(s) => Some(s.trim().to_string()).filter(|s| !s.is_empty()),
            other => text(other, "Name"),
        })
        .collect()
}

/// The records of a listing: the answer itself when it is a list, else its `Items` (a page).
fn records(v: &Value) -> &[Value] {
    match v {
        Value::Array(all) => all.as_slice(),
        page => list(page, "Items"),
    }
}

/// A time as the servers write it: `2026-11-25T03:48:28.3338032Z`. The year 1 the servers
/// write for no time, and any time before 1971, is no time.
pub fn date(v: &Value, key: &str) -> Option<DateTime<Utc>> {
    let raw = text(v, key)?;
    let at = DateTime::parse_from_rfc3339(&raw)
        .map(|d| d.with_timezone(&Utc))
        .or_else(|_| {
            NaiveDateTime::parse_from_str(raw.trim_end_matches('Z'), "%Y-%m-%dT%H:%M:%S%.f")
                .map(|d| d.and_utc())
        })
        .ok()?;
    (at.timestamp() > 31_536_000).then_some(at)
}

/// A length in ticks, in milliseconds.
fn ticks_ms(v: &Value, key: &str) -> Option<i64> {
    int(v, key).filter(|t| *t > 0).map(|t| t / TICKS_PER_MS)
}

/// The primary image of an item that has one, as [`MediaServer::photo`] takes it.
fn image_of(v: &Value, id: &str) -> Option<String> {
    v.get("ImageTags")
        .and_then(|tags| tags.get("Primary"))
        .and_then(Value::as_str)
        .map(|_| format!("/Items/{id}/Images/Primary"))
}

/// The ids in a `ProviderIds` record: `{"Imdb": "tt0074236", "Tmdb": "9878", "Tvdb": "170551"}`,
/// the names in any case.
/// Whether a row is the title of this number.
fn is(row: &Value, number: i64) -> bool {
    let (_, tmdb, tvdb) = provider_ids(row);
    singularr_sdk::numbers::same(number, tmdb, tvdb)
}

fn provider_ids(v: &Value) -> (Option<String>, Option<i64>, Option<i64>) {
    let (mut imdb, mut tmdb, mut tvdb) = (None, None, None);
    let Some(map) = v.get("ProviderIds").and_then(Value::as_object) else {
        return (imdb, tmdb, tvdb);
    };
    for (name, value) in map {
        let id = match value {
            Value::String(s) => s.trim().to_string(),
            Value::Number(n) => n.to_string(),
            _ => continue,
        };
        if id.is_empty() {
            continue;
        }
        match name.to_ascii_lowercase().as_str() {
            "imdb" => imdb = Some(id),
            "tmdb" => tmdb = id.parse().ok().filter(|n: &i64| *n > 0),
            "tvdb" => tvdb = id.parse().ok().filter(|n: &i64| *n > 0),
            _ => {}
        }
    }
    (imdb, tmdb, tvdb)
}

/// An item's type in the layer's words: `movie` (a home video too, as Plex has it), `show`,
/// `episode`, `track`, `clip`, or the server's own word in lower case.
fn kind_word(v: &Value) -> String {
    match text(v, "Type").as_deref() {
        Some("Movie" | "Video") => "movie".to_string(),
        Some("Series") => "show".to_string(),
        Some("Episode") => "episode".to_string(),
        Some("Audio") => "track".to_string(),
        Some("MusicVideo") => "clip".to_string(),
        Some(other) => other.to_ascii_lowercase(),
        None => String::new(),
    }
}

/// A library's kind in the layer's words, from its collection type: `movie`, `show`, `music`,
/// `homevideo`, `photo`; `mixed` for a library of no one kind.
pub fn section_word(collection: Option<&str>) -> String {
    match collection.map(str::to_ascii_lowercase).as_deref() {
        Some("movies") => "movie",
        Some("tvshows") => "show",
        Some("music") => "music",
        Some("homevideos") => "homevideo",
        Some("photos") => "photo",
        Some("musicvideos") => "musicvideo",
        Some("boxsets") => "collection",
        Some("books") => "book",
        _ => "mixed",
    }
    .to_string()
}

/// The streams of an item: those of its first source, then its own.
fn streams(item: &Value) -> impl Iterator<Item = &Value> {
    let source = list(item, "MediaSources").first().unwrap_or(&Value::Null);
    list(source, "MediaStreams")
        .iter()
        .chain(list(item, "MediaStreams"))
}

fn stream_of<'v>(item: &'v Value, kind: &str) -> Option<&'v Value> {
    streams(item).find(|s| text(s, "Type").as_deref() == Some(kind))
}

/// The resolution and bitrate (kbit/s) of an item's file: the lines of its video stream, and
/// the bitrate of its first source or, without one, of its video stream.
fn source_of(item: &Value) -> (Option<String>, Option<i64>) {
    let source = list(item, "MediaSources").first().unwrap_or(&Value::Null);
    let video = stream_of(item, "Video");
    let height = video
        .and_then(|s| int(s, "Height"))
        .or_else(|| int(item, "Height"))
        .filter(|h| *h > 0);
    let bitrate = int(source, "Bitrate")
        .or_else(|| video.and_then(|s| int(s, "BitRate")))
        .filter(|b| *b > 0)
        .map(|b| b / 1000);
    (height.and_then(height_word), bitrate)
}

/// A container as the servers name it. Their name of the MP4 family is the list of its
/// members (`mov,mp4,m4a,3gp,3g2,mj2`), read as `mp4`.
pub fn container_word(raw: &str) -> Option<String> {
    let parts: Vec<&str> = raw
        .split(',')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    let word: &str = if parts.contains(&"mp4") {
        "mp4"
    } else {
        parts.first().copied()?
    };
    Some(word.to_ascii_lowercase())
}

/// The audio track a play has: the stream at `index` (a session's `AudioStreamIndex`), else the
/// file's default audio stream, else its first.
fn audio_of(item: &Value, index: Option<i64>) -> Option<&Value> {
    let audio = || streams(item).filter(|s| text(s, "Type").as_deref() == Some("Audio"));
    index
        .and_then(|i| audio().find(|s| int(s, "Index") == Some(i)))
        .or_else(|| audio().find(|s| s.get("IsDefault").and_then(Value::as_bool) == Some(true)))
        .or_else(|| audio().next())
}

/// What an item's file is beyond its resolution and bitrate: its video codec, the codec and
/// channels of the audio track played (`audio_index`), and its container.
pub fn file_of(
    item: &Value,
    audio_index: Option<i64>,
) -> (Option<String>, Option<String>, Option<i32>, Option<String>) {
    let source = list(item, "MediaSources").first().unwrap_or(&Value::Null);
    let video = stream_of(item, "Video");
    let audio = audio_of(item, audio_index);
    (
        video.and_then(|s| text(s, "Codec")),
        audio.and_then(|s| text(s, "Codec")),
        audio
            .and_then(|s| int(s, "Channels"))
            .filter(|c| *c > 0)
            .and_then(|c| i32::try_from(c).ok()),
        text(source, "Container")
            .or_else(|| text(item, "Container"))
            .and_then(|c| container_word(&c)),
    )
}

/// Why the server transcodes, as its transcode record lists the reasons: a list, or the
/// reasons written in one text.
pub fn reasons(transcode: Option<&Value>) -> Vec<String> {
    match transcode.and_then(|t| t.get("TranscodeReasons")) {
        Some(Value::Array(all)) => all
            .iter()
            .filter_map(|r| r.as_str().map(str::trim))
            .filter(|r| !r.is_empty())
            .map(str::to_string)
            .collect(),
        Some(Value::String(s)) => s
            .split(',')
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    }
}

/// Whether an item has pictures: a movie, an episode, a video.
fn is_video(item: &Value) -> bool {
    text(item, "MediaType").as_deref() == Some("Video")
        || matches!(kind_word(item).as_str(), "movie" | "episode" | "clip")
}

/// How one stream reaches the player, as the servers' own dashboards read it. The play method
/// `DirectPlay` is direct play. With a transcode under way, a stream the server copies is
/// direct stream and one it encodes is transcode. Without one, the play method `Transcode` is
/// transcode and any other sends the file as it is (the servers' "direct stream" sends the
/// file unchanged).
pub fn stream_word(method: Option<&str>, transcode: Option<&Value>, direct: &str) -> &'static str {
    let is = |word: &str| method.is_some_and(|m| m.eq_ignore_ascii_case(word));
    if is("DirectPlay") {
        return DIRECT_PLAY;
    }
    match transcode.map(|t| t.get(direct).and_then(Value::as_bool)) {
        Some(Some(true)) => DIRECT_STREAM,
        Some(Some(false)) => TRANSCODE,
        Some(None) if is("Transcode") => TRANSCODE,
        Some(None) => DIRECT_STREAM,
        None if is("Transcode") => TRANSCODE,
        None => DIRECT_PLAY,
    }
}

/// How a play is delivered as a whole: transcode when one of its streams is transcoded, direct
/// stream when one is copied into another container, else direct play.
pub fn overall(words: &[Option<&'static str>]) -> &'static str {
    if words.contains(&Some(TRANSCODE)) {
        TRANSCODE
    } else if words.contains(&Some(DIRECT_STREAM)) {
        DIRECT_STREAM
    } else {
        DIRECT_PLAY
    }
}

/// Whether a player's address is on the server's own network: a private, loopback or
/// link-local address. The servers do not say; this is how their own setting of the local
/// network reads by default. `None` for text that is no address.
pub fn is_home_address(address: &str) -> Option<bool> {
    let host = address.trim();
    let host = match host.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or(rest),
        None if host.matches(':').count() == 1 => host.split(':').next().unwrap_or(host),
        None => host,
    };
    let ip: IpAddr = host.parse().ok()?;
    let v4_home =
        |v4: std::net::Ipv4Addr| v4.is_private() || v4.is_loopback() || v4.is_link_local();
    Some(match ip {
        IpAddr::V4(v4) => v4_home(v4),
        IpAddr::V6(v6) => {
            let first = v6.segments()[0];
            v6.is_loopback()
                || (first & 0xfe00) == 0xfc00
                || (first & 0xffc0) == 0xfe80
                || v6.to_ipv4_mapped().is_some_and(v4_home)
        }
    })
}

pub fn identity(v: &Value, dialect: Dialect) -> ServerIdentity {
    ServerIdentity {
        name: text(v, "ServerName").unwrap_or_else(|| dialect.label().to_string()),
        machine_id: text(v, "Id"),
        version: text(v, "Version"),
        platform: text(v, "OperatingSystemDisplayName").or_else(|| text(v, "OperatingSystem")),
        plex_pass: false,
    }
}

/// The libraries: a list (Jellyfin) or a page of them (Emby).
pub fn sections(v: &Value) -> Vec<ServerSection> {
    records(v)
        .iter()
        .filter_map(|d| {
            Some(ServerSection {
                key: text(d, "ItemId").or_else(|| text(d, "Id"))?,
                kind: section_word(text(d, "CollectionType").as_deref()),
                title: text(d, "Name")?,
                agent: None,
                locations: list(d, "Locations")
                    .iter()
                    .filter_map(|l| l.as_str().map(str::trim))
                    .filter(|l| !l.is_empty())
                    .map(str::to_string)
                    .collect(),
            })
        })
        .collect()
}

pub fn item(v: &Value) -> Option<ServerItem> {
    let id = text(v, "Id")?;
    let (imdb, tmdb, tvdb) = provider_ids(v);
    let user = v.get("UserData").unwrap_or(&Value::Null);
    let critic = float(v, "CriticRating").filter(|c| (0.0..=100.0).contains(c));
    let episodes = int(v, "RecursiveItemCount").filter(|n| *n >= 0);
    Some(ServerItem {
        complete_versions: false,
        rating_sources: Vec::new(),
        kind: kind_word(v),
        title: text(v, "Name")?,
        year: int(v, "ProductionYear").and_then(|y| i32::try_from(y).ok()),
        imdb,
        tmdb,
        tvdb,
        // ProviderIds holds one id per provider.
        listed: Default::default(),
        critic_rating: critic.map(|c| c / 10.0),
        critic_image: critic.map(|c| if c >= 60.0 { RT_FRESH } else { RT_ROTTEN }.to_string()),
        audience_rating: None,
        audience_image: None,
        content_rating: text(v, "OfficialRating"),
        plays: int(user, "PlayCount").unwrap_or(0),
        last_played: date(user, "LastPlayedDate"),
        edition: None,
        added: date(v, "DateCreated"),
        episodes,
        watched_episodes: episodes
            .zip(int(user, "UnplayedItemCount"))
            .map(|(all, left)| (all - left).max(0)),
        thumb: image_of(v, &id),
        rating_key: id,
        // Read for a library Singularr runs itself alone (`library::movie`).
        files: None,
    })
}

pub fn artist(v: &Value) -> Option<ServerArtist> {
    let id = text(v, "Id")?;
    Some(ServerArtist {
        name: text(v, "Name")?,
        genres: names(v, "Genres"),
        countries: names(v, "ProductionLocations"),
        summary: text(v, "Overview"),
        thumb: image_of(v, &id),
        added: date(v, "DateCreated"),
        rating_key: id,
    })
}

pub fn album(v: &Value) -> Option<ServerAlbum> {
    let id = text(v, "Id")?;
    let first = list(v, "AlbumArtists")
        .first()
        .or_else(|| list(v, "ArtistItems").first());
    Some(ServerAlbum {
        title: text(v, "Name")?,
        artist: text(v, "AlbumArtist").or_else(|| first.and_then(|a| text(a, "Name"))),
        artist_key: first.and_then(|a| text(a, "Id")),
        year: int(v, "ProductionYear").and_then(|y| i32::try_from(y).ok()),
        released: text(v, "PremiereDate").and_then(|d| d.get(..10).map(str::to_string)),
        genres: names(v, "Genres"),
        label: names(v, "Studios").into_iter().next(),
        added: date(v, "DateCreated"),
        thumb: image_of(v, &id),
        plays: v
            .get("UserData")
            .and_then(|u| int(u, "PlayCount"))
            .unwrap_or(0),
        rating_key: id,
    })
}

pub fn track(v: &Value) -> Option<ServerTrack> {
    let source = list(v, "MediaSources").first().unwrap_or(&Value::Null);
    let audio = stream_of(v, "Audio");
    let artists = names(v, "Artists");
    Some(ServerTrack {
        rating_key: text(v, "Id")?,
        album_key: text(v, "AlbumId")?,
        number: int(v, "IndexNumber").and_then(|n| i32::try_from(n).ok()),
        disc: int(v, "ParentIndexNumber").and_then(|n| i32::try_from(n).ok()),
        title: text(v, "Name").unwrap_or_default(),
        artist: (!artists.is_empty()).then(|| artists.join(", ")),
        duration_ms: ticks_ms(v, "RunTimeTicks"),
        codec: audio
            .and_then(|s| text(s, "Codec"))
            .or_else(|| text(source, "Container")),
        bitrate: int(source, "Bitrate")
            .or_else(|| audio.and_then(|s| int(s, "BitRate")))
            .filter(|b| *b > 0)
            .map(|b| b / 1000),
        channels: audio.and_then(|s| int(s, "Channels")),
        container: text(source, "Container").or_else(|| text(v, "Container")),
        size: int(source, "Size"),
        file: text(v, "Path").or_else(|| text(source, "Path")),
    })
}

pub fn video(v: &Value) -> Option<ServerVideo> {
    let id = text(v, "Id")?;
    let source = list(v, "MediaSources").first().unwrap_or(&Value::Null);
    let picture = stream_of(v, "Video");
    Some(ServerVideo {
        title: text(v, "Name").unwrap_or_default(),
        year: int(v, "ProductionYear").and_then(|y| i32::try_from(y).ok()),
        duration_ms: ticks_ms(v, "RunTimeTicks").or_else(|| ticks_ms(source, "RunTimeTicks")),
        codec: picture.and_then(|s| text(s, "Codec")),
        height: picture
            .and_then(|s| int(s, "Height"))
            .or_else(|| int(v, "Height")),
        file: text(v, "Path").or_else(|| text(source, "Path")),
        size: int(source, "Size"),
        added: date(v, "DateCreated"),
        thumb: image_of(v, &id),
        plays: v
            .get("UserData")
            .and_then(|u| int(u, "PlayCount"))
            .unwrap_or(0),
        rating_key: id,
    })
}

/// Something playing now. A session with nothing playing is left out. The server keeps one
/// session per connected player, whatever it plays one after another. A play is the session and
/// its item together (`<session>-<item>`). The pair names the play while it is open: the same
/// item played again later on that player is another play (`plays::store::by_source`).
pub fn session(v: &Value) -> Option<ServerSession> {
    let item = v.get("NowPlayingItem").filter(|i| i.is_object())?;
    let session = text(v, "Id")?;
    let item_id = text(item, "Id")?;
    let title = text(item, "Name")?;
    let play = v.get("PlayState").unwrap_or(&Value::Null);
    let transcode = v.get("TranscodingInfo").filter(|t| t.is_object());
    let method = text(play, "PlayMethod");
    let kind = kind_word(item);
    let episode = kind == "episode";
    let video = is_video(item).then(|| stream_word(method.as_deref(), transcode, "IsVideoDirect"));
    let audio = Some(stream_word(method.as_deref(), transcode, "IsAudioDirect"));
    let (source_resolution, source_bitrate) = source_of(item);
    let sent = transcode
        .and_then(|t| int(t, "Bitrate"))
        .filter(|b| *b > 0)
        .map(|b| b / 1000);
    let stream_bitrate = sent.or(source_bitrate);
    let stream_resolution = if video == Some(TRANSCODE) {
        transcode
            .and_then(|t| int(t, "Height"))
            .and_then(height_word)
            .or_else(|| source_resolution.clone())
    } else {
        source_resolution.clone()
    };
    let (video_codec, audio_codec, audio_channels, container) =
        file_of(item, int(play, "AudioStreamIndex"));
    let sent = |key: &str| transcode.and_then(|t| text(t, key));
    let sent_channels = transcode
        .and_then(|t| int(t, "AudioChannels"))
        .filter(|c| *c > 0)
        .and_then(|c| i32::try_from(c).ok());
    let duration = ticks_ms(item, "RunTimeTicks");
    let offset = int(play, "PositionTicks")
        .filter(|t| *t >= 0)
        .map(|t| t / TICKS_PER_MS);
    // The address alone: without a port, an IPv4 address mapped into IPv6 as IPv4.
    let address = text(v, "RemoteEndPoint").map(singularr_sdk::read::address_text);
    let number = |key: &str| {
        episode
            .then(|| int(item, key))
            .flatten()
            .and_then(|n| i32::try_from(n).ok())
    };
    Some(ServerSession {
        server: String::new(),
        show: if episode {
            text(item, "SeriesName")
        } else if kind == "track" {
            text(item, "AlbumArtist").or_else(|| names(item, "Artists").into_iter().next())
        } else {
            None
        },
        season: number("ParentIndexNumber"),
        episode: number("IndexNumber"),
        person: text(v, "UserName"),
        player: text(v, "DeviceName"),
        state: Some(
            if play.get("IsPaused").and_then(Value::as_bool) == Some(true) {
                "paused"
            } else {
                "playing"
            }
            .to_string(),
        ),
        progress: match (offset, duration) {
            (Some(o), Some(d)) if d > 0 => Some(((o as f64 / d as f64) * 100.0).clamp(0.0, 100.0)),
            _ => None,
        },
        decision: overall(&[video, audio]).to_string(),
        rating_key: Some(item_id.clone()),
        show_key: episode.then(|| text(item, "SeriesId")).flatten(),
        album_key: text(item, "AlbumId"),
        session_id: Some(format!("{session}-{item_id}")),
        account_id: text(v, "UserId").as_deref().and_then(account_number),
        library_key: None,
        year: int(item, "ProductionYear").and_then(|y| i32::try_from(y).ok()),
        offset_ms: offset,
        duration_ms: duration,
        device: text(v, "DeviceType"),
        platform: text(v, "DeviceType").or_else(|| text(v, "Client")),
        product: text(v, "Client"),
        product_version: text(v, "ApplicationVersion"),
        platform_version: None,
        device_id: text(v, "DeviceId"),
        local: address.as_deref().and_then(is_home_address),
        secure: None,
        relayed: None,
        address,
        delivery: Delivery {
            video: video.map(str::to_string),
            audio: audio.map(str::to_string),
            source_resolution,
            source_bitrate,
            stream_resolution,
            stream_bitrate,
            stream_video_codec: sent("VideoCodec").or_else(|| video_codec.clone()),
            stream_audio_codec: sent("AudioCodec").or_else(|| audio_codec.clone()),
            stream_audio_channels: sent_channels.or(audio_channels),
            stream_container: sent("Container")
                .and_then(|c| container_word(&c))
                .or_else(|| container.clone()),
            source_video_codec: video_codec,
            source_audio_codec: audio_codec,
            source_audio_channels: audio_channels,
            source_container: container,
            transcode_reasons: reasons(transcode),
        },
        bandwidth: stream_bitrate,
        kind,
        title,
        raw: v.clone(),
    })
}

/// The users, by the number each is counted by: a list (Jellyfin) or a page of them (Emby).
pub fn accounts(v: &Value) -> Vec<ServerAccount> {
    records(v)
        .iter()
        .filter_map(|u| {
            Some(ServerAccount {
                id: account_number(&text(u, "Id")?)?,
                name: text(u, "Name"),
            })
        })
        .collect()
}

/// The id of the first administrator who is not disabled: the person whose play counts the
/// items are asked with.
pub fn owner(v: &Value) -> Option<String> {
    records(v)
        .iter()
        .find(|u| {
            let flag = |key: &str| {
                u.get("Policy")
                    .and_then(|p| p.get(key))
                    .and_then(Value::as_bool)
            };
            flag("IsAdministrator") == Some(true) && flag("IsDisabled") != Some(true)
        })
        .and_then(|u| text(u, "Id"))
        .filter(|id| is_id(id))
}

/// The resolution and bitrate of the first item of an answer.
pub fn item_media(v: &Value) -> Option<ItemMedia> {
    let item = records(v).first()?;
    let (resolution, bitrate) = source_of(item);
    let (video_codec, audio_codec, audio_channels, container) = file_of(item, None);
    Some(ItemMedia {
        resolution,
        bitrate,
        video_codec,
        audio_codec,
        audio_channels,
        container,
    })
}

pub struct Jellyfin {
    id: String,
    dialect: Dialect,
    web: String,
    out: Arc<dyn ActEndpoint>,
    /// The administrator whose play counts the items carry, once known.
    owner: Mutex<Option<String>>,
}

impl Jellyfin {
    pub fn new(id: String, web: &str, dialect: Dialect, out: Arc<dyn ActEndpoint>) -> Self {
        Self {
            id,
            dialect,
            web: web_root(web, dialect),
            out,
            owner: Mutex::new(None),
        }
    }

    async fn get(&self, what: &'static str, path: &str) -> Result<Value, EngineError> {
        let res = self.out.read(path, Read::Json).await?;
        serde_json::from_slice(&res.body).map_err(|e| EngineError::Decode {
            engine: self.id.clone(),
            what,
            message: e.to_string(),
        })
    }

    /// A warning for each account number two users of the server share ([`shared_numbers`]).
    fn warn_shared(&self, users: &Value) {
        for number in shared_numbers(users) {
            tracing::warn!(server = %self.id, account = number, "two users of the server have one account number; their plays count as one person's");
        }
    }

    /// The part of a query that asks for items as the first administrator sees them: they then
    /// carry that person's play counts. The users are asked once. A warning names an account
    /// number two of them share. Without an answer the items are asked without it. The users
    /// are asked again next time.
    async fn as_owner(&self) -> String {
        let known = self
            .owner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let owner = match known {
            Some(id) => Some(id),
            None => match self.get("users", self.dialect.users()).await {
                Ok(users) => {
                    self.warn_shared(&users);
                    let found = owner(&users);
                    if let Some(id) = &found {
                        *self.owner.lock().unwrap_or_else(PoisonError::into_inner) =
                            Some(id.clone());
                    }
                    found
                }
                Err(e) => {
                    tracing::debug!(server = %self.id, error = %e, "the users could not be read");
                    None
                }
            },
        };
        owner
            .map(|id| format!("&UserId={}", encode_component(&id)))
            .unwrap_or_default()
    }

    /// Every item of these types below a library.
    async fn all(
        &self,
        what: &'static str,
        library: &str,
        types: &str,
        fields: &str,
    ) -> Result<Vec<Value>, EngineError> {
        let mut out: Vec<Value> = Vec::new();
        self.pages(what, library, types, fields, PAGE, |rows| {
            out.extend_from_slice(rows);
        })
        .await?;
        Ok(out)
    }

    /// The items of these types below a library, page by page: whether the server gave every item
    /// it counted.
    async fn pages(
        &self,
        what: &'static str,
        library: &str,
        types: &str,
        fields: &str,
        size: usize,
        mut each: impl FnMut(&[Value]) + Send,
    ) -> Result<bool, EngineError> {
        let user = self.as_owner().await;
        let mut read = 0_usize;
        for start in (0..PAGE * MAX_PAGES).step_by(size) {
            let path = format!(
                "/Items?ParentId={}&IncludeItemTypes={types}&Recursive=true&Fields={fields}&StartIndex={start}&Limit={size}&EnableTotalRecordCount=true{user}",
                encode_component(library)
            );
            let answer = match self.get(what, &path).await {
                Ok(answer) => answer,
                Err(e) => {
                    // The administrator may be gone: the users are asked again next time.
                    *self.owner.lock().unwrap_or_else(PoisonError::into_inner) = None;
                    return Err(e);
                }
            };
            let items = records(&answer);
            let total = int(&answer, "TotalRecordCount").unwrap_or(0);
            read += items.len();
            each(items);
            if items.len() < size || (total > 0 && read as i64 >= total) {
                return Ok(read as i64 >= total);
            }
        }
        Ok(false)
    }
}

#[async_trait]
impl MediaServer for Jellyfin {
    fn id(&self) -> &str {
        &self.id
    }

    fn kind(&self) -> &'static str {
        self.dialect.kind()
    }

    async fn identity(&self) -> Result<ServerIdentity, EngineError> {
        Ok(identity(
            &self.get("identity", "/System/Info").await?,
            self.dialect,
        ))
    }

    async fn sections(&self) -> Result<Vec<ServerSection>, EngineError> {
        Ok(sections(
            &self.get("libraries", self.dialect.libraries()).await?,
        ))
    }

    async fn items(&self, section: &ServerSection) -> Result<Vec<ServerItem>, EngineError> {
        let types = if section.kind == "show" {
            "Series"
        } else {
            "Movie"
        };
        Ok(self
            .all("items", &section.key, types, TITLE_FIELDS)
            .await?
            .iter()
            .filter_map(item)
            .collect())
    }

    async fn library_items(&self, section: &ServerSection) -> Result<Vec<ServerItem>, EngineError> {
        if section.kind == "show" {
            self.items(section).await
        } else {
            self.movies(&section.key).await
        }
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
        self.episodes_of(&section.key).await.map(Some)
    }

    async fn artists(&self, section: &str) -> Result<Vec<ServerArtist>, EngineError> {
        Ok(self
            .all("artists", section, "MusicArtist", ARTIST_FIELDS)
            .await?
            .iter()
            .filter_map(artist)
            .collect())
    }

    async fn albums(&self, section: &str) -> Result<Vec<ServerAlbum>, EngineError> {
        Ok(self
            .all("albums", section, "MusicAlbum", ALBUM_FIELDS)
            .await?
            .iter()
            .filter_map(album)
            .collect())
    }

    async fn tracks(&self, section: &str) -> Result<Vec<ServerTrack>, EngineError> {
        Ok(self
            .all("tracks", section, "Audio", TRACK_FIELDS)
            .await?
            .iter()
            .filter_map(track)
            .collect())
    }

    async fn sessions(&self) -> Result<Vec<ServerSession>, EngineError> {
        let path = match self.dialect {
            Dialect::Jellyfin => format!("/Sessions?ActiveWithinSeconds={ACTIVE_WITHIN}"),
            Dialect::Emby => "/Sessions".to_string(),
        };
        let response = self.get("sessions", &path).await?;
        if !response.is_array() && !response.get("Items").is_some_and(Value::is_array) {
            return Err(EngineError::Decode {
                engine: self.id.clone(),
                what: "sessions",
                message: "Expected a session list.".into(),
            });
        }
        Ok(records(&response)
            .iter()
            .filter_map(session)
            .map(|s| ServerSession {
                server: self.id.clone(),
                ..s
            })
            .collect())
    }

    async fn accounts(&self) -> Result<Vec<ServerAccount>, EngineError> {
        let users = self.get("users", self.dialect.users()).await?;
        self.warn_shared(&users);
        Ok(accounts(&users))
    }

    async fn item_media(&self, rating_key: &str) -> Result<Option<ItemMedia>, EngineError> {
        if !is_id(rating_key) {
            return Ok(None);
        }
        Ok(item_media(
            &self
                .get(
                    "item",
                    &format!(
                        "/Items?Ids={}&Fields=MediaSources",
                        encode_component(rating_key)
                    ),
                )
                .await?,
        ))
    }

    async fn videos(&self, section: &str) -> Result<Vec<ServerVideo>, EngineError> {
        Ok(self
            .all("videos", section, "Video,Movie", VIDEO_FIELDS)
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
        let path = format!("{thumb}?{}", self.dialect.image_size(size.clamp(64, 1200)));
        crate::plex::verified_poster(&self.id, self.out.as_ref(), &path).await
    }

    async fn photo(&self, thumb: &str, size: u32) -> Result<ServerImage, EngineError> {
        if !is_image_path(thumb) {
            return Err(EngineError::Outbound(OutboundError::BadUrl(
                thumb.to_string(),
            )));
        }
        let size = size.clamp(64, 1200);
        let path = format!("{thumb}?{}", self.dialect.image_size(size));
        let res = self.out.read(&path, Read::Photo).await?;
        let content_type = res
            .header("content-type")
            .filter(|v| v.starts_with("image/"))
            .unwrap_or("image/jpeg")
            .to_string();
        Ok(ServerImage {
            content_type,
            bytes: res.body,
        })
    }

    fn item_thumb(&self, rating_key: &str) -> Option<String> {
        is_id(rating_key).then(|| format!("/Items/{rating_key}/Images/Primary"))
    }

    fn item_link(&self, machine_id: Option<&str>, rating_key: &str) -> Option<ItemLink> {
        if !is_id(rating_key) {
            return None;
        }
        let server = machine_id
            .filter(|m| is_id(m))
            .map(|m| format!("&serverId={m}"))
            .unwrap_or_default();
        let url = match self.dialect {
            Dialect::Jellyfin => format!("{}/web/#/details?id={rating_key}{server}", self.web),
            Dialect::Emby => format!("{}/web/index.html#!/item?id={rating_key}{server}", self.web),
        };
        Some(ItemLink {
            key: rating_key.to_string(),
            url,
        })
    }
}
