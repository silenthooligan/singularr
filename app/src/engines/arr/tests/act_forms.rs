//! The acts' tests: each act in its one form, and only with the access.
use super::*;

/// Every act of each manager goes in its one form, and only while the access is `act`:
/// refused before anything leaves under `read`, sent and answered under `act`, and turned
/// back again the moment the access is taken back.
#[tokio::test]
async fn each_act_goes_in_its_one_form_and_only_with_the_access() {
    for kind in [ArrKind::Radarr, ArrKind::Sonarr] {
        let (_, base) = base_of(kind);
        let recorded = Recorded::new();
        recorded.answer(
            Method::Post,
            &format!("{base}{RELEASE_PATH}"),
            200,
            r#"{"guid": "g", "id": 0}"#,
        );
        recorded.answer(
            Method::Post,
            &format!("{base}{COMMAND_PATH}"),
            201,
            r#"{"id": 4242, "name": "x", "status": "queued"}"#,
        );
        recorded.answer(Method::Delete, &format!("{base}/api/v3/queue/"), 200, "");
        let (client, switch) = acting(kind, recorded.clone());
        let grab = ManagerAct::Grab {
            guid: "https://indexer.example.org/guid/9af2921d9d47".to_string(),
            indexer_id: 17,
        };
        let import = ManagerAct::Import {
            files: vec![file(kind)],
            mode: ImportMode::Copy,
        };
        let remove = ManagerAct::Remove {
            queue_id: 1374604330,
            blocklist: true,
        };
        let every = match kind {
            ArrKind::Radarr => vec![
                grab,
                ManagerAct::SearchMovies {
                    movies: vec![4806, 12],
                },
                import,
                remove,
            ],
            ArrKind::Sonarr => vec![
                grab,
                ManagerAct::SearchEpisodes {
                    episodes: vec![16846],
                },
                ManagerAct::SearchSeason {
                    series: 513,
                    season: 0,
                },
                ManagerAct::SearchSeries { series: 513 },
                import,
                remove,
            ],
        };
        for act in &every {
            let refused = client.act(act).await.unwrap_err();
            assert!(
                matches!(
                    refused,
                    EngineError::Outbound(OutboundError::NotAllowed { .. })
                ),
                "{act:?}: {refused:?}"
            );
        }
        assert!(recorded.calls_sent().is_empty(), "nothing left under read");

        switch.set(Access::Act);
        for act in &every {
            let acted = client.act(act).await.unwrap();
            let command = (act.word() == "search" || act.word() == "import").then_some(4242);
            assert_eq!(acted, ManagerActed::Done { command }, "{act:?}");
        }
        let sent: Vec<(Method, String, Option<Value>)> = recorded
            .calls_sent()
            .iter()
            .map(|c| {
                let body = match &c.body {
                    Body::Json(text) => Some(serde_json::from_str(text).unwrap()),
                    Body::None => None,
                    other => panic!("{other:?}"),
                };
                (c.method, c.url.trim_start_matches(base).to_string(), body)
            })
            .collect();
        let grab_body =
            json!({"guid": "https://indexer.example.org/guid/9af2921d9d47", "indexerId": 17});
        let quality =
            json!({"quality": {"id": 7, "name": "Bluray-1080p"}, "revision": {"version": 1}});
        let delete = (
            Method::Delete,
            "/api/v3/queue/1374604330?removeFromClient=true&blocklist=true".to_string(),
            None,
        );
        let post = |path: &str, body: Value| (Method::Post, path.to_string(), Some(body));
        let expected = match kind {
            ArrKind::Radarr => vec![
                post(RELEASE_PATH, grab_body),
                post(
                    COMMAND_PATH,
                    json!({"name": "MoviesSearch", "movieIds": [4806, 12]}),
                ),
                post(
                    COMMAND_PATH,
                    json!({"name": "ManualImport", "importMode": "copy", "files": [{
                        "path": "/downloads/Some Release/file.mkv", "movieId": 4806,
                        "quality": quality, "languages": [{"id": 1, "name": "English"}],
                        "releaseGroup": "GRP", "downloadId": HASH, "indexerFlags": 0,
                    }]}),
                ),
                delete,
            ],
            ArrKind::Sonarr => vec![
                post(RELEASE_PATH, grab_body),
                post(
                    COMMAND_PATH,
                    json!({"name": "EpisodeSearch", "episodeIds": [16846]}),
                ),
                post(
                    COMMAND_PATH,
                    json!({"name": "SeasonSearch", "seriesId": 513, "seasonNumber": 0}),
                ),
                post(
                    COMMAND_PATH,
                    json!({"name": "SeriesSearch", "seriesId": 513}),
                ),
                post(
                    COMMAND_PATH,
                    json!({"name": "ManualImport", "importMode": "copy", "files": [{
                        "path": "/downloads/Some Release/file.mkv", "seriesId": 4806,
                        "episodeIds": [16846, 16847], "quality": quality,
                        "languages": [{"id": 1, "name": "English"}], "releaseGroup": "GRP",
                        "downloadId": HASH, "indexerFlags": 0, "releaseType": "multiEpisode",
                    }]}),
                ),
                delete,
            ],
        };
        assert_eq!(sent, expected, "{kind:?}");
        assert!(
            recorded
                .calls_sent()
                .iter()
                .all(|c| c.headers == [("X-Api-Key".to_string(), "test-key".to_string())])
        );
        // A search the other manager makes is not offered here, and nothing is sent.
        let before = recorded.calls_sent().len();
        let other = match kind {
            ArrKind::Radarr => ManagerAct::SearchSeries { series: 1 },
            ArrKind::Sonarr => ManagerAct::SearchMovies { movies: vec![1] },
        };
        assert_eq!(client.act(&other).await.unwrap(), ManagerActed::NotOffered);
        // The manager says no in its own words; a failure that is not its no is an error.
        recorded.answer(
            Method::Post,
            &format!("{base}{RELEASE_PATH}"),
            404,
            r#"{"message": "Couldn't find requested release in cache, try searching again"}"#,
        );
        assert_eq!(
            client.act(&every[0]).await.unwrap(),
            ManagerActed::Refused(
                "Couldn't find requested release in cache, try searching again".to_string()
            )
        );
        recorded.answer(Method::Post, &format!("{base}{COMMAND_PATH}"), 500, "");
        assert!(client.act(&every[1]).await.is_err());
        // Taken back: refused again with the next call.
        switch.set(Access::Read);
        let after = recorded.calls_sent().len();
        assert_eq!(after, before + 2);
        assert!(client.act(&every[1]).await.is_err());
        assert_eq!(recorded.calls_sent().len(), after);
    }
}

fn json_body(value: &Value) -> Body {
    Body::Json(value.to_string())
}

/// Under write access each act path passes in its one form alone: another key, another
/// command name, another value, the same act on another path, and every write the manager
/// documents in its API is refused as no listed call.
#[test]
fn only_the_declared_forms_pass_whatever_the_access() {
    for (kind, docs) in [
        (
            ArrKind::Radarr,
            include_str!("../../../../tests/fixtures/radarr_api_docs.json"),
        ),
        (
            ArrKind::Sonarr,
            include_str!("../../../../tests/fixtures/sonarr_api_docs.json"),
        ),
    ] {
        let (id, base) = base_of(kind);
        let mut allow = Allowlist::default();
        allow.allow_integration(id, base, calls(kind)).unwrap();
        allow.switch(id).unwrap().set(Access::Act);
        let check = |method: Method, path: &str, body: &Body| {
            allow.check_call(method, &format!("{base}{path}"), body)
        };
        let refused = |method: Method, path: &str, body: Value| {
            let err = check(method, path, &json_body(&body)).unwrap_err();
            assert!(
                matches!(err, OutboundError::NotListed { .. }),
                "{} {path} {body}: {err:?}",
                method.as_str()
            );
        };
        // Each act in its form passes.
        let search = match kind {
            ArrKind::Radarr => json!({"name": "MoviesSearch", "movieIds": [1, 2]}),
            ArrKind::Sonarr => json!({"name": "EpisodeSearch", "episodeIds": [1, 2]}),
        };
        let import_file = match kind {
            ArrKind::Radarr => {
                json!({"path": "/d/a.mkv", "movieId": 1, "quality": {"quality": {}}, "languages": [], "downloadId": "H", "indexerFlags": 0})
            }
            ArrKind::Sonarr => {
                json!({"path": "/d/a.mkv", "seriesId": 1, "episodeIds": [1], "quality": {"quality": {}}, "languages": [], "downloadId": "H", "indexerFlags": 0})
            }
        };
        let import =
            json!({"name": "ManualImport", "files": [import_file.clone()], "importMode": "auto"});
        for (method, path, body) in [
            (
                Method::Post,
                RELEASE_PATH,
                json_body(&json!({"guid": "g", "indexerId": 3})),
            ),
            (Method::Post, COMMAND_PATH, json_body(&search)),
            (Method::Post, COMMAND_PATH, json_body(&import)),
            (
                Method::Delete,
                "/api/v3/queue/7?removeFromClient=true&blocklist=false",
                Body::None,
            ),
        ] {
            assert!(
                check(method, path, &body).is_ok(),
                "{} {path}",
                method.as_str()
            );
        }
        // The same paths in any other form.
        let mut other_files = Vec::new();
        for (key, value) in [
            ("movieFileId", json!(9)),
            ("episodeFileId", json!(9)),
            ("customFormats", json!([])),
            ("rejections", json!([])),
        ] {
            let mut f = import_file.clone();
            f[key] = value;
            other_files.push(f);
        }
        for key in ["path", "downloadId", "quality", "indexerFlags"] {
            let mut f = import_file.clone();
            f.as_object_mut().unwrap().remove(key);
            other_files.push(f);
        }
        let mut f = import_file.clone();
        f["path"] = json!(" ");
        other_files.push(f);
        for f in other_files {
            refused(
                Method::Post,
                COMMAND_PATH,
                json!({"name": "ManualImport", "files": [f], "importMode": "auto"}),
            );
        }
        for body in [
            json!({"guid": "g", "indexerId": 3, "downloadClientId": 1}),
            json!({"guid": "g", "indexerId": 3, "shouldOverride": true}),
            json!({"guid": "g", "indexerId": "3"}),
            json!({"guid": "g", "indexerId": 0}),
            json!({"guid": "", "indexerId": 3}),
            json!({"indexerId": 3}),
            json!([{"guid": "g", "indexerId": 3}]),
        ] {
            refused(Method::Post, RELEASE_PATH, body);
        }
        let too_many: Vec<i64> = (1..=(SEARCH_MAX as i64 + 1)).collect();
        for body in [
            json!({"name": "RefreshMovie", "movieIds": [1]}),
            json!({"name": "RenameMovie", "movieIds": [1]}),
            json!({"name": "RenameFiles", "movieId": 1, "files": [1]}),
            json!({"name": "RefreshSeries", "seriesId": 1}),
            json!({"name": "RenameSeries", "seriesIds": [1]}),
            json!({"name": "Backup"}),
            json!({"name": "ApplicationUpdate"}),
            json!({"name": "ApplicationCheckUpdate"}),
            json!({"name": "ResetApiKey"}),
            json!({"name": "DeleteLogFiles"}),
            json!({"name": "RssSync"}),
            json!({"name": "MissingMoviesSearch"}),
            json!({"name": "CutoffUnmetMoviesSearch"}),
            json!({"name": "MissingEpisodeSearch"}),
            json!({"name": "DownloadedMoviesScan", "path": "/d"}),
            json!({"name": "moviessearch", "movieIds": [1]}),
            json!({"name": "MoviesSearch", "movieIds": [1], "sendUpdatesToClient": true}),
            json!({"name": "MoviesSearch", "movieIds": []}),
            json!({"name": "MoviesSearch", "movieIds": [0]}),
            json!({"name": "MoviesSearch", "movieIds": ["1"]}),
            json!({"name": "MoviesSearch", "movieIds": [1.5]}),
            json!({"name": "MoviesSearch", "movieIds": too_many}),
            json!({"name": "EpisodeSearch", "episodeIds": [1], "seriesId": 2}),
            json!({"name": "EpisodeSearch", "episodeIds": too_many}),
            json!({"name": "SeasonSearch", "seriesId": 1}),
            json!({"name": "SeasonSearch", "seriesId": 1, "seasonNumber": -1}),
            json!({"name": "SeriesSearch", "seriesId": 0}),
            json!({"name": "ManualImport", "files": [], "importMode": "auto"}),
            json!({"name": "ManualImport", "files": [import_file], "importMode": "hardlink"}),
            json!({"name": "ManualImport", "files": [import_file]}),
            json!({"name": "ManualImport", "files": [import_file], "importMode": "auto", "sendUpdatesToClient": true}),
            json!({"name": "ManualImport", "files": ["/d/a.mkv"], "importMode": "auto"}),
            json!({}),
        ] {
            refused(Method::Post, COMMAND_PATH, body);
        }
        // The search commands are each manager's own: the other's is refused.
        refused(
            Method::Post,
            COMMAND_PATH,
            match kind {
                ArrKind::Radarr => json!({"name": "EpisodeSearch", "episodeIds": [1]}),
                ArrKind::Sonarr => json!({"name": "MoviesSearch", "movieIds": [1]}),
            },
        );
        for path in [
            "/api/v3/queue/7",
            "/api/v3/queue/7?removeFromClient=true",
            "/api/v3/queue/7?removeFromClient=true&blocklist=yes",
            "/api/v3/queue/7?removeFromClient=true&blocklist=false&skipRedownload=true",
            "/api/v3/queue/7?removeFromClient=true&blocklist=false&changeCategory=true",
            "/api/v3/queue/7?removeFromClient=true&removeFromClient=false&blocklist=true",
            "/api/v3/queue/bulk?removeFromClient=true&blocklist=false",
            "/api/v3/queue/x7?removeFromClient=true&blocklist=false",
            "/api/v3/queue/7/8?removeFromClient=true&blocklist=false",
            "/api/v3/queue/12345678901?removeFromClient=true&blocklist=false",
            "/api/v3/queue?removeFromClient=true&blocklist=false",
        ] {
            let err = check(Method::Delete, path, &Body::None).unwrap_err();
            assert!(matches!(err, OutboundError::NotListed { .. }), "{path}");
        }
        // Every write the manager's API documents: none is a listed call with any body but
        // the acts' own forms, which these are not.
        let doc: Value = serde_json::from_str(docs).unwrap();
        let mut writes = 0;
        for (path, ops) in doc["paths"].as_object().unwrap() {
            let concrete = path
                .replace("{id}", "7")
                .replace("{name}", "x")
                .replace("{filename}", "x.txt")
                .replace("{path}", "x")
                .replace("{movieId}", "7");
            for (word, method) in [
                ("post", Method::Post),
                ("put", Method::Put),
                ("delete", Method::Delete),
            ] {
                if ops.get(word).is_none() {
                    continue;
                }
                writes += 1;
                for body in [
                    Body::None,
                    json_body(&json!({})),
                    json_body(&json!({"name": "RefreshMovie"})),
                    json_body(&json!({"ids": [7]})),
                ] {
                    let err = check(method, &concrete, &body).unwrap_err();
                    if kind == ArrKind::Radarr
                        && matches!(body, Body::None)
                        && matches!(
                            (method, concrete.as_str()),
                            (Method::Delete, "/api/v3/moviefile/7")
                                | (Method::Post, "/api/v3/history/failed/7")
                        )
                    {
                        assert!(matches!(err, OutboundError::NotAllowed { .. }));
                        continue;
                    }
                    assert!(
                        matches!(err, OutboundError::NotListed { .. }),
                        "{word} {concrete}: {err:?}"
                    );
                }
            }
        }
        assert!(writes > 100, "{writes}");
    }
}

/// The paths that shut down, restart, restore, delete a title or a file, or change a setting
/// or a profile are refused with every method and every body, GET included, under write
/// access too. A read next to them still passes.
#[test]
fn acting_never_reaches_what_shuts_down_deletes_or_configures() {
    for kind in [ArrKind::Radarr, ArrKind::Sonarr] {
        let (id, base) = base_of(kind);
        let mut allow = Allowlist::default();
        allow.allow_integration(id, base, calls(kind)).unwrap();
        allow.switch(id).unwrap().set(Access::Act);
        let never = calls(kind).never;
        assert_eq!(
            never.len(),
            NEVER.len() + if kind == ArrKind::Radarr { 3 } else { 6 }
        );
        for declared in &never {
            let path = declared.replace("{id}", "7").replace("{any}", "naming");
            let paths = match path.strip_suffix('/') {
                Some(below) => vec![format!("{below}/7"), format!("{below}/restore/7")],
                None => vec![path],
            };
            for path in paths {
                for method in [Method::Get, Method::Post, Method::Put, Method::Delete] {
                    for body in [
                        Body::None,
                        json_body(&json!({"guid": "g", "indexerId": 3})),
                        json_body(&json!({"name": "MoviesSearch", "movieIds": [7]})),
                    ] {
                        let err = allow
                            .check_call(method, &format!("{base}{path}"), &body)
                            .unwrap_err();
                        assert!(
                            matches!(err, OutboundError::NotListed { .. }),
                            "{} {path}: {err:?}",
                            method.as_str()
                        );
                    }
                }
            }
        }
        // The reads the adapter makes pass, also next to a barred path.
        for path in [
            "/api/v3/movie",
            "/api/v3/series",
            "/api/v3/moviefile?movieId=1",
            "/api/v3/episodefile?seriesId=1",
            "/api/v3/config/naming",
            "/api/v3/qualityprofile",
            "/api/v3/customformat",
            "/api/v3/system/status",
            "/api/v3/system/backup",
            "/api/v3/release?movieId=1",
            "/api/v3/manualimport?downloadId=H",
            "/api/v3/queue?page=1",
        ] {
            assert!(
                allow.check(Method::Get, &format!("{base}{path}")).is_ok(),
                "{path}"
            );
        }
    }
}

/// A processed file's import and a movie's change go in one form each and only with their
/// own access: one file with the title's ids, moved or copied; a movie's whole record with
/// `moveFiles`. Nothing but a GET and that change reaches a movie's record, and Sonarr takes
/// no movie's change.
#[test]
fn a_processed_file_and_a_movie_s_change_go_in_their_one_form() {
    use crate::core::outbound::{Access, Class, OutboundError};
    for kind in [ArrKind::Radarr, ArrKind::Sonarr] {
        let (id, base) = base_of(kind);
        let mut allow = Allowlist::default();
        allow.allow_integration(id, base, calls(kind)).unwrap();
        let switch = allow.switch(id).unwrap();
        switch.set_actions([IMPORT_FILE, EDIT]);
        let class = |method: Method, path: &str, body: &Value| {
            allow
                .classify(method, &format!("{base}{path}"), &json_body(body))
                .map(|(_, _, c)| c)
        };
        let listed_not = |method: Method, path: &str, body: Value| {
            let err = class(method, path, &body).unwrap_err();
            assert!(
                matches!(err, OutboundError::NotListed { .. }),
                "{} {path} {body}: {err:?}",
                method.as_str()
            );
        };
        let file = match kind {
            ArrKind::Radarr => json!({"path": "/q/c/r1/work/A.mkv", "movieId": 1,
                "quality": {"quality": {"id": 3}, "revision": {"version": 1}},
                "languages": [{"id": 1, "name": "English"}], "releaseGroup": "SHH"}),
            ArrKind::Sonarr => json!({"path": "/q/c/r1/work/A.mkv", "seriesId": 1,
                "episodeIds": [7, 8], "quality": {"quality": {"id": 3}}, "languages": [],
                "releaseGroup": "SHH"}),
        };
        let one = |file: &Value, mode: &str| json!({"name": "ManualImport", "files": [file], "importMode": mode});
        for mode in ["copy", "move"] {
            assert_eq!(
                class(Method::Post, COMMAND_PATH, &one(&file, mode)).unwrap(),
                Class::Act(IMPORT_FILE)
            );
        }
        listed_not(Method::Post, COMMAND_PATH, one(&file, "auto"));
        listed_not(
            Method::Post,
            COMMAND_PATH,
            json!({"name": "ManualImport", "files": [file.clone(), file.clone()], "importMode": "copy"}),
        );
        let mut with_download = file.clone();
        with_download["downloadId"] = json!("H");
        listed_not(Method::Post, COMMAND_PATH, one(&with_download, "copy"));
        for key in ["path", "quality"] {
            let mut f = file.clone();
            f.as_object_mut().unwrap().remove(key);
            listed_not(Method::Post, COMMAND_PATH, one(&f, "copy"));
        }
        let record = json!({"id": 7, "title": "A", "qualityProfileId": 1, "path": "/m/A (2001)",
            "rootFolderPath": "/m", "monitored": true, "tags": [3]});
        let edit = "/api/v3/movie/7?moveFiles=true";
        match kind {
            ArrKind::Radarr => {
                assert_eq!(class(Method::Put, edit, &record).unwrap(), Class::Act(EDIT));
                assert_eq!(
                    class(Method::Put, "/api/v3/movie/7?moveFiles=false", &record).unwrap(),
                    Class::Act(EDIT)
                );
                for (path, body) in [
                    ("/api/v3/movie/7", record.clone()),
                    ("/api/v3/movie/7?moveFiles=yes", record.clone()),
                    (
                        "/api/v3/movie/7?moveFiles=true&deleteFiles=true",
                        record.clone(),
                    ),
                    (edit, json!({"id": 7, "qualityProfileId": 1})),
                    (edit, json!([record.clone()])),
                ] {
                    listed_not(Method::Put, path, body);
                }
            }
            ArrKind::Sonarr => listed_not(Method::Put, edit, record.clone()),
        }
        // A movie's record takes a GET, and no removal.
        assert_eq!(
            allow
                .classify(Method::Get, &format!("{base}/api/v3/movie/7"), &Body::None)
                .map(|(_, _, c)| c)
                .unwrap(),
            Class::Read
        );
        let err = allow
            .check_call(
                Method::Delete,
                &format!("{base}/api/v3/movie/7?deleteFiles=true"),
                &Body::None,
            )
            .unwrap_err();
        assert!(matches!(err, OutboundError::NotListed { .. }), "{err:?}");
        // Each with its own access: read, its form is refused.
        switch.set(Access::Read);
        let err = class(Method::Post, COMMAND_PATH, &one(&file, "copy")).unwrap_err();
        assert!(matches!(err, OutboundError::NotAllowed { .. }), "{err:?}");
        if kind == ArrKind::Radarr {
            let err = class(Method::Put, edit, &record).unwrap_err();
            assert!(matches!(err, OutboundError::NotAllowed { .. }), "{err:?}");
        }
    }
}
