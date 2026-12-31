//! The `/api/v1` routes of the media servers (Plex, Jellyfin, Emby): what is playing on each;
//! the music read model from the servers in the shape of the web client's `music.json`, an
//! album with its tracks (`albums/*.json`) and an artist with their albums; a plain video
//! library's recordings (`homevideo.json`), with the owner's notes on the tapes; and album
//! covers, artist photos and video stills resized by the server that holds them and served
//! through Singularr: the browser never needs a server's address or key. Every route needs a
//! caller with `read`.

use super::routes::{ApiPath, ApiQuery};
use super::state::AppState;
use super::stats::{PlayDelivery, network, session_delivery, viewer_network_owner};
use crate::catalog::store as catalog_store;
use crate::core::auth::Caller;
use crate::core::error::AppError;
use crate::core::outbound::encode_component;
use crate::core::schema::ProblemDoc;
use crate::engines::{EngineError, MediaServer, ServerSession};
use crate::homemovies::model::Tape;
use crate::homemovies::service as homemovies;
use crate::lifecycle::server::plain_video;
use crate::music::model::{AlbumDetail, ArtistDetail, parse_server_music_id, server_music_id};
use crate::music::service as music_service;
use crate::music::store as music_store;
use axum::extract::State;
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use utoipa::{IntoParams, OpenApi, ToSchema};

type ApiResult<T> = Result<Json<T>, AppError>;

#[derive(Debug, Clone, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ImageQuery {
    /// The longer side in pixels, 64 to 1200. Default 600.
    pub size: Option<u32>,
}

#[derive(Debug, Clone, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct StillQuery {
    /// The longer side in pixels, 64 to 1200. Default 600.
    pub size: Option<u32>,
    /// The media server the recording is on, by its integration id. Default: the first media
    /// server.
    pub server: Option<String>,
}

/// One thing playing on a media server.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct Session {
    /// The integration id used by Statistics and History.
    pub server: String,
    /// `movie`, `episode`, `track`.
    pub kind: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub show: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub season: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub episode: Option<i32>,
    /// Artwork through this workspace. No player URL or access token is sent to the client.
    pub poster: Option<String>,
    pub year: Option<i32>,
    #[serde(rename = "offsetMs")]
    pub offset_ms: Option<i64>,
    #[serde(rename = "durationMs")]
    pub duration_ms: Option<i64>,
    /// When it was first seen playing. Left out until the history has it.
    #[serde(rename = "startedAt", skip_serializing_if = "Option::is_none")]
    pub started_at: Option<DateTime<Utc>>,
    /// Who is watching, by their name on the media server.
    pub person: Option<String>,
    pub player: Option<String>,
    /// `playing`, `paused`, `buffering`.
    pub state: Option<String>,
    /// 0 to 100.
    pub progress: Option<f64>,
    /// `direct play`, `direct stream` or `transcode`.
    pub decision: String,
    /// How the video and the audio reach the player, with the file's and the stream's
    /// resolution and bitrate.
    pub delivery: PlayDelivery,
    /// What the stream takes, kbit/s.
    pub bandwidth: Option<i64>,
    /// `home` or `outside`.
    pub network: Option<String>,
    pub platform: Option<String>,
    pub product: Option<String>,
}

/// Whether a configured media server answered this reading. A server can
/// answer successfully with no viewers.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct SessionSource {
    pub id: String,
    pub available: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct Sessions {
    pub sources: Vec<SessionSource>,
    /// False when no media server is configured; the list is then empty.
    pub configured: bool,
    /// What plays on every media server, server by server.
    pub sessions: Vec<Session>,
}

/// One album of the server (`music.json`, `albums[]`).
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MusicAlbum {
    /// `album-<item key>` on the first media server, `album-<server>_<item key>` on another.
    pub id: String,
    pub title: String,
    pub artist: Option<String>,
    /// `artist-<item key>`, or `artist-<server>_<item key>`.
    pub artist_id: Option<String>,
    pub year: Option<i32>,
    /// `YYYY-MM-DD`.
    pub released: Option<String>,
    pub genre: Option<String>,
    pub label: Option<String>,
    /// Tracks.
    pub tracks: i64,
    /// Minutes.
    pub duration: i64,
    /// `MP3`, `FLAC`, or `Mixed` when the tracks are of several formats.
    pub format: String,
    /// `FLAC`, `MP3 320`, `MP3 VBR`, `Mixed`.
    pub quality: String,
    pub size: i64,
    pub plays: i64,
    pub added: Option<DateTime<Utc>>,
    /// An address the browser can load (made by the server, served by Singularr); null when
    /// the album has no cover.
    pub cover: Option<String>,
    /// Keys of `problemLabels`: `no-cover`, `low-bitrate`, `mixed-formats`, `track-gaps`,
    /// `untagged`, `duplicate`.
    pub problems: Vec<String>,
}

/// One artist of the server (`music.json`, `artists[]`).
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct MusicArtist {
    /// `artist-<item key>` on the first media server, `artist-<server>_<item key>` on another.
    pub id: String,
    pub name: String,
    pub genre: Option<String>,
    pub country: Option<String>,
    pub summary: Option<String>,
    pub albums: i64,
    pub tracks: i64,
    pub size: i64,
    pub added: Option<DateTime<Utc>>,
    /// An address the browser can load; null when the server has no photo.
    pub photo: Option<String>,
    /// The same image as `photo`, for the places that show a cover.
    pub cover: Option<String>,
}

/// The music read model from the media servers (`GET /api/v1/music`).
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Music {
    pub albums: Vec<MusicAlbum>,
    pub artists: Vec<MusicArtist>,
    /// What each problem key means, in words.
    pub problem_labels: BTreeMap<String, String>,
    /// Audio files of the music libraries' folders that the server's music does not name, as
    /// `album folder/file`. At most 500 are listed.
    pub files_not_on_server: Vec<String>,
    pub files_not_on_server_total: usize,
}

/// One track of an album.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct AlbumTrack {
    /// The track number; null when the file has none.
    pub n: Option<i32>,
    pub disc: i32,
    pub title: String,
    /// The track's artist, when it differs from the album's.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artist: Option<String>,
    /// Minutes, to two decimals.
    pub duration: f64,
    pub format: String,
    /// kbit/s.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bitrate: Option<i64>,
    pub size: i64,
}

/// An album with its tracks (`GET /api/v1/music/albums/album-<key>`, `albums/*.json`).
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AlbumRecord {
    pub id: String,
    pub title: String,
    pub artist: Option<String>,
    pub artist_id: Option<String>,
    pub year: Option<i32>,
    pub released: Option<String>,
    pub genre: Option<String>,
    pub label: Option<String>,
    pub duration: i64,
    pub format: String,
    pub quality: String,
    pub size: i64,
    pub plays: i64,
    pub added: Option<DateTime<Utc>>,
    pub cover: Option<String>,
    pub problems: Vec<String>,
    /// The album's folder as the server names it.
    pub path: Option<String>,
    pub track_count: i64,
    pub tracks: Vec<AlbumTrack>,
}

/// An artist with their albums (`GET /api/v1/music/artists/artist-<key>`).
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct ArtistRecord {
    #[serde(flatten)]
    pub artist: MusicArtist,
    /// Their albums, as `music.json` lists them.
    pub discography: Vec<MusicAlbum>,
}

const LOSSLESS: [&str; 7] = ["flac", "alac", "wav", "aiff", "pcm", "ape", "wv"];
/// An average below this, in kbit/s, is a low bitrate for lossy audio.
const LOW_BITRATE: i64 = 192;
/// The constant bitrates of MP3; an album whose tracks all sit at one is that bitrate, any
/// other is variable.
const CONSTANT_RATES: [i64; 14] = [
    32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
];

/// The problems an album can have, with their words.
pub const PROBLEMS: [(&str, &str); 6] = [
    ("duplicate", "Duplicate album"),
    ("low-bitrate", "Low bitrate"),
    ("mixed-formats", "Mixed formats"),
    ("no-cover", "No cover"),
    ("track-gaps", "Gaps in track numbers"),
    ("untagged", "Missing album tags"),
];

fn is_lossless(codec: &str) -> bool {
    LOSSLESS.contains(&codec.to_ascii_lowercase().as_str())
}

/// One codec's name in capitals; several are `Mixed`.
fn format_of(codecs: &[String]) -> String {
    match codecs {
        [] => String::new(),
        [one] => one.to_ascii_uppercase(),
        _ => "Mixed".to_string(),
    }
}

/// `FLAC` for lossless, `MP3 320` when every track sits at one constant rate, `MP3 VBR` when
/// they vary, `Mixed` for several formats.
fn quality_of(a: &music_store::ServerAlbumRow) -> String {
    let format = format_of(&a.codecs);
    if a.codecs.len() != 1 || is_lossless(&a.codecs[0]) {
        return format;
    }
    let constant = |rate: i64| {
        CONSTANT_RATES
            .iter()
            .find(|c| (rate - **c).abs() <= 3)
            .copied()
    };
    match (a.min_bitrate, a.max_bitrate) {
        (Some(lo), Some(hi)) => match (constant(lo), constant(hi)) {
            (Some(x), Some(y)) if x == y => format!("{format} {x}"),
            _ => format!("{format} VBR"),
        },
        _ => format,
    }
}

/// A disc's track numbers have a hole, or a track has no number while others do.
fn track_gaps(discs: &[Option<i32>], numbers: &[Option<i32>]) -> bool {
    if numbers.is_empty() {
        return false;
    }
    let mut by_disc: BTreeMap<i32, Vec<i32>> = BTreeMap::new();
    for (i, n) in numbers.iter().enumerate() {
        match n {
            Some(n) => by_disc
                .entry(discs.get(i).copied().flatten().unwrap_or(1))
                .or_default()
                .push(*n),
            None => return true,
        }
    }
    by_disc.values_mut().any(|list| {
        list.sort_unstable();
        list.dedup();
        list.iter().enumerate().any(|(i, n)| *n != i as i32 + 1)
    })
}

/// The server's word for an album without tags (`[Unknown Album]`), or no track with a
/// number.
fn untagged(a: &music_store::ServerAlbumRow) -> bool {
    let t = a.title.trim();
    (t.starts_with('[') && t.ends_with(']'))
        || (!a.numbers.is_empty() && a.numbers.iter().all(Option::is_none))
}

/// What makes two albums the same: the artist and the title, ignoring case and runs of spaces.
fn same_album(a: &music_store::ServerAlbumRow) -> String {
    let norm = |s: &str| {
        s.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    };
    format!(
        "{}\u{1f}{}",
        norm(a.artist.as_deref().unwrap_or("")),
        norm(&a.title)
    )
}

/// The albums, each by (server, key), that share their artist and title with another album of
/// their own media server. One album on two servers is no duplicate: each server holds it once.
pub fn duplicates(albums: &[music_store::ServerAlbumRow]) -> HashSet<(String, String)> {
    let mut seen: HashMap<(String, String), usize> = HashMap::new();
    for a in albums {
        *seen.entry((a.server.clone(), same_album(a))).or_default() += 1;
    }
    albums
        .iter()
        .filter(|a| {
            seen.get(&(a.server.clone(), same_album(a)))
                .is_some_and(|n| *n > 1)
        })
        .map(|a| (a.server.clone(), a.rating_key.clone()))
        .collect()
}

/// An album's id: `album-<key>` on the first media server, `album-<server>_<key>` on another.
fn album_id(a: &music_store::ServerAlbumRow, first: Option<&str>) -> String {
    server_music_id("album", first, &a.server, &a.rating_key)
}

fn cover_url(a: &music_store::ServerAlbumRow, first: Option<&str>) -> Option<String> {
    a.thumb
        .as_ref()
        .map(|_| format!("/api/v1/music/albums/{}/cover", album_id(a, first)))
}

/// An album as `music.json` lists it. `first` is the first media server, whose albums and
/// artists have the short ids.
pub fn music_album(
    a: &music_store::ServerAlbumRow,
    duplicate: &HashSet<(String, String)>,
    first: Option<&str>,
) -> MusicAlbum {
    let lossless = !a.codecs.is_empty() && a.codecs.iter().all(|c| is_lossless(c));
    let mut problems = Vec::new();
    if duplicate.contains(&(a.server.clone(), a.rating_key.clone())) {
        problems.push("duplicate");
    }
    if !lossless && a.bitrate.is_some_and(|b| b > 0 && b < LOW_BITRATE) {
        problems.push("low-bitrate");
    }
    if a.codecs.len() > 1 {
        problems.push("mixed-formats");
    }
    if a.thumb.is_none() {
        problems.push("no-cover");
    }
    if track_gaps(&a.discs, &a.numbers) {
        problems.push("track-gaps");
    }
    if untagged(a) {
        problems.push("untagged");
    }
    MusicAlbum {
        id: album_id(a, first),
        title: a.title.clone(),
        artist: a.artist.clone(),
        artist_id: a
            .artist_key
            .as_ref()
            .map(|k| server_music_id("artist", first, &a.server, k)),
        year: a.year.filter(|y| *y > 0),
        released: a.released.clone(),
        genre: a.genres.first().cloned(),
        label: a.label.clone(),
        tracks: a.tracks,
        duration: (a.duration_ms + 30_000) / 60_000,
        format: format_of(&a.codecs),
        quality: quality_of(a),
        size: a.size_bytes,
        plays: a.plays,
        added: a.added_at,
        cover: cover_url(a, first),
        problems: problems.into_iter().map(str::to_string).collect(),
    }
}

fn music_artist(a: &music_store::ServerArtistRow, first: Option<&str>) -> MusicArtist {
    let id = server_music_id("artist", first, &a.server, &a.rating_key);
    let photo = a
        .thumb
        .as_ref()
        .map(|_| format!("/api/v1/music/artists/{id}/photo"));
    MusicArtist {
        id,
        name: a.name.clone(),
        genre: a.genres.first().cloned(),
        country: a.countries.first().cloned(),
        summary: a.summary.clone(),
        albums: a.albums,
        tracks: a.tracks,
        size: a.size_bytes,
        added: a.added_at,
        cover: photo.clone(),
        photo,
    }
}

/// The folder of a file as the server names it.
fn folder_of(file: &str) -> Option<String> {
    file.rsplit_once(['/', '\\'])
        .map(|(dir, _)| dir.to_string())
}

/// The last two parts of a path, lower case: `album/file.mp3`.
fn tail(path: &str) -> String {
    let parts: Vec<&str> = path.split(['/', '\\']).filter(|p| !p.is_empty()).collect();
    parts[parts.len().saturating_sub(2)..]
        .join("/")
        .to_lowercase()
}

/// The files of the folder that the server does not name, compared by album folder and file
/// name (the folder and the server see the share at different mount points).
pub fn files_not_on_server(folder: &[String], server: &[String]) -> Vec<String> {
    let known: HashSet<String> = server.iter().map(|f| tail(f)).collect();
    folder
        .iter()
        .filter(|f| !known.contains(&tail(f)))
        .cloned()
        .collect()
}

/// Of the rows with a music id's key, the one the id names: on the server the id names, else
/// (the first media server's short form) on the first server, else on any server that holds the
/// key. A short id made before another server was listed first still leads somewhere.
fn named<'a, T>(
    rows: &'a [T],
    of: fn(&T) -> (&str, &str),
    server: Option<&str>,
    key: &str,
    first: Option<&str>,
) -> Option<&'a T> {
    let held: Vec<&'a T> = rows.iter().filter(|r| of(*r).1 == key).collect();
    match server {
        Some(s) => held.into_iter().find(|r| of(*r).0 == s),
        None => held
            .iter()
            .copied()
            .find(|r| Some(of(*r).0) == first)
            .or_else(|| held.first().copied()),
    }
}

fn album_of(a: &music_store::ServerAlbumRow) -> (&str, &str) {
    (a.server.as_str(), a.rating_key.as_str())
}

fn artist_of(a: &music_store::ServerArtistRow) -> (&str, &str) {
    (a.server.as_str(), a.rating_key.as_str())
}

/// An image of a media server, by the id of the album or artist whose image it is
/// (`album-<key>`, `album-<server>_<key>`): asked of the server that holds that album or artist.
pub async fn server_image(
    state: &AppState,
    kind: &str,
    id: &str,
    size: Option<u32>,
) -> Result<Response, AppError> {
    let missing = || AppError::not_found(format!("No image for {id}."));
    let (server, key) = parse_server_music_id(kind, id).ok_or_else(missing)?;
    let first = state.config.first_media_server();
    let (server, thumb) = music_store::server_thumb(&state.pool, kind, server, first, key)
        .await?
        .ok_or_else(missing)?;
    let server = state.engines.media_server_of(&server).ok_or_else(missing)?;
    photo(server, &thumb, size).await
}

/// The media server a route names (`server`), else the first one.
fn server_named<'a>(
    state: &'a AppState,
    id: Option<&str>,
) -> Result<&'a Arc<dyn MediaServer>, AppError> {
    let id = id.map(str::trim).filter(|id| !id.is_empty());
    match id {
        Some(id) => state
            .engines
            .media_server_of(id)
            .ok_or_else(|| AppError::not_found(format!("There is no media server `{id}`."))),
        None => state
            .engines
            .media_server()
            .ok_or_else(|| AppError::not_found("No media server configured.")),
    }
}

/// An image of a media server by its path there, resized by the server.
async fn photo(
    server: &Arc<dyn MediaServer>,
    thumb: &str,
    size: Option<u32>,
) -> Result<Response, AppError> {
    let image = server
        .photo(thumb, size.unwrap_or(600))
        .await
        .map_err(|e| AppError::Upstream(e.to_string()))?;
    Ok((
        [
            (header::CONTENT_TYPE, image.content_type),
            (header::CACHE_CONTROL, "private, max-age=86400".to_string()),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
        ],
        image.bytes,
    )
        .into_response())
}

/// Keep each server inside the desktop's twelve-second request deadline.
/// One slow server must not discard a healthy server's reading.
async fn session_answers<F>(
    requests: impl IntoIterator<Item = F>,
    limit: std::time::Duration,
) -> Result<Vec<Result<Vec<ServerSession>, String>>, AppError>
where
    F: Future<Output = Result<Vec<ServerSession>, EngineError>>,
{
    let answers = futures::future::join_all(requests.into_iter().map(|request| async move {
        match tokio::time::timeout(limit, request).await {
            Ok(answer) => answer.map_err(|e| e.to_string()),
            Err(_) => Err("The media server did not answer in time.".to_string()),
        }
    }))
    .await;
    if answers.iter().all(Result::is_err)
        && let Some(message) = answers.iter().find_map(|a| a.as_ref().err())
    {
        return Err(AppError::Upstream(message.clone()));
    }
    Ok(answers)
}

/// Matching owner replicas can serve the same reference. Bind it to the effective
/// endpoint, credential and applied revision without sending those values to the browser.
/// Only the stats grant admits a request, even with a valid reference.
fn art_mac(
    server: &crate::core::config::MediaServerConfig,
    revision: i64,
    item: &str,
    expires: i64,
) -> Option<Hmac<Sha256>> {
    let secret = server.secret.as_deref().filter(|s| !s.is_empty())?;
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).ok()?;
    mac.update(b"singularr/session-poster/v1\0");
    mac.update(&revision.to_be_bytes());
    mac.update(&expires.to_be_bytes());
    let endpoint = server.endpoint()?;
    for part in [
        server.kind.as_str(),
        &server.id,
        endpoint.trim_end_matches('/'),
        item,
    ] {
        mac.update(part.as_bytes());
        mac.update(&[0]);
    }
    Some(mac)
}

fn session_art(state: &AppState, server: &str, item: &str) -> Option<String> {
    let config = state.config.media_servers.iter().find(|s| s.id == server)?;
    let expires = Utc::now().timestamp() + 90;
    let mac = art_mac(config, state.applied_revision(), item, expires)?;
    let tag = hex::encode(mac.finalize().into_bytes());
    Some(format!(
        "/api/v1/server/sessions/{server}.{item}.{expires}.{tag}/poster"
    ))
}

fn poster_item<'a>(
    servers: &[crate::core::config::MediaServerConfig],
    revision: i64,
    id: &'a str,
    now: i64,
) -> Option<(&'a str, &'a str)> {
    if id.len() > 180 {
        return None;
    }
    let mut parts = id.split('.');
    let server = parts.next()?;
    let item = parts.next()?;
    let expires = parts.next()?.parse::<i64>().ok()?;
    let tag = hex::decode(parts.next()?).ok()?;
    if parts.next().is_some() || expires <= now || expires > now + 100 {
        return None;
    }
    let config = servers.iter().find(|s| s.id == server)?;
    art_mac(config, revision, item, expires)?
        .verify_slice(&tag)
        .ok()?;
    Some((server, item))
}

/// A short-lived reference issued by the current session list. No arbitrary server or item.
#[utoipa::path(get, path = "/api/v1/server/sessions/{id}/poster", tag = "server",
    params(("id" = String, Path, description = "Artwork reference from a live session")),
    responses((status = 200, description = "Verified artwork", content(("image/jpeg"), ("image/png"), ("image/webp"))),
        (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc), (status = 404, body = ProblemDoc),
        (status = 502, body = ProblemDoc), (status = 503, description = "The media server is changing")))]
async fn session_poster(
    State(state): State<AppState>,
    ApiPath(id): ApiPath<String>,
) -> Result<Response, AppError> {
    let missing = || AppError::not_found("Playback artwork is unavailable.");
    let current = || {
        poster_item(
            &state.config.media_servers,
            state.applied_revision(),
            &id,
            Utc::now().timestamp(),
        )
    };
    let (name, key) = current().ok_or_else(missing)?;
    let server = state.engines.media_server_of(name).ok_or_else(missing)?;
    server.item_thumb(key).ok_or_else(missing)?;
    let image = server
        .poster(key, 342)
        .await
        .map_err(|_| AppError::Upstream("Unreadable playback artwork.".into()))?
        .ok_or_else(missing)?;
    current().ok_or_else(missing)?;
    Ok((
        [
            (header::CONTENT_TYPE, image.content_type.as_str()),
            (header::CACHE_CONTROL, "private, no-store"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CONTENT_SECURITY_POLICY, "default-src 'none'"),
        ],
        image.bytes,
    )
        .into_response())
}

/// What is playing on the media servers: title, person, progress, how each stream is delivered
/// (direct play, direct stream or transcode, with the file's and the stream's resolution and
/// bitrate) and the bandwidth it takes. Returns 502 when all servers fail.
/// A partial answer identifies unavailable servers in sources.
#[utoipa::path(get, path = "/api/v1/server/sessions", tag = "server",
    responses((status = 200, body = Sessions), (status = 502, body = ProblemDoc), (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc)))]
async fn sessions(State(state): State<AppState>, caller: Caller) -> ApiResult<Sessions> {
    if state.engines.media_servers.is_empty() {
        return Ok(Json(Sessions {
            configured: false,
            sources: Vec::new(),
            sessions: Vec::new(),
        }));
    }
    let asked = session_answers(
        state
            .engines
            .media_servers
            .iter()
            .map(|server| server.sessions()),
        std::time::Duration::from_secs(8),
    )
    .await?;
    let show_network =
        viewer_network_owner(&caller) && crate::plays::service::keep_addresses(&state.settings);
    // What plays is shown without its start when the history cannot be read.
    let started = crate::plays::store::running(&state.pool)
        .await
        .unwrap_or_default();
    let mut sources = Vec::with_capacity(asked.len());
    let mut sessions = Vec::new();
    for (server, result) in state.engines.media_servers.iter().zip(asked) {
        sources.push(SessionSource {
            id: server.id().to_string(),
            available: result.is_ok(),
        });
        if let Ok(rows) = result {
            sessions.extend(rows.into_iter().map(|s| {
                Session {
                    server: server.id().to_string(),
                    poster: match s.kind.as_str() {
                        "episode" => s.show_key.as_deref(),
                        "track" => s.album_key.as_deref(),
                        _ => None,
                    }
                    .or(s.rating_key.as_deref())
                    .filter(|key| server.item_thumb(key).is_some())
                    .and_then(|key| session_art(&state, server.id(), key)),
                    year: s.year,
                    offset_ms: s.offset_ms.filter(|v| *v >= 0),
                    duration_ms: s.duration_ms.filter(|v| *v > 0),
                    started_at: s.session_id.and_then(|session| {
                        started
                            .get(&(server.id().to_string(), session, s.rating_key))
                            .copied()
                    }),
                    delivery: session_delivery(&s.delivery, &s.decision),
                    bandwidth: s.bandwidth,
                    network: network(s.local, show_network),
                    platform: s.platform,
                    product: s.product,
                    kind: s.kind,
                    title: s.title,
                    show: s.show,
                    season: s.season,
                    episode: s.episode,
                    person: s.person,
                    player: s.player,
                    state: s.state,
                    progress: s.progress,
                    decision: s.decision,
                }
            }));
        }
    }
    Ok(Json(Sessions {
        configured: true,
        sources,
        sessions,
    }))
}

/// Albums and artists as the media servers know them, with cover art and photos through
/// Singularr, formats, qualities, problems, and the folder's files no server knows.
#[utoipa::path(get, path = "/api/v1/music", tag = "server",
    responses((status = 200, body = Music), (status = 401, body = ProblemDoc)))]
async fn music(State(state): State<AppState>) -> ApiResult<Music> {
    let first = state.config.first_media_server();
    let albums = music_store::server_albums(&state.pool).await?;
    let artists = music_store::server_artists(&state.pool).await?;
    let server_files = music_store::server_track_files(&state.pool).await?;
    let missing = if server_files.is_empty() {
        Vec::new()
    } else {
        files_not_on_server(
            &music_store::folder_track_paths(&state.pool).await?,
            &server_files,
        )
    };
    let dupes = duplicates(&albums);
    Ok(Json(Music {
        albums: albums
            .iter()
            .map(|a| music_album(a, &dupes, first))
            .collect(),
        artists: artists.iter().map(|a| music_artist(a, first)).collect(),
        problem_labels: PROBLEMS
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        files_not_on_server_total: missing.len(),
        files_not_on_server: missing.into_iter().take(500).collect(),
    }))
}

/// One album with its tracks, from its media server (`album-<item key>` on the first media
/// server, `album-<server>_<item key>` on another). A numeric id is an album of the music
/// folder's scan and answers in that model (`AlbumDetail`).
#[utoipa::path(get, path = "/api/v1/music/albums/{id}", tag = "server",
    params(("id" = String, Path, description = "`album-<item key>`, `album-<server>_<item key>`, or the folder album's number")),
    responses((status = 200, body = AlbumRecord), (status = 404, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn album(
    State(state): State<AppState>,
    ApiPath(id): ApiPath<String>,
) -> Result<Response, AppError> {
    let not_found = || AppError::not_found(format!("The server has no album {id}."));
    let Some((server, key)) = parse_server_music_id("album", &id) else {
        if id.starts_with("album-") {
            return Err(not_found());
        }
        let n: i64 = id
            .parse()
            .map_err(|_| AppError::bad_request(format!("`{id}` is not an album id")))?;
        return Ok(Json(music_service::album(&state.pool, n).await?).into_response());
    };
    let first = state.config.first_media_server();
    let all = music_store::server_albums(&state.pool).await?;
    let a = named(&all, album_of, server, key, first).ok_or_else(not_found)?;
    let summary = music_album(a, &duplicates(&all), first);
    let tracks = music_store::server_album_tracks(&state.pool, &a.server, &a.rating_key).await?;
    let record = AlbumRecord {
        id: summary.id,
        title: summary.title,
        artist: summary.artist,
        artist_id: summary.artist_id,
        year: summary.year,
        released: summary.released,
        genre: summary.genre,
        label: summary.label,
        duration: summary.duration,
        format: summary.format,
        quality: summary.quality,
        size: summary.size,
        plays: summary.plays,
        added: summary.added,
        cover: summary.cover,
        problems: summary.problems,
        path: a.file.as_deref().and_then(folder_of),
        track_count: summary.tracks,
        tracks: tracks
            .into_iter()
            .map(|t| AlbumTrack {
                n: t.number.filter(|n| *n > 0),
                disc: t.disc.filter(|d| *d > 0).unwrap_or(1),
                title: t.title,
                artist: t.artist.filter(|ar| Some(ar) != a.artist.as_ref()),
                duration: (t.duration_ms.unwrap_or(0) as f64 / 600.0).round() / 100.0,
                format: t.codec.map(|c| c.to_ascii_uppercase()).unwrap_or_default(),
                bitrate: t.bitrate.filter(|b| *b > 0),
                size: t.size_bytes.unwrap_or(0),
            })
            .collect(),
    };
    Ok(Json(record).into_response())
}

/// One artist with their albums, from their media server (`artist-<item key>` on the first
/// media server, `artist-<server>_<item key>` on another). A numeric id is an artist of the
/// music libraries' scan and answers in that model (`ArtistDetail`).
#[utoipa::path(get, path = "/api/v1/music/artists/{id}", tag = "server",
    params(("id" = String, Path, description = "`artist-<item key>`, `artist-<server>_<item key>`, or the folder artist's number")),
    responses((status = 200, body = ArtistRecord), (status = 404, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn artist(
    State(state): State<AppState>,
    ApiPath(id): ApiPath<String>,
) -> Result<Response, AppError> {
    let not_found = || AppError::not_found(format!("The server has no artist {id}."));
    let Some((server, key)) = parse_server_music_id("artist", &id) else {
        if id.starts_with("artist-") {
            return Err(not_found());
        }
        let n: i64 = id
            .parse()
            .map_err(|_| AppError::bad_request(format!("`{id}` is not an artist id")))?;
        return Ok(Json(music_service::artist(&state.pool, n).await?).into_response());
    };
    let first = state.config.first_media_server();
    let artists = music_store::server_artists(&state.pool).await?;
    let a = named(&artists, artist_of, server, key, first).ok_or_else(not_found)?;
    let albums = music_store::server_albums(&state.pool).await?;
    let dupes = duplicates(&albums);
    let mut discography: Vec<MusicAlbum> = albums
        .iter()
        .filter(|al| {
            al.server == a.server && al.artist_key.as_deref() == Some(a.rating_key.as_str())
        })
        .map(|al| music_album(al, &dupes, first))
        .collect();
    discography.sort_by(|x, y| y.year.cmp(&x.year).then_with(|| x.title.cmp(&y.title)));
    Ok(Json(ArtistRecord {
        artist: music_artist(a, first),
        discography,
    })
    .into_response())
}

/// An artist's photo, made by their media server at `?size=` pixels.
#[utoipa::path(get, path = "/api/v1/music/artists/{id}/photo", tag = "server",
    params(("id" = String, Path, description = "`artist-<item key>` or `artist-<server>_<item key>`"), ImageQuery),
    responses((status = 200, description = "The image"), (status = 404, body = ProblemDoc), (status = 502, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn artist_photo(
    State(state): State<AppState>,
    ApiPath(id): ApiPath<String>,
    ApiQuery(q): ApiQuery<ImageQuery>,
) -> Result<Response, AppError> {
    // A bare key is the first media server's artist, as it was before ids named a server.
    let id = if id.starts_with("artist-") {
        id
    } else {
        format!("artist-{id}")
    };
    server_image(&state, "artist", &id, q.size).await
}

#[derive(Debug, Clone, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct VideosQuery {
    /// The library's id: a media server's section (`<server>-<section key>`) or a home video or
    /// other video library of Singularr's. The first plain video library when absent.
    pub id: Option<String>,
}

/// A plain video library.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct VideoLibrary {
    pub id: String,
    /// `homevideo`, or `video` for a library of other videos.
    pub kind: String,
    pub name: String,
    /// Bytes over its recordings.
    pub size: i64,
    /// Recordings.
    pub titles: usize,
}

/// A part of a recording, from the owner's notes on the tape.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct VideoEvent {
    pub label: String,
    /// Minutes from the start, when set.
    pub start: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct Years {
    pub from: Option<i32>,
    pub to: Option<i32>,
}

/// One recording of a plain video library: what the server has of the file, and what the
/// owner noted about the tape (by the file's name).
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct Recording {
    /// `video-<rating key>`, or `tape-<id>` for a tape of the folder the server does not list.
    pub id: String,
    pub title: String,
    pub year: Option<i32>,
    pub years: Years,
    /// Minutes.
    pub duration: Option<i64>,
    /// `H.264`, `HEVC`, `MPEG-2`.
    pub codec: Option<String>,
    /// Lines.
    pub height: Option<i64>,
    /// The file's name.
    pub file: String,
    pub size: i64,
    pub added: Option<DateTime<Utc>>,
    /// A still made by the server, through Singularr; null when there is none.
    pub still: Option<String>,
    pub events: Vec<VideoEvent>,
    pub people: Vec<String>,
    pub places: Vec<String>,
    /// The tape the notes belong to (`PATCH /api/v1/home-movies/{id}`), when there is one.
    pub tape: Option<i64>,
    pub uncertain: bool,
    pub private: bool,
    pub plays: i64,
}

/// A plain video library and its recordings (`GET /api/v1/library/videos`).
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct Videos {
    pub library: VideoLibrary,
    pub recordings: Vec<Recording>,
}

/// A video codec as people write it: its name in `singularr_core::media`, the names of every
/// page, and a word that names no codec known there in capitals.
fn codec_name(codec: &str) -> String {
    use singularr_core::media::Video;
    match Video::read(codec) {
        Some(Video::Other(word)) => word.to_ascii_uppercase(),
        Some(v) => v.name().to_string(),
        None => String::new(),
    }
}

fn file_name(path: &str) -> String {
    path.rsplit(['/', '\\']).next().unwrap_or(path).to_string()
}

fn events_of(t: &Tape) -> Vec<VideoEvent> {
    t.chapters
        .iter()
        .map(|c| VideoEvent {
            label: c.label.clone(),
            start: c.start_seconds.map(|s| (f64::from(s) / 6.0).round() / 10.0),
        })
        .collect()
}

/// A plain video library (a media server's library of personal media, a video library no
/// manager looks after, or a home video or other video library of Singularr's) with its
/// recordings: each file as its server has it, with the owner's notes on the recording of the
/// same name (title, years, events, people, places). Without a media server section the
/// library's recordings alone are listed. A section of the server reads the notes of every home
/// video library; a library of Singularr's reads its own.
#[utoipa::path(get, path = "/api/v1/library/videos", tag = "server", params(VideosQuery),
    responses((status = 200, body = Videos), (status = 404, body = ProblemDoc), (status = 502, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn videos(
    State(state): State<AppState>,
    ApiQuery(q): ApiQuery<VideosQuery>,
) -> ApiResult<Videos> {
    let libraries = catalog_store::library_names(&state.pool).await?;
    let owned: Vec<crate::catalog::defined::ActiveLibrary> =
        crate::catalog::defined::active(&state.pool)
            .await?
            .into_iter()
            .filter(|l| homemovies::KINDS.contains(&l.definition.kind.as_str()))
            .collect();
    let wanted = q.id.as_deref().map(str::trim).filter(|i| !i.is_empty());
    // An explicit id can still open recordings in older unmanaged video libraries.
    let plain = |l: &&catalog_store::LibraryName| {
        plain_video(
            l.kind.as_deref(),
            l.section_key.is_some(),
            l.managed_by.is_some(),
        )
    };
    let section = match wanted {
        Some(id) if owned.iter().any(|l| l.id == id) => None,
        Some(id) => Some(
            libraries
                .iter()
                .find(|l| l.id == id)
                .filter(plain)
                .ok_or_else(|| {
                    AppError::not_found(format!("`{id}` is not a plain video library."))
                })?,
        ),
        None => libraries
            .iter()
            .find(|l| l.kind.as_deref() == Some("homevideo"))
            .or_else(|| libraries.iter().find(plain)),
    };
    let (library, server_section, tapes) = match section {
        Some(l) => {
            let tapes = homemovies::of_kinds(&state.pool, &["homevideo"]).await?;
            let library = VideoLibrary {
                id: l.id.clone(),
                kind: "homevideo".to_string(),
                name: l.name.clone(),
                size: 0,
                titles: 0,
            };
            (library, Some(l), tapes)
        }
        None => {
            let own = match wanted {
                Some(id) => owned.iter().find(|l| l.id == id),
                None => owned.first(),
            }
            .ok_or_else(|| AppError::not_found("The server has no plain video library."))?;
            let tapes = homemovies::of_library(&state.pool, &own.id).await?;
            let linked = own
                .section_library
                .as_deref()
                .and_then(|s| libraries.iter().find(|l| l.id == s));
            let library = VideoLibrary {
                id: own.id.clone(),
                kind: own.definition.kind.clone(),
                name: own
                    .definition
                    .choices
                    .display_name
                    .clone()
                    .unwrap_or_default(),
                size: 0,
                titles: 0,
            };
            (library, linked, tapes)
        }
    };
    let present: Vec<&Tape> = tapes.iter().filter(|t| !t.missing).collect();
    let mut by_file: HashMap<String, Vec<&Tape>> = HashMap::new();
    for t in &present {
        by_file
            .entry(t.file_name.to_lowercase())
            .or_default()
            .push(*t);
    }
    // The library's own server; a still names it unless it is the first media server.
    let server = server_section
        .and_then(|l| l.integration.as_deref())
        .and_then(|id| state.engines.media_server_of(id));
    let first = state.engines.media_server().map(|s| s.id().to_string());
    let still_of = |key: &str, server: &str| {
        if first.as_deref() == Some(server) {
            format!("/api/v1/library/videos/video-{key}/still")
        } else {
            format!(
                "/api/v1/library/videos/video-{key}/still?server={}",
                encode_component(server)
            )
        }
    };
    let mut recordings: Vec<Recording> = match (
        server,
        server_section.and_then(|l| l.section_key.as_deref()),
    ) {
        (Some(server), Some(section)) => server
            .videos(section)
            .await
            .map_err(|e| AppError::Upstream(e.to_string()))?
            .into_iter()
            .map(|v| {
                let file = v.file.as_deref().map(file_name).unwrap_or_default();
                let tape = recording_of(&by_file, v.file.as_deref());
                let year = tape.and_then(|t| t.year_from).or(v.year);
                Recording {
                    id: format!("video-{}", v.rating_key),
                    title: tape
                        .map(|t| t.title.clone())
                        .filter(|t| !t.is_empty())
                        .unwrap_or_else(|| v.title.clone()),
                    year,
                    years: Years {
                        from: year,
                        to: tape.and_then(|t| t.year_to).or(year),
                    },
                    duration: v.duration_ms.map(|ms| (ms + 30_000) / 60_000),
                    codec: v.codec.as_deref().map(codec_name),
                    height: v.height,
                    size: v.size.unwrap_or(0),
                    added: v.added,
                    still: v
                        .thumb
                        .as_ref()
                        .map(|_| still_of(&v.rating_key, server.id())),
                    events: tape.map(events_of).unwrap_or_default(),
                    people: tape.map(|t| t.people.clone()).unwrap_or_default(),
                    places: tape.map(|t| t.places.clone()).unwrap_or_default(),
                    tape: tape.map(|t| t.id),
                    uncertain: tape.is_some_and(|t| t.uncertain),
                    private: tape.is_some_and(|t| t.private),
                    plays: v.plays,
                    file,
                }
            })
            .collect(),
        _ => present
            .iter()
            .map(|t| Recording {
                id: format!("tape-{}", t.id),
                title: t.title.clone(),
                year: t.year_from,
                years: Years {
                    from: t.year_from,
                    to: t.year_to.or(t.year_from),
                },
                duration: None,
                codec: None,
                height: None,
                file: t.file_name.clone(),
                size: t.size_bytes,
                added: Some(t.first_seen_at),
                still: None,
                events: events_of(t),
                people: t.people.clone(),
                places: t.places.clone(),
                tape: Some(t.id),
                uncertain: t.uncertain,
                private: t.private,
                plays: 0,
            })
            .collect(),
    };
    recordings.sort_by(|a, b| {
        a.year
            .unwrap_or(i32::MAX)
            .cmp(&b.year.unwrap_or(i32::MAX))
            .then_with(|| a.file.cmp(&b.file))
    });
    Ok(Json(Videos {
        library: VideoLibrary {
            size: recordings.iter().map(|r| r.size).sum(),
            titles: recordings.len(),
            ..library
        },
        recordings,
    }))
}

/// The recording a media server's file is: of the recordings with its file name, the one whose
/// path ends the file's path in the most folders. None when two end it alike.
fn recording_of<'a>(
    by_file: &HashMap<String, Vec<&'a Tape>>,
    file: Option<&str>,
) -> Option<&'a Tape> {
    let parts: Vec<String> = file?
        .split(['/', '\\'])
        .filter(|p| !p.is_empty())
        .map(str::to_lowercase)
        .collect();
    let candidates = by_file.get(parts.last()?)?;
    let ends = |t: &Tape| {
        t.path
            .split('/')
            .rev()
            .zip(parts.iter().rev())
            .take_while(|(a, b)| a.to_lowercase() == **b)
            .count()
    };
    let best = candidates.iter().map(|&t| ends(t)).max()?;
    let mut top = candidates.iter().copied().filter(|&t| ends(t) == best);
    let one = top.next()?;
    top.next().is_none().then_some(one)
}

/// A recording's still, made by its media server at `?size=` pixels. `?server=` names the
/// server when it is not the first one, as the recording's `still` address does.
#[utoipa::path(get, path = "/api/v1/library/videos/{id}/still", tag = "server",
    params(("id" = String, Path, description = "`video-<item key>`"), StillQuery),
    responses((status = 200, description = "The image"), (status = 400, body = ProblemDoc), (status = 404, body = ProblemDoc), (status = 502, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn video_still(
    State(state): State<AppState>,
    ApiPath(id): ApiPath<String>,
    ApiQuery(q): ApiQuery<StillQuery>,
) -> Result<Response, AppError> {
    let server = server_named(&state, q.server.as_deref())?;
    let thumb = id
        .strip_prefix("video-")
        .and_then(|key| server.item_thumb(key))
        .ok_or_else(|| AppError::bad_request(format!("`{id}` is not a recording id")))?;
    photo(server, &thumb, q.size).await
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/server/sessions", get(sessions))
        .route("/server/sessions/{id}/poster", get(session_poster))
        .route("/music", get(music))
        .route("/music/albums/{id}", get(album))
        .route("/music/artists/{id}", get(artist))
        .route("/music/artists/{id}/photo", get(artist_photo))
        .route(
            "/library/posters/{kind}/{tmdb}",
            get(super::artwork::poster),
        )
        .route("/library/videos", get(videos))
        .route("/library/videos/{id}/still", get(video_still))
}

#[derive(OpenApi)]
#[openapi(
    paths(sessions, session_poster, music, album, artist, artist_photo, videos, video_still, super::artwork::poster),
    components(schemas(AlbumDetail, ArtistDetail)),
    tags((name = "server", description = "The media servers: what is playing, their music, their plain video libraries, their images"))
)]
struct ServerDoc;

pub fn openapi() -> utoipa::openapi::OpenApi {
    ServerDoc::openapi()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_art_rejects_expired_changed_and_retired_sources() {
        use crate::core::config::{MediaServerConfig, MediaServerKind};
        let mut servers = [MediaServerConfig {
            id: "east".into(),
            kind: MediaServerKind::Plex,
            url: Some("https://example.com".into()),
            secret: Some("fixture".into()),
            web_url: None,
        }];
        let mac = art_mac(&servers[0], 3, "42", 190).unwrap();
        let tag = hex::encode(mac.finalize().into_bytes());
        let id = format!("east.42.190.{tag}");
        assert_eq!(poster_item(&servers, 3, &id, 100), Some(("east", "42")));
        assert!(poster_item(&servers, 3, &id, 190).is_none());
        assert!(poster_item(&servers, 4, &id, 100).is_none());
        assert!(poster_item(&servers, 3, &format!("east.43.190.{tag}"), 100).is_none());
        servers[0].secret = Some("replacement".into());
        assert!(poster_item(&servers, 3, &id, 100).is_none());
    }

    #[tokio::test]
    async fn a_stalled_server_does_not_hide_another_servers_session_reading() {
        async fn read(stall: bool) -> Result<Vec<ServerSession>, EngineError> {
            if stall {
                return std::future::pending().await;
            }
            Ok(Vec::new())
        }
        let limit = std::time::Duration::from_millis(20);
        let answers = session_answers([read(true), read(false)], limit)
            .await
            .unwrap();
        assert!(answers[0].is_err());
        assert!(answers[1].as_ref().unwrap().is_empty());
        assert!(matches!(
            session_answers([read(true), read(true)], limit).await,
            Err(AppError::Upstream(_))
        ));
    }

    fn album(codecs: &[&str], bitrates: (i64, i64), thumb: bool) -> music_store::ServerAlbumRow {
        music_store::ServerAlbumRow {
            server: "plex".into(),
            rating_key: "120210".into(),
            artist_key: Some("120209".into()),
            artist: Some("+44".into()),
            title: "When Your Heart Stops Beating".into(),
            year: Some(2006),
            released: Some("2006-10-03".into()),
            genres: vec!["Pop/Rock".into()],
            label: Some("Interscope Records".into()),
            thumb: thumb.then(|| "/library/metadata/120210/thumb/1".into()),
            added_at: None,
            plays: 0,
            tracks: 2,
            duration_ms: 2_700_000,
            size_bytes: 100,
            codecs: codecs.iter().map(|c| c.to_string()).collect(),
            bitrate: Some((bitrates.0 + bitrates.1) / 2),
            min_bitrate: Some(bitrates.0),
            max_bitrate: Some(bitrates.1),
            discs: vec![Some(1), Some(1)],
            numbers: vec![Some(1), Some(2)],
            file: Some("/music/+44/When Your Heart Stops Beating/01 Lycanthrope.mp3".into()),
        }
    }

    #[test]
    fn an_album_says_its_format_quality_cover_and_problems() {
        let none = HashSet::new();
        let first = Some("plex");
        let a = music_album(&album(&["mp3"], (320, 320), true), &none, first);
        assert_eq!(
            (a.id.as_str(), a.artist_id.as_deref()),
            ("album-120210", Some("artist-120209"))
        );
        assert_eq!((a.format.as_str(), a.quality.as_str()), ("MP3", "MP3 320"));
        assert_eq!(a.duration, 45);
        assert_eq!(
            a.cover.as_deref(),
            Some("/api/v1/music/albums/album-120210/cover")
        );
        assert!(a.problems.is_empty(), "{:?}", a.problems);
        // An album of another server names it: two servers can hold one key.
        let mut other = album(&["mp3"], (320, 320), true);
        other.server = "emby".into();
        let b = music_album(&other, &none, first);
        assert_eq!(
            (b.id.as_str(), b.artist_id.as_deref(), b.cover.as_deref()),
            (
                "album-emby_120210",
                Some("artist-emby_120209"),
                Some("/api/v1/music/albums/album-emby_120210/cover")
            )
        );
        let low = music_album(&album(&["mp3"], (128, 128), false), &none, first);
        assert_eq!(low.problems, vec!["low-bitrate", "no-cover"]);
        assert_eq!(low.quality, "MP3 128");
        assert!(low.cover.is_none());
        assert_eq!(
            music_album(&album(&["mp3"], (190, 260), true), &none, first).quality,
            "MP3 VBR"
        );
        let flac = music_album(&album(&["flac"], (900, 1100), true), &none, first);
        assert_eq!(
            (flac.format.as_str(), flac.quality.as_str()),
            ("FLAC", "FLAC")
        );
        let mixed = music_album(&album(&["flac", "mp3"], (320, 900), true), &none, first);
        assert_eq!(
            (mixed.format.as_str(), mixed.quality.as_str()),
            ("Mixed", "Mixed")
        );
        assert!(mixed.problems.iter().any(|p| p == "mixed-formats"));
        let json = serde_json::to_value(&a).unwrap();
        assert_eq!(json["artistId"], "artist-120209");
        assert_eq!(json["released"], "2006-10-03");
    }

    #[test]
    fn gaps_untagged_albums_and_duplicates_are_found() {
        assert!(!track_gaps(&[Some(1), Some(1)], &[Some(1), Some(2)]));
        assert!(track_gaps(&[Some(1), Some(1)], &[Some(1), Some(3)]));
        assert!(track_gaps(&[None, None], &[Some(1), None]));
        assert!(
            !track_gaps(&[Some(1), Some(2)], &[Some(1), Some(1)]),
            "two discs"
        );
        let mut unknown = album(&["mp3"], (128, 128), true);
        unknown.title = "[Unknown Album]".into();
        assert!(untagged(&unknown));
        let mut again = album(&["mp3"], (128, 128), true);
        again.rating_key = "999".into();
        again.title = "When Your Heart  Stops beating".into();
        // The same album on another server, under a key the first server uses too: neither a
        // duplicate nor the first server's album.
        let mut elsewhere = album(&["mp3"], (128, 128), true);
        elsewhere.server = "emby".into();
        let dupes = duplicates(&[album(&["mp3"], (128, 128), true), again, unknown, elsewhere]);
        let of = |server: &str, key: &str| (server.to_string(), key.to_string());
        assert!(dupes.contains(&of("plex", "120210")) && dupes.contains(&of("plex", "999")));
        assert!(!dupes.contains(&of("emby", "120210")));
        assert_eq!(dupes.len(), 2);
    }

    #[test]
    fn files_are_compared_by_album_folder_and_name() {
        let folder = vec![
            "+44/When Your Heart Stops Beating (2006)/01 Lycanthrope.mp3".to_string(),
            "Some Artist/Lost Album/01 Track.flac".to_string(),
        ];
        let server =
            vec!["/music/+44/When Your Heart Stops Beating (2006)/01 Lycanthrope.mp3".to_string()];
        assert_eq!(
            files_not_on_server(&folder, &server),
            vec!["Some Artist/Lost Album/01 Track.flac"]
        );
        assert_eq!(
            folder_of("/music/+44/Album/01.mp3").as_deref(),
            Some("/music/+44/Album")
        );
        assert_eq!(codec_name("h264"), "H.264");
        assert_eq!(codec_name("mpeg2video"), "MPEG-2");
        assert_eq!(codec_name("mpeg4"), "MPEG-4 Part 2");
        assert_eq!(codec_name("prores"), "PRORES");
    }
}
