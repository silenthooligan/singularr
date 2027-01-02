//! The tests of the interactive search's releases, the manual import and a series' episodes.
use super::*;

#[test]
fn indexer_flag_evidence_respects_the_reporting_manager() {
    for (app, unknown) in [(App::Radarr, 4096), (App::Sonarr, 512)] {
        // A bit with no meaning for this manager is not proof of absence.
        let negated: singularr_core::guide::scoring::GuideMatch = serde_json::from_value(json!({
            "app":app, "groups":[{"required":true, "tests":[
                {"test":{"indexer_flag":1},"negate":true}
            ]}]
        }))
        .unwrap();
        let matches = |raw: Value| {
            let flags = reported_flags(app, &raw);
            let ctx =
                crate::policy::held_context("A.mkv", 100, &[], None, &[], None, flags.as_deref());
            negated.matches(&Default::default(), &ctx)
        };
        for raw in [
            json!(unknown),
            json!(unknown | 1),
            json!(u64::MAX),
            json!(["Freeleech", "other"]),
        ] {
            assert_eq!(reported_flags(app, &raw), None, "{app:?} {raw}");
            assert!(!matches(raw));
        }
        assert!(!matches(Value::Null));
        assert!(!matches(json!(1)));
        assert!(matches(json!(0)));
        assert!(matches(json!([])));
    }
    assert_eq!(
        reported_flags(App::Radarr, &json!(512)),
        Some(vec!["Freeleech25".into()])
    );
    for (app, bits, named) in [
        (
            App::Radarr,
            33,
            json!(["G_Internal", "G_Freeleech", "G_Internal"]),
        ),
        (App::Sonarr, 9, json!(["Internal", "Freeleech"])),
    ] {
        let flags = Some(vec!["Freeleech".to_owned(), "Internal".to_owned()]);
        assert_eq!(reported_flags(app, &named), flags);
        assert_eq!(reported_flags(app, &json!(bits)), flags);
        for empty in [json!(0), json!([])] {
            assert_eq!(reported_flags(app, &empty), Some(vec![]));
        }
        for bad in [
            Value::Null,
            json!(-1),
            json!("1"),
            json!([123]),
            json!(["typo"]),
        ] {
            assert_eq!(reported_flags(app, &bad), None);
        }
    }
    assert_eq!(
        reported_flags(App::Radarr, &json!(8)),
        Some(vec!["PTP Golden".into()])
    );
    assert_eq!(
        reported_flags(App::Sonarr, &json!(32)),
        Some(vec!["Freeleech75".into()])
    );
}

#[test]
fn partial_scene_mapping_cannot_identify_the_wrong_episode() {
    let record = json!({"guid":"a","indexerId":1,"title":"Series.S01E03", "seasonNumber":1, "episodeNumbers":[3]});
    for (mapped_season, mapped_episodes, season, episodes) in [
        (json!(2), json!([]), Some(2), vec![]),
        (Value::Null, json!([9]), None, vec![9]),
        (json!(2), json!([9]), Some(2), vec![9]),
        (Value::Null, Value::Null, Some(1), vec![3]),
        (json!(1), json!([]), Some(1), vec![]),
        (Value::Null, json!([3]), None, vec![3]),
    ] {
        let mut raw = record.clone();
        raw["mappedSeasonNumber"] = mapped_season;
        raw["mappedEpisodeNumbers"] = mapped_episodes;
        let rows = found_releases(&serde_json::to_vec(&[raw]).unwrap(), App::Sonarr).unwrap();
        assert_eq!((rows[0].season, &rows[0].episodes), (season, &episodes));
    }
}

/// The interactive search asks with GET and a limit of its own, and every release comes
/// back with the manager's reading, formats, score and rejections.
#[tokio::test]
async fn an_interactive_search_reads_every_release_with_the_manager_s_word() {
    let recorded = Recorded::new();
    recorded.answer(
        Method::Get,
        &format!("{BASE_RADARR}/api/v3/release"),
        200,
        include_str!("../../../../tests/fixtures/radarr_release.json"),
    );
    let (radarr, _) = acting(ArrKind::Radarr, recorded.clone());
    let found = radarr
        .releases(ReleaseScope::Movie { movie: 4806 })
        .await
        .unwrap();
    assert_eq!(found.len(), 205);
    let first = &found[0];
    assert_eq!(
        (
            first.guid.as_str(),
            first.indexer_id,
            first.indexer.as_deref()
        ),
        (
            "https://indexer.example.org/guid/9af2921d9d47",
            17,
            Some("Torrenting (Prowlarr)")
        )
    );
    assert_eq!(first.quality.as_deref(), Some("Remux-1080p"));
    assert_eq!((first.score, first.approved), (Some(1750), false));
    assert_eq!(first.formats.len(), 5);
    assert!(first.rejections[0].contains("open[ ._-]?matte"));
    assert_eq!(first.indexer_flags, Some(vec!["Freeleech".into()]));
    assert_eq!((first.seeders, first.age_days), (Some(4), Some(144)));
    assert_eq!(first.grabs, None);
    assert!(found.iter().any(|r| r.info_hash.is_some()));
    let usenet = found_releases(
        br#"[{"guid":"release","title":"A movie","indexerId":9,"protocol":"usenet","grabs":0}]"#,
        App::Radarr,
    )
    .unwrap();
    assert_eq!((usenet[0].grabs, usenet[0].seeders), (Some(0), None));
    assert_eq!(first.group.as_deref(), Some("FraMeSToR"));
    assert!(
        found
            .iter()
            .all(|r| !r.approved && !r.rejections.is_empty())
    );
    let sent = recorded.calls_sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].method, Method::Get);
    assert!(sent[0].url.ends_with("/api/v3/release?movieId=4806"));
    assert_eq!(sent[0].timeout, Some(SEARCH_TIMEOUT));

    let recorded = Recorded::new();
    recorded.answer(
        Method::Get,
        &format!("{BASE_SONARR}/api/v3/release"),
        200,
        include_str!("../../../../tests/fixtures/sonarr_release.json"),
    );
    let (sonarr, _) = acting(ArrKind::Sonarr, recorded.clone());
    let found = sonarr
        .releases(ReleaseScope::Episode { episode: 16846 })
        .await
        .unwrap();
    assert_eq!(found.len(), 110);
    assert_eq!(found.iter().filter(|r| r.approved).count(), 20);
    let first = &found[0];
    assert_eq!(first.indexer_flags, Some(vec![]));
    assert_eq!(found[1].indexer_flags, Some(vec!["Freeleech".into()]));
    assert_eq!((first.season, first.episodes.clone()), (Some(2), vec![1]));
    assert_eq!(first.quality.as_deref(), Some("WEBDL-1080p"));
    assert!(first.approved && first.rejections.is_empty());
    let season = sonarr
        .releases(ReleaseScope::Season {
            series: 513,
            season: 2,
        })
        .await
        .unwrap();
    assert_eq!(season.len(), 110);
    let urls = recorded.urls_seen();
    assert!(urls[0].ends_with("/api/v3/release?episodeId=16846"));
    assert!(urls[1].ends_with("/api/v3/release?seriesId=513&seasonNumber=2"));
    assert!(recorded.methods_seen().iter().all(|m| *m == Method::Get));
}

/// A download the manager refused to import: its queue entry, read now, names the client,
/// and the manual import offers its file with the manager's reading, which the import sends
/// back unchanged.
#[tokio::test]
async fn a_refused_download_is_imported_from_what_the_manual_import_offers() {
    let recorded = Recorded::new();
    let queue = format!(
        r#"{{"page": 1, "pageSize": 500, "totalRecords": 1, "records": {}}}"#,
        include_str!("../../../../tests/fixtures/radarr_queue_import_refused.json")
    );
    recorded.answer(
        Method::Get,
        &format!("{BASE_RADARR}/api/v3/queue"),
        200,
        &queue,
    );
    recorded.answer(
        Method::Get,
        &format!("{BASE_RADARR}/api/v3/manualimport"),
        200,
        include_str!("../../../../tests/fixtures/radarr_manualimport.json"),
    );
    recorded.answer(
        Method::Post,
        &format!("{BASE_RADARR}{COMMAND_PATH}"),
        201,
        r#"{"id": 77}"#,
    );
    let (client, switch) = acting(ArrKind::Radarr, recorded.clone());
    let entries = client
        .queue_entries("includeUnknownMovieItems", &HASH.to_ascii_lowercase())
        .await
        .unwrap();
    assert_eq!(entries.len(), 1);
    let entry = &entries[0];
    assert_eq!(
        (
            entry.queue_id,
            entry.engine_title_id,
            entry.download_id.as_str()
        ),
        (1374604330, Some(4806), HASH)
    );
    assert_eq!(
        (entry.protocol.as_deref(), entry.download_client.as_deref()),
        (Some("torrent"), Some("qBittorrent"))
    );
    assert!(!entry.post_import_category);
    assert_eq!(entry.tracked_state.as_deref(), Some("importPending"));
    assert!(entry.messages[0].starts_with("Not a Custom Format upgrade"));
    // The client keeps seeding a torrent: it is copied.
    assert_eq!(import_mode(entry), ImportMode::Copy);
    let with = |protocol: &str, category: bool| QueueEntry {
        protocol: Some(protocol.to_string()),
        post_import_category: category,
        ..entry.clone()
    };
    assert_eq!(import_mode(&with("usenet", false)), ImportMode::Move);
    assert_eq!(import_mode(&with("usenet", true)), ImportMode::Copy);
    assert_eq!(import_mode(&with("unknown", false)), ImportMode::Auto);
    assert_eq!(
        ImportMode::ALL.map(ImportMode::as_str),
        MODES,
        "the rule takes the modes the adapter sends"
    );

    let offer = client.import_offer(HASH).await.unwrap();
    assert_eq!(offer.len(), 1);
    let f = &offer[0];
    assert_eq!(f.path, "/downloads/The Devil Wears Prada.mkv");
    assert_eq!((f.title_id, f.size), (Some(4806), Some(7911378658)));
    assert_eq!((f.indexer_flags, f.download_id.as_deref()), (1, Some(HASH)));
    assert!(f.rejections[0].starts_with("Not a Custom Format upgrade"));
    switch.set(Access::Act);
    let acted = client
        .act(&ManagerAct::Import {
            files: offer.clone(),
            mode: import_mode(entry),
        })
        .await
        .unwrap();
    assert_eq!(acted, ManagerActed::Done { command: Some(77) });
    let sent = recorded.calls_sent();
    assert!(
        sent[1]
            .url
            .ends_with("/api/v3/manualimport?downloadId=147E6690379BCAC2718AAA6A0D4089BFED6737B2")
    );
    let Body::Json(body) = &sent[2].body else {
        panic!("{:?}", sent[2].body)
    };
    assert_eq!(
        serde_json::from_str::<Value>(body).unwrap(),
        json!({"name": "ManualImport", "importMode": "copy", "files": [{
            "path": "/downloads/The Devil Wears Prada.mkv",
            "movieId": 4806,
            "quality": {
                "quality": {"id": 7, "name": "Bluray-1080p", "source": "bluray", "resolution": 1080, "modifier": "none"},
                "revision": {"version": 1, "real": 0, "isRepack": false}
            },
            "languages": [{"id": 1, "name": "English"}],
            "downloadId": HASH,
            "indexerFlags": 1
        }]})
    );
}

/// A usenet download's id is its client's, in the client's case (SABnzbd's `nzo_id`, the
/// `drone` value in NZBGet). The queue entry matches it in any case. The manual import and
/// the import command carry it as the manager wrote it: the manager finds a download by
/// the exact id.
#[tokio::test]
async fn a_usenet_download_is_imported_under_the_id_its_manager_wrote() {
    const NZO: &str = "SABnzbd_nzo_x7f3k2ab";
    let recorded = Recorded::new();
    let mut records: Value = serde_json::from_str(include_str!(
        "../../../../tests/fixtures/radarr_queue_import_refused.json"
    ))
    .unwrap();
    records[0]["downloadId"] = json!(NZO);
    records[0]["protocol"] = json!("usenet");
    records[0]["downloadClient"] = json!("SABnzbd");
    let queue = json!({"page": 1, "pageSize": 500, "totalRecords": 1, "records": records});
    recorded.answer(
        Method::Get,
        &format!("{BASE_RADARR}/api/v3/queue"),
        200,
        &queue.to_string(),
    );
    let mut offer: Value = serde_json::from_str(include_str!(
        "../../../../tests/fixtures/radarr_manualimport.json"
    ))
    .unwrap();
    offer[0]["downloadId"] = json!(NZO);
    recorded.answer(
        Method::Get,
        &format!("{BASE_RADARR}/api/v3/manualimport"),
        200,
        &offer.to_string(),
    );
    recorded.answer(
        Method::Post,
        &format!("{BASE_RADARR}{COMMAND_PATH}"),
        201,
        r#"{"id": 78}"#,
    );
    let (client, switch) = acting(ArrKind::Radarr, recorded.clone());
    let entries = client
        .queue_entries("includeUnknownMovieItems", &NZO.to_ascii_uppercase())
        .await
        .unwrap();
    assert_eq!(entries.len(), 1);
    let entry = &entries[0];
    assert_eq!(
        (
            entry.download_id.as_str(),
            entry.download_id_as_written.as_str()
        ),
        ("SABNZBD_NZO_X7F3K2AB", NZO)
    );
    assert_eq!(import_mode(entry), ImportMode::Move);
    let offer = client
        .import_offer(&entry.download_id_as_written)
        .await
        .unwrap();
    assert_eq!(offer[0].download_id.as_deref(), Some(NZO));
    switch.set(Access::Act);
    let acted = client
        .act(&ManagerAct::Import {
            files: offer,
            mode: import_mode(entry),
        })
        .await
        .unwrap();
    assert_eq!(acted, ManagerActed::Done { command: Some(78) });
    let sent = recorded.calls_sent();
    assert!(
        sent[1]
            .url
            .ends_with("/api/v3/manualimport?downloadId=SABnzbd_nzo_x7f3k2ab"),
        "{}",
        sent[1].url
    );
    let Body::Json(body) = &sent[2].body else {
        panic!("{:?}", sent[2].body)
    };
    let body: Value = serde_json::from_str(body).unwrap();
    assert_eq!(
        (&body["importMode"], &body["files"][0]["downloadId"]),
        (&json!("move"), &json!(NZO))
    );
}

/// A series' episodes come with the manager's ids, which its searches name.
#[tokio::test]
async fn a_series_episodes_are_read_with_their_ids() {
    let recorded = Recorded::new();
    recorded.answer(
        Method::Get,
        &format!("{BASE_SONARR}/api/v3/episode"),
        200,
        r#"[{"id": 16846, "seriesId": 513, "seasonNumber": 2, "episodeNumber": 1, "hasFile": false, "monitored": true},
                {"id": 16847, "seriesId": 513, "seasonNumber": 2, "episodeNumber": 2, "hasFile": true, "monitored": true, "episodeFileId": 901},
                {"seriesId": 513, "seasonNumber": 2, "episodeNumber": 3}]"#,
    );
    let (sonarr, _) = acting(ArrKind::Sonarr, recorded.clone());
    let episodes = sonarr.episodes(513, Some(2)).await.unwrap();
    assert_eq!(
        episodes,
        vec![
            ManagerEpisode {
                id: 16846,
                series_id: Some(513),
                tvdb_id: None,
                season: 2,
                number: 1,
                has_file: false,
                monitored: true,
                file_id: None,
            },
            ManagerEpisode {
                id: 16847,
                series_id: Some(513),
                tvdb_id: None,
                season: 2,
                number: 2,
                has_file: true,
                monitored: true,
                file_id: Some(901),
            },
        ]
    );
    assert!(recorded.urls_seen()[0].ends_with("/api/v3/episode?seriesId=513&seasonNumber=2"));
}
