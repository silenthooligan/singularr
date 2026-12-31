//! Plex credentials and the checked host transport.
use crate::core::config::{MediaServerConfig, MediaServerKind};
use crate::core::outbound::{Class, OutRequest, OutResponse, Outbound, expect_ok};
pub use singularr_connector_servers::plex::*;
use singularr_connector_servers::{Endpoint, PlexEndpoint, Read};
use singularr_sdk::{async_trait, kinds::EngineError};

pub(super) struct Configured {
    id: String,
    base: String,
    token: String,
    out: Outbound,
}

impl Configured {
    pub(super) fn new(config: &MediaServerConfig, out: Outbound) -> Option<Self> {
        if config.kind != MediaServerKind::Plex {
            return None;
        }
        Some(Self {
            id: config.id.clone(),
            base: config.endpoint()?,
            token: config.secret.clone()?,
            out,
        })
    }

    fn request(&self, path: &str, class: Class, image: bool) -> Result<OutRequest, EngineError> {
        let req = OutRequest::get(format!("{}{path}", self.base));
        self.out
            .admit_integration(&req, &self.id, &self.base, Some(class))?;
        let req = req.header("X-Plex-Token", self.token.clone());
        Ok(if image {
            req.header("Accept", "image/jpeg,image/png,image/webp")
        } else {
            req.header("Accept", "application/json")
                .header("X-Plex-Product", "Singularr")
                .header("X-Plex-Client-Identifier", format!("singularr-{}", self.id))
        })
    }
}

#[async_trait]
impl Endpoint for Configured {
    async fn read(&self, path: &str, kind: Read) -> Result<OutResponse, EngineError> {
        let req = self.request(path, Class::Read, !matches!(kind, Read::Json))?;
        let url = req.url.clone();
        let mut res = match kind {
            Read::Poster => self.out.send_limited(req, 4 * 1024 * 1024).await?,
            _ => self.out.send(req).await?,
        };
        if !(matches!(kind, Read::Poster) && matches!(res.status, 401 | 403 | 404 | 410)) {
            expect_ok(&url, &res)?;
        }
        res.headers
            .retain(|(name, _)| name.eq_ignore_ascii_case("content-type"));
        Ok(res)
    }
}

#[async_trait]
impl PlexEndpoint for Configured {
    async fn scan(&self, path: &str) -> Result<(), EngineError> {
        let req = self.request(path, Class::Act(SCAN), false)?;
        let url = req.url.clone();
        let res = self.out.send(req).await?;
        expect_ok(&url, &res)?;
        Ok(())
    }
}

pub fn connect(config: &MediaServerConfig, out: Outbound) -> Option<Plex> {
    Some(Plex::new(
        config.id.clone(),
        WEB_APP,
        std::sync::Arc::new(Configured::new(config, out)?),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use singularr_sdk::kinds::{Delivery, EpisodeIdentity, MediaServer, ServerSection};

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

    /// A listing leaves out the streams of its files; the items' own answer has them. They read in
    /// a manager's words, and the audio is the track the version is listed with.
    #[tokio::test]
    async fn the_streams_of_a_file_read_in_a_manager_s_words() {
        use serde_json::{Value, json};
        let row = |video: Value| {
            json!({"ratingKey":"1605","type":"movie","title":"Second","updatedAt":1765000200,
                "Media":[{"width":3840,"height":1600,"videoCodec":"hevc","audioCodec":"eac3","audioChannels":6,
                "Part":[{"id":26051,"file":"/m/Second.mkv","size":3,"Stream":[video,
                    {"streamType":2,"codec":"ac3","channels":2,"audioChannelLayout":"stereo","language":"Spanish"},
                    {"streamType":2,"codec":"eac3","channels":6,"audioChannelLayout":"5.1(side)",
                     "profile":"dolby digital plus + dolby atmos","language":"English"},
                    {"streamType":3,"codec":"srt","language":"English","index":4}]}]}]})
        };
        let one = |v: Value| file_streams(&[v]).remove(0);
        let (id, read) = one(row(
            json!({"streamType":1,"bitDepth":10,"colorTrc":"smpte2084",
            "DOVIPresent":true,"DOVIProfile":8,"DOVIBLCompatID":1}),
        ));
        assert_eq!(
            (id, read.bit_depth, read.range.as_deref()),
            (26051, Some(10), Some("DV HDR10"))
        );
        assert_eq!(
            (read.audio_layout.as_deref(), read.audio_profile.as_deref()),
            (Some("5.1"), Some("dolby digital plus + dolby atmos"))
        );
        assert_eq!(read.audio_languages, ["Spanish", "English"]);
        assert_eq!(read.subtitle_languages, ["English"]);
        for (video, word) in [
            (json!({"streamType":1,"bitDepth":8,"colorTrc":"bt709"}), ""),
            (json!({"streamType":1}), ""),
            (json!({"streamType":1,"colorTrc":"smpte2084"}), "HDR10"),
            (
                json!({"streamType":1,"colorTrc":"smpte2084","HDR10PlusPresent":true}),
                "HDR10Plus",
            ),
            (json!({"streamType":1,"colorTrc":"arib-std-b67"}), "HLG"),
            (
                json!({"streamType":1,"DOVIPresent":true,"DOVIProfile":5,"DOVIBLCompatID":0}),
                "DV",
            ),
            (
                json!({"streamType":1,"DOVIPresent":true,"DOVIBLCompatID":2}),
                "DV SDR",
            ),
        ] {
            assert_eq!(one(row(video)).1.range.as_deref(), Some(word));
        }
        // An item's own answer needs no other read; a listed file names where its streams are.
        let mut listed = row(json!({"streamType":1}));
        assert_eq!(item(&listed).unwrap().files.unwrap()[0].streams_at, None);
        listed["Media"][0]["Part"][0]
            .as_object_mut()
            .unwrap()
            .remove("Stream");
        let file = item(&listed).unwrap().files.unwrap().remove(0);
        let at = file.streams_at.unwrap();
        assert_eq!((at.key.as_str(), at.changed), ("1605", Some(1765000200)));
        assert_eq!((file.range, file.bit_depth), (None, None));
        assert!(file_streams(&[listed]).is_empty());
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
        connect(&config, Outbound::with_transport(allow, recorded)).unwrap()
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
        let plex = connect(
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
