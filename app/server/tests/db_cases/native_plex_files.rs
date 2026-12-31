//! The files Plex holds (GitHub #20, "Read the files Plex holds"): the server pass reads each part
//! of every movie and episode of a section a Native library stands for, and keeps it where the
//! wanted state, native search, automatic search and the title page read a held file (`copies` of
//! the section). Plex answers from the recorded fixtures (`plex_native_*.json`) through its adapter
//! and the real allowlist; TMDB from its fixtures. Nothing here reaches a real service.

use super::native_monitoring::{Fx, first, put_ok, setup, state_of, view};
use super::{EngineSet, Journal, Method, PLEX, PassOk, Recorded, deps_on, fixture, get_ok};
use serde_json::{Value, json};
use singularr::core::config::{MediaServerConfig, MediaServerKind};
use singularr::engines::MediaServer;
use singularr::policy::ActivePolicy;
use sqlx::PgPool;
use std::sync::Arc;

const UNKNOWN: &str = "Current file unknown";
/// The movie listing of section 1, the show listing and the episode listing of section 2.
const MOVIES: &str = "/library/sections/1/all?includeGuids=1&type=1";
const SHOWS: &str = "/library/sections/2/all?includeGuids=1&type=2";
const EPISODES: &str = "/library/sections/2/all?type=4";

/// The Plex server `plex` of the tests, read through its adapter from `recorded`.
pub(super) fn plex_server(recorded: &Arc<Recorded>) -> Arc<dyn MediaServer> {
    plex_through(super::outbound(recorded.clone()))
}

pub(super) fn plex_through(outbound: super::Outbound) -> Arc<dyn MediaServer> {
    Arc::new(
        singularr::engines::plex::connect(
            &MediaServerConfig {
                id: "plex".to_string(),
                kind: MediaServerKind::Plex,
                url: Some(PLEX.to_string()),
                secret: Some("plex-token".to_string()),
                web_url: None,
            },
            outbound,
        )
        .unwrap(),
    )
}

/// Plex's answers: its identity (machine `0123456789abcdef`), its four sections, the movies of
/// section 1 and the show and episodes of section 2 from the fixtures, and nothing in the home
/// video and music sections.
pub(super) fn record_plex(recorded: &Recorded) {
    let at = |path: &str| format!("{PLEX}{path}");
    let empty = r#"{"MediaContainer": {"size": 0}}"#;
    recorded.answer(Method::Get, &at("/"), 200, &fixture("plex_root.json"));
    recorded.answer(
        Method::Get,
        &at("/library/sections"),
        200,
        &fixture("plex_library_sections.json"),
    );
    recorded.answer(
        Method::Get,
        &at(MOVIES),
        200,
        &fixture("plex_native_movies.json"),
    );
    recorded.answer(
        Method::Get,
        &at(SHOWS),
        200,
        &fixture("plex_native_shows.json"),
    );
    recorded.answer(
        Method::Get,
        &at(EPISODES),
        200,
        &fixture("plex_native_episodes.json"),
    );
    recorded.answer(
        Method::Get,
        &at("/library/sections/5/all?includeGuids=1&type=1"),
        200,
        empty,
    );
    for kind in [8, 9, 10] {
        recorded.answer(
            Method::Get,
            &at(&format!(
                "/library/sections/6/all?includeGuids=1&type={kind}"
            )),
            200,
            empty,
        );
    }
}

/// One pass over the server, on the Native path or, `native` false, the Connected one.
pub(super) async fn plex_pass(
    pool: &PgPool,
    server: &Arc<dyn MediaServer>,
    native: bool,
) -> Result<PassOk, String> {
    let policy = Arc::new(ActivePolicy::builtin());
    let engines = Arc::new(EngineSet::new(Vec::new(), None, Vec::new()));
    let path = if native { "native" } else { "connected" };
    let deps = deps_on(pool, &Journal::new(), engines, &policy, path);
    singularr::lifecycle::server::server_pass(&deps, server).await
}

/// Point a Native library at a section of the Plex server `plex` (machine `0123456789abcdef`).
pub(super) async fn over_plex(pool: &PgPool, library: &str, section: &str, kind: &str) {
    sqlx::query(
        "UPDATE defined_libraries SET definition = jsonb_set(definition, '{plexSource}', $2),
                revision = revision + 1
         WHERE id = $1",
    )
    .bind(library)
    .bind(
        json!({"source": "plex", "machine": "0123456789abcdef", "section": section,
        "kind": kind}),
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO engine_state (engine, kind) VALUES ('plex', 'plex') ON CONFLICT DO NOTHING",
    )
    .execute(pool)
    .await
    .unwrap();
}

/// The monitoring fixture (`films` over section 1, `series` over section 2) with both libraries
/// pointed at the recorded Plex server, and that server.
async fn plex_setup(name: &str) -> Option<(Fx, Arc<dyn MediaServer>)> {
    let fx = setup(name).await?;
    over_plex(&fx.t.pool, "films", "1", "movie").await;
    over_plex(&fx.t.pool, "series", "2", "show").await;
    record_plex(&fx.recorded);
    let server = plex_server(&fx.recorded);
    Some((fx, server))
}

/// A file the catalog holds: part, library, season, episodes, size.
type HeldFile = (i64, String, Option<i32>, Vec<i32>, i64);

/// The files of the server `plex` the catalog holds.
async fn plex_files(pool: &PgPool) -> Vec<HeldFile> {
    sqlx::query_as(
        "SELECT engine_file_id, library_id, season_number, episode_numbers, size_bytes
         FROM copies WHERE engine = 'plex' ORDER BY engine_file_id",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

/// Each episode of one season of the first library's answer: its number, state and reason.
fn episode_states(v: &Value, number: i64) -> Vec<(i64, Option<String>, Option<String>)> {
    first(v)["seasons"]
        .as_array()
        .and_then(|list| list.iter().find(|s| s["season"] == number))
        .and_then(|s| s["episodes"].as_array())
        .unwrap_or_else(|| panic!("season {number} lists no episodes: {v}"))
        .iter()
        .map(|e| {
            let (state, reason) = state_of(e);
            (
                e["episode"].as_i64().unwrap(),
                state.map(str::to_string),
                reason.map(str::to_string),
            )
        })
        .collect()
}

fn monitor() -> Value {
    json!({"library": "films", "changes": [{"monitored": true}]})
}

#[tokio::test]
async fn only_the_current_accessible_plex_movie_parts_prove_an_edition() {
    let Some((fx, server)) = plex_setup("plex_movie_availability").await else {
        return;
    };
    let pool = &fx.t.pool;
    for (exists, accessible, readable) in [
        (true, Some(true), true),
        (true, Some(false), false),
        (false, Some(true), false),
        (true, None, false),
    ] {
        let mut listing: Value = serde_json::from_str(&fixture("plex_native_movies.json")).unwrap();
        let part = &mut listing["MediaContainer"]["Metadata"][0]["Media"][0]["Part"][0];
        part["exists"] = json!(exists);
        if let Some(flag) = accessible {
            part["accessible"] = json!(flag);
        }
        fx.recorded.answer(
            Method::Get,
            &format!("{PLEX}{MOVIES}"),
            200,
            &listing.to_string(),
        );
        plex_pass(pool, &server, true).await.unwrap();
        let parts: Option<Vec<i64>> = sqlx::query_scalar(
            "SELECT readable_movie_parts FROM title_server WHERE server='plex' AND rating_key='1603'",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        assert_eq!(parts, readable.then_some(vec![26031]));
    }
    fx.t.drop_db().await;
}

/// A movie Plex holds that Singularr never imported reads Available or Can be upgraded by the file
/// Plex lists, not In Plex; its file is on the title page with its name, size, quality and
/// edition (Plex's edition title). A movie Plex lists with no part still reads In Plex, its
/// current file unknown.
#[tokio::test]
async fn a_movie_plex_holds_reads_by_the_file_plex_lists() {
    let Some((fx, server)) = plex_setup("plex_files_movies").await else {
        return;
    };
    let pool = &fx.t.pool;
    plex_pass(pool, &server, true).await.unwrap();
    for title in ["movie-603", "movie-605", "movie-606"] {
        put_ok(&fx, title, monitor()).await;
    }
    let (film, second) = (
        view(&fx.app, "movie-603", "").await,
        view(&fx.app, "movie-605", "").await,
    );
    assert_eq!(
        [state_of(first(&film)), state_of(first(&second))],
        [(Some("available"), None), (Some("upgrade"), None)],
        "the x265 file meets the cutoff of 100, the x264 file does not: {film} {second}"
    );
    let backlog = get_ok(&fx.app, "/api/v1/acquire/backlog?library=films").await;
    let entry = |id: i64| {
        backlog["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["tmdb"] == id)
            .unwrap()
    };
    assert_eq!(entry(603)["state"], "available");
    assert_eq!(entry(605)["state"], "upgrade");
    assert_eq!(entry(606)["state"], "inPlex");
    assert!(entry(603)["files"][0]["score"].as_i64().unwrap() >= 100);
    assert!(entry(605)["files"][0]["score"].as_i64().unwrap() < 100);
    let unread = view(&fx.app, "movie-606", "").await;
    assert_eq!(
        state_of(first(&unread)),
        (Some("inPlex"), Some(UNKNOWN)),
        "{unread}"
    );
    let files: Vec<_> = plex_files(pool)
        .await
        .into_iter()
        .filter(|f| f.1 == "plex-1")
        .collect();
    assert_eq!(
        files,
        vec![
            (26031, "plex-1".to_string(), None, vec![], 4_294_967_296),
            (26051, "plex-1".to_string(), None, vec![], 3_221_225_472),
        ]
    );
    let (path, resolution, audio, edition): (String, Option<String>, Option<String>, String) =
        sqlx::query_as(
            "SELECT relative_path, media_info->>'resolution', media_info->>'audioCodec',
                    edition_label
             FROM copies WHERE engine = 'plex' AND engine_file_id = 26051",
        )
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(
        (
            path.as_str(),
            resolution.as_deref(),
            audio.as_deref(),
            edition.as_str()
        ),
        (
            "/data/movies/Fixture Second (2001)/Fixture.Second.2001.1080p.WEB-DL.x264-GRP.mkv",
            Some("1920x1080"),
            Some("DTS-HD MA"),
            "Director's Cut"
        )
    );
    // The title page shows the file Plex holds where it showed none.
    let record = get_ok(&fx.app, "/api/v1/metadata/titles/movie/605").await;
    let editions = record["library"]["editions"]
        .as_array()
        .unwrap_or_else(|| panic!("no editions: {record}"));
    let cut = editions
        .iter()
        .find(|e| e["label"] == "Director's Cut")
        .unwrap_or_else(|| panic!("no Director's Cut: {record}"));
    let file = &cut["files"][0];
    assert_eq!(
        (
            file["fileName"].as_str(),
            file["size"].as_i64(),
            file["filePath"].as_str()
        ),
        (
            Some("Fixture.Second.2001.1080p.WEB-DL.x264-GRP.mkv"),
            Some(3_221_225_472),
            Some(
                "/data/movies/Fixture Second (2001)/Fixture.Second.2001.1080p.WEB-DL.x264-GRP.mkv"
            )
        ),
        "{record}"
    );
    assert!(
        file["quality"].as_str().is_some_and(|q| q.contains("1080")),
        "{file}"
    );
    fx.t.drop_db().await;
}

/// Plex's listing says nothing of a file's depth, range and languages. The pass reads them from the
/// item once, and again when the item or the file changed; without an answer the file says nothing
/// of them rather than SDR.
#[tokio::test]
async fn the_streams_of_a_file_are_read_once() {
    let Some((fx, server)) = plex_setup("plex_file_streams").await else {
        return;
    };
    let pool = &fx.t.pool;
    let held = || async {
        sqlx::query_as::<
            _,
            (
                Option<String>,
                Option<String>,
                Option<String>,
                Option<String>,
            ),
        >(
            "SELECT media_info->>'videoBitDepth', media_info->>'videoDynamicRangeType',
                    media_info->>'audioChannels', media_info->>'audioLanguages'
             FROM copies WHERE engine = 'plex' AND engine_file_id = 26031",
        )
        .fetch_one(pool)
        .await
        .unwrap()
    };
    let asked = || {
        fx.recorded
            .urls_seen()
            .iter()
            .filter(|u| u.contains("/library/metadata/"))
            .count()
    };
    plex_pass(pool, &server, true).await.unwrap();
    assert_eq!(held().await, (None, None, Some("5.1".into()), None));
    let listing: Value = serde_json::from_str(&fixture("plex_native_movies.json")).unwrap();
    let answer = |layout: &str| {
        let mut film = listing["MediaContainer"]["Metadata"][0].clone();
        film["Media"][0]["Part"][0]["Stream"] = json!([
            {"streamType": 1, "bitDepth": 10, "colorTrc": "smpte2084", "DOVIPresent": true, "DOVIBLCompatID": 1},
            {"streamType": 2, "codec": "eac3", "channels": 6, "audioChannelLayout": layout, "language": "English (UK)", "languageCode": "eng"}]);
        fx.recorded.answer(
            Method::Get,
            &format!("{PLEX}/library/metadata/"),
            200,
            &json!({"MediaContainer": {"size": 1, "Metadata": [film]}}).to_string(),
        );
    };
    answer("5.1(side)");
    plex_pass(pool, &server, true).await.unwrap();
    let read = (
        Some("10".to_string()),
        Some("DV HDR10".to_string()),
        Some("5.1".to_string()),
        Some("English".to_string()),
    );
    assert_eq!(held().await, read);
    // The film is not asked for again: what it said is kept.
    let film_asked = |from: usize| {
        fx.recorded
            .urls_seen()
            .into_iter()
            .filter(|u| u.contains("/library/metadata/"))
            .skip(from)
            .any(|u| u.contains("1603"))
    };
    let before = asked();
    plex_pass(pool, &server, true).await.unwrap();
    assert_eq!(held().await, read);
    assert!(!film_asked(before));
    // Its item changed: it is read again.
    let mut changed = listing.clone();
    changed["MediaContainer"]["Metadata"][0]["updatedAt"] = json!(1_765_009_999);
    fx.recorded.answer(
        Method::Get,
        &format!("{PLEX}{MOVIES}"),
        200,
        &changed.to_string(),
    );
    answer("7.1");
    let before = asked();
    plex_pass(pool, &server, true).await.unwrap();
    assert!(film_asked(before));
    assert_eq!(held().await.2.as_deref(), Some("7.1"));
    fx.t.drop_db().await;
}

/// An episode Plex holds reads Available by the file Plex lists, not Unverified; an episode of the
/// show with no part still reads Unverified, its current file unknown. A part Plex lists under two
/// episodes is one file holding both.
#[tokio::test]
async fn an_episode_plex_holds_reads_by_the_file_plex_lists() {
    let Some((fx, server)) = plex_setup("plex_files_episodes").await else {
        return;
    };
    let pool = &fx.t.pool;
    plex_pass(pool, &server, true).await.unwrap();
    put_ok(
        &fx,
        "show-1396",
        json!({"library": "series", "changes": [{"season": 1, "monitored": true}]}),
    )
    .await;
    let show = view(&fx.app, "show-1396", "?season=1").await;
    assert_eq!(
        episode_states(&show, 1),
        vec![
            (1, Some("available".to_string()), None),
            (2, Some("unverified".to_string()), Some(UNKNOWN.to_string())),
            (3, Some("unaired".to_string()), None),
        ],
        "{show}"
    );
    let files: Vec<_> = plex_files(pool)
        .await
        .into_iter()
        .filter(|f| f.1 == "plex-2")
        .collect();
    assert_eq!(
        files,
        vec![
            (
                239611,
                "plex-2".to_string(),
                Some(1),
                vec![1],
                1_073_741_824
            ),
            (
                239621,
                "plex-2".to_string(),
                Some(2),
                vec![1, 2],
                2_147_483_648
            ),
        ]
    );
    fx.t.drop_db().await;
}

/// A file Plex no longer lists leaves at the next pass whose listing answered; a listing that
/// failed or listed no part removes nothing.
#[tokio::test]
async fn a_file_plex_drops_leaves_at_the_next_answered_pass_and_stays_through_a_failed_one() {
    let Some((fx, server)) = plex_setup("plex_files_drops").await else {
        return;
    };
    let pool = &fx.t.pool;
    let at = |path: &str| format!("{PLEX}{path}");
    plex_pass(pool, &server, true).await.unwrap();
    let all = vec![26031, 26051, 239611, 239621];
    let parts = |files: Vec<HeldFile>| -> Vec<i64> { files.into_iter().map(|f| f.0).collect() };
    assert_eq!(parts(plex_files(pool).await), all);
    // The episode listing fails: the pass goes on, and the episodes' files stay.
    fx.recorded.answer(Method::Get, &at(EPISODES), 500, "");
    plex_pass(pool, &server, true).await.unwrap();
    assert_eq!(parts(plex_files(pool).await), all);
    // The episode listing answers with no episode: nothing is removed.
    fx.recorded.answer(
        Method::Get,
        &at(EPISODES),
        200,
        r#"{"MediaContainer": {"size": 0, "totalSize": 0, "offset": 0}}"#,
    );
    plex_pass(pool, &server, true).await.unwrap();
    assert_eq!(parts(plex_files(pool).await), all);
    // The movie listing fails: the pass fails and writes nothing.
    fx.recorded.answer(Method::Get, &at(MOVIES), 500, "");
    assert!(plex_pass(pool, &server, true).await.is_err());
    assert_eq!(parts(plex_files(pool).await), all);
    // Plex answers again, without the second movie's part and the second season's: they leave.
    let mut movies: Value = serde_json::from_str(&fixture("plex_native_movies.json")).unwrap();
    movies["MediaContainer"]["Metadata"][1]
        .as_object_mut()
        .unwrap()
        .remove("Media");
    fx.recorded
        .answer(Method::Get, &at(MOVIES), 200, &movies.to_string());
    let mut episodes: Value = serde_json::from_str(&fixture("plex_native_episodes.json")).unwrap();
    for e in [2, 3] {
        episodes["MediaContainer"]["Metadata"][e]
            .as_object_mut()
            .unwrap()
            .remove("Media");
    }
    fx.recorded
        .answer(Method::Get, &at(EPISODES), 200, &episodes.to_string());
    plex_pass(pool, &server, true).await.unwrap();
    assert_eq!(parts(plex_files(pool).await), vec![26031, 239611]);
    put_ok(&fx, "movie-605", monitor()).await;
    let dropped = view(&fx.app, "movie-605", "").await;
    assert_eq!(
        state_of(first(&dropped)),
        (Some("inPlex"), Some(UNKNOWN)),
        "{dropped}"
    );
    fx.t.drop_db().await;
}

/// A file Singularr imported that Plex lists (its read-back recorded Plex's part) is one held
/// file: the row Plex's pass writes, named by the import's release.
#[tokio::test]
async fn an_imported_file_plex_lists_is_one_held_file() {
    let Some((fx, server)) = plex_setup("plex_files_imported").await else {
        return;
    };
    let pool = &fx.t.pool;
    let release = "Fixture.Film.1999.1080p.BluRay.x265-GRP";
    let import: i64 = sqlx::query_scalar(
        "INSERT INTO native_imports (client, download_id, library_id, library_revision, kind,
                                     tmdb_id, title, year, profile, release, protocol, state,
                                     closed_at, closed_why)
         VALUES ('qbittorrent', 'ABC', 'films', (SELECT revision FROM defined_libraries WHERE id='films'),
                'movie', 603, 'Fixture Film', 1999,
                 'movies-hd', $1, 'torrent', 'imported', now(), 'In Plex')
         RETURNING id",
    )
    .bind(release)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO native_import_files (import_id, ordinal, relative, source, size_bytes, kind,
                                          state, destination, plex_item, plex_part, in_server_at)
         VALUES ($1, 0, $2 || '.mkv', '/downloads/' || $2 || '.mkv', 4294967296, 'video',
                 'in_server',
                 '/media/movies/Fixture Film (1999)/Fixture.Film.1999.1080p.WEB-DL.x265-GRP.mkv',
                 '1603', '26031', now())",
    )
    .bind(import)
    .bind(release)
    .execute(pool)
    .await
    .unwrap();
    plex_pass(pool, &server, true).await.unwrap();
    plex_pass(pool, &server, true).await.unwrap();
    let held: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT c.engine_file_id, c.release_name, c.name_source FROM copies c
         JOIN titles t ON t.id = c.title_id WHERE t.tmdb_id = 603 AND t.kind = 'movie'",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(
        held,
        vec![(26031, release.to_string(), "scene_name".to_string())]
    );
    // Reuse the part on the same server for a different title, then change machine.
    for (tmdb, revision) in [(604_i64, 2_i64), (603, 1)] {
        sqlx::query("UPDATE native_imports SET tmdb_id=$1, library_revision=$2 WHERE id=$3")
            .bind(tmdb)
            .bind(revision)
            .bind(import)
            .execute(pool)
            .await
            .unwrap();
        plex_pass(pool, &server, true).await.unwrap();
        let name: String = sqlx::query_scalar(
            "SELECT release_name FROM copies WHERE engine='plex' AND engine_file_id=26031",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        assert_ne!(name, release);
    }
    fx.t.drop_db().await;
}

#[tokio::test]
async fn a_new_plex_connection_keeps_title_holds_and_manager_files_only() {
    let Some((fx, server)) = plex_setup("plex_retire_files").await else {
        return;
    };
    let pool = &fx.t.pool;
    plex_pass(pool, &server, true).await.unwrap();
    assert_eq!(plex_files(pool).await.len(), 4);
    sqlx::query(
        "INSERT INTO copies (title_id, library_id, engine, engine_title_id, engine_file_id,
                             relative_path, release_name, name_source, size_bytes, parsed, held)
         SELECT id, 'plex-1', 'radarr', 1, 1, 'Film.mkv', 'Film', 'scene', 1, '{}', '{}'
         FROM titles WHERE kind = 'movie' AND tmdb_id = 603",
    )
    .execute(pool)
    .await
    .unwrap();
    let holds = || {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM title_server WHERE server='plex' AND native_holding",
        )
        .fetch_one(pool)
    };
    let before = holds().await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    singularr::catalog::store::clear_server_inventory(&mut tx, "plex")
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert!(plex_files(pool).await.is_empty());
    assert_eq!(holds().await.unwrap(), before);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM copies WHERE engine='radarr'")
            .fetch_one(pool)
            .await
            .unwrap(),
        1
    );
    fx.t.drop_db().await;
}

/// How the catalog reads the one file of the film 603: its number, release, quality, group, score,
/// and whether it is said to differ from a manager.
async fn film_file(pool: &PgPool) -> (i64, String, String, Option<String>, Option<i32>, bool) {
    sqlx::query_as(
        "SELECT c.engine_file_id, c.release_name, concat_ws(' ', c.held->>'source', c.held->>'resolution'),
                c.held->>'group', c.mq_score,
                c.diff_quality OR c.diff_group OR c.diff_edition OR c.diff_score
           FROM copies c JOIN titles t ON t.id = c.title_id
          WHERE c.engine = 'plex' AND t.kind = 'movie' AND t.tmdb_id = 603",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn a_file_keeps_how_it_was_released_when_its_manager_goes() {
    let Some((fx, server)) = plex_setup("plex_files_released").await else {
        return;
    };
    let pool = &fx.t.pool;
    let at = format!("{PLEX}{MOVIES}");
    plex_pass(pool, &server, true).await.unwrap();
    let alone = film_file(pool).await;
    assert_eq!(alone.3.as_deref(), Some("GRP"));
    // Radarr holds the same file under another path, and knows what its library name leaves out.
    let release = "Fixture.Film.1999.REMASTERED.1080p.AMZN.BluRay.x265-NTb";
    sqlx::raw_sql(
        "INSERT INTO libraries (id, name, kind, integration) VALUES ('radarr', 'Radarr', 'movie', 'radarr');
         INSERT INTO title_engines (engine, engine_title_id, title_id, library_id, monitored)
         SELECT 'radarr', 1, id, 'radarr', true FROM titles WHERE tmdb_id = 603;
         INSERT INTO copies (title_id, library_id, engine, engine_title_id, engine_file_id,
                             relative_path, scene_name, release_name, name_source, size_bytes,
                             arr_quality, arr_group, arr_score, parsed, held)
         SELECT id, 'radarr', 'radarr', 1, 1,
                'Fixture Film (1999)/Fixture.Film.1999.1080p.WEB-DL.x265-GRP.mkv',
                'Fixture.Film.1999.REMASTERED.1080p.AMZN.BluRay.x265-NTb', '', 'scene_name',
                4294967296, 'Bluray-1080p', 'NTb', 400, '{}', '{}'
           FROM titles WHERE tmdb_id = 603;",
    )
    .execute(pool)
    .await
    .unwrap();
    plex_pass(pool, &server, true).await.unwrap();
    let known = film_file(pool).await;
    assert_eq!(
        (known.0, known.1.as_str(), known.3.as_deref(), known.5),
        (26031, release, Some("NTb"), false),
        "{known:?}"
    );
    assert_ne!(
        (&known.2, known.4),
        (&alone.2, alone.4),
        "{known:?} {alone:?}"
    );
    // Radarr is disconnected.
    let mut tx = pool.begin().await.unwrap();
    singularr::catalog::store::prune_engines(&mut tx, &["plex".to_string()])
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let managers: i64 = sqlx::query_scalar("SELECT count(*) FROM copies WHERE engine = 'radarr'")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(managers, 0);
    plex_pass(pool, &server, true).await.unwrap();
    assert_eq!(film_file(pool).await, known);
    // Plex gives the file another number, then it gets another name here.
    let listed = fixture("plex_native_movies.json");
    let again = listed.replace("26031", "26039");
    fx.recorded.answer(Method::Get, &at, 200, &again);
    plex_pass(pool, &server, true).await.unwrap();
    let numbered = film_file(pool).await;
    assert_eq!(numbered.0, 26039);
    assert_eq!(
        (&numbered.1, &numbered.2, numbered.4),
        (&known.1, &known.2, known.4)
    );
    let title: i64 = sqlx::query_scalar("SELECT id FROM titles WHERE tmdb_id = 603")
        .fetch_one(pool)
        .await
        .unwrap();
    let (from, to) = (
        "Fixture.Film.1999.1080p.WEB-DL.x265-GRP.mkv",
        "Fixture Film (1999).mkv",
    );
    let mut conn = pool.acquire().await.unwrap();
    singularr::catalog::file_releases::renamed(&mut conn, title, from, to)
        .await
        .unwrap();
    drop(conn);
    fx.recorded.answer(
        Method::Get,
        &at,
        200,
        &again.replace("26039", "26040").replace(from, to),
    );
    plex_pass(pool, &server, true).await.unwrap();
    let renamed = film_file(pool).await;
    assert_eq!(renamed.0, 26040);
    assert_eq!(
        (&renamed.1, &renamed.2, renamed.4),
        (&known.1, &known.2, known.4)
    );
    // What is kept of the old name goes after 90 days; the file held stays known.
    let kept = || {
        sqlx::query_scalar::<_, String>(
            "SELECT file FROM file_releases WHERE title_id = $1 ORDER BY file COLLATE \"C\"",
        )
        .bind(title)
        .fetch_all(pool)
    };
    assert_eq!(kept().await.unwrap(), [to, from]);
    sqlx::query("UPDATE file_releases SET kept_at = now() - interval '91 days'")
        .execute(pool)
        .await
        .unwrap();
    plex_pass(pool, &server, true).await.unwrap();
    assert_eq!(kept().await.unwrap(), [to]);
    assert_eq!(film_file(pool).await, renamed);
    fx.t.drop_db().await;
}

/// Hand a library of the fixture over to a manager.
async fn hand_over(pool: &PgPool, library: &str, manager: &str) {
    sqlx::query(
        "UPDATE defined_libraries
         SET definition = jsonb_set(jsonb_set(definition, '{choices,mode}', '\"connected\"'),
                                    '{choices,manager}', to_jsonb($2::text)),
             revision = revision + 1
         WHERE id = $1",
    )
    .bind(library)
    .bind(manager)
    .execute(pool)
    .await
    .unwrap();
}

/// A library a manager runs reads no file of Plex: its files come from the manager. A section
/// whose library turns Connected loses the files a pass read, whichever the workspace default
/// is; with no library of its own left an installation asks for no episode listing and keeps none
/// of Plex's files. A manager's file is never touched.
#[tokio::test]
async fn a_library_a_manager_runs_reads_no_file_of_plex() {
    let Some((fx, server)) = plex_setup("plex_files_connected").await else {
        return;
    };
    let pool = &fx.t.pool;
    plex_pass(pool, &server, true).await.unwrap();
    assert_eq!(
        plex_files(pool).await.len(),
        4,
        "the Native pass reads them"
    );
    // A manager's file of the movie in the server's movie section.
    sqlx::query(
        "INSERT INTO copies (title_id, library_id, engine, engine_title_id, engine_file_id,
                             relative_path, release_name, name_source, size_bytes, parsed, held)
         SELECT id, 'plex-1', 'radarr', 1, 1, 'Fixture.Film.1999.1080p.BluRay.x265-GRP.mkv',
                'Fixture.Film.1999.1080p.BluRay.x265-GRP', 'scene', 1, '{}', '{}'
         FROM titles WHERE kind = 'movie' AND tmdb_id = 603",
    )
    .execute(pool)
    .await
    .unwrap();
    let managers = move || async move {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM copies WHERE engine = 'radarr'")
            .fetch_one(pool)
            .await
            .unwrap()
    };
    // The movie library turns Connected: its section is read no more, the show section still is.
    hand_over(pool, "films", "radarr").await;
    for native in [true, false] {
        plex_pass(pool, &server, native).await.unwrap();
        let parts: Vec<i64> = plex_files(pool).await.into_iter().map(|f| f.0).collect();
        assert_eq!(parts, vec![239611, 239621]);
        assert_eq!(managers().await, 1);
    }
    hand_over(pool, "series", "sonarr").await;
    let asked = |recorded: &Recorded| {
        recorded
            .urls_seen()
            .iter()
            .filter(|u| u.contains("type=4"))
            .count()
    };
    let before = asked(&fx.recorded);
    plex_pass(pool, &server, false).await.unwrap();
    assert_eq!(asked(&fx.recorded), before, "no episode listing is asked");
    assert_eq!(plex_files(pool).await, vec![]);
    assert_eq!(managers().await, 1);
    fx.t.drop_db().await;
}

/// One library is Singularr's while the managers stay connected for the others, the workspace
/// default theirs: its titles and files are read as on the Native path, a held movie reads by its
/// file and one it lacks reads Missing, and nothing of the other section joins the catalog. A
/// file the manager still lists too counts once in the totals. Handed back, the library loses the
/// server's files and keeps the manager's.
#[tokio::test]
async fn a_library_run_here_beside_the_managers_reads_its_own_files() {
    let Some((fx, server)) = plex_setup("plex_files_beside").await else {
        return;
    };
    let pool = &fx.t.pool;
    hand_over(pool, "series", "sonarr").await;
    plex_pass(pool, &server, false).await.unwrap();
    let titles = move || async move {
        sqlx::query_as::<_, (String, Option<i64>)>("SELECT kind, tmdb_id FROM titles ORDER BY 1, 2")
            .fetch_all(pool)
            .await
            .unwrap()
    };
    assert_eq!(
        titles().await,
        [603, 605, 606].map(|id| ("movie".to_string(), Some(id)))
    );
    let parts = move || async move {
        let files = plex_files(pool).await;
        files.into_iter().map(|f| f.0).collect::<Vec<i64>>()
    };
    assert_eq!(parts().await, vec![26031, 26051]);
    for title in ["movie-603", "movie-605", "movie-608"] {
        put_ok(&fx, title, monitor()).await;
    }
    let mut read = Vec::new();
    for title in ["movie-603", "movie-605", "movie-608"] {
        let v = view(&fx.app, title, "").await;
        read.push(state_of(first(&v)).0.map(str::to_string));
    }
    assert_eq!(
        read,
        ["available", "upgrade", "missing"].map(|s| Some(s.to_string()))
    );
    // Radarr has the first movie too, and has not let it go.
    let totals = move || async move {
        let counts = singularr::catalog::store::counts(pool).await.unwrap();
        let movies = singularr::catalog::store::kind_totals(pool, "movie")
            .await
            .unwrap();
        assert_eq!(counts.size_bytes, movies.size_bytes);
        (counts.copies, movies.with_file, movies.size_bytes)
    };
    let alone = totals().await;
    assert_eq!(alone, (2, 2, 4_294_967_296 + 3_221_225_472));
    sqlx::raw_sql(
        "INSERT INTO libraries (id, name, kind, integration) VALUES ('radarr', 'Radarr', 'movie', 'radarr');
         INSERT INTO title_engines (engine, engine_title_id, title_id, library_id, monitored)
         SELECT 'radarr', 1, id, 'radarr', true FROM titles WHERE tmdb_id = 603;
         INSERT INTO copies (title_id, library_id, engine, engine_title_id, engine_file_id,
                             relative_path, release_name, name_source, size_bytes, parsed, held)
         SELECT id, 'radarr', 'radarr', 1, 1, 'Fixture.Film.1999.1080p.BluRay.x265-GRP.mkv',
                'Fixture.Film.1999.1080p.BluRay.x265-GRP', 'scene', 4294967296, '{}', '{}'
         FROM titles WHERE tmdb_id = 603;",
    )
    .execute(pool)
    .await
    .unwrap();
    plex_pass(pool, &server, false).await.unwrap();
    assert_eq!(parts().await, vec![26031, 26051]);
    assert_eq!(totals().await, alone);
    // Another size is another file.
    sqlx::query("UPDATE copies SET size_bytes = 1000 WHERE engine = 'radarr'")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(totals().await, (3, 2, alone.2 + 1000));
    // Back to Radarr.
    hand_over(pool, "films", "radarr").await;
    plex_pass(pool, &server, false).await.unwrap();
    assert!(parts().await.is_empty());
    assert_eq!(totals().await, (1, 1, 1000));
    fx.t.drop_db().await;
}

/// A full listing of a partially held season proves one episode is missing.
/// Two other episodes can share a part, so count episodes, not files.
#[tokio::test]
async fn a_partially_held_season_needs_a_complete_episode_listing() {
    let Some((fx, server)) = plex_setup("plex_partial_season").await else {
        return;
    };
    let pool = &fx.t.pool;
    let mut shows: Value = serde_json::from_str(&fixture("plex_native_shows.json")).unwrap();
    let mut episodes: Value = serde_json::from_str(&fixture("plex_native_episodes.json")).unwrap();
    let listing = &mut episodes["MediaContainer"];
    let rows = listing["Metadata"].as_array_mut().unwrap();
    rows.remove(1);
    rows[0]["index"] = json!(2);
    rows[0]["Media"][0]["Part"][0]["file"] =
        json!("/data/tv/Fixture Show/Season 01/Fixture.Show.S01E02.1080p.WEB-DL.x265-GRP.mkv");
    listing["totalSize"] = json!(3);
    listing["size"] = json!(3);
    let answer = |path: &str, data: &Value| {
        fx.recorded.answer(
            Method::Get,
            &format!("{PLEX}{path}"),
            200,
            &data.to_string(),
        );
    };
    answer(EPISODES, &episodes);
    plex_pass(pool, &server, true).await.unwrap();
    put_ok(
        &fx,
        "show-1396",
        json!({"library": "series", "changes": [{"season": 1, "monitored": true}]}),
    )
    .await;
    let read = || async {
        let show = view(&fx.app, "show-1396", "?season=1").await;
        episode_states(&show, 1)
    };
    let unknown = (1, Some("unverified".to_string()), Some(UNKNOWN.to_string()));
    // The original show still says four episodes. Only three were readable.
    assert_eq!(read().await[0], unknown);
    shows["MediaContainer"]["Metadata"][0]["leafCount"] = json!(3);
    answer(SHOWS, &shows);
    plex_pass(pool, &server, true).await.unwrap();
    let states = read().await;
    assert_eq!(states[0], (1, Some("missing".to_string()), None));
    assert_eq!(states[1], (2, Some("available".to_string()), None));
    // A refresh between reading the pages and checking coverage can change
    // which episodes are present without changing how many there are.
    let title: i64 = sqlx::query_scalar("SELECT id FROM titles WHERE kind='show' AND tmdb_id=1396")
        .fetch_one(pool)
        .await
        .unwrap();
    let previous = [(1, 1), (2, 1), (2, 2)];
    assert!(
        singularr::catalog::store::episode_unknown(pool, "series", title, None, Some(&previous))
            .await
            .unwrap(),
        "a different set of three episodes certified a gap"
    );
    // A failed read keeps the neighbor, but it cannot prove a gap.
    fx.recorded
        .answer(Method::Get, &format!("{PLEX}{EPISODES}"), 500, "");
    plex_pass(pool, &server, true).await.unwrap();
    let after = read().await;
    assert_eq!(after[0], unknown);
    assert_eq!(after[1], states[1]);
    fx.t.drop_db().await;
}

#[tokio::test]
async fn a_collected_offer_can_fill_only_a_verified_gap() {
    use super::native_auto_search as auto;
    let Some(fx) = auto::setup("plex_partial_search").await else {
        return;
    };
    let pool = &fx.t.pool;
    over_plex(pool, "series", "2", "show").await;
    record_plex(&fx.recorded);
    let server = plex_server(&fx.recorded);
    auto::found(
        &fx,
        vec![auto::offer(
            "only-episode-two",
            "Fixture.Show.S01E02.1080p.WEB-DL.x265-GRP",
            Some(1396),
            Some(auto::SHOW_TVDB),
        )],
    )
    .await;
    let path =
        "/api/v1/titles/show-1396/native-releases?library=series&revision=2&season=1&episode=2";
    let decision = || async { get_ok(&fx.app, path).await["decision"].clone() };
    plex_pass(pool, &server, true).await.unwrap();
    assert_eq!(decision().await["reason"]["code"], "current_unknown");
    let mut shows: Value = serde_json::from_str(&fixture("plex_native_shows.json")).unwrap();
    shows["MediaContainer"]["Metadata"][0]["leafCount"] = json!(3);
    let mut episodes: Value = serde_json::from_str(&fixture("plex_native_episodes.json")).unwrap();
    let listing = &mut episodes["MediaContainer"];
    listing["Metadata"].as_array_mut().unwrap().remove(1);
    listing["totalSize"] = json!(3);
    listing["size"] = json!(3);
    fx.recorded.answer(
        Method::Get,
        &format!("{PLEX}{SHOWS}"),
        200,
        &shows.to_string(),
    );
    fx.recorded.answer(
        Method::Get,
        &format!("{PLEX}{EPISODES}"),
        200,
        &episodes.to_string(),
    );
    plex_pass(pool, &server, true).await.unwrap();
    let picked = decision().await;
    assert_eq!(picked["action"], "take", "{picked}");
    let answer = |path: &str, data: &Value| {
        fx.recorded.answer(
            Method::Get,
            &format!("{PLEX}{path}"),
            200,
            &data.to_string(),
        );
    };
    // An inaccessible part is still a known file. It cannot prove that the
    // show's inventory is complete. Another complete version can.
    let mut coverage = Vec::new();
    for key in ["exists", "accessible"] {
        let mut blocked = episodes.clone();
        let media = &mut blocked["MediaContainer"]["Metadata"][0]["Media"];
        media[0]["Part"][0][key] = json!(false);
        answer(EPISODES, &blocked);
        plex_pass(pool, &server, true).await.unwrap();
        coverage.push(decision().await["reason"]["code"].clone());
        assert!(plex_files(pool).await.iter().any(|f| f.0 == 239611));
    }
    let mut split = episodes.clone();
    let parts = split["MediaContainer"]["Metadata"][0]["Media"][0]["Part"]
        .as_array_mut()
        .unwrap();
    parts.push(json!({"id": 799992, "file": "/shows/Fixture/second.mkv", "accessible": 0}));
    answer(EPISODES, &split);
    plex_pass(pool, &server, true).await.unwrap();
    coverage.push(decision().await["reason"]["code"].clone());
    let mut alternate = episodes.clone();
    let versions = alternate["MediaContainer"]["Metadata"][0]["Media"]
        .as_array_mut()
        .unwrap();
    let mut extra = versions[0].clone();
    versions[0]["Part"][0]["accessible"] = json!("0");
    extra["Part"][0]["id"] = json!(799991);
    extra["Part"][0]["file"] = json!("/shows/Fixture/alternate.mkv");
    extra["Part"][0]["exists"] = json!(true);
    extra["Part"][0]["accessible"] = json!(1);
    versions.push(extra);
    answer(EPISODES, &alternate);
    plex_pass(pool, &server, true).await.unwrap();
    assert_eq!(decision().await["action"], "take");

    answer(EPISODES, &episodes);
    // A failed pass can invalidate evidence only while it owns the lease.
    fx.recorded
        .answer(Method::Get, &format!("{PLEX}{SHOWS}"), 500, "");
    struct Lost;
    #[async_trait::async_trait]
    impl singularr::core::journal::Fence for Lost {
        async fn check(&self, _: &mut sqlx::PgConnection) -> Result<(), sqlx::Error> {
            Err(sqlx::Error::Protocol("lease lost".into()))
        }
    }
    let policy = Arc::new(ActivePolicy::builtin());
    let engines = Arc::new(EngineSet::new(Vec::new(), None, Vec::new()));
    let journal = Journal::new().fenced(Arc::new(Lost));
    let deps = deps_on(pool, &journal, engines, &policy, "native");
    let expired = singularr::lifecycle::server::server_pass(&deps, &server).await;
    assert_eq!(
        (coverage, decision().await["action"].clone()),
        (vec![json!("current_unknown"); 3], json!("take")),
        "availability flags and a rejected inventory lease"
    );
    assert!(matches!(expired, Err(reason) if reason.contains("lease lost")));
    assert!(plex_pass(pool, &server, true).await.is_err());
    let stale = decision().await;
    assert!(plex_files(pool).await.iter().any(|f| f.0 == 239611));

    // A merged title may have just one catalog match.
    let mut merged = shows.clone();
    merged["MediaContainer"]["Metadata"][0]["Guid"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id": "tmdb://99991"}));
    answer(SHOWS, &merged);
    plex_pass(pool, &server, true).await.unwrap();
    let mixed = decision().await;

    // Three readable episodes and a fourth row without a file. A count
    // that happens to agree with the three files proves nothing here.
    answer(SHOWS, &shows);
    answer(
        EPISODES,
        &serde_json::from_str(&fixture("plex_native_episodes.json")).unwrap(),
    );
    plex_pass(pool, &server, true).await.unwrap();
    let unread = decision().await;

    // A shared part across seasons cannot be represented under one season.
    let mut crossed = episodes.clone();
    crossed["MediaContainer"]["Metadata"][2]["parentIndex"] = json!(3);
    answer(EPISODES, &crossed);
    plex_pass(pool, &server, true).await.unwrap();
    let conflict = decision().await;

    // A section named by the response must agree with the request.
    let mut wrong_page = episodes.clone();
    wrong_page["MediaContainer"]["librarySectionID"] = json!(99);
    answer(EPISODES, &wrong_page);
    plex_pass(pool, &server, true).await.unwrap();
    let section = decision().await;

    let mut wrong_show = shows.clone();
    wrong_show["MediaContainer"]["Metadata"][0]["librarySectionID"] = json!("99");
    answer(SHOWS, &wrong_show);
    answer(EPISODES, &episodes);
    let failed = plex_pass(pool, &server, true).await.is_err();
    let show = decision().await;
    answer(SHOWS, &shows);

    // Season zero can contain specials. Episode zero cannot be counted.
    let mut bad_number = episodes.clone();
    let listing = &mut bad_number["MediaContainer"];
    let mut extra = listing["Metadata"][0].clone();
    extra["index"] = json!(0);
    extra["ratingKey"] = json!("34567");
    extra["Media"][0]["Part"][0]["id"] = json!(34567);
    extra["Media"][0]["Part"][0]["file"] = json!("/shows/Fixture/zero.mkv");
    listing["Metadata"].as_array_mut().unwrap().push(extra);
    listing["size"] = json!(4);
    listing["totalSize"] = json!(4);
    answer(EPISODES, &bad_number);
    plex_pass(pool, &server, true).await.unwrap();
    let zero = decision().await;

    let mut wrong_type = episodes.clone();
    wrong_type["MediaContainer"]["Metadata"][0]["type"] = json!("movie");
    answer(EPISODES, &wrong_type);
    plex_pass(pool, &server, true).await.unwrap();
    let other = decision().await;

    answer(EPISODES, &episodes);
    plex_pass(pool, &server, true).await.unwrap();
    assert_eq!(decision().await["action"], "take");
    assert_eq!(
        [stale, mixed, unread, conflict, section, show, zero, other]
            .map(|d| d["reason"]["code"].clone()),
        std::array::from_fn::<_, 8, _>(|_| json!("current_unknown"))
    );
    assert!(failed);
    fx.recorded
        .answer(Method::Get, &format!("{PLEX}{EPISODES}"), 500, "");
    plex_pass(pool, &server, true).await.unwrap();
    assert_eq!(decision().await["reason"]["code"], "current_unknown");

    // Current files beyond the first page must still stop an automatic
    // replacement. Many versions of episode 1 are still only one episode.
    let mut full = episodes.clone();
    let rows = full["MediaContainer"]["Metadata"].as_array_mut().unwrap();
    let mut two = rows[0].clone();
    two["index"] = json!(2);
    two["ratingKey"] = json!("13962");
    two["Media"][0]["Part"][0]["id"] = json!(339612);
    two["Media"][0]["Part"][0]["file"] =
        json!("/data/tv/Fixture Show/Season 01/Fixture.Show.S01E02.1080p.WEB-DL.x265-GRP.mkv");
    for id in 1..=200 {
        let mut version = rows[0]["Media"][0].clone();
        version["Part"][0]["id"] = json!(500000 + id);
        version["Part"][0]["file"] = json!(format!("/data/tv/v{id}/Fixture.Show.S01E01.mkv"));
        rows[0]["Media"].as_array_mut().unwrap().push(version);
    }
    rows.push(two);
    full["MediaContainer"]["totalSize"] = json!(4);
    full["MediaContainer"]["size"] = json!(4);
    shows["MediaContainer"]["Metadata"][0]["leafCount"] = json!(4);
    fx.recorded.answer(
        Method::Get,
        &format!("{PLEX}{SHOWS}"),
        200,
        &shows.to_string(),
    );
    fx.recorded.answer(
        Method::Get,
        &format!("{PLEX}{EPISODES}"),
        200,
        &full.to_string(),
    );
    plex_pass(pool, &server, true).await.unwrap();
    assert!(plex_files(pool).await.len() > 200);
    let held = get_ok(&fx.app, path).await;
    assert_eq!(held["current"]["state"], "files");
    assert_ne!(held["decision"]["action"], "take");
    fx.t.drop_db().await;
}

#[tokio::test]
async fn episode_count_rollback_restores_the_previous_schema() {
    use super::native_monitoring_down::{applied, schema};
    let Some(t) = super::TestDb::bare("episode_count_down").await else {
        return;
    };
    let p = &t.pool;
    super::db::MIGRATOR.run_to(100, p).await.unwrap();
    let before = schema(p).await;
    super::db::MIGRATOR.run_to(101, p).await.unwrap();
    sqlx::raw_sql(include_str!("../../rollback/0101_plex_episode_counts.sql"))
        .execute(p)
        .await
        .unwrap();
    assert!(!applied(p, 101).await);
    assert_eq!(schema(p).await, before);
    super::db::MIGRATOR.run_to(101, p).await.unwrap();
    assert!(applied(p, 101).await);
    t.drop_db().await;
}

#[tokio::test]
async fn only_a_readable_version_of_the_episode_proves_delivery() {
    let Some((fx, server)) = plex_setup("plex_episode_parts").await else {
        return;
    };
    let pool = &fx.t.pool;
    for alternative in [false, true, false] {
        let mut listing: Value =
            serde_json::from_str(&fixture("plex_native_episodes.json")).unwrap();
        let media = &mut listing["MediaContainer"]["Metadata"][0]["Media"];
        let part = &mut media[0]["Part"][0];
        let original = part["id"].as_i64().unwrap();
        part["exists"] = json!(true);
        part["accessible"] = json!(false);
        if alternative {
            let mut alt = media[0].clone();
            alt["Part"][0]["id"] = json!(989801);
            alt["Part"][0]["file"] = json!("/data/Shows/Alternate.S01E01.mkv");
            alt["Part"][0]["accessible"] = json!(true);
            media.as_array_mut().unwrap().push(alt);
        }
        fx.recorded.answer(
            Method::Get,
            &format!("{PLEX}{EPISODES}"),
            200,
            &listing.to_string(),
        );
        plex_pass(pool, &server, true).await.unwrap();
        let readable:Vec<i64>=sqlx::query_scalar("SELECT coalesce(readable_episode_parts,'{}') FROM title_server WHERE server='plex' AND rating_key='1396'")
           .fetch_one(pool).await.unwrap();
        assert!(!readable.contains(&original));
        assert_eq!(readable.contains(&989801), alternative);
    }
    fx.t.drop_db().await;
}

#[tokio::test]
async fn request_inventory_proof_requires_a_complete_pass_and_expires_on_plex_failure() {
    let Some((fx, server)) = plex_setup("request_inventory").await else {
        return;
    };
    let pool = &fx.t.pool;
    let mut movies: Value = serde_json::from_str(&fixture("plex_native_movies.json")).unwrap();
    let mut shows: Value = serde_json::from_str(&fixture("plex_native_shows.json")).unwrap();
    let mut episodes: Value = serde_json::from_str(&fixture("plex_native_episodes.json")).unwrap();
    let answer = |path: &str, data: &Value| {
        fx.recorded.answer(
            Method::Get,
            &format!("{PLEX}{path}"),
            200,
            &data.to_string(),
        )
    };
    let proven = || async {
        sqlx::query_scalar::<_, String>(
            "SELECT library_id FROM request_inventory_checks ORDER BY library_id",
        )
        .fetch_all(pool)
        .await
        .unwrap()
    };
    for v in [&mut movies, &mut episodes] {
        for row in v["MediaContainer"]["Metadata"].as_array_mut().unwrap() {
            if row["Media"].is_array() {
                row["Media"][0]["Part"][0]["exists"] = json!(true);
                row["Media"][0]["Part"][0]["accessible"] = json!(true);
            }
        }
    }
    answer(MOVIES, &movies);
    answer(EPISODES, &episodes);
    // Both sections contain a healthy neighbor and an item with no media.
    for _ in 0..2 {
        plex_pass(pool, &server, true).await.unwrap();
        assert!(proven().await.is_empty());
    }
    for (v, index, len) in [(&mut movies, 2, 2), (&mut episodes, 1, 3)] {
        let c = &mut v["MediaContainer"];
        c["Metadata"].as_array_mut().unwrap().remove(index);
        c["totalSize"] = json!(len);
        c["size"] = json!(len);
    }
    answer(MOVIES, &movies);
    answer(EPISODES, &episodes);
    plex_pass(pool, &server, true).await.unwrap();
    assert_eq!(proven().await, ["films"]); // episode count still disagrees
    shows["MediaContainer"]["Metadata"][0]["leafCount"] = json!(3);
    answer(SHOWS, &shows);
    plex_pass(pool, &server, true).await.unwrap();
    assert_eq!(proven().await, ["films", "series"]);
    for container in [true, false] {
        let mut wrong = movies.clone();
        let c = &mut wrong["MediaContainer"];
        if container {
            c["librarySectionID"] = json!("8");
        } else {
            c["Metadata"][0]["librarySectionID"] = json!("8");
        }
        answer(MOVIES, &wrong);
        assert!(plex_pass(pool, &server, true).await.is_err());
        assert!(proven().await.is_empty());
    }
    for (path, listing) in [(MOVIES, &movies), (EPISODES, &episodes)] {
        let mut mixed = listing.clone();
        mixed["MediaContainer"]["Metadata"][0]["Media"]
            .as_array_mut()
            .unwrap()
            .push(json!({"width":3840,"height":2160,"Part":[]}));
        answer(path, &mixed);
    }
    plex_pass(pool, &server, true).await.unwrap();
    assert!(proven().await.is_empty());
    answer(EPISODES, &episodes);
    fx.recorded
        .answer(Method::Get, &format!("{PLEX}{MOVIES}"), 503, "");
    assert!(plex_pass(pool, &server, true).await.is_err());
    assert!(proven().await.is_empty());
    answer(MOVIES, &movies);
    plex_pass(pool, &server, true).await.unwrap();
    assert_eq!(proven().await, ["films", "series"]);
    fx.t.drop_db().await;
}
