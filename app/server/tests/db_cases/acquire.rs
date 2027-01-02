//! Grabs and download clients: owners, stuck downloads and orphans, the clients' migration, a grab sent once.
use super::*;

#[tokio::test]
async fn downloads_get_owners_and_stuck_ones_and_orphans_are_journaled() {
    let Some(t) = TestDb::new("downloads").await else {
        return;
    };
    let recorded = Recorded::new();
    record_radarr(
        &recorded,
        RADARR,
        &fixture("radarr_movie.json"),
        &fixture("radarr_moviefile.json"),
    );
    recorded.answer_with(
        Method::Post,
        "/api/v2/auth/login",
        200,
        "Ok.",
        &[("set-cookie", "SID=test; path=/")],
    );
    recorded.answer(
        Method::Get,
        "/api/v2/torrents/info",
        200,
        &fixture("qbit_torrents.json"),
    );
    let out = outbound(recorded.clone());
    let engine: Arc<dyn LibraryEngine> = Arc::new(Radarr::new(arr(
        "radarr",
        ArrKind::Radarr,
        "radarr",
        RADARR,
        &out,
    )));
    let qbit = connect_qbit(
        &DownloadClientConfig {
            id: "qbittorrent".to_string(),
            kind: ClientKind::Qbittorrent,
            url: Some(QBIT.to_string()),
            user: Some("u".into()),
            secret: Some("p".into()),
        },
        out.clone(),
    )
    .unwrap();
    let engines = Arc::new(EngineSet::new(
        vec![engine.clone()],
        None,
        slots(&[("radarr", "radarr", Some("radarr"))]),
    ));
    let journal = Journal::new();
    let policy = Arc::new(ActivePolicy::builtin());
    let deps = deps(&t.pool, &journal, engines, &policy);
    titles_pass(&deps, &engine, true).await.unwrap();
    let last = core_store::latest_event_id(&t.pool).await.unwrap();

    let torrents = qbit.downloads().await.unwrap();
    let queue = engine.queue().await.unwrap();
    let grabs = engine.grabs(1, 250).await.unwrap();

    // Before every arr was heard: owners are found, nobody is called an orphan for lack
    // of a claim. The queue item with no title behind it is one already.
    let mut claims = Claims::default();
    claims.queues.insert("radarr".into(), queue.clone());
    let report = reconcile(&t.pool, &journal, "qbittorrent", torrents.clone(), &claims)
        .await
        .unwrap();
    assert_eq!((report.listed, report.added), (4, 4));
    assert_eq!((report.stuck, report.orphaned), (2, 1));
    let unsettled = downloads::orphans(&t.pool, &DownloadQuery::default())
        .await
        .unwrap();
    assert_eq!(unsettled.total, 1);
    assert!(
        unsettled.items[0]
            .orphan_reason
            .as_ref()
            .unwrap()
            .contains("without a title")
    );

    // Once the picture is complete, the torrent no arr knows is an orphan too.
    claims
        .history
        .insert("radarr".into(), grabs.download_ids.into_iter().collect());
    claims.complete = true;
    let report = reconcile(&t.pool, &journal, "qbittorrent", torrents.clone(), &claims)
        .await
        .unwrap();
    assert_eq!((report.added, report.orphaned), (0, 1));
    let orphans = downloads::orphans(&t.pool, &DownloadQuery::default())
        .await
        .unwrap();
    assert_eq!(orphans.total, 2);
    assert!(
        orphans
            .items
            .iter()
            .any(|d| d.owner.is_none() && d.name.starts_with("A.Manual.Download"))
    );

    let all = downloads::downloads(
        &t.pool,
        &DownloadQuery {
            sort: Some("name".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(all.total, 4);
    let blocked = all
        .items
        .iter()
        .find(|d| d.name.starts_with("10.Cloverfield"))
        .unwrap();
    assert_eq!(blocked.owner.as_deref(), Some("radarr"));
    assert_eq!(blocked.owner_source.as_deref(), Some("queue"));
    assert!(blocked.stuck);
    assert_eq!(
        blocked.stuck_reason.as_deref(),
        Some("Not an upgrade for existing movie file(s)")
    );
    assert_eq!(blocked.queue_state.as_deref(), Some("importBlocked"));
    assert_eq!(
        blocked.title.as_deref(),
        Some("10 Cloverfield Lane"),
        "the queue item links the title"
    );
    let counts = downloads::counts(&t.pool).await.unwrap();
    assert_eq!((counts.total, counts.active, counts.complete), (4, 1, 3));
    assert_eq!((counts.stuck, counts.orphans, counts.unowned), (2, 2, 1));
    for (q, expected) in [
        (
            DownloadQuery {
                owner: Some("none".into()),
                ..Default::default()
            },
            1,
        ),
        (
            DownloadQuery {
                owner: Some("radarr".into()),
                ..Default::default()
            },
            3,
        ),
        (
            DownloadQuery {
                stuck: Some(true),
                ..Default::default()
            },
            2,
        ),
        (
            DownloadQuery {
                active: Some(true),
                ..Default::default()
            },
            1,
        ),
        (
            DownloadQuery {
                q: Some("harry potter".into()),
                ..Default::default()
            },
            1,
        ),
        (
            DownloadQuery {
                category: Some("radarr".into()),
                ..Default::default()
            },
            3,
        ),
        (
            DownloadQuery {
                state: Some("downloading".into()),
                ..Default::default()
            },
            1,
        ),
    ] {
        assert_eq!(
            downloads::downloads(&t.pool, &q).await.unwrap().total,
            expected,
            "{q:?}"
        );
    }

    let events = kinds(&t.pool, last).await;
    assert_eq!(count(&events, "download_added"), 4);
    assert_eq!(count(&events, "download_stuck"), 2);
    assert_eq!(count(&events, "download_orphaned"), 2);

    // The same picture again: no write, no event.
    let last = core_store::latest_event_id(&t.pool).await.unwrap();
    let report = reconcile(&t.pool, &journal, "qbittorrent", torrents.clone(), &claims)
        .await
        .unwrap();
    assert_eq!(
        report,
        singularr::lifecycle::downloads::DownloadsReport {
            listed: 4,
            ..Default::default()
        }
    );
    assert_eq!(core_store::latest_event_id(&t.pool).await.unwrap(), last);

    // The download finishes; another one leaves the client.
    let mut later = torrents.clone();
    let harry = later
        .iter_mut()
        .find(|d| d.name.starts_with("Harry"))
        .unwrap();
    harry.progress = 1.0;
    harry.state = "uploading".into();
    later.retain(|d| !d.name.starts_with("A.Manual.Download"));
    let report = reconcile(&t.pool, &journal, "qbittorrent", later, &claims)
        .await
        .unwrap();
    assert_eq!((report.completed, report.removed), (1, 1));
    let events = kinds(&t.pool, last).await;
    assert_eq!(
        events,
        vec![
            "download_completed".to_string(),
            "download_removed".to_string()
        ]
    );
    assert_eq!(downloads_store::all(&t.pool).await.unwrap().len(), 3);

    // Toward qBittorrent: the sign-in, then GET only.
    let seen = recorded.seen.lock().unwrap().clone();
    let qbit_calls: Vec<_> = seen.iter().filter(|(_, u)| u.starts_with(QBIT)).collect();
    assert_eq!(
        qbit_calls[0],
        &(Method::Post, format!("{QBIT}/api/v2/auth/login"))
    );
    assert!(qbit_calls[1..].iter().all(|(m, _)| *m == Method::Get));
    t.drop_db().await;
}

/// Two download clients side by side, a torrent client and a usenet client: each is read on
/// its own and its pass touches its own rows. A usenet job meets its manager by its job id as a
/// torrent does by its hash: Sonarr names SABnzbd's `nzo_id` as the download id. A usenet download
/// that its client completed and Sonarr imported reads Completed, and is not in the queue.
#[tokio::test]
async fn a_usenet_client_lives_beside_a_torrent_client_and_meets_its_manager() {
    let Some(t) = TestDb::new("usenet").await else {
        return;
    };
    const SAB: &str = "http://192.0.2.63:8080";
    let recorded = Recorded::new();
    recorded.answer_with(
        Method::Post,
        "/api/v2/auth/login",
        200,
        "Ok.",
        &[("set-cookie", "SID=test; path=/")],
    );
    recorded.answer(
        Method::Get,
        "/api/v2/torrents/info",
        200,
        &fixture("qbit_torrents.json"),
    );
    recorded.answer(
        Method::Get,
        "mode=queue",
        200,
        &fixture("sabnzbd/queue.json"),
    );
    // The history's jobs finished an hour ago: inside the window the history is read over.
    let finished_at = (chrono::Utc::now().timestamp() - 3600).to_string();
    recorded.answer(
        Method::Get,
        "mode=history",
        200,
        &fixture("sabnzbd/history.json").replace("1795580820", &finished_at),
    );
    let mut allow = Allowlist::default();
    allow
        .allow_integration("qbittorrent", QBIT, singularr::engines::qbit::calls())
        .unwrap();
    allow
        .allow_integration("sabnzbd", SAB, singularr::engines::sabnzbd::calls())
        .unwrap();
    let out = Outbound::with_transport(allow, recorded.clone());
    let client = |id: &str, kind: ClientKind, url: &str| DownloadClientConfig {
        id: id.to_string(),
        kind,
        url: Some(url.to_string()),
        user: Some("u".into()),
        secret: Some("p".into()),
    };
    let qbit = singularr::engines::clients::adapter(
        &client("qbittorrent", ClientKind::Qbittorrent, QBIT),
        &out,
    )
    .unwrap();
    let sab =
        singularr::engines::clients::adapter(&client("sabnzbd", ClientKind::Sabnzbd, SAB), &out)
            .unwrap();
    let journal = Journal::new();

    // Sonarr's queue names the job SABnzbd downloads by its nzo_id; its grab history names the
    // one SABnzbd completed.
    const MOVING: &str = "9B79119C-23C6-4017-B101-4CE68E37A5EF";
    const DONE: &str = "93AC82C7-FFAF-41C7-A11A-06AF0E456887";
    let mut claims = Claims::default();
    claims.queues.insert(
        "sonarr".into(),
        vec![singularr::engines::QueueItem {
            queue_id: 7,
            engine_title_id: Some(4242),
            title: "Tears.of.Steel.S01E03.1080p.WEB-DL.x264-FX".into(),
            download_id: Some(MOVING.into()),
            status: Some("downloading".into()),
            tracked_state: Some("downloading".into()),
            tracked_status: Some("ok".into()),
            messages: vec![],
            indexer: Some("Usenet (Prowlarr)".into()),
        }],
    );
    claims
        .history
        .insert("sonarr".into(), HashSet::from([DONE.to_string()]));
    claims.complete = true;

    let last = core_store::latest_event_id(&t.pool).await.unwrap();
    let torrents = reconcile(
        &t.pool,
        &journal,
        qbit.id(),
        qbit.downloads().await.unwrap(),
        &claims,
    )
    .await
    .unwrap();
    let usenet = reconcile(
        &t.pool,
        &journal,
        sab.id(),
        sab.downloads().await.unwrap(),
        &claims,
    )
    .await
    .unwrap();
    assert_eq!((torrents.listed, usenet.listed, usenet.added), (4, 5, 5));
    let of = |client: &str| DownloadQuery {
        client: Some(client.into()),
        ..Default::default()
    };
    let rows = downloads::downloads(&t.pool, &of("sabnzbd")).await.unwrap();
    assert_eq!(rows.total, 5);
    let row = |id: &str| rows.items.iter().find(|d| d.hash == id).unwrap().clone();
    let moving = row(MOVING);
    assert_eq!(
        (moving.owner.as_deref(), moving.owner_source.as_deref()),
        (Some("sonarr"), Some("queue"))
    );
    assert_eq!(
        (
            moving.protocol.as_str(),
            moving.status.as_deref(),
            moving.state.as_str()
        ),
        ("usenet", Some("downloading"), "Downloading")
    );
    assert_eq!(
        moving.item_id.as_deref(),
        Some("9b79119c-23c6-4017-b101-4ce68e37a5ef")
    );
    assert_eq!(moving.indexer.as_deref(), Some("Usenet (Prowlarr)"));
    assert!(moving.speed_bytes.is_some() && moving.eta_seconds.is_some());
    assert_eq!(
        (moving.seeds, moving.peers, moving.orphan),
        (None, None, false)
    );
    let done = row(DONE);
    assert_eq!(
        (
            done.owner.as_deref(),
            done.owner_source.as_deref(),
            done.status.as_deref()
        ),
        (Some("sonarr"), Some("history"), Some("completed"))
    );
    // The failed job no manager claims is an orphan, as a torrent nobody claims is.
    let failed = rows
        .items
        .iter()
        .find(|d| d.status.as_deref() == Some("failed"))
        .unwrap();
    assert!(failed.orphan && failed.owner.is_none());
    let usenet_rows = downloads::downloads(
        &t.pool,
        &DownloadQuery {
            protocol: Some("usenet".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(usenet_rows.total, 5);
    assert_eq!(
        downloads::downloads(&t.pool, &of("qbittorrent"))
            .await
            .unwrap()
            .total,
        4
    );
    // The journal says which client saw what.
    let events = core_store::events_after(&t.pool, last, 1000).await.unwrap();
    let added_by = |actor: &str| {
        events
            .iter()
            .filter(|e| e.kind == "download_added" && e.actor == actor)
            .count()
    };
    assert_eq!(
        (added_by("sync:qbittorrent"), added_by("sync:sabnzbd")),
        (4, 5)
    );

    // On Activity each download names its own client. A usenet job is done once its client
    // reports it completed.
    let st = state_over(&t.pool, journal.clone(), &[("SABNZBD_URL", SAB)], &out);
    let app = routes::router(st);
    let queue = get_ok(&app, "/api/v1/activity/queue").await;
    let id = format!("q-{}", MOVING.to_ascii_lowercase());
    let subset = get_ok(&app, &format!("/api/v1/activity/queue?ids={id},q-unknown")).await;
    let expected = queue["queue"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == id)
        .unwrap();
    assert_eq!(subset["queue"], serde_json::json!([expected]));
    let empty = get_ok(&app, "/api/v1/activity/queue?ids=q-absent").await;
    assert_eq!(empty["queue"], serde_json::json!([]));
    let ids = [MOVING, DONE, "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA1"]
        .map(|id| format!("q-{}", id.to_ascii_lowercase()));
    let named = get_ok(
        &app,
        &format!("/api/v1/activity/queue?ids={}", ids.join(",")),
    )
    .await;
    let found = |rows: &serde_json::Value, id: &str| {
        rows["queue"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == format!("q-{}", id.to_ascii_lowercase()))
            .cloned()
    };
    assert!(found(&queue, DONE).is_none(), "{queue}");
    let stage_of = |id: &str| {
        let row = found(&named, id).unwrap_or_else(|| panic!("{id} in {named}"));
        (row["stage"].clone(), row["client"].clone())
    };
    assert_eq!(
        stage_of(DONE),
        (serde_json::json!("completed"), serde_json::json!("SABnzbd"))
    );
    assert_eq!(
        stage_of(MOVING),
        (
            serde_json::json!("downloading"),
            serde_json::json!("SABnzbd")
        )
    );
    assert_eq!(
        stage_of("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA1").1,
        serde_json::json!("qBittorrent")
    );

    // One client's pass touches its own rows alone: qBittorrent listing nothing removes its own
    // four and none of SABnzbd's.
    let report = reconcile(&t.pool, &journal, "qbittorrent", Vec::new(), &claims)
        .await
        .unwrap();
    assert_eq!(report.removed, 4);
    assert_eq!(downloads_store::all(&t.pool).await.unwrap().len(), 5);
    // The same picture again from SABnzbd: no write, no event.
    let before = core_store::latest_event_id(&t.pool).await.unwrap();
    let again = reconcile(
        &t.pool,
        &journal,
        sab.id(),
        sab.downloads().await.unwrap(),
        &claims,
    )
    .await
    .unwrap();
    assert_eq!((again.added, again.updated, again.removed), (0, 0, 0));
    assert_eq!(core_store::latest_event_id(&t.pool).await.unwrap(), before);
    // A download is found by the id its manager knows it by, as an act on a manager asks.
    let one = downloads_store::one(&t.pool, &MOVING.to_ascii_lowercase())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(one.client, "sabnzbd");
    // Toward SABnzbd: GETs alone, each in its declared form.
    let sab_calls: Vec<_> = recorded
        .seen
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, u)| u.starts_with(SAB))
        .cloned()
        .collect();
    assert!(!sab_calls.is_empty() && sab_calls.iter().all(|(m, _)| *m == Method::Get));
    t.drop_db().await;
}

/// A usenet job that finished `days` ago.
fn finished(hash: &str, days: i64) -> ClientDownload {
    ClientDownload {
        completed_at: Some(chrono::Utc::now() - chrono::TimeDelta::days(days)),
        ..listed(hash, singularr::engines::Protocol::Usenet, 1.0)
    }
}

/// A configuration slip (a client's variables lost) sets the client's rows aside: every read
/// leaves them out. Nothing is removed or raised. Its return finds them as they were, with
/// no `download_added` and no `download_orphaned`: the owner, the title, the indexer and when
/// each was first seen are kept. A client under a new id takes over the rows of the downloads
/// it lists, with the same.
#[tokio::test]
async fn a_client_the_configuration_stops_listing_keeps_its_downloads_for_its_return() {
    let Some(t) = TestDb::new("slip").await else {
        return;
    };
    use singularr::engines::Protocol::Torrent;
    const A: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA1";
    const B: &str = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB2";
    let journal = Journal::new();
    let title: i64 = sqlx::query_scalar(
        "INSERT INTO titles (ext_key, kind, tmdb_id, title, sort_title)
         VALUES ('tmdb:movie:763215', 'movie', 763215, 'Damsel', 'damsel') RETURNING id",
    )
    .fetch_one(&t.pool)
    .await
    .unwrap();
    // Radarr's queue holds A, its grab history B.
    let mut claims = Claims::default();
    claims.queues.insert(
        "radarr".into(),
        vec![singularr::engines::QueueItem {
            queue_id: 1,
            engine_title_id: Some(500),
            title: "Release".into(),
            download_id: Some(A.into()),
            status: Some("downloading".into()),
            tracked_state: Some("downloading".into()),
            tracked_status: Some("ok".into()),
            messages: vec![],
            indexer: Some("Indexer (Prowlarr)".into()),
        }],
    );
    claims
        .history
        .insert("radarr".into(), HashSet::from([B.to_string()]));
    claims.complete = true;
    let both = || vec![listed(A, Torrent, 0.5), listed(B, Torrent, 1.0)];
    reconcile(&t.pool, &journal, "qbittorrent", both(), &claims)
        .await
        .unwrap();
    // The catalog links A to its title; both were first seen weeks ago.
    sqlx::query("UPDATE downloads SET title_id = $1 WHERE hash = $2")
        .bind(title)
        .bind(A)
        .execute(&t.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE downloads SET first_seen_at = '2026-11-01T00:00:00Z'")
        .execute(&t.pool)
        .await
        .unwrap();
    let kept = |d: &singularr::lifecycle::model::Download| {
        (
            d.hash.clone(),
            d.owner.clone(),
            d.title_id,
            d.indexer.clone(),
            d.first_seen_at.to_rfc3339(),
            d.orphan,
        )
    };
    let mut first: Vec<_> = downloads_store::all(&t.pool)
        .await
        .unwrap()
        .iter()
        .map(kept)
        .collect();
    first.sort();
    assert_eq!(
        first[0],
        (
            A.to_string(),
            Some("radarr".to_string()),
            Some(title),
            Some("Indexer (Prowlarr)".to_string()),
            "2026-11-01T00:00:00+00:00".to_string(),
            false
        )
    );
    let config = |extra: &[(&'static str, &'static str)]| {
        let mut env = BTreeMap::from([
            ("DATABASE_URL", "postgres://x@127.0.0.1:1/x"),
            ("RADARR_URL", RADARR),
        ]);
        env.extend(extra.iter().copied());
        Config::from(&env).unwrap()
    };

    // The slip: QBIT_URL, QBIT_USER and QBIT_PASS come empty. Its rows are set aside with one
    // event. No read sees them.
    let before = core_store::latest_event_id(&t.pool).await.unwrap();
    let report = singularr::api::state::prune_unconfigured(&t.pool, &journal, &config(&[]))
        .await
        .unwrap();
    assert_eq!((report.downloads_set_aside, report.downloads), (2, 0));
    assert_eq!(kinds(&t.pool, before).await, vec!["integrations_pruned"]);
    assert!(downloads_store::all(&t.pool).await.unwrap().is_empty());
    assert!(downloads_store::one(&t.pool, A).await.unwrap().is_none());
    assert!(
        downloads_store::title_queue(&t.pool, title)
            .await
            .unwrap()
            .is_empty()
    );
    let page = downloads::downloads(&t.pool, &DownloadQuery::default())
        .await
        .unwrap();
    assert_eq!(page.total, 0);
    assert_eq!(downloads::counts(&t.pool).await.unwrap().total, 0);
    // A second start in the same state changes nothing more.
    let again = singularr::api::state::prune_unconfigured(&t.pool, &journal, &config(&[]))
        .await
        .unwrap();
    assert!(again.is_empty(), "{again:?}");

    // The return: its rows are back as they were. Radarr imported A (it left the queue) and B
    // is past the grab history read: the stored owners stand. Nothing is raised.
    let with_qbit = [("QBIT_URL", QBIT), ("QBIT_USER", "u"), ("QBIT_PASS", "p")];
    let back = singularr::api::state::prune_unconfigured(&t.pool, &journal, &config(&with_qbit))
        .await
        .unwrap();
    assert!(back.is_empty(), "{back:?}");
    let mut gone = Claims::default();
    gone.history.insert("radarr".into(), HashSet::new());
    gone.complete = true;
    let before = core_store::latest_event_id(&t.pool).await.unwrap();
    let report = reconcile(&t.pool, &journal, "qbittorrent", both(), &gone)
        .await
        .unwrap();
    assert_eq!(
        (report.added, report.orphaned, report.removed),
        (0, 0, 0),
        "{report:?}"
    );
    assert!(kinds(&t.pool, before).await.is_empty());
    let mut now: Vec<_> = downloads_store::all(&t.pool)
        .await
        .unwrap()
        .iter()
        .map(kept)
        .collect();
    now.sort();
    assert_eq!(now, first);

    // A new id for the same client: the rows of the downloads it lists are taken over with
    // what they held. None is added.
    let file =
        format!("[[integration]]\nid = \"seedbox\"\ntype = \"qbittorrent\"\nurl = \"{QBIT}\"\n");
    let renamed = Config::with_instance(
        &BTreeMap::from([
            ("DATABASE_URL", "postgres://x@127.0.0.1:1/x"),
            ("RADARR_URL", RADARR),
        ]),
        Some(("/x/i.toml", file.as_str())),
    )
    .unwrap();
    let report = singularr::api::state::prune_unconfigured(&t.pool, &journal, &renamed)
        .await
        .unwrap();
    assert_eq!(report.downloads_set_aside, 2);
    let before = core_store::latest_event_id(&t.pool).await.unwrap();
    let report = reconcile(
        &t.pool,
        &journal,
        "seedbox",
        vec![listed(A, Torrent, 0.6)],
        &gone,
    )
    .await
    .unwrap();
    assert_eq!((report.added, report.taken_over), (0, 1), "{report:?}");
    assert!(
        !kinds(&t.pool, before)
            .await
            .iter()
            .any(|k| k == "download_added")
    );
    let a = downloads_store::one(&t.pool, A).await.unwrap().unwrap();
    assert_eq!(a.client, "seedbox");
    assert_eq!(
        (kept(&a), a.progress),
        (first[0].clone(), 0.6),
        "the row of A, taken over"
    );
    // B stays set aside under the old id, out of every read.
    assert_eq!(downloads_store::all(&t.pool).await.unwrap().len(), 1);
    let set_aside: i64 =
        sqlx::query_scalar("SELECT count(*) FROM downloads WHERE absent_since IS NOT NULL")
            .fetch_one(&t.pool)
            .await
            .unwrap();
    assert_eq!(set_aside, 1);
    // Rows set aside for longer than the days kept are removed at start.
    sqlx::query("UPDATE downloads SET absent_since = now() - interval '31 days' WHERE absent_since IS NOT NULL")
        .execute(&t.pool)
        .await
        .unwrap();
    let report = singularr::api::state::prune_unconfigured(&t.pool, &journal, &renamed)
        .await
        .unwrap();
    assert_eq!((report.downloads, report.downloads_set_aside), (1, 0));
    t.drop_db().await;
}

/// A usenet client's history is read over a window. A job past the listing's edge is no
/// removal: its row stays while it is inside the window and goes without an event once it is
/// older. A job that comes back inside the window finds its row. A job inside the edge that
/// the listing leaves out was removed.
#[tokio::test]
async fn a_usenet_history_window_moves_without_false_events() {
    let Some(t) = TestDb::new("window").await else {
        return;
    };
    use singularr::engines::{ClientListing, Protocol::Usenet};
    let journal = Journal::new();
    let claims = Claims::default();
    let edge =
        |days: f64| Some(chrono::Utc::now() - chrono::TimeDelta::seconds((days * 86_400.0) as i64));
    // First pass: a job downloading, and four finished 1, 2, 3 and 9 days ago.
    let first = ClientListing {
        downloads: vec![
            listed("Q", Usenet, 0.4),
            finished("J1", 1),
            finished("J2", 2),
            finished("J3", 3),
            finished("J9", 9),
        ],
        finished_since: None,
    };
    let report = reconcile(&t.pool, &journal, "sabnzbd", first, &claims)
        .await
        .unwrap();
    assert_eq!(report.added, 5);
    // The history now holds more than the limit: the edge is the oldest job read, J2. J1 was
    // removed from SABnzbd (its manager took it). J3 is past the edge inside the window, J9
    // past the window.
    let before = core_store::latest_event_id(&t.pool).await.unwrap();
    let cut = ClientListing {
        downloads: vec![listed("Q", Usenet, 0.5), finished("J2", 2)],
        finished_since: edge(2.0),
    };
    let report = reconcile(&t.pool, &journal, "sabnzbd", cut, &claims)
        .await
        .unwrap();
    assert_eq!(
        (report.removed, report.aged, report.added),
        (1, 1, 0),
        "{report:?}"
    );
    assert_eq!(kinds(&t.pool, before).await, vec!["download_removed"]);
    let mut stored: Vec<String> = downloads_store::all(&t.pool)
        .await
        .unwrap()
        .into_iter()
        .map(|d| d.hash)
        .collect();
    stored.sort();
    assert_eq!(stored, ["J2", "J3", "Q"]);
    // The edge moves back: J3 comes back inside the window and finds its row.
    let before = core_store::latest_event_id(&t.pool).await.unwrap();
    let whole = ClientListing {
        downloads: vec![
            listed("Q", Usenet, 0.6),
            finished("J2", 2),
            finished("J3", 3),
        ],
        finished_since: edge(7.0),
    };
    let report = reconcile(&t.pool, &journal, "sabnzbd", whole, &claims)
        .await
        .unwrap();
    assert_eq!((report.added, report.removed), (0, 0), "{report:?}");
    assert!(kinds(&t.pool, before).await.is_empty());
    t.drop_db().await;
}

/// Migration 0019 over rows the schema before it wrote: a qBittorrent row with every column
/// set takes the id of the qBittorrent engine last seen working, keeps every value it had, and
/// is keyed by its client and hash. The portal's view reads it. A database at version 18, as
/// the live one is, takes every later migration in order.
#[tokio::test]
async fn the_download_clients_migration_keeps_the_rows_before_it() {
    let Some(t) = TestDb::bare("m0019").await else {
        return;
    };
    db::MIGRATOR
        .run_to(18, &t.pool)
        .await
        .expect("the migrations before 0019 apply");
    let later: Vec<String> = db::MIGRATOR
        .iter()
        .filter(|m| m.version > 18)
        .map(|m| format!("{} {}", m.version, m.description))
        .collect();
    let pending = db::pending_migrations(&t.pool).await.unwrap();
    assert_eq!(pending, later);
    assert!(pending[0].starts_with("19 "), "{pending:?}");
    for (engine, ok_at) in [
        ("qbit-old", "2026-11-20T00:00:00Z"),
        ("qbit-main", "2026-11-24T00:00:00Z"),
    ] {
        sqlx::query(
            "INSERT INTO engine_state (engine, kind, last_ok_at) VALUES ($1, 'qbittorrent', $2::timestamptz)",
        )
        .bind(engine)
        .bind(ok_at)
        .execute(&t.pool)
        .await
        .unwrap();
    }
    let title: i64 = sqlx::query_scalar(
        "INSERT INTO titles (ext_key, kind, tmdb_id, title, sort_title)
         VALUES ('tmdb:movie:763215', 'movie', 763215, 'Damsel', 'damsel') RETURNING id",
    )
    .fetch_one(&t.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO downloads (hash, name, category, state, progress, size_bytes, added_at,
             completed_at, seeding_seconds, save_path, owner, owner_source, title_id,
             queue_status, queue_state, queue_health, queue_messages, stuck, stuck_reason,
             orphan, orphan_reason, first_seen_at, updated_at, speed_bytes, eta_seconds, seeds,
             peers, indexer)
         VALUES ('147E6690379BCAC2718AAA6A0D4089BFED6737B2', 'Damsel.2024.1080p', 'radarr',
             'downloading', 0.5, 7911404354, '2026-11-14T11:50:14Z', '2026-11-14T13:00:00Z',
             60, '/downloads', 'radarr', 'queue', $1, 'downloading', 'importPending',
             'warning', '[\"Not an upgrade\"]', true, 'Not an upgrade', false, 'none',
             '2026-11-14T11:50:20Z', '2026-11-24T08:00:00Z', 1024, 600, 4, 9,
             'TorrentDownload (Prowlarr)')",
    )
    .bind(title)
    .execute(&t.pool)
    .await
    .unwrap();
    async fn row(pool: &PgPool) -> serde_json::Value {
        sqlx::query_scalar::<_, serde_json::Value>("SELECT to_jsonb(d) FROM downloads d")
            .fetch_one(pool)
            .await
            .unwrap()
    }
    let old = row(&t.pool).await;

    db::migrate(&t.pool).await.expect("0019 applies");
    assert!(db::pending_migrations(&t.pool).await.unwrap().is_empty());
    let mut new = row(&t.pool).await;
    let added: Vec<(String, serde_json::Value)> = [
        "client",
        "protocol",
        "item_id",
        "status",
        "absent_since",
        "content_path",
    ]
    .iter()
    .map(|c| {
        (
            c.to_string(),
            new.as_object_mut().unwrap().remove(*c).unwrap(),
        )
    })
    .collect();
    assert_eq!(new, old, "every value the row had is kept");
    assert_eq!(
        added,
        vec![
            ("client".to_string(), serde_json::json!("qbit-main")),
            ("protocol".to_string(), serde_json::json!("torrent")),
            ("item_id".to_string(), serde_json::Value::Null),
            ("status".to_string(), serde_json::Value::Null),
            ("absent_since".to_string(), serde_json::Value::Null),
            ("content_path".to_string(), serde_json::Value::Null),
        ]
    );
    // The key is the client and the hash: another client can hold the same torrent, the same
    // client cannot hold it twice.
    let insert = |client: &'static str| {
        sqlx::query(
            "INSERT INTO downloads (hash, client, name, state)
             VALUES ('147E6690379BCAC2718AAA6A0D4089BFED6737B2', $1, 'x', 'seed')",
        )
        .bind(client)
        .execute(&t.pool)
    };
    assert!(insert("transmission").await.is_ok());
    assert!(insert("qbit-main").await.is_err());
    // The row reads as before the branch. The portal sees the title on its way.
    let stored = downloads_store::one(&t.pool, "147e6690379bcac2718aaa6a0d4089bfed6737b2")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (
            stored.client.as_str(),
            stored.protocol.as_str(),
            stored.owner.as_deref()
        ),
        ("qbit-main", "torrent", Some("radarr"))
    );
    let state: String =
        sqlx::query_scalar("SELECT state FROM face_availability WHERE tmdb_id = 763215")
            .fetch_one(&t.pool)
            .await
            .unwrap();
    assert_eq!(state, "processing");
    t.drop_db().await;
}

/// The recorded answers of the sync's set: a Radarr, a Sonarr without grabs and a qBittorrent.
fn record_sync_set(recorded: &Recorded) {
    record_radarr(
        recorded,
        RADARR,
        &fixture("radarr_movie.json"),
        &fixture("radarr_moviefile.json"),
    );
    record_sonarr(recorded, &fixture("sonarr_episodefile.json"));
    recorded.answer(
        Method::Get,
        &format!("{SONARR}/api/v3/history"),
        200,
        r#"{"page": 1, "pageSize": 250, "totalRecords": 0, "records": []}"#,
    );
    recorded.answer_with(
        Method::Post,
        "/api/v2/auth/login",
        200,
        "Ok.",
        &[("set-cookie", "SID=test; path=/")],
    );
    recorded.answer(
        Method::Get,
        "/api/v2/torrents/info",
        200,
        &fixture("qbit_torrents.json"),
    );
}

/// After a restart the claims are the ones the last start stored. A download nobody claims is no
/// orphan until every arr was heard again: a downloads pass before that leaves the question open.
#[tokio::test]
async fn a_restart_calls_no_new_orphan_before_every_arr_is_heard() {
    let Some(t) = TestDb::new("sync_unsettled").await else {
        return;
    };
    let recorded = Recorded::new();
    record_sync_set(&recorded);
    let st = state_on(
        &t.pool,
        Journal::new(),
        &[
            ("RADARR_API_KEY", "test-key"),
            ("SONARR_API_KEY", "test-key"),
            ("QBIT_URL", QBIT),
            ("QBIT_PASS", "p"),
            ("SINGULARR_SYNC_JITTER_SECS", "0"),
        ],
        recorded.clone(),
    );
    let run = |key: &'static str| {
        let pool = t.pool.clone();
        async move {
            let ended = runtime::run_and_wait(&pool, key, serde_json::json!({}))
                .await
                .unwrap()
                .unwrap();
            assert!(ended.ok(), "{key}: {ended:?}");
        }
    };
    let (jobs, sync) = start_sync_jobs(&st).await;
    for key in [
        "radarr:queue",
        "sonarr:queue",
        "radarr:history",
        "sonarr:history",
        "qbittorrent:downloads",
    ] {
        run(key).await;
    }
    jobs.stop().await;
    sync.stop();
    let orphans = || async {
        sqlx::query_as::<_, (String, bool)>("SELECT hash, orphan FROM downloads ORDER BY hash")
            .fetch_all(&t.pool)
            .await
            .unwrap()
    };
    let settled = || async {
        sqlx::query_scalar::<_, Option<String>>(
            "SELECT counts->>'ownership_settled' FROM engine_state WHERE engine = 'qbittorrent'",
        )
        .fetch_one(&t.pool)
        .await
        .unwrap()
    };
    assert_eq!(settled().await.as_deref(), Some("true"));
    assert!(orphans().await.iter().any(|(_, orphan)| *orphan));

    // A torrent nobody claims comes while Singularr is down.
    let mut torrents: serde_json::Value =
        serde_json::from_str(&fixture("qbit_torrents.json")).unwrap();
    torrents.as_array_mut().unwrap().push(serde_json::json!({
        "hash": "ffffffffffffffffffffffffffffffffffffff06",
        "name": "Some.Other.Download.2026.1080p-GRP",
        "category": "radarr", "state": "downloading", "progress": 0.2, "size": 1000000000,
        "added_on": 1763800000, "completion_on": -1, "seeding_time": 0,
        "save_path": "/downloads/radarr", "ratio": 0, "tags": "",
        "dlspeed": 1000000, "eta": 800, "num_seeds": 3, "num_leechs": 1
    }));
    recorded.answer(
        Method::Get,
        "/api/v2/torrents/info",
        200,
        &torrents.to_string(),
    );
    // The arrs' passes wait: only the downloads run after the restart.
    sqlx::query("UPDATE job_schedules SET enabled = false WHERE key LIKE '%arr:%'")
        .execute(&t.pool)
        .await
        .unwrap();
    let (jobs, sync) = start_sync_jobs(&st).await;
    run("qbittorrent:downloads").await;
    assert_eq!(settled().await.as_deref(), Some("false"));
    let now = orphans().await;
    let new = now
        .iter()
        .find(|(hash, _)| hash.starts_with("FFFF"))
        .unwrap();
    assert!(!new.1, "no orphan before every arr is heard: {now:?}");
    jobs.stop().await;
    sync.stop();
    t.drop_db().await;
}

/// A queue read replaces the arr's queue rows: an item that left the queue claims nothing more.
#[tokio::test]
async fn a_download_that_leaves_the_queue_loses_its_claim() {
    let Some(t) = TestDb::new("claims_queue").await else {
        return;
    };
    let item = |id: &str, queue_id: i64| singularr::engines::QueueItem {
        queue_id,
        engine_title_id: Some(7),
        title: "A Movie".to_string(),
        download_id: Some(id.to_string()),
        status: Some("downloading".to_string()),
        tracked_state: Some("downloading".to_string()),
        tracked_status: Some("ok".to_string()),
        messages: vec!["One".to_string(), "Two".to_string()],
        indexer: Some("An Indexer".to_string()),
    };
    let ids = ["AAAA".to_string(), "BBBB".to_string()];
    let mut conn = t.pool.acquire().await.unwrap();
    claims::put_queue(&mut conn, "radarr", &[item("AAAA", 1), item("BBBB", 2)])
        .await
        .unwrap();
    let both = claims::of_ids(&t.pool, &["radarr".to_string()], &ids)
        .await
        .unwrap();
    assert_eq!(both.queues["radarr"].len(), 2);
    assert_eq!(both.queues["radarr"][0].messages, vec!["One", "Two"]);
    claims::put_queue(&mut conn, "radarr", &[item("BBBB", 2)])
        .await
        .unwrap();
    let left = claims::of_ids(&t.pool, &["radarr".to_string()], &ids)
        .await
        .unwrap();
    let held: Vec<&str> = left.queues["radarr"]
        .iter()
        .filter_map(|i| i.download_id.as_deref())
        .collect();
    assert_eq!(held, vec!["BBBB"]);
    drop(conn);
    t.drop_db().await;
}

/// A grab is an act: two posts with one key grab once. A grab from a second tab while the first
/// is not confirmed is that act: the release is grabbed once. A read that finds the grab confirms
/// it, among the grab records alone: past a hundred records of other kinds. `release_grabbed`
/// follows. A grab of it then answers with that act and sends nothing: a second grab on purpose
/// asks with `again`. A grab whose answer is lost is unconfirmed: a retry is that act. A double
/// click is one act. A restart mid-send grabs nothing more.
#[tokio::test]
async fn a_grab_is_sent_once_and_confirmed_by_its_read() {
    let Some(t) = TestDb::new("acts_grab").await else {
        return;
    };
    use serde_json::json;
    use singularr::acquire::acts;
    let journal = Journal::new();
    let recorded = Recorded::new();
    let st = acting_managers(&t, &journal, &recorded, &acting_outbound(recorded.clone())).await;
    let acts_running = acts_runtime(&st);
    let app = routes::router(st.clone());
    let path = "/api/v1/titles/movie-763215/grab";
    let grab = json!({"guid": GRAB_GUID, "indexerId": 17}).to_string();
    let again = json!({"guid": GRAB_GUID, "indexerId": 17, "again": true}).to_string();
    let keyed = |key: &'static str| {
        [
            ("x-auth-request-email", "owner@example.com"),
            ("idempotency-key", key),
        ]
    };
    let grabs = || {
        acts_sent(&recorded)
            .iter()
            .filter(|(m, at, _)| *m == Method::Post && at == "/api/v3/release")
            .count()
    };
    // Two posts with one key: one grab, one act. The manager took it: it is sent.
    let (status, _, first) = call(&app, "POST", path, &keyed("g-1"), Some(&grab)).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    let (status, _, same) = call(&app, "POST", path, &keyed("g-1"), Some(&grab)).await;
    assert_eq!(status, StatusCode::OK, "{same}");
    assert_eq!(same["act_id"], first["act_id"]);
    assert_eq!(
        (&first["act"], &first["detail"], &first["state"]),
        (&json!("grab"), &json!(GRAB_NAME), &json!("sent"))
    );
    // A second tab, a key of its own: the first grab holds its release until it is confirmed.
    let (status, _, tab) = call(&app, "POST", path, &keyed("g-2"), Some(&grab)).await;
    assert_eq!(status, StatusCode::OK, "{tab}");
    assert_eq!(tab["act_id"], first["act_id"]);
    assert_eq!(grabs(), 1);
    acts_running.stop().await;
    // Nothing is journaled as grabbed before a read finds the grab.
    assert!(bodies_of(&t.pool, "release_grabbed").await.is_empty());
    // The grab records alone are read: past a hundred import records the grab is found.
    let other: Vec<serde_json::Value> = (0..120)
        .map(|i| {
            json!({"id": 9000 + i, "movieId": 500, "eventType": "downloadFolderImported",
                        "date": "2026-11-26T12:00:00Z", "sourceTitle": "Other.Release.mkv"})
        })
        .collect();
    recorded.answer(
        Method::Get,
        &format!(
            "{RADARR}/api/v3/history?page=1&pageSize=100&sortKey=date&sortDirection=descending"
        ),
        200,
        &json!({"page": 1, "pageSize": 100, "totalRecords": 120, "records": other}).to_string(),
    );
    let grabbed_at = chrono::Utc::now().to_rfc3339();
    recorded.answer(
        Method::Get,
        &format!(
            "{RADARR}/api/v3/history?page=1&pageSize=100&sortKey=date&sortDirection=descending&eventType=1"
        ),
        200,
        &json!({"page": 1, "pageSize": 100, "totalRecords": 1, "records": [
            {"id": 77001, "movieId": 500, "eventType": "grabbed", "date": grabbed_at,
             "sourceTitle": GRAB_NAME, "downloadId": "Release-46", "data": {"guid": GRAB_GUID, "indexer": "Torrenting (Prowlarr)"}}
        ]})
        .to_string(),
    );
    let outbox = st.outbox();
    let taken = first["act_id"].as_i64().unwrap();
    assert_eq!(outbox.confirm(taken, 1, 1).await.unwrap(), "Confirmed");
    let state_url = format!("/api/v1/acts/{taken}");
    let title = title_with_tmdb(&t.pool, 763215).await;
    sqlx::query("INSERT INTO downloads(client, hash, name, state, status, owner, title_id) VALUES ('client-a', 'RELEASE-46', 'one', 'downloading', 'downloading', 'sonarr', $1)")
        .bind(title).execute(&t.pool).await.unwrap();
    assert!(get_ok(&app, &state_url).await.get("download").is_none());
    sqlx::query("UPDATE downloads SET owner = 'radarr' WHERE hash = 'RELEASE-46'")
        .execute(&t.pool)
        .await
        .unwrap();
    assert_eq!(
        get_ok(&app, &state_url).await["download"],
        json!({"client": "client-a", "status": "downloading"})
    );
    sqlx::query("INSERT INTO downloads(client, hash, name, state, status, owner, title_id) VALUES ('client-b', 'RELEASE-46', 'another', 'paused', NULL, 'radarr', $1)")
        .bind(title).execute(&t.pool).await.unwrap();
    assert!(get_ok(&app, &state_url).await.get("download").is_none());
    // A removed client no longer makes the current download ambiguous. A missing status
    // on the remaining row still cannot supply a status for the grab.
    sqlx::query("UPDATE downloads SET absent_since = now() WHERE client = 'client-b' AND hash = 'RELEASE-46'")
        .execute(&t.pool).await.unwrap();
    assert_eq!(
        get_ok(&app, &state_url).await["download"],
        json!({"client": "client-a", "status": "downloading"})
    );
    sqlx::query(
        "UPDATE downloads SET status = NULL WHERE client = 'client-a' AND hash = 'RELEASE-46'",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    assert!(get_ok(&app, &state_url).await.get("download").is_none());
    let grabbed = bodies_of(&t.pool, "release_grabbed").await;
    assert_eq!(grabbed.len(), 1);
    assert_eq!(
        (
            &grabbed[0]["act"],
            &grabbed[0]["release"],
            &grabbed[0]["title"],
            &grabbed[0]["confirmed"]["history"]
        ),
        (
            &json!(taken),
            &json!(GRAB_NAME),
            &json!("Damsel"),
            &json!(77001)
        )
    );
    let page = get_ok(&app, "/api/v1/journal?kind=release.grabbed").await;
    assert!(page.to_string().contains("Grabbed by Radarr"), "{page}");
    // The first request again, under its key: that act as it stands.
    let (status, _, replay) = call(&app, "POST", path, &keyed("g-1"), Some(&grab)).await;
    assert_eq!(status, StatusCode::OK, "{replay}");
    assert_eq!(
        (&replay["act_id"], &replay["earlier"], &replay["state"]),
        (&first["act_id"], &json!(false), &json!("confirmed"))
    );
    // Grabbed within the last day: the answer is that act, nothing is sent.
    let acts_running = acts_runtime(&st);
    let (status, _, earlier) = call(&app, "POST", path, &keyed("g-3"), Some(&grab)).await;
    assert_eq!(status, StatusCode::OK, "{earlier}");
    assert_eq!(
        (&earlier["act_id"], &earlier["earlier"], &earlier["state"]),
        (&first["act_id"], &json!(true), &json!("confirmed"))
    );
    assert!(earlier["confirmed_at"].is_string());
    assert_eq!(grabs(), 1, "nothing sent");
    // A second grab on purpose. Its answer is lost: unconfirmed. A retry is that act.
    recorded.fail_once(
        Method::Post,
        &format!("{RADARR}/api/v3/release"),
        "connection reset by peer",
    );
    let (status, _, lost) = call(&app, "POST", path, &keyed("g-4"), Some(&again)).await;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT, "{lost}");
    assert_eq!(lost["code"], "singularr.unconfirmed");
    assert_ne!(lost["act"], first["act_id"]);
    let (status, _, retry) = call(&app, "POST", path, &keyed("g-5"), Some(&again)).await;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT, "{retry}");
    assert_eq!(retry["act"], lost["act"]);
    assert_eq!(grabs(), 2, "the retry grabbed nothing");
    acts_running.stop().await;
    // Its read finds the release in the queue: confirmed.
    recorded.answer(
        Method::Get,
        &format!("{RADARR}/api/v3/queue"),
        200,
        &queue_page(&[queue_record(77, 500, GRAB_NAME, "ABC123")]),
    );
    let unknown = lost["act"].as_i64().unwrap();
    assert_eq!(outbox.confirm(unknown, 1, 1).await.unwrap(), "Confirmed");
    assert_eq!(bodies_of(&t.pool, "release_grabbed").await.len(), 2);
    // A double click: two keys, one release, one act.
    let damsel = title_with_tmdb(&t.pool, 763215).await;
    let release = st
        .engines
        .searches
        .found(&format!("{damsel}:radarr:500:0"), GRAB_GUID, 17)
        .unwrap();
    let ask = |key: &str| {
        let mut act = acts::grab(
            "radarr",
            "Radarr",
            acts::title_json(damsel, "movie", Some(763215), "Damsel", Some(2024)),
            500,
            &release,
            "user:owner@example.com",
            false,
        );
        act.key = format!("api:user:owner@example.com:{key}");
        act
    };
    let mut tx = journal.begin(&t.pool).await.unwrap();
    let one = outbox.enqueue(&mut tx, ask("click-1")).await.unwrap();
    let two = outbox.enqueue(&mut tx, ask("click-2")).await.unwrap();
    tx.commit().await.unwrap();
    assert!(
        matches!(&two, singularr::core::outbox::Enqueued::Open(open) if open.id == one.act().id),
        "{two:?}"
    );
    // A restart mid-send: the act is sending and its job's lease ran out. It is unconfirmed,
    // never sent again.
    let restarted = one.act().id;
    sqlx::query("UPDATE acts SET state = 'sending', attempts = 1, sent_at = now() WHERE id = $1")
        .bind(restarted)
        .execute(&t.pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE jobs SET state = 'running', attempts = 1, locked_by = 'gone',
                locked_until = now() - interval '1 second', started_at = now()
         WHERE kind = 'act.send' AND (payload->>'act')::bigint = $1",
    )
    .bind(restarted)
    .execute(&t.pool)
    .await
    .unwrap();
    let acts_running = acts_runtime(&st);
    acts_rest(&t.pool).await;
    acts_running.stop().await;
    let after = singularr::core::outbox::act(&t.pool, restarted)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (after.state.as_str(), after.error_class.as_deref()),
        ("unknown", Some("unrecorded"))
    );
    assert_eq!(grabs(), 2, "nothing more was grabbed");
    t.drop_db().await;
}
