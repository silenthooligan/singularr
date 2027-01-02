//! A change of management path keeps every title and what hangs on it. Each way the path can
//! change is here: a saved switch and its way back, an environment pin, a manager configured in
//! the environment or the instance file and then removed. The switch is the owner's, and the
//! Connected stack needs a configured Radarr or Sonarr. A title Plex lists and no manager links
//! stays: when a manager stops listing it, when its ids disagree with Plex's, when the Plex
//! credential changes, and through a listing with nothing in it after that change. A title only a
//! removed manager tracked leaves with it.
use super::*;
use serde_json::json;
use singularr::engines::MediaServer;

const KEY: &str = "general.managementPath";
const OWNER: [(&str, &str); 1] = [("x-auth-request-email", "owner@example.com")];
const PLEX_VARS: [(&str, &str); 2] = [("PLEX_URL", PLEX), ("PLEX_TOKEN", "plex-token")];
const EMPTY: &str = r#"{"MediaContainer": {"size": 0}}"#;
/// The show section: one show, with its TMDB, TVDB and IMDb ids.
const SHOWS: &str = r#"{"MediaContainer": {"size": 1, "totalSize": 1, "offset": 0, "Metadata": [
    {"ratingKey": "5001", "key": "/library/metadata/5001/children", "type": "show",
     "title": "Severance", "year": 2022, "addedAt": 1729948427,
     "Guid": [{"id": "imdb://tt11280740"}, {"id": "tmdb://95396"}, {"id": "tvdb://371980"}]}]}}"#;

/// The show section with the show's TMDB and IMDb ids only.
const SHOWS_NO_TVDB: &str = r#"{"MediaContainer": {"size": 1, "totalSize": 1, "offset": 0, "Metadata": [
    {"ratingKey": "5001", "key": "/library/metadata/5001/children", "type": "show",
     "title": "Severance", "year": 2022, "addedAt": 1729948427,
     "Guid": [{"id": "imdb://tt11280740"}, {"id": "tmdb://95396"}]}]}}"#;

/// The Plex server's answers: two movies, one of them in its Open Matte edition, and `shows`.
pub(super) fn record_plex(recorded: &Recorded, shows: &str) {
    let at = |path: &str| format!("{PLEX}{path}");
    recorded.answer(Method::Get, &at("/"), 200, &fixture("plex_root.json"));
    recorded.answer(
        Method::Get,
        &at("/library/sections"),
        200,
        &fixture("plex_library_sections.json"),
    );
    recorded.answer(
        Method::Get,
        &at("/library/sections/1/all?includeGuids=1&type=1"),
        200,
        &fixture("plex_section_movies.json"),
    );
    recorded.answer(
        Method::Get,
        &at("/library/sections/2/all?includeGuids=1&type=2"),
        200,
        shows,
    );
    recorded.answer(
        Method::Get,
        &at("/library/sections/5/all?includeGuids=1&type=1"),
        200,
        EMPTY,
    );
    for (kind, file) in [
        (8, "plex_music_artists.json"),
        (9, "plex_music_albums.json"),
        (10, "plex_music_tracks.json"),
    ] {
        recorded.answer(
            Method::Get,
            &at(&format!(
                "/library/sections/6/all?includeGuids=1&type={kind}"
            )),
            200,
            &fixture(file),
        );
    }
}

pub(super) fn plex(recorded: &Arc<Recorded>) -> Arc<dyn MediaServer> {
    Arc::new(
        singularr::engines::plex::connect(
            &singularr::core::config::MediaServerConfig {
                id: "plex".to_string(),
                kind: singularr::core::config::MediaServerKind::Plex,
                url: Some(PLEX.to_string()),
                secret: Some("plex-token".to_string()),
                web_url: None,
            },
            outbound(recorded.clone()),
        )
        .unwrap(),
    )
}

/// The settings of a process started with these variables and this instance file.
fn settings_of(
    vars: &[(&str, &str)],
    instance: Option<&str>,
) -> Arc<singularr::settings::Settings> {
    let mut env = BTreeMap::from([("DATABASE_URL", "postgres://x@127.0.0.1:1/x")]);
    env.extend(vars.iter().copied());
    let config = Config::with_instance(&env, instance.map(|text| ("instance.toml", text))).unwrap();
    Arc::new(singularr::settings::Settings::new(&config, &env, instance))
}

/// One Plex pass under these settings.
pub(super) async fn plex_pass(
    pool: &PgPool,
    settings: &Arc<singularr::settings::Settings>,
    server: &Arc<dyn MediaServer>,
) {
    try_plex_pass(pool, settings, server).await.unwrap();
}

/// One Plex pass under these settings that the sync refuses, for this reason.
async fn refused(
    pool: &PgPool,
    settings: &Arc<singularr::settings::Settings>,
    server: &Arc<dyn MediaServer>,
    reason: &str,
) {
    let why = try_plex_pass(pool, settings, server)
        .await
        .expect_err("the listing is refused, not applied");
    assert!(why.contains(reason), "{why}");
}

/// One Plex pass under these settings, as the sync reports it.
async fn try_plex_pass(
    pool: &PgPool,
    settings: &Arc<singularr::settings::Settings>,
    server: &Arc<dyn MediaServer>,
) -> Result<PassOk, String> {
    let config = Config::from(&BTreeMap::from([(
        "DATABASE_URL",
        "postgres://x@127.0.0.1:1/x",
    )]))
    .unwrap();
    let deps = SyncDeps {
        config: config.sync.clone(),
        settings: settings.clone(),
        pool: pool.clone(),
        journal: Journal::new(),
        engines: Arc::new(EngineSet::new(Vec::new(), None, Vec::new())),
        assess: Arc::new(Assessor::new(
            Arc::new(ActivePolicy::builtin()),
            "test-build",
        )),
        policy_event: None,
    };
    singularr::lifecycle::server::server_pass(&deps, server).await
}

/// The Open Matte movie as Radarr lists it, with its file, under these ids.
fn open_matte(tmdb: i64, imdb: Option<&str>) -> serde_json::Value {
    let folder = "/media/movies/2 Fast 2 Furious (2003) {tmdb-584}";
    let mut file = manager_file(
        7001,
        folder,
        "2 Fast 2 Furious (2003) {edition-Open Matte} [WEBDL-1080p].mkv",
        3_000_000_000,
    );
    file["movieId"] = json!(70);
    file["edition"] = json!("Open Matte");
    let mut movie = radarr_movie(70, "2 Fast 2 Furious", 2003, tmdb, folder, &file);
    if let Some(imdb) = imdb {
        movie["imdbId"] = json!(imdb);
    }
    movie
}

/// A movie Plex does not list, as Radarr lists it with its file.
fn the_matrix() -> serde_json::Value {
    let folder = "/media/movies/The Matrix (1999) {tmdb-603}";
    let mut file = manager_file(
        7101,
        folder,
        "The Matrix (1999) [WEBDL-1080p].mkv",
        2_000_000_000,
    );
    file["movieId"] = json!(71);
    let mut movie = radarr_movie(71, "The Matrix", 1999, 603, folder, &file);
    movie["imdbId"] = json!("tt0133093");
    movie
}

/// Radarr lists these movies with their files.
fn record_movies(recorded: &Recorded, movies: Vec<serde_json::Value>) {
    let files: Vec<serde_json::Value> = movies.iter().map(|m| m["movieFile"].clone()).collect();
    record_radarr(
        recorded,
        RADARR,
        &json!(movies).to_string(),
        &json!(files).to_string(),
    );
}

/// Radarr lists the Open Matte movie with its file.
fn record_manager(recorded: &Recorded) {
    record_movies(recorded, vec![open_matte(584, None)]);
}

/// One titles pass of that Radarr, with the Plex server configured beside it.
async fn manager_pass(pool: &PgPool, recorded: &Arc<Recorded>) {
    let out = outbound(recorded.clone());
    let radarr: Arc<dyn LibraryEngine> = Arc::new(Radarr::new(arr(
        "radarr",
        ArrKind::Radarr,
        "radarr",
        RADARR,
        &out,
    )));
    let mut engines = EngineSet::new(
        vec![radarr.clone()],
        None,
        slots(&[("radarr", "radarr", Some("radarr"))]),
    );
    engines.media_servers = vec![plex(recorded)];
    let journal = Journal::new();
    let deps = deps(
        pool,
        &journal,
        Arc::new(engines),
        &Arc::new(ActivePolicy::builtin()),
    );
    titles_pass(&deps, &radarr, true).await.unwrap();
}

/// Sonarr lists the show with its TVDB, TMDB and IMDb ids and its first season.
fn record_series(recorded: &Recorded) {
    let at = |path: &str| format!("{SONARR}/api/v3{path}");
    let series = json!([{
        "id": 1, "title": "Severance", "sortTitle": "severance", "status": "continuing",
        "year": 2022, "tvdbId": 371980, "tmdbId": 95396, "imdbId": "tt11280740",
        "seriesType": "standard", "monitored": true, "qualityProfileId": 4, "tags": [],
        "path": "/media/shows/Severance (2022) {tvdb-371980}", "added": "2025-12-21T05:00:00Z",
        "images": [], "seasons": [{"seasonNumber": 1, "monitored": true, "statistics": {
            "episodeFileCount": 0, "episodeCount": 9, "totalEpisodeCount": 9, "sizeOnDisk": 0,
            "percentOfEpisodes": 0}}],
        "statistics": {"seasonCount": 1, "episodeFileCount": 0, "episodeCount": 9,
                       "totalEpisodeCount": 9, "sizeOnDisk": 0}
    }]);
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
    recorded.answer(Method::Get, &at("/episodefile?seriesId=1"), 200, "[]");
    recorded.answer(
        Method::Get,
        &at("/queue"),
        200,
        &fixture("sonarr_queue.json"),
    );
}

/// One titles pass of that Sonarr, with the Plex server configured beside it.
async fn sonarr_pass(pool: &PgPool, recorded: &Arc<Recorded>) {
    let out = outbound(recorded.clone());
    let sonarr: Arc<dyn LibraryEngine> = Arc::new(Sonarr(arr(
        "sonarr",
        ArrKind::Sonarr,
        "sonarr",
        SONARR,
        &out,
    )));
    let mut engines = EngineSet::new(
        vec![sonarr.clone()],
        None,
        slots(&[("sonarr", "sonarr", Some("sonarr"))]),
    );
    engines.media_servers = vec![plex(recorded)];
    let journal = Journal::new();
    let deps = deps(
        pool,
        &journal,
        Arc::new(engines),
        &Arc::new(ActivePolicy::builtin()),
    );
    titles_pass(&deps, &sonarr, true).await.unwrap();
}

/// What the owner made around the titles the Native pass read: an edition the owner set on the
/// movie, a request, a play, a processing run, a rule's log line, a download, a Native grab of it
/// and the grab's import, a season and an episode of the show.
async fn attach(pool: &PgPool) {
    let movie = title_with_tmdb(pool, 584).await;
    let show = title_with_tmdb(pool, 95396).await;
    for (sql, id) in [
        (
            "INSERT INTO title_editions (title_id, key, label, wanted, is_default, rank, set_by)
             VALUES ($1, 'extended', 'Extended', true, false, 1, 'owner')",
            movie,
        ),
        (
            "INSERT INTO requests (site, seerr_id, kind, tmdb_id, request_status, media_status,
                                   status, requested_by, requested_at, title_id)
             VALUES ('plex', 41, 'movie', 584, 'approved', 'available', 'Available', 'A viewer',
                     now(), $1)",
            movie,
        ),
        (
            "INSERT INTO plays (server, kind, title, started_at, title_id)
             VALUES ('plex', 'movie', '2 Fast 2 Furious', now(), $1)",
            movie,
        ),
        (
            "INSERT INTO processing_runs (id, integration, job_id, flow, state, created_at, raw,
                                          title_id)
             VALUES ('bridge:path-change', 'bridge', 'path-change', 'remux', 'imported', now(), '{}',
                     $1)",
            movie,
        ),
        (
            "INSERT INTO seasons (title_id, season_number, episode_count) VALUES ($1, 1, 9)",
            show,
        ),
        (
            "INSERT INTO episodes (title_id, season_number, episode_number, name)
             VALUES ($1, 1, 1, 'Good News About Hell')",
            show,
        ),
        (
            "INSERT INTO processing_rule_log (rule_id, rule_version, title_id, path, service, flow,
                                              outcome)
             VALUES ((SELECT id FROM processing_rules WHERE name = 'Path change'), 1, $1,
                     '/media/movies/2 Fast 2 Furious.mkv', 'bridge', 'remux', 'sent')",
            movie,
        ),
        (
            "INSERT INTO downloads (hash, client, name, state, title_id)
             VALUES ('147E6690379BCAC2718AAA6A0D4089BFED6737B2', 'qbittorrent',
                     '2.Fast.2.Furious.2003.1080p', 'seed', $1)",
            movie,
        ),
        (
            "INSERT INTO native_grabs (act_id, library_id, library_revision, library_name, kind,
                 tmdb_id, title_id, title, year, profile, source, indexer_id, indexer, release_key,
                 release, protocol, client, mark, searched_at, verdict)
             VALUES ((SELECT id FROM acts WHERE idempotency_key = 'grab-path-change'), 'native', 1,
                 'Native', 'movie', 584, $1, '2 Fast 2 Furious', 2003, 'movies-hd', 'feed-x', 1,
                 'Torrents', 'r1', '2.Fast.2.Furious.2003.1080p', 'torrent', 'qbittorrent',
                 'singularr-0000000000000000', now(), 'accepted')",
            movie,
        ),
        (
            "INSERT INTO native_imports (grab_act_id, client, download_id, library_id,
                 library_revision, kind, tmdb_id, title_id, title, year, profile, release, protocol)
             VALUES ((SELECT id FROM acts WHERE idempotency_key = 'grab-path-change'),
                 'qbittorrent', '147E6690379BCAC2718AAA6A0D4089BFED6737B2', 'native', 1, 'movie',
                 584, $1, '2 Fast 2 Furious', 2003, 'movies-hd', '2.Fast.2.Furious.2003.1080p',
                 'torrent')",
            movie,
        ),
    ] {
        if sql.contains("processing_rule_log") {
            sqlx::query(
                "INSERT INTO processing_rules (name, enabled, run_on, service, flow, created_by,
                                               updated_by)
                 VALUES ('Path change', true, 'import', 'bridge', 'remux', 'user:o', 'user:o')",
            )
            .execute(pool)
            .await
            .unwrap();
        }
        if sql.contains("native_grabs") {
            sqlx::query(
                "INSERT INTO acts (integration, action, idempotency_key, request_hash, request,
                                   state, actor, kind)
                 VALUES ('qbittorrent', 'grab', 'grab-path-change', 'h', '{}', 'sent',
                         'user:owner@example.com', 'client')",
            )
            .execute(pool)
            .await
            .unwrap();
        }
        sqlx::query(sql).bind(id).execute(pool).await.unwrap();
    }
}

/// Every title by its kind and TMDB id with its id, and what hangs on a title with the id of
/// its title: the owner's edition, the request, the play, the run, the rule's log line, the
/// download, the Native grab and its import (whose titles have no foreign key), the season and
/// the episode.
async fn kept(pool: &PgPool) -> Vec<(String, Option<i64>)> {
    sqlx::query_as(
        "SELECT 'title ' || kind || ' ' || COALESCE(tmdb_id::text, ''), id FROM titles
         UNION ALL SELECT 'edition ' || key, title_id FROM title_editions WHERE set_by = 'owner'
         UNION ALL SELECT 'request ' || seerr_id, title_id FROM requests
         UNION ALL SELECT 'play ' || title, title_id FROM plays
         UNION ALL SELECT 'run ' || id, title_id FROM processing_runs
         UNION ALL SELECT 'rule log ' || path, title_id FROM processing_rule_log
         UNION ALL SELECT 'download ' || name, title_id FROM downloads
         UNION ALL SELECT 'grab ' || title, title_id FROM native_grabs
         UNION ALL SELECT 'import ' || title, title_id FROM native_imports
         UNION ALL SELECT 'season ' || season_number, title_id FROM seasons
         UNION ALL SELECT 'episode ' || season_number || 'x' || episode_number, title_id
                   FROM episodes
         ORDER BY 1",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

fn title_id(made: &[(String, Option<i64>)], label: &str) -> i64 {
    made.iter()
        .find(|(k, _)| k == label)
        .and_then(|(_, id)| *id)
        .unwrap_or_else(|| panic!("{label}: {made:?}"))
}

async fn removals(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM events WHERE kind = 'title_removed'")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The removals that took a title out of the catalog, not only a manager's link to it.
async fn gone(pool: &PgPool) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM events
         WHERE kind = 'title_removed' AND (body ->> 'gone_from_catalog')::boolean",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Whether one of the title's Plex rows holds it.
async fn holding(pool: &PgPool, id: i64) -> bool {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM title_server WHERE title_id = $1 AND native_holding)",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// The Plex rows without a section: rows a change of credential kept that no pass has read since.
async fn unattributed(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM title_server WHERE library_id IS NULL")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// What hangs on one title: every row of [`kept`] with its id but the title's own.
fn on_title(made: &[(String, Option<i64>)], id: i64) -> Vec<String> {
    made.iter()
        .filter(|(k, at)| *at == Some(id) && !k.starts_with("title "))
        .map(|(k, _)| k.clone())
        .collect()
}

/// The titles of the catalog.
fn titles(made: &[(String, Option<i64>)]) -> usize {
    made.iter().filter(|(k, _)| k.starts_with("title ")).count()
}

/// The Plex runtime a start with this token takes: a credential other than the last one's
/// starts from what the last one read, as a start with a new token does.
async fn rotate(t: &TestDb, token: &str) {
    use singularr::lifecycle::plex_runtime::Lease;
    let admin = std::env::var("SINGULARR_TEST_DATABASE_URL").unwrap();
    let url = format!("{}/{}", admin.rsplit_once('/').unwrap().0, t.name);
    let config = Config::from(&BTreeMap::from([
        ("DATABASE_URL", url.as_str()),
        ("PLEX_URL", PLEX),
        ("PLEX_TOKEN", token),
    ]))
    .unwrap();
    drop(Lease::acquire(&config, 0).await.unwrap());
    // A closed session releases its lock a moment later; the next start waits for that.
    for _ in 0..200 {
        let held: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' AND granted
               AND database = (SELECT oid FROM pg_database WHERE datname = current_database())",
        )
        .fetch_one(&t.pool)
        .await
        .unwrap();
        if held == 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the Plex runtime's lock was not released");
}

/// Whether a title reads as not managed: the media server holds it and no manager links it.
async fn unmanaged(pool: &PgPool, id: i64) -> bool {
    let detail = catalog::title(pool, &lanes(), id).await.unwrap();
    detail.engines.is_empty() && !detail.native_holdings.is_empty()
}

/// The Native catalog of the Plex server, with what the owner made around it.
async fn native_catalog(
    pool: &PgPool,
    settings: &Arc<singularr::settings::Settings>,
    server: &Arc<dyn MediaServer>,
) -> Vec<(String, Option<i64>)> {
    assert_eq!(settings.text(KEY).as_deref(), Some("native"));
    plex_pass(pool, settings, server).await;
    attach(pool).await;
    let made = kept(pool).await;
    assert_eq!((titles(&made), made.len()), (3, 13), "{made:?}");
    made
}

/// The owner's switch to the Connected stack is refused without a manager, in Settings and in
/// Setup. A switch an earlier version saved keeps every title through the next Plex pass, each
/// reading as not managed, and the owner's switch back keeps them with the same ids.
#[tokio::test]
async fn a_saved_switch_to_connected_and_back_keeps_every_title_and_what_hangs_on_it() {
    let Some(t) = TestDb::new("path_saved").await else {
        return;
    };
    let p = &t.pool;
    let recorded = Recorded::new();
    record_plex(&recorded, SHOWS);
    let server = plex(&recorded);
    let st = state_on(p, Journal::new(), &PLEX_VARS, recorded.clone());
    let app = routes::router(st.clone());
    let before = native_catalog(p, &st.settings, &server).await;
    let snapshot = job_and_permission_snapshot(p).await;
    let impact = get_ok(&app, "/api/v1/setup/impact").await;

    let connected = json!({"values": {KEY: "connected"}}).to_string();
    let (status, _, refused) =
        call(&app, "PATCH", "/api/v1/settings", &OWNER, Some(&connected)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
    assert!(refused["errors"][KEY].is_string(), "{refused}");
    let setup = r#"{"from":"path","step":"server","managementPath":"connected"}"#;
    let (status, _, refused) = call(&app, "PATCH", "/api/v1/setup", &OWNER, Some(setup)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
    assert!(refused["errors"][KEY].is_string(), "{refused}");
    assert_eq!(st.settings.text(KEY).as_deref(), Some("native"));

    assert_eq!(get_ok(&app, "/api/v1/setup/impact").await, impact);
    assert_eq!(job_and_permission_snapshot(p).await, snapshot);
    // The path an earlier version let the owner save: the Connected stack with no manager.
    sqlx::query(
        r#"INSERT INTO settings (scope, key, value, saved_by)
           VALUES ('instance', $1, '"connected"', 'user:owner@example.com')"#,
    )
    .bind(KEY)
    .execute(p)
    .await
    .unwrap();
    st.settings.reload(p).await.unwrap();
    assert_eq!(st.settings.text(KEY).as_deref(), Some("connected"));
    // The same value again changes nothing and is taken.
    let (status, _, again) =
        call(&app, "PATCH", "/api/v1/settings", &OWNER, Some(&connected)).await;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(st.settings.text(KEY).as_deref(), Some("connected"));
    // The configuration check says what the path lacks, as it does for the pin.
    let (status, _, system) = call(&app, "GET", "/api/v1/system", &OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{system}");
    let check = system["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "configuration")
        .unwrap();
    assert_eq!(check["state"], json!("warn"), "{check}");
    assert!(
        check["detail"]
            .as_str()
            .unwrap()
            .contains("neither Radarr nor Sonarr is configured"),
        "{check}"
    );
    plex_pass(p, &st.settings, &server).await;
    assert_eq!(kept(p).await, before);
    assert_eq!(removals(p).await, 0);
    for label in ["title movie 584", "title movie 11974", "title show 95396"] {
        assert!(unmanaged(p, title_id(&before, label)).await, "{label}");
    }

    let native = json!({"values": {KEY: "native"}}).to_string();
    let (status, _, saved) = call(&app, "PATCH", "/api/v1/settings", &OWNER, Some(&native)).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(st.settings.text(KEY).as_deref(), Some("native"));
    plex_pass(p, &st.settings, &server).await;
    assert_eq!(kept(p).await, before);
    assert_eq!(removals(p).await, 0);
    assert_eq!(get_ok(&app, "/api/v1/setup/impact").await, impact);
    assert_eq!(job_and_permission_snapshot(p).await, snapshot);
    t.drop_db().await;
}

/// A key cannot change the management path, whatever its grants; the owner can.
#[tokio::test]
async fn only_the_owner_switches_the_path_whatever_a_key_may_do() {
    let Some(t) = TestDb::new("path_owner").await else {
        return;
    };
    let st = state_on(&t.pool, Journal::new(), &PLEX_VARS, Recorded::new());
    let (key, _) = granted(&st, "Every grant", vec![Grant::whole(Area::All)]).await;
    let app = routes::router(st.clone());
    let bearer = [("authorization", key.as_str())];
    for value in ["native", "connected"] {
        let body = json!({"values": {KEY: value}}).to_string();
        let (status, _, why) = call(&app, "PATCH", "/api/v1/settings", &bearer, Some(&body)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{why}");
        assert!(
            why.to_string()
                .contains("Management path is the owner's alone."),
            "{why}"
        );
    }
    for (who, editable) in [(&bearer[..], false), (&OWNER[..], true)] {
        let (status, _, data) = call(&app, "GET", "/api/v1/settings", who, None).await;
        assert_eq!(status, StatusCode::OK);
        let view: singularr::settings::model::SettingsView = serde_json::from_value(data).unwrap();
        let field = view
            .sections
            .iter()
            .flat_map(|s| &s.groups)
            .flat_map(|g| &g.fields)
            .find(|f| f.key == KEY)
            .unwrap();
        assert_eq!(field.editable, editable);
    }
    let changes: i64 =
        sqlx::query_scalar("SELECT count(*) FROM events WHERE kind = 'setting_changed'")
            .fetch_one(&t.pool)
            .await
            .unwrap();
    assert_eq!(changes, 0);
    assert_eq!(st.settings.text(KEY).as_deref(), Some("native"));
    t.drop_db().await;
}

/// `SINGULARR_MANAGEMENT_PATH=connected` and its removal keep every title with its id. A title
/// still leaves when the media server no longer has it.
#[tokio::test]
async fn an_environment_pin_to_connected_and_its_removal_keep_every_title() {
    let Some(t) = TestDb::new("path_pin").await else {
        return;
    };
    let p = &t.pool;
    let recorded = Recorded::new();
    record_plex(&recorded, SHOWS);
    let server = plex(&recorded);
    let native = settings_of(&PLEX_VARS, None);
    let before = native_catalog(p, &native, &server).await;

    let pinned = settings_of(
        &[
            PLEX_VARS[0],
            PLEX_VARS[1],
            ("SINGULARR_MANAGEMENT_PATH", "connected"),
        ],
        None,
    );
    assert_eq!(pinned.text(KEY).as_deref(), Some("connected"));
    for settings in [&pinned, &native] {
        plex_pass(p, settings, &server).await;
        assert_eq!(kept(p).await, before);
        assert_eq!(removals(p).await, 0);
    }

    record_plex(&recorded, EMPTY);
    plex_pass(p, &pinned, &server).await;
    let show = title_id(&before, "title show 95396");
    let after = kept(p).await;
    assert!(after.iter().all(|(_, id)| *id != Some(show)), "{after:?}");
    // The show, its season and its episode.
    assert_eq!(after.len(), before.len() - 3, "{after:?}");
    assert_eq!(removals(p).await, 1);
    t.drop_db().await;
}

/// A manager configured selects the Connected stack: it takes the movie it lists under the
/// movie's id, and the Plex pass keeps the titles no manager links. The manager removed
/// (Native again): its link goes and every title stays with its id.
async fn manager_round_trip(test: &str, manager: &[(&str, &str)], instance: Option<&str>) {
    let Some(t) = TestDb::new(test).await else {
        return;
    };
    let p = &t.pool;
    let recorded = Recorded::new();
    record_plex(&recorded, SHOWS);
    record_manager(&recorded);
    let server = plex(&recorded);
    let native = settings_of(&PLEX_VARS, None);
    let before = native_catalog(p, &native, &server).await;
    let movie = title_id(&before, "title movie 584");

    let mut vars = PLEX_VARS.to_vec();
    vars.extend_from_slice(manager);
    let configured = settings_of(&vars, instance);
    assert_eq!(configured.text(KEY).as_deref(), Some("connected"));
    manager_pass(p, &recorded).await;
    assert_eq!(title_with_tmdb(p, 584).await, movie);
    plex_pass(p, &configured, &server).await;
    assert_eq!(kept(p).await, before);
    assert_eq!(removals(p).await, 0);
    assert!(!unmanaged(p, movie).await);
    // The movie's Plex row does not hold it while Radarr links it.
    assert!(!holding(p, movie).await);
    for label in ["title movie 11974", "title show 95396"] {
        assert!(unmanaged(p, title_id(&before, label)).await, "{label}");
    }

    // Radarr leaves the configuration; Plex and the Seerr the request came from stay.
    let unlisted = Config::from(&BTreeMap::from([
        ("DATABASE_URL", "postgres://x@127.0.0.1:1/x"),
        ("PLEX_URL", PLEX),
        ("PLEX_TOKEN", "plex-token"),
        ("SEERR_URL", SEERR),
    ]))
    .unwrap();
    let pruned = singularr::api::state::prune_unconfigured(p, &Journal::new(), &unlisted)
        .await
        .unwrap();
    assert_eq!(
        (pruned.catalog.title_links, pruned.catalog.titles),
        (1, 0),
        "{pruned:?}"
    );
    assert_eq!(kept(p).await, before);
    assert!(unmanaged(p, movie).await);
    plex_pass(p, &native, &server).await;
    assert_eq!(kept(p).await, before);
    assert_eq!(removals(p).await, 0);
    t.drop_db().await;
}

#[tokio::test]
async fn a_manager_configured_then_removed_keeps_every_title() {
    manager_round_trip(
        "path_manager",
        &[("RADARR_URL", RADARR), ("RADARR_API_KEY", "test-key")],
        None,
    )
    .await;
}

#[tokio::test]
async fn a_manager_of_the_instance_file_configured_then_removed_keeps_every_title() {
    let instance =
        format!("[[integration]]\nid = \"radarr\"\ntype = \"radarr\"\nurl = \"{RADARR}\"\n");
    manager_round_trip(
        "path_instance",
        &[("RADARR_API_KEY", "test-key")],
        Some(&instance),
    )
    .await;
}

/// Radarr removed takes the titles only it tracked, and keeps every title Plex lists. The movie
/// Plex does not list leaves with Radarr; its request stays, without its title.
#[tokio::test]
async fn a_manager_removed_takes_only_the_titles_it_alone_tracked() {
    let Some(t) = TestDb::new("path_manager_only").await else {
        return;
    };
    let p = &t.pool;
    let recorded = Recorded::new();
    record_plex(&recorded, SHOWS);
    record_movies(&recorded, vec![open_matte(584, None), the_matrix()]);
    let server = plex(&recorded);
    let native = settings_of(&PLEX_VARS, None);
    let before = native_catalog(p, &native, &server).await;
    let configured = settings_of(
        &[
            PLEX_VARS[0],
            PLEX_VARS[1],
            ("RADARR_URL", RADARR),
            ("RADARR_API_KEY", "test-key"),
        ],
        None,
    );
    manager_pass(p, &recorded).await;
    let matrix = title_with_tmdb(p, 603).await;
    for sql in [
        "INSERT INTO title_editions (title_id, key, label, wanted, is_default, rank, set_by)
         VALUES ($1, 'extended', 'Extended', true, false, 1, 'owner')",
        "INSERT INTO requests (site, seerr_id, kind, tmdb_id, request_status, media_status,
                               status, requested_by, requested_at, title_id)
         VALUES ('plex', 42, 'movie', 603, 'approved', 'available', 'Available', 'A viewer',
                 now(), $1)",
    ] {
        sqlx::query(sql).bind(matrix).execute(p).await.unwrap();
    }
    plex_pass(p, &configured, &server).await;

    let unlisted = Config::from(&BTreeMap::from([
        ("DATABASE_URL", "postgres://x@127.0.0.1:1/x"),
        ("PLEX_URL", PLEX),
        ("PLEX_TOKEN", "plex-token"),
        ("SEERR_URL", SEERR),
    ]))
    .unwrap();
    let pruned = singularr::api::state::prune_unconfigured(p, &Journal::new(), &unlisted)
        .await
        .unwrap();
    assert_eq!(
        (pruned.catalog.title_links, pruned.catalog.titles),
        (2, 1),
        "{pruned:?}"
    );
    for settings in [None, Some(&native)] {
        if let Some(settings) = settings {
            plex_pass(p, settings, &server).await;
        }
        let mut after = kept(p).await;
        after.sort();
        let mut expected = before.clone();
        expected.push(("request 42".to_string(), None));
        expected.sort();
        assert_eq!(after, expected);
    }
    t.drop_db().await;
}

/// Radarr's ids for the Native movie disagree with Plex's (`tmdb`, `imdb`): Radarr takes the
/// movie under its own ids, and the movie keeps its id and what hangs on it, after the manager's
/// pass and after the next Plex pass.
async fn ids_disagree(test: &str, tmdb: i64, imdb: &str) {
    let Some(t) = TestDb::new(test).await else {
        return;
    };
    let p = &t.pool;
    let recorded = Recorded::new();
    record_plex(&recorded, SHOWS);
    record_movies(&recorded, vec![open_matte(tmdb, Some(imdb))]);
    let server = plex(&recorded);
    let native = settings_of(&PLEX_VARS, None);
    let before = native_catalog(p, &native, &server).await;
    let movie = title_id(&before, "title movie 584");
    let configured = settings_of(
        &[
            PLEX_VARS[0],
            PLEX_VARS[1],
            ("RADARR_URL", RADARR),
            ("RADARR_API_KEY", "test-key"),
        ],
        None,
    );
    manager_pass(p, &recorded).await;
    for pass in ["the manager's pass", "the next Plex pass"] {
        if pass == "the next Plex pass" {
            plex_pass(p, &configured, &server).await;
        }
        let after = kept(p).await;
        assert_eq!(titles(&after), 3, "{pass}: {after:?}");
        assert_eq!(on_title(&after, movie), on_title(&before, movie), "{pass}");
        let ids: (i64, Option<String>) =
            sqlx::query_as("SELECT tmdb_id, imdb_id FROM titles WHERE id = $1")
                .bind(movie)
                .fetch_one(p)
                .await
                .unwrap();
        assert_eq!(ids, (tmdb, Some(imdb.to_string())), "{pass}");
        assert!(!unmanaged(p, movie).await, "{pass}");
        assert_eq!(gone(p).await, 0, "{pass}");
    }
    t.drop_db().await;
}

#[tokio::test]
async fn a_manager_with_another_imdb_id_takes_the_native_movie_under_its_id() {
    ids_disagree("path_ids_imdb", 584, "tt0322258").await;
}

#[tokio::test]
async fn a_manager_with_another_tmdb_id_takes_the_native_movie_under_its_id() {
    ids_disagree("path_ids_tmdb", 1584, "tt0322259").await;
}

/// On the Connected stack, Radarr stops listing a movie Plex still lists: the movie stays with its
/// id and what hangs on it, held by Plex, and reads as not managed.
#[tokio::test]
async fn a_movie_a_manager_stops_listing_stays_while_plex_lists_it() {
    let Some(t) = TestDb::new("path_manager_drops").await else {
        return;
    };
    let p = &t.pool;
    let recorded = Recorded::new();
    record_plex(&recorded, SHOWS);
    record_manager(&recorded);
    let server = plex(&recorded);
    let native = settings_of(&PLEX_VARS, None);
    let before = native_catalog(p, &native, &server).await;
    let movie = title_id(&before, "title movie 584");
    let configured = settings_of(
        &[
            PLEX_VARS[0],
            PLEX_VARS[1],
            ("RADARR_URL", RADARR),
            ("RADARR_API_KEY", "test-key"),
        ],
        None,
    );
    manager_pass(p, &recorded).await;
    plex_pass(p, &configured, &server).await;
    assert!(!holding(p, movie).await);

    record_movies(&recorded, Vec::new());
    manager_pass(p, &recorded).await;
    assert_eq!(kept(p).await, before);
    assert_eq!(gone(p).await, 0);
    assert!(holding(p, movie).await);
    assert!(unmanaged(p, movie).await);
    plex_pass(p, &configured, &server).await;
    assert_eq!(kept(p).await, before);
    assert_eq!(gone(p).await, 0);
    assert!(unmanaged(p, movie).await);
    t.drop_db().await;
}

/// Sonarr takes the Native show under its TVDB id, with the owner's season and episode; Sonarr
/// removed, Plex holds the show again with them.
#[tokio::test]
async fn sonarr_takes_a_native_show_and_leaves_it_to_plex() {
    let Some(t) = TestDb::new("path_sonarr").await else {
        return;
    };
    let p = &t.pool;
    let recorded = Recorded::new();
    record_plex(&recorded, SHOWS_NO_TVDB);
    record_series(&recorded);
    let server = plex(&recorded);
    let native = settings_of(&PLEX_VARS, None);
    let before = native_catalog(p, &native, &server).await;
    let show = title_id(&before, "title show 95396");
    let key = |p: &PgPool| {
        let p = p.clone();
        async move {
            sqlx::query_scalar::<_, String>("SELECT ext_key FROM titles WHERE id = $1")
                .bind(show)
                .fetch_one(&p)
                .await
                .unwrap()
        }
    };
    assert_eq!(key(p).await, "show:tmdb:95396");

    let configured = settings_of(
        &[
            PLEX_VARS[0],
            PLEX_VARS[1],
            ("SONARR_URL", SONARR),
            ("SONARR_API_KEY", "test-key"),
        ],
        None,
    );
    assert_eq!(configured.text(KEY).as_deref(), Some("connected"));
    sonarr_pass(p, &recorded).await;
    assert_eq!(key(p).await, "show:tvdb:371980");
    assert_eq!(kept(p).await, before);
    assert!(!unmanaged(p, show).await);

    let unlisted = Config::from(&BTreeMap::from([
        ("DATABASE_URL", "postgres://x@127.0.0.1:1/x"),
        ("PLEX_URL", PLEX),
        ("PLEX_TOKEN", "plex-token"),
        ("SEERR_URL", SEERR),
    ]))
    .unwrap();
    let pruned = singularr::api::state::prune_unconfigured(p, &Journal::new(), &unlisted)
        .await
        .unwrap();
    assert_eq!(
        (pruned.catalog.title_links, pruned.catalog.titles),
        (1, 0),
        "{pruned:?}"
    );
    assert_eq!(kept(p).await, before);
    assert!(unmanaged(p, show).await);
    plex_pass(p, &native, &server).await;
    assert_eq!(kept(p).await, before);
    assert_eq!(removals(p).await, 0);
    t.drop_db().await;
}

/// Where a configured manager fixes the path, a key with every grant gets 403 like anywhere
/// else, and the owner learns the value is fixed. Setup is the owner's alone.
#[tokio::test]
async fn a_key_is_forbidden_where_a_manager_fixes_the_path() {
    let Some(t) = TestDb::new("path_fixed_key").await else {
        return;
    };
    let st = state_on(
        &t.pool,
        Journal::new(),
        &[
            PLEX_VARS[0],
            PLEX_VARS[1],
            ("RADARR_URL", RADARR),
            ("RADARR_API_KEY", "test-key"),
        ],
        Recorded::new(),
    );
    assert_eq!(st.settings.text(KEY).as_deref(), Some("connected"));
    let (key, _) = granted(&st, "Every grant", vec![Grant::whole(Area::All)]).await;
    let app = routes::router(st.clone());
    let bearer = [("authorization", key.as_str())];
    for value in ["native", "connected"] {
        let body = json!({"values": {KEY: value}}).to_string();
        let (status, _, why) = call(&app, "PATCH", "/api/v1/settings", &bearer, Some(&body)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{why}");
        assert!(
            why.to_string()
                .contains("Management path is the owner's alone."),
            "{why}"
        );
        let (status, _, why) = call(&app, "PATCH", "/api/v1/settings", &OWNER, Some(&body)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{why}");
        let setup = json!({"from": "path", "step": "server", "managementPath": value}).to_string();
        let (status, _, why) = call(&app, "PATCH", "/api/v1/setup", &bearer, Some(&setup)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{why}");
    }
    assert_eq!(st.settings.text(KEY).as_deref(), Some("connected"));
    t.drop_db().await;
}

/// A change of the Plex credential removes no title: on the Native path every title keeps its id
/// and what hangs on it through the change and the next pass. A title the next pass no longer
/// finds leaves, with its event.
#[tokio::test]
async fn a_new_plex_credential_keeps_every_native_title() {
    let Some(t) = TestDb::new("path_rotate_native").await else {
        return;
    };
    let p = &t.pool;
    let recorded = Recorded::new();
    record_plex(&recorded, SHOWS);
    let server = plex(&recorded);
    let native = settings_of(&PLEX_VARS, None);
    rotate(&t, "plex-token").await;
    let before = native_catalog(p, &native, &server).await;

    rotate(&t, "rotated-token").await;
    assert_eq!(kept(p).await, before);
    assert_eq!(removals(p).await, 0);
    plex_pass(p, &native, &server).await;
    assert_eq!(kept(p).await, before);
    assert_eq!(removals(p).await, 0);

    rotate(&t, "plex-token").await;
    record_plex(&recorded, EMPTY);
    plex_pass(p, &native, &server).await;
    let show = title_id(&before, "title show 95396");
    let after = kept(p).await;
    assert!(after.iter().all(|(_, id)| *id != Some(show)), "{after:?}");
    assert_eq!(after.len(), before.len() - 3, "{after:?}");
    assert_eq!(removals(p).await, 1);
    t.drop_db().await;
}

/// On the Connected stack, a change of the Plex credential keeps the titles Plex holds for no
/// manager, as the movie Radarr links.
#[tokio::test]
async fn a_new_plex_credential_keeps_the_titles_plex_holds_on_connected() {
    let Some(t) = TestDb::new("path_rotate_connected").await else {
        return;
    };
    let p = &t.pool;
    let recorded = Recorded::new();
    record_plex(&recorded, SHOWS);
    record_manager(&recorded);
    let server = plex(&recorded);
    let native = settings_of(&PLEX_VARS, None);
    rotate(&t, "plex-token").await;
    let before = native_catalog(p, &native, &server).await;
    let configured = settings_of(
        &[
            PLEX_VARS[0],
            PLEX_VARS[1],
            ("RADARR_URL", RADARR),
            ("RADARR_API_KEY", "test-key"),
        ],
        None,
    );
    manager_pass(p, &recorded).await;
    plex_pass(p, &configured, &server).await;

    rotate(&t, "rotated-token").await;
    assert_eq!(kept(p).await, before);
    assert_eq!(removals(p).await, 0);
    plex_pass(p, &configured, &server).await;
    assert_eq!(kept(p).await, before);
    assert_eq!(removals(p).await, 0);
    assert!(!unmanaged(p, title_id(&before, "title movie 584")).await);
    for label in ["title movie 11974", "title show 95396"] {
        assert!(unmanaged(p, title_id(&before, label)).await, "{label}");
    }
    t.drop_db().await;
}

/// After a change of the Plex credential, a listing with no section, or with no movie or show,
/// is refused while the change's kept rows still hold titles: on the Native path every title
/// stays with what hangs on it, and the next full listing reads the kept rows again.
#[tokio::test]
async fn an_empty_listing_after_a_new_plex_credential_removes_no_native_title() {
    let Some(t) = TestDb::new("path_rotate_empty_native").await else {
        return;
    };
    let p = &t.pool;
    let recorded = Recorded::new();
    record_plex(&recorded, SHOWS);
    let server = plex(&recorded);
    let native = settings_of(&PLEX_VARS, None);
    rotate(&t, "plex-token").await;
    let before = native_catalog(p, &native, &server).await;

    rotate(&t, "rotated-token").await;
    let sections = format!("{PLEX}/library/sections");
    recorded.answer(Method::Get, &sections, 200, EMPTY);
    refused(p, &native, &server, "no section").await;
    assert_eq!(kept(p).await, before);
    record_plex(&recorded, EMPTY);
    let movies = format!("{PLEX}/library/sections/1/all?includeGuids=1&type=1");
    recorded.answer(Method::Get, &movies, 200, EMPTY);
    refused(p, &native, &server, "no movie or show").await;
    assert_eq!(kept(p).await, before);
    assert_eq!(removals(p).await, 0);

    record_plex(&recorded, SHOWS);
    plex_pass(p, &native, &server).await;
    assert_eq!(kept(p).await, before);
    assert_eq!(removals(p).await, 0);
    assert_eq!(unattributed(p).await, 0);
    t.drop_db().await;
}

/// On the Connected stack, a listing with nothing in it after a change of the Plex credential is
/// refused too: the titles Plex holds for no manager stay, and read as not managed again after
/// the next full listing.
#[tokio::test]
async fn an_empty_listing_after_a_new_plex_credential_keeps_the_titles_plex_holds_on_connected() {
    let Some(t) = TestDb::new("path_rotate_empty_connected").await else {
        return;
    };
    let p = &t.pool;
    let recorded = Recorded::new();
    record_plex(&recorded, SHOWS);
    record_manager(&recorded);
    let server = plex(&recorded);
    let native = settings_of(&PLEX_VARS, None);
    rotate(&t, "plex-token").await;
    let before = native_catalog(p, &native, &server).await;
    let configured = settings_of(
        &[
            PLEX_VARS[0],
            PLEX_VARS[1],
            ("RADARR_URL", RADARR),
            ("RADARR_API_KEY", "test-key"),
        ],
        None,
    );
    manager_pass(p, &recorded).await;
    plex_pass(p, &configured, &server).await;

    rotate(&t, "rotated-token").await;
    let sections = format!("{PLEX}/library/sections");
    recorded.answer(Method::Get, &sections, 200, EMPTY);
    refused(p, &configured, &server, "no section").await;
    assert_eq!(kept(p).await, before);
    assert_eq!(removals(p).await, 0);

    record_plex(&recorded, SHOWS);
    plex_pass(p, &configured, &server).await;
    assert_eq!(kept(p).await, before);
    assert_eq!(removals(p).await, 0);
    assert_eq!(unattributed(p).await, 0);
    for label in ["title movie 11974", "title show 95396"] {
        assert!(unmanaged(p, title_id(&before, label)).await, "{label}");
    }
    t.drop_db().await;
}

pub(super) async fn job_and_permission_snapshot(p: &PgPool) -> serde_json::Value {
    sqlx::query_scalar("SELECT jsonb_build_object(
        'permissions',(SELECT jsonb_agg(jsonb_build_array(id, grants, revoked_at) ORDER BY id) FROM api_keys),
        'schedules',(SELECT jsonb_agg(jsonb_build_array(key, integration, enabled) ORDER BY key) FROM job_schedules),
        'jobs',(SELECT count(*) FROM jobs),
        'claims',(SELECT count(*) FROM download_claims),
        'acts',(SELECT count(*) FROM acts))").fetch_one(p).await.unwrap()
}

#[tokio::test]
async fn preview_uses_exact_title_identity_and_leaves_the_installation_alone() {
    let Some(t) = TestDb::new("path_impact").await else {
        return;
    };
    let p = &t.pool;
    let recorded = Recorded::new();
    record_plex(&recorded, SHOWS);
    record_manager(&recorded);
    let server = plex(&recorded);
    let st = state_on(p, Journal::new(), &PLEX_VARS, recorded.clone());
    let before = native_catalog(p, &st.settings, &server).await;
    manager_pass(p, &recorded).await;
    let (token, _) = granted(&st, "All permissions", vec![Grant::whole(Area::All)]).await;
    let app = routes::router(st.clone());
    sqlx::query(
        "INSERT INTO download_claims(manager,source,download_id,queue_id)
        SELECT 'radarr','queue',download_id,7 FROM native_imports",
    )
    .execute(p)
    .await
    .unwrap();
    sqlx::query("INSERT INTO job_schedules(key,kind,integration,queue,every_secs,floor_secs,next_run_at)
        VALUES('radarr:titles','manager.titles','radarr','default',600,60,now()) ON CONFLICT DO NOTHING").execute(p).await.unwrap();
    let snapshot = job_and_permission_snapshot(p).await;
    let url = "/api/v1/setup/impact";
    assert_eq!(
        call(&app, "GET", url, &[("authorization", token.as_str())], None)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let first = get_ok(&app, url).await;
    assert_eq!(first["identities"][0]["manager"], "radarr");
    assert_eq!(first["identities"][0]["onServer"], 1);
    assert_eq!(first["identities"][0]["exclusive"], 0);
    assert_eq!(first["claims"][0]["overlapping"], 1);
    assert_eq!(first["work"][0]["library"], "native");
    assert_eq!(first["work"][0]["imports"], 1);
    assert!(
        first["schedules"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["key"] == "radarr:titles")
    );
    assert_eq!(get_ok(&app, url).await, first);
    assert_eq!(kept(p).await, before);
    assert_eq!(job_and_permission_snapshot(p).await, snapshot);
    assert_eq!(st.settings.text(KEY).as_deref(), Some("native"));
    // A confirmed grab and its manager claim can exist before import sees it.
    sqlx::raw_sql(
        "UPDATE native_grabs SET download_id=(SELECT download_id FROM native_imports);
        DELETE FROM native_imports;
        UPDATE acts SET state='confirmed' WHERE idempotency_key='grab-path-change';
        UPDATE downloads SET progress=0.45,owner='radarr',owner_source='queue';",
    )
    .execute(p)
    .await
    .unwrap();
    let active = get_ok(&app, url).await;
    assert_eq!(active["claims"][0]["overlapping"], 1);
    assert_eq!(active["work"][0]["activeDownloads"], 1);
    assert_eq!(active["work"][0]["imports"], 0);
    assert_eq!(active["work"][0]["unsettledGrabs"], 0);
    sqlx::query("UPDATE download_claims SET seen_at='2022-01-01 00:00:00+00' WHERE source='queue'")
        .execute(p)
        .await
        .unwrap();
    let connected = state_on(
        p,
        Journal::new(),
        &[
            PLEX_VARS[0],
            PLEX_VARS[1],
            ("RADARR_URL", RADARR),
            ("RADARR_API_KEY", "fixture"),
        ],
        Recorded::new(),
    );
    let report = get_ok(
        &routes::router(connected),
        "/api/v1/setup/comparison?manager=radarr&library=radarr",
    )
    .await;
    assert_eq!(report["queue"][0]["competing"], true, "{report}");
    assert_eq!(report["queue"][0]["observedAt"], "2022-01-01T00:00:00Z");
    t.drop_db().await;
}

#[tokio::test]
async fn switching_manager_rechecks_only_the_selected_library_at_save() {
    let Some(t) = TestDb::new("switch_manager").await else {
        return;
    };
    let p = &t.pool;
    let recorded = Recorded::new();
    record_plex(&recorded, SHOWS);
    let server = plex(&recorded);
    let st = state_on(p, Journal::new(), &PLEX_VARS, recorded);
    let app = routes::router(st.clone());
    let original = json!({"kind":"movie","choices":{"displayName":"Movies","visible":true,
        "mode":"native","profile":"movies-hd"},"destinations":[]});
    for id in ["native", "idle"] {
        sqlx::query("INSERT INTO defined_libraries(id,creation_key,definition) VALUES ($1,$1,$2)")
            .bind(id)
            .bind(&original)
            .execute(p)
            .await
            .unwrap();
    }
    let preview = get_ok(&app, "/api/v1/setup/impact").await;
    assert_eq!(preview["work"], json!([]));
    // The library revision is unchanged, but an import started after preview.
    native_catalog(p, &st.settings, &server).await;
    let change = json!({"revision":1,"definition":{"kind":"movie","choices":{
        "displayName":"Movies","visible":true,"mode":"catalog"},"destinations":[]}})
    .to_string();
    let path = "/api/v1/libraries/native";
    let blocked = call(&app, "PATCH", path, &OWNER, Some(&change)).await;
    assert_eq!(blocked.0, StatusCode::CONFLICT, "{}", blocked.2);
    assert_eq!(get_ok(&app, path).await["revision"], 1);
    let other = "/api/v1/libraries/idle";
    assert_eq!(
        call(&app, "PATCH", other, &OWNER, Some(&change)).await.0,
        StatusCode::OK
    );
    sqlx::raw_sql(
        "UPDATE native_grabs SET download_id=(SELECT download_id FROM native_imports);
         DELETE FROM native_imports;
         UPDATE acts SET state='confirmed' WHERE idempotency_key='grab-path-change';",
    )
    .execute(p)
    .await
    .unwrap();
    assert_eq!(
        call(&app, "PATCH", path, &OWNER, Some(&change)).await.0,
        StatusCode::CONFLICT
    );
    sqlx::query("UPDATE downloads SET absent_since=now()")
        .execute(p)
        .await
        .unwrap();
    let impact = "/api/v1/setup/impact";
    assert_eq!(get_ok(&app, impact).await["work"], json!([]));
    // Another process holds the same shared lock as a grab. Its new transfer
    // is invisible to the switch until the revision-checked update can run.
    let mut grab = p.begin().await.unwrap();
    let pid: i32 = sqlx::query_scalar(
        "SELECT pg_backend_pid() FROM defined_libraries WHERE id='native' FOR SHARE",
    )
    .fetch_one(&mut *grab)
    .await
    .unwrap();
    sqlx::raw_sql(
        "UPDATE native_grabs SET download_id='awaiting-first-sync',listed_at=NULL;
         UPDATE acts SET settled_at=now() WHERE idempotency_key='grab-path-change';",
    )
    .execute(&mut *grab)
    .await
    .unwrap();
    let finish = async {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let waiting: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT FROM pg_stat_activity WHERE datname=current_database()
                        AND $1=ANY(pg_blocking_pids(pid)))",
                )
                .bind(pid)
                .fetch_one(p)
                .await
                .unwrap();
                if waiting {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("Switch did not wait for the grab");
        grab.commit().await.unwrap();
    };
    let (blocked, ()) = tokio::join!(call(&app, "PATCH", path, &OWNER, Some(&change)), finish);
    assert_eq!(blocked.0, StatusCode::CONFLICT, "{}", blocked.2);
    assert_eq!(get_ok(&app, path).await["revision"], 1);
    let events: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM events WHERE subject_id='native' AND kind='library_updated'",
    )
    .fetch_one(p)
    .await
    .unwrap();
    assert_eq!(events, 0);
    let work = get_ok(&app, impact).await;
    assert_eq!(work["work"][0]["activeDownloads"], 1);
    assert_eq!(work["work"][0]["unsettledGrabs"], 0);
    sqlx::query("UPDATE acts SET settled_at=now()-interval '2 days' WHERE action='grab'")
        .execute(p)
        .await
        .unwrap();
    assert_eq!(get_ok(&app, impact).await["work"], json!([]));
    // A manually confirmed but unnamed grab is only retried for one hour.
    sqlx::raw_sql(
        "UPDATE native_grabs SET download_id=NULL;
         UPDATE acts SET sent_at=now(),settled_at=now() WHERE action='grab';",
    )
    .execute(p)
    .await
    .unwrap();
    assert_eq!(get_ok(&app, impact).await["work"][0]["unsettledGrabs"], 1);
    sqlx::query("UPDATE acts SET sent_at=now()-interval '2 hours' WHERE action='grab'")
        .execute(p)
        .await
        .unwrap();
    assert_eq!(get_ok(&app, impact).await["work"], json!([]));
    assert_eq!(
        call(&app, "PATCH", path, &OWNER, Some(&change)).await.0,
        StatusCode::OK
    );
    t.drop_db().await;
}
