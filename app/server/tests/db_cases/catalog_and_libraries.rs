//! The catalog: engine listings into titles and copies, the library pages' totals, editions and the media server's inventory.
use super::*;

#[tokio::test]
async fn a_radarr_listing_becomes_titles_copies_and_journal_events() {
    let Some(t) = TestDb::new("radarr").await else {
        return;
    };
    let recorded = Recorded::new();
    record_radarr(
        &recorded,
        RADARR,
        &fixture("radarr_movie.json"),
        &fixture("radarr_moviefile.json"),
    );
    let out = outbound(recorded.clone());
    let engine: Arc<dyn LibraryEngine> = Arc::new(Radarr::new(arr(
        "radarr",
        ArrKind::Radarr,
        "radarr",
        RADARR,
        &out,
    )));
    let engines = Arc::new(EngineSet::new(
        vec![engine.clone()],
        None,
        slots(&[("radarr", "radarr", Some("radarr"))]),
    ));
    let journal = Journal::new();
    let mut live = journal.subscribe();
    let policy = Arc::new(ActivePolicy::builtin());
    let deps = deps(&t.pool, &journal, engines.clone(), &policy);

    // A new library has no inventory to compare against, even with a rule enabled.
    save_preview_value(
        &t.pool,
        singularr::catalog::movie_imports::RUNTIME,
        serde_json::json!(true),
    )
    .await;
    let (ok, report, _) = lifecycle_sync::titles_pass_since(
        &deps,
        &engine,
        true,
        &singularr::engines::FormatBook::default(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(ok.version.as_deref(), Some("5.14.0.9383"));
    assert_eq!((report.titles_added, report.copies_added), (3, 2));
    let first = kinds(&t.pool, 0).await;
    assert_eq!(count(&first, "title_added"), 3);
    assert_eq!(count(&first, "copy_added"), 2);
    assert!(
        core_store::events_after(&t.pool, 0, 100)
            .await
            .unwrap()
            .iter()
            .all(|e| e.body.get("movieImport").is_none())
    );
    assert_eq!(first.len(), 5);
    // The same events went out live, in id order.
    let mut live_ids = Vec::new();
    while let Ok(e) = live.try_recv() {
        live_ids.push(e.id);
    }
    assert_eq!(live_ids.len(), 5);
    assert!(live_ids.windows(2).all(|w| w[0] < w[1]));

    // The catalog as the API reads it.
    let all = catalog::titles(&t.pool, &lanes(), &TitleQuery::default())
        .await
        .unwrap();
    assert_eq!(all.total, 3);
    assert_eq!(all.items[0].title, "10 Cloverfield Lane");
    assert_eq!(all.items[0].libraries, vec!["radarr"]);
    assert_eq!(all.items[0].copies, 1);
    let search = |q: TitleQuery| {
        let pool = t.pool.clone();
        async move { catalog::titles(&pool, &lanes(), &q).await.unwrap() }
    };
    assert_eq!(
        search(TitleQuery {
            q: Some("harry azkaban".into()),
            ..Default::default()
        })
        .await
        .total,
        1
    );
    assert_eq!(
        search(TitleQuery {
            q: Some("tmdb:333371".into()),
            ..Default::default()
        })
        .await
        .total,
        1
    );
    assert_eq!(
        search(TitleQuery {
            q: Some("tt0304141".into()),
            ..Default::default()
        })
        .await
        .total,
        1
    );
    assert_eq!(
        search(TitleQuery {
            q: Some("100%".into()),
            ..Default::default()
        })
        .await
        .total,
        0
    );
    assert_eq!(
        search(TitleQuery {
            kind: Some("show".into()),
            ..Default::default()
        })
        .await
        .total,
        0
    );
    assert_eq!(
        search(TitleQuery {
            library: Some("radarr-4k".into()),
            ..Default::default()
        })
        .await
        .total,
        0
    );
    assert_eq!(
        search(TitleQuery {
            lane: Some("movies-uhd".into()),
            ..Default::default()
        })
        .await
        .total,
        1
    );
    let protected = search(TitleQuery {
        protected: Some(true),
        ..Default::default()
    })
    .await;
    assert_eq!(protected.total, 1);
    assert_eq!(
        protected.items[0].title,
        "Harry Potter and the Prisoner of Azkaban"
    );
    assert_eq!(
        search(TitleQuery {
            protected: Some(false),
            ..Default::default()
        })
        .await
        .total,
        2
    );
    let by_size = search(TitleQuery {
        sort: Some("-size".into()),
        per_page: Some(1),
        ..Default::default()
    })
    .await;
    assert_eq!((by_size.items.len(), by_size.total), (1, 3));
    assert_eq!(
        by_size.items[0].title,
        "Harry Potter and the Prisoner of Azkaban"
    );
    assert!(
        catalog::titles(
            &t.pool,
            &lanes(),
            &TitleQuery {
                kind: Some("album".into()),
                ..Default::default()
            }
        )
        .await
        .is_err()
    );

    // The filters and sorts the interface asks for.
    let uhd = search(TitleQuery {
        has_uhd: Some(true),
        ..Default::default()
    })
    .await;
    assert_eq!(uhd.total, 1);
    assert_eq!(
        uhd.items[0].title,
        "Harry Potter and the Prisoner of Azkaban"
    );
    assert_eq!(
        search(TitleQuery {
            has_uhd: Some(false),
            ..Default::default()
        })
        .await
        .total,
        2
    );
    assert_eq!(
        search(TitleQuery {
            edition: Some("open matte".into()),
            ..Default::default()
        })
        .await
        .total,
        1
    );
    assert_eq!(
        search(TitleQuery {
            edition: Some("IMAX".into()),
            ..Default::default()
        })
        .await
        .total,
        0
    );
    let newest = search(TitleQuery::default()).await;
    assert_eq!(
        newest.items[0].title, "10 Cloverfield Lane",
        "the default is newest copy first"
    );
    assert!(newest.items[0].newest_copy_at > newest.items[1].newest_copy_at);
    assert_eq!(
        newest.items[2].newest_copy_at, None,
        "a title with no copy sorts last"
    );
    let oldest = search(TitleQuery {
        sort: Some("added".into()),
        order: Some("asc".into()),
        ..Default::default()
    })
    .await;
    assert_eq!(
        oldest.items[0].title,
        "Harry Potter and the Prisoner of Azkaban"
    );
    let by_title = search(TitleQuery {
        sort: Some("title".into()),
        ..Default::default()
    })
    .await;
    assert_eq!(by_title.items[0].title, "10 Cloverfield Lane");
    let by_title_desc = search(TitleQuery {
        sort: Some("title".into()),
        order: Some("desc".into()),
        ..Default::default()
    })
    .await;
    assert_eq!(
        by_title_desc.items[0].title, "A Movie Not Yet Held",
        "articles do not sort"
    );
    let by_score = search(TitleQuery {
        sort: Some("score".into()),
        ..Default::default()
    })
    .await;
    let best = by_score.items.iter().filter_map(|t| t.best_score).max();
    assert!(best.is_some());
    assert_eq!(by_score.items[0].best_score, best);
    let by_year = search(TitleQuery {
        sort: Some("year".into()),
        ..Default::default()
    })
    .await;
    assert_eq!(by_year.items[0].year, Some(2027));
    for bad in [
        TitleQuery {
            sort: Some("rating".into()),
            ..Default::default()
        },
        TitleQuery {
            order: Some("sideways".into()),
            ..Default::default()
        },
    ] {
        assert!(catalog::titles(&t.pool, &lanes(), &bad).await.is_err());
    }

    let cloverfield = catalog::title(&t.pool, &lanes(), all.items[0].id)
        .await
        .unwrap();
    // What a movie is, stored from the list call: the same on the title and in the list.
    let described = catalog::titles(
        &t.pool,
        &lanes(),
        &TitleQuery {
            q: Some("tmdb:333371".into()),
            kind: Some("movie".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let described = &described.items[0];
    assert_eq!(described.about.studio.as_deref(), Some("Bad Robot"));
    assert_eq!(described.about.genres, vec!["Thriller", "Science Fiction"]);
    assert_eq!(
        (described.about.rating, described.about.imdb_rating),
        (Some(7.0), Some(7.2))
    );
    assert_eq!(
        described.about.collection.as_deref(),
        Some("Cloverfield Collection")
    );
    assert_eq!(
        (
            described.about.runtime_minutes,
            described.about.certification.as_deref()
        ),
        (Some(104), Some("PG-13"))
    );
    assert!(described.about.in_cinemas.is_some() && described.about.digital_release.is_some());
    assert!(described.about.fanart_url.is_some() && described.about.next_airing.is_none());
    assert_eq!(
        (
            described.season_count,
            described.episode_count,
            described.episode_file_count
        ),
        (None, None, None)
    );
    let described_detail = catalog::title(&t.pool, &lanes(), described.id)
        .await
        .unwrap();
    assert_eq!(described_detail.about, described.about);
    assert!(described_detail.seasons.is_empty());
    assert!(described_detail.engines[0].seasons.is_empty());
    let held_before = cloverfield.copies[0].singularr.clone();
    let harry = protected.items[0].id;
    let detail = catalog::title(&t.pool, &lanes(), harry).await.unwrap();
    assert_eq!(detail.engines.len(), 1);
    assert_eq!(detail.engines[0].tags, vec!["open-matte"]);
    assert_eq!(detail.engines[0].lane.as_deref(), Some("movies-uhd"));
    assert_eq!(detail.protections, vec!["open-matte"]);
    assert_eq!(detail.copies.len(), 1);
    let copy = &detail.copies[0];
    // Harry Potter is held in 4K only: its other movie lane is empty.
    let empty: Vec<(&str, &str)> = detail
        .empty_lanes
        .iter()
        .map(|l| (l.lane.as_str(), l.library.as_str()))
        .collect();
    assert_eq!(empty, vec![("movies-hd", "radarr")]);
    assert!(detail.empty_lanes.iter().all(|l| !l.uhd));
    // The verdict carries the number of steps of its lane's ladder next to its rank.
    let stored = serde_json::to_value(copy).unwrap();
    assert_eq!(stored["verdict"]["ladder_steps"], 3);
    assert!(stored["verdict"]["rank"].is_u64());
    assert_eq!(copy.verdict.as_ref().unwrap().ladder_steps, Some(3));
    assert_eq!(copy.name_source, "scene_name");
    assert_eq!(copy.singularr.quality.as_deref(), Some("WEBDL-2160p"));
    assert_eq!(copy.arr.edition.as_deref(), Some("Open Matte"));
    assert!(copy.protected);
    assert_eq!(copy.arr.score, Some(300), "the score came from /moviefile");
    assert_eq!(copy.arr.custom_formats, vec!["Open Matte"]);
    assert!(copy.held.has_edition("Open Matte"));
    assert!(
        copy.arr_only_formats.is_empty(),
        "Open Matte lines up with its trait"
    );
    // The record marks Cloverfield as a proper and names its formats; neither format has
    // a trait in the built-in policy, so both are the arr's alone.
    let recorded_copy = &cloverfield.copies[0];
    assert!(recorded_copy.held.proper);
    assert_eq!(recorded_copy.arr_only_formats, vec!["DD+ ATMOS", "x265"]);
    assert_eq!(
        recorded_copy.held.quality().map(|q| q.label()).as_deref(),
        Some("Bluray-1080p")
    );
    let verdict = copy.verdict.as_ref().expect("scored in movies-uhd");
    assert_eq!(Some(verdict.score), copy.singularr.score);
    assert!(!verdict.trace.is_empty(), "the verdict carries its trace");
    assert!(
        !copy.parsed.notes.is_empty(),
        "the parse carries its evidence"
    );
    assert!(catalog::title(&t.pool, &lanes(), 999_999).await.is_err());
    let paged = catalog::title_copies(&t.pool, harry, &CopyQuery::default())
        .await
        .unwrap();
    assert_eq!(paged.total, 1);
    let libraries = catalog::libraries(&t.pool).await.unwrap();
    assert_eq!(libraries[0].root_folders, vec!["/media/movies"]);
    assert_eq!((libraries[0].titles, libraries[0].copies), (3, 2));
    assert_eq!(libraries[0].engines, vec!["radarr"]);

    // Shadow: the fixture's arr scores are not what the built-in policy gives.
    let shadow = releases::shadow(&t.pool, &["radarr".to_string()], &ShadowQuery::default())
        .await
        .unwrap();
    assert_eq!(shadow.counts.copies, 2);
    assert_eq!(shadow.counts.score, 2);
    assert_eq!(shadow.rows.total, 2);
    assert!(
        shadow
            .rows
            .items
            .iter()
            .all(|r| r.differs.iter().any(|d| d == "score"))
    );
    let none = releases::shadow(
        &t.pool,
        &["radarr".to_string()],
        &ShadowQuery {
            disagree: Some("edition".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(none.rows.total, 0);
    assert!(
        releases::shadow(
            &t.pool,
            &["radarr".to_string()],
            &ShadowQuery {
                arr: Some("lidarr".into()),
                ..Default::default()
            }
        )
        .await
        .is_err()
    );

    // Score a candidate against the held open matte copy: the protection holds it.
    let plain = releases::score(
        &t.pool,
        &policy,
        &ScoreRequest {
            name: "Harry.Potter.and.the.Prisoner.of.Azkaban.2004.2160p.UHD.BluRay.REMUX.DV.HDR.TrueHD.Atmos-GRP".into(),
            held_copy: Some(copy.id),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(plain.lane, "movies-uhd");
    assert_eq!(format!("{:?}", plain.decision.action), "Hold");
    assert_eq!(plain.decision.blocked_by.as_deref(), Some("open-matte"));
    assert_eq!(plain.held.as_ref().unwrap().copy_id, copy.id);
    assert!(
        releases::score(
            &t.pool,
            &policy,
            &ScoreRequest {
                name: "X.2004.1080p.WEB-DL-G".into(),
                ..Default::default()
            }
        )
        .await
        .is_err()
    );
    assert!(
        releases::score(
            &t.pool,
            &policy,
            &ScoreRequest {
                name: "X.2004.1080p.WEB-DL-G".into(),
                held_copy: Some(424242),
                ..Default::default()
            }
        )
        .await
        .is_err()
    );

    // Simulation: a heavier HDR weight moves the UHD copy and nothing is stored.
    let proposed = BUILTIN.replacen("\"video.hdr\" = 200", "\"video.hdr\" = 900", 1);
    assert_ne!(proposed, BUILTIN);
    let sim = releases::simulate(
        &t.pool,
        &policy,
        &SimulateRequest {
            policy: proposed,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(sim.copies_evaluated, 2);
    assert_eq!((sim.changed, sim.raised), (1, 1));
    assert_eq!(sim.changes.items[0].copy_id, copy.id);
    assert_eq!(sim.changes.items[0].delta, 700);
    assert!(
        releases::simulate(
            &t.pool,
            &policy,
            &SimulateRequest {
                policy: "name = 1".into(),
                ..Default::default()
            }
        )
        .await
        .is_err()
    );
    assert_eq!(
        catalog::copy(&t.pool, copy.id)
            .await
            .unwrap()
            .singularr
            .score,
        copy.singularr.score
    );

    // Second pass, same listing: nothing changes and nothing is journaled.
    let last = core_store::latest_event_id(&t.pool).await.unwrap();
    let (_, report) = titles_pass(&deps, &engine, true).await.unwrap();
    assert!(!report.changed(), "{report:?}");
    assert_eq!(core_store::latest_event_id(&t.pool).await.unwrap(), last);

    // Third pass: the first movie was upgraded to a remux, the third movie is gone.
    let recorded2 = Recorded::new();
    record_radarr(
        &recorded2,
        RADARR,
        &fixture("radarr_movie_upgraded.json"),
        &fixture("radarr_moviefile_upgraded.json"),
    );
    let out2 = outbound(recorded2.clone());
    let engine2: Arc<dyn LibraryEngine> = Arc::new(Radarr::new(arr(
        "radarr",
        ArrKind::Radarr,
        "radarr",
        RADARR,
        &out2,
    )));
    let (_, report) = titles_pass(&deps, &engine2, true).await.unwrap();
    assert_eq!((report.copies_replaced, report.titles_removed), (1, 1));
    assert_eq!(report.copies_added + report.copies_removed, 0);
    let after = core_store::events_after(&t.pool, last, 100).await.unwrap();
    let replaced = after
        .iter()
        .find(|e| e.kind == "copy_replaced")
        .expect("copy_replaced");
    assert_eq!(replaced.actor, "sync:radarr");
    assert_eq!(replaced.body["title"], "10 Cloverfield Lane");
    assert_eq!(
        replaced.body["old"]["quality"].as_str(),
        held_before.quality.as_deref()
    );
    assert_eq!(
        replaced.body["old"]["score"].as_i64(),
        held_before.score.map(i64::from)
    );
    assert_eq!(replaced.body["old"]["group"], "SM737");
    assert_eq!(replaced.body["new"]["group"], "FraMeSToR");
    assert_eq!(replaced.body["new"]["quality"], "Remux-1080p");
    assert!(
        replaced.body["old"]["verdict"]["trace"].is_array(),
        "the old verdict is kept in the event"
    );
    assert!(replaced.body["new"]["verdict"]["trace"].is_array());
    let delta = replaced.body["score_delta"]
        .as_i64()
        .expect("a score delta");
    assert_eq!(
        delta,
        replaced.body["new"]["score"].as_i64().unwrap()
            - replaced.body["old"]["score"].as_i64().unwrap()
    );
    let removed = after
        .iter()
        .find(|e| e.kind == "title_removed")
        .expect("title_removed");
    assert_eq!(removed.body["title"], "A Movie Not Yet Held");
    assert_eq!(removed.body["gone_from_catalog"], true);
    assert_eq!(
        catalog::titles(&t.pool, &lanes(), &TitleQuery::default())
            .await
            .unwrap()
            .total,
        2
    );

    // The title's history is one query.
    let title_id = replaced.body["title_id"].as_i64().unwrap();
    let (history, total) = core_store::list_events(
        &t.pool,
        &EventQuery {
            title: Some(title_id),
            ..Default::default()
        },
        Paging::new(None, None),
    )
    .await
    .unwrap();
    assert_eq!(total, 3, "title_added, copy_added, copy_replaced");
    assert_eq!(history[0].kind, "copy_replaced", "newest first");

    // Every call to the engine was a GET.
    for r in [&recorded, &recorded2] {
        assert!(r.methods_seen().iter().all(|m| *m == Method::Get));
    }
    t.drop_db().await;
}

#[tokio::test]
async fn a_short_listing_is_refused_and_removes_nothing() {
    let Some(t) = TestDb::new("short").await else {
        return;
    };
    let journal = Journal::new();
    let policy = Arc::new(ActivePolicy::builtin());
    let assess: Arc<dyn Assess> = Arc::new(Assessor::new(policy, "test-build"));
    let engine = singularr::catalog::ingest::EngineRef {
        id: "radarr".into(),
        library: "radarr".into(),
        kind: singularr::catalog::model::TitleKind::Movie,
    };
    let title = |id: i64| singularr::catalog::ingest::TitleFacts {
        engine_title_id: id,
        kind: singularr::catalog::model::TitleKind::Movie,
        title: format!("Movie {id}"),
        sort_title: None,
        year: Some(2000),
        tmdb_id: Some(1000 + id),
        tvdb_id: None,
        imdb_id: None,
        original_language: None,
        poster_url: None,
        status: None,
        path: Some(format!("/media/movies/Movie {id} (2000)")),
        monitored: true,
        profile: Some("HD-1080p".into()),
        lane: Some("movies-hd".into()),
        tags: vec![],
        added_at: None,
        file_count: 0,
        size_bytes: 0,
        seasons: vec![],
        episode_count: None,
        total_episode_count: None,
        about: Default::default(),
        files: Some(vec![]),
    };
    let all: Vec<_> = (1..=30).map(title).collect();
    let report = catalog_sync::apply_titles(&t.pool, &journal, &engine, all, assess.clone(), &[])
        .await
        .unwrap();
    assert_eq!(report.titles_added, 30);
    let short: Vec<_> = (1..=5).map(title).collect();
    let err = catalog_sync::apply_titles(&t.pool, &journal, &engine, short, assess.clone(), &[])
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        catalog_sync::SyncError::Implausible {
            known: 30,
            listed: 5,
            ..
        }
    ));
    assert_eq!(
        catalog::titles(&t.pool, &lanes(), &TitleQuery::default())
            .await
            .unwrap()
            .total,
        30
    );
    // A plausible shrink is applied.
    let most: Vec<_> = (1..=28).map(title).collect();
    let report = catalog_sync::apply_titles(&t.pool, &journal, &engine, most, assess, &[])
        .await
        .unwrap();
    assert_eq!(report.titles_removed, 2);
    t.drop_db().await;
}

#[tokio::test]
async fn two_radarr_integrations_share_one_title_with_a_copy_in_each_library() {
    let Some(t) = TestDb::new("shared").await else {
        return;
    };
    let recorded = Recorded::new();
    record_radarr(
        &recorded,
        RADARR,
        &fixture("radarr_movie.json"),
        &fixture("radarr_moviefile.json"),
    );
    record_radarr(
        &recorded,
        RADARR4K,
        &fixture("radarr_movie_upgraded.json"),
        &fixture("radarr_moviefile_upgraded.json"),
    );
    let out = outbound(recorded.clone());
    let hd: Arc<dyn LibraryEngine> = Arc::new(Radarr::new(arr(
        "radarr",
        ArrKind::Radarr,
        "radarr",
        RADARR,
        &out,
    )));
    let uhd: Arc<dyn LibraryEngine> = Arc::new(Radarr::new(arr(
        "radarr-4k",
        ArrKind::Radarr,
        "radarr-4k",
        RADARR4K,
        &out,
    )));
    let instance = format!(
        r#"
        [[integration]]
        id = "radarr"
        type = "radarr"
        url = "{RADARR}"
        access = "act"
        [[integration]]
        id = "radarr-4k"
        type = "radarr"
        url = "{RADARR4K}"
        access = "act"
    "#
    );
    let config = Config::with_instance(
        &BTreeMap::from([("DATABASE_URL", "postgres://x@127.0.0.1:1/x")]),
        Some(("test.toml", &instance)),
    )
    .unwrap();
    let mut engine_set = EngineSet::new(
        vec![hd.clone(), uhd.clone()],
        None,
        slots(&[
            ("radarr", "radarr", Some("radarr")),
            ("radarr-4k", "radarr", Some("radarr-4k")),
        ]),
    );
    engine_set.access = singularr::engines::access::access_book(&config, out.allowlist());
    let engines = Arc::new(engine_set);
    let journal = Journal::new();
    // The second Radarr's profiles stand for the same lanes.
    let text = BUILTIN
        .replacen(
            "arr_profiles = [\"radarr:HD-1080p\"]",
            "arr_profiles = [\"radarr:HD-1080p\", \"radarr-4k:HD-1080p\"]",
            1,
        )
        .replacen(
            "arr_profiles = [\"radarr:UHD-4K\"]",
            "arr_profiles = [\"radarr:UHD-4K\", \"radarr-4k:UHD-4K\"]",
            1,
        );
    assert_ne!(text, BUILTIN);
    let policy = Arc::new(ActivePolicy::from_text(&text, PolicySource::Builtin).unwrap());
    let deps = deps(&t.pool, &journal, engines, &policy);
    titles_pass(&deps, &hd, true).await.unwrap();
    let (_, report) = titles_pass(&deps, &uhd, true).await.unwrap();
    assert_eq!((report.titles_added, report.copies_added), (2, 2));

    // Three titles in all: the two of the second Radarr are titles the first one holds.
    let all = catalog::titles(&t.pool, &lanes(), &TitleQuery::default())
        .await
        .unwrap();
    assert_eq!(all.total, 3);
    let both = catalog::titles(
        &t.pool,
        &lanes(),
        &TitleQuery {
            q: Some("cloverfield".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(both.items[0].libraries, vec!["radarr", "radarr-4k"]);
    assert_eq!(both.items[0].copies, 2);
    let detail = catalog::title(&t.pool, &lanes(), both.items[0].id)
        .await
        .unwrap();
    assert_eq!(detail.engines.len(), 2);
    let lanes: HashSet<Option<String>> = detail.copies.iter().map(|c| c.lane.clone()).collect();
    assert!(
        lanes.iter().all(|l| l.is_some()),
        "both copies have a lane: {lanes:?}"
    );
    let in_second = catalog::title_copies(
        &t.pool,
        both.items[0].id,
        &CopyQuery {
            library: Some("radarr-4k".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(in_second.total, 1);
    assert_eq!(in_second.items[0].engine, "radarr-4k");

    // Both managers have this title. The file selects the manager, its baseline and its offers.
    let caller = Caller::Owner {
        email: "owner@example.com".into(),
    };
    let ask = singularr::acquire::service::Asker {
        pool: &t.pool,
        engines: &deps.engines,
        config: &config,
        policy: &policy,
        caller: &caller,
        actor: "user:owner@example.com",
    };
    let title = both.items[0].id.to_string();
    let hd_copy = detail.copies.iter().find(|c| c.engine == "radarr").unwrap();
    let a = ask.target(&title, Some(hd_copy.id)).await.unwrap();
    let b = ask
        .target(&title, Some(in_second.items[0].id))
        .await
        .unwrap();
    for host in [RADARR, RADARR4K] {
        recorded.answer(
            Method::Get,
            &format!("{host}/api/v3/release"),
            200,
            &fixture("radarr_release.json"),
        );
    }
    let first = ask.releases(&a, None, None).await.unwrap();
    assert_eq!(first.held[0].copy_id, hd_copy.id);
    assert!(matches!(
        ask.grab(&b, GRAB_GUID, 17, false),
        Err(singularr::acquire::service::AcquireError::NotFound(_))
    ));
    let second = ask.releases(&b, None, None).await.unwrap();
    assert_eq!(second.held[0].copy_id, in_second.items[0].id);
    assert_eq!(second.manager.id, "radarr-4k");
    assert_eq!(
        ask.grab(&b, GRAB_GUID, 17, false).unwrap().act.integration,
        "radarr-4k"
    );
    let added = core_store::list_events(
        &t.pool,
        &EventQuery {
            kind: Some("title_added".into()),
            actor: Some("sync:radarr-4k".into()),
            ..Default::default()
        },
        Paging::new(None, None),
    )
    .await
    .unwrap()
    .0;
    assert!(added.iter().all(|e| e.body["new_to_catalog"] == false));
    assert_eq!(
        catalog::libraries(&t.pool)
            .await
            .unwrap()
            .iter()
            .map(|l| l.copies)
            .sum::<i64>(),
        4
    );
    t.drop_db().await;
}

#[tokio::test]
async fn sonarr_episode_files_are_read_per_show_and_an_upgrade_replaces_the_episode() {
    let Some(t) = TestDb::new("sonarr").await else {
        return;
    };
    let recorded = Recorded::new();
    record_sonarr(&recorded, &fixture("sonarr_episodefile.json"));
    let out = outbound(recorded.clone());
    let engine: Arc<dyn LibraryEngine> = Arc::new(Sonarr(arr(
        "sonarr",
        ArrKind::Sonarr,
        "sonarr",
        SONARR,
        &out,
    )));
    let engines = Arc::new(EngineSet::new(
        vec![engine.clone()],
        None,
        slots(&[("sonarr", "sonarr", Some("sonarr"))]),
    ));
    let journal = Journal::new();
    let policy = Arc::new(ActivePolicy::builtin());
    let deps = deps(&t.pool, &journal, engines, &policy);

    let (ok, report) = titles_pass(&deps, &engine, false).await.unwrap();
    assert_eq!((report.titles_added, report.copies_added), (2, 2));
    assert_eq!(ok.counts["shows_read"], 2);
    let shows = catalog::titles(
        &t.pool,
        &lanes(),
        &TitleQuery {
            kind: Some("show".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(shows.total, 2);
    let id = shows.items.iter().find(|s| s.title == "1883").unwrap().id;
    let detail = catalog::title(&t.pool, &lanes(), id).await.unwrap();
    assert_eq!(detail.seasons.len(), 1);
    assert_eq!(
        (detail.seasons[0].episode_count, detail.seasons[0].copies),
        (10, 2)
    );
    // The season's counts, over the engines and for the one engine that holds the show.
    assert_eq!(
        (
            detail.seasons[0].total_episode_count,
            detail.seasons[0].episode_file_count
        ),
        (10, 2)
    );
    let said = &detail.engines[0];
    assert_eq!(
        (
            said.episode_count,
            said.total_episode_count,
            said.file_count
        ),
        (Some(10), Some(10), 2)
    );
    assert_eq!(said.seasons.len(), 1);
    assert_eq!(
        (
            said.seasons[0].monitored,
            said.seasons[0].episode_file_count
        ),
        (true, 2)
    );
    // What the show is, stored from the same list call, on the title and in the list.
    assert_eq!(detail.about.network.as_deref(), Some("Paramount+"));
    assert_eq!(detail.about.genres, vec!["Drama", "Western"]);
    assert_eq!(
        (detail.about.rating, detail.about.imdb_rating),
        (Some(8.7), None)
    );
    assert!(detail.about.banner_url.is_some());
    assert_eq!(
        (
            detail.about.runtime_minutes,
            detail.about.certification.as_deref()
        ),
        (Some(60), Some("TV-MA"))
    );
    assert!(detail.about.overview.is_some() && detail.about.fanart_url.is_some());
    assert!(detail.about.first_aired.is_some() && detail.about.next_airing.is_none());
    let listed = shows.items.iter().find(|s| s.title == "1883").unwrap();
    assert_eq!(
        (
            listed.season_count,
            listed.episode_count,
            listed.episode_file_count
        ),
        (Some(1), Some(10), Some(2))
    );
    assert_eq!(listed.about, detail.about);
    let shoresy = shows.items.iter().find(|s| s.title == "Shoresy").unwrap();
    assert_eq!(
        shoresy.season_count,
        Some(1),
        "the specials are not a season"
    );
    assert_eq!(
        (shoresy.episode_count, shoresy.episode_file_count),
        (Some(6), Some(0))
    );
    assert!(shoresy.about.next_airing.is_some());
    let shoresy_detail = catalog::title(&t.pool, &lanes(), shoresy.id).await.unwrap();
    assert_eq!(
        shoresy_detail
            .seasons
            .iter()
            .map(|s| (s.season_number, s.total_episode_count))
            .collect::<Vec<_>>(),
        vec![(0, 1), (1, 6)]
    );
    // Movies only: this catalog holds none.
    let movies = catalog::titles(
        &t.pool,
        &lanes(),
        &TitleQuery {
            kind: Some("movie".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(movies.total, 0);
    assert_eq!(detail.copies[0].episode_numbers, vec![1]);
    assert_eq!(detail.copies[0].name_source, "library_name");
    assert_eq!(detail.copies[0].singularr.group.as_deref(), Some("Ghost"));
    assert_eq!(detail.copies[0].lane.as_deref(), Some("shows-hd"));
    let season_one = catalog::title_copies(
        &t.pool,
        id,
        &CopyQuery {
            season: Some(1),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(season_one.total, 2);
    assert_eq!(
        catalog::title_copies(
            &t.pool,
            id,
            &CopyQuery {
                season: Some(2),
                ..Default::default()
            }
        )
        .await
        .unwrap()
        .total,
        0
    );

    // An unchanged file count means the shows' files are not asked for again.
    let asked = recorded
        .urls_seen()
        .iter()
        .filter(|u| u.contains("/episodefile"))
        .count();
    titles_pass(&deps, &engine, false).await.unwrap();
    assert_eq!(
        recorded
            .urls_seen()
            .iter()
            .filter(|u| u.contains("/episodefile"))
            .count(),
        asked
    );

    // A full pass reads them again: episode 2 now has another file, from another group.
    let recorded2 = Recorded::new();
    record_sonarr(&recorded2, &fixture("sonarr_episodefile_upgraded.json"));
    let out2 = outbound(recorded2.clone());
    let engine2: Arc<dyn LibraryEngine> = Arc::new(Sonarr(arr(
        "sonarr",
        ArrKind::Sonarr,
        "sonarr",
        SONARR,
        &out2,
    )));
    let last = core_store::latest_event_id(&t.pool).await.unwrap();
    let (_, report) = titles_pass(&deps, &engine2, true).await.unwrap();
    assert_eq!(report.copies_replaced, 1);
    let after = core_store::events_after(&t.pool, last, 100).await.unwrap();
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].kind, "copy_replaced");
    assert_eq!(after[0].body["season"], 1);
    assert_eq!(after[0].body["episodes"], serde_json::json!([2]));
    assert_eq!(after[0].body["old"]["group"], "Ghost");
    assert_eq!(after[0].body["new"]["group"], "NTb");
    assert_eq!(after[0].body["new"]["quality"], "WEBDL-1080p");
    assert!(
        recorded
            .methods_seen()
            .iter()
            .chain(recorded2.methods_seen().iter())
            .all(|m| *m == Method::Get)
    );
    t.drop_db().await;
}

#[tokio::test]
async fn a_new_policy_scores_the_stored_copies_again() {
    let Some(t) = TestDb::new("rescore").await else {
        return;
    };
    let recorded = Recorded::new();
    record_radarr(
        &recorded,
        RADARR,
        &fixture("radarr_movie.json"),
        &fixture("radarr_moviefile.json"),
    );
    let out = outbound(recorded);
    let engine: Arc<dyn LibraryEngine> = Arc::new(Radarr::new(arr(
        "radarr",
        ArrKind::Radarr,
        "radarr",
        RADARR,
        &out,
    )));
    let engines = Arc::new(EngineSet::new(
        vec![engine.clone()],
        None,
        slots(&[("radarr", "radarr", Some("radarr"))]),
    ));
    let journal = Journal::new();
    let policy = Arc::new(ActivePolicy::builtin());
    let first = policy::store::activate(&t.pool, &journal, &policy)
        .await
        .unwrap();
    assert_eq!(
        first.as_ref().map(|e| e.kind.as_str()),
        Some("policy_loaded")
    );
    assert!(
        policy::store::activate(&t.pool, &journal, &policy)
            .await
            .unwrap()
            .is_none(),
        "the same policy again is no event"
    );
    let deps = deps(&t.pool, &journal, engines, &policy);
    titles_pass(&deps, &engine, true).await.unwrap();

    // The same stamp: nothing to do.
    let same = catalog_sync::reassess(&t.pool, &journal, deps.assess.clone(), None)
        .await
        .unwrap();
    assert_eq!(same.examined, 0);

    // Another build with the same rules: assessed again, nothing changes, no event.
    let rebuilt: Arc<dyn Assess> = Arc::new(Assessor::new(policy.clone(), "another-build"));
    let last = core_store::latest_event_id(&t.pool).await.unwrap();
    let r = catalog_sync::reassess(&t.pool, &journal, rebuilt, None)
        .await
        .unwrap();
    assert_eq!((r.examined, r.updated, r.score_changed), (2, 0, 0));
    assert_eq!(core_store::latest_event_id(&t.pool).await.unwrap(), last);

    // Asked for many times at once, one pass runs at a time and every file is assessed once.
    let again: Arc<dyn Assess> = Arc::new(Assessor::live(
        policy::PolicyCell::from_arc(policy.clone()),
        Arc::new(policy::ActiveEditions::shipped()),
        "a-third-build",
    ));
    let all = futures::future::join_all(
        (0..8).map(|_| catalog_sync::reassess(&t.pool, &journal, again.clone(), None)),
    )
    .await;
    let examined: Vec<usize> = all.into_iter().map(|r| r.unwrap().examined).collect();
    assert_eq!(examined.iter().sum::<usize>(), 2, "{examined:?}");

    // New rules: HEVC is worth more in movies-hd.
    let text = BUILTIN.replacen(
        "\"video.hevc\" = 100, \"audio.atmos\" = 50",
        "\"video.hevc\" = 400, \"audio.atmos\" = 50",
        1,
    );
    let next = Arc::new(ActivePolicy::from_text(&text, PolicySource::File("test".into())).unwrap());
    let loaded = policy::store::activate(&t.pool, &journal, &next)
        .await
        .unwrap()
        .expect("a new policy is an event");
    assert_eq!(loaded.body["previous_hash"], policy.hash.as_str());
    assert_eq!(policy::store::count_versions(&t.pool).await.unwrap(), 2);
    let assess: Arc<dyn Assess> = Arc::new(Assessor::new(next, "another-build"));
    let r = catalog_sync::reassess(&t.pool, &journal, assess, Some(loaded.id))
        .await
        .unwrap();
    assert_eq!((r.examined, r.updated, r.score_changed), (2, 1, 1));
    let changed = core_store::events_after(&t.pool, loaded.id, 10)
        .await
        .unwrap();
    assert_eq!(changed.len(), 1);
    assert_eq!(changed[0].kind, "score_changed");
    assert_eq!(changed[0].cause, Some(loaded.id));
    assert_eq!(changed[0].body["delta"], 300);
    assert_eq!(changed[0].body["traits"][0]["trait_id"], "video.hevc");
    assert_eq!(changed[0].body["traits"][0]["new_points"], 400);
    t.drop_db().await;
}

#[tokio::test]
async fn the_pages_read_totals_leads_seasons_and_the_new_filters() {
    use singularr::catalog::model::TitleKind;
    let Some(t) = TestDb::new("pages").await else {
        return;
    };
    let recorded = Recorded::new();
    record_radarr(
        &recorded,
        RADARR,
        &fixture("radarr_movie.json"),
        &fixture("radarr_moviefile.json"),
    );
    record_sonarr(&recorded, &fixture("sonarr_episodefile.json"));
    let out = outbound(recorded.clone());
    let radarr: Arc<dyn LibraryEngine> = Arc::new(Radarr::new(arr(
        "radarr",
        ArrKind::Radarr,
        "radarr",
        RADARR,
        &out,
    )));
    let sonarr: Arc<dyn LibraryEngine> = Arc::new(Sonarr(arr(
        "sonarr",
        ArrKind::Sonarr,
        "sonarr",
        SONARR,
        &out,
    )));
    let engines = Arc::new(EngineSet::new(
        vec![radarr.clone(), sonarr.clone()],
        None,
        slots(&[
            ("radarr", "radarr", Some("radarr")),
            ("sonarr", "sonarr", Some("sonarr")),
        ]),
    ));
    let journal = Journal::new();
    let policy = Arc::new(ActivePolicy::builtin());
    let deps = deps(&t.pool, &journal, engines, &policy);
    titles_pass(&deps, &radarr, true).await.unwrap();
    titles_pass(&deps, &sonarr, false).await.unwrap();

    // The heads of Movies and Shows.
    let movies = catalog::kind_totals(&t.pool, TitleKind::Movie)
        .await
        .unwrap();
    assert_eq!((movies.titles, movies.with_file), (3, 2));
    assert!(movies.size_bytes > 0);
    let shows = catalog::kind_totals(&t.pool, TitleKind::Show)
        .await
        .unwrap();
    assert_eq!((shows.titles, shows.episode_files), (2, 2));
    assert!(shows.episodes >= 10);

    let search = |q: TitleQuery| {
        let pool = t.pool.clone();
        async move { catalog::titles(&pool, &lanes(), &q).await.unwrap() }
    };
    let movie = |extra: TitleQuery| TitleQuery {
        kind: Some("movie".into()),
        ..extra
    };
    let show = |extra: TitleQuery| TitleQuery {
        kind: Some("show".into()),
        ..extra
    };

    // Each title in a list carries its lead copy.
    let all = search(movie(TitleQuery {
        sort: Some("title".into()),
        ..Default::default()
    }))
    .await;
    let lead_of = |name: &str| {
        all.items
            .iter()
            .find(|x| x.title == name)
            .unwrap()
            .lead
            .clone()
    };
    let cloverfield = lead_of("10 Cloverfield Lane").expect("a lead copy");
    assert_eq!(cloverfield.quality.as_deref(), Some("Bluray-1080p"));
    assert_eq!(cloverfield.group.as_deref(), Some("SM737"));
    assert_eq!(cloverfield.library, "radarr");
    assert_eq!(lead_of("A Movie Not Yet Held"), None);

    // The filters the pages add.
    let total =
        |page: singularr::core::model::Page<singularr::catalog::model::TitleSummary>| page.total;
    assert_eq!(
        total(
            search(movie(TitleQuery {
                quality: Some("bluray".into()),
                ..Default::default()
            }))
            .await
        ),
        1
    );
    assert_eq!(
        total(
            search(movie(TitleQuery {
                quality: Some("remux".into()),
                ..Default::default()
            }))
            .await
        ),
        0
    );
    let missing = search(movie(TitleQuery {
        missing: Some(true),
        ..Default::default()
    }))
    .await;
    assert_eq!(missing.total, 1);
    assert_eq!(missing.items[0].title, "A Movie Not Yet Held");
    assert_eq!(
        total(
            search(movie(TitleQuery {
                missing: Some(false),
                ..Default::default()
            }))
            .await
        ),
        2
    );
    assert_eq!(
        total(
            search(show(TitleQuery {
                missing: Some(true),
                ..Default::default()
            }))
            .await
        ),
        2,
        "1883 holds 2 of 10 episodes, Shoresy none"
    );
    let continuing = search(show(TitleQuery {
        status: Some("Continuing".into()),
        ..Default::default()
    }))
    .await;
    assert_eq!(continuing.total, 1);
    assert_eq!(continuing.items[0].title, "Shoresy");
    assert_eq!(
        total(
            search(show(TitleQuery {
                airing: Some(true),
                ..Default::default()
            }))
            .await
        ),
        1
    );
    let next = search(show(TitleQuery {
        sort: Some("next".into()),
        ..Default::default()
    }))
    .await;
    assert_eq!(next.items[0].title, "Shoresy", "the soonest airing first");
    assert!(
        catalog::titles(
            &t.pool,
            &lanes(),
            &TitleQuery {
                sort: Some("loudness".into()),
                ..Default::default()
            }
        )
        .await
        .is_err()
    );

    // A show's files per season, and its episode names.
    let id_1883 = next.items.iter().find(|x| x.title == "1883").unwrap().id;
    let seasons = catalog::season_files(&t.pool, id_1883).await.unwrap();
    assert_eq!(seasons.len(), 1);
    assert_eq!(seasons[0].season_number, 1);
    assert_eq!(seasons[0].qualities[0].name, "Bluray-1080p");
    assert_eq!(seasons[0].qualities[0].count, 2);
    assert_eq!(seasons[0].groups[0].count, 2);
    assert!(seasons[0].size_bytes > 0);
    let names = catalog::episode_names(&t.pool, id_1883, Some(1))
        .await
        .unwrap();
    assert_eq!(names.len(), 2);
    assert_eq!(names[1].name.as_deref(), Some("Behind Us a Cliff"));

    // The counts of the Rules page, and the kind behind an old address.
    let per_lane = catalog::lane_copy_counts(&t.pool).await.unwrap();
    let held = |lane: &str| per_lane.iter().find(|(l, _)| l == lane).map(|(_, n)| *n);
    assert_eq!(held("movies-hd"), Some(1));
    assert_eq!(held("shows-hd"), Some(2));
    let guarded = catalog::protection_title_counts(&t.pool).await.unwrap();
    assert!(!guarded.is_empty(), "Azkaban's copy is protected");
    assert!(guarded.iter().all(|(_, n)| *n == 1));
    assert_eq!(catalog::title_kind(&t.pool, id_1883).await.unwrap(), "show");
    assert!(catalog::title_kind(&t.pool, 424_242).await.is_err());
    t.drop_db().await;
}

// Editions ---------------------------------------------------------------------------------------

#[tokio::test]
async fn mounted_movie_editions_are_warmed_cached_and_filterable() {
    use singularr::catalog::edition_tags;
    use singularr::core::media::FFMPEG;
    if !std::path::Path::new(FFMPEG).is_file() {
        assert_ne!(
            std::env::var("SINGULARR_TEST_MEDIA").as_deref(),
            Ok("required")
        );
        return;
    }
    let Some(t) = TestDb::new("edition_tags").await else {
        return;
    };
    recorded_catalog(&t.pool, &Journal::new(), &Recorded::new()).await;
    let title = title_with_tmdb(&t.pool, 333_371).await;
    let root = Folder::new("editions");
    let dir = root.0.join("film");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("10 Cloverfield Lane (2016).mkv");
    sqlx::query("UPDATE title_engines SET path=$1 WHERE title_id=$2")
        .bind(dir.to_str().unwrap())
        .bind(title)
        .execute(&t.pool)
        .await
        .unwrap();
    let active = Arc::new(ActivePolicy::builtin());
    let assessor: Arc<dyn Assess> =
        Arc::new(Assessor::new(active.clone(), env!("SINGULARR_BUILD_ID")));
    let roots = vec![root.root()];
    for (tag, label, family) in [
        (
            "10 Cloverfield Lane: 40th Anniversary",
            "40th Anniversary",
            "anniversary",
        ),
        (
            "10.Cloverfield.Lane.2016.UNRATED.EXTENDED.1080p",
            "Unrated Extended",
            "unrated",
        ),
    ] {
        let output = std::process::Command::new(FFMPEG)
            .args([
                "-nostdin",
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "color=size=32x32:rate=1",
                "-frames:v",
                "1",
                "-c:v",
                "ffv1",
                "-metadata",
                &format!("title={tag}"),
            ])
            .arg(&path)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let bytes = i64::try_from(path.metadata().unwrap().len()).unwrap();
        sqlx::query("UPDATE copies SET relative_path=$1,size_bytes=$2,scene_name='10.Cloverfield.Lane.2016.1080p',arr_edition=NULL WHERE title_id=$3")
            .bind(path.file_name().unwrap().to_str().unwrap()).bind(bytes).bind(title).execute(&t.pool).await.unwrap();
        if family == "anniversary" {
            edition_tags::warm(&t.pool, &roots, &assessor, &Default::default())
                .await
                .unwrap();
        } else {
            edition_tags::refresh(&t.pool, title, &roots, &active, "")
                .await
                .unwrap();
        }
        let editions = catalog::title_editions(&t.pool, title).await.unwrap();
        let cut = editions.iter().find(|e| !e.held.is_empty()).unwrap();
        assert_eq!(cut.label, label);
        assert_eq!(cut.held.len(), 1);
        for filter in [label, family] {
            let query = TitleQuery {
                edition: Some(filter.into()),
                ..Default::default()
            };
            assert!(
                catalog::titles(&t.pool, &lanes(), &query)
                    .await
                    .unwrap()
                    .items
                    .iter()
                    .any(|r| r.id == title),
                "{filter}"
            );
        }
        let cached = || {
            sqlx::query_as::<_, (Option<String>, chrono::DateTime<chrono::Utc>)>(
                "SELECT edition_tag,updated_at FROM copies WHERE title_id=$1",
            )
            .bind(title)
            .fetch_one(&t.pool)
        };
        let before = cached().await.unwrap();
        assert_eq!(before.0.as_deref(), Some(tag));
        edition_tags::refresh(&t.pool, title, &roots, &active, "")
            .await
            .unwrap();
        assert_eq!(cached().await.unwrap(), before);
    }
    t.drop_db().await;
}

#[tokio::test]
async fn editions_come_from_the_record_the_name_and_the_folders() {
    let Some(t) = TestDb::new("editions").await else {
        return;
    };
    let journal = Journal::new();
    let recorded = Recorded::new();
    recorded_catalog(&t.pool, &journal, &recorded).await;
    let cloverfield = title_with_tmdb(&t.pool, 333_371).await;
    let potter = title_with_tmdb(&t.pool, 673).await;

    // Each copy belongs to one edition; a movie lists the editions it holds.
    let editions = catalog::title_editions(&t.pool, potter).await.unwrap();
    assert_eq!(editions.len(), 1);
    let om = &editions[0];
    assert_eq!(
        (om.key.as_str(), om.label.as_str(), om.wanted, om.is_default),
        ("open-matte", "Open Matte", true, true)
    );
    assert_eq!(om.held.len(), 1);
    assert!(om.held[0].tracked && om.held[0].copy_id.is_some());
    assert_eq!(om.held[0].library, "radarr");
    assert_eq!(om.held[0].resolution.as_deref(), Some("2160p"));
    assert_eq!(om.held[0].plays_as.as_deref(), Some("Open Matte"));
    let detail = catalog::title(&t.pool, &lanes(), potter).await.unwrap();
    assert_eq!(detail.editions, editions);
    assert_eq!(detail.copies[0].edition.key, "open-matte");
    assert!(detail.copies[0].edition.marked);
    let plain = catalog::title_editions(&t.pool, cloverfield).await.unwrap();
    assert_eq!(
        plain
            .iter()
            .map(|e| (e.key.as_str(), e.is_default))
            .collect::<Vec<_>>(),
        vec![("theatrical", true)]
    );
    assert_eq!(plain[0].held[0].plays_as, None);
    // A show has no editions yet.
    let shoresy = title_with_tvdb(&t.pool, 414_443).await;
    assert!(
        catalog::title_editions(&t.pool, shoresy)
            .await
            .unwrap()
            .is_empty()
    );

    // The edition filter takes a key, a label or an alias.
    let by = |edition: &str| TitleQuery {
        edition: Some(edition.to_string()),
        ..TitleQuery::default()
    };
    for text in ["Open Matte", "open-matte", "OM"] {
        let page = catalog::titles(&t.pool, &lanes(), &by(text)).await.unwrap();
        assert_eq!(
            page.items.iter().map(|x| x.id).collect::<Vec<_>>(),
            vec![potter],
            "{text}"
        );
    }
    let page = catalog::titles(&t.pool, &lanes(), &by("theatrical"))
        .await
        .unwrap();
    assert!(page.items.iter().any(|x| x.id == cloverfield));
    assert!(page.items.iter().all(|x| x.id != potter));

    // The folder scan lists what Radarr does not track. The movie folders are made under a
    // temporary root, and the stored paths point there.
    let root = Folder::new("movies");
    let relative: String =
        sqlx::query_scalar("SELECT relative_path FROM copies WHERE title_id = $1")
            .bind(cloverfield)
            .fetch_one(&t.pool)
            .await
            .unwrap();
    let folder = "10 Cloverfield Lane (2016) {tmdb-333371}";
    root.file(&format!("{folder}/{relative}"), 10);
    let dc = "10 Cloverfield Lane (2016) {imdb-tt1179933} {edition-Director's Cut} [Bluray-2160p][DV HDR10][EAC3 5.1][x265]-GRP.mkv";
    root.file(&format!("{folder}/{dc}"), 20);
    root.file(
        &format!("{folder}/10 Cloverfield Lane (2016)-trailer.mkv"),
        5,
    );
    root.file(&format!("{folder}/10 Cloverfield Lane (2016).en.srt"), 5);
    sqlx::query("UPDATE title_engines SET path = replace(path, '/media/movies', $1)")
        .bind(root.root())
        .execute(&t.pool)
        .await
        .unwrap();
    let roots = vec![root.root()];
    let list = singularr_core::EditionList::shipped();
    let before = core_store::latest_event_id(&t.pool).await.unwrap();
    let report = singularr::catalog::scan::scan(&t.pool, &journal, list, &roots)
        .await
        .unwrap();
    assert_eq!(
        (
            report.untracked,
            report.found,
            report.gone,
            report.unreadable
        ),
        (1, 1, 0, 0)
    );
    // Prisoner of Azkaban's folder is missing under this root: an empty folder, nothing found.
    assert_eq!(report.folders, 3);
    let after = kinds(&t.pool, before).await;
    assert_eq!(after, vec!["untracked_file_found".to_string()]);
    let both = catalog::title_editions(&t.pool, cloverfield).await.unwrap();
    assert_eq!(
        both.iter()
            .map(|e| (e.key.as_str(), e.is_default, e.wanted))
            .collect::<Vec<_>>(),
        vec![("directors-cut", false, true), ("theatrical", true, true)]
    );
    let untracked = &both[0].held[0];
    assert!(!untracked.tracked && untracked.copy_id.is_none());
    assert_eq!(untracked.file_name, dc);
    assert_eq!(untracked.resolution.as_deref(), Some("2160p"));
    assert_eq!(untracked.plays_as.as_deref(), Some("Director's Cut"));
    let page = catalog::titles(&t.pool, &lanes(), &by("Director's Cut"))
        .await
        .unwrap();
    assert_eq!(
        page.items.iter().map(|x| x.id).collect::<Vec<_>>(),
        vec![cloverfield]
    );
    let status = catalog::folder_scan_status(&t.pool).await.unwrap().unwrap();
    assert!(status.ok);
    assert_eq!(status.counts["untracked"], 1);

    // A second scan of the same folders changes nothing.
    let again = singularr::catalog::scan::scan(&t.pool, &journal, list, &roots)
        .await
        .unwrap();
    assert_eq!((again.found, again.gone), (0, 0));

    // A root that cannot be read leaves its rows as they are.
    let moved = format!("{}-away", root.root());
    std::fs::rename(root.root(), &moved).unwrap();
    let down = singularr::catalog::scan::scan(&t.pool, &journal, list, &roots)
        .await
        .unwrap();
    assert_eq!(down.roots_down, roots);
    assert_eq!(down.gone, 0);
    assert_eq!(
        catalog::title_editions(&t.pool, cloverfield)
            .await
            .unwrap()
            .len(),
        2
    );
    assert!(
        !catalog::folder_scan_status(&t.pool)
            .await
            .unwrap()
            .unwrap()
            .ok
    );

    // So does a root that is there and lists nothing: a mount point without its volume.
    std::fs::create_dir(root.root()).unwrap();
    let empty = singularr::catalog::scan::scan(&t.pool, &journal, list, &roots)
        .await
        .unwrap();
    assert_eq!(empty.roots_down, roots);
    assert_eq!(empty.gone, 0);
    std::fs::remove_dir(root.root()).unwrap();
    std::fs::rename(&moved, root.root()).unwrap();

    // A folder that cannot be read keeps its rows as well. Here a file stands in its place.
    let in_place = root.0.join(folder);
    let aside = format!("{}-aside", root.root());
    std::fs::rename(&in_place, &aside).unwrap();
    std::fs::write(&in_place, b"x").unwrap();
    let unread = singularr::catalog::scan::scan(&t.pool, &journal, list, &roots)
        .await
        .unwrap();
    assert_eq!((unread.unreadable, unread.gone), (1, 0));
    assert_eq!(
        catalog::title_editions(&t.pool, cloverfield)
            .await
            .unwrap()
            .len(),
        2
    );
    std::fs::remove_file(&in_place).unwrap();
    std::fs::rename(&aside, &in_place).unwrap();

    // The file leaves the folder: it is gone from the list, and so is its edition.
    std::fs::remove_file(root.0.join(folder).join(dc)).unwrap();
    let gone = singularr::catalog::scan::scan(&t.pool, &journal, list, &roots)
        .await
        .unwrap();
    assert_eq!((gone.found, gone.gone), (0, 1));
    let left = catalog::title_editions(&t.pool, cloverfield).await.unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].key, "theatrical");
    // Nothing in the folders was written.
    assert!(root.0.join(folder).join(&relative).exists());

    // The route answers the same list, and 404 for a title that does not exist.
    let app = routes::router(state(&t.pool, journal.clone()));
    let key = auth::create_key(
        &t.pool,
        &journal,
        &Caller::Owner {
            email: "o@example.com".into(),
        },
        &NewApiKey {
            name: "editions".into(),
            grants: Vec::new(),
        },
        &[],
    )
    .await
    .unwrap();
    let bearer = format!("Bearer {}", key.secret);
    let headers = [("authorization", bearer.as_str())];
    let (status, _, body) = call(
        &app,
        "GET",
        &format!("/api/v1/titles/{potter}/editions"),
        &headers,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], 1);
    assert_eq!(body["items"][0]["key"], "open-matte");
    assert_eq!(body["items"][0]["held"][0]["plays_as"], "Open Matte");
    let (status, _, _) = call(
        &app,
        "GET",
        "/api/v1/titles/424242/editions",
        &headers,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    t.drop_db().await;
}

#[tokio::test]
async fn a_lost_plex_lease_cannot_write_inventory_through_reconnected_workers() {
    use singularr::lifecycle::plex_runtime::Lease;
    let Some(t) = TestDb::new("plex_runtime_fence").await else {
        return;
    };
    let admin = std::env::var("SINGULARR_TEST_DATABASE_URL").unwrap();
    let url = format!("{}/{}", admin.rsplit_once('/').unwrap().0, t.name);
    let deployment = |endpoint: &'static str, token: &'static str| {
        Config::from(&BTreeMap::from([
            ("DATABASE_URL", url.as_str()),
            ("PLEX_URL", endpoint),
            ("PLEX_TOKEN", token),
        ]))
        .unwrap()
    };
    let first = deployment("http://plex-one.example.test:32400", "test-token-one");
    let second = deployment("http://plex-two.example.test:32400", "test-token-two");
    let mut lease = Lease::acquire(&first, 0).await.unwrap();
    // This is the sole advisory-lock session in the database created just for this test.
    let coordinator: i32 = sqlx::query_scalar(
        "SELECT pid FROM pg_locks WHERE database = (SELECT oid FROM pg_database WHERE datname=current_database())
         AND locktype='advisory' AND mode='ShareLock' AND granted",
    ).fetch_one(&t.pool).await.unwrap();
    let sibling = Lease::acquire(&first, 0).await.unwrap();
    let incompatible = deployment("http://plex-one.example.test:32400", "different-token");
    let mismatch = tokio::time::timeout(Duration::from_secs(3), Lease::acquire(&incompatible, 0))
        .await
        .unwrap();
    assert!(
        mismatch.is_err(),
        "two replicas with different pinned tokens cannot share one authority"
    );
    let workers = lease.authority.pool(&url, 2).await.unwrap();
    let authority = lease.authority;
    let recorded = Recorded::new();
    recorded.answer(
        Method::Get,
        "/status/sessions",
        200,
        &fixture("plex_sessions.json"),
    );
    let send = Outbound::with_transport(
        singularr::engines::service::allowlist(&first).unwrap(),
        recorded.clone(),
    );
    let send = authority.guard_outbound(send, "plex", &first).unwrap();
    let state = state_over(
        &t.pool,
        Journal::new(),
        &[
            ("PLEX_URL", "http://plex-one.example.test:32400"),
            ("PLEX_TOKEN", "test-token-one"),
        ],
        &send,
    );
    let app = routes::router_with_plex_authority(state, Some(("plex".into(), authority)));
    let session = [("x-auth-request-email", "owner@example.com")];
    let (status, _, body) = call(&app, "GET", "/api/v1/server/sessions", &session, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["sessions"][0]["decision"], "transcode");
    assert_eq!(recorded.methods_seen(), vec![Method::Get]);
    let mut tx = workers.begin().await.unwrap();
    sqlx::query("INSERT INTO plays (server, kind, title, started_at) VALUES ('plex','movie','First server',now())").execute(&mut *tx).await.unwrap();
    // Losing the coordinator session can happen independently of a worker that is finishing
    // a database transaction. A new process cannot take over its integration before it drains.
    let terminated: bool = sqlx::query_scalar(
        "SELECT pg_terminate_backend(pid, 5000) FROM pg_stat_activity
         WHERE datname=current_database() AND pid=$1 AND pid <> pg_backend_pid()",
    )
    .bind(coordinator)
    .fetch_one(&t.pool)
    .await
    .unwrap();
    assert!(terminated);
    // A human owner can pass authentication without a DB checkout. The live view still
    // refuses the old adapter as soon as its own coordinator disappears, before a tick.
    let (status, _, _) = call(&app, "GET", "/api/v1/server/sessions", &session, None).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let (status, _, _) = call(&app, "GET", "/api/v1/server/sessions", &[], None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _, _) = call(
        &app,
        "GET",
        "/api/v1/integrations/plex/connection",
        &session,
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "the owner can still repair the connection"
    );
    let stale = send
        .send(singularr::core::outbound::OutRequest::get(
            "http://plex-one.example.test:32400/status/sessions",
        ))
        .await;
    assert!(matches!(
        stale,
        Err(singularr::core::outbound::OutboundError::AuthorityUnavailable)
    ));
    assert_eq!(
        recorded.methods_seen(),
        vec![Method::Get],
        "a background attempt was also refused before reaching the transport"
    );
    assert!(
        !lease.alive().await,
        "the supervisor can detect the lost session"
    );
    drop(lease);
    assert!(!authority.ready(&t.pool).await);
    let blocked = tokio::time::timeout(Duration::from_secs(3), Lease::acquire(&second, 0))
        .await
        .unwrap();
    assert!(blocked.is_err());
    tx.commit().await.unwrap();
    drop(sibling);
    // A new borrow rejects both the idle physical worker and any freshly opened replacement.
    let stale = tokio::time::timeout(
        Duration::from_millis(300),
        sqlx::query(
            "INSERT INTO libraries (id,name) VALUES ('stale-server-section','Stale section')",
        )
        .execute(&workers),
    )
    .await;
    assert!(!matches!(stale, Ok(Ok(_))));
    workers.close().await;
    // A dropped connection ends its server session a moment later, and a session's advisory lock
    // lasts until then: until the sibling's session is gone, a replica of another configuration
    // is refused at once. Wait for the server to release every lock of the closed sessions.
    let mut released = false;
    for _ in 0..200 {
        let held: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' AND granted
               AND database = (SELECT oid FROM pg_database WHERE datname = current_database())",
        )
        .fetch_one(&t.pool)
        .await
        .unwrap();
        if held == 0 {
            released = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(released, "the closed sessions' advisory locks are released");
    let next = Lease::acquire(&second, 0).await.unwrap();
    assert!(next.authority.ready(&t.pool).await);
    sqlx::query("UPDATE plex_connection SET revision = revision + 1 WHERE singleton")
        .execute(&t.pool)
        .await
        .unwrap();
    assert!(
        !next.authority.ready(&t.pool).await,
        "a newer committed revision immediately retires dispatch on this replica"
    );
    let stale_rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM libraries WHERE id='stale-server-section'")
            .fetch_one(&t.pool)
            .await
            .unwrap();
    assert_eq!(stale_rows, 0);
    let archive: String = sqlx::query_scalar("SELECT server FROM plays WHERE title='First server'")
        .fetch_one(&t.pool)
        .await
        .unwrap();
    assert_eq!(
        archive, "plex",
        "a new address is not another server: the play stays with its server"
    );
    drop(next);
    drop(app);
    drop(send);
    t.drop_db().await;
}

// Save through a separate connection without refreshing the worker's cache.
async fn save_preview_value(pool: &sqlx::PgPool, key: &str, value: serde_json::Value) {
    sqlx::query(
        "INSERT INTO settings(scope,key,value,saved_by) VALUES ('instance',$1,$2,'owner')
        ON CONFLICT(scope,key) DO UPDATE SET value=excluded.value",
    )
    .bind(key)
    .bind(value)
    .execute(pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn movie_previews_only_travel_with_new_and_replaced_files_after_the_first_scan() {
    use serde_json::json;
    use singularr::catalog::movie_imports;
    use singularr::engines::FormatBook;
    let Some(t) = TestDb::new("import_previews").await else {
        return;
    };
    let recorded = Recorded::new();
    let mut movies: serde_json::Value =
        serde_json::from_str(&fixture("radarr_movie.json")).unwrap();
    movies[0]["runtime"] = json!(100);
    movies[0]["movieFile"]["mediaInfo"] = json!({"runTime":"00:40:00"});
    movies[0]["movieFile"]["releaseGroup"] = json!("North");
    record_radarr(
        &recorded,
        RADARR,
        &movies.to_string(),
        &fixture("radarr_moviefile.json"),
    );
    let out = outbound(recorded.clone());
    let engine: Arc<dyn LibraryEngine> = Arc::new(Radarr::new(arr(
        "radarr",
        ArrKind::Radarr,
        "radarr",
        RADARR,
        &out,
    )));
    let engines = Arc::new(EngineSet::new(
        vec![engine.clone()],
        None,
        slots(&[("radarr", "radarr", Some("radarr"))]),
    ));
    let journal = Journal::new();
    let policy = Arc::new(ActivePolicy::builtin());
    let deps = deps(&t.pool, &journal, engines, &policy);
    assert!(movie_imports::configured(&deps.settings).is_none());
    save_preview_value(&t.pool, movie_imports::RUNTIME, json!(true)).await;
    save_preview_value(
        &t.pool,
        movie_imports::GROUPS,
        json!([{"group":"North","tag":"north"}]),
    )
    .await;
    let (_, report, _) = lifecycle_sync::titles_pass_since(
        &deps,
        &engine,
        false,
        &FormatBook::default(),
        Some(chrono::Utc::now()),
    )
    .await
    .unwrap();
    assert_eq!(report.copies_added, 2);
    let events = core_store::events_after(&t.pool, 0, 100).await.unwrap();
    let preview = events
        .iter()
        .find(|e| e.kind == "copy_added" && e.body["movieImport"]["runtime"]["movieMinutes"] == 100)
        .unwrap();
    let body = &preview.body["movieImport"];
    assert_eq!(body["mode"], "shadow");
    assert_eq!(body["runtime"]["outcome"], "shortReported");
    assert_eq!(body["tags"]["add"], json!(["north"]));
    assert!(body.get("folder").is_none());
    assert!(
        events
            .iter()
            .filter(|e| e.kind != "copy_added")
            .all(|e| e.body.get("movieImport").is_none())
    );
    let last = core_store::latest_event_id(&t.pool).await.unwrap();
    let (_, report, _) = lifecycle_sync::titles_pass_since(
        &deps,
        &engine,
        false,
        &FormatBook::default(),
        Some(chrono::Utc::now()),
    )
    .await
    .unwrap();
    assert!(!report.changed());
    assert_eq!(core_store::latest_event_id(&t.pool).await.unwrap(), last);
    // A peer removes the tag mapping and replaces the length check with a
    // folder mapping. Do not reload this worker by hand between passes.
    sqlx::query("DELETE FROM settings WHERE scope='instance' AND key=ANY($1)")
        .bind(&[movie_imports::RUNTIME, movie_imports::GROUPS][..])
        .execute(&t.pool)
        .await
        .unwrap();
    save_preview_value(
        &t.pool,
        movie_imports::PROFILES,
        json!([{"profile":"HD","root":"/films"}]),
    )
    .await;
    let upgraded = Recorded::new();
    record_radarr(
        &upgraded,
        RADARR,
        &fixture("radarr_movie_upgraded.json"),
        &fixture("radarr_moviefile_upgraded.json"),
    );
    let out = outbound(upgraded.clone());
    let next: Arc<dyn LibraryEngine> = Arc::new(Radarr::new(arr(
        "radarr",
        ArrKind::Radarr,
        "radarr",
        RADARR,
        &out,
    )));
    let (_, report, _) = lifecycle_sync::titles_pass_since(
        &deps,
        &next,
        false,
        &FormatBook::default(),
        Some(chrono::Utc::now()),
    )
    .await
    .unwrap();
    assert_eq!(report.copies_replaced, 1);
    let events = core_store::events_after(&t.pool, last, 100).await.unwrap();
    let replacement = events.iter().find(|e| e.kind == "copy_replaced").unwrap();
    assert_eq!(replacement.body["movieImport"]["mode"], "shadow");
    assert!(replacement.body["movieImport"].get("folder").is_some());
    assert!(replacement.body["movieImport"].get("runtime").is_none());
    assert!(replacement.body["movieImport"].get("tags").is_none());
    let after = core_store::latest_event_id(&t.pool).await.unwrap();
    sqlx::query("DELETE FROM settings WHERE scope='instance' AND key=$1")
        .bind(movie_imports::PROFILES)
        .execute(&t.pool)
        .await
        .unwrap();
    let (_, back, _) = lifecycle_sync::titles_pass_since(
        &deps,
        &engine,
        false,
        &FormatBook::default(),
        Some(chrono::Utc::now()),
    )
    .await
    .unwrap();
    assert_eq!(back.copies_replaced, 1);
    let cleared = core_store::events_after(&t.pool, after, 100).await.unwrap();
    assert!(cleared.iter().any(|e| e.kind == "copy_replaced"));
    assert!(cleared.iter().all(|e| e.body.get("movieImport").is_none()));
    assert!(
        events
            .iter()
            .filter(|e| e.kind != "copy_replaced")
            .all(|e| e.body.get("movieImport").is_none())
    );
    for calls in [recorded, upgraded] {
        let methods = calls.methods_seen();
        assert!(!methods.is_empty());
        assert!(methods.iter().all(|method| *method == Method::Get));
    }
    t.drop_db().await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn measured_import_length_requires_the_recorded_copy_and_the_owner() {
    use super::native_import::{template, video};
    use serde_json::json;
    use singularr::catalog::movie_imports;
    use singularr::engines::FormatBook;
    if template().is_none() {
        return;
    }
    let Some(t) = TestDb::new("measured_import").await else {
        return;
    };
    let root = Folder::new("duration");
    let path = root.0.join("Film/Selected.mkv");
    video(&path);
    let mut movies: serde_json::Value =
        serde_json::from_str(&fixture("radarr_movie.json")).unwrap();
    movies[0]["path"] = json!(path.parent().unwrap());
    movies[0]["runtime"] = json!(100);
    movies[0]["movieFile"]["mediaInfo"] = json!({"runTime":"00:40:00"});
    movies[0]["movieFile"]["relativePath"] = json!("Selected.mkv");
    movies[0]["movieFile"]["size"] = json!(path.metadata().unwrap().len());
    let recorded = Recorded::new();
    record_radarr(
        &recorded,
        RADARR,
        &movies.to_string(),
        &fixture("radarr_moviefile.json"),
    );
    let out = outbound(recorded.clone());
    let engine: Arc<dyn LibraryEngine> = Arc::new(Radarr::new(arr(
        "radarr",
        ArrKind::Radarr,
        "radarr",
        RADARR,
        &out,
    )));
    let engines = Arc::new(EngineSet::new(
        vec![engine.clone()],
        None,
        slots(&[("radarr", "radarr", Some("radarr"))]),
    ));
    let journal = Journal::new();
    let deps = deps(
        &t.pool,
        &journal,
        engines,
        &Arc::new(ActivePolicy::builtin()),
    );
    save_preview_value(&t.pool, movie_imports::RUNTIME, json!(true)).await;
    lifecycle_sync::titles_pass_since(
        &deps,
        &engine,
        false,
        &FormatBook::default(),
        Some(chrono::Utc::now()),
    )
    .await
    .unwrap();
    let events = core_store::events_after(&t.pool, 0, 100).await.unwrap();
    let preview = events
        .iter()
        .find(|e| e.kind == "copy_added" && e.body["movieImport"]["runtime"]["movieMinutes"] == 100)
        .unwrap();
    assert_eq!(preview.body["relative_path"], "Selected.mkv");
    assert_eq!(
        preview.body["movieImport"]["runtime"]["reportedMs"],
        2_400_000
    );
    let st = state_with(&t.pool, journal, &[("SINGULARR_MOVIE_ROOTS", &root.root())]);
    let (key, _) = granted(&st, "Read", vec![Grant::only(Area::Library, &[])]).await;
    let app = routes::router(st);
    let owner = [("x-auth-request-email", "owner@example.com")];
    let uri = format!("/api/v1/journal/{}/movie-duration", preview.id);
    let read = || call(&app, "GET", &uri, &owner, None);
    let last = core_store::latest_event_id(&t.pool).await.unwrap();
    let (status, _, answer) = read().await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer, json!({"measuredMs":1000}));
    assert_eq!(
        call(&app, "GET", &uri, &[("authorization", key.as_str())], None)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(
            &app,
            "GET",
            "/api/v1/journal/-1/movie-duration",
            &owner,
            None
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    let moved = path.with_extension("saved");
    std::fs::rename(&path, &moved).unwrap();
    assert_eq!(read().await.0, StatusCode::NOT_FOUND);
    std::os::unix::fs::symlink(&moved, &path).unwrap();
    assert_eq!(read().await.0, StatusCode::NOT_FOUND);
    std::fs::remove_file(&path).unwrap();
    std::fs::rename(&moved, &path).unwrap();
    let copy = preview.body["copy_id"].as_i64().unwrap();
    let initial: String = sqlx::query_scalar("SELECT facts_hash FROM copies WHERE id=$1")
        .bind(copy)
        .fetch_one(&t.pool)
        .await
        .unwrap();
    // Tags and profile context can change the assessment without a new file.
    sqlx::query("UPDATE copies SET facts_hash=repeat('f',64) WHERE id=$1")
        .bind(copy)
        .execute(&t.pool)
        .await
        .unwrap();
    let refreshed = read().await.0;
    sqlx::query("UPDATE copies SET facts_hash=$2 WHERE id=$1")
        .bind(copy)
        .bind(initial)
        .execute(&t.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO libraries (id, name) VALUES ('other-video', 'Second shelf')")
        .execute(&t.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE title_engines SET library_id='other-video' WHERE title_id=(SELECT title_id FROM copies WHERE id=$1)")
        .bind(copy).execute(&t.pool).await.unwrap();
    let reassigned = read().await.0;
    sqlx::query("UPDATE title_engines SET library_id=(SELECT library_id FROM copies WHERE id=$1) WHERE title_id=(SELECT title_id FROM copies WHERE id=$1)")
        .bind(copy).execute(&t.pool).await.unwrap();
    sqlx::query("UPDATE copies SET size_bytes=size_bytes+1 WHERE id=$1")
        .bind(copy)
        .execute(&t.pool)
        .await
        .unwrap();
    assert_eq!(read().await.0, StatusCode::NOT_FOUND);
    sqlx::query("UPDATE copies SET size_bytes=size_bytes-1 WHERE id=$1")
        .bind(copy)
        .execute(&t.pool)
        .await
        .unwrap();
    assert_eq!(read().await.0, StatusCode::OK);
    video(&root.0.join("Other/Selected.mkv"));
    sqlx::query(
        "UPDATE title_engines SET path=$1 WHERE title_id=(SELECT title_id FROM copies WHERE id=$2)",
    )
    .bind(root.0.join("Other").to_str().unwrap())
    .bind(copy)
    .execute(&t.pool)
    .await
    .unwrap();
    assert_eq!(read().await.0, StatusCode::NOT_FOUND);
    assert_eq!(core_store::latest_event_id(&t.pool).await.unwrap(), last);
    assert!(recorded.methods_seen().iter().all(|m| *m == Method::Get));

    // A new sync can replace the file in the same catalog slot. Only the new
    // preview may measure it.
    let next_file = root.0.join("Film/Updated.mkv");
    // A long audio track must not extend a one-second picture.
    assert!(
        std::process::Command::new(singularr_platform::media::FFMPEG)
            .args(["-v", "error", "-nostdin", "-i"])
            .arg(template().unwrap())
            .args([
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=1000:sample_rate=48000:duration=40",
                "-map",
                "0:v",
                "-map",
                "1:a",
                "-c:v",
                "copy",
                "-c:a",
                "flac"
            ])
            .arg(&next_file)
            .status()
            .unwrap()
            .success()
    );
    let mut updated: serde_json::Value =
        serde_json::from_str(&fixture("radarr_movie_upgraded.json")).unwrap();
    updated[0]["path"] = movies[0]["path"].clone();
    updated[0]["runtime"] = json!(100);
    updated[0]["movieFile"]["relativePath"] = json!("Updated.mkv");
    updated[0]["movieFile"]["size"] = json!(next_file.metadata().unwrap().len());
    let upgraded = Recorded::new();
    record_radarr(
        &upgraded,
        RADARR,
        &updated.to_string(),
        &fixture("radarr_moviefile_upgraded.json"),
    );
    let out = outbound(upgraded.clone());
    let next: Arc<dyn LibraryEngine> = Arc::new(Radarr::new(arr(
        "radarr",
        ArrKind::Radarr,
        "radarr",
        RADARR,
        &out,
    )));
    lifecycle_sync::titles_pass_since(
        &deps,
        &next,
        false,
        &FormatBook::default(),
        Some(chrono::Utc::now()),
    )
    .await
    .unwrap();
    let events = core_store::events_after(&t.pool, last, 100).await.unwrap();
    let replacement = events.iter().find(|e| e.kind == "copy_replaced").unwrap();
    let latest = format!("/api/v1/journal/{}/movie-duration", replacement.id);
    assert_eq!(read().await.0, StatusCode::NOT_FOUND);
    let (status, _, result) = call(&app, "GET", &latest, &owner, None).await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(
        (result, refreshed, reassigned),
        (answer, StatusCode::OK, StatusCode::NOT_FOUND)
    );
    assert!(upgraded.methods_seen().iter().all(|m| *m == Method::Get));
    t.drop_db().await;
}

/// Permission to act on the owner's other requests must never arm an import preview.
#[tokio::test]
async fn movie_previews_do_not_queue_or_send_even_with_manager_access() {
    use serde_json::json;
    use singularr::catalog::movie_imports;
    use singularr::core::outbound::Access;
    use singularr::engines::FormatBook;

    for (label, may_act, named, ambiguous) in [
        ("import_read", false, false, false),
        ("import_act", true, false, true),
        ("import_named", true, true, true),
        ("import_named_grab", true, true, false),
    ] {
        let Some(t) = TestDb::new(label).await else {
            return;
        };
        let recorded = Recorded::new();
        let mut movies: serde_json::Value =
            serde_json::from_str(&fixture("radarr_movie.json")).unwrap();
        movies[0]["runtime"] = json!(100);
        movies[0]["movieFile"]["mediaInfo"] = json!({"runTime":"00:40:00"});
        movies[0]["movieFile"]["releaseGroup"] = json!("North");
        movies[0]["path"] = json!("/movies/Pier");
        movies[0]["movieFile"]["relativePath"] = json!("Pier.mkv");
        movies[0]["movieFile"]["size"] = json!(53100);
        movies[0]["movieFile"]["dateAdded"] = json!("2026-11-12T10:00:00Z");
        let history = format!(
            "{RADARR}/api/v3/history?page=1&pageSize=500&sortKey=date&sortDirection=descending"
        );
        let movie = &movies[0]["id"];
        let import = json!({"id":90,"movieId":movie,"eventType":"downloadFolderImported",
            "date":"2026-11-12T10:00:00Z","downloadId":"transfer-one",
            "data":{"importedPath":"/movies/Pier/Pier.mkv","size":"53100"}});
        let grab = json!({"id":80,"movieId":movie,"eventType":"grabbed",
            "date":"2026-11-12T09:00:00Z","downloadId":"transfer-one"});
        let mut records = vec![import, grab.clone()];
        if ambiguous {
            records.push(grab);
        }
        recorded.answer(
            Method::Get,
            &history,
            200,
            &json!({"page":1,"pageSize":500,"records":records,"totalRecords":records.len()})
                .to_string(),
        );
        record_radarr(
            &recorded,
            RADARR,
            &movies.to_string(),
            &fixture("radarr_moviefile.json"),
        );
        let out = acting_outbound(recorded.clone());
        let journal = Journal::new();
        let st = state_over(&t.pool, journal.clone(), &[("RADARR_API_KEY", "k")], &out);
        if may_act {
            st.engines
                .access
                .set(
                    &t.pool,
                    &journal,
                    "user:owner@example.com",
                    "radarr",
                    Access::Act,
                )
                .await
                .unwrap();
        }
        let grants = ["import-edit", "delete-file", "mark-failed"];
        if named {
            st.engines
                .access
                .set_actions(
                    &t.pool,
                    &journal,
                    "user:owner@example.com",
                    "radarr",
                    &grants.map(|name| (name.to_owned(), Access::Act)),
                )
                .await
                .unwrap();
        }
        for action in grants {
            assert_eq!(
                st.engines.access.allows("radarr", action),
                named,
                "{action}"
            );
        }
        for action in ["edit", "remove", "import", "search"] {
            assert_eq!(
                st.engines.access.allows("radarr", action),
                may_act,
                "{action}"
            );
        }
        let engine = &st.engines.arrs[0];
        let policy = Arc::new(ActivePolicy::builtin());
        let deps = deps(&t.pool, &journal, st.engines.clone(), &policy);
        save_preview_value(&t.pool, movie_imports::RUNTIME, json!(true)).await;
        save_preview_value(
            &t.pool,
            movie_imports::GROUPS,
            json!([{"group":"North","tag":"north"}]),
        )
        .await;
        save_preview_value(
            &t.pool,
            movie_imports::PROFILES,
            json!([{"profile":"HD-1080p","root":"/other"}]),
        )
        .await;
        let last = core_store::latest_event_id(&t.pool).await.unwrap();
        lifecycle_sync::titles_pass_since(
            &deps,
            engine,
            false,
            &FormatBook::default(),
            Some(chrono::Utc::now()),
        )
        .await
        .unwrap();
        let events = core_store::events_after(&t.pool, last, 100).await.unwrap();
        let event = events
            .iter()
            .find(|e| {
                e.kind == "copy_added" && e.body["movieImport"]["runtime"]["movieMinutes"] == 100
            })
            .unwrap();
        let preview = &event.body["movieImport"];
        assert_eq!(preview["mode"], "shadow");
        assert_eq!(preview["runtime"]["outcome"], "shortReported");
        assert_eq!(preview["folder"]["outcome"], "outside");
        assert_eq!(preview["tags"]["add"], json!(["north"]));
        let uri = format!("/api/v1/journal/{}/movie-history", event.id);
        let owner = [("x-auth-request-email", "owner@example.com")];
        let (key, _) = granted(&st, "Read", vec![Grant::only(Area::Library, &[])]).await;
        let app = routes::router(st);
        let before = recorded.calls_sent().len();
        assert_eq!(
            call(&app, "GET", &uri, &[("authorization", key.as_str())], None)
                .await
                .0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            call(
                &app,
                "GET",
                "/api/v1/journal/-1/movie-history",
                &owner,
                None
            )
            .await
            .0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(recorded.calls_sent().len(), before);
        let (status, _, result) = call(&app, "GET", &uri, &owner, None).await;
        assert_eq!(status, StatusCode::OK, "{result}");
        assert_eq!(
            result,
            if ambiguous {
                json!("ambiguous")
            } else {
                json!("relatedGrab")
            }
        );
        let sent = recorded.calls_sent();
        assert_eq!(sent.len(), before + 1);
        assert!(sent[before].url.ends_with(&history));
        let page = |rows: Vec<serde_json::Value>| json!({"page":1,"pageSize":500,"totalRecords":rows.len(),"records":rows});
        let mut undated = records[1].clone();
        undated["date"] = json!(null);
        undated["id"] = json!(75);
        let mut wrong = records[0].clone();
        wrong["seriesId"] = wrong["movieId"].clone();
        wrong["movieId"] = json!(null);
        let mut broken = records[1].clone();
        broken["downloadId"] = json!({"id":1});
        let mut truncated = page(records.clone());
        truncated["totalRecords"] = json!(500);
        for bad in [
            json!({"page":1,"pageSize":500,"totalRecords":0}),
            json!({"page":1,"pageSize":500,"totalRecords":0,"records":null}),
            page(vec![records[0].clone(), records[1].clone(), undated]),
            page(vec![wrong, records[1].clone()]),
            page(vec![records[0].clone(), broken]),
            truncated,
        ] {
            recorded.answer_once(Method::Get, &history, 200, &bad.to_string(), &[]);
            let (status, _, body) = call(&app, "GET", &uri, &owner, None).await;
            assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
            assert!(!body.to_string().contains("transfer-one"));
        }
        recorded.answer_once(Method::Get, &history, 200, &page(vec![]).to_string(), &[]);
        let (status, _, result) = call(&app, "GET", &uri, &owner, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(result, json!("noImport"));
        let bin = format!("/api/v1/journal/{}/movie-recycle-bin", event.id);
        let resource = "/api/v3/config/mediamanagement";
        let untouched = recorded.calls_sent().len();
        assert_eq!(
            call(&app, "GET", &bin, &[("authorization", key.as_str())], None)
                .await
                .0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            call(
                &app,
                "GET",
                "/api/v1/journal/-1/movie-recycle-bin",
                &owner,
                None
            )
            .await
            .0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(recorded.calls_sent().len(), untouched);
        for (reply, expected) in [
            (
                json!({"recycleBin":"/kept/movies","other":"not for display"}),
                Some("configured"),
            ),
            (json!({"recycleBin":null}), Some("notConfigured")),
            (json!({"recycleBin":"   "}), Some("notConfigured")),
            (json!({"other":"/kept/movies"}), None),
            (json!(["/kept/movies"]), None),
            (json!([null]), None),
            (json!({"recycleBin":false}), None),
            (json!({"recycleBin":"bad\nlocation"}), None),
        ] {
            recorded.answer_once(Method::Get, resource, 200, &reply.to_string(), &[]);
            let previous = recorded.calls_sent().len();
            let (status, _, body) = call(&app, "GET", &bin, &owner, None).await;
            if let Some(label) = expected {
                assert_eq!(status, StatusCode::OK, "{body}");
                assert_eq!(body, json!(label));
            } else {
                assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
                assert!(!body.to_string().contains("/kept/"));
            }
            let reads = recorded.calls_sent();
            assert_eq!(reads.len(), previous + 1);
            assert!(reads[previous].url.ends_with(resource));
        }
        recorded.answer_once(
            Method::Get,
            resource,
            200,
            r#"{"recycleBin":null,"recycleBin":"/kept/movies"}"#,
            &[],
        );
        assert_eq!(
            call(&app, "GET", &bin, &owner, None).await.0,
            StatusCode::BAD_GATEWAY
        );
        let after = recorded.calls_sent().len();
        sqlx::query("UPDATE copies SET engine_file_id=engine_file_id+50000")
            .execute(&t.pool)
            .await
            .unwrap();
        assert_eq!(
            call(&app, "GET", &uri, &owner, None).await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            call(&app, "GET", &bin, &owner, None).await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(recorded.calls_sent().len(), after);
        let calls = recorded.methods_seen();
        assert!(!calls.is_empty() && calls.iter().all(|m| *m == Method::Get));
        let actions: i64 = sqlx::query_scalar("SELECT count(*) FROM acts")
            .fetch_one(&t.pool)
            .await
            .unwrap();
        assert_eq!(actions, 0, "{label}");
        t.drop_db().await;
    }
}

#[tokio::test]
async fn movie_previews_require_resolved_labels_and_keep_recorded_editions() {
    use serde_json::json;
    use singularr::catalog::movie_imports;
    use singularr::engines::FormatBook;
    let Some(t) = TestDb::new("preview_labels").await else {
        return;
    };
    let recorded = Recorded::new();
    let template: serde_json::Value = serde_json::from_str(&fixture("radarr_movie.json")).unwrap();
    let cases = [
        ("Missing", None),
        ("Null", Some(json!(null))),
        ("Partial", Some(json!([1, 99]))),
        ("Conflict", Some(json!([2]))),
        ("Invalid", Some(json!([3]))),
        ("Malformed", Some(json!([6]))),
        ("Ambiguous", Some(json!([4]))),
        ("Empty", Some(json!([]))),
        ("Custom", Some(json!([1]))),
        ("Composite", Some(json!([]))),
    ];
    let mut movies = Vec::new();
    for (i, (name, tags)) in cases.into_iter().enumerate() {
        let mut m = template[0].clone();
        m["id"] = json!(i + 1);
        m["title"] = json!(name);
        m["tmdbId"] = json!(40000 + i);
        m["imdbId"] = json!(null);
        m["path"] = json!(format!("/old/{name}"));
        m["qualityProfileId"] = json!(if name == "Conflict" { 2 } else { 1 });
        m["movieFile"]["id"] = json!(i + 1);
        m["movieFile"]["relativePath"] = json!(format!("{name}.mkv"));
        m["movieFile"]["releaseGroup"] = json!("North");
        m["movieFile"]["edition"] = json!(match name {
            "Custom" => "Eagle Pictures Release",
            "Composite" => "Unrated Extended",
            _ => "",
        });
        if let Some(tags) = tags {
            m["tags"] = tags;
        } else {
            m.as_object_mut().unwrap().remove("tags");
        }
        movies.push(m);
    }
    let read = |path: &str, body: &str| {
        recorded.answer(Method::Get, &format!("{RADARR}/api/v3/{path}"), 200, body)
    };
    read("system/status", &fixture("radarr_system_status.json"));
    read(
        "tag",
        &json!([
            {"id":1,"label":"north"},{"id":2,"label":"first"},{"id":2,"label":"other"},
            {"id":3,"label":" "},{"id":4,"label":"duplicate"},{"id":5,"label":"Duplicate"},
            {"id":6,"label":"bad tag"}
        ])
        .to_string(),
    );
    read(
        "qualityprofile",
        &json!([
            {"id":1,"name":"Standard"},{"id":2,"name":"HD"},{"id":2,"name":"SD"}
        ])
        .to_string(),
    );
    read("moviefile", "[]");
    read("movie", &json!(movies).to_string());
    let out = outbound(recorded.clone());
    let engine: Arc<dyn LibraryEngine> = Arc::new(Radarr::new(arr(
        "radarr",
        ArrKind::Radarr,
        "radarr",
        RADARR,
        &out,
    )));
    let engines = Arc::new(EngineSet::new(
        vec![engine.clone()],
        None,
        slots(&[("radarr", "radarr", Some("radarr"))]),
    ));
    let journal = Journal::new();
    let policy = Arc::new(ActivePolicy::builtin());
    let deps = deps(&t.pool, &journal, engines, &policy);
    save_preview_value(
        &t.pool,
        movie_imports::GROUPS,
        json!([{"group":"North","tag":"north"}]),
    )
    .await;
    save_preview_value(&t.pool,movie_imports::PROFILES,json!([
        {"profile":"Standard","root":"/standard"},{"profile":"HD","root":"/hd"},{"profile":"SD","root":"/sd"}
    ])).await;
    save_preview_value(
        &t.pool,
        movie_imports::EDITIONS,
        json!([
            {"edition":"Eagle Pictures Release","tag":"custom"},
            {"edition":"Unrated Extended","tag":"composite"},
            {"edition":"Theatrical","tag":"default"}
        ]),
    )
    .await;
    lifecycle_sync::titles_pass_since(
        &deps,
        &engine,
        false,
        &FormatBook::default(),
        Some(chrono::Utc::now()),
    )
    .await
    .unwrap();
    let events = core_store::events_after(&t.pool, 0, 100).await.unwrap();
    let preview = |name: &str| {
        let e = events
            .iter()
            .find(|e| e.kind == "copy_added" && e.body["title"] == name)
            .unwrap();
        &e.body["movieImport"]
    };
    for name in [
        "Missing",
        "Null",
        "Partial",
        "Conflict",
        "Invalid",
        "Malformed",
        "Ambiguous",
    ] {
        let tags = &preview(name)["tags"];
        assert_eq!(tags["add"], json!([]), "{name}");
        assert_eq!(tags["remove"], json!([]), "{name}");
        assert_eq!(
            tags["unknown"],
            json!(["composite", "custom", "default", "north"]),
            "{name}"
        );
    }
    assert_eq!(preview("Conflict")["folder"]["outcome"], "missingProfile");
    assert!(preview("Conflict")["folder"]["expectedRoot"].is_null());
    assert_eq!(preview("Empty")["folder"]["expectedRoot"], "/standard");
    assert_eq!(preview("Empty")["tags"]["add"], json!(["north"]));
    assert_eq!(preview("Custom")["tags"]["add"], json!(["custom"]));
    assert_eq!(
        preview("Composite")["tags"]["add"],
        json!(["composite", "north"])
    );
    assert!(
        recorded
            .methods_seen()
            .iter()
            .all(|method| *method == Method::Get)
    );
    t.drop_db().await;
}

/// A due pass, as opposed to a manual run of the same schedule.
async fn due_check(pool: &sqlx::PgPool, key: &str) {
    let prior: i64 =
        sqlx::query_scalar("SELECT coalesce(max(id),0) FROM jobs WHERE schedule_key=$1")
            .bind(key)
            .fetch_one(pool)
            .await
            .unwrap();
    sqlx::query("UPDATE job_schedules SET next_run_at=now() WHERE key=$1")
        .bind(key)
        .execute(pool)
        .await
        .unwrap();
    singularr_platform::runtime::store::queue_due(pool)
        .await
        .unwrap();
    // queue_due uses SKIP LOCKED. The runtime tick may own this schedule
    // and still be committing the automatic job. Wait for its row without
    // advancing the schedule again or accepting a previous or manual run.
    let id: i64 = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            if let Some(id) = sqlx::query_scalar(
                "SELECT id FROM jobs WHERE schedule_key=$1 AND id>$2 AND automatic ORDER BY id LIMIT 1",
            )
            .bind(key)
            .bind(prior)
            .fetch_optional(pool)
            .await
            .unwrap()
            {
                return id;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no new automatic job for {key}"));
    let outcome = singularr_platform::runtime::ended(pool, id)
        .await
        .unwrap()
        .unwrap();
    assert!(outcome.ok(), "{key} {outcome:?}");
}

#[tokio::test]
async fn movie_check_review_distinguishes_missing_sources_from_disabled_choices() {
    use serde_json::json;
    use singularr::catalog::movie_imports::{APPROVAL, RUNTIME};
    let Some(t) = TestDb::new("movie_review").await else {
        return;
    };
    let route = "/api/v1/processing/rules/movie-review";
    let app = routes::router(state_with(&t.pool, Journal::new(), &[]));
    let none = get_ok(&app, route).await;
    assert_eq!(none["checks"].as_array().unwrap().len(), 4);
    assert_eq!(
        none["checks"][0]["notices"],
        json!(["off", "missingRadarr"])
    );
    assert_eq!(
        none["checks"][3]["notices"],
        json!(["off", "missingRadarr", "missingSeerr"])
    );
    assert!(none["checks"][0]["observation"].is_null());
    let movies = routes::router(state_with(
        &t.pool,
        Journal::new(),
        &[("RADARR_API_KEY", "test-key")],
    ));
    let first = get_ok(&movies, route).await;
    assert!(first["asOf"].is_string());
    assert_eq!(first["checks"][0]["notices"], json!(["off"]));
    assert_eq!(
        first["checks"][3]["notices"],
        json!(["off", "missingSeerr"])
    );
    save_preview_value(&t.pool, RUNTIME, json!(true)).await;
    save_preview_value(
        &t.pool,
        APPROVAL,
        json!([{"manager":"absent","profile":"Cinema","root":"/hidden"}]),
    )
    .await;
    let active = get_ok(&movies, route).await;
    assert_eq!(
        active["checks"][0]["notices"],
        json!(["movieScheduleMissing", "movieInventory"])
    );
    assert_eq!(
        active["checks"][3]["notices"],
        json!(["invalidSettings", "missingSeerr"])
    );
    for secret in ["test-key", "/hidden", "absent", "Cinema", RADARR] {
        assert!(!active.to_string().contains(secret));
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM movie_rule_observations")
            .fetch_one(&t.pool)
            .await
            .unwrap(),
        0
    );
    t.drop_db().await;
}

#[tokio::test]
async fn movie_checks_count_only_successful_automatic_reads_of_the_current_choices() {
    use serde_json::{Value, json};
    use singularr::catalog::movie_imports::{APPROVAL, GROUPS, MINIMUM, RUNTIME};
    let Some(t) = TestDb::new("movie_check_counts").await else {
        return;
    };
    let pool = &t.pool;
    let recorded = Recorded::new();
    let movies = |upgraded: bool| {
        let suffix = if upgraded { "_upgraded" } else { "" };
        record_radarr(
            &recorded,
            RADARR,
            &fixture(&format!("radarr_movie{suffix}.json")),
            &fixture(&format!("radarr_moviefile{suffix}.json")),
        );
    };
    movies(false);
    let requests = |status: i32| {
        record_seerr(
            &recorded,
            &json!({"results":[{"id":101,"type":"movie","createdAt":"2026-01-01T00:00:00Z","is4k":true,
               "status":status,"media":{"tmdbId":603,"status":5,"status4k":if status==1{2}else{3}},
               "requestedBy":{"id":7,"displayName":"Viewer"}},
                 {"id":102,"type":"movie","updatedAt":"2025-01-01T00:00:00Z","is4k":false,"status":2,
                  "media":{"tmdbId":604,"status":5},"requestedBy":{"id":8,"displayName":"Other"}}]}),
            100,
        );
    };
    requests(1);
    let instance = format!(
        r#"[[integration]]
        id = "radarr-4k"
        type = "radarr"
        url = "{RADARR4K}""#
    );
    record_radarr(
        &recorded,
        RADARR4K,
        &fixture("radarr_movie.json"),
        &fixture("radarr_moviefile.json"),
    );
    let st = state_with_instance(
        pool,
        Journal::new(),
        &[
            ("SINGULARR_SYNC_JITTER_SECS", "0"),
            ("RADARR_API_KEY", "test-key"),
            ("RADARR_4K_API_KEY", "test-key"),
            ("SEERR_API_KEY", "test-key"),
        ],
        &outbound(recorded.clone()),
        Some(&instance),
    );
    let route = "/api/v1/processing/rules/movie-observations";
    let app = routes::router(st.clone());
    let read = || async { get_ok(&app, route).await };
    let (key, _) = granted(&st, "Settings", vec![Grant::whole(Area::Settings)]).await;
    let headers = &[("authorization", key.as_str())];
    assert_eq!(
        call(&app, "GET", route, headers, None).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(read().await, json!([]));
    let review_path = "/api/v1/processing/rules/movie-review";
    assert_eq!(
        call(&app, "GET", review_path, headers, None).await.0,
        StatusCode::FORBIDDEN
    );
    let review = || async { get_ok(&app, review_path).await };
    let check = |doc: &Value, manager: &str, rule: &str| {
        doc["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["rule"] == rule && row["observation"]["manager"] == manager)
            .unwrap()
            .clone()
    };
    save_preview_value(
        pool,
        singularr::catalog::movie_imports::PROFILES,
        json!([{"profile":"HD","root":"/films"}]),
    )
    .await;
    save_preview_value(pool, RUNTIME, json!(true)).await;
    save_preview_value(pool, GROUPS, json!([{"group":"North","tag":"north"}])).await;
    save_preview_value(
        pool,
        APPROVAL,
        json!([{"manager":"radarr","profile":"Cinema","root":"/films/uhd"}]),
    )
    .await;
    let rows = read().await;
    assert_eq!(rows.as_array().unwrap().len(), 7, "{rows}");
    assert!(!rows.to_string().contains("/films"));
    let stats = |rows: &Value, rule: &str| {
        let row = rows
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["rule"] == rule && r["manager"] == "radarr")
            .unwrap();
        assert_eq!(row["manager"], "radarr");
        assert_eq!(
            row["source"],
            if rule == "approval4k" {
                "seerr"
            } else {
                "radarr"
            }
        );
        (
            row["passes"].as_i64().unwrap(),
            row["previews"].as_i64().unwrap(),
        )
    };
    // Reconciliation brings these schedules forward on every boot. Pause
    // them before workers start so only due_check initiates an inventory,
    // even with zero jitter. Keep the real jobs, leases and finish hooks.
    async fn start_checks(st: &AppState) -> (Jobs, SyncHandle) {
        let schedules = runtime_jobs::schedules(&st.config, &st.settings, Some(&st.engines));
        singularr_platform::runtime::store::reconcile(&st.pool, &schedules)
            .await
            .unwrap();
        let keys = [
            "radarr:titles",
            "radarr-4k:titles",
            "seerr:requests",
            "alternate:requests",
        ];
        sqlx::query("UPDATE job_schedules SET enabled=false WHERE key=ANY($1)")
            .bind(&keys[..])
            .execute(&st.pool)
            .await
            .unwrap();
        let started = start_sync_jobs(st).await;
        sqlx::query("UPDATE job_schedules SET enabled=true, next_run_at=now()+interval '1 day' WHERE key=ANY($1)")
            .bind(&keys[..])
            .execute(&st.pool)
            .await
            .unwrap();
        started
    }

    let (jobs, sync) = start_checks(&st).await;
    record_seerr(&recorded, &json!({"results":[{"id":101}]}), 100);
    due_check(pool, "seerr:requests").await;
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM movie_rule_sources WHERE source='seerr')"
        )
        .fetch_one(pool)
        .await
        .unwrap()
    );
    requests(1);
    for key in ["radarr:titles", "seerr:requests"] {
        let result = singularr_platform::runtime::run_and_wait(pool, key, json!({}))
            .await
            .unwrap()
            .unwrap();
        assert!(result.ok(), "{result:?}");
    }
    // Even a scheduled run cannot count the first inventory.
    due_check(pool, "radarr-4k:titles").await;
    let second_reads = |rows: &Value| {
        let second: Vec<_> = rows
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["manager"] == "radarr-4k")
            .collect();
        assert_eq!(second.len(), 3);
        assert!(
            second
                .iter()
                .all(|r| r["source"] == "radarr-4k" && r["previews"] == 0)
        );
        second
            .iter()
            .map(|r| r["passes"].as_i64().unwrap())
            .sum::<i64>()
    };
    let first = read().await;
    assert_eq!(second_reads(&first), 0);
    for rule in ["runtime", "folder", "tags", "approval4k"] {
        assert_eq!(stats(&first, rule), (0, 0), "{first}");
    }
    due_check(pool, "radarr:titles").await;
    let quiet = read().await;
    assert_eq!(stats(&quiet, "runtime"), (1, 0));
    assert_eq!(stats(&quiet, "approval4k"), (0, 0));
    let healthy = review().await;
    assert_eq!(healthy["checks"].as_array().unwrap().len(), 7);
    assert_eq!(check(&healthy, "radarr", "runtime")["notices"], json!([]));
    assert_eq!(
        check(&healthy, "radarr", "runtime")["observation"]["passes"],
        1
    );
    assert_eq!(
        check(&healthy, "radarr", "approval4k")["notices"],
        json!([])
    );
    sqlx::raw_sql(
        "UPDATE job_schedules SET enabled=false WHERE key='radarr:titles';
         UPDATE job_schedules SET failures=1, last_error='private message' WHERE key='seerr:requests'",
    ).execute(pool).await.unwrap();
    let paused = review().await;
    assert_eq!(
        check(&paused, "radarr", "runtime")["notices"],
        json!(["movieSchedulePaused"])
    );
    assert_eq!(
        check(&paused, "radarr", "runtime")["observation"]["passes"],
        1
    );
    assert_eq!(check(&paused, "radarr-4k", "runtime")["notices"], json!([]));
    assert_eq!(
        check(&paused, "radarr", "approval4k")["notices"],
        json!(["movieSchedulePaused", "requestReadFailed"])
    );
    assert!(!paused.to_string().contains("private message"));
    assert!(!paused.to_string().contains("/films"));
    sqlx::raw_sql(
        "UPDATE job_schedules SET enabled=true WHERE key='radarr:titles';
         UPDATE job_schedules SET failures=0,last_error=NULL WHERE key='seerr:requests'",
    )
    .execute(pool)
    .await
    .unwrap();
    due_check(pool, "radarr-4k:titles").await;
    assert_eq!(second_reads(&read().await), 3);
    // The job succeeds despite an unreadable row. Explain the missing
    // first read even when both baseline inventories are already present.
    record_seerr(&recorded, &json!({"results":[{"id":101}]}), 100);
    due_check(pool, "seerr:requests").await;
    let incomplete = review().await;
    assert_eq!(
        check(&incomplete, "radarr", "approval4k")["notices"],
        json!(["requestReadIncomplete"])
    );
    assert_eq!(stats(&read().await, "approval4k"), (0, 0));
    assert_eq!(
        check(&incomplete, "radarr", "runtime")["notices"],
        json!([])
    );
    // Existing installations may have only the old counts. A partial
    // page can also lack both counts and set only the new flag.
    for counts in [
        json!({"unreadable":1}),
        json!({"removals_on_hold":1}),
        json!({"incomplete_request_reads":1}),
    ] {
        sqlx::query("UPDATE engine_state SET counts=$1 WHERE engine='seerr'")
            .bind(counts)
            .execute(pool)
            .await
            .unwrap();
        assert_eq!(
            check(&review().await, "radarr", "approval4k")["notices"],
            json!(["requestReadIncomplete"])
        );
    }
    movies(true);
    requests(2);
    due_check(pool, "radarr:titles").await;
    due_check(pool, "seerr:requests").await;
    let changed = read().await;
    assert_eq!(stats(&changed, "runtime"), (2, 1), "{changed}");
    assert_eq!(stats(&changed, "tags"), (2, 1));
    assert_eq!(stats(&changed, "approval4k"), (1, 1), "{changed}");
    assert_eq!(
        check(&review().await, "radarr", "approval4k")["notices"],
        json!([])
    );
    assert_eq!(stats(&changed, "folder"), (2, 1));
    assert_eq!(second_reads(&changed), 3);
    record_seerr(&recorded, &json!({"results":[{"id":101}]}), 100);
    due_check(pool, "seerr:requests").await;
    assert_eq!(stats(&read().await, "approval4k"), (1, 1));
    assert_eq!(
        check(&review().await, "radarr", "approval4k")["notices"],
        json!(["requestReadIncomplete"])
    );
    requests(2);
    save_preview_value(pool, MINIMUM, json!(73)).await;
    let reset = read().await;
    assert_eq!(stats(&reset, "runtime"), (0, 0));
    assert_eq!(stats(&reset, "tags"), (2, 1));
    due_check(pool, "radarr:titles").await;
    due_check(pool, "seerr:requests").await;
    let next = read().await;
    assert_eq!(second_reads(&next), 2);
    assert_eq!(stats(&next, "runtime"), (1, 0));
    assert_eq!(stats(&next, "tags"), (3, 1));
    assert_eq!(stats(&next, "approval4k"), (2, 1));
    assert_eq!(
        check(&review().await, "radarr", "approval4k")["notices"],
        json!([])
    );
    sqlx::query("DELETE FROM settings WHERE scope='instance' AND key=$1")
        .bind(RUNTIME)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(read().await.as_array().unwrap().len(), 5);
    save_preview_value(pool, RUNTIME, json!(true)).await;
    assert_eq!(stats(&read().await, "runtime"), (0, 0));
    jobs.stop().await;
    sync.stop();
    let mut conn = pool.acquire().await.unwrap();
    sqlx::raw_sql(crate::rollbacks::back_to(110))
        .execute(&mut *conn)
        .await
        .unwrap();
    let err = sqlx::raw_sql(include_str!(
        "../../rollback/0110_movie_rule_observations.sql"
    ))
    .execute(&mut *conn)
    .await
    .unwrap_err();
    sqlx::raw_sql("ROLLBACK").execute(&mut *conn).await.unwrap();
    drop(conn);
    assert!(
        err.to_string()
            .contains("Rollback would discard recorded movie rule checks")
    );
    // Today's passes go on with the older database. They ask a table and a view it does not have
    // yet, so an empty table and a plain view stand in for them.
    sqlx::raw_sql(
        "CREATE TABLE file_releases (title_id bigint, file text, release_name text);
         CREATE VIEW counted_copies AS SELECT id, title_id FROM copies;",
    )
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(stats(&read().await, "tags"), (3, 1));
    // Simulate a restart with both IDs retained from different endpoints.
    // The generic inventory and site timestamps still exist.
    sqlx::query(
        "UPDATE movie_rule_sources SET identity_hash='prior' WHERE source IN ('radarr','seerr')",
    )
    .execute(pool)
    .await
    .unwrap();
    let (jobs, sync) = start_checks(&st).await;
    for count in [0, 1] {
        due_check(pool, "radarr:titles").await;
        due_check(pool, "seerr:requests").await;
        let current = read().await;
        assert_eq!(stats(&current, "tags"), (count, 0), "{current}");
        assert_eq!(stats(&current, "approval4k"), (count, 0), "{current}");
        assert_eq!(second_reads(&current), 2);
    }
    // Restoring the original connector after its inventory was pruned
    // also needs a baseline, even when the endpoint is identical.
    sqlx::raw_sql(
        "DELETE FROM markers WHERE scope='radarr' AND name='files.full_at';
         DELETE FROM request_site_reads WHERE what='requests'",
    )
    .execute(pool)
    .await
    .unwrap();
    let pruned = read().await;
    assert_eq!(
        check(&review().await, "radarr", "approval4k")["notices"],
        json!(["movieInventory", "requestInventory"])
    );
    assert_eq!(stats(&pruned, "tags"), (0, 0));
    assert_eq!(stats(&pruned, "approval4k"), (0, 0));
    record_seerr(&recorded, &json!({"results":[{"id":101}]}), 100);
    due_check(pool, "seerr:requests").await;
    assert_eq!(stats(&read().await, "approval4k"), (0, 0));
    requests(2);
    for count in [0, 1] {
        due_check(pool, "radarr:titles").await;
        due_check(pool, "seerr:requests").await;
        let restored = read().await;
        assert_eq!(stats(&restored, "tags"), (count, 0));
        assert_eq!(stats(&restored, "approval4k"), (count, 0));
    }
    jobs.stop().await;
    sync.stop();

    // Two successive configurations use the same request inventory, even
    // when a new ID points at the same address. The first must start over.
    let mut allow = test_allowlist();
    allow.allow_engine("alternate", SEERR, &[]).unwrap();
    let other = format!(
        r#"{instance}
        [[integration]]
        id = "alternate"
        type = "seerr"
        url = "{SEERR}""#
    );
    let peer = state_with_instance(
        pool,
        Journal::new(),
        &[
            ("SINGULARR_SYNC_JITTER_SECS", "0"),
            ("RADARR_API_KEY", "test-key"),
            ("RADARR_4K_API_KEY", "test-key"),
            ("ALTERNATE_API_KEY", "test-key"),
        ],
        &Outbound::with_transport(allow, recorded.clone()),
        Some(&other),
    );
    let (jobs, sync) = start_checks(&peer).await;
    due_check(pool, "alternate:requests").await;
    jobs.stop().await;
    sync.stop();
    assert_eq!(stats(&read().await, "approval4k"), (0, 0));
    let (jobs, sync) = start_checks(&st).await;
    for count in [0, 1] {
        due_check(pool, "seerr:requests").await;
        let returned = read().await;
        assert_eq!(stats(&returned, "approval4k"), (count, 0));
        assert_eq!(stats(&returned, "tags"), (1, 0));
    }
    // Keeping Seerr does not preserve evidence about a removed target.
    sqlx::query("DELETE FROM markers WHERE scope='radarr' AND name='files.full_at'")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(stats(&read().await, "approval4k"), (0, 0));
    due_check(pool, "seerr:requests").await;
    assert_eq!(stats(&read().await, "approval4k"), (0, 0));
    due_check(pool, "radarr:titles").await;
    assert_eq!(stats(&read().await, "approval4k"), (0, 0));
    due_check(pool, "seerr:requests").await;
    assert_eq!(stats(&read().await, "approval4k"), (1, 0));
    jobs.stop().await;
    sync.stop();
    t.drop_db().await;
}
