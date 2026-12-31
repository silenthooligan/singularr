use super::*;
use crate::core::outbound::recorded::Recorded;
use crate::core::outbound::{Allowlist, Method};
use chrono::{DateTime, Utc};
use serde_json::json;
use singularr_core::guide::App;
use singularr_sdk::http::Calls;
use singularr_sdk::kinds::{
    FormatBook, FormatChanges, ImportFile, ImportMode, ManagerAct, ManagerActed, ManagerEpisode,
    QueueEntry, ReleaseScope,
};
use singularr_sdk::model::{SeasonFacts, TitleAbout, TitleKind};
use std::sync::Arc;

mod act_forms;
mod import_edit;
mod import_recovery;
mod search_and_import;

const BASE_RADARR: &str = "http://192.0.2.61:7979";
const BASE_SONARR: &str = "http://192.0.2.61:8989";

fn client(
    id: &'static str,
    kind: ArrKind,
    library: &'static str,
    base: &str,
    recorded: Arc<Recorded>,
) -> ArrClient {
    let mut allow = Allowlist::with_metadata_providers();
    allow.allow_engine(id, base, &[]).unwrap();
    let out = Outbound::with_transport(allow, recorded);
    let config = ArrConfig {
        id: id.to_string(),
        kind,
        library: library.to_string(),
        url: Some(base.to_string()),
        api_key: Some("test-key".to_string()),
    };
    connect(&config, out).unwrap()
}

#[tokio::test]
async fn companion_inventory_is_scoped_to_the_movie_and_reports_support() {
    let (manager, calls) = radarr();
    calls.answer(Method::Get, "/api/v3/extrafile", 200, r#"[{"movieId":4,"relativePath":"Feature.en.srt","type":"subtitle","extension":".srt","languageTags":["en"]},{"movieId":5,"relativePath":"Other.srt"},{"movieId":4,"relativePath":null}]"#);
    let files = manager.companion_files(4).await.unwrap().unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].relative_path, "Feature.en.srt");
    assert_eq!(files[0].languages, ["en"]);
    assert!(sonarr().0.companion_files(4).await.unwrap().is_none());
}

#[tokio::test]
async fn only_the_configured_manager_can_receive_its_credential() {
    for kind in [ArrKind::Radarr, ArrKind::Sonarr] {
        let (_, base) = base_of(kind);
        for (label, registered) in [
            ("other", base.to_owned()),
            ("selected", format!("{base}/api/v3")),
        ] {
            let recorded = Recorded::new();
            recorded.answer(
                Method::Get,
                "/api/v3/system/status",
                200,
                r#"{"version":"1.2"}"#,
            );
            let mut allow = Allowlist::default();
            allow
                .allow_integration("selected", base, calls(kind))
                .unwrap();
            allow
                .allow_integration(label, &registered, calls(kind))
                .unwrap();
            let config = ArrConfig {
                id: "selected".into(),
                kind,
                library: "main".into(),
                url: Some(base.into()),
                api_key: Some("fixture".into()),
            };
            let out = Outbound::with_transport(allow, recorded.clone());
            let engine = adapter(&config, &out).unwrap();
            assert!(engine.status().await.is_err());
            assert!(
                adapter(
                    &ArrConfig {
                        api_key: None,
                        ..config
                    },
                    &out
                )
                .is_none()
            );
            assert!(recorded.calls_sent().is_empty(), "{}", kind.as_str());
        }
    }
}

fn radarr() -> (Radarr, Arc<Recorded>) {
    let recorded = Recorded::new();
    recorded.answer(
        Method::Get,
        "/api/v3/tag",
        200,
        include_str!("../../../tests/fixtures/radarr_tag.json"),
    );
    recorded.answer(
        Method::Get,
        "/api/v3/qualityprofile",
        200,
        include_str!("../../../tests/fixtures/radarr_qualityprofile.json"),
    );
    recorded.answer(
        Method::Get,
        "/api/v3/movie",
        200,
        include_str!("../../../tests/fixtures/radarr_movie.json"),
    );
    recorded.answer(
        Method::Get,
        "/api/v3/moviefile",
        200,
        include_str!("../../../tests/fixtures/radarr_moviefile.json"),
    );
    recorded.answer(
        Method::Get,
        "/api/v3/queue",
        200,
        include_str!("../../../tests/fixtures/radarr_queue.json"),
    );
    recorded.answer(
        Method::Get,
        "/api/v3/history",
        200,
        include_str!("../../../tests/fixtures/radarr_history.json"),
    );
    recorded.answer(
        Method::Get,
        "/api/v3/parse",
        200,
        include_str!("../../../tests/fixtures/radarr_parse.json"),
    );
    recorded.answer(
        Method::Get,
        "/api/v3/system/status",
        200,
        include_str!("../../../tests/fixtures/radarr_system_status.json"),
    );
    (
        Radarr::new(client(
            "radarr",
            ArrKind::Radarr,
            "radarr",
            BASE_RADARR,
            recorded.clone(),
        )),
        recorded,
    )
}

fn sonarr() -> (Sonarr, Arc<Recorded>) {
    let recorded = Recorded::new();
    recorded.answer(Method::Get, "/api/v3/tag", 200, "[]");
    recorded.answer(
        Method::Get,
        "/api/v3/qualityprofile",
        200,
        include_str!("../../../tests/fixtures/radarr_qualityprofile.json"),
    );
    recorded.answer(
        Method::Get,
        "/api/v3/series",
        200,
        include_str!("../../../tests/fixtures/sonarr_series.json"),
    );
    recorded.answer(
        Method::Get,
        "/api/v3/episodefile?seriesId=1",
        200,
        include_str!("../../../tests/fixtures/sonarr_episodefile.json"),
    );
    recorded.answer(
        Method::Get,
        "/api/v3/queue",
        200,
        include_str!("../../../tests/fixtures/sonarr_queue.json"),
    );
    recorded.answer(
        Method::Get,
        "/api/v3/parse",
        200,
        include_str!("../../../tests/fixtures/sonarr_parse.json"),
    );
    (
        Sonarr(client(
            "sonarr",
            ArrKind::Sonarr,
            "sonarr",
            BASE_SONARR,
            recorded.clone(),
        )),
        recorded,
    )
}

#[tokio::test]
async fn storage_reads_manager_roots_and_translations_without_treating_missing_fields_as_zero() {
    let (movies, records) = radarr();
    records.answer(Method::Get, "/api/v3/rootfolder", 200, r#"[{"path":"/movie","accessible":true,"freeSpace":0},{"path":"/offline","accessible":false},{"path":"/old","freeSpace":-1}]"#);
    let roots = movies.storage_roots().await.unwrap();
    assert_eq!(
        (roots[0].accessible, roots[0].available_bytes),
        (Some(true), Some(0))
    );
    assert_eq!(
        (roots[1].accessible, roots[1].available_bytes),
        (Some(false), None)
    );
    assert_eq!(
        (roots[2].accessible, roots[2].available_bytes),
        (None, None)
    );
    let (shows, records) = sonarr();
    records.answer(
        Method::Get,
        "/api/v3/remotepathmapping",
        200,
        r#"[{"host":"client-one","remotePath":"/done","localPath":"/incoming","id":8}]"#,
    );
    let mappings = shows.download_path_mappings().await.unwrap();
    assert_eq!(
        (
            &mappings[0].host[..],
            &mappings[0].remote_path[..],
            &mappings[0].local_path[..]
        ),
        ("client-one", "/done", "/incoming")
    );
    assert_eq!(records.seen.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn radarr_keeps_unrecognized_file_flags_unknown_across_reads() {
    let (engine, recorded) = radarr();
    let mut files: Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/radarr_moviefile.json"
    ))
    .unwrap();
    // The detailed report for the first file is ambiguous. The movie
    // summary says zero. The second file has only its summary.
    files[0]["indexerFlags"] = json!(4097);
    files[1]["indexerFlags"] = Value::Null;
    let mut movies: Value =
        serde_json::from_str(include_str!("../../../tests/fixtures/radarr_movie.json")).unwrap();
    movies[1]["movieFile"]["indexerFlags"] = json!(32);
    recorded.answer(Method::Get, "/api/v3/moviefile", 200, &files.to_string());
    recorded.answer(Method::Get, "/api/v3/movie", 200, &movies.to_string());
    let (first, kept) = engine.titles_with(&FormatBook::default()).await.unwrap();
    let book = FormatBook {
        files: kept.put,
        refreshed_at: kept.refreshed_at,
    };
    let (again, unchanged) = engine.titles_with(&book).await.unwrap();
    assert_eq!(unchanged, FormatChanges::default());
    for rows in [first, again] {
        assert_eq!(rows[0].files.as_ref().unwrap()[0].indexer_flags, None);
        assert_eq!(
            rows[1].files.as_ref().unwrap()[0].indexer_flags,
            Some(vec!["Internal".to_owned()])
        );
    }
    movies[1]["movieFile"]["indexerFlags"] = json!(0);
    recorded.answer(Method::Get, "/api/v3/movie", 200, &movies.to_string());
    let (changed, changes) = engine.titles_with(&book).await.unwrap();
    assert_eq!(
        changed[1].files.as_ref().unwrap()[0].indexer_flags,
        Some(vec![])
    );
    assert_eq!(changes.put.len(), 1);
}

#[tokio::test]
async fn radarr_cannot_revive_a_file_missing_from_a_refresh() {
    let (engine, recorded) = radarr();
    let mut files: Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/radarr_moviefile.json"
    ))
    .unwrap();
    let mut movies: Value =
        serde_json::from_str(include_str!("../../../tests/fixtures/radarr_movie.json")).unwrap();
    let mut book = FormatBook::default();
    // A detail reported Freeleech. Then a change in the summary causes
    // another lookup, but the manager omits this file. A return to the
    // first summary must query again, even within the refresh interval.
    for (summary, detail, expected) in [
        (32, Some(1), Some(vec!["Freeleech".to_owned()])),
        (0, None, Some(vec![])),
        (32, Some(4097), None),
    ] {
        movies[0]["movieFile"]["indexerFlags"] = json!(summary);
        files[0]["indexerFlags"] = json!(detail);
        recorded.answer(Method::Get, "/api/v3/movie", 200, &movies.to_string());
        let response = if detail.is_some() {
            files.to_string()
        } else {
            "[]".to_owned()
        };
        recorded.answer(Method::Get, "/api/v3/moviefile", 200, &response);
        let (titles, changes) = engine.titles_with(&book).await.unwrap();
        book.refreshed_at = changes.refreshed_at.or(book.refreshed_at);
        book.files.extend(changes.put);
        for id in changes.gone {
            book.files.remove(&id);
        }
        assert_eq!(titles[0].files.as_ref().unwrap()[0].indexer_flags, expected);
        assert_eq!(book.files.contains_key(&9001), detail.is_some());
        assert!(book.files.contains_key(&9002));
    }
    assert_eq!(
        recorded
            .urls_seen()
            .iter()
            .filter(|url| url.contains("/moviefile"))
            .count(),
        3
    );
}

#[tokio::test]
async fn radarr_movies_become_titles_with_their_file() {
    let (engine, recorded) = radarr();
    let titles = engine.titles().await.unwrap();
    assert_eq!(titles.len(), 3);
    let lane = &titles[0];
    assert_eq!(lane.title, "10 Cloverfield Lane");
    assert_eq!((lane.tmdb_id, lane.year), (Some(333371), Some(2016)));
    assert_eq!(lane.profile.as_deref(), Some("HD-1080p"));
    assert_eq!(
        lane.lane, None,
        "the policy places a title, not the adapter"
    );
    assert_eq!(
        lane.poster_url.as_deref(),
        Some("https://image.tmdb.org/t/p/original/poster1.jpg")
    );
    assert_eq!(lane.original_language.as_deref(), Some("English"));
    assert!(lane.added_at.is_some());
    // What the movie is, from the same list call.
    let about = &lane.about;
    assert!(
        about
            .overview
            .as_deref()
            .unwrap()
            .starts_with("After a car accident")
    );
    assert_eq!(about.genres, vec!["Thriller", "Science Fiction"]);
    assert_eq!(
        (about.runtime_minutes, about.certification.as_deref()),
        (Some(104), Some("PG-13"))
    );
    assert_eq!(
        (about.studio.as_deref(), about.network.as_deref()),
        (Some("Bad Robot"), None)
    );
    assert_eq!(
        (about.rating, about.imdb_rating),
        (Some(7.0), Some(7.2)),
        "TMDB's 6.99 to one decimal, and IMDb's"
    );
    assert_eq!(about.collection.as_deref(), Some("Cloverfield Collection"));
    assert_eq!(about.collection_tmdb_id, Some(529892));
    assert_eq!(
        about.fanart_url.as_deref(),
        Some("https://image.tmdb.org/t/p/original/fanart1.jpg")
    );
    assert_eq!(
        about.in_cinemas.map(|d| d.to_rfc3339()).as_deref(),
        Some("2016-03-10T00:00:00+00:00")
    );
    assert!(about.digital_release.is_some());
    assert_eq!((lane.episode_count, about.next_airing), (None, None));
    let file = &lane.files.as_ref().unwrap()[0];
    assert_eq!(file.engine_file_id, 9001);
    assert_eq!(file.arr_quality.as_deref(), Some("Bluray-1080p"));
    assert_eq!(file.arr_group.as_deref(), Some("SM737"));
    assert_eq!(file.arr_edition.as_deref(), Some(""));
    assert!(
        file.arr_proper && !file.arr_repack,
        "revision 2 is a proper"
    );
    // The movie list carries no formats; they come from /moviefile.
    assert_eq!(file.arr_custom_formats, vec!["DD+ ATMOS", "x265"]);
    assert_eq!(file.arr_score, Some(1250));
    assert_eq!(file.size_bytes, 5269043108);
    assert!(file.scene_name.as_deref().unwrap().contains("PROPER"));
    assert!(file.media_info.is_some());

    let open_matte = &titles[1];
    assert_eq!(open_matte.tags, vec!["open-matte"]);
    assert_eq!(open_matte.profile.as_deref(), Some("UHD-4K"));
    assert_eq!(open_matte.files.as_ref().unwrap()[0].arr_score, Some(300));
    assert!(!open_matte.files.as_ref().unwrap()[0].arr_proper);
    assert_eq!(
        open_matte.files.as_ref().unwrap()[0].arr_edition.as_deref(),
        Some("Open Matte")
    );

    // A runtime that is not a number is no runtime, a collection that is not an object
    // is none, IMDb's 0 is "not rated" and an empty overview is none. The listing does
    // not fail.
    let odd = &open_matte.about;
    assert_eq!((odd.runtime_minutes, odd.overview.as_deref()), (None, None));
    assert_eq!((odd.rating, odd.imdb_rating), (Some(8.0), None));
    assert_eq!(odd.collection, None);
    assert!(odd.genres.is_empty() && odd.fanart_url.is_none());

    let missing = &titles[2];
    assert_eq!(missing.about, TitleAbout::default());
    assert!(
        missing.files.as_ref().unwrap().is_empty(),
        "a movie without a file has no copy"
    );
    assert_eq!(missing.file_count, 0);

    // One /moviefile call for the two movies that have a file, by repeated movieId (Radarr 7 refuses movieIds).
    let asked: Vec<String> = recorded
        .urls_seen()
        .into_iter()
        .filter(|u| u.contains("/moviefile"))
        .collect();
    assert_eq!(asked.len(), 1);
    assert!(asked[0].ends_with("/api/v3/moviefile?movieId=2877&movieId=3001"));

    // A read with an empty book asks about both files. It returns their entries and the time
    // of the refresh.
    let moviefile_calls = || {
        recorded
            .urls_seen()
            .iter()
            .filter(|u| u.contains("/moviefile"))
            .count()
    };
    let (_, kept) = engine.titles_with(&FormatBook::default()).await.unwrap();
    assert_eq!((kept.put.len(), kept.gone.len()), (2, 0));
    assert!(kept.refreshed_at.is_some());
    assert_eq!(moviefile_calls(), 2);
    // With that book the next read finds the same files and does not ask about them again.
    let book = FormatBook {
        files: kept.put.clone(),
        refreshed_at: kept.refreshed_at,
    };
    let (again, none) = engine.titles_with(&book).await.unwrap();
    assert_eq!(again[0].files.as_ref().unwrap()[0].arr_score, Some(1250));
    assert_eq!(none, FormatChanges::default());
    assert_eq!(moviefile_calls(), 2);
    // A file the manager no longer lists leaves the book.
    let mut more = book.clone();
    more.files
        .insert(9999, kept.put.values().next().unwrap().clone());
    let (_, tidied) = engine.titles_with(&more).await.unwrap();
    assert_eq!((tidied.gone, moviefile_calls()), (vec![9999], 2));
    // A book older than its refresh asks about every file again. Entries as they were stay.
    let stale = FormatBook {
        refreshed_at: Some(Utc::now() - chrono::Duration::hours(7)),
        ..book
    };
    let (_, renewed) = engine.titles_with(&stale).await.unwrap();
    assert_eq!((renewed.put.len(), renewed.gone.len()), (0, 0));
    assert!(renewed.refreshed_at.is_some());
    assert_eq!(moviefile_calls(), 3);

    assert!(recorded.methods_seen().iter().all(|m| *m == Method::Get));
    assert!(
        recorded
            .urls_seen()
            .iter()
            .all(|u| u.starts_with(BASE_RADARR))
    );
}

#[tokio::test]
async fn sonarr_series_and_episode_files_are_read() {
    let (engine, recorded) = sonarr();
    let titles = engine.titles().await.unwrap();
    assert_eq!(titles.len(), 2);
    let show = &titles[0];
    assert_eq!((show.title.as_str(), show.tvdb_id), ("1883", Some(396390)));
    assert_eq!(show.kind, TitleKind::Show);
    assert_eq!(show.profile.as_deref(), Some("HD-1080p"));
    assert_eq!(show.file_count, 2);
    assert_eq!(
        show.seasons,
        vec![SeasonFacts {
            season_number: 1,
            monitored: true,
            episode_count: 10,
            total_episode_count: 10,
            episode_file_count: 2,
            size_bytes: 6284799824,
        }]
    );
    assert_eq!(
        (show.episode_count, show.total_episode_count),
        (Some(10), Some(10))
    );
    assert!(show.files.is_none());
    // What the show is, from the same list call.
    let about = &show.about;
    assert_eq!(
        (about.network.as_deref(), about.studio.as_deref()),
        (Some("Paramount+"), None)
    );
    assert_eq!(about.genres, vec!["Drama", "Western"]);
    assert_eq!(
        (about.runtime_minutes, about.certification.as_deref()),
        (Some(60), Some("TV-MA"))
    );
    assert_eq!((about.rating, about.imdb_rating), (Some(8.7), None));
    assert_eq!(
        about.banner_url.as_deref(),
        Some("https://artworks.thetvdb.com/banners/b1.jpg")
    );
    assert_eq!(
        about.fanart_url.as_deref(),
        Some("https://artworks.thetvdb.com/banners/fanart/f1.jpg")
    );
    assert!(about.first_aired.is_some());
    assert_eq!(
        about.next_airing, None,
        "a show that ended has no next episode"
    );
    let airing = &titles[1];
    assert!(airing.about.next_airing.is_some());
    assert_eq!(
        (airing.episode_count, airing.total_episode_count),
        (Some(6), Some(7))
    );
    let specials = &airing.seasons[0];
    assert_eq!(
        (
            specials.season_number,
            specials.monitored,
            specials.total_episode_count
        ),
        (0, false, 1)
    );

    let files = engine.files(1).await.unwrap();
    assert_eq!(files.len(), 2);
    assert_eq!(
        (files[0].season_number, files[0].episode_numbers.clone()),
        (Some(1), vec![1])
    );
    assert_eq!(files[0].episode_name.as_deref(), Some("1883"));
    assert_eq!(files[1].episode_name.as_deref(), Some("Behind Us a Cliff"));
    assert_eq!(files[0].arr_edition, None, "Sonarr records no edition");
    assert_eq!(
        files[0].arr_custom_formats,
        vec!["5.1 Surround", "DD+", "QxR"]
    );
    assert_eq!(files[0].arr_score, Some(1550));
    assert!(
        recorded
            .urls_seen()
            .iter()
            .any(|u| u.ends_with("/api/v3/episodefile?seriesId=1"))
    );
    assert!(recorded.methods_seen().iter().all(|m| *m == Method::Get));
}

#[tokio::test]
async fn the_queue_carries_state_messages_and_unknown_items() {
    let (engine, recorded) = radarr();
    let queue = engine.queue().await.unwrap();
    assert_eq!(queue.len(), 3);
    let blocked = &queue[0];
    assert_eq!(blocked.engine_title_id, Some(2877));
    assert_eq!(
        blocked.download_id.as_deref(),
        Some("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA1")
    );
    assert_eq!(blocked.tracked_state.as_deref(), Some("importBlocked"));
    assert_eq!(blocked.tracked_status.as_deref(), Some("warning"));
    assert_eq!(
        blocked.messages,
        vec!["Not an upgrade for existing movie file(s)"]
    );
    assert_eq!(queue[1].messages, Vec::<String>::new());
    assert_eq!(
        queue[2].engine_title_id, None,
        "an unknown item has no title behind it"
    );
    assert!(recorded.urls_seen()[0].contains("includeUnknownMovieItems=true"));

    let (sonarr, recorded) = sonarr();
    let queue = sonarr.queue().await.unwrap();
    assert_eq!(queue[0].engine_title_id, Some(1));
    assert!(recorded.urls_seen()[0].contains("includeUnknownSeriesItems=true"));
}

#[tokio::test]
async fn grab_history_gives_upper_case_download_ids() {
    let (engine, recorded) = radarr();
    let page = engine.grabs(1, 250).await.unwrap();
    assert_eq!(page.total_records, 3);
    assert_eq!(page.records, 3);
    assert_eq!(
        page.download_ids,
        vec![
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA1".to_string(),
            "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB2".to_string()
        ]
    );
    let url = &recorded.urls_seen()[0];
    assert!(url.contains("eventType=1") && url.contains("page=1") && url.contains("pageSize=250"));
}

#[tokio::test]
async fn the_arr_parser_is_asked_with_a_get() {
    let (engine, recorded) = radarr();
    let parsed = engine
        .parse("10 Cloverfield Lane 2016 1080p BluRay x265-SM737 & more")
        .await
        .unwrap();
    assert_eq!(parsed.title.as_deref(), Some("10 Cloverfield Lane"));
    assert_eq!(parsed.quality.as_deref(), Some("Bluray-1080p"));
    assert_eq!(parsed.group.as_deref(), Some("SM737"));
    assert_eq!(parsed.edition.as_deref(), Some(""));
    assert_eq!(parsed.score, Some(1250));
    assert_eq!(parsed.matched_title.as_deref(), Some("10 Cloverfield Lane"));
    assert_eq!(recorded.methods_seen(), vec![Method::Get]);
    assert!(recorded.urls_seen()[0].contains("/api/v3/parse?title=10%20Cloverfield%20Lane%202016%201080p%20BluRay%20x265-SM737%20%26%20more"));

    let (sonarr, _) = sonarr();
    let parsed = sonarr
        .parse("Shoresy.S01E03.1080p.WEB.h264-NTb")
        .await
        .unwrap();
    assert_eq!((parsed.season, parsed.episodes.clone()), (Some(1), vec![3]));
    assert_eq!(parsed.edition, None);
    assert_eq!(parsed.title.as_deref(), Some("Shoresy"));
}

#[tokio::test]
async fn how_a_manager_names_files_is_read_with_gets() {
    let (radarr, recorded) = radarr();
    recorded.answer(
        Method::Get,
        "/api/v3/config/naming",
        200,
        include_str!("../../../tests/fixtures/radarr_naming.json"),
    );
    recorded.answer(
        Method::Get,
        "/api/v3/customformat",
        200,
        include_str!("../../../tests/fixtures/radarr_customformat.json"),
    );
    let naming = radarr.naming().await.unwrap().unwrap();
    assert!(naming.rename);
    assert!(
        naming
            .movie_file
            .as_deref()
            .unwrap()
            .starts_with("{Movie CleanTitle} {(Release Year)}")
    );
    assert_eq!(
        naming.movie_folder.as_deref(),
        Some("{Movie CleanTitle} ({Release Year}) {tmdb-{TmdbId}}")
    );
    assert_eq!(naming.colon.as_deref(), Some("smart"));
    assert_eq!(naming.replace_illegal, Some(true));
    assert_eq!(
        radarr.named_formats().await.unwrap().unwrap(),
        ["IMAX Enhanced", "Hybrid"]
    );
    assert!(recorded.methods_seen().iter().all(|m| *m == Method::Get));

    let (sonarr, recorded) = sonarr();
    recorded.answer(
        Method::Get,
        "/api/v3/config/naming",
        200,
        include_str!("../../../tests/fixtures/sonarr_naming.json"),
    );
    // The naming and the custom formats are two calls: a manager whose formats cannot be
    // listed still says how it names files.
    recorded.answer(Method::Get, "/api/v3/customformat", 500, "{}");
    let naming = sonarr.naming().await.unwrap().unwrap();
    assert_eq!(naming.season_folder.as_deref(), Some("Season {season:00}"));
    assert_eq!(
        naming.series_folder.as_deref(),
        Some("{Series TitleYear} {tvdb-{TvdbId}}")
    );
    assert_eq!(naming.colon.as_deref(), Some("4"));
    assert_eq!(naming.replace_illegal, Some(true));
    assert!(naming.movie_file.is_none());
    assert!(
        sonarr.named_formats().await.is_err(),
        "the formats were not listed"
    );
}

#[tokio::test]
async fn a_failing_engine_is_an_error_not_an_empty_list() {
    let recorded = Recorded::new();
    recorded.answer(
        Method::Get,
        "/api/v3/tag",
        401,
        "{\"error\":\"Unauthorized\"}",
    );
    let engine = Radarr::new(client(
        "radarr",
        ArrKind::Radarr,
        "radarr",
        BASE_RADARR,
        recorded,
    ));
    let err = engine.titles().await.unwrap_err();
    assert!(err.to_string().contains("401"), "{err}");

    let recorded = Recorded::new();
    recorded.answer(
        Method::Get,
        "/api/v3/system/status",
        200,
        "<html>login</html>",
    );
    let engine = Radarr::new(client(
        "radarr",
        ArrKind::Radarr,
        "radarr",
        BASE_RADARR,
        recorded,
    ));
    assert!(matches!(
        engine.status().await,
        Err(EngineError::Decode { .. })
    ));
}

// Acting -------------------------------------------------------------------------------

use crate::core::outbound::{Access, AccessSwitch, OutboundError};

const HASH: &str = "147E6690379BCAC2718AAA6A0D4089BFED6737B2";

fn base_of(kind: ArrKind) -> (&'static str, &'static str) {
    match kind {
        ArrKind::Radarr => ("radarr", BASE_RADARR),
        ArrKind::Sonarr => ("sonarr", BASE_SONARR),
    }
}

/// A manager listed with the calls its adapter declares, and the switch of its access.
fn acting(kind: ArrKind, recorded: Arc<Recorded>) -> (ArrClient, AccessSwitch) {
    acting_with(kind, recorded, None, |out, _, _| out)
}

fn acting_with(
    kind: ArrKind,
    recorded: Arc<Recorded>,
    overlap: Option<&str>,
    attach: impl FnOnce(Outbound, AccessSwitch, Arc<Recorded>) -> Outbound,
) -> (ArrClient, AccessSwitch) {
    let (id, base) = base_of(kind);
    let mut allow = Allowlist::with_metadata_providers();
    allow.allow_integration(id, base, calls(kind)).unwrap();
    let switch = allow.switch(id).expect("a manager has acts");
    if let Some(path) = overlap {
        allow
            .allow_integration("other", &format!("{base}{path}"), Calls::default())
            .unwrap();
    }
    let out = attach(
        Outbound::with_transport(allow, recorded.clone()),
        switch.clone(),
        recorded,
    );
    let config = ArrConfig {
        id: id.to_string(),
        kind,
        library: id.to_string(),
        url: Some(base.to_string()),
        api_key: Some("test-key".to_string()),
    };
    (connect(&config, out).unwrap(), switch)
}

fn file(kind: ArrKind) -> ImportFile {
    ImportFile {
        path: "/downloads/Some Release/file.mkv".to_string(),
        size: Some(7),
        title_id: Some(4806),
        episode_ids: match kind {
            ArrKind::Radarr => Vec::new(),
            ArrKind::Sonarr => vec![16846, 16847],
        },
        season: None,
        quality: Some(
            json!({"quality": {"id": 7, "name": "Bluray-1080p"}, "revision": {"version": 1}, "extra": 1}),
        ),
        languages: json!([{"id": 1, "name": "English"}]),
        release_group: Some("GRP".to_string()),
        download_id: Some(HASH.to_string()),
        indexer_flags: 0,
        release_type: match kind {
            ArrKind::Radarr => None,
            ArrKind::Sonarr => Some("multiEpisode".to_string()),
        },
        rejections: Vec::new(),
    }
}
