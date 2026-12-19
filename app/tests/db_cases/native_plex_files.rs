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
use singularr::engines::plex::Plex;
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
    Arc::new(
        Plex::new(
            &MediaServerConfig {
                id: "plex".to_string(),
                kind: MediaServerKind::Plex,
                url: Some(PLEX.to_string()),
                secret: Some("plex-token".to_string()),
                web_url: None,
            },
            super::outbound(recorded.clone()),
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

/// A Connected library and a Connected installation read no file of Plex: their files come from
/// the managers. A section whose library turns Connected loses the files a Native pass read; a
/// pass on the Connected path asks for no episode listing and keeps none of Plex's files. A
/// manager's file is never touched.
#[tokio::test]
async fn a_connected_installation_reads_no_file_of_plex() {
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
    sqlx::query(
        "UPDATE defined_libraries
         SET definition = jsonb_set(jsonb_set(definition, '{choices,mode}', '\"connected\"'),
                                    '{choices,manager}', '\"radarr\"'),
             revision = revision + 1
         WHERE id = 'films'",
    )
    .execute(pool)
    .await
    .unwrap();
    plex_pass(pool, &server, true).await.unwrap();
    let parts: Vec<i64> = plex_files(pool).await.into_iter().map(|f| f.0).collect();
    assert_eq!(parts, vec![239611, 239621]);
    assert_eq!(managers().await, 1);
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
