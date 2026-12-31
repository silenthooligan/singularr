use super::*;
use crate::core::config::Config;
use crate::core::outbound::{Method, Outbound, recorded::Recorded};
use crate::engines::service::allowlist;
use serde_json::{Value, json};

fn queue() -> Value {
    json!({"id":10,"seriesId":7,"episodeId":71,"status":"completed","trackedDownloadState":"importPending","downloadId":"job_1","title":"Recorded download","protocol":"torrent"})
}

fn offer() -> Value {
    json!({"path":"/incoming/recorded.mkv","size":999,"series":{"id":7},"seasonNumber":1,
        "episodes":[{"id":71,"seriesId":7,"seasonNumber":1}],"downloadId":"job_1","quality":{"quality":{"id":3}},
        "languages":[],"releaseType":"singleEpisode","rejections":[]})
}

fn episodes() -> Value {
    json!([{"id":71,"seriesId":7,"seasonNumber":1,"episodeNumber":1,"tvdbId":91001},
        {"id":72,"seriesId":7,"seasonNumber":1,"episodeNumber":2,"tvdbId":91002}])
}

fn identity() -> EpisodeIdentity {
    EpisodeIdentity {
        tmdb_id: 42,
        season: 1,
        episode: 1,
        tmdb_episode_id: Some(81001),
        tvdb_episode_id: Some(91001),
    }
}

fn engines(series: Value, episodes: Value, queue: Value, offer: Value, files: Value) -> EngineSet {
    let recorded = Recorded::new();
    for (path, body) in [
        ("/series", series),
        ("/episode?", episodes),
        (
            "/queue?",
            json!({"totalRecords":queue.as_array().unwrap().len(),"records":queue}),
        ),
        ("/manualimport?downloadId=job_1", offer),
        ("/episodefile?", files),
        (
            "/history?",
            json!({"totalRecords":1,"records":[{"eventType":"downloadFolderImported","downloadId":"job_1","episodeId":71,"seriesId":7,"date":"2026-01-01T01:00:00Z","data":{"fileId":"81","droppedPath":"/incoming/recorded.mkv"}}]}),
        ),
    ] {
        recorded.answer(Method::Get, path, 200, &body.to_string());
    }
    let config = Config::from(&BTreeMap::from([
        ("DATABASE_URL", "postgres://unused/db"),
        ("SONARR_URL", "http://sonarr.example.test"),
        ("SONARR_API_KEY", "test-only"),
    ]))
    .unwrap();
    let out = Outbound::with_transport(allowlist(&config).unwrap(), recorded);
    EngineSet::from_config(&config, &out)
}

fn series() -> Value {
    json!([{"id":7,"tmdbId":42}])
}

#[tokio::test]
async fn narrow_offer_to_one_file_and_revalidate_the_live_download() {
    let mut neighbor = offer();
    neighbor["path"] = json!("/incoming/neighbor.mkv");
    neighbor["episodes"] = json!([{"id":72}]);
    let managed = engines(
        series(),
        episodes(),
        json!([queue()]),
        json!([neighbor, offer()]),
        json!([]),
    );
    let found = candidates(&managed, identity()).await.unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].file.path, "/incoming/recorded.mkv");
    assert_eq!(found[0].file.episode_ids, [71]);
    assert_eq!(found[0].mode, ImportMode::Copy);
    assert_eq!(
        Some(found[0].clone()),
        candidate(&managed, "sonarr", "job_1", identity())
            .await
            .unwrap()
    );
    assert!(
        candidate(&managed, "sonarr", "JOB_1", identity())
            .await
            .unwrap()
            .is_none()
    );
    for different in [
        EpisodeIdentity {
            tmdb_id: 43,
            ..identity()
        },
        EpisodeIdentity {
            tvdb_episode_id: None,
            ..identity()
        },
        EpisodeIdentity {
            tvdb_episode_id: Some(91002),
            ..identity()
        },
    ] {
        assert!(candidates(&managed, different).await.unwrap().is_empty());
    }
}

#[tokio::test]
async fn provider_episode_can_move_between_native_seasons_without_selecting_its_neighbor() {
    let mut rows = episodes();
    rows[0]["seasonNumber"] = json!(3);
    rows[0]["episodeNumber"] = json!(7);
    rows[1]["episodeNumber"] = json!(1); // The requested ordinal belongs to another episode here.
    let mut native_offer = offer();
    native_offer["seasonNumber"] = json!(3);
    native_offer["episodes"] =
        json!([{"id":71,"seriesId":7,"seasonNumber":3,"episodeNumber":7,"tvdbId":91001}]);
    let managed = engines(
        series(),
        rows.clone(),
        json!([queue()]),
        json!([native_offer]),
        json!([]),
    );
    let choices = candidates(&managed, identity()).await.unwrap();
    assert_eq!(choices.len(), 1);
    assert_eq!(choices[0].file.season, Some(3));
    assert_eq!(choices[0].file.episode_ids, [71]);

    rows[0]["hasFile"] = json!(true);
    rows[0]["episodeFileId"] = json!(81);
    let mut file = json!({"id":81,"seriesId":7,"size":999,"seasonNumber":3,"relativePath":"Season 3/program.mkv","dateAdded":"2026-01-01T01:00:00Z"});
    let scope = NativeEpisode {
        identity: identity(),
        series_id: 7,
        episode_id: 71,
    };
    let since = "2026-01-01T01:00:00.2Z".parse().unwrap();
    for (season, expected) in [(3, Some("Season 3/program.mkv")), (1, None)] {
        file["seasonNumber"] = json!(season);
        let managed = engines(series(), rows.clone(), json!([]), json!([]), json!([file]));
        let engine = managed.arr("sonarr").unwrap().as_ref();
        let receipt = imported(engine, scope, since, "job_1", "/incoming/recorded.mkv")
            .await
            .unwrap();
        assert_eq!(receipt.as_deref(), expected);
        assert!(
            imported(
                engine,
                scope,
                since,
                "another-job",
                "/incoming/recorded.mkv"
            )
            .await
            .unwrap()
            .is_none()
        );
    }
}

#[tokio::test]
async fn refuse_ambiguous_and_conflicting_manager_evidence() {
    for (field, value) in [
        ("downloadId", json!("other")),
        ("downloadId", Value::Null),
        (
            "episodes",
            json!([{"id":71,"seriesId":7,"seasonNumber":1,"episodeNumber":2}]),
        ),
        ("series", json!({"id":8})),
        ("seasonNumber", json!(2)),
        ("releaseType", json!("seasonPack")),
        ("episodes", json!([{"id":71},{"id":72}])),
        ("episodes", json!([{"id":71},{"id":0}])),
        ("episodes", json!([{"id":71,"seriesId":8}])),
        ("episodes", json!([{"id":71,"tvdbId":91002}])),
        ("size", json!(0)),
        ("rejections", json!([{"reason":"Sample"}])),
    ] {
        let mut bad = offer();
        bad[field] = value;
        let managed = engines(
            series(),
            episodes(),
            json!([queue()]),
            json!([bad]),
            json!([]),
        );
        assert!(
            candidates(&managed, identity()).await.unwrap().is_empty(),
            "{field}"
        );
    }
    for (field, value) in [
        ("status", json!("downloading")),
        ("trackedDownloadState", json!("importing")),
        ("seriesId", json!(5)),
        ("episodeId", json!(72)),
    ] {
        let mut bad = queue();
        bad[field] = value;
        let managed = engines(
            series(),
            episodes(),
            json!([bad]),
            json!([offer()]),
            json!([]),
        );
        assert!(
            candidates(&managed, identity()).await.unwrap().is_empty(),
            "{field}"
        );
    }
    let mut neighbor_queue = queue();
    neighbor_queue["id"] = json!(11);
    neighbor_queue["episodeId"] = json!(72);
    let mut alternate = episodes();
    alternate[0]["tvdbId"] = json!(91002);
    alternate[1]["tvdbId"] = json!(91001);
    let mut unknown = episodes();
    unknown[0]["tvdbId"] = Value::Null;
    for (series, rows, queued, offers) in [
        (series(), alternate, json!([queue()]), json!([offer()])),
        (series(), unknown, json!([queue()]), json!([offer()])),
        (
            json!([{"id":7,"tvdbId":42}]),
            episodes(),
            json!([queue()]),
            json!([offer()]),
        ),
        (
            json!([{"id":7,"tmdbId":42},{"id":8,"tmdbId":42}]),
            episodes(),
            json!([queue()]),
            json!([offer()]),
        ),
        (
            series(),
            json!([episodes()[0], episodes()[0]]),
            json!([queue()]),
            json!([offer()]),
        ),
        (
            series(),
            episodes(),
            json!([queue(), neighbor_queue]),
            json!([offer()]),
        ),
        (
            series(),
            episodes(),
            json!([queue()]),
            json!([offer(), offer()]),
        ),
    ] {
        let managed = engines(series, rows, queued, offers, json!([]));
        assert!(candidates(&managed, identity()).await.unwrap().is_empty());
    }
    let repeated = engines(
        series(),
        episodes(),
        json!([queue(), queue()]),
        json!([offer()]),
        json!([]),
    );
    assert!(
        candidates(&repeated, identity()).await.is_err(),
        "a repeated native queue row is an incomplete snapshot"
    );
}

#[tokio::test]
async fn read_back_the_new_native_file_of_only_the_requested_episode() {
    let since: DateTime<Utc> = "2026-01-01T01:00:00.734982Z".parse().unwrap();
    let file = json!({"id":81,"seriesId":7,"size":999,"seasonNumber":1,"relativePath":"Season 1/program.mkv","dateAdded":"2026-01-01T01:00:00Z"});
    let mut rows = episodes();
    rows[0]["hasFile"] = json!(true);
    rows[0]["episodeFileId"] = json!(81);
    for (id, files, neighbor, positive) in [
        (71, json!([file]), json!(0), true),
        (72, json!([file]), json!(0), false),
        (71, json!([file]), json!(81), false),
        (71, json!([file, file]), json!(0), false),
        (
            71,
            json!([{"id":81,"seriesId":8,"size":999,"dateAdded":"2026-01-01T01:00:00Z","seasonNumber":1,"relativePath":"wrong.mkv"}]),
            json!(0),
            false,
        ),
        (
            71,
            json!([{"id":81,"seriesId":7,"size":999,"dateAdded":"2026-01-01T00:59:59Z","seasonNumber":1,"relativePath":"old.mkv"}]),
            json!(0),
            false,
        ),
    ] {
        rows[1]["episodeFileId"] = neighbor;
        let managed = engines(series(), rows.clone(), json!([]), json!([]), files);
        let engine = managed.arr("sonarr").unwrap().as_ref();
        let scope = NativeEpisode {
            identity: identity(),
            series_id: 7,
            episode_id: id,
        };
        let result = imported(engine, scope, since, "job_1", "/incoming/recorded.mkv")
            .await
            .unwrap();
        assert_eq!(result.is_some(), positive);
        if positive {
            let alternate = NativeEpisode {
                identity: EpisodeIdentity {
                    tvdb_episode_id: Some(91002),
                    ..identity()
                },
                ..scope
            };
            assert!(
                imported(engine, alternate, since, "job_1", "/incoming/recorded.mkv")
                    .await
                    .unwrap()
                    .is_none(),
                "the file and history cannot confirm a different canonical episode"
            );
            let mut newer_file = file.clone();
            newer_file["dateAdded"] = json!("2026-01-01T01:00:01Z");
            let recent = engines(
                series(),
                rows.clone(),
                json!([]),
                json!([]),
                json!([newer_file]),
            );
            assert!(
                imported(
                    recent.arr("sonarr").unwrap().as_ref(),
                    scope,
                    since + chrono::Duration::seconds(1),
                    "job_1",
                    "/incoming/recorded.mkv"
                )
                .await
                .unwrap()
                .is_none(),
                "the earlier history second cannot confirm even when the file is newer"
            );
            assert!(
                imported(
                    engine,
                    scope,
                    since,
                    "different-job",
                    "/incoming/recorded.mkv"
                )
                .await
                .unwrap()
                .is_none()
            );
            assert!(
                imported(engine, scope, since, "job_1", "/incoming/wrong.mkv")
                    .await
                    .unwrap()
                    .is_none()
            );
        }
    }
}
