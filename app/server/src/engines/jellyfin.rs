//! Checked transport for the optional media servers.
use crate::core::config::MediaServerConfig;
use crate::core::outbound::{Body, Class, OutRequest, OutResponse, Outbound, expect_ok};
pub use singularr_connector_servers::jellyfin::*;
use singularr_connector_servers::{ActEndpoint, Endpoint, Read, plex::SCAN};
use singularr_sdk::{async_trait, kinds::EngineError};

pub(super) struct Configured {
    id: String,
    api: String,
    dialect: Dialect,
    key: String,
    out: Outbound,
}

impl Configured {
    pub(super) fn new(config: &MediaServerConfig, dialect: Dialect, out: Outbound) -> Option<Self> {
        use crate::core::config::MediaServerKind;
        if !matches!(
            (config.kind, dialect),
            (MediaServerKind::Jellyfin, Dialect::Jellyfin) | (MediaServerKind::Emby, Dialect::Emby)
        ) {
            return None;
        }
        let api = api_root(&config.endpoint()?, dialect);
        Some(Self {
            id: config.id.clone(),
            api,
            dialect,
            key: config.secret.clone()?,
            out,
        })
    }

    /// The request with the key in its header, once the way out admits it.
    fn signed(&self, req: OutRequest, class: Class) -> Result<OutRequest, EngineError> {
        self.out
            .admit_integration(&req, &self.id, &self.api, Some(class))?;
        Ok(match self.dialect {
            Dialect::Jellyfin => req.header(
                "Authorization",
                format!("MediaBrowser Token=\"{}\"", self.key),
            ),
            Dialect::Emby => req.header("X-Emby-Token", self.key.clone()),
        })
    }
}

#[async_trait]
impl ActEndpoint for Configured {
    async fn send(&self, path: &str, body: &serde_json::Value) -> Result<(), EngineError> {
        let url = format!("{}{path}", self.api);
        let req = self.signed(
            OutRequest::post(&url, Body::Json(body.to_string())),
            Class::Act(SCAN),
        )?;
        let res = self.out.send(req).await?;
        expect_ok(&url, &res)?;
        Ok(())
    }
}

#[async_trait]
impl Endpoint for Configured {
    async fn read(&self, path: &str, kind: Read) -> Result<OutResponse, EngineError> {
        let url = format!("{}{path}", self.api);
        let req = self.signed(OutRequest::get(&url), Class::Read)?;
        let accept = if matches!(kind, Read::Json) {
            "application/json"
        } else {
            "image/jpeg,image/png,image/webp"
        };
        let req = req.header("Accept", accept);
        let mut res = if matches!(kind, Read::Poster) {
            self.out.send_limited(req, 4 * 1024 * 1024).await?
        } else {
            self.out.send(req).await?
        };
        if !(matches!(kind, Read::Poster) && matches!(res.status, 401 | 403 | 404 | 410)) {
            expect_ok(&url, &res)?;
        }
        res.headers
            .retain(|(name, _)| name.eq_ignore_ascii_case("content-type"));
        Ok(res)
    }
}

#[cfg(test)]
pub(crate) fn connect(
    config: &MediaServerConfig,
    dialect: Dialect,
    out: Outbound,
) -> Option<Jellyfin> {
    Some(Jellyfin::new(
        config.id.clone(),
        config.web_url.as_deref().or(config.url.as_deref())?,
        dialect,
        std::sync::Arc::new(Configured::new(config, dialect, out)?),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::config::MediaServerKind;
    use crate::core::outbound::recorded::Recorded;
    use crate::core::outbound::{Access, Allowlist, Method};
    use serde_json::{Value, json};
    use singularr_sdk::kinds::{Delivery, MediaServer};
    use std::sync::Arc;

    const JELLYFIN: &str = "http://10.0.0.40:8096";
    const EMBY: &str = "http://10.0.0.41:8096";
    const KEY: &str = "0123456789abcdef0123456789abcdef";
    /// The demo's libraries, by their ids.
    const MOVIES: &str = "f137a2dd21bbc1b99aa5c0f6bf02a805";
    const MUSIC: &str = "7e64e319657a9516ec78490da03edccb";
    /// The demo's administrator and its account number.
    const ADMIN: &str = "554d873d210d499b877a54bdda50a3c1";
    const ADMIN_NUMBER: i64 = 6_004_263_143_739_604;

    fn fixture(name: &str) -> String {
        let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
    }

    fn json(name: &str) -> Value {
        serde_json::from_str(&fixture(name)).unwrap()
    }

    /// An adapter over recorded answers, held to the calls its dialect declares.
    fn server(dialect: Dialect, base: &str, recorded: Arc<Recorded>) -> Jellyfin {
        let mut allow = Allowlist::default();
        allow
            .allow_integration(dialect.kind(), &api_root(base, dialect), calls(dialect))
            .unwrap();
        let config = MediaServerConfig {
            id: dialect.kind().to_string(),
            kind: match dialect {
                Dialect::Jellyfin => MediaServerKind::Jellyfin,
                Dialect::Emby => MediaServerKind::Emby,
            },
            url: Some(base.to_string()),
            secret: Some(KEY.to_string()),
            web_url: None,
        };
        connect(&config, dialect, Outbound::with_transport(allow, recorded)).unwrap()
    }

    #[tokio::test]
    async fn playback_posters_use_the_dialect_and_require_a_decodable_image() {
        for (dialect, base) in [(Dialect::Jellyfin, JELLYFIN), (Dialect::Emby, EMBY)] {
            let recorded = Recorded::new();
            let reader = server(dialect, base, recorded.clone());
            let root = api_root(base, dialect);
            let path = format!("{root}/Items/42/Images/Primary");
            let png = include_bytes!("../../tests/fixtures/native_poster.png");
            let headers = &[("content-type", "image/png")];
            recorded.answer_bytes_with(Method::Get, &path, 200, png, headers);
            let result = reader.poster("42", 342).await.unwrap().unwrap();
            assert_eq!(result.bytes.as_slice(), png);
            recorded.answer_with(Method::Get, &path, 200, "invalid", headers);
            assert!(reader.poster("42", 342).await.is_err());
            assert!(reader.poster("bad/key", 342).await.unwrap().is_none());
        }
    }

    #[tokio::test]
    async fn jellyfin_is_read_from_its_answers_with_get_alone() {
        let recorded = Recorded::new();
        let at = |path: &str| format!("{JELLYFIN}{path}");
        for (path, file) in [
            ("/System/Info", "jellyfin/system_info.json"),
            ("/Library/VirtualFolders", "jellyfin/virtual_folders.json"),
            ("/Users", "jellyfin/users.json"),
            ("/Sessions", "jellyfin/sessions.json"),
            (
                "/Items?ParentId=f137a2dd21bbc1b99aa5c0f6bf02a805&IncludeItemTypes=Movie&",
                "jellyfin/items_movies.json",
            ),
            (
                "/Items?ParentId=a656b907eb3a73532e40e44b968d0225&IncludeItemTypes=Series&",
                "jellyfin/items_shows.json",
            ),
            (
                "/Items?ParentId=7e64e319657a9516ec78490da03edccb&IncludeItemTypes=MusicArtist&",
                "jellyfin/items_artists.json",
            ),
            (
                "/Items?ParentId=7e64e319657a9516ec78490da03edccb&IncludeItemTypes=MusicAlbum&",
                "jellyfin/items_albums.json",
            ),
            (
                "/Items?ParentId=7e64e319657a9516ec78490da03edccb&IncludeItemTypes=Audio&",
                "jellyfin/items_tracks.json",
            ),
        ] {
            recorded.answer(Method::Get, &at(path), 200, &fixture(file));
        }
        let j = server(Dialect::Jellyfin, JELLYFIN, recorded.clone());
        assert_eq!((j.id(), j.kind()), ("jellyfin", "jellyfin"));
        assert!(!j.keeps_history());
        let id = j.identity().await.unwrap();
        assert_eq!(
            (id.name.as_str(), id.version.as_deref(), id.plex_pass),
            ("Stable Demo", Some("12.4.0"), false)
        );
        assert_eq!(
            id.machine_id.as_deref(),
            Some("f0b3381645f04afb9a0e392e74b6a1b0")
        );
        // The server writes no operating system.
        assert_eq!(id.platform, None);

        let s = j.sections().await.unwrap();
        let kinds: Vec<(&str, &str, Vec<String>)> = s
            .iter()
            .map(|s| (s.title.as_str(), s.kind.as_str(), s.locations.clone()))
            .collect();
        assert_eq!(
            kinds,
            vec![
                ("Movies", "movie", vec!["/media/Movies".to_string()]),
                ("Shows", "show", vec!["/media/Shows".to_string()]),
                ("Music", "music", vec!["/media/Music".to_string()])
            ]
        );
        assert_eq!(s[0].key, MOVIES);

        let movies = j.items(&s[0]).await.unwrap();
        assert_eq!(movies.len(), 3);
        let bubble = &movies[0];
        assert_eq!(
            (
                bubble.title.as_str(),
                bubble.year,
                bubble.tmdb,
                bubble.imdb.as_deref()
            ),
            (
                "The Boy in the Plastic Bubble",
                Some(1976),
                Some(9878),
                Some("tt0074236")
            )
        );
        assert_eq!(bubble.rating_key, "edb39341c5039551a5157e51fe4a3364");
        assert_eq!((bubble.kind.as_str(), bubble.plays), ("movie", 1));
        assert!(bubble.last_played.is_some() && bubble.added.is_some());
        assert_eq!(
            bubble.thumb.as_deref(),
            Some("/Items/edb39341c5039551a5157e51fe4a3364/Images/Primary")
        );
        let shows = j.items(&s[1]).await.unwrap();
        let pioneer = shows.iter().find(|i| i.title == "Pioneer One").unwrap();
        assert_eq!(
            (
                pioneer.kind.as_str(),
                pioneer.tvdb,
                pioneer.tmdb,
                pioneer.episodes,
                pioneer.watched_episodes
            ),
            ("show", Some(170_551), Some(33_050), Some(6), Some(6))
        );
        // The items are asked as the first administrator sees them.
        assert!(
            recorded
                .urls_seen()
                .iter()
                .filter(|u| u.contains("/Items?"))
                .all(|u| u.contains(&format!("UserId={ADMIN}"))),
            "{:?}",
            recorded.urls_seen()
        );

        let artists = j.artists(MUSIC).await.unwrap();
        assert_eq!(artists[0].name, "Binaerpilot");
        assert_eq!(artists[0].genres, vec!["Electronic"]);
        let albums = j.albums(MUSIC).await.unwrap();
        let nemesis = albums.iter().find(|a| a.title == "Nemesis").unwrap();
        assert_eq!(
            (
                nemesis.artist.as_deref(),
                nemesis.artist_key.as_deref(),
                nemesis.year,
                nemesis.released.as_deref()
            ),
            (
                Some("Leap Fidei"),
                Some("78e6763b3d9b58c349a58ce5eb7877c1"),
                Some(2024),
                Some("2024-01-01")
            )
        );
        assert!(nemesis.thumb.is_some());
        let tracks = j.tracks(MUSIC).await.unwrap();
        let first = &tracks[0];
        assert_eq!(
            (
                first.album_key.as_str(),
                first.codec.as_deref(),
                first.bitrate,
                first.channels,
                first.number
            ),
            (
                "f7e6d83954e06a0d46724a6068fa21ff",
                Some("flac"),
                Some(764),
                Some(2),
                Some(10)
            )
        );
        assert!(first.file.as_deref().unwrap().ends_with("Jellyfin.flac"));

        let accounts = j.accounts().await.unwrap();
        assert_eq!(accounts.len(), 2);
        assert!(
            accounts
                .iter()
                .any(|a| a.id == ADMIN_NUMBER && a.name.as_deref() == Some("admin"))
        );

        // What plays now: two players; the idle sessions are left out. Each names its server.
        let playing = j.sessions().await.unwrap();
        assert_eq!(playing.len(), 2);
        assert!(playing.iter().all(|s| s.server == "jellyfin"));
        let episode = &playing[0];
        assert_eq!(
            (
                episode.kind.as_str(),
                episode.title.as_str(),
                episode.show.as_deref(),
                episode.season,
                episode.episode
            ),
            (
                "episode",
                "The Man From Mars",
                Some("Pioneer One"),
                Some(1),
                Some(2)
            )
        );
        assert_eq!(
            episode.show_key.as_deref(),
            Some("9bd5926326d651153928e0d11c6ee7cb")
        );
        assert_eq!(
            episode.session_id.as_deref(),
            Some("f1a90ee9283b19f079fd05309fe89d0e-b80159226d16576d4c0613750e27c072")
        );
        assert_eq!(
            (
                episode.person.as_deref(),
                episode.player.as_deref(),
                episode.product.as_deref()
            ),
            (Some("demo"), Some("Apple TV"), Some("Tide"))
        );
        assert_eq!(
            (episode.decision.as_str(), episode.state.as_deref()),
            ("direct play", Some("playing"))
        );
        assert_eq!(
            (episode.local, episode.address.as_deref()),
            (Some(false), Some("2001:db8::17"))
        );
        assert_eq!(
            episode.account_id,
            account_number("4ed1b8b42a7c4ea682f0fe5d08d4e278")
        );
        assert!(episode.progress.is_some_and(|p| p > 0.0 && p < 100.0));
        let movie = &playing[1];
        assert_eq!(
            (
                movie.kind.as_str(),
                movie.title.as_str(),
                movie.year,
                movie.delivery.source_resolution.as_deref(),
                movie.delivery.stream_resolution.as_deref()
            ),
            ("movie", "Dracula", Some(1931), Some("1080p"), Some("1080p"))
        );
        assert_eq!(movie.delivery.video.as_deref(), Some("direct play"));

        // GET alone, the key in its header and never in an address.
        assert!(recorded.methods_seen().iter().all(|m| *m == Method::Get));
        assert!(recorded.urls_seen().iter().all(|u| !u.contains(KEY)));
        assert!(recorded.calls_sent().iter().all(|c| {
            c.headers
                .iter()
                .any(|(n, v)| n == "Authorization" && v == &format!("MediaBrowser Token=\"{KEY}\""))
        }));
    }

    #[tokio::test]
    async fn a_transcode_says_what_the_file_is_and_what_is_sent() {
        let recorded = Recorded::new();
        recorded.answer(
            Method::Get,
            &format!("{JELLYFIN}/Sessions"),
            200,
            &fixture("jellyfin/sessions_transcode.json"),
        );
        let playing = server(Dialect::Jellyfin, JELLYFIN, recorded)
            .sessions()
            .await
            .unwrap();
        let s = &playing[0];
        assert_eq!(s.title, "Caminandes: Llama Drama");
        assert_eq!(
            (
                s.decision.as_str(),
                s.state.as_deref(),
                s.person.as_deref(),
                s.account_id
            ),
            (
                "transcode",
                Some("paused"),
                Some("admin"),
                Some(ADMIN_NUMBER)
            )
        );
        // The file is what the item's video stream says: no source rides along with it.
        assert_eq!(
            s.delivery,
            Delivery {
                video: Some("transcode".into()),
                audio: Some("direct stream".into()),
                source_resolution: Some("1080p".into()),
                source_bitrate: Some(2925),
                stream_resolution: Some("720p".into()),
                stream_bitrate: Some(2616),
                source_video_codec: Some("h264".into()),
                source_audio_codec: Some("aac".into()),
                source_audio_channels: Some(2),
                source_container: Some("mp4".into()),
                stream_video_codec: Some("h264".into()),
                stream_audio_codec: Some("aac".into()),
                stream_audio_channels: Some(2),
                stream_container: Some("ts".into()),
                transcode_reasons: vec!["VideoBitrateNotSupported".into()],
            }
        );
        // The app with its version and the device's id; the servers say nothing of a secure or
        // relayed connection.
        assert_eq!(
            (
                s.product.as_deref(),
                s.product_version.as_deref(),
                s.device_id.as_deref(),
                s.secure
            ),
            (
                Some("Jellyfin Android TV"),
                Some("0.18.11"),
                Some("fixtures-device-4"),
                None
            )
        );
        assert_eq!(
            container_word("mov,mp4,m4a,3gp,3g2,mj2").as_deref(),
            Some("mp4")
        );
        assert_eq!(container_word("MKV").as_deref(), Some("mkv"));
        // The audio track played: the stream at the session's index, not the first. Without an
        // index, the file's default.
        let item = serde_json::json!({"MediaStreams": [
            {"Type": "Video", "Index": 0, "Codec": "hevc"},
            {"Type": "Audio", "Index": 1, "Codec": "truehd", "Channels": 8},
            {"Type": "Audio", "Index": 2, "Codec": "ac3", "Channels": 6, "IsDefault": true},
            {"Type": "Audio", "Index": 3, "Codec": "aac", "Channels": 2}
        ]});
        assert_eq!(
            (file_of(&item, Some(3)).1, file_of(&item, Some(3)).2),
            (Some("aac".to_string()), Some(2))
        );
        assert_eq!(file_of(&item, None).1.as_deref(), Some("ac3"));
        assert_eq!(file_of(&item, Some(9)).1.as_deref(), Some("ac3"));
        assert_eq!(
            reasons(Some(
                &serde_json::json!({"TranscodeReasons": "AudioCodecNotSupported, ContainerNotSupported"})
            )),
            vec!["AudioCodecNotSupported", "ContainerNotSupported"]
        );
        assert_eq!((s.local, s.bandwidth), (Some(true), Some(2616)));
        assert_eq!(
            (s.offset_ms, s.duration_ms.is_some()),
            (Some(135_000), true)
        );
        // How each stream reaches the player, as the server's own dashboard reads it.
        let t = |video: Option<bool>| serde_json::json!({"IsVideoDirect": video});
        assert_eq!(
            stream_word(Some("DirectPlay"), Some(&t(Some(false))), "IsVideoDirect"),
            DIRECT_PLAY
        );
        assert_eq!(
            stream_word(Some("DirectStream"), Some(&t(Some(true))), "IsVideoDirect"),
            DIRECT_STREAM
        );
        assert_eq!(
            stream_word(Some("DirectStream"), None, "IsVideoDirect"),
            DIRECT_PLAY
        );
        assert_eq!(
            stream_word(Some("Transcode"), None, "IsVideoDirect"),
            TRANSCODE
        );
        assert_eq!(
            stream_word(Some("Transcode"), Some(&t(None)), "IsVideoDirect"),
            TRANSCODE
        );
        assert_eq!(stream_word(None, None, "IsVideoDirect"), DIRECT_PLAY);
        assert_eq!(overall(&[Some(DIRECT_STREAM), Some(TRANSCODE)]), TRANSCODE);
        assert_eq!(overall(&[None, Some(DIRECT_STREAM)]), DIRECT_STREAM);
        assert_eq!(overall(&[Some(DIRECT_PLAY), None]), DIRECT_PLAY);
    }

    #[tokio::test]
    async fn emby_differs_in_its_header_its_root_and_its_routes() {
        let recorded = Recorded::new();
        let at = |path: &str| format!("{EMBY}/emby{path}");
        for (path, file) in [
            ("/System/Info", "emby/system_info.json"),
            ("/Library/VirtualFolders/Query", "emby/virtual_folders.json"),
            ("/Users/Query", "emby/users.json"),
            ("/Sessions", "emby/sessions.json"),
            (
                "/Items?ParentId=3&IncludeItemTypes=Movie&",
                "emby/items_movies.json",
            ),
        ] {
            recorded.answer(Method::Get, &at(path), 200, &fixture(file));
        }
        // An address that names the API's root already is taken as it is.
        assert_eq!(api_root(&format!("{EMBY}/emby/"), Dialect::Emby), at(""));
        assert_eq!(api_root(EMBY, Dialect::Jellyfin), EMBY);
        let e = server(Dialect::Emby, EMBY, recorded.clone());
        assert_eq!(e.kind(), "emby");
        let id = e.identity().await.unwrap();
        assert_eq!(
            (
                id.name.as_str(),
                id.version.as_deref(),
                id.platform.as_deref()
            ),
            ("Den", Some("4.9.1.90"), Some("Linux"))
        );
        let s = e.sections().await.unwrap();
        let kinds: Vec<(&str, &str, &str)> = s
            .iter()
            .map(|s| (s.key.as_str(), s.kind.as_str(), s.title.as_str()))
            .collect();
        assert_eq!(
            kinds,
            vec![
                ("3", "movie", "Movies"),
                ("4", "show", "TV Shows"),
                ("5", "homevideo", "Home Videos")
            ]
        );
        let movies = e.items(&s[0]).await.unwrap();
        assert_eq!(movies.len(), 2);
        let bunny = &movies[0];
        assert_eq!(
            (
                bunny.rating_key.as_str(),
                bunny.tmdb,
                bunny.imdb.as_deref(),
                bunny.plays
            ),
            ("4321", Some(10_378), Some("tt1254207"), 2)
        );
        // A critic rating is the Rotten Tomatoes score, fresh at 60 and above.
        assert_eq!(
            (bunny.critic_rating, bunny.critic_image.as_deref()),
            (Some(7.7), Some(RT_FRESH))
        );
        assert_eq!(movies[1].critic_image.as_deref(), Some(RT_ROTTEN));
        let accounts = e.accounts().await.unwrap();
        assert_eq!(
            accounts.iter().map(|a| a.id).collect::<Vec<_>>(),
            vec![8_509_173_170_540_481, 7_348_226_215_534_432]
        );
        let playing = e.sessions().await.unwrap();
        assert_eq!(playing.len(), 2, "the idle session is left out");
        assert!(playing.iter().all(|s| s.server == "emby"));
        assert_eq!(
            (
                playing[0].decision.as_str(),
                playing[0].delivery.stream_resolution.as_deref(),
                playing[0].delivery.source_resolution.as_deref(),
                playing[0].local
            ),
            ("transcode", Some("720p"), Some("1080p"), Some(false))
        );
        assert_eq!(
            (
                playing[1].kind.as_str(),
                playing[1].show.as_deref(),
                playing[1].decision.as_str(),
                playing[1].state.as_deref(),
                playing[1].platform.as_deref(),
                playing[1].local
            ),
            (
                "episode",
                Some("Pioneer One"),
                "direct play",
                Some("paused"),
                Some("Android"),
                Some(true)
            )
        );
        // The key travels in `X-Emby-Token`, never in an address.
        assert!(recorded.methods_seen().iter().all(|m| *m == Method::Get));
        assert!(recorded.urls_seen().iter().all(|u| !u.contains(KEY)));
        assert!(recorded.calls_sent().iter().all(|c| {
            c.headers
                .iter()
                .any(|(n, v)| n == "X-Emby-Token" && v == KEY)
        }));
        assert!(
            recorded
                .urls_seen()
                .iter()
                .all(|u| u.starts_with(&format!("{EMBY}/emby/")))
        );
        // An item opens in each server's own web app.
        assert_eq!(
            e.item_link(Some("7b6a8c9d0e1f42a3b4c5d6e7f8091a2b"), "4321")
                .unwrap()
                .url,
            format!(
                "{EMBY}/web/index.html#!/item?id=4321&serverId=7b6a8c9d0e1f42a3b4c5d6e7f8091a2b"
            )
        );
        let j = server(Dialect::Jellyfin, JELLYFIN, Recorded::new());
        let link = j
            .item_link(
                Some("f0b3381645f04afb9a0e392e74b6a1b0"),
                "c541e7545e58b28cd4d0da7aac89d7e8",
            )
            .unwrap();
        assert_eq!(link.key, "c541e7545e58b28cd4d0da7aac89d7e8");
        assert_eq!(
            link.url,
            format!(
                "{JELLYFIN}/web/#/details?id=c541e7545e58b28cd4d0da7aac89d7e8&serverId=f0b3381645f04afb9a0e392e74b6a1b0"
            )
        );
        assert!(j.item_link(None, "x/../y").is_none());
        // With a web address of its own, an item opens there: the address people reach the
        // server at. It need not be the one Singularr reads it at.
        for (dialect, web, link) in [
            (
                Dialect::Jellyfin,
                "https://watch.example.org/web/",
                "https://watch.example.org/web/#/details?id=4321",
            ),
            (
                Dialect::Emby,
                "https://emby.example.org",
                "https://emby.example.org/web/index.html#!/item?id=4321",
            ),
        ] {
            let config = MediaServerConfig {
                id: dialect.kind().to_string(),
                kind: match dialect {
                    Dialect::Jellyfin => MediaServerKind::Jellyfin,
                    Dialect::Emby => MediaServerKind::Emby,
                },
                url: Some("http://10.0.0.31:8096".to_string()),
                secret: Some(KEY.to_string()),
                web_url: Some(web.to_string()),
            };
            let out = Outbound::with_transport(Allowlist::default(), Recorded::new());
            let public = connect(&config, dialect, out).unwrap();
            assert_eq!(public.item_link(None, "4321").unwrap().url, link);
        }
    }

    #[tokio::test]
    async fn the_servers_are_sent_their_declared_reads_and_nothing_else() {
        for (dialect, base) in [(Dialect::Jellyfin, JELLYFIN), (Dialect::Emby, EMBY)] {
            let root = api_root(base, dialect);
            let mut allow = Allowlist::default();
            allow
                .allow_integration(dialect.kind(), &root, calls(dialect))
                .unwrap();
            for path in [
                "/System/Info",
                dialect.libraries(),
                dialect.users(),
                "/Items?ParentId=abc&IncludeItemTypes=Movie&Recursive=true",
                "/Items/c541e7545e58b28cd4d0da7aac89d7e8/Images/Primary?maxWidth=300",
                "/Sessions",
            ] {
                assert!(
                    allow.check(Method::Get, &format!("{root}{path}")).is_ok(),
                    "{} {path}",
                    dialect.kind()
                );
            }
            // Naming a changed folder passes only while its action is allowed, and only as that.
            let named = |body: Value| {
                let url = format!("{root}/Library/Media/Updated");
                allow
                    .check_call(Method::Post, &url, &Body::Json(body.to_string()))
                    .is_ok()
            };
            let folder =
                json!({"Updates": [{"Path": "/media/Films/A Film", "UpdateType": "Created"}]});
            assert!(!named(folder.clone()));
            let every = |url: &str, body: Value| {
                allow
                    .check_call(Method::Post, url, &Body::Json(body.to_string()))
                    .is_ok()
            };
            let refresh = format!("{root}/Library/Refresh");
            assert!(!every(&refresh, json!({})));
            allow.switch(dialect.kind()).unwrap().set(Access::Act);
            // The scan of every library takes nothing beside it.
            assert!(every(&refresh, json!({})));
            assert!(!every(&refresh, json!({"Replace": true})));
            assert!(!every(&format!("{root}/Items/abc/Refresh"), json!({})));
            assert!(named(folder));
            for other in [
                json!({"Updates": [{"Path": "/media/Films", "UpdateType": "Deleted"}]}),
                json!({"Updates": [{"Path": "relative", "UpdateType": "Created"}]}),
                json!({"Updates": [{"Path": "/media/Films", "UpdateType": "Created"}], "All": true}),
            ] {
                assert!(!named(other.clone()), "{other}");
            }
            // A stream starts a transcode, a download sends the file, a refresh scans the
            // library: none of them is sent.
            for path in [
                "/Videos/c541e7545e58b28cd4d0da7aac89d7e8/stream?static=true",
                "/Videos/c541e7545e58b28cd4d0da7aac89d7e8/master.m3u8",
                "/Audio/90b750a2cec4eb338c0dab3b40b8bb13/universal",
                "/Items/c541e7545e58b28cd4d0da7aac89d7e8/Download",
                "/Items/c541e7545e58b28cd4d0da7aac89d7e8/Refresh",
                "/Library/Refresh",
                "/System/Logs/Log?name=log.txt",
                "/Sessions/Logout",
            ] {
                assert!(
                    allow.check(Method::Get, &format!("{root}{path}")).is_err(),
                    "{} {path} must be refused",
                    dialect.kind()
                );
            }
            for method in [Method::Post, Method::Put, Method::Delete] {
                for path in ["/Items", "/Sessions", "/Library/VirtualFolders"] {
                    assert!(
                        allow.check(method, &format!("{root}{path}")).is_err(),
                        "{} {} {path}",
                        dialect.kind(),
                        method.as_str()
                    );
                }
            }
        }
        // An image is asked at its declared path. Nothing else is taken for one.
        let recorded = Recorded::new();
        recorded.answer_with(
            Method::Get,
            &format!("{JELLYFIN}/Items/edb39341c5039551a5157e51fe4a3364/Images/Primary"),
            200,
            "jpeg",
            &[("content-type", "image/jpeg")],
        );
        let j = server(Dialect::Jellyfin, JELLYFIN, recorded.clone());
        let thumb = j.item_thumb("edb39341c5039551a5157e51fe4a3364").unwrap();
        let image = j.photo(&thumb, 300).await.unwrap();
        assert_eq!(
            (image.content_type.as_str(), image.bytes.len()),
            ("image/jpeg", 4)
        );
        assert!(recorded.urls_seen()[0].contains("maxWidth=300&maxHeight=300"));
        for bad in [
            "/Videos/x/stream",
            "/Items/x/Images/Primary/../../Download",
            "/Items/a b/Images/Primary",
        ] {
            assert!(j.photo(bad, 300).await.is_err(), "{bad}");
        }
        assert_eq!(
            recorded.urls_seen().len(),
            1,
            "a refused image is never asked"
        );
        assert!(j.item_thumb("x/../y").is_none());
    }

    #[test]
    fn an_account_is_a_number_exact_in_a_browser() {
        assert_eq!(account_number(ADMIN), Some(ADMIN_NUMBER));
        assert_eq!(
            account_number("554d873d-210d-499b-877a-54bdda50a3c1"),
            Some(ADMIN_NUMBER),
            "the same id with dashes"
        );
        let highest = account_number("ffffffffffffffffffffffffffffffff").unwrap();
        assert_eq!(highest, (1i64 << 53) - 1);
        let lowest = account_number("0000000000000000").unwrap();
        assert_eq!(lowest, 1i64 << 52);
        assert!(account_number("5").is_none() && account_number("not-hex-at-all-zz").is_none());
        let users = json("jellyfin/users.json");
        assert_eq!(owner(&users).as_deref(), Some(ADMIN));
        assert_eq!(
            owner(&json("emby/users.json")).as_deref(),
            Some("e3b0c44298fc1c149afbf4c8996fb924")
        );
        // The fixtures' users have a number each. Two ids that differ past their 13th digit
        // share one. That number is named. The same id written with dashes is one user.
        assert!(shared_numbers(&users).is_empty());
        assert!(shared_numbers(&json("emby/users.json")).is_empty());
        let collide = serde_json::json!([
            {"Id": "554d873d210d499b877a54bdda50a3c1", "Name": "one"},
            {"Id": "554d873d210d4fffffffffffffffffff", "Name": "two"},
            {"Id": "554d873d-210d-499b-877a-54bdda50a3c1", "Name": "one again"},
            {"Id": "4ed1b8b42a7c4ea682f0fe5d08d4e278", "Name": "other"}
        ]);
        assert_eq!(shared_numbers(&collide), vec![ADMIN_NUMBER]);
        assert_eq!(
            shared_numbers(&serde_json::json!({"Items": collide, "TotalRecordCount": 4})),
            vec![ADMIN_NUMBER]
        );
    }

    #[test]
    fn a_home_address_is_private_loopback_or_link_local() {
        for home in [
            "10.0.0.20",
            "172.16.4.2",
            "127.0.0.1",
            "169.254.1.1",
            "10.0.0.20:52144",
            "::1",
            "[::1]:8096",
            "fd12:3456::1",
            "fe80::1",
            "::ffff:10.0.0.9",
        ] {
            assert_eq!(is_home_address(home), Some(true), "{home}");
        }
        for outside in [
            "203.0.113.24",
            "2001:db8::17",
            "8.8.8.8",
            "[2001:db8::1]:443",
            "::ffff:198.51.100.4",
        ] {
            assert_eq!(is_home_address(outside), Some(false), "{outside}");
        }
        assert_eq!(is_home_address("a player"), None);
    }

    #[test]
    fn libraries_and_videos_read_in_the_layer_s_words() {
        assert_eq!(section_word(Some("movies")), "movie");
        assert_eq!(section_word(Some("tvshows")), "show");
        assert_eq!(section_word(Some("homevideos")), "homevideo");
        assert_eq!(section_word(None), "mixed");
        let v = video(&serde_json::json!({
            "Id": "0a1b2c3d4e5f60718293a4b5c6d7e8f9", "Name": "1986 - montana", "Type": "Video",
            "ProductionYear": 1986, "RunTimeTicks": 37_200_000_000i64, "Path": "/home/1986 - montana.mp4",
            "DateCreated": "2023-09-25T20:42:17.0000000Z", "ImageTags": {"Primary": "abc"},
            "MediaSources": [{"Size": 1_197_602_196i64, "MediaStreams": [
                {"Type": "Video", "Codec": "h264", "Height": 480}, {"Type": "Audio", "Codec": "aac"}]}]
        }))
        .unwrap();
        assert_eq!(
            (v.duration_ms, v.codec.as_deref(), v.height, v.size),
            (
                Some(3_720_000),
                Some("h264"),
                Some(480),
                Some(1_197_602_196)
            )
        );
        assert_eq!(v.file.as_deref(), Some("/home/1986 - montana.mp4"));
        assert!(v.added.is_some() && v.thumb.is_some());
        // The servers write no time as the year 1.
        assert!(
            date(
                &serde_json::json!({"At": "0001-01-01T00:00:00.0000000Z"}),
                "At"
            )
            .is_none()
        );
        assert!(
            date(
                &serde_json::json!({"At": "2026-11-25T03:48:28.3338032Z"}),
                "At"
            )
            .is_some()
        );
        assert!(
            date(
                &serde_json::json!({"At": "2026-11-25T03:48:28.3338032"}),
                "At"
            )
            .is_some()
        );
        let media = item_media(&json("jellyfin/items_movies.json")).unwrap();
        assert_eq!(
            (media.resolution.as_deref(), media.bitrate),
            (Some("SD"), Some(831))
        );
    }
}
