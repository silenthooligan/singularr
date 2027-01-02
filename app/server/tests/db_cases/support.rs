//! The helpers the test modules share: recorded engines, states and routers, acts, the portal's role.
use super::*;

/// Every area but these, whole: a key that may do everything else.
pub(super) fn all_but(areas: &[Area]) -> Vec<Grant> {
    Area::EACH
        .into_iter()
        .filter(|a| !areas.contains(a))
        .map(Grant::whole)
        .collect()
}

pub(super) fn outbound(recorded: Arc<Recorded>) -> Outbound {
    outbound_through(recorded)
}

/// The way out of [`outbound`] through another transport.
pub(super) fn outbound_through(transport: Arc<dyn Transport>) -> Outbound {
    Outbound::with_transport(test_allowlist(), transport)
}

/// The allowlist of [`outbound`]: the metadata providers and the engines the tests record.
pub(super) fn test_allowlist() -> Allowlist {
    let mut allow = Allowlist::with_metadata_providers();
    allow.allow_subtitles();
    // The managers take what their adapter declares and refuse what it bars, as in the program.
    use singularr::engines::arr::{self, ArrKind};
    for (label, address, kind) in [
        ("radarr", RADARR, ArrKind::Radarr),
        ("radarr-4k", RADARR4K, ArrKind::Radarr),
        ("sonarr", SONARR, ArrKind::Sonarr),
    ] {
        allow
            .allow_integration(label, address, arr::calls(kind))
            .unwrap();
    }
    allow
        .allow_engine("qbittorrent", QBIT, &["/api/v2/auth/login"])
        .unwrap();
    allow.allow_engine("seerr", SEERR, &[]).unwrap();
    // The Plex server takes the GETs its adapter declares and no other, as in the program.
    allow
        .allow_integration("plex", PLEX, singularr::engines::plex::calls())
        .unwrap();
    // So do the other two media servers, Emby's API at its own root.
    use singularr::engines::jellyfin::{Dialect, calls};
    allow
        .allow_integration(
            "jellyfin",
            "http://10.0.0.40:8096",
            calls(Dialect::Jellyfin),
        )
        .unwrap();
    allow
        .allow_integration("emby", "http://10.0.0.41:8096/emby", calls(Dialect::Emby))
        .unwrap();
    // The processing services, with the calls beyond GET their adapters declare.
    allow
        .allow_integration("bridge", BRIDGE, singularr::engines::bridge::calls())
        .unwrap();
    allow
        .allow_integration("tdarr", TDARR, singularr::engines::tdarr::calls())
        .unwrap();
    allow
        .allow_integration("whisper", WHISPER, singularr_sdk::whisper::calls())
        .unwrap();
    allow
        .allow_integration("ai", AI, singularr_sdk::ai::calls())
        .unwrap();
    allow.allow_service("meilisearch", MEILI).unwrap();
    allow
}

pub(super) fn arr(
    id: &'static str,
    kind: ArrKind,
    library: &'static str,
    url: &str,
    out: &Outbound,
) -> ArrClient {
    let config = ArrConfig {
        id: id.to_string(),
        kind,
        library: library.to_string(),
        url: Some(url.to_string()),
        api_key: Some("test-key".to_string()),
    };
    singularr::engines::arr::connect(&config, out.clone()).unwrap()
}

/// Record the answers of one Radarr at `base`: the movie list, and the file records with
/// the custom formats the list does not carry.
pub(super) fn record_radarr(recorded: &Recorded, base: &str, movies: &str, files: &str) {
    let at = |path: &str| format!("{base}/api/v3{path}");
    recorded.answer(
        Method::Get,
        &at("/system/status"),
        200,
        &fixture("radarr_system_status.json"),
    );
    recorded.answer(Method::Get, &at("/tag"), 200, &fixture("radarr_tag.json"));
    recorded.answer(
        Method::Get,
        &at("/qualityprofile"),
        200,
        &fixture("radarr_qualityprofile.json"),
    );
    recorded.answer(Method::Get, &at("/movie"), 200, movies);
    recorded.answer(Method::Get, &at("/moviefile"), 200, files);
    recorded.answer(
        Method::Get,
        &at("/queue"),
        200,
        &fixture("radarr_queue.json"),
    );
    recorded.answer(
        Method::Get,
        &at("/history"),
        200,
        &fixture("radarr_history.json"),
    );
}

pub(super) fn record_sonarr(recorded: &Recorded, files: &str) {
    let at = |path: &str| format!("{SONARR}/api/v3{path}");
    recorded.answer(
        Method::Get,
        &at("/system/status"),
        200,
        &fixture("radarr_system_status.json"),
    );
    recorded.answer(Method::Get, &at("/tag"), 200, "[]");
    recorded.answer(
        Method::Get,
        &at("/qualityprofile"),
        200,
        &fixture("radarr_qualityprofile.json"),
    );
    recorded.answer(
        Method::Get,
        &at("/series"),
        200,
        &fixture("sonarr_series.json"),
    );
    recorded.answer(Method::Get, &at("/episodefile?seriesId=1"), 200, files);
    recorded.answer(Method::Get, &at("/episodefile?seriesId=2"), 200, "[]");
    recorded.answer(
        Method::Get,
        &at("/queue"),
        200,
        &fixture("sonarr_queue.json"),
    );
}

pub(super) fn slots(ids: &[(&str, &str, Option<&str>)]) -> Vec<EngineSlot> {
    ids.iter()
        .map(|(id, kind, library)| EngineSlot {
            id: id.to_string(),
            kind: kind.to_string(),
            library: library.map(str::to_string),
            configured: true,
        })
        .collect()
}

/// The built-in policy's lanes, placed in the libraries of a Radarr and a Sonarr.
pub(super) fn lanes() -> Vec<singularr::catalog::service::LaneSlot> {
    let config = Config::from(&BTreeMap::from([
        ("DATABASE_URL", "postgres://x@127.0.0.1:1/x"),
        ("RADARR_URL", RADARR),
        ("SONARR_URL", SONARR),
    ]))
    .unwrap();
    singularr::catalog::service::lane_slots(&ActivePolicy::builtin().policy, &config.arrs)
}

pub(super) fn deps(
    pool: &PgPool,
    journal: &Journal,
    engines: Arc<EngineSet>,
    policy: &Arc<ActivePolicy>,
) -> SyncDeps {
    deps_on(pool, journal, engines, policy, "connected")
}

/// The passes' dependencies on a management path, `connected` or `native`.
pub(super) fn deps_on(
    pool: &PgPool,
    journal: &Journal,
    engines: Arc<EngineSet>,
    policy: &Arc<ActivePolicy>,
    path: &str,
) -> SyncDeps {
    let env = BTreeMap::from([
        ("DATABASE_URL", "postgres://x@127.0.0.1:1/x"),
        ("SINGULARR_MANAGEMENT_PATH", path),
    ]);
    let config = Config::from(&env).unwrap();
    SyncDeps {
        config: config.sync.clone(),
        settings: Arc::new(singularr::settings::Settings::new(&config, &env, None)),
        pool: pool.clone(),
        journal: journal.clone(),
        engines,
        assess: Arc::new(Assessor::new(policy.clone(), "test-build")),
        policy_event: None,
    }
}

pub(super) async fn kinds(pool: &PgPool, after: i64) -> Vec<String> {
    core_store::events_after(pool, after, 10_000)
        .await
        .unwrap()
        .into_iter()
        .map(|e| e.kind)
        .collect()
}

pub(super) fn count(kinds: &[String], kind: &str) -> usize {
    kinds.iter().filter(|k| k.as_str() == kind).count()
}

/// One download as a test lists it: a torrent, or a usenet job.
pub(super) fn listed(
    hash: &str,
    protocol: singularr::engines::Protocol,
    progress: f64,
) -> ClientDownload {
    let usenet = protocol == singularr::engines::Protocol::Usenet;
    ClientDownload {
        id: hash.to_ascii_lowercase(),
        download_id: hash.to_string(),
        protocol,
        name: format!("Release.{hash}"),
        category: Some("radarr".to_string()),
        status: match (usenet, progress >= 1.0) {
            (true, true) => singularr::engines::DownloadStatus::Completed,
            (false, true) => singularr::engines::DownloadStatus::Seeding,
            _ => singularr::engines::DownloadStatus::Downloading,
        },
        state: "state".to_string(),
        progress,
        size_bytes: 1_000,
        downloaded_bytes: None,
        added_at: None,
        completed_at: None,
        save_path: None,
        content_path: None,
        speed: None,
        upload_speed: None,
        eta: None,
        tracker: None,
        seeds: None,
        peers: None,
        ratio: None,
        seeding_seconds: 0,
    }
}

/// The pass rows (B4): one per integration and pass.
pub(super) async fn pass_rows(pool: &PgPool) -> Vec<(String, String, bool)> {
    sqlx::query_as("SELECT integration, pass, ok FROM integration_health ORDER BY 1, 2")
        .fetch_all(pool)
        .await
        .unwrap()
}

pub(super) fn state(pool: &PgPool, journal: Journal) -> AppState {
    state_with(pool, journal, &[])
}

/// The application state over a test database, with more variables set.
/// The jobs of the runtime over a test's state, started: the folder scans, the index and the
/// dispatcher. The runtime has a pool of its own, as at boot.
pub(super) async fn start_jobs(st: &AppState) -> Jobs {
    start_jobs_with(st, None).await
}

/// The jobs of the runtime over a test's state with the sync's passes: those of its managers and
/// download clients. The stored copies are assessed under the built-in policy.
pub(super) async fn start_sync_jobs(st: &AppState) -> (Jobs, SyncHandle) {
    let handle = lifecycle_sync::spawn(
        SyncDeps {
            config: st.config.sync.clone(),
            settings: st.settings.clone(),
            pool: st.pool.clone(),
            journal: st.journal.clone(),
            engines: st.engines.clone(),
            assess: Arc::new(Assessor::new(
                Arc::new(ActivePolicy::builtin()),
                "test-build",
            )),
            policy_event: None,
        },
        request_rules(),
    );
    let jobs = start_jobs_with(st, Some(handle.jobs())).await;
    (jobs, handle)
}

/// [`start_jobs`] with the sync's passes when `sync` gives them.
pub(super) async fn start_jobs_with(
    st: &AppState,
    sync: Option<Arc<lifecycle_sync::SyncJobs>>,
) -> Jobs {
    let engines = sync.as_ref().map(|s| s.deps.engines.clone());
    let runtime = PgPoolOptions::new()
        .max_connections(runtime_jobs::connections(engines.as_deref()))
        .connect_lazy_with(st.pool.connect_options().as_ref().clone());
    runtime_jobs::start(
        &st.config,
        JobsDeps {
            runtime,
            pool: st.pool.clone(),
            journal: st.journal.clone(),
            settings: st.settings.clone(),
            editions: Arc::new(singularr_core::EditionList::shipped().clone()),
            music: st.music.clone(),
            home_movies: st.home_movies.clone(),
            search: st.search.clone(),
            metadata: st.metadata.clone(),
            notify: st.notify.clone(),
            describe: Arc::new(singularr::api::notifications::Describer::new(
                st.pool.clone(),
                &st.config,
                st.settings.clone(),
            )),
            engines: st.engines.clone(),
            // The plays jobs have their own tests (`plays_db.rs`): their schedules are left out.
            plays: None,
            locations: None,
            // The guide catalog's job has its own tests (`guides_db.rs`).
            guides: None,
            processing: sync
                .as_ref()
                .map(|_| singularr::processing::service::ProcessingDeps {
                    pool: st.pool.clone(),
                    journal: st.journal.clone(),
                    engines: st.engines.clone(),
                    interval: st.config.sync.processing,
                    jitter: st.config.sync.jitter,
                    settings: st.settings.clone(),
                    policy: st.policy.clone(),
                    flows: st.config.flows_path.clone(),
                    starter: Default::default(),
                }),
            imports: sync.as_ref().map(|_| {
                singularr::import::ImportDeps::of(
                    &st.config,
                    st.pool.clone(),
                    st.journal.clone(),
                    st.policy.clone(),
                    Arc::new(singularr_core::EditionList::shipped().clone()),
                    st.metadata.clone(),
                )
            }),
            sync,
            intents: request_rules(),
        },
    )
    .await
    .unwrap()
}

pub(super) fn state_with(pool: &PgPool, journal: Journal, extra: &[(&str, &str)]) -> AppState {
    state_on(pool, journal, extra, Recorded::new())
}

/// The application state with engines and providers that answer from `recorded`.
pub(super) fn state_on(
    pool: &PgPool,
    journal: Journal,
    extra: &[(&str, &str)],
    recorded: Arc<Recorded>,
) -> AppState {
    state_over(pool, journal, extra, &outbound(recorded))
}

/// The application state with engines and providers that call through `out`: the test keeps
/// the way out, and with it the allowlist the state's engines are held to.
pub(super) fn state_over(
    pool: &PgPool,
    journal: Journal,
    extra: &[(&str, &str)],
    out: &Outbound,
) -> AppState {
    state_with_instance(pool, journal, extra, out, None)
}

pub(super) fn state_with_instance(
    pool: &PgPool,
    journal: Journal,
    extra: &[(&str, &str)],
    out: &Outbound,
    instance: Option<&str>,
) -> AppState {
    let mut env = BTreeMap::from([
        ("DATABASE_URL", "postgres://x@127.0.0.1:1/x"),
        ("SINGULARR_OWNER_EMAILS", "owner@example.com"),
        // Listed without keys, so none is asked.
        ("RADARR_URL", RADARR),
        ("SONARR_URL", SONARR),
        ("QBIT_USER", "u"),
        ("SEERR_URL", SEERR),
    ]);
    env.extend(extra.iter().copied());
    let config = match instance {
        Some(file) => Config::with_instance(&env, Some(("test.toml", file))),
        None => Config::from(&env),
    }
    .unwrap();
    let settings = Arc::new(singularr::settings::Settings::new(&config, &env, instance));
    state_made(pool, journal, config, settings, out)
}

/// The state a running server makes of a configuration that saved connections were laid over.
pub(super) fn state_of(config: Config, out: &Outbound, pool: &PgPool) -> AppState {
    let env = BTreeMap::<&str, &str>::new();
    let settings = Arc::new(singularr::settings::Settings::new(&config, &env, None));
    state_made(pool, Journal::new(), config, settings, out)
}

fn state_made(
    pool: &PgPool,
    journal: Journal,
    config: Config,
    settings: Arc<singularr::settings::Settings>,
    out: &Outbound,
) -> AppState {
    AppState::new(Inner {
        engines: Arc::new(EngineSet::from_config(&config, out)),
        metadata: Arc::new(ProviderSet::from_config(&config, out).with_locale(settings.locale())),
        owners: singularr::core::identity::Allowlist::parse(&config.bootstrap.owner_emails),
        requests: Arc::new(Requests::new(&config.request_rules)),
        music: Arc::new(MusicLibrary::new(&config.music.root)),
        home_movies: Arc::new(HomeMovies::new(
            &config.home_movies.root,
            &config.videos.root,
        )),
        settings,
        pages: Default::default(),
        native_searches: Default::default(),
        guides: Default::default(),
        search: Arc::new(singularr::search::Search::new(pool.clone(), &config, out)),
        notify: singularr::notify::service::Notifier::new(
            pool.clone(),
            journal.clone(),
            out.clone(),
            singularr::core::smtp::recorded::Recorded::new(),
        ),
        config,
        pool: pool.clone(),
        journal,
        policy: policy::PolicyCell::handle(ActivePolicy::builtin()),
    })
}

pub(super) async fn call(
    app: &axum::Router,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> (StatusCode, String, serde_json::Value) {
    let mut req = Request::builder().method(method).uri(path);
    for (n, v) in headers {
        req = req.header(*n, *v);
    }
    let body = match body {
        Some(b) => {
            req = req.header("content-type", "application/json");
            Body::from(b.to_string())
        }
        None => Body::empty(),
    };
    let res = app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
    let status = res.status();
    let content_type = res
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let bytes = axum::body::to_bytes(res.into_body(), 4 * 1024 * 1024)
        .await
        .unwrap();
    let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, content_type, json)
}

// Requests, discover, music and home movies -------------------------------------------------------

/// A folder of its own under the temporary folder, removed when the test ends.
pub(super) struct Folder(pub(super) std::path::PathBuf);

impl Folder {
    pub(super) fn new(tag: &str) -> Folder {
        let dir = std::env::temp_dir().join(format!("mq-db-{tag}-{}", uuid_like()));
        std::fs::create_dir_all(&dir).unwrap();
        Folder(dir)
    }

    pub(super) fn file(&self, rel: &str, bytes: usize) {
        let path = self.0.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, vec![b'x'; bytes]).unwrap();
    }

    pub(super) fn root(&self) -> String {
        self.0.display().to_string()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A library of Singularr's of this kind whose folders are these mounts, written as Add library
/// writes one, and its id.
pub(super) async fn folder_library(
    pool: &PgPool,
    kind: &str,
    name: &str,
    folders: &[&str],
) -> String {
    let destinations: Vec<serde_json::Value> = folders
        .iter()
        .map(|f| serde_json::json!({"root": f, "relative": ""}))
        .collect();
    sqlx::query_scalar(
        "INSERT INTO defined_libraries (creation_key, definition) VALUES ($1, $2) RETURNING id",
    )
    .bind(format!("test:{kind}:{name}"))
    .bind(
        serde_json::json!({"kind": kind, "choices": {"displayName": name, "mode": "catalog",
        "manager": null, "profile": null, "visible": true}, "destinations": destinations}),
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Record a Seerr site's answers: status, counts, the request list in pages of `page`, the
/// title lookups and the discover lists.
pub(super) fn record_seerr(recorded: &Recorded, requests: &serde_json::Value, page: usize) {
    let at = |path: &str| format!("{SEERR}/api/v1{path}");
    recorded.answer(
        Method::Get,
        &at("/status"),
        200,
        &fixture("seerr_status.json"),
    );
    recorded.answer(
        Method::Get,
        &at("/request/count"),
        200,
        &fixture("seerr_request_count.json"),
    );
    let results = requests["results"].as_array().unwrap();
    for (i, chunk) in results.chunks(page).enumerate() {
        let body = serde_json::json!({
            "pageInfo": { "results": results.len(), "page": i + 1 },
            "results": chunk,
        });
        recorded.answer(
            Method::Get,
            &at(&format!("/request?take={page}&skip={}", i * page)),
            200,
            &body.to_string(),
        );
    }
    for name in ["seerr_media.json", "seerr_discover.json"] {
        let answers: serde_json::Value = serde_json::from_str(&fixture(name)).unwrap();
        for (path, body) in answers.as_object().unwrap() {
            recorded.answer(
                Method::Get,
                &at(&format!("/{path}")),
                200,
                &body.to_string(),
            );
        }
    }
}

pub(super) fn seerr_site(out: &Outbound) -> Arc<dyn RequestSite> {
    let config = SeerrConfig {
        id: "seerr".to_string(),
        url: SEERR.to_string(),
        api_key: Some("test-key".to_string()),
    };
    singularr::engines::seerr::connect(&config, out.clone()).unwrap()
}

/// The catalog of the recorded Radarr and Sonarr: 10 Cloverfield Lane and Prisoner of Azkaban
/// with a file, A Movie Not Yet Held without one, and the shows 1883 and Shoresy.
pub(super) async fn recorded_catalog(pool: &PgPool, journal: &Journal, recorded: &Arc<Recorded>) {
    record_radarr(
        recorded,
        RADARR,
        &fixture("radarr_movie.json"),
        &fixture("radarr_moviefile.json"),
    );
    record_sonarr(recorded, &fixture("sonarr_episodefile.json"));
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
    let policy = Arc::new(ActivePolicy::builtin());
    let deps = deps(pool, journal, engines, &policy);
    titles_pass(&deps, &radarr, true).await.unwrap();
    titles_pass(&deps, &sonarr, true).await.unwrap();
}

pub(super) async fn title_with_tmdb(pool: &PgPool, tmdb_id: i64) -> i64 {
    sqlx::query_scalar::<_, i64>("SELECT id FROM titles WHERE tmdb_id = $1")
        .bind(tmdb_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

pub(super) async fn title_with_tvdb(pool: &PgPool, tvdb_id: i64) -> i64 {
    sqlx::query_scalar::<_, i64>("SELECT id FROM titles WHERE tvdb_id = $1")
        .bind(tvdb_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

pub(super) fn request_rules() -> Rules {
    let config = Config::from(&BTreeMap::from([(
        "DATABASE_URL",
        "postgres://x@127.0.0.1:1/x",
    )]))
    .unwrap();
    Requests::new(&config.request_rules).rules
}

pub(super) fn lookups(recorded: &Recorded) -> usize {
    recorded
        .urls_seen()
        .iter()
        .filter(|u| u.contains("/api/v1/movie/") || u.contains("/api/v1/tv/"))
        .count()
}

// Singularr Requests -------------------------------------------------------------------------------

/// The portal's role under a name of this test's own: roles are shared by every database of the
/// server. It is kept as the full process keeps it at its start (`requests::role` runs
/// deploy/requests-role.sql). The pool signs in as it to the test database over TCP with its
/// password, as the portal does.
pub(super) async fn face_role(t: &TestDb) -> (String, PgPool) {
    let role = format!("mq_face_{}", uuid_like());
    let config = portal_config(&role);
    assert_eq!(
        portal_role::keep(&t.pool, &config).await,
        Kept::Created { role: role.clone() }
    );
    // The next start finds the role as it left it: the password signs in, nothing changes.
    assert_eq!(
        portal_role::keep(&t.pool, &config).await,
        Kept::Granted {
            role: role.clone(),
            password_set: false
        }
    );
    let pool = sign_in(&t.name, &role, &portal_password()).await;
    (role, pool)
}

/// The portal's role as the role script of the previous release (0.2.2, kept as the fixture
/// `requests-role-0.2.2.sql`) made it, by hand as the server's superuser, under a name of this
/// test's own, with the tests' password. The pool signs in as it over TCP.
pub(super) async fn previous_face_role(t: &TestDb) -> (String, PgPool) {
    let role = format!("mq_face_{}", uuid_like());
    let script = fixture("requests-role-0.2.2.sql").replace("singularr_requests", &role);
    sqlx::raw_sql(sqlx::AssertSqlSafe(script))
        .execute(&t.pool)
        .await
        .expect("the previous release's script applies");
    give_password(&t.pool, &role, &portal_password()).await;
    let pool = sign_in(&t.name, &role, &portal_password()).await;
    (role, pool)
}

/// The portal role's password in these tests. The gate sets a new one for each run. Its server
/// logs every DDL statement. The gate checks that this log never holds the password
/// (tools/gate.sh).
pub(super) fn portal_password() -> String {
    std::env::var("SINGULARR_TEST_PORTAL_PASSWORD")
        .unwrap_or_else(|_| "portal-password-of-the-tests".to_string())
}

/// The password of the test logins that sign in over TCP: a database's owner, a plain login.
pub(super) const LOGIN_PASSWORD: &str = "login-password-of-the-tests";

/// The full process's settings for the portal role `role`, with the tests' password.
pub(super) fn portal_config(role: &str) -> PortalRoleConfig {
    PortalRoleConfig {
        role: Some(role.to_string()),
        password: Some(portal_password()),
    }
}

/// The test server for `role` with `password` in database `db`, over TCP: at 127.0.0.1 when
/// SINGULARR_TEST_DATABASE_URL names a socket. tools/gate.sh has the server ask every TCP login
/// for a SCRAM-SHA-256 password. A login over its socket needs none.
pub(super) fn over_tcp(db: &str, role: &str, password: &str) -> PgConnectOptions {
    let server: PgConnectOptions = std::env::var("SINGULARR_TEST_DATABASE_URL")
        .unwrap()
        .parse()
        .unwrap();
    let host = match server.get_socket() {
        Some(_) => "127.0.0.1".to_string(),
        None => server.get_host().to_string(),
    };
    PgConnectOptions::new_without_pgpass()
        .host(&host)
        .port(server.get_port())
        .username(role)
        .password(password)
        .database(db)
}

/// A pool that signs in to the test server's database `db` as `role` with `password`, over TCP
/// with SCRAM-SHA-256.
pub(super) async fn sign_in(db: &str, role: &str, password: &str) -> PgPool {
    PgPoolOptions::new()
        .max_connections(4)
        .connect_with(over_tcp(db, role, password))
        .await
        .unwrap_or_else(|e| panic!("{role} signs in: {e}"))
}

/// Whether a sign-in over TCP as `role` with `password` is refused for the password (28P01).
pub(super) async fn refused(db: &str, role: &str, password: &str) -> bool {
    use sqlx::Connection;
    matches!(
        sqlx::PgConnection::connect_with(&over_tcp(db, role, password)).await,
        Err(sqlx::Error::Database(e)) if e.code().as_deref() == Some("28P01")
    )
}

/// Gives a role a password as a SCRAM-SHA-256 verifier, as psql's \password does: no statement
/// holds the password itself.
pub(super) async fn give_password(admin: &PgPool, role: &str, password: &str) {
    let verifier = portal_role::verifier(password, b"salt-of-the-test", 4096).unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "ALTER ROLE {role} PASSWORD '{verifier}'"
    )))
    .execute(admin)
    .await
    .unwrap();
}

/// A database of a login of the test's own, as on a database server several programs share. The
/// login has a password and signs in over TCP. With `createrole` it may create roles. The
/// migrations are applied as that login. Also a pool of the server's superuser on that
/// database, for what only a superuser reads (pg_authid). `None` without a test server.
pub(super) async fn owned_db(test: &str, createrole: bool) -> Option<(TestDb, String, PgPool)> {
    let (t, owner, superuser) = owned_bare(test, createrole).await?;
    db::migrate(&t.pool)
        .await
        .expect("the migrations apply as the database's owner");
    Some((t, owner, superuser))
}

/// [`owned_db`] with no migration applied.
pub(super) async fn owned_bare(test: &str, createrole: bool) -> Option<(TestDb, String, PgPool)> {
    let Ok(url) = std::env::var("SINGULARR_TEST_DATABASE_URL") else {
        // The gate sets SINGULARR_TEST_DATABASE=required: a skip fails there.
        assert!(
            std::env::var("SINGULARR_TEST_DATABASE").as_deref() != Ok("required"),
            "{test}: no SINGULARR_TEST_DATABASE_URL (SINGULARR_TEST_DATABASE=required)"
        );
        eprintln!("{test}: skipped, SINGULARR_TEST_DATABASE_URL is not set (see tools/gate.sh)");
        return None;
    };
    let admin = PgPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await
        .expect("the test database server is reachable");
    let owner = format!("mq_{test}_{}", uuid_like());
    let name = format!("mq_{test}db_{}", uuid_like());
    let createrole = if createrole { " CREATEROLE" } else { "" };
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE ROLE {owner} LOGIN{createrole}"
    )))
    .execute(&admin)
    .await
    .unwrap();
    give_password(&admin, &owner, LOGIN_PASSWORD).await;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE DATABASE \"{name}\" OWNER {owner}"
    )))
    .execute(&admin)
    .await
    .unwrap();
    let pool = sign_in(&name, &owner, LOGIN_PASSWORD).await;
    let base = url.rsplit_once('/').map(|(b, _)| b).unwrap_or(&url);
    let superuser = PgPoolOptions::new()
        .max_connections(1)
        .connect(&format!("{base}/{name}"))
        .await
        .unwrap();
    Some((TestDb { pool, admin, name }, owner, superuser))
}

/// What a role holds, read as the server's superuser: its attributes and its password, and every
/// grant on a relation, a column, the schema and the database that names it (each list of grants
/// sorted).
pub(super) async fn role_state(pool: &PgPool, role: &str) -> Vec<String> {
    sqlx::query_scalar(
        "WITH acl (kind, name, list) AS (
             SELECT 'rel', c.relname::text, c.relacl FROM pg_class c
                 JOIN pg_namespace n ON n.oid = c.relnamespace WHERE n.nspname = 'public'
             UNION ALL
             SELECT 'col', c.relname::text || '.' || a.attname::text, a.attacl FROM pg_attribute a
                 JOIN pg_class c ON c.oid = a.attrelid
                 JOIN pg_namespace n ON n.oid = c.relnamespace WHERE n.nspname = 'public'
             UNION ALL
             SELECT 'schema', nspname::text, nspacl FROM pg_namespace WHERE nspname = 'public'
             UNION ALL
             SELECT 'db', '', datacl FROM pg_database WHERE datname = current_database())
         SELECT format('%s %s %s', kind, name,
                       (SELECT string_agg(item::text, ',' ORDER BY item::text) FROM unnest(list) item))
         FROM acl WHERE strpos(list::text, $1::text) > 0
         UNION ALL
         SELECT format('role %s %s %s %s %s %s %s %s %s %s', rolname, rolcanlogin, rolsuper,
                       rolinherit, rolcreaterole, rolcreatedb, rolreplication, rolbypassrls,
                       rolconnlimit, coalesce(rolpassword, '-'))
         FROM pg_authid WHERE rolname::text = $1::text
         ORDER BY 1",
    )
    .bind(role)
    .fetch_all(pool)
    .await
    .unwrap()
}

pub(super) async fn drop_roles(admin: &PgPool, roles: &[&str]) {
    for role in roles {
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP ROLE IF EXISTS {role}")))
            .execute(admin)
            .await
            .unwrap();
    }
}

pub(super) async fn drop_role(t: TestDb, role: &str, face: PgPool) {
    face.close().await;
    let admin = t.admin.clone();
    t.drop_db().await;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP ROLE IF EXISTS \"{role}\""
    )))
    .execute(&admin)
    .await
    .unwrap();
}

pub(super) fn denied(e: &sqlx::Error) -> bool {
    matches!(e, sqlx::Error::Database(d) if d.code().as_deref() == Some("42501"))
}

/// Seerr's accounts and requests as the full process would have synced them: a friend (Plex
/// account 1000007, Seerr user 7), another friend (1000009, user 9), and the owner (user 1).
pub(super) async fn face_data(pool: &PgPool) {
    sqlx::raw_sql(
        "INSERT INTO seerr_users (site, seerr_user_id, display_name, plex_id, user_type, is_owner) VALUES
            ('plex', 1, 'Owner Account', 1000001, 1, true),
            ('plex', 7, 'Bright Friend', 1000007, 1, false),
            ('plex', 9, 'Other Friend', 1000009, 1, false);
         INSERT INTO requests (site, seerr_id, kind, tmdb_id, is_4k, request_status, media_status,
                               status, requested_by, requested_by_id, requested_at, seasons) VALUES
            ('plex', 501, 'movie', 999001, false, 'pending', 'pending', 'pending', 'Other Friend', 9, now(), '{}'),
            ('plex', 502, 'show', 1396, false, 'approved', 'processing', 'processing', 'Bright Friend', 7, now() - interval '30 days', '{1,2}'),
            ('plex', 503, 'movie', 777, true, 'pending', 'pending', 'pending', 'Other Friend', 9, now(), '{}');
         INSERT INTO request_media (kind, tmdb_id, title, year) VALUES ('show', 1396, 'Breaking Bad', 2008);
         INSERT INTO discover_items (list, position, kind, tmdb_id, title, year) VALUES
            ('trending', 0, 'movie', 603, 'The Matrix', 1999),
            ('trending', 1, 'movie', 999001, 'A Movie Not Yet Held', 2027);",
    )
    .execute(pool)
    .await
    .unwrap();
    singularr::requests::store::write_face_settings(
        pool,
        2,
        &["plex".to_string()],
        Some("https://singularr.example.org"),
    )
    .await
    .unwrap();
}

/// A `{columns, rows}` table as objects.
pub(super) fn table_rows(
    table: &serde_json::Value,
) -> Vec<serde_json::Map<String, serde_json::Value>> {
    let columns: Vec<String> = table["columns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap().to_string())
        .collect();
    table["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            columns
                .iter()
                .cloned()
                .zip(r.as_array().unwrap().iter().cloned())
                .collect()
        })
        .collect()
}

// What the recorded ledger's jobs name, as the managers list it: a movie whose file is the
// result of an imported run, a movie an open run was staged from, and a show with the episode
// an imported run made. The second movie moved to another root since its run was staged
// (the ledger has it under `/media/movies`), so no folder the catalog knows holds the
// run's file: the run is linked by the id its folder's name carries.
pub(super) const DAMSEL_FOLDER: &str = "/media/movies/Damsel (2024) {tmdb-763215}";
pub(super) const DAMSEL_FILE: &str =
    "Damsel (2024) {imdb-tt13452446} [WEBDL-1080p][Opus 5.1][HEVC]-FLUX.mkv";
pub(super) const KINGDOM_FOLDER: &str = "/media/4kmovies/Kingdom of Heaven (2005) {tmdb-1495}";
pub(super) const KINGDOM_FILE: &str = "Kingdom of Heaven (2005) {imdb-tt0320661} {edition-Director's Cut} [Bluray-1080p][DV HDR10][EAC3 Atmos 5.1][x265]-SM737.mkv";
pub(super) const AVATAR_FOLDER: &str =
    "/media/shows/Avatar - The Last Airbender (2024) {tvdb-385925}";
pub(super) const AVATAR_FILE: &str =
    "Avatar - The Last Airbender (2024) - S01E01 - Aang [WEBDL-1080p][Opus 5.1][HEVC]-Kitsune.mkv";

/// A file as a manager lists it.
pub(super) fn manager_file(id: i64, folder: &str, relative: &str, size: i64) -> serde_json::Value {
    serde_json::json!({
        "id": id, "relativePath": relative, "path": format!("{folder}/{relative}"),
        "size": size, "dateAdded": "2026-11-22T12:34:54Z", "releaseGroup": "GRP",
        "languages": [{"id": 1, "name": "English"}],
        "quality": {
            "quality": {"id": 3, "name": "WEBDL-1080p"},
            "revision": {"version": 1, "real": 0, "isRepack": false}
        },
        "customFormats": [], "customFormatScore": 0
    })
}

/// A movie as Radarr lists it, with its one file.
pub(super) fn radarr_movie(
    id: i64,
    title: &str,
    year: i32,
    tmdb: i64,
    folder: &str,
    file: &serde_json::Value,
) -> serde_json::Value {
    serde_json::json!({
        "id": id, "title": title, "sortTitle": title.to_lowercase(), "year": year,
        "tmdbId": tmdb, "status": "released", "monitored": true, "qualityProfileId": 4,
        "tags": [], "path": folder, "added": "2025-01-05T10:00:00Z", "hasFile": true,
        "sizeOnDisk": file["size"],
        "images": [{
            "coverType": "poster",
            "remoteUrl": format!("https://image.tmdb.org/t/p/original/poster-{tmdb}.jpg")
        }],
        "movieFile": file
    })
}

/// The catalog of the titles the recorded ledger's files belong to, read from a recorded
/// Radarr and Sonarr the way every catalog is.
pub(super) async fn ledger_catalog(pool: &PgPool, journal: &Journal, recorded: &Arc<Recorded>) {
    let mut damsel_file = manager_file(18475, DAMSEL_FOLDER, DAMSEL_FILE, 4_618_100_950);
    damsel_file["movieId"] = serde_json::json!(500);
    let mut kingdom_file = manager_file(9100, KINGDOM_FOLDER, KINGDOM_FILE, 9_295_592_609);
    kingdom_file["movieId"] = serde_json::json!(501);
    kingdom_file["edition"] = serde_json::json!("Director's Cut");
    let movies = serde_json::json!([
        radarr_movie(500, "Damsel", 2024, 763215, DAMSEL_FOLDER, &damsel_file),
        radarr_movie(
            501,
            "Kingdom of Heaven",
            2005,
            1495,
            KINGDOM_FOLDER,
            &kingdom_file
        ),
    ]);
    record_radarr(
        recorded,
        RADARR,
        &movies.to_string(),
        &serde_json::json!([damsel_file, kingdom_file]).to_string(),
    );
    let mut episode_file = manager_file(
        34462,
        AVATAR_FOLDER,
        &format!("Season 01/{AVATAR_FILE}"),
        2_021_176_200,
    );
    episode_file["seriesId"] = serde_json::json!(7);
    episode_file["seasonNumber"] = serde_json::json!(1);
    let statistics = serde_json::json!({
        "episodeFileCount": 1, "episodeCount": 8, "totalEpisodeCount": 8,
        "sizeOnDisk": 2_021_176_200_i64
    });
    let series = serde_json::json!([{
        "id": 7, "title": "Avatar: The Last Airbender",
        "sortTitle": "avatar the last airbender", "status": "continuing", "year": 2024,
        "tvdbId": 385925, "tmdbId": 82452, "monitored": true, "qualityProfileId": 4,
        "tags": [], "path": AVATAR_FOLDER, "added": "2024-02-22T08:00:00Z",
        "images": [{
            "coverType": "poster",
            "remoteUrl": "https://image.tmdb.org/t/p/original/poster-82452.jpg"
        }],
        "seasons": [{"seasonNumber": 1, "monitored": true, "statistics": statistics}],
        "statistics": statistics
    }]);
    let at = |path: &str| format!("{SONARR}/api/v3{path}");
    recorded.answer(
        Method::Get,
        &at("/system/status"),
        200,
        &fixture("radarr_system_status.json"),
    );
    recorded.answer(Method::Get, &at("/tag"), 200, "[]");
    recorded.answer(
        Method::Get,
        &at("/qualityprofile"),
        200,
        &fixture("radarr_qualityprofile.json"),
    );
    recorded.answer(Method::Get, &at("/series"), 200, &series.to_string());
    recorded.answer(
        Method::Get,
        &at("/episodefile?seriesId=7"),
        200,
        &serde_json::json!([episode_file]).to_string(),
    );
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
    let policy = Arc::new(ActivePolicy::builtin());
    let deps = deps(pool, journal, engines, &policy);
    titles_pass(&deps, &radarr, true).await.unwrap();
    titles_pass(&deps, &sonarr, true).await.unwrap();
}

/// GET a path as the owner and expect an answer.
pub(super) async fn get_ok(app: &axum::Router, path: &str) -> serde_json::Value {
    let session: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
    let (status, _, body) = call(app, "GET", path, &session, None).await;
    assert_eq!(status, StatusCode::OK, "{path}: {body}");
    body
}

/// What a recorded bridge and worker answer: the bridge's health (`health` says whether it
/// offers staging and jobs by id) and its ledger, the worker's state, its nodes and its own
/// records.
pub(super) fn record_processing(recorded: &Recorded, health: &str) {
    recorded.answer(
        Method::Get,
        &format!("{BRIDGE}/health"),
        200,
        &fixture(health),
    );
    recorded.answer(
        Method::Get,
        &format!("{BRIDGE}/history.json"),
        200,
        &fixture("bridge_history.json"),
    );
    recorded.answer(
        Method::Get,
        &format!("{TDARR}/api/v2/status"),
        200,
        &fixture("tdarr_status.json"),
    );
    recorded.answer(
        Method::Get,
        &format!("{TDARR}/api/v2/get-nodes"),
        200,
        &fixture("tdarr_nodes_idle.json"),
    );
    let records = format!("{TDARR}/api/v2/cruddb");
    for (collection, file) in [
        ("LibrarySettingsJSONDB", "tdarr_libraries.json"),
        ("FlowsJSONDB", "tdarr_flows.json"),
        ("StatisticsJSONDB", "tdarr_statistics.json"),
    ] {
        recorded.answer_body(Method::Post, &records, collection, 200, &fixture(file));
    }
    recorded.answer_body(Method::Post, &records, "FileJSONDB", 200, "");
    // Its queue, as it answered when nothing waited.
    recorded.answer_body(
        Method::Post,
        &format!("{TDARR}/api/v2/client/status-tables"),
        "table1",
        200,
        &fixture("tdarr_table_queue_empty.json"),
    );
}

/// The calls that would change something in the bridge: every POST that left for it.
pub(super) fn staged_calls(recorded: &Recorded) -> usize {
    recorded
        .calls_sent()
        .iter()
        .filter(|c| c.method == Method::Post && c.url.starts_with(BRIDGE))
        .count()
}

/// A runtime of the acts queue alone over the state's outbox, as the owner process runs it. Its
/// waits are short enough for a test.
pub(super) fn acts_runtime(st: &AppState) -> runtime::Running {
    use singularr::core::outbox;
    let own = PgPoolOptions::new()
        .max_connections(8)
        .connect_lazy_with(st.pool.connect_options().as_ref().clone());
    let acts = Arc::new(st.outbox());
    runtime::Runtime::new(
        own,
        runtime::Timing {
            tick: Duration::from_millis(100),
            poll: Duration::from_millis(200),
            reap: Duration::from_millis(200),
            lease: Duration::from_secs(5),
            grace: Duration::from_secs(1),
        },
    )
    .handle(outbox::SEND_KIND, Arc::new(outbox::SendJob(acts.clone())))
    .handle(outbox::CONFIRM_KIND, Arc::new(outbox::ConfirmJob(acts)))
    .workers(outbox::QUEUE, outbox::WORKERS)
    .workers(outbox::READ_QUEUE, outbox::READ_WORKERS)
    .per_integration(outbox::QUEUE, outbox::PER_INTEGRATION)
    .per_integration(outbox::READ_QUEUE, outbox::PER_INTEGRATION)
    .start()
}

/// Wait until no act is pending or sending and no job of the acts queue is due or running.
pub(super) async fn acts_rest(pool: &PgPool) {
    for _ in 0..300 {
        let busy: i64 = sqlx::query_scalar(
            "SELECT (SELECT count(*) FROM acts WHERE state IN ('pending', 'sending'))
                  + (SELECT count(*) FROM jobs WHERE queue IN ('acts', 'acts.read')
                     AND (state = 'running' OR (state = 'queued' AND run_at <= now())))",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        if busy == 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the acts did not rest within 15 s");
}

/// The acts of the outbox delivered as the acts queue would, at once: each queued job of a send
/// or a read runs in turn, its wait skipped, until none is queued.
pub(super) async fn deliver_acts(st: &AppState) {
    use singularr::core::outbox;
    let acts = st.outbox();
    loop {
        let next: Option<(String, serde_json::Value)> = sqlx::query_as(
            "UPDATE jobs SET state = 'done', finished_at = now()
             WHERE id = (SELECT id FROM jobs WHERE queue IN ('acts', 'acts.read')
                         AND state = 'queued'
                         ORDER BY id LIMIT 1)
             RETURNING kind, payload",
        )
        .fetch_optional(&st.pool)
        .await
        .unwrap();
        let Some((kind, payload)) = next else {
            return;
        };
        let act = payload["act"].as_i64().unwrap();
        if kind == outbox::SEND_KIND {
            acts.send(act).await.unwrap();
        } else {
            let send = i32::try_from(payload["send"].as_i64().unwrap()).unwrap();
            let read = u32::try_from(payload["read"].as_i64().unwrap()).unwrap();
            acts.confirm(act, send, read).await.unwrap();
        }
    }
}

/// The owner's send of a file, one click of the web client: a key of its own.
pub(super) async fn send_click(
    app: &axum::Router,
    body: &str,
) -> (StatusCode, String, serde_json::Value) {
    static CLICKS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let key = format!(
        "click-{}",
        CLICKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    call(
        app,
        "POST",
        "/api/v1/processing/runs",
        &[
            ("x-auth-request-email", "owner@example.com"),
            ("idempotency-key", key.as_str()),
        ],
        Some(body),
    )
    .await
}

/// The bridge's ledger in the table. Its stage takes files and names the job it opened. It gives
/// that job by id. Write access to it. The state over that bridge.
pub(super) async fn sending_bridge(
    t: &TestDb,
    journal: &Journal,
    recorded: &Arc<Recorded>,
) -> AppState {
    use singularr::core::outbound::Access;
    ledger_catalog(&t.pool, journal, recorded).await;
    record_processing(recorded, "bridge_health_live.json");
    recorded.answer(
        Method::Post,
        &format!("{BRIDGE}/stage"),
        201,
        &fixture("bridge_stage_staged.json"),
    );
    recorded.answer(
        Method::Get,
        &format!("{BRIDGE}/jobs?ids=20261123T160500Z-0a1b2c3d"),
        200,
        &fixture("bridge_jobs_by_id.json"),
    );
    let out = outbound(recorded.clone());
    let st = state_over(&t.pool, journal.clone(), &[("BRIDGE_URL", BRIDGE)], &out);
    let bridge = st.engines.processor("bridge").unwrap().clone();
    processing::pass(&t.pool, &bridge, processing::Read::Whole)
        .await
        .unwrap();
    st.engines
        .access
        .set(
            &t.pool,
            journal,
            "user:owner@example.com",
            "bridge",
            Access::Act,
        )
        .await
        .unwrap();
    st
}

/// The worker as it answered when nothing ran: its status, its nodes, its records and its
/// empty queue; and every act it is sent taken with 200.
pub(super) fn record_worker(recorded: &Recorded) {
    recorded.answer(
        Method::Get,
        &format!("{TDARR}/api/v2/status"),
        200,
        &fixture("tdarr_status.json"),
    );
    recorded.answer(
        Method::Get,
        &format!("{TDARR}/api/v2/get-nodes"),
        200,
        &fixture("tdarr_nodes_idle.json"),
    );
    let records = format!("{TDARR}/api/v2/cruddb");
    for (collection, file) in [
        ("LibrarySettingsJSONDB", "tdarr_libraries.json"),
        ("FlowsJSONDB", "tdarr_flows.json"),
        ("StatisticsJSONDB", "tdarr_statistics.json"),
    ] {
        recorded.answer_body(Method::Post, &records, collection, 200, &fixture(file));
    }
    recorded.answer_body(
        Method::Post,
        &format!("{TDARR}/api/v2/client/status-tables"),
        "table1",
        200,
        &fixture("tdarr_table_queue_empty.json"),
    );
    // What the worker answers a change it takes.
    recorded.answer(Method::Post, &format!("{TDARR}/api/v2/"), 200, r#""OK""#);
}

/// The worker's records as a test sets them: the busy nodes with TNUn37R's GPU limit, its pause
/// and the job yearly-yak is on; the libraries with the TV library's watching and flow.
pub(super) fn tdarr_as(
    recorded: &Recorded,
    limit: i64,
    paused: bool,
    job: &str,
    watching: bool,
    flow: &str,
) {
    let mut nodes: serde_json::Value =
        serde_json::from_str(&fixture("tdarr_nodes_busy_live.json")).unwrap();
    nodes["TNUn37R"]["workerLimits"]["transcodegpu"] = serde_json::json!(limit);
    nodes["TNUn37R"]["nodePaused"] = serde_json::json!(paused);
    nodes["TNUn37R"]["workers"]["yearly-yak"]["job"]["jobId"] = serde_json::json!(job);
    recorded.answer(
        Method::Get,
        &format!("{TDARR}/api/v2/get-nodes"),
        200,
        &nodes.to_string(),
    );
    let mut libraries: serde_json::Value =
        serde_json::from_str(&fixture("tdarr_libraries.json")).unwrap();
    for l in libraries.as_array_mut().unwrap() {
        if l["_id"] == "BridgeShowHEVC_1080" {
            l["folderWatching"] = serde_json::json!(watching);
            l["flowId"] = serde_json::json!(flow);
        }
    }
    recorded.answer_body(
        Method::Post,
        &format!("{TDARR}/api/v2/cruddb"),
        "LibrarySettingsJSONDB",
        200,
        &libraries.to_string(),
    );
}

/// A worker state with Tdarr's records as `tdarr_as` sets them, its libraries read, the worker
/// writable.
pub(super) async fn tdarr_worker(
    t: &TestDb,
    journal: &Journal,
    recorded: &Arc<Recorded>,
) -> AppState {
    use singularr::core::outbound::Access;
    record_worker(recorded);
    tdarr_as(
        recorded,
        4,
        false,
        "d99SYzi",
        true,
        "bridge_tv_hevc_1080_v1",
    );
    let out = outbound(recorded.clone());
    let st = state_over(&t.pool, journal.clone(), &[("TDARR_URL", TDARR)], &out);
    let worker = st.engines.processor("tdarr").unwrap().clone();
    processing::pass(&t.pool, &worker, processing::Read::Whole)
        .await
        .unwrap();
    st.engines
        .access
        .set(
            &t.pool,
            journal,
            "user:owner@example.com",
            "tdarr",
            Access::Act,
        )
        .await
        .unwrap();
    st
}

// Search, grab and import ------------------------------------------------------------------------

/// The download Radarr refused to import on 24 Nov (`radarr_queue_import_refused.json`).
pub(super) const REFUSED_HASH: &str = "147E6690379BCAC2718AAA6A0D4089BFED6737B2";

/// The way out of `outbound()` with the managers listed as production lists them: GET, and
/// their acts.
pub(super) fn acting_outbound(recorded: Arc<Recorded>) -> Outbound {
    acting_outbound_over(recorded)
}

/// [`acting_outbound`] over another transport.
pub(super) fn acting_outbound_over(
    transport: Arc<dyn singularr::core::outbound::Transport>,
) -> Outbound {
    let mut allow = Allowlist::with_metadata_providers();
    allow
        .allow_integration(
            "radarr",
            RADARR,
            singularr::engines::arr::calls(ArrKind::Radarr),
        )
        .unwrap();
    allow
        .allow_integration(
            "sonarr",
            SONARR,
            singularr::engines::arr::calls(ArrKind::Sonarr),
        )
        .unwrap();
    allow
        .allow_engine("qbittorrent", QBIT, &["/api/v2/auth/login"])
        .unwrap();
    allow.allow_engine("seerr", SEERR, &[]).unwrap();
    Outbound::with_transport(allow, transport)
}

/// Every call that is no GET, as (method, path and query, body).
pub(super) fn acts_sent(recorded: &Recorded) -> Vec<(Method, String, Option<serde_json::Value>)> {
    recorded
        .calls_sent()
        .into_iter()
        .filter(|c| c.method != Method::Get)
        .map(|c| {
            let body = match &c.body {
                Sent::Json(text) => serde_json::from_str(text).ok(),
                _ => None,
            };
            let at = c
                .url
                .trim_start_matches(RADARR)
                .trim_start_matches(SONARR)
                .to_string();
            (c.method, at, body)
        })
        .collect()
}

// The managers' acts on the outbox -----------------------------------------------------------------

/// The release of Damsel's interactive search the grabs name (`radarr_release.json`).
pub(super) const GRAB_GUID: &str = "https://indexer.example.org/guid/9af2921d9d47";
pub(super) const GRAB_NAME: &str =
    "The Devil Wears Prada 2006 BluRay 1080p DTS-HD MA 5 1 AVC REMUX-FraMeSToR";

/// A queue page of Radarr's, as `/api/v3/queue` answers it.
pub(super) fn queue_page(records: &[serde_json::Value]) -> String {
    serde_json::json!({"page": 1, "pageSize": 500, "totalRecords": records.len(), "records": records})
        .to_string()
}

/// A record of Radarr's queue: the refused download of `radarr_queue_import_refused.json` with
/// another id, movie, release name and download id.
pub(super) fn queue_record(id: i64, movie: i64, title: &str, download: &str) -> serde_json::Value {
    let mut records: serde_json::Value =
        serde_json::from_str(&fixture("radarr_queue_import_refused.json")).unwrap();
    let mut r = records[0].take();
    r["id"] = serde_json::json!(id);
    r["movieId"] = serde_json::json!(movie);
    r["title"] = serde_json::json!(title);
    // The source recording is a refused download from a different indexer.
    if title == GRAB_NAME {
        r["indexer"] = serde_json::json!("Torrenting (Prowlarr)");
    }
    r["downloadId"] = serde_json::json!(download);
    r["trackedDownloadState"] = serde_json::json!("downloading");
    r["trackedDownloadStatus"] = serde_json::json!("ok");
    r["statusMessages"] = serde_json::json!([]);
    r
}

/// The managers as production lists them, over `out`. Singularr may act on both. Damsel's
/// interactive search is done: a grab names a release of it. A grab, a search and a removal are
/// answered 2xx. The queue and the history are empty until a test says otherwise. The state.
pub(super) async fn acting_managers(
    t: &TestDb,
    journal: &Journal,
    recorded: &Arc<Recorded>,
    out: &Outbound,
) -> AppState {
    use singularr::core::outbound::Access;
    ledger_catalog(&t.pool, journal, recorded).await;
    let radarr = |path: &str| format!("{RADARR}/api/v3{path}");
    recorded.answer(
        Method::Get,
        &radarr("/release"),
        200,
        &fixture("radarr_release.json"),
    );
    recorded.answer(Method::Post, &radarr("/release"), 200, r#"{"guid": "g"}"#);
    recorded.answer(
        Method::Post,
        &radarr("/command"),
        201,
        r#"{"id": 501, "status": "queued"}"#,
    );
    recorded.answer(
        Method::Post,
        &format!("{SONARR}/api/v3/command"),
        201,
        r#"{"id": 601, "status": "queued"}"#,
    );
    recorded.answer(Method::Delete, &radarr("/queue/"), 200, "");
    recorded.answer(Method::Get, &radarr("/queue"), 200, &queue_page(&[]));
    recorded.answer(
        Method::Get,
        &radarr("/history"),
        200,
        r#"{"page": 1, "pageSize": 100, "totalRecords": 0, "records": []}"#,
    );
    let st = state_over(
        &t.pool,
        journal.clone(),
        &[("RADARR_API_KEY", "k"), ("SONARR_API_KEY", "k")],
        out,
    );
    for manager in ["radarr", "sonarr"] {
        st.engines
            .access
            .set(
                &t.pool,
                journal,
                "user:owner@example.com",
                manager,
                Access::Act,
            )
            .await
            .unwrap();
    }
    let app = routes::router(st.clone());
    let list = get_ok(&app, "/api/v1/titles/movie-763215/releases").await;
    assert!(
        list["releases"]
            .as_array()
            .is_some_and(|r| r.iter().any(|x| x["guid"] == GRAB_GUID)),
        "the search found the release"
    );
    st
}

/// The refused download of 24 Nov in the queue as the downloads pass stores it: Radarr's, for
/// Damsel. Radarr's queue lists it.
pub(super) async fn refused_in_queue(t: &TestDb, journal: &Journal, recorded: &Recorded) {
    refused_in_queue_at(t, journal, recorded, chrono::Utc::now()).await;
}

pub(super) async fn refused_in_queue_at(
    t: &TestDb,
    journal: &Journal,
    recorded: &Recorded,
    observed_at: chrono::DateTime<chrono::Utc>,
) {
    let torrent = singularr::engines::ClientDownload {
        id: REFUSED_HASH.to_ascii_lowercase(),
        download_id: REFUSED_HASH.to_string(),
        protocol: singularr::engines::Protocol::Torrent,
        name: "The.Devil.Wears.Prada.2006.Open.Matte.BRRip.1080p.x264.DD5.1.gerald99".to_string(),
        category: Some("radarr".to_string()),
        status: singularr::engines::DownloadStatus::Seeding,
        state: "uploading".to_string(),
        progress: 1.0,
        size_bytes: 7_911_404_354,
        downloaded_bytes: None,
        added_at: None,
        completed_at: None,
        save_path: Some("/downloads".to_string()),
        content_path: None,
        speed: None,
        upload_speed: None,
        eta: None,
        tracker: None,
        seeds: None,
        peers: None,
        ratio: None,
        seeding_seconds: 60,
    };
    let mut claims = Claims::default();
    claims.queues.insert(
        "radarr".to_string(),
        vec![singularr::engines::QueueItem {
            queue_id: 1374604330,
            engine_title_id: Some(500),
            title: torrent.name.clone(),
            download_id: Some(REFUSED_HASH.to_string()),
            status: Some("completed".to_string()),
            tracked_state: Some("importPending".to_string()),
            tracked_status: Some("warning".to_string()),
            messages: Vec::new(),
            indexer: Some("TorrentDownload (Prowlarr)".to_string()),
        }],
    );
    singularr::lifecycle::downloads::reconcile_at(
        &t.pool,
        journal,
        "qbittorrent",
        vec![torrent],
        &claims,
        observed_at,
    )
    .await
    .unwrap();
    let queue = format!(
        r#"{{"page": 1, "pageSize": 500, "totalRecords": 1, "records": {}}}"#,
        fixture("radarr_queue_import_refused.json")
    );
    recorded.answer(Method::Get, &format!("{RADARR}/api/v3/queue"), 200, &queue);
}

/// The bodies of the events of one kind, oldest first.
pub(super) async fn bodies_of(pool: &PgPool, kind: &str) -> Vec<serde_json::Value> {
    sqlx::query_scalar("SELECT body FROM events WHERE kind = $1 ORDER BY id")
        .bind(kind)
        .fetch_all(pool)
        .await
        .unwrap()
}

/// The workspace's attention item of one act.
pub(super) async fn act_item(app: &axum::Router, act: i64) -> serde_json::Value {
    let ws = get_ok(app, "/api/v1/workspace").await;
    ws["attention"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == format!("act-{act}"))
        .cloned()
        .unwrap_or_else(|| panic!("act {act} is not in the bell: {ws}"))
}

/// A transport that holds the calls beyond GET to one address until it is let go: a manager that
/// does not answer its acts. Every other call goes to the recorded answers.
pub(super) struct Silent {
    pub(super) entered: Arc<tokio::sync::Notify>,
    pub(super) inner: Arc<Recorded>,
    pub(super) part: String,
    pub(super) open: tokio::sync::watch::Receiver<bool>,
}

#[async_trait::async_trait]
impl singularr::core::outbound::Transport for Silent {
    async fn send(
        &self,
        url: reqwest::Url,
        req: &singularr::core::outbound::OutRequest,
    ) -> Result<singularr::core::outbound::OutResponse, String> {
        if req.method != Method::Get && url.as_str().contains(&self.part) {
            self.entered.notify_one();
            let mut open = self.open.clone();
            while !*open.borrow() {
                if open.changed().await.is_err() {
                    break;
                }
            }
        }
        singularr::core::outbound::Transport::send(self.inner.as_ref(), url, req).await
    }

    fn sleeps(&self) -> bool {
        false
    }
}

// Keys that act: grants, the gate of every route, the record ------------------------------------

/// A key made by the owner with these grants, held to what this installation offers; its
/// `Authorization` header and its id.
pub(super) async fn granted(st: &AppState, name: &str, grants: Vec<Grant>) -> (String, i64) {
    let owner = Caller::Owner {
        email: "owner@example.com".into(),
    };
    let offered = singularr::api::gates::grantable(st);
    let made = auth::create_key(
        &st.pool,
        &st.journal,
        &owner,
        &NewApiKey {
            name: name.into(),
            grants,
        },
        &offered,
    )
    .await
    .unwrap();
    (format!("Bearer {}", made.secret), made.key.id)
}

/// The actors of the events of one kind, oldest first.
pub(super) async fn actors_of(pool: &PgPool, kind: &str) -> Vec<String> {
    sqlx::query_scalar("SELECT actor FROM events WHERE kind = $1 ORDER BY id")
        .bind(kind)
        .fetch_all(pool)
        .await
        .unwrap()
}
