//! Requests: the Seerr pass with the gate and the cleanup, discover, a site's accounts, the intents.
use super::*;

/// The passes of the media servers and the Seerr sites are jobs of the runtime (B9c). The media
/// server's pass and a site's requests are listed with the ids and intervals of their loops. A
/// site's accounts and its discover lists have schedules of their own that are not listed, as the
/// requests loop read them. A media server that does not answer fails its job and writes a
/// failed pass row. The discover lists of a fresh marker are not read again: the next run comes
/// as they expire.
#[tokio::test]
async fn the_server_and_seerr_passes_run_as_jobs() {
    let Some(t) = TestDb::new("sync_jobs_sites").await else {
        return;
    };
    let recorded = Recorded::new();
    let requests: serde_json::Value =
        serde_json::from_str(&fixture("seerr_requests.json")).unwrap();
    // The job reads the requests in pages of 100, as the loop did.
    record_seerr(&recorded, &requests, 100);
    recorded.answer(Method::Get, "/ratings", 404, "{}");
    recorded.answer(
        Method::Get,
        &format!("{SEERR}/api/v1/user?take=100&skip=0"),
        200,
        &fixture("seerr_users.json"),
    );
    let st = state_on(
        &t.pool,
        Journal::new(),
        &[
            ("SEERR_API_KEY", "test-key"),
            ("PLEX_URL", PLEX),
            ("PLEX_TOKEN", "plex-token"),
            ("SINGULARR_SYNC_JITTER_SECS", "0"),
        ],
        recorded.clone(),
    );
    let schedules = runtime_jobs::schedules(&st.config, &st.settings, Some(&st.engines));
    let keys: Vec<(&str, &str, u64, bool)> = schedules
        .iter()
        .filter(|s| s.integration.is_some())
        .map(|s| {
            (
                s.key.as_str(),
                s.kind.as_str(),
                s.every.as_secs(),
                runtime_jobs::listed(&s.key).is_some(),
            )
        })
        .collect();
    assert_eq!(
        keys,
        vec![
            ("plex:server", "server.pass", 3600, true),
            ("plex:plays", "player.history", 900, true),
            ("seerr:requests", "requests.pass", 300, true),
            ("seerr:accounts", "requests.accounts", 300, false),
            ("seerr:discover", "requests.discover", 1800, false),
            ("seerr:ratings", "requests.ratings", 120, true),
        ]
    );
    let passes = st.engines.passes(true);
    for pass in [("plex", "server"), ("seerr", "requests")] {
        assert!(passes.contains(&(pass.0.to_string(), pass.1)), "{pass:?}");
    }

    let (jobs, sync) = start_sync_jobs(&st).await;
    let run = |key: &'static str| {
        let pool = t.pool.clone();
        async move {
            runtime::run_and_wait(&pool, key, serde_json::json!({}))
                .await
                .unwrap()
                .unwrap()
        }
    };
    for key in [
        "seerr:requests",
        "seerr:accounts",
        "seerr:discover",
        "seerr:ratings",
    ] {
        let ended = run(key).await;
        assert!(ended.ok(), "{key}: {ended:?}");
    }
    let server = run("plex:server").await;
    assert!(!server.ok(), "{server:?}");
    assert_eq!(
        pass_rows(&t.pool).await,
        vec![
            ("plex".to_string(), "server".to_string(), false),
            ("seerr".to_string(), "requests".to_string(), true)
        ]
    );
    let accounts: i64 = sqlx::query_scalar("SELECT count(*) FROM seerr_users")
        .fetch_one(&t.pool)
        .await
        .unwrap();
    assert!(accounts > 0);
    assert!(
        claims::marked_at(&t.pool, "seerr", "discover.at")
            .await
            .unwrap()
            .is_some()
    );
    // A second run within the lists' life reads nothing.
    let discover_calls = || {
        recorded
            .urls_seen()
            .iter()
            .filter(|u| u.contains("/api/v1/discover"))
            .count()
    };
    let before = discover_calls();
    assert!(before > 0);
    let again = run("seerr:discover").await;
    assert_eq!(again.detail.as_deref(), Some("Lists fresh"));
    let next_in: f64 = sqlx::query_scalar(
        "SELECT EXTRACT(EPOCH FROM next_run_at - now())::float8 FROM job_schedules
         WHERE key = 'seerr:discover'",
    )
    .fetch_one(&t.pool)
    .await
    .unwrap();
    assert!(
        (1700.0..=1800.0).contains(&next_in),
        "the next run comes as the lists expire: {next_in}"
    );
    assert_eq!(discover_calls(), before);

    let app = routes::router(st.clone());
    let owner: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
    let (status, _, panel) = call(&app, "GET", "/api/v1/jobs", &owner, None).await;
    assert_eq!(status, StatusCode::OK, "{panel}");
    let listed: Vec<(String, u64, String)> = panel["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|j| j["integration"].is_string())
        .map(|j| {
            (
                j["id"].as_str().unwrap().to_string(),
                j["every"].as_u64().unwrap(),
                j["lastResult"].as_str().unwrap_or_default().to_string(),
            )
        })
        .collect();
    assert_eq!(
        listed,
        vec![
            ("plex:server".to_string(), 3600, "failed".to_string()),
            ("seerr:ratings".to_string(), 120, "ok".to_string()),
            ("seerr:requests".to_string(), 300, "ok".to_string()),
        ]
    );
    let (status, _, started) = call(
        &app,
        "POST",
        "/api/v1/integrations/seerr/sync",
        &owner,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{started}");
    assert_eq!(
        started["jobs"],
        serde_json::json!([
            "seerr:requests",
            "seerr:accounts",
            "seerr:discover",
            "seerr:ratings"
        ])
    );
    jobs.stop().await;
    sync.stop();
    assert_eq!(
        st.engines.forget_other_passes(&t.pool, true).await.unwrap(),
        0
    );
    t.drop_db().await;
}

/// A notice that comes while the intents' job runs asks for one run after it: a notice late in a
/// run does not wait for the schedule. More notices in that run ask for nothing more.
#[tokio::test]
async fn a_notice_during_an_intents_run_asks_for_one_run_after_it() {
    let Some(t) = TestDb::new("intents_follow").await else {
        return;
    };
    use singularr::requests::intents;
    let st = state_with(&t.pool, Journal::new(), &[]);
    runtime::Runtime::reconcile(
        &t.pool,
        &runtime_jobs::schedules(&st.config, &st.settings, None),
    )
    .await
    .unwrap();
    // A run of the intents' job is on.
    let first = runtime::run_after(&t.pool, intents::JOB, serde_json::json!({}))
        .await
        .unwrap()
        .unwrap();
    sqlx::query(
        "UPDATE jobs SET state = 'running', locked_by = 'test', started_at = now(),
                locked_until = now() + interval '1 minute'
         WHERE id = $1",
    )
    .bind(first)
    .execute(&t.pool)
    .await
    .unwrap();
    let queued = || {
        let pool = t.pool.clone();
        async move {
            sqlx::query_scalar::<_, i64>(
                "SELECT id FROM jobs WHERE schedule_key = $1 AND state = 'queued'",
            )
            .bind(intents::JOB)
            .fetch_all(&pool)
            .await
            .unwrap()
        }
    };
    let trigger = intents::Trigger::new(t.pool.clone());
    let follow = trigger
        .notice()
        .await
        .expect("a run is on: one run after it is asked for");
    assert!(
        trigger.notice().await.is_none(),
        "one run after it, whatever the notices"
    );
    assert!(
        queued().await.is_empty(),
        "nothing queued while the run is on"
    );
    // The run ends: the run after it is queued.
    sqlx::query(
        "UPDATE jobs SET state = 'done', locked_by = NULL, locked_until = NULL,
                finished_at = now()
         WHERE id = $1",
    )
    .bind(first)
    .execute(&t.pool)
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(10), follow)
        .await
        .expect("the run after it is asked for once the run ends")
        .unwrap();
    let next = queued().await;
    assert_eq!(next.len(), 1);
    assert!(next[0] > first);
    t.drop_db().await;
}

#[tokio::test]
async fn seerr_requests_become_rows_with_the_gate_and_the_cleanup() {
    let Some(t) = TestDb::new("requests").await else {
        return;
    };
    let journal = Journal::new();
    let recorded = Recorded::new();
    recorded_catalog(&t.pool, &journal, &recorded).await;
    let before = core_store::latest_event_id(&t.pool).await.unwrap();

    let requests: serde_json::Value =
        serde_json::from_str(&fixture("seerr_requests.json")).unwrap();
    record_seerr(&recorded, &requests, 3);
    let out = outbound(recorded.clone());
    let site = seerr_site(&out);
    let config = PassConfig {
        page_size: 3,
        lookups: 250,
    };
    let (ok, report) = requests_pass(&t.pool, &journal, &site, config)
        .await
        .unwrap();
    assert_eq!(ok.version.as_deref(), Some("2.7.3"));
    assert_eq!((report.listed, report.added, report.removed), (8, 8, 0));
    assert!(!report.removals_held, "the pass read every request");
    assert_eq!(report.lookups, 8);
    assert_eq!(ok.counts["requests_on_site"], 8);
    let first = kinds(&t.pool, before).await;
    assert_eq!(count(&first, "request_added"), 8);
    assert_eq!(first.len(), 8);
    assert!(
        recorded.methods_seen().iter().all(|m| *m == Method::Get),
        "only GET went to Seerr"
    );

    // No address is kept anywhere: not in the rows, not in the journal.
    let addresses: i64 =
        sqlx::query_scalar("SELECT count(*) FROM requests WHERE requested_by LIKE '%@%'")
            .fetch_one(&t.pool)
            .await
            .unwrap();
    assert_eq!(addresses, 0);
    let events = core_store::events_after(&t.pool, before, 100)
        .await
        .unwrap();
    assert!(events.iter().all(|e| !e.body.to_string().contains('@')));

    let rules = request_rules();
    let page = requests_service::list(&t.pool, &rules, &RequestQuery::default())
        .await
        .unwrap();
    assert_eq!(page.total, 8);
    let c = &page.counts;
    assert_eq!(
        (
            c.all,
            c.pending,
            c.processing,
            c.available,
            c.declined,
            c.removed
        ),
        (8, 2, 2, 2, 1, 1)
    );
    assert_eq!(page.items[0].seerr_id, 2031, "newest first");
    let by = |id: i64| page.items.iter().find(|r| r.seerr_id == id).unwrap();

    let black_mirror = by(2031);
    assert_eq!(black_mirror.title.as_deref(), Some("Black Mirror"));
    assert_eq!(black_mirror.year, Some(2011));
    assert_eq!(
        black_mirror.poster_url.as_deref(),
        Some("https://image.tmdb.org/t/p/w342/bm-poster.jpg")
    );
    assert_eq!(black_mirror.gate.result, "trim");
    assert_eq!(black_mirror.gate.approved, vec![1, 2]);
    assert_eq!(black_mirror.gate.declined, vec![3, 4]);
    assert!(!black_mirror.cleanup.applies, "nothing is in yet");
    assert!(!black_mirror.owner);

    let life = by(2019);
    assert!(life.owner);
    assert_eq!(life.gate.result, "exempt");
    assert_eq!(life.status, "processing");
    assert!(!life.cleanup.applies);

    assert_eq!(
        by(2010).title_id,
        Some(title_with_tmdb(&t.pool, 333371).await),
        "linked by TMDB id"
    );
    let shoresy = by(1990);
    assert_eq!(
        shoresy.title_id,
        Some(title_with_tvdb(&t.pool, 414443).await),
        "linked by TVDB id when the TMDB id is not in the catalog"
    );
    assert!(shoresy.cleanup.applies);
    assert_eq!(
        shoresy.cleanup.leaves_if_unplayed.unwrap().to_rfc3339(),
        "2027-01-17T19:04:00+00:00"
    );
    assert_eq!(by(1970).requested_by, "user 9");
    assert_eq!(by(1960).status, "removed");
    assert_eq!(
        by(1960).poster_url,
        None,
        "an image path that is not TMDB's is dropped"
    );
    assert!(by(1960).backdrop_url.is_some());
    assert_eq!(by(2030).gate.result, "not_gated", "4K is not gated");
    let mut people: Vec<&str> = page.people.iter().map(|p| p.name.as_str()).collect();
    people.sort_unstable();
    assert_eq!(
        people,
        vec!["homeowner", "jun.park", "maple.reed", "user 9"]
    );
    assert!(page.people.iter().any(|p| p.name == "homeowner" && p.owner));

    // Filters.
    let query = |status: Option<&str>, person: Option<&str>, kind: Option<&str>| RequestQuery {
        status: status.map(str::to_string),
        person: person.map(str::to_string),
        kind: kind.map(str::to_string),
        ..RequestQuery::default()
    };
    let list = |q: RequestQuery| {
        let pool = t.pool.clone();
        let rules = rules.clone();
        async move { requests_service::list(&pool, &rules, &q).await.unwrap() }
    };
    assert_eq!(list(query(Some("pending"), None, None)).await.total, 2);
    let some = list(query(Some("pending,declined"), None, None)).await;
    assert_eq!(some.total, 3);
    assert_eq!(some.counts.all, 8, "the counts leave the status filter out");
    assert_eq!(list(query(None, Some("Maple.Reed"), None)).await.total, 2);
    assert_eq!(list(query(None, None, Some("tv"))).await.total, 3);
    assert!(
        requests_service::list(&t.pool, &rules, &query(Some("waiting"), None, None))
            .await
            .is_err()
    );

    // The second pass: one request moved on, one is gone from the site, and no title is looked
    // up again.
    let looked_up = lookups(&recorded);
    let mut next = requests.clone();
    let results = next["results"].as_array_mut().unwrap();
    results[0]["status"] = serde_json::json!(2);
    results[0]["media"]["status"] = serde_json::json!(3);
    results.retain(|r| r["id"] != 1960);
    record_seerr(&recorded, &next, 3);
    let mark = core_store::latest_event_id(&t.pool).await.unwrap();
    let (_, report) = requests_pass(&t.pool, &journal, &site, config)
        .await
        .unwrap();
    assert_eq!(
        (report.status_changed, report.removed, report.added),
        (1, 1, 0)
    );
    assert_eq!(
        kinds(&t.pool, mark).await,
        vec!["request_status_changed", "request_removed"]
    );
    let moved = core_store::events_after(&t.pool, mark, 10).await.unwrap();
    assert_eq!(moved[0].body["from"], "pending");
    assert_eq!(moved[0].body["to"], "processing");
    assert_eq!(moved[0].body["title"], "Black Mirror");
    assert_eq!(
        lookups(&recorded),
        looked_up,
        "each title is looked up once"
    );

    // A pass that reads the same: nothing changes and nothing is journaled.
    let mark = core_store::latest_event_id(&t.pool).await.unwrap();
    let (_, report) = requests_pass(&t.pool, &journal, &site, config)
        .await
        .unwrap();
    assert!(!report.changed());
    assert_eq!(core_store::latest_event_id(&t.pool).await.unwrap(), mark);

    // The routes.
    let app = routes::router(state(&t.pool, journal.clone()));
    let session: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
    // The list is the Requests page's (`api::pages`); its shape is proven in
    // `the_pages_answer_in_the_shapes_of_their_samples`.
    let (status, _, body) = call(&app, "GET", "/api/v1/requests", &session, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let listed = body["requests"].as_array().unwrap();
    assert_eq!(
        listed.iter().filter(|r| r["status"] == "requested").count(),
        1,
        "the one pending request waits for a decision"
    );
    let id = by(2031).id;
    assert!(listed.iter().any(|r| r["id"] == format!("r-{id}")));
    let (status, _, detail) = call(
        &app,
        "GET",
        &format!("/api/v1/requests/{id}"),
        &session,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["seerr_id"], 2031);
    assert_eq!(detail["status"], "processing");
    assert!(detail["related"].is_array());
    let (status, _, _) = call(&app, "GET", "/api/v1/requests/424242", &session, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = call(&app, "GET", "/api/v1/requests", &[], None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    t.drop_db().await;
}

#[tokio::test]
async fn discover_marks_what_the_library_holds() {
    let Some(t) = TestDb::new("discover").await else {
        return;
    };
    let journal = Journal::new();
    let recorded = Recorded::new();
    recorded_catalog(&t.pool, &journal, &recorded).await;
    let requests: serde_json::Value =
        serde_json::from_str(&fixture("seerr_requests.json")).unwrap();
    record_seerr(&recorded, &requests, 100);
    let out = outbound(recorded.clone());
    let site = seerr_site(&out);
    requests_pass(&t.pool, &journal, &site, PassConfig::default())
        .await
        .unwrap();
    // A download in progress for the title the catalog holds no file of.
    let wanted = title_with_tmdb(&t.pool, 999001).await;
    sqlx::query(
        "INSERT INTO downloads (client, hash, name, state, progress, title_id)
         VALUES ('qbittorrent', 'DDDD', 'A.Movie.Not.Yet.Held.2027.1080p.WEB-DL-GRP', 'downloading', 0.5, $1)",
    )
    .bind(wanted)
    .execute(&t.pool)
    .await
    .unwrap();

    let cache = DiscoverCache::default();
    let sites = vec![site.clone()];
    singularr::metadata::store::put(
        &t.pool,
        "/movie/333371?append_to_response=credits",
        Some(&serde_json::json!({"id":333371,"vote_average":8.83,"vote_count":410})),
    )
    .await
    .unwrap();
    let answer = discover(&t.pool, &sites, &cache, &DiscoverQuery::default())
        .await
        .unwrap();
    assert_eq!(answer.site.as_deref(), Some("plex"));
    assert_eq!(answer.lists.len(), 4);
    let trending = &answer.lists[0];
    assert_eq!(trending.total, 10000);
    assert!(trending.error.is_none() && !trending.stale);
    let status = |title: &str| {
        trending
            .items
            .iter()
            .find(|i| i.title == title)
            .map(|i| i.library_status.clone())
            .unwrap()
    };
    assert_eq!(trending.items.len(), 4, "the person is left out");
    assert_eq!(status("10 Cloverfield Lane"), "in_library");
    let reading = trending.items[0]
        .rating_sources
        .iter()
        .find(|r| r.source == "tmdb")
        .unwrap();
    assert_eq!(
        (reading.via.as_str(), reading.score, reading.votes),
        ("tmdb", 8.83, Some(410))
    );
    assert_eq!(status("A Movie Not Yet Held"), "downloading");
    assert_eq!(status("Black Mirror"), "requested");
    assert_eq!(status("Nobody Asked For This"), "none");
    assert_eq!(
        trending.items[0].poster_url.as_deref(),
        Some("https://image.tmdb.org/t/p/w342/cloverfield-poster.jpg")
    );
    let shows = &answer.lists[2];
    assert_eq!(shows.items[0].title, "1883");
    assert!(shows.items[0].title_id.is_some(), "Sonarr holds 1883");

    // Within 30 minutes the lists come from the cache.
    let asked = |recorded: &Recorded| {
        recorded
            .urls_seen()
            .iter()
            .filter(|u| u.contains("/discover/"))
            .count()
    };
    let once = asked(&recorded);
    let again = discover(
        &t.pool,
        &sites,
        &cache,
        &DiscoverQuery {
            list: Some("trending".into()),
            page: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(again.lists.len(), 1);
    assert_eq!(asked(&recorded), once);
    assert!(
        discover(
            &t.pool,
            &sites,
            &cache,
            &DiscoverQuery {
                list: Some("charts".into()),
                page: None,
            },
        )
        .await
        .is_err()
    );
    // Without a site every list says why it is empty.
    let none = discover(
        &t.pool,
        &[],
        &DiscoverCache::default(),
        &DiscoverQuery::default(),
    )
    .await
    .unwrap();
    assert!(
        none.lists
            .iter()
            .all(|l| l.items.is_empty() && l.error.is_some())
    );
    t.drop_db().await;
}

#[tokio::test]
async fn the_accounts_of_a_site_are_read_without_addresses() {
    let Some(t) = TestDb::new("seerrusers").await else {
        return;
    };
    let recorded = Recorded::new();
    recorded.answer(
        Method::Get,
        &format!("{SEERR}/api/v1/user?take=100&skip=0"),
        200,
        &fixture("seerr_users.json"),
    );
    let out = outbound(recorded.clone());
    let site = seerr_site(&out);
    let report =
        singularr::requests::sync::users_pass(&t.pool, &Journal::new(), &site, &request_rules())
            .await
            .unwrap();
    assert_eq!((report.read, report.unreadable), (3, 1));
    assert!(!report.complete, "an unreadable account keeps the others");
    let rows: Vec<(i64, String, Option<i64>, bool)> = sqlx::query_as(
        "SELECT seerr_user_id, display_name, plex_id, is_owner FROM seerr_users ORDER BY seerr_user_id",
    )
    .fetch_all(&t.pool)
    .await
    .unwrap();
    assert_eq!(
        rows,
        vec![
            (1, "Owner Account".to_string(), Some(1_000_001), true),
            (7, "brightfriend".to_string(), Some(1_000_007), false),
            (9, "Local Only".to_string(), None, false),
        ]
    );
    let all: String =
        sqlx::query_scalar("SELECT string_agg(row_to_json(u)::text, ' ') FROM seerr_users u")
            .fetch_one(&t.pool)
            .await
            .unwrap();
    assert!(!all.contains('@'), "no address is stored: {all}");
    assert_eq!(recorded.methods_seen(), vec![Method::Get]);
    t.drop_db().await;
}

#[tokio::test]
async fn rows_of_an_integration_the_configuration_no_longer_lists_are_removed() {
    let Some(t) = TestDb::new("prune").await else {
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
    let policy = Arc::new(ActivePolicy::builtin());
    let deps = deps(&t.pool, &journal, engines.clone(), &policy);
    titles_pass(&deps, &engine, true).await.unwrap();
    let before = core_store::latest_event_id(&t.pool).await.unwrap();
    let config = |extra: &[(&'static str, &'static str)]| {
        let mut env = BTreeMap::from([("DATABASE_URL", "postgres://x@127.0.0.1:1/x")]);
        env.extend(extra.iter().copied());
        Config::from(&env).unwrap()
    };

    // The configuration still lists Radarr, under a name: nothing goes, the library is named.
    let listed = config(&[("RADARR_URL", RADARR), ("RADARR_NAME", "Movies HD")]);
    let report = singularr::api::state::prune_unconfigured(&t.pool, &journal, &listed)
        .await
        .unwrap();
    assert!(report.is_empty(), "{report:?}");
    singularr::api::state::sync_libraries(&t.pool, &listed)
        .await
        .unwrap();
    let libraries = catalog::libraries(&t.pool).await.unwrap();
    assert_eq!(libraries.len(), 1);
    assert_eq!(
        (
            libraries[0].id.as_str(),
            libraries[0].name.as_str(),
            libraries[0].kind.as_deref(),
            libraries[0].integration.as_deref()
        ),
        ("radarr", "Movies HD", Some("movie"), Some("radarr"))
    );
    // An empty configuration removes nothing: it is more likely a missing .env.
    let indexers = config(&[
        ("PROWLARR_URL", "http://indexers:9696"),
        ("PROWLARR_API_KEY", "test-indexers"),
    ]);
    let unchanged = singularr::api::state::prune_unconfigured(&t.pool, &journal, &indexers)
        .await
        .unwrap();
    assert!(unchanged.is_empty());
    let empty = singularr::api::state::prune_unconfigured(&t.pool, &journal, &config(&[]))
        .await
        .unwrap();
    assert!(empty.is_empty());

    // Radarr is no longer listed: its rows go, with one event, and the journal keeps the rest.
    let report = singularr::api::state::prune_unconfigured(
        &t.pool,
        &journal,
        &config(&[("SONARR_URL", SONARR)]),
    )
    .await
    .unwrap();
    assert_eq!(report.catalog.engines, vec!["radarr"]);
    assert_eq!((report.catalog.titles, report.catalog.copies), (3, 2));
    assert_eq!(report.catalog.libraries, 1);
    let all = catalog::titles(&t.pool, &lanes(), &TitleQuery::default())
        .await
        .unwrap();
    assert_eq!(all.total, 0);
    assert!(catalog::libraries(&t.pool).await.unwrap().is_empty());
    let events = kinds(&t.pool, before).await;
    assert_eq!(events, vec!["integrations_pruned".to_string()]);
    assert_eq!(count(&kinds(&t.pool, 0).await, "title_added"), 3);
    t.drop_db().await;
}

#[tokio::test]
async fn approved_4k_movies_preview_only_the_selected_manager_once() {
    use serde_json::{Value, json};
    let Some(t) = TestDb::new("approval4k").await else {
        return;
    };
    let out = Recorded::new();
    let st = state_on(
        &t.pool,
        Journal::new(),
        &[
            ("SEERR_API_KEY", "test-key"),
            ("RADARR_API_KEY", "test-key"),
        ],
        out.clone(),
    );
    let library = &st
        .config
        .arrs
        .iter()
        .find(|a| a.id == "radarr")
        .unwrap()
        .library;
    sqlx::query("INSERT INTO libraries(id,name) VALUES ($1,'Movies') ON CONFLICT DO NOTHING")
        .bind(library)
        .execute(&t.pool)
        .await
        .unwrap();
    let title: i64 = sqlx::query_scalar(
        "INSERT INTO titles(ext_key,kind,tmdb_id,title,sort_title)
         VALUES ('movie:tmdb:603','movie',603,'North Pier','North Pier') RETURNING id",
    )
    .fetch_one(&t.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO title_engines(engine,engine_title_id,title_id,library_id,profile,path)
        VALUES ('radarr',31,$1,$2,'HD','/films/uhd-other/North'),
               ('second',31,$1,$2,'Cinema','/films/uhd/North')",
    )
    .bind(title)
    .bind(library)
    .execute(&t.pool)
    .await
    .unwrap();
    let row = |id: i64, movie: i64, status: i32, media: i32| {
        json!({
            "id":id,"type":"movie","createdAt":"2026-01-01T00:00:00Z","is4k":true,
            "status":status,"media":{"tmdbId":movie,"status":5,"status4k":media},
            "requestedBy":{"id":7,"displayName":"Viewer"}
        })
    };
    let mut items = vec![
        row(1, 603, 2, 3),
        row(2, 603, 1, 2),
        row(3, 603, 1, 2),
        row(4, 603, 1, 2),
        row(5, 603, 1, 2),
        row(6, 604, 1, 2),
        row(7, 603, 1, 2),
        row(8, 603, 1, 2),
    ];
    items[2]["is4k"] = json!(false);
    items[3]["type"] = json!("tv");
    items[6]["is4k"] = json!(false);
    let run = |items: Vec<Value>| {
        let pool = t.pool.clone();
        record_seerr(&out, &json!({"results":items}), 100);
        async move {
            let result = runtime::run_and_wait(&pool, "seerr:requests", json!({}))
                .await
                .unwrap()
                .unwrap();
            assert!(result.ok(), "{result:?}");
        }
    };
    let previews = || async {
        sqlx::query_scalar::<_,Value>(
            "SELECT body FROM events WHERE body ? 'approval4k' ORDER BY (body->>'seerr_id')::bigint"
        ).fetch_all(&t.pool).await.unwrap()
    };
    let (jobs, sync) = start_sync_jobs(&st).await;
    run(items.clone()).await;
    assert!(previews().await.is_empty());
    items[7]["status"] = json!(2);
    run(items.clone()).await;
    assert!(previews().await.is_empty());
    sqlx::query(
        "INSERT INTO settings(scope,key,value,saved_by)
        VALUES ('instance','integrations.movieImports.approval4k',$1,'owner')",
    )
    .bind(json!([{"manager":"radarr","profile":"Cinema","root":"/films/uhd/"}]))
    .execute(&t.pool)
    .await
    .unwrap();
    // A different replica saved the target. This worker has never loaded it.
    let mut missing = row(11, 603, 1, 2);
    missing["requestedBy"] = json!({"displayName":"First"});
    items.push(missing);
    items.push(row(12, 603, 1, 2));
    run(items.clone()).await;
    assert!(previews().await.is_empty());
    for r in &mut items[1..=6] {
        r["status"] = json!(2);
        r["media"]["status4k"] = json!(3);
    }
    items[4]["media"]["status4k"] = json!(5);
    items[6]["is4k"] = json!(true);
    let mut fresh = row(9, 603, 2, 2);
    fresh["createdAt"] = json!(chrono::Utc::now());
    items.push(fresh);
    items.push(row(10, 603, 2, 3));
    items[8]["status"] = json!(2);
    items[8]["requestedBy"]["displayName"] = json!("Second");
    let mut historical = row(13, 603, 2, 3);
    historical["createdAt"] = Value::Null;
    historical["updatedAt"] = json!(chrono::Utc::now());
    items.push(historical);
    let mut anonymous = row(14, 603, 2, 3);
    anonymous["createdAt"] = json!(chrono::Utc::now());
    anonymous["requestedBy"]["id"] = json!(0);
    items.push(anonymous);
    run(items.clone()).await;
    assert_eq!(
        previews().await.len(),
        3,
        "new setting and complete approvals only"
    );
    // A duplicate can leave the reported total looking complete after deduplication.
    items[9]["status"] = json!(2);
    let mut conflicting = items.clone();
    conflicting.push(row(12, 603, 3, 2));
    record_seerr(&out, &json!({"results":items}), 100);
    out.answer(
        Method::Get,
        &format!("{SEERR}/api/v1/request?take=100&skip=0"),
        200,
        &json!({"pageInfo":{"results":items.len(),"page":1},"results":conflicting}).to_string(),
    );
    let result = runtime::run_and_wait(&t.pool, "seerr:requests", json!({}))
        .await
        .unwrap()
        .unwrap();
    assert!(result.ok(), "{result:?}");
    run(items.clone()).await;
    // After the peer clears the setting a previously enabled worker cannot use it.
    st.settings.reload(&t.pool).await.unwrap();
    sqlx::query("DELETE FROM settings WHERE scope='instance' AND key='integrations.movieImports.approval4k'")
        .execute(&t.pool).await.unwrap();
    let mut disabled = row(15, 603, 2, 3);
    disabled["createdAt"] = json!(chrono::Utc::now());
    items.push(disabled);
    run(items).await;
    jobs.stop().await;
    sync.stop();
    let rows = previews().await;
    let ids: Vec<_> = rows
        .iter()
        .map(|r| r["seerr_id"].as_i64().unwrap())
        .collect();
    assert_eq!(ids, vec![2, 6, 9]);
    for body in [&rows[0], &rows[2]] {
        assert_eq!(
            body["approval4k"],
            json!({
                "manager":"radarr","mode":"shadow","outcome":"preview","profile":"Cinema",
                "changeProfile":true,"moveFolder":true,"search":true,
            })
        );
        assert!(!body.to_string().contains("/films"));
    }
    assert_eq!(rows[1]["approval4k"]["outcome"], "missing");
    assert!(rows[1]["approval4k"].get("search").is_none());
    assert!(
        out.calls_sent()
            .iter()
            .all(|call| call.method == Method::Get)
    );
    let acts: i64 = sqlx::query_scalar("SELECT count(*) FROM acts")
        .fetch_one(&t.pool)
        .await
        .unwrap();
    assert_eq!(acts, 0);
    t.drop_db().await;
}
