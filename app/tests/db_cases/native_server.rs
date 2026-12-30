//! Native import, part 3 (GitHub #13): in the media server. A file the placement worker placed
//! is read back from a fake Plex (the recorded way out): the import closes `imported` once Plex
//! lists it under the exact title, episode and cut, and its request is fulfilled once. Plex's
//! one write, the section refresh of a folder, leaves only with write access to Plex.
use super::native_import::{
    FILM, Fx, Grab, OWNER, SHOW, deps_of, download, film, fixture_with, grab, kinds_after, settle,
    video,
};
use super::native_place::{Worker, deliver, look_now, socket_in, start, switch_on};
use super::{
    Area, Folder, Grant, Method, SINGULARR, StatusCode, call, deliver_acts, granted, routes,
};
use serde_json::{Value, json};
use singularr::api::native_requests;
use singularr::import::{self, ImportDeps};

const PLEX: &str = "http://10.0.0.30:32400";
/// The intent of the portal request each import serves.
const INTENT: i64 = 7;

/// A fixture with the placement worker running and a Plex server configured: the read-back's
/// import deps beside it.
async fn with_plex(name: &str) -> Option<(Fx, Folder, Worker, ImportDeps)> {
    let top = Folder::new(&format!("{name}-worker"));
    let socket = socket_in(&top.0).display().to_string();
    let fx = fixture_with(
        name,
        &[
            ("SINGULARR_PLACEMENT_SOCKET", socket.as_str()),
            ("PLEX_URL", PLEX),
            ("PLEX_TOKEN", "test-token"),
        ],
    )
    .await?;
    let worker = start(&top.0, &[&fx.movies, &fx.shows], &fx.downloads);
    let deps = deps_of(&fx.st).with_media(fx.st.engines.clone());
    Some((fx, top, worker, deps))
}

/// The Plex folder a library's destination names.
#[derive(Clone, Copy)]
pub(super) enum PlexFolder<'a> {
    /// The destination's own path: Plex sees the library where the workspace does.
    Same,
    /// None: Plex is asked to scan the whole section.
    Unnamed,
    /// Another path.
    At(&'a str),
}

/// A Native library bound to Plex section `section` (a number, as Plex keys them), its
/// destination's Plex folder its own path.
async fn library(fx: &Fx, id: &str, kind: &str, relative: &str, section: &str) {
    library_at(fx, id, kind, relative, section, PlexFolder::Same).await;
}

/// The same, with the destination's Plex folder `plex`.
async fn library_at(
    fx: &Fx,
    id: &str,
    kind: &str,
    relative: &str,
    section: &str,
    plex: PlexFolder<'_>,
) {
    library_on(fx, id, kind, relative, ("plex", section), plex).await;
}

/// The same, bound to a section of the server with this integration id.
async fn library_on(
    fx: &Fx,
    id: &str,
    kind: &str,
    relative: &str,
    (source, section): (&str, &str),
    plex: PlexFolder<'_>,
) {
    let root = if kind == "movie" {
        &fx.movies
    } else {
        &fx.shows
    };
    let mut destination = json!({"root": root.display().to_string(), "relative": relative});
    match plex {
        PlexFolder::Same => {
            destination["plexFolder"] = json!(root.join(relative).display().to_string());
        }
        PlexFolder::Unnamed => {}
        PlexFolder::At(folder) => destination["plexFolder"] = json!(folder),
    }
    let profile = if kind == "movie" {
        "movies-hd"
    } else {
        "shows-hd"
    };
    let definition = json!({"kind": kind,
        "choices": {"displayName": format!("Native {id}"), "mode": "native", "manager": null,
                    "profile": profile, "visible": true},
        "destinations": [destination],
        "plexSource": {"source": source, "machine": "m1", "section": section, "kind": kind}});
    sqlx::query("INSERT INTO defined_libraries(id, creation_key, definition) VALUES ($1, $1, $2)")
        .bind(id)
        .bind(definition)
        .execute(fx.pool())
        .await
        .unwrap();
}

/// The portal request the grab of `hash` serves, approved and importing.
async fn request(fx: &Fx, hash: &str, library: &str, kind: &str, tmdb: i64, episode: Option<i32>) {
    let seasons: Vec<i32> = episode.map(|_| vec![1]).unwrap_or_default();
    let mut tx = fx.pool().begin().await.unwrap();
    sqlx::raw_sql("SET LOCAL session_replication_role = replica")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO request_intents (id, plex_account_id, display_name, kind, tmdb_id, seasons,
                                      episode_number, state)
         VALUES ($1, 5001, 'First Viewer', $2, $3, $4, $5, 'shadow')",
    )
    .bind(INTENT)
    .bind(kind)
    .bind(tmdb)
    .bind(&seasons)
    .bind(episode)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO native_requests (intent_id, library_id, seasons, episode, state, decided_by,
                                      searched_at)
         VALUES ($1, $2, $3, $4, 'importing', 'requests:auto', now())",
    )
    .bind(INTENT)
    .bind(library)
    .bind(&seasons)
    .bind(episode)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query("UPDATE native_grabs SET intent_id = $1 WHERE download_id = $2")
        .bind(INTENT)
        .bind(hash)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

/// A movie grabbed for the request, downloaded and placed by the worker.
async fn placed_movie(fx: &Fx, hash: &str) {
    placed_movie_at(fx, hash, PlexFolder::Same).await;
}

/// The same, the destination's Plex folder `plex`.
async fn placed_movie_at(fx: &Fx, hash: &str, plex: PlexFolder<'_>) {
    placed_movie_on(fx, hash, ("plex", "1"), plex).await;
}

/// The same, its library on a section of the server with this integration id.
pub(super) async fn placed_movie_on(fx: &Fx, hash: &str, at: (&str, &str), plex: PlexFolder<'_>) {
    switch_on(fx).await;
    library_on(fx, "films", "movie", "Films", at, plex).await;
    video(&fx.downloads.join(FILM).join(format!("{FILM}.mkv")));
    grab(fx, &film("films", hash), "confirmed", true).await;
    request(fx, hash, "films", "movie", 4242, None).await;
    download(fx, hash, &fx.content(FILM), 1.0).await;
    settle(&fx.deps).await;
    deliver(fx).await;
    settle(&fx.deps).await;
    assert_eq!(states(fx).await, ["placed:placed"]);
}

/// Episode 2 of a season pack, grabbed for the request, downloaded and placed.
async fn placed_episode(fx: &Fx, hash: &str) {
    placed_episode_on(fx, hash, ("plex", "2")).await;
}

/// The same, its library on a section of the server with this integration id.
pub(super) async fn placed_episode_on(fx: &Fx, hash: &str, at: (&str, &str)) {
    switch_on(fx).await;
    library_on(fx, "series", "show", "Series", at, PlexFolder::Same).await;
    for n in 1..=3 {
        video(&fx.downloads.join(SHOW).join(format!(
            "Fixture.Show.S01E0{n}.1080p.WEB-DL.DDP5.1.H.264-GRP.mkv"
        )));
    }
    let g = Grab {
        library: "series",
        kind: "show",
        tmdb: 4343,
        title: "Fixture Show",
        year: 2001,
        season: Some(1),
        episodes: vec![2],
        edition: None,
        release: SHOW,
        hash,
    };
    grab(fx, &g, "confirmed", true).await;
    request(fx, hash, "series", "show", 4343, Some(2)).await;
    download(fx, hash, &fx.content(SHOW), 1.0).await;
    settle(&fx.deps).await;
    deliver(fx).await;
    settle(&fx.deps).await;
    // Episodes 1 and 3 are not wanted.
    assert_eq!(states(fx).await, ["placed:skipped,placed,skipped"]);
}

/// The import's state and its files' states: `import:file,file`.
pub(super) async fn states(fx: &Fx) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT i.state || ':' || string_agg(f.state, ',' ORDER BY f.ordinal)
           FROM native_imports i JOIN native_import_files f ON f.import_id = i.id
          WHERE f.kind = 'video' GROUP BY i.id ORDER BY i.id",
    )
    .fetch_all(fx.pool())
    .await
    .unwrap()
}

/// The placed file as Plex lists its part: the name, the path and the bytes.
pub(super) async fn placed_file(fx: &Fx) -> (String, String, i64) {
    let (destination, bytes): (String, i64) = sqlx::query_as(
        "SELECT destination, (receipt->'output'->>'bytes')::bigint FROM native_import_files
          WHERE state IN ('placed', 'in_server') ORDER BY import_id, ordinal LIMIT 1",
    )
    .fetch_one(fx.pool())
    .await
    .unwrap();
    let name = destination.rsplit('/').next().unwrap().to_string();
    (name, destination, bytes)
}

/// The read-back's schedule began `seconds` ago, and the next pass looks at once.
pub(super) async fn started_ago(fx: &Fx, seconds: i64) {
    sqlx::query(
        "UPDATE native_import_files SET placed_at = now() - make_interval(secs => $1::float8)
          WHERE placed_at IS NOT NULL",
    )
    .bind(seconds as f64)
    .execute(fx.pool())
    .await
    .unwrap();
    look_now(fx).await;
}

/// Plex's sections: the films at section 1, the series at section 2, each at its root.
fn sections(fx: &Fx) {
    let films = fx.movies.join("Films").display().to_string();
    let series = fx.shows.join("Series").display().to_string();
    fx.recorded.answer(
        Method::Get,
        &format!("{PLEX}/library/sections"),
        200,
        &json!({"MediaContainer": {"size": 2, "Directory": [
            {"key": "1", "type": "movie", "title": "Films", "Location": [{"path": films}]},
            {"key": "2", "type": "show", "title": "Series", "Location": [{"path": series}]}]}})
        .to_string(),
    );
    fx.recorded.answer(
        Method::Get,
        &format!("{PLEX}/library/sections/1/refresh"),
        200,
        "",
    );
}

fn container(items: Vec<Value>) -> String {
    let n = items.len();
    json!({"MediaContainer": {"size": n, "totalSize": n, "offset": 0, "Metadata": items}})
        .to_string()
}

/// A movie item of section 1: its key, its TMDB id, its edition, and the part it lists.
fn movie(key: &str, tmdb: i64, edition: Option<&str>, path: &str, bytes: i64) -> Value {
    let mut item = json!({"ratingKey": key, "type": "movie", "title": "Fixture Film", "year": 1999,
        "Guid": [{"id": format!("tmdb://{tmdb}")}],
        "Media": [{"Part": [{"id": 601, "key": "/library/parts/601/1/file.mkv", "file": path,
                              "size": bytes, "exists": 1, "accessible": 1}]}]});
    if let Some(edition) = edition {
        item["editionTitle"] = json!(edition);
    }
    item
}

/// Plex lists `items` in section 1, each with its record.
fn films(fx: &Fx, items: Vec<Value>) {
    for item in &items {
        let key = item["ratingKey"].as_str().unwrap();
        fx.recorded.answer(
            Method::Get,
            &format!("{PLEX}/library/metadata/{key}?"),
            200,
            &container(vec![item.clone()]),
        );
    }
    fx.recorded.answer(
        Method::Get,
        &format!("{PLEX}/library/sections/1/all?includeGuids=1&type=1"),
        200,
        &container(items),
    );
}

/// An operator has manually restored the original on the disposable volume.
/// Verify through the Plex adapter with a deliberately wrong item beside it.
pub(super) async fn restored_movie(fx: &Fx, original: &std::path::Path) {
    use singularr::core::config::{MediaServerConfig, MediaServerKind};
    use singularr::engines::plex::{PlacedFile, Shown, connect};
    let plex = connect(
        &MediaServerConfig {
            id: "plex".into(),
            kind: MediaServerKind::Plex,
            url: Some(PLEX.into()),
            secret: Some("fixture".into()),
            web_url: None,
        },
        super::outbound(fx.recorded.clone()),
    )
    .unwrap();
    let size = original.metadata().unwrap().len() as i64;
    let name = original.file_name().unwrap().to_str().unwrap();
    let path = original.to_str().unwrap();
    films(
        fx,
        vec![
            movie("501", 1111, None, path, size),
            movie("502", 4242, None, path, size),
        ],
    );
    let shown = plex
        .movie_shown("1", 4242, PlacedFile { name, size })
        .await
        .unwrap();
    assert_eq!(
        shown,
        Shown::Held {
            item: "502".to_owned(),
            part: "601".to_owned(),
            edition: None
        }
    );
}

/// What Plex was sent: method and address of every call to it.
fn sent_to_plex(fx: &Fx) -> Vec<String> {
    fx.recorded
        .calls_sent()
        .into_iter()
        .filter(|c| c.url.starts_with(PLEX))
        .map(|c| format!("{} {}", c.method.as_str(), c.url))
        .collect()
}

pub(super) async fn count(fx: &Fx, sql: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_string()))
        .fetch_one(fx.pool())
        .await
        .unwrap()
}

/// The import's wait and how far its next look is, in seconds.
pub(super) async fn wait(fx: &Fx) -> (Option<String>, i64) {
    sqlx::query_as(
        "SELECT wait_reason, coalesce(extract(epoch FROM next_look_at - now())::bigint, -1)
           FROM native_imports ORDER BY id LIMIT 1",
    )
    .fetch_one(fx.pool())
    .await
    .unwrap()
}

pub(super) async fn request_state(fx: &Fx) -> String {
    native_requests::pass(&fx.st).await.unwrap();
    sqlx::query_scalar("SELECT state FROM native_requests WHERE intent_id = $1")
        .bind(INTENT)
        .fetch_one(fx.pool())
        .await
        .unwrap()
}

/// A placed movie and its cut read back: the import closes `imported`, the file is in Plex with
/// the item's edition, and the request is Available once. A second pass, a Retry, a Check again
/// and a Scan again write nothing more.
#[tokio::test]
async fn a_placed_movie_read_back_from_plex_closes_imported_and_fulfills_its_request_once() {
    let Some((fx, _top, _worker, deps)) = with_plex("server_movie").await else {
        return;
    };
    placed_movie(&fx, "SRVM1").await;
    // The match named a cut: Plex's edition title for the item must be its label.
    sqlx::query("UPDATE native_import_files SET cut = 'directors', cut_label = 'Director''s Cut'")
        .execute(fx.pool())
        .await
        .unwrap();
    assert_eq!(request_state(&fx).await, "importing");
    let (_, path, bytes) = placed_file(&fx).await;
    sections(&fx);
    films(
        &fx,
        vec![movie("501", 4242, Some("Director's Cut"), &path, bytes)],
    );
    started_ago(&fx, 20).await;
    import::pass(&deps).await.unwrap();
    assert_eq!(states(&fx).await, ["imported:in_server"]);
    let (item, part, edition): (String, String, Option<String>) = sqlx::query_as(
        "SELECT plex_item, plex_part, plex_edition FROM native_import_files WHERE state = 'in_server'",
    )
    .fetch_one(fx.pool())
    .await
    .unwrap();
    assert_eq!(
        (item.as_str(), part.as_str(), edition.as_deref()),
        ("501", "601", Some("Director's Cut"))
    );
    assert_eq!(
        count(&fx, "SELECT count(*) FROM native_fulfillments WHERE reference = 'intent:7' AND scope = 'movie'").await,
        1
    );
    assert_eq!(kinds_after(fx.pool(), "request_fulfilled").await, 1);
    assert_eq!(request_state(&fx).await, "available");
    let delivery = attempt(&fx).await;
    assert!(delivery["availableAt"].is_string());
    assert_eq!(delivery["kind"], "movie");
    // Again: a second pass, Retry, Check again and Scan again write nothing more.
    import::pass(&deps).await.unwrap();
    let app = routes::router(fx.st.clone());
    let id = count(&fx, "SELECT max(id) FROM native_imports").await;
    for act in ["retry", "check", "scan"] {
        let (status, _, _) = call(
            &app,
            "POST",
            &format!("/api/v1/imports/{id}/{act}"),
            OWNER,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{act}");
    }
    import::pass(&deps).await.unwrap();
    assert_eq!(states(&fx).await, ["imported:in_server"]);
    assert_eq!(
        count(&fx, "SELECT count(*) FROM native_fulfillments").await,
        1
    );
    assert_eq!(kinds_after(fx.pool(), "request_fulfilled").await, 1);
    assert_eq!(
        count(
            &fx,
            "SELECT count(*) FROM events WHERE kind = 'request_status_changed' AND body->>'to' = 'available'"
        )
        .await,
        1
    );
    // Write access to Plex is off: Plex was sent its reads alone.
    assert!(
        sent_to_plex(&fx)
            .iter()
            .all(|c| c.starts_with("GET ") && !c.contains("/refresh")),
        "{:?}",
        sent_to_plex(&fx)
    );
    fx.db.drop_db().await;
}

/// The processing rules for imports hear of an imported file once, when the catalog holds it as its
/// media server lists it.
#[tokio::test]
async fn an_imported_file_is_announced_once_the_catalog_lists_it() {
    let Some((fx, _top, _worker, deps)) = with_plex("server_announced").await else {
        return;
    };
    placed_movie(&fx, "SRVA1").await;
    let (_, path, bytes) = placed_file(&fx).await;
    sections(&fx);
    films(&fx, vec![movie("501", 4242, None, &path, bytes)]);
    started_ago(&fx, 20).await;
    import::pass(&deps).await.unwrap();
    assert_eq!(states(&fx).await, ["imported:in_server"]);
    // The catalog did not read the section yet: a read is asked for at once, and once.
    let reads = "SELECT count(*) FROM jobs WHERE schedule_key='plex:server'";
    assert_eq!(count(&fx, reads).await, 0);
    sqlx::raw_sql(
        "INSERT INTO job_schedules(key,kind,integration,queue,every_secs,floor_secs,next_run_at,
                                   last_run_at,last_took_ms)
         VALUES ('plex:server','server.pass','plex','sync',3600,300,now()+interval '1 hour',
                 now()-interval '2 minutes',1000);
         INSERT INTO engine_state (engine, kind) VALUES ('plex', 'plex') ON CONFLICT DO NOTHING;
         INSERT INTO libraries (id, name, kind, integration, section_key, machine_id)
         VALUES ('plex-1', 'Films', 'movie', 'plex', '1', 'm1');",
    )
    .execute(fx.pool())
    .await
    .unwrap();
    // The server was read two minutes ago: it gets its rest.
    import::pass(&deps).await.unwrap();
    assert_eq!(count(&fx, reads).await, 0);
    sqlx::query("UPDATE job_schedules SET last_run_at=now()-interval '10 minutes'")
        .execute(fx.pool())
        .await
        .unwrap();
    import::pass(&deps).await.unwrap();
    import::pass(&deps).await.unwrap();
    assert_eq!(count(&fx, reads).await, 1);
    // It read the section after the import and did not find the file: its next turn will do.
    sqlx::raw_sql(
        "UPDATE jobs SET state='done',finished_at=now() WHERE schedule_key='plex:server';
         UPDATE native_import_files SET in_server_at=now()-interval '30 minutes';",
    )
    .execute(fx.pool())
    .await
    .unwrap();
    import::pass(&deps).await.unwrap();
    assert_eq!(count(&fx, reads).await, 1);
    assert_eq!(kinds_after(fx.pool(), "copy_imported").await, 0);
    sqlx::raw_sql(
        "INSERT INTO titles (ext_key, kind, tmdb_id, title, sort_title, year)
         SELECT 'movie:4242', 'movie', 4242, 'Fixture Film', 'fixture film', 1999
         WHERE NOT EXISTS (SELECT FROM titles WHERE kind = 'movie' AND tmdb_id = 4242);",
    )
    .execute(fx.pool())
    .await
    .unwrap();
    // Another file of the title, and then this one: its part names it.
    for (part, file) in [(602, "/elsewhere/other.mkv"), (601, path.as_str())] {
        sqlx::query(
            "INSERT INTO copies (title_id, library_id, engine, engine_title_id, engine_file_id,
                                 episode_numbers, relative_path, release_name, name_source,
                                 size_bytes, parsed, held)
             SELECT id, 'plex-1', 'plex', 501, $1, '{}', $2, 'Fixture.Film.1999', 'file', $3, '{}', '{}'
             FROM titles WHERE kind = 'movie' AND tmdb_id = 4242",
        )
        .bind(i64::from(part))
        .bind(file)
        .bind(bytes)
        .execute(fx.pool())
        .await
        .unwrap();
        import::pass(&deps).await.unwrap();
        import::pass(&deps).await.unwrap();
        let said = kinds_after(fx.pool(), "copy_imported").await;
        assert_eq!(said, i64::from(part == 601), "{part}");
    }
    let named: bool = sqlx::query_scalar(
        "SELECT e.subject_id = c.id::text AND e.body->>'library' = 'films'
         FROM events e JOIN copies c ON c.engine_file_id = 601 WHERE e.kind = 'copy_imported'",
    )
    .fetch_one(fx.pool())
    .await
    .unwrap();
    assert!(named);
    fx.db.drop_db().await;
}

#[test]
fn area_of_act_keeps_placement_with_acquire() {
    use singularr::acquire::acts::area_of_act;

    assert_eq!(area_of_act("placement", "place"), Area::Acquire);
    assert_eq!(area_of_act("worker", "place"), Area::Processing);
    assert_eq!(area_of_act("placement", "send"), Area::Processing);
}

/// A placed episode read back: the episode of the show with the TMDB guid lists the file.
#[tokio::test]
async fn a_placed_episode_read_back_from_plex_closes_imported_and_fulfills_its_episode_once() {
    let Some((fx, _top, _worker, deps)) = with_plex("server_episode").await else {
        return;
    };
    placed_episode(&fx, "SRVE1").await;
    let app = routes::router(fx.st.clone());
    let (status, _, page) = call(&app, "GET", "/api/v1/libraries", OWNER, None).await;
    assert_eq!(status, StatusCode::OK);
    let native = page["libraries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["ownerDefined"] == true)
        .unwrap();
    assert!(native.get("wholeSectionScan").is_none());
    let (_, path, bytes) = placed_file(&fx).await;
    sections(&fx);
    let episode = json!({"ratingKey": "702", "type": "episode", "grandparentRatingKey": "700",
        "parentIndex": 1, "index": 2, "title": "Episode 2",
        "Media": [{"Part": [{"id": 802, "key": "/library/parts/802/1/file.mkv", "file": path,
                              "size": bytes, "exists": 1, "accessible": 1}]}]});
    fx.recorded.answer(
        Method::Get,
        &format!("{PLEX}/library/sections/2/all?includeGuids=1&type=2"),
        200,
        &container(vec![
            json!({"ratingKey": "700", "type": "show", "title": "Fixture Show",
            "Guid": [{"id": "tmdb://4343"}]}),
        ]),
    );
    fx.recorded.answer(
        Method::Get,
        &format!("{PLEX}/library/metadata/700/allLeaves?includeGuids=1"),
        200,
        &container(vec![episode.clone()]),
    );
    fx.recorded.answer(
        Method::Get,
        &format!("{PLEX}/library/metadata/702?"),
        200,
        &container(vec![episode]),
    );
    started_ago(&fx, 20).await;
    import::pass(&deps).await.unwrap();
    assert_eq!(states(&fx).await, ["imported:skipped,in_server,skipped"]);
    let delivery = attempt(&fx).await;
    assert!(delivery["availableAt"].is_string());
    assert_eq!(delivery["kind"], "show");
    assert_eq!(delivery["episodes"], json!([2]));
    let app = routes::router(fx.st.clone());
    sqlx::query("UPDATE native_requests SET seasons=ARRAY[2]")
        .execute(fx.pool())
        .await
        .unwrap();
    let (_, _, page) = call(&app, "GET", "/api/v1/activity/deliveries", OWNER, None).await;
    let conflict = &page["items"][0];
    assert_eq!(conflict["conflict"], true);
    assert!(conflict["intent"].is_null());
    assert!(conflict["importId"].is_null());
    assert!(conflict["availableAt"].is_null());
    sqlx::query("UPDATE native_requests SET seasons=ARRAY[1]")
        .execute(fx.pool())
        .await
        .unwrap();
    assert_eq!(
        count(&fx, "SELECT count(*) FROM native_fulfillments WHERE reference = 'intent:7' AND scope = 's1e2'").await,
        1
    );
    // The receipt proves placement. A legacy intent without its provider id,
    // or one pinned to a different episode, must still wait for review.
    assert_eq!(request_state(&fx).await, "importing");
    for (provider, state) in [(9003_i64, "importing"), (9002, "available")] {
        sqlx::query("UPDATE request_intents SET episode_tmdb_id=$1 WHERE id=$2")
            .bind(provider)
            .bind(INTENT)
            .execute(fx.pool())
            .await
            .unwrap();
        assert_eq!(request_state(&fx).await, state);
    }
    import::pass(&deps).await.unwrap();
    assert_eq!(kinds_after(fx.pool(), "request_fulfilled").await, 1);
    fx.db.drop_db().await;
}

/// Without write access to Plex no scan leaves: the read-back runs on its schedule (10 s, 30 s,
/// 5 minutes) and ends at "Not in Plex", read hourly, with Scan again and Check again.
#[tokio::test]
async fn with_write_access_off_only_reads_leave_and_the_read_back_ends_not_in_plex() {
    let Some((fx, _top, _worker, deps)) = with_plex("server_read_only").await else {
        return;
    };
    placed_movie(&fx, "SRVR1").await;
    sections(&fx);
    films(&fx, Vec::new());
    for (ago, reason, next) in [
        (0, None, 10),
        (20, None, 30),
        (900, None, 300),
        (3 * 3600, Some("Not in Plex"), 3600),
    ] {
        started_ago(&fx, ago).await;
        import::pass(&deps).await.unwrap();
        let (waits, look) = wait(&fx).await;
        assert_eq!(waits.as_deref(), reason, "{ago}");
        assert!(
            (next - 2..=next).contains(&look),
            "{ago}: next look in {look} s"
        );
    }
    assert_eq!(states(&fx).await, ["placed:placed"]);
    let app = routes::router(fx.st.clone());
    let id = count(&fx, "SELECT max(id) FROM native_imports").await;
    let (status, _, view) = call(&app, "GET", &format!("/api/v1/imports/{id}"), OWNER, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(view["actions"], json!(["scan", "check"]), "{view}");
    let (status, _, problem) = call(
        &app,
        "POST",
        &format!("/api/v1/imports/{id}/scan"),
        OWNER,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(
        problem.to_string().contains("Needs write access to Plex"),
        "{problem}"
    );
    assert_eq!(
        count(&fx, "SELECT count(*) FROM acts WHERE action = 'scan'").await,
        0
    );
    let sent = sent_to_plex(&fx);
    assert!(!sent.is_empty());
    assert!(
        sent.iter()
            .all(|c| c.starts_with("GET ") && !c.contains("/refresh")),
        "{sent:?}"
    );
    // Check again reads at once and decides nothing more.
    let (status, _, _) = call(
        &app,
        "POST",
        &format!("/api/v1/imports/{id}/check"),
        OWNER,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    import::pass(&deps).await.unwrap();
    assert_eq!(wait(&fx).await.0.as_deref(), Some("Not in Plex"));
    fx.db.drop_db().await;
}

/// With write access the pass asks Plex to scan the placed file's folder, once per folder; the
/// refresh names the section and the folder, and nothing else is written. Scan again asks again
/// and begins the read-back anew.
#[tokio::test]
async fn with_write_access_the_folder_is_scanned_and_scan_again_asks_again() {
    let Some((fx, _top, _worker, deps)) = with_plex("server_scan").await else {
        return;
    };
    placed_movie(&fx, "SRVS1").await;
    let app = routes::router(fx.st.clone());
    let (status, _, detail) = call(
        &app,
        "PATCH",
        "/api/v1/integrations/plex",
        OWNER,
        Some(r#"{"actions": {"scan": "act"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    sections(&fx);
    films(&fx, Vec::new());
    let (_, path, _) = placed_file(&fx).await;
    let folder = path.rsplit_once('/').unwrap().0.to_string();
    started_ago(&fx, 0).await;
    import::pass(&deps).await.unwrap();
    import::pass(&deps).await.unwrap();
    let acts: Vec<(i64, String, Value)> =
        sqlx::query_as("SELECT id, idempotency_key, request FROM acts WHERE action = 'scan'")
            .fetch_all(fx.pool())
            .await
            .unwrap();
    assert_eq!(acts.len(), 1, "{acts:?}");
    assert_eq!(acts[0].2["folder"], folder.as_str());
    fx.st.outbox().send(acts[0].0).await.unwrap();
    let refreshes: Vec<String> = sent_to_plex(&fx)
        .into_iter()
        .filter(|c| c.contains("/refresh"))
        .collect();
    assert_eq!(refreshes.len(), 1, "{refreshes:?}");
    assert!(refreshes[0].starts_with("GET "));
    assert!(
        refreshes[0].contains("/library/sections/1/refresh?path=%2F"),
        "{refreshes:?}"
    );
    let state: String = sqlx::query_scalar("SELECT state FROM acts WHERE action = 'scan'")
        .fetch_one(fx.pool())
        .await
        .unwrap();
    assert_eq!(state, "confirmed");
    // Past the schedule: two more scans, each once the one before settled, three in all; then
    // Not in Plex. Scan again asks again and the read-back begins anew.
    started_ago(&fx, 3 * 3600).await;
    sqlx::query("UPDATE acts SET created_at = now() - interval '3 hours' WHERE action = 'scan'")
        .execute(fx.pool())
        .await
        .unwrap();
    for _ in 0..4 {
        look_now(&fx).await;
        import::pass(&deps).await.unwrap();
        let pending: Vec<i64> =
            sqlx::query_scalar("SELECT id FROM acts WHERE action = 'scan' AND state = 'pending'")
                .fetch_all(fx.pool())
                .await
                .unwrap();
        for id in pending {
            fx.st.outbox().send(id).await.unwrap();
        }
    }
    assert_eq!(
        count(&fx, "SELECT count(*) FROM acts WHERE action = 'scan'").await,
        3
    );
    assert_eq!(wait(&fx).await.0.as_deref(), Some("Not in Plex"));
    let id = count(&fx, "SELECT max(id) FROM native_imports").await;
    let (status, _, view) = call(
        &app,
        "POST",
        &format!("/api/v1/imports/{id}/scan"),
        OWNER,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(
        count(&fx, "SELECT count(*) FROM acts WHERE action = 'scan'").await,
        4
    );
    import::pass(&deps).await.unwrap();
    assert_eq!(
        count(&fx, "SELECT count(*) FROM acts WHERE action = 'scan'").await,
        4
    );
    let (_, look) = wait(&fx).await;
    assert!(
        look <= 10,
        "the read-back begins again: next look in {look} s"
    );
    fx.db.drop_db().await;
}

/// A destination no location of the section holds: no refresh is sent, and the import says why.
#[tokio::test]
async fn a_folder_outside_the_section_sends_no_scan_and_says_why() {
    let Some((fx, _top, _worker, deps)) = with_plex("server_outside").await else {
        return;
    };
    placed_movie(&fx, "SRVO1").await;
    let app = routes::router(fx.st.clone());
    call(
        &app,
        "PATCH",
        "/api/v1/integrations/plex",
        OWNER,
        Some(r#"{"actions": {"scan": "act"}}"#),
    )
    .await;
    // Plex sees section 1 elsewhere: the placed folder is in none of its locations.
    fx.recorded.answer(
        Method::Get,
        &format!("{PLEX}/library/sections"),
        200,
        &json!({"MediaContainer": {"size": 1, "Directory": [
            {"key": "1", "type": "movie", "title": "Films", "Location": [{"path": "/elsewhere/films"}]}]}})
        .to_string(),
    );
    films(&fx, Vec::new());
    started_ago(&fx, 0).await;
    import::pass(&deps).await.unwrap();
    let act: i64 = sqlx::query_scalar("SELECT id FROM acts WHERE action = 'scan'")
        .fetch_one(fx.pool())
        .await
        .unwrap();
    fx.st.outbox().send(act).await.unwrap();
    let (state, error): (String, Option<String>) =
        sqlx::query_as("SELECT state, error FROM acts WHERE id = $1")
            .bind(act)
            .fetch_one(fx.pool())
            .await
            .unwrap();
    assert_eq!(
        (state.as_str(), error.as_deref()),
        ("failed", Some("Folder outside the server's library"))
    );
    assert!(sent_to_plex(&fx).iter().all(|c| !c.contains("/refresh")));
    started_ago(&fx, 20).await;
    import::pass(&deps).await.unwrap();
    assert_eq!(
        wait(&fx).await.0.as_deref(),
        Some("Folder outside the server's library")
    );
    fx.db.drop_db().await;
}

/// An incomplete listing, or Plex not answering, decides nothing; another title and another
/// edition each wait with their words.
#[tokio::test]
async fn plex_unreadable_decides_nothing_and_another_title_or_edition_waits() {
    let Some((fx, _top, _worker, deps)) = with_plex("server_other").await else {
        return;
    };
    placed_movie(&fx, "SRVX1").await;
    let (_, path, bytes) = placed_file(&fx).await;
    sections(&fx);
    // Incomplete: the listing says two items and holds one.
    fx.recorded.answer(
        Method::Get,
        &format!("{PLEX}/library/sections/1/all?includeGuids=1&type=1"),
        200,
        &json!({"MediaContainer": {"size": 1, "totalSize": 2, "offset": 0,
            "Metadata": [movie("501", 4242, None, &path, bytes)]}})
        .to_string(),
    );
    started_ago(&fx, 20).await;
    import::pass(&deps).await.unwrap();
    assert_eq!(states(&fx).await, ["placed:placed"]);
    assert_eq!(wait(&fx).await.0.as_deref(), Some("Plex unavailable"));
    // Plex not answering.
    fx.recorded.answer(
        Method::Get,
        &format!("{PLEX}/library/sections/1/all?includeGuids=1&type=1"),
        500,
        "",
    );
    look_now(&fx).await;
    import::pass(&deps).await.unwrap();
    assert_eq!(states(&fx).await, ["placed:placed"]);
    assert_eq!(wait(&fx).await.0.as_deref(), Some("Plex unavailable"));
    // Another title holds the file.
    films(&fx, vec![movie("509", 9999, None, &path, bytes)]);
    look_now(&fx).await;
    import::pass(&deps).await.unwrap();
    assert_eq!(states(&fx).await, ["placed:placed"]);
    assert_eq!(
        wait(&fx).await.0.as_deref(),
        Some("Plex matched another title")
    );
    // The title, with another edition.
    films(
        &fx,
        vec![movie("501", 4242, Some("Extended"), &path, bytes)],
    );
    look_now(&fx).await;
    import::pass(&deps).await.unwrap();
    assert_eq!(states(&fx).await, ["placed:placed"]);
    assert_eq!(
        wait(&fx).await.0.as_deref(),
        Some("Plex shows another edition")
    );
    assert_eq!(
        count(&fx, "SELECT count(*) FROM native_fulfillments").await,
        0
    );
    // Plex's fix, then Check again: imported.
    films(&fx, vec![movie("501", 4242, None, &path, bytes)]);
    let app = routes::router(fx.st.clone());
    let id = count(&fx, "SELECT max(id) FROM native_imports").await;
    let (status, _, _) = call(
        &app,
        "POST",
        &format!("/api/v1/imports/{id}/check"),
        OWNER,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    import::pass(&deps).await.unwrap();
    assert_eq!(
        states(&fx).await,
        ["imported:in_server"],
        "{:?} after {:?}",
        wait(&fx).await,
        sent_to_plex(&fx).iter().rev().take(3).collect::<Vec<_>>()
    );
    fx.db.drop_db().await;
}

/// N6 of review 2: a file in Plex is kept like a placed one through an examination again, a Retry
/// and Use current settings: its row and what Plex showed of it stay.
#[tokio::test]
async fn a_file_in_plex_survives_an_examination_again_a_retry_and_use_current_settings() {
    let Some((fx, _top, _worker, _deps)) = with_plex("server_kept").await else {
        return;
    };
    placed_movie(&fx, "SRVK1").await;
    // Plex lists the file; the import stands placed beside it (as with a sibling still placed).
    sqlx::query(
        "UPDATE native_import_files SET state = 'in_server', plex_item = '501', plex_part = '601',
                in_server_at = now() WHERE state = 'placed'",
    )
    .execute(fx.pool())
    .await
    .unwrap();
    let kept = || async {
        sqlx::query_as::<_, (String, Option<String>)>(
            "SELECT state, plex_item FROM native_import_files WHERE kind = 'video'",
        )
        .fetch_all(fx.pool())
        .await
        .unwrap()
    };
    let expected = vec![("in_server".to_string(), Some("501".to_string()))];
    // An examination again: the import goes back to `found` (a changed download).
    sqlx::query("UPDATE native_imports SET state = 'found', next_look_at = NULL")
        .execute(fx.pool())
        .await
        .unwrap();
    settle(&fx.deps).await;
    assert_eq!(kept().await, expected, "an examination again");
    // A Retry of the import closed failed beside it.
    sqlx::query(
        "UPDATE native_imports SET state = 'failed', closed_at = now(), closed_why = 'Download removed'",
    )
    .execute(fx.pool())
    .await
    .unwrap();
    let app = routes::router(fx.st.clone());
    let id = count(&fx, "SELECT max(id) FROM native_imports").await;
    let (status, _, view) = call(
        &app,
        "POST",
        &format!("/api/v1/imports/{id}/retry"),
        OWNER,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{view}");
    settle(&fx.deps).await;
    assert_eq!(kept().await, expected, "a Retry");
    // Use current settings at `decided`, under a library changed since.
    sqlx::query(
        "UPDATE native_imports SET state = 'decided', closed_at = NULL, closed_why = NULL,
                library_revision = 0",
    )
    .execute(fx.pool())
    .await
    .unwrap();
    let (status, _, view) = call(
        &app,
        "POST",
        &format!("/api/v1/imports/{id}/use-current"),
        OWNER,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(kept().await, expected, "Use current settings");
    fx.db.drop_db().await;
}

/// Write access to Plex's `scan`, as the owner switches it on.
async fn scan_on(fx: &Fx) {
    let (status, _, detail) = call(
        &routes::router(fx.st.clone()),
        "PATCH",
        "/api/v1/integrations/plex",
        OWNER,
        Some(r#"{"actions": {"scan": "act"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{detail}");
}

/// The scan acts: id, state and the folder asked (null: the whole section).
pub(super) async fn scans(fx: &Fx) -> Vec<(i64, String, Value)> {
    sqlx::query_as(
        "SELECT id, state, request->'folder' FROM acts WHERE action = 'scan' ORDER BY id",
    )
    .fetch_all(fx.pool())
    .await
    .unwrap()
}

/// Review 1, finding 1: the move from placing to placed looks again at once, so the read-back
/// runs on its schedule from the start: the scan at 0 s, then the read at 10 s.
#[tokio::test]
async fn the_move_to_placed_looks_again_at_once_and_the_scan_and_first_read_run() {
    let Some((fx, _top, _worker, deps)) = with_plex("server_first_look").await else {
        return;
    };
    switch_on(&fx).await;
    scan_on(&fx).await;
    library(&fx, "films", "movie", "Films", "1").await;
    video(&fx.downloads.join(FILM).join(format!("{FILM}.mkv")));
    grab(&fx, &film("films", "SRVF1"), "confirmed", true).await;
    download(&fx, "SRVF1", &fx.content(FILM), 1.0).await;
    settle(&fx.deps).await;
    deliver(&fx).await;
    sections(&fx);
    films(&fx, Vec::new());
    // The pass with the media server's part takes the import from placing to placed.
    import::pass(&deps).await.unwrap();
    assert_eq!(states(&fx).await, ["placed:placed"]);
    let (_, look) = wait(&fx).await;
    assert!(look <= 10, "placed: next look in {look} s");
    // The next pass, with nothing brought forward by hand: the scan, and the read at 10 s.
    import::pass(&deps).await.unwrap();
    assert_eq!(scans(&fx).await.len(), 1, "{:?}", scans(&fx).await);
    let (_, look) = wait(&fx).await;
    assert!((0..=10).contains(&look), "next look in {look} s");
    fx.db.drop_db().await;
}

/// Review 1, finding 2: Plex's `scan` is Acquire's. The keys page offers it under Acquire, a key
/// is made with `acquire` narrowed to `plex: scan`, and only a key whose grant covers it may
/// Scan again.
#[tokio::test]
async fn a_keys_scan_again_needs_its_acquire_grant_narrowed_to_plex_scan() {
    let Some((fx, _top, _worker, deps)) = with_plex("server_keys").await else {
        return;
    };
    placed_movie(&fx, "SRVG1").await;
    sections(&fx);
    films(&fx, Vec::new());
    // Read only, past the schedule: Not in Plex, with no scan; then write access.
    started_ago(&fx, 3 * 3600).await;
    import::pass(&deps).await.unwrap();
    assert_eq!(wait(&fx).await.0.as_deref(), Some("Not in Plex"));
    scan_on(&fx).await;
    let app = routes::router(fx.st.clone());
    let (status, _, grantable) = call(&app, "GET", "/api/v1/keys/grants", OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{grantable}");
    let area = |name: &str| {
        grantable["areas"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["area"] == name)
            .cloned()
            .unwrap()
    };
    let offers_scan = |area: &Value| {
        area["integrations"].as_array().is_some_and(|i| {
            i.iter().any(|i| {
                i["id"] == "plex"
                    && i["actions"]
                        .as_array()
                        .is_some_and(|a| a.iter().any(|a| a["id"] == "scan"))
            })
        })
    };
    assert!(offers_scan(&area("acquire")), "{grantable}");
    assert!(!offers_scan(&area("processing")), "{grantable}");
    let (status, _, created) = call(
        &app,
        "POST",
        "/api/v1/keys",
        OWNER,
        Some(r#"{"name": "scanner", "grants": [{"area": "acquire", "actions": {"plex": ["scan"]}}]}"#),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let scanner = format!("Bearer {}", created["secret"].as_str().unwrap());
    let (other, _) = granted(
        &fx.st,
        "imports",
        vec![Grant::only(Area::Acquire, &[(SINGULARR, &["imports"])])],
    )
    .await;
    let id = count(&fx, "SELECT max(id) FROM native_imports").await;
    let at = format!("/api/v1/imports/{id}/scan");
    let (status, _, problem) = call(
        &app,
        "POST",
        &at,
        &[("authorization", other.as_str())],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{problem}");
    assert!(scans(&fx).await.is_empty());
    let (status, _, view) = call(
        &app,
        "POST",
        &at,
        &[("authorization", scanner.as_str())],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(scans(&fx).await.len(), 1);
    fx.db.drop_db().await;
}

/// Review 1, finding 3: a scan whose answer was lost turns unknown and a read settles it; one a
/// restore left unknown the owner settles as not sent. Scan again then asks again.
#[tokio::test]
async fn an_unknown_scan_settles_and_scan_again_asks_again() {
    let Some((fx, _top, _worker, deps)) = with_plex("server_unknown").await else {
        return;
    };
    placed_movie(&fx, "SRVU1").await;
    scan_on(&fx).await;
    sections(&fx);
    films(&fx, Vec::new());
    started_ago(&fx, 0).await;
    import::pass(&deps).await.unwrap();
    let first = scans(&fx).await[0].0;
    // The process stopped mid send: the sweep finds it sending with no job of its own.
    sqlx::query("DELETE FROM jobs WHERE (payload->>'act')::bigint = $1")
        .bind(first)
        .execute(fx.pool())
        .await
        .unwrap();
    sqlx::query(
        "UPDATE acts SET state = 'sending', updated_at = now() - interval '1 minute' WHERE id = $1",
    )
    .bind(first)
    .execute(fx.pool())
    .await
    .unwrap();
    fx.st
        .outbox()
        .sweep(std::time::Duration::ZERO, 100)
        .await
        .unwrap();
    assert_eq!(scans(&fx).await[0].1, "unknown");
    deliver_acts(&fx.st).await;
    assert_eq!(scans(&fx).await[0].1, "confirmed", "a read settles it");
    // Past the schedule the pass asks the next round; a restore leaves it unknown.
    started_ago(&fx, 3 * 3600).await;
    import::pass(&deps).await.unwrap();
    assert_eq!(wait(&fx).await.0.as_deref(), Some("Not in Plex"));
    let mut tx = fx.st.journal.begin(fx.pool()).await.unwrap();
    singularr::core::outbox::restored(&mut tx, "restore")
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let second = scans(&fx).await[1].clone();
    assert_eq!(second.1, "unknown");
    // Its send's job, restored with it, ran and sent nothing.
    sqlx::query("UPDATE jobs SET state = 'done' WHERE (payload->>'act')::bigint = $1")
        .bind(second.0)
        .execute(fx.pool())
        .await
        .unwrap();
    let app = routes::router(fx.st.clone());
    let (status, _, act) = call(
        &app,
        "POST",
        &format!("/api/v1/acts/{}/not-sent", second.0),
        OWNER,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{act}");
    let id = count(&fx, "SELECT max(id) FROM native_imports").await;
    let (status, _, view) = call(
        &app,
        "POST",
        &format!("/api/v1/imports/{id}/scan"),
        OWNER,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(scans(&fx).await.len(), 3);
    fx.db.drop_db().await;
}

/// Review 1, finding 3: a scan of a folder another act holds (another import into the same
/// folder) is left out, and the step is written without it: its wait and next look stand.
#[tokio::test]
async fn a_scan_of_a_folder_another_act_holds_keeps_the_step_s_wait_and_next_look() {
    let Some((fx, _top, _worker, deps)) = with_plex("server_held_folder").await else {
        return;
    };
    placed_movie(&fx, "SRVH1").await;
    scan_on(&fx).await;
    sections(&fx);
    films(&fx, Vec::new());
    let (_, path, _) = placed_file(&fx).await;
    let folder = path.rsplit_once('/').unwrap().0.to_string();
    // Another import's scan of the same folder, still open.
    let mut tx = fx.st.journal.begin(fx.pool()).await.unwrap();
    let held = fx
        .st
        .outbox()
        .enqueue(
            &mut tx,
            singularr::core::outbox::NewAct {
                integration: "plex".to_string(),
                kind: "plex".to_string(),
                action: "scan".to_string(),
                key: "import:999999:scan:1".to_string(),
                ask: None,
                open_key: Some(format!("scan:plex:1:{folder}")),
                request: json!({"import": 999999, "section": "1", "folder": folder}),
                subject: None,
                actor: "imports".to_string(),
                caused_by: None,
            },
        )
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert!(matches!(held, singularr::core::outbox::Enqueued::New(_)));
    started_ago(&fx, 3 * 3600).await;
    import::pass(&deps).await.unwrap();
    let (waits, look) = wait(&fx).await;
    assert_eq!(waits.as_deref(), Some("Not in Plex"));
    assert!((3590..=3600).contains(&look), "next look in {look} s");
    assert_eq!(
        count(&fx, "SELECT count(*) FROM acts WHERE action = 'scan' AND idempotency_key NOT LIKE 'import:999999:%'").await,
        0
    );
    fx.db.drop_db().await;
}

/// Episodes `episodes` of season 1 grabbed in one pack, downloaded and placed.
async fn placed_pack(fx: &Fx, hash: &str, episodes: &[i32]) {
    switch_on(fx).await;
    library(fx, "series", "show", "Series", "2").await;
    for n in 1..=3 {
        video(&fx.downloads.join(SHOW).join(format!(
            "Fixture.Show.S01E0{n}.1080p.WEB-DL.DDP5.1.H.264-GRP.mkv"
        )));
    }
    let g = Grab {
        library: "series",
        kind: "show",
        tmdb: 4343,
        title: "Fixture Show",
        year: 2001,
        season: Some(1),
        episodes: episodes.to_vec(),
        edition: None,
        release: SHOW,
        hash,
    };
    grab(fx, &g, "confirmed", true).await;
    download(fx, hash, &fx.content(SHOW), 1.0).await;
    settle(&fx.deps).await;
    deliver(fx).await;
    settle(&fx.deps).await;
}

/// The placed files: episode, name, path and bytes.
async fn placed_files(fx: &Fx) -> Vec<(i32, String, String, i64)> {
    let rows: Vec<(Vec<i32>, String, i64)> = sqlx::query_as(
        "SELECT episodes, destination, (receipt->'output'->>'bytes')::bigint FROM native_import_files
          WHERE state IN ('placed', 'in_server') ORDER BY ordinal",
    )
    .fetch_all(fx.pool())
    .await
    .unwrap();
    rows.into_iter()
        .map(|(e, d, b)| (e[0], d.rsplit('/').next().unwrap().to_string(), d, b))
        .collect()
}

/// Plex's listings of section 2: the show with the TMDB guid and these episodes.
fn series(fx: &Fx, episodes: &[Value]) {
    fx.recorded.answer(
        Method::Get,
        &format!("{PLEX}/library/sections/2/all?includeGuids=1&type=2"),
        200,
        &container(vec![
            json!({"ratingKey": "700", "type": "show", "title": "Fixture Show",
            "Guid": [{"id": "tmdb://4343"}]}),
        ]),
    );
    fx.recorded.answer(
        Method::Get,
        &format!("{PLEX}/library/metadata/700/allLeaves?includeGuids=1"),
        200,
        &container(episodes.to_vec()),
    );
    for e in episodes {
        let key = e["ratingKey"].as_str().unwrap();
        fx.recorded.answer(
            Method::Get,
            &format!("{PLEX}/library/metadata/{key}?"),
            200,
            &container(vec![e.clone()]),
        );
    }
}

/// An episode of the show, listing the placed file.
fn episode(key: &str, number: i32, path: &str, bytes: i64) -> Value {
    json!({"ratingKey": key, "type": "episode", "grandparentRatingKey": "700",
        "parentIndex": 1, "index": number, "title": format!("Episode {number}"),
        "Media": [{"Part": [{"id": format!("8{key}"), "key": "/library/parts/1/1/file.mkv",
                             "file": path, "size": bytes, "exists": 1, "accessible": 1}]}]})
}

/// Review 1, finding 4: a season pack's read-back reads the section's listings once for all its
/// files, not once per file.
#[tokio::test]
async fn a_season_pack_reads_each_listing_once_per_read_back() {
    let Some((fx, _top, _worker, deps)) = with_plex("server_pack").await else {
        return;
    };
    placed_pack(&fx, "SRVP1", &[1, 2, 3]).await;
    assert_eq!(states(&fx).await, ["placed:placed,placed,placed"]);
    sections(&fx);
    let listed: Vec<Value> = placed_files(&fx)
        .await
        .iter()
        .map(|(n, _, path, bytes)| episode(&format!("70{n}"), *n, path, *bytes))
        .collect();
    series(&fx, &listed);
    started_ago(&fx, 20).await;
    import::pass(&deps).await.unwrap();
    assert_eq!(
        states(&fx).await,
        ["imported:in_server,in_server,in_server"]
    );
    let sent = sent_to_plex(&fx);
    assert!(!sent.iter().any(|c| c.contains("type=4")), "{sent:?}");
    for listing in ["type=2", "/metadata/700/allLeaves"] {
        assert_eq!(
            sent.iter().filter(|c| c.contains(listing)).count(),
            1,
            "{listing}: {sent:?}"
        );
    }
    fx.db.drop_db().await;
}

/// The section can change between listing the episodes and opening one.
#[tokio::test]
async fn a_moved_episode_waits_for_consistent_plex_records() {
    let Some((fx, _top, _worker, deps)) = with_plex("server_moved_episode").await else {
        return;
    };
    placed_pack(&fx, "SRVX8", &[1, 2, 3]).await;
    sections(&fx);
    let mut listed: Vec<Value> = placed_files(&fx)
        .await
        .iter()
        .map(|(n, _, path, bytes)| episode(&format!("70{n}"), *n, path, *bytes))
        .collect();
    series(&fx, &listed);
    for item in &mut listed {
        item["grandparentRatingKey"] = json!("880");
        let key = item["ratingKey"].as_str().unwrap();
        fx.recorded.answer_once(
            Method::Get,
            &format!("{PLEX}/library/metadata/{key}?"),
            200,
            &container(vec![item.clone()]),
            &[],
        );
    }
    started_ago(&fx, 20).await;
    import::pass(&deps).await.unwrap();
    assert_eq!(states(&fx).await, ["placed:placed,placed,placed"]);
    assert_eq!(
        count(&fx, "SELECT count(*) FROM native_imports WHERE state = 'placed' AND wait_class = 'plex_unavailable'").await,
        1
    );
    fx.db.drop_db().await;
}

/// Whichever file is missing from the show, the section must replace the
/// listing for the entire pack before any episode is confirmed.
#[tokio::test]
async fn mixed_pack_uses_one_listing_in_both_file_orders() {
    for (name, moved, missing) in [("pack_late", 0, 1), ("pack_early", 1, 0)] {
        let Some((fx, _top, _worker, deps)) = with_plex(name).await else {
            return;
        };
        placed_pack(&fx, "SRVX7", &[1, 2, 3]).await;
        sections(&fx);
        let mut section: Vec<_> = placed_files(&fx)
            .await
            .iter()
            .map(|(n, _, path, bytes)| episode(&format!("70{n}"), *n, path, *bytes))
            .collect();
        let mut show = section.clone();
        let absent = show.remove(missing);
        series(&fx, &show);
        let key = absent["ratingKey"].as_str().unwrap();
        fx.recorded.answer(
            Method::Get,
            &format!("{PLEX}/library/metadata/{key}?"),
            200,
            &container(vec![absent.clone()]),
        );
        let old_key = section[moved]["ratingKey"].as_str().unwrap().to_string();
        section[moved]["grandparentRatingKey"] = json!("880");
        fx.recorded.answer(
            Method::Get,
            &format!("{PLEX}/library/sections/2/all?includeGuids=1&type=4"),
            200,
            &container(section),
        );
        started_ago(&fx, 20).await;
        import::pass(&deps).await.unwrap();
        assert_eq!(
            count(&fx, "SELECT count(*) FROM native_imports WHERE state = 'placed' AND wait_class = 'plex_other_title'").await,
            1, "{name}"
        );
        assert_eq!(
            count(
                &fx,
                "SELECT count(*) FROM native_import_files WHERE state = 'in_server'"
            )
            .await,
            2
        );
        let sent = sent_to_plex(&fx);
        assert!(
            !sent
                .iter()
                .any(|c| c.contains(&format!("/metadata/{old_key}?"))),
            "{sent:?}"
        );
        for listing in ["/metadata/700/allLeaves", "type=4"] {
            assert_eq!(
                sent.iter().filter(|c| c.contains(listing)).count(),
                1,
                "{sent:?}"
            );
        }
        fx.db.drop_db().await;
    }
}

/// A show listing alone cannot distinguish a missing file from a file
/// indexed under a different title. Look outside the show only once.
#[tokio::test]
async fn a_missing_part_still_finds_a_file_under_another_show() {
    let Some((fx, _top, _worker, deps)) = with_plex("server_other_show").await else {
        return;
    };
    placed_pack(&fx, "SRVX9", &[1, 2, 3]).await;
    sections(&fx);
    series(&fx, &[]);
    let files = placed_files(&fx).await;
    let (n, _, path, bytes) = &files[0];
    let mut other = episode("890", *n, path, *bytes);
    other["grandparentRatingKey"] = json!("880");
    fx.recorded.answer(
        Method::Get,
        &format!("{PLEX}/library/sections/2/all?includeGuids=1&type=4"),
        200,
        &container(vec![other]),
    );
    started_ago(&fx, 20).await;
    import::pass(&deps).await.unwrap();
    let sent = sent_to_plex(&fx);
    for listing in ["/metadata/700/allLeaves", "type=4"] {
        assert_eq!(
            sent.iter().filter(|c| c.contains(listing)).count(),
            1,
            "{sent:?}"
        );
    }
    assert_eq!(
        count(&fx, "SELECT count(*) FROM native_imports WHERE state = 'placed' AND wait_class = 'plex_other_title'").await,
        1
    );
    fx.db.drop_db().await;
}

#[tokio::test]
async fn the_placement_grant_agrees_with_its_act() {
    let Some((fx, _top, _worker, _deps)) = with_plex("server_grant").await else {
        return;
    };
    let grantable = singularr::api::gates::grantable(&fx.st);
    let areas: Vec<_> = grantable
        .iter()
        .filter(|a| {
            a.integrations
                .iter()
                .any(|i| i.id == "placement" && i.actions.iter().any(|act| act.id == "place"))
        })
        .map(|a| a.area)
        .collect();
    assert_eq!(
        areas,
        vec![singularr::acquire::acts::area_of_act("placement", "place")]
    );
    fx.db.drop_db().await;
}

/// Review 1, finding 5: the placed file's part counts only when Plex says it exists and is
/// accessible; one Plex cannot open waits with its words, and one without the flags decides
/// nothing.
#[tokio::test]
async fn a_part_plex_cannot_open_waits_and_one_without_its_flags_decides_nothing() {
    let Some((fx, _top, _worker, deps)) = with_plex("server_unopened").await else {
        return;
    };
    placed_movie(&fx, "SRVN1").await;
    let (_, path, bytes) = placed_file(&fx).await;
    sections(&fx);
    let with = |flags: Value| {
        let mut item = movie("501", 4242, None, &path, bytes);
        let part = &mut item["Media"][0]["Part"][0];
        part.as_object_mut().unwrap().remove("exists");
        part.as_object_mut().unwrap().remove("accessible");
        part.as_object_mut()
            .unwrap()
            .extend(flags.as_object().unwrap().clone());
        item
    };
    for (flags, words) in [
        (
            json!({"exists": 0, "accessible": 1}),
            "Plex cannot open the file",
        ),
        (
            json!({"exists": 1, "accessible": 0}),
            "Plex cannot open the file",
        ),
        (json!({"exists": 1}), "Plex unavailable"),
        (json!({}), "Plex unavailable"),
    ] {
        films(&fx, vec![with(flags.clone())]);
        started_ago(&fx, 20).await;
        import::pass(&deps).await.unwrap();
        assert_eq!(states(&fx).await, ["placed:placed"], "{flags}");
        assert_eq!(wait(&fx).await.0.as_deref(), Some(words), "{flags}");
    }
    films(&fx, vec![with(json!({"exists": true, "accessible": true}))]);
    look_now(&fx).await;
    import::pass(&deps).await.unwrap();
    assert_eq!(states(&fx).await, ["imported:in_server"]);
    fx.db.drop_db().await;
}

/// The pack's placed files spread over `n` season folders of the destination, in turn: the
/// folders, as the workspace (and Plex, the Plex folder being the destination's path) sees them.
async fn spread_over(fx: &Fx, n: usize) -> Vec<String> {
    let files: Vec<(i32, String)> = sqlx::query_as(
        "SELECT ordinal, destination FROM native_import_files WHERE state = 'placed' ORDER BY ordinal",
    )
    .fetch_all(fx.pool())
    .await
    .unwrap();
    let mut folders = std::collections::BTreeSet::new();
    for (i, (ordinal, destination)) in files.iter().enumerate() {
        let moved = destination.replace("/Season 01/", &format!("/Season 0{}/", 1 + i % n));
        folders.insert(moved.rsplit_once('/').unwrap().0.to_string());
        sqlx::query("UPDATE native_import_files SET destination = $2 WHERE ordinal = $1")
            .bind(ordinal)
            .bind(moved)
            .execute(fx.pool())
            .await
            .unwrap();
    }
    folders.into_iter().collect()
}

/// Write access to Plex, its sections, the refresh of section 2, and a show with no episode.
async fn scans_of_the_series(fx: &Fx) {
    scan_on(fx).await;
    sections(fx);
    fx.recorded.answer(
        Method::Get,
        &format!("{PLEX}/library/sections/2/refresh"),
        200,
        "",
    );
    series(fx, &[]);
    // Plex has not filed these parts under another title either.
    fx.recorded.answer(
        Method::Get,
        &format!("{PLEX}/library/sections/2/all?includeGuids=1&type=4"),
        200,
        &container(Vec::new()),
    );
}

/// Each scan still pending sent, as the outbox's job would; the acts after.
async fn send_pending(fx: &Fx) -> Vec<(i64, String, Value)> {
    for (id, state, _) in scans(fx).await {
        if state == "pending" {
            fx.st.outbox().send(id).await.unwrap();
        }
    }
    scans(fx).await
}

/// The scan acts of an import over `n` folders, after each of the schedule's three rounds.
async fn rounds_over(name: &str, n: usize) -> Option<Vec<usize>> {
    let (fx, _top, _worker, deps) = with_plex(name).await?;
    placed_pack(&fx, "SRVR2", &[1, 2, 3]).await;
    spread_over(&fx, n).await;
    scans_of_the_series(&fx).await;
    let mut made = Vec::new();
    for ago in [0, 600, 3600] {
        started_ago(&fx, ago).await;
        import::pass(&deps).await.unwrap();
        made.push(send_pending(&fx).await.len());
    }
    assert!(
        scans(&fx)
            .await
            .iter()
            .all(|(_, state, _)| state == "confirmed"),
        "{:?}",
        scans(&fx).await
    );
    fx.db.drop_db().await;
    Some(made)
}

/// Review 1, note 7: "three at most" counts rounds, so an import over two folders gets each of
/// the three rounds.
#[tokio::test]
async fn an_import_over_two_folders_gets_every_round_of_scans() {
    if let Some(made) = rounds_over("server_rounds_two", 2).await {
        assert_eq!(made, [2, 4, 6]);
    }
}

/// The same over three folders.
#[tokio::test]
async fn an_import_over_three_folders_gets_every_round_of_scans() {
    if let Some(made) = rounds_over("server_rounds_three", 3).await {
        assert_eq!(made, [3, 6, 9]);
    }
}

/// An import's scans, in the order asked: the folder of each. Each holds a key of its own.
async fn asked(fx: &Fx, id: i64) -> Vec<String> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT idempotency_key, request->>'folder' FROM acts
          WHERE idempotency_key LIKE $1 ORDER BY id",
    )
    .bind(format!("import:{id}:scan:%"))
    .fetch_all(fx.pool())
    .await
    .unwrap();
    let keys: std::collections::BTreeSet<&String> = rows.iter().map(|(k, _)| k).collect();
    assert_eq!(keys.len(), rows.len(), "a key for each scan: {rows:?}");
    rows.into_iter().map(|(_, folder)| folder).collect()
}

/// Review 2, finding 1: a round written in part leaves an attempt unused, so the next keys follow
/// the highest attempt used, not the count of the scans. An import over two folders whose first
/// folder another act holds at the first round: the second folder is scanned; at the later rounds
/// the first is scanned too, each scan under a key of its own; Scan again then sends both.
#[tokio::test]
async fn a_folder_held_at_the_first_round_is_scanned_at_the_later_rounds_under_its_own_key() {
    let Some((fx, _top, _worker, deps)) = with_plex("server_held_round").await else {
        return;
    };
    placed_pack(&fx, "SRVK1", &[1, 2, 3]).await;
    let folders = spread_over(&fx, 2).await;
    let (first, second) = (folders[0].as_str(), folders[1].as_str());
    scans_of_the_series(&fx).await;
    let id = count(&fx, "SELECT max(id) FROM native_imports").await;
    // Another import's scan of the first folder, open when the first round is asked.
    let mut tx = fx.st.journal.begin(fx.pool()).await.unwrap();
    let held = fx
        .st
        .outbox()
        .enqueue(
            &mut tx,
            singularr::core::outbox::NewAct {
                integration: "plex".to_string(),
                kind: "plex".to_string(),
                action: "scan".to_string(),
                key: "import:999999:scan:1".to_string(),
                ask: None,
                open_key: Some(format!("scan:plex:2:{first}")),
                request: json!({"import": 999999, "section": "2", "folder": first}),
                subject: None,
                actor: "imports".to_string(),
                caused_by: None,
            },
        )
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert!(matches!(held, singularr::core::outbox::Enqueued::New(_)));
    started_ago(&fx, 0).await;
    import::pass(&deps).await.unwrap();
    assert_eq!(asked(&fx, id).await, [second]);
    // The other import's scan is sent and settles; the later rounds scan both folders.
    send_pending(&fx).await;
    started_ago(&fx, 600).await;
    import::pass(&deps).await.unwrap();
    assert_eq!(asked(&fx, id).await, [second, first, second]);
    send_pending(&fx).await;
    started_ago(&fx, 3600).await;
    import::pass(&deps).await.unwrap();
    assert_eq!(asked(&fx, id).await, [second, first, second, first, second]);
    send_pending(&fx).await;
    // Past the schedule: Not in Plex, and Scan again asks and sends a scan of each folder.
    started_ago(&fx, 3 * 3600).await;
    import::pass(&deps).await.unwrap();
    assert_eq!(wait(&fx).await.0.as_deref(), Some("Not in Plex"));
    let (status, _, view) = call(
        &routes::router(fx.st.clone()),
        "POST",
        &format!("/api/v1/imports/{id}/scan"),
        OWNER,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{view}");
    assert_eq!(
        asked(&fx, id).await,
        [second, first, second, first, second, first, second]
    );
    let acts = send_pending(&fx).await;
    assert!(
        acts.iter().all(|(_, state, _)| state == "confirmed"),
        "{acts:?}"
    );
    let refreshes = sent_to_plex(&fx)
        .into_iter()
        .filter(|c| c.contains("/library/sections/2/refresh?path="))
        .count();
    // The other import's scan, then this import's seven.
    assert_eq!(refreshes, 8, "{:?}", sent_to_plex(&fx));
    fx.db.drop_db().await;
}

/// Keep the requested cut from grab to fulfillment, with a different
/// edition already in the library and a later revision of its settings.
#[tokio::test]
async fn the_grabbed_edition_reaches_plex_before_the_request_is_fulfilled() {
    let Some((fx, _top, _worker, deps)) = with_plex("server_requested_cut").await else {
        return;
    };
    switch_on(&fx).await;
    library(&fx, "films", "movie", "Films", "1").await;
    let held = fx
        .movies
        .join("Films/Fixture Film (1999) {tmdb-4242}/Fixture Film (1999) [WEBDL-720p]-OLD.mkv");
    video(&held);
    let release = "Fixture.Film.1999.Extended.1080p.WEB-DL.DDP5.1.H.264-GRP";
    video(&fx.downloads.join(release).join(format!("{release}.mkv")));
    let mut g = film("films", "SRVE3");
    g.edition = Some("Extended");
    g.release = release;
    grab(&fx, &g, "confirmed", true).await;
    request(&fx, g.hash, "films", "movie", 4242, None).await;
    download(&fx, g.hash, &fx.content(release), 1.0).await;
    sqlx::query("UPDATE defined_libraries SET revision = revision + 1 WHERE id = 'films'")
        .execute(fx.pool())
        .await
        .unwrap();
    settle(&fx.deps).await;
    let (row, files) = super::native_import::only(fx.pool()).await;
    assert_eq!(row.library_revision, 1);
    assert_eq!(row.intent_id, Some(INTENT));
    assert_eq!(row.edition.as_deref(), Some("Extended"));
    let file = files.iter().find(|f| f.kind == "video").unwrap();
    assert_eq!(file.decided().unwrap().outcome, "edition_not_held");
    let destination = file.destination.as_deref().unwrap();
    assert!(destination.contains("{edition-Extended}"), "{destination}");
    deliver(&fx).await;
    settle(&fx.deps).await;
    assert_eq!(states(&fx).await, ["placed:placed"]);
    assert!(held.exists());
    let (_, path, bytes) = placed_file(&fx).await;
    assert_eq!(path, destination);
    // A sync sees the original movie in this exact Plex section.
    // The existing copy must not fulfill the request for a different cut.
    sqlx::raw_sql(
        "INSERT INTO engine_state (engine, kind) VALUES ('plex', 'plex') ON CONFLICT DO NOTHING;
         INSERT INTO libraries (id, name, kind, integration, section_key, machine_id)
         VALUES ('plex-1', 'Films', 'movie', 'plex', '1', 'm1');
         INSERT INTO titles (ext_key, kind, tmdb_id, title, sort_title, year)
         SELECT 'movie:4242', 'movie', 4242, 'Fixture Film', 'fixture film', 1999
         WHERE NOT EXISTS (SELECT FROM titles WHERE kind = 'movie' AND tmdb_id = 4242);
         INSERT INTO copies (title_id, library_id, engine, engine_title_id, engine_file_id,
                             episode_numbers, relative_path, release_name, name_source, size_bytes, parsed, held)
         SELECT id, 'plex-1', 'plex', id, 902, '{}', 'Fixture Film (1999) [WEBDL-720p]-OLD.mkv',
                'Fixture.Film.1999.720p.WEB-DL-OLD', 'scene', 4294967296, '{}', '{}'
         FROM titles WHERE kind = 'movie' AND tmdb_id = 4242;",
    )
    .execute(fx.pool())
    .await
    .unwrap();
    assert_eq!(count(&fx, "SELECT count(*) FROM copies c JOIN defined_plex_sections p ON p.library = c.library_id AND p.source = c.engine WHERE p.id = 'films'").await, 1);
    assert_eq!(request_state(&fx).await, "importing");
    sections(&fx);
    films(&fx, vec![movie("501", 4242, None, &path, bytes)]);
    started_ago(&fx, 20).await;
    import::pass(&deps).await.unwrap();
    assert_eq!(states(&fx).await, ["placed:placed"]);
    assert_eq!(request_state(&fx).await, "importing");
    assert_eq!(
        count(&fx, "SELECT count(*) FROM native_fulfillments").await,
        0
    );

    films(
        &fx,
        vec![movie("501", 4242, Some("Extended"), &path, bytes)],
    );
    started_ago(&fx, 30).await;
    import::pass(&deps).await.unwrap();
    assert_eq!(states(&fx).await, ["imported:in_server"]);
    assert_eq!(request_state(&fx).await, "available");
    assert_eq!(kinds_after(fx.pool(), "request_fulfilled").await, 1);
    fx.db.drop_db().await;
}

/// Review 1, note 8: the edition compared with Plex's is the cut's label as the file name carries
/// it: a `:` in the label is a `-` in the name.
#[tokio::test]
async fn the_edition_is_compared_as_the_name_carries_the_label() {
    let Some((fx, _top, _worker, deps)) = with_plex("server_edition_name").await else {
        return;
    };
    placed_movie(&fx, "SRVE2").await;
    sqlx::query(
        "UPDATE native_import_files SET cut = 'directors', cut_label = 'Director''s Cut: Final'",
    )
    .execute(fx.pool())
    .await
    .unwrap();
    let (_, path, bytes) = placed_file(&fx).await;
    sections(&fx);
    films(
        &fx,
        vec![movie(
            "501",
            4242,
            Some("Director's Cut - Final"),
            &path,
            bytes,
        )],
    );
    started_ago(&fx, 20).await;
    import::pass(&deps).await.unwrap();
    assert_eq!(
        states(&fx).await,
        ["imported:in_server"],
        "{:?}",
        wait(&fx).await
    );
    fx.db.drop_db().await;
}

/// D-2026-12-14-10 (5): a destination whose Plex folder is another path is scanned at the folder
/// below it, as Plex sees it.
#[tokio::test]
async fn a_destination_with_a_plex_folder_elsewhere_is_scanned_at_the_mapped_folder() {
    let Some((fx, _top, _worker, deps)) = with_plex("server_mapped").await else {
        return;
    };
    placed_movie_at(&fx, "SRVM2", PlexFolder::At("/plexdata/films")).await;
    scan_on(&fx).await;
    fx.recorded.answer(
        Method::Get,
        &format!("{PLEX}/library/sections"),
        200,
        &json!({"MediaContainer": {"size": 1, "Directory": [
            {"key": "1", "type": "movie", "title": "Films", "Location": [{"path": "/plexdata/films"}]}]}})
        .to_string(),
    );
    fx.recorded.answer(
        Method::Get,
        &format!("{PLEX}/library/sections/1/refresh"),
        200,
        "",
    );
    films(&fx, Vec::new());
    let (_, path, _) = placed_file(&fx).await;
    let below = path
        .strip_prefix(&fx.movies.join("Films").display().to_string())
        .unwrap()
        .rsplit_once('/')
        .unwrap()
        .0
        .to_string();
    started_ago(&fx, 0).await;
    import::pass(&deps).await.unwrap();
    let acts = scans(&fx).await;
    assert_eq!(acts.len(), 1, "{acts:?}");
    assert_eq!(acts[0].2, json!(format!("/plexdata/films{below}")));
    fx.st.outbox().send(acts[0].0).await.unwrap();
    assert_eq!(scans(&fx).await[0].1, "confirmed");
    let refreshes: Vec<String> = sent_to_plex(&fx)
        .into_iter()
        .filter(|c| c.contains("/refresh"))
        .collect();
    assert_eq!(refreshes.len(), 1, "{refreshes:?}");
    assert!(
        refreshes[0].contains("/library/sections/1/refresh?path=%2Fplexdata%2Ffilms%2F"),
        "{refreshes:?}"
    );
    fx.db.drop_db().await;
}

/// D-2026-12-14-10 (5): while a destination names no Plex folder, Plex is asked to scan the
/// whole section: its refresh with no query.
#[tokio::test]
async fn a_destination_without_a_plex_folder_has_the_whole_section_scanned() {
    let Some((fx, _top, _worker, deps)) = with_plex("server_whole").await else {
        return;
    };
    placed_movie_at(&fx, "SRVW1", PlexFolder::Unnamed).await;
    let app = routes::router(fx.st.clone());
    let (status, _, page) = call(&app, "GET", "/api/v1/libraries", OWNER, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        page["libraries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|l| { l["ownerDefined"] == true && l["wholeSectionScan"] == true })
    );
    scan_on(&fx).await;
    sections(&fx);
    films(&fx, Vec::new());
    started_ago(&fx, 0).await;
    import::pass(&deps).await.unwrap();
    let acts = scans(&fx).await;
    assert_eq!(acts.len(), 1, "{acts:?}");
    assert_eq!(acts[0].2, Value::Null);
    fx.st.outbox().send(acts[0].0).await.unwrap();
    assert_eq!(scans(&fx).await[0].1, "confirmed");
    let refreshes: Vec<String> = sent_to_plex(&fx)
        .into_iter()
        .filter(|c| c.contains("/refresh"))
        .collect();
    assert_eq!(
        refreshes,
        [format!("GET {PLEX}/library/sections/1/refresh")]
    );
    fx.db.drop_db().await;
}

/// D-2026-12-14-10 (5): a destination's Plex folder lies in a folder of the linked section, as
/// the server pass read them: one outside is refused at save, one inside is kept. Review 2: a
/// destination is its folder, root and relative, whatever its Plex folder: the same folder twice
/// is refused, and one whose Plex folder alone changed is not probed again. Note 8: at update an
/// unchanged destination under the same section is not read again, a changed one is, all are
/// when the section changed, and a Plex folder with the section unlinked is refused.
#[tokio::test]
async fn a_plex_folder_outside_the_section_s_folders_is_refused_at_save() {
    let Some((fx, _top, _worker, _deps)) = with_plex("server_plex_folder_save").await else {
        return;
    };
    sqlx::raw_sql(
        "INSERT INTO engine_state (engine, kind) VALUES ('plex', 'plex') ON CONFLICT DO NOTHING;
         INSERT INTO libraries (id, name, kind, integration, section_key, machine_id, locations)
         VALUES ('plex-1', 'Films', 'movie', 'plex', '1', 'm1', '{/plexdata/films}'),
                ('plex-3', 'Other films', 'movie', 'plex', '3', 'm1', '{/plexdata/other}');",
    )
    .execute(fx.pool())
    .await
    .unwrap();
    let app = routes::router(fx.st.clone());
    let root = fx.movies.display().to_string();
    let destination = |root: &str, relative: &str, plex_folder: Option<&str>| {
        let mut x = json!({"root": root, "relative": relative});
        if let Some(folder) = plex_folder {
            x["plexFolder"] = json!(folder);
        }
        x
    };
    let section =
        |key: &str| json!({"source": "plex", "machine": "m1", "section": key, "kind": "movie"});
    let definition = |name: &str, destinations: Vec<Value>, source: Option<Value>| {
        let mut d = json!({"kind": "movie",
            "choices": {"displayName": name, "mode": "native", "manager": null,
                        "profile": "movies-hd", "visible": true},
            "destinations": destinations});
        if let Some(source) = source {
            d["plexSource"] = source;
        }
        d
    };
    let films = |plex_folder: Option<&str>| {
        definition(
            "Native films",
            vec![destination(&root, "Films", plex_folder)],
            Some(section("1")),
        )
    };
    let create = |key: &'static str, body: Value| {
        let app = app.clone();
        async move {
            let headers: Vec<(&str, &str)> = OWNER
                .iter()
                .copied()
                .chain([("idempotency-key", key)])
                .collect();
            call(
                &app,
                "POST",
                "/api/v1/libraries",
                &headers,
                Some(&body.to_string()),
            )
            .await
        }
    };
    let (status, _, problem) = create("plex-folder-1", films(Some("/elsewhere/films"))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{problem}");
    assert!(
        problem.to_string().contains("media server section"),
        "{problem}"
    );
    // The same folder twice, with two Plex folders, or with one and none.
    for (key, second) in [
        ("plex-folder-3", Some("/plexdata/films/a")),
        ("plex-folder-4", None),
    ] {
        let twice = definition(
            "Native films",
            vec![
                destination(&root, "Films", Some("/plexdata/films")),
                destination(&root, "Films", second),
            ],
            Some(section("1")),
        );
        let (status, _, problem) = create(key, twice).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{second:?}: {problem}");
        assert!(
            problem.to_string().contains("distinct destination folders"),
            "{second:?}: {problem}"
        );
    }
    // A folder is kept for a quality profile that exists.
    let mut kept = destination(&root, "Films", None);
    kept["profile"] = json!("no-such-profile");
    let (status, _, problem) =
        create("native-films-kept", definition("Films", vec![kept], None)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{problem}");
    assert!(
        problem
            .to_string()
            .contains("quality profile for each folder"),
        "{problem}"
    );
    let (status, _, created) = create("plex-folder-2", films(Some("/plexdata/films/"))).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let stored: Value = sqlx::query_scalar(
        "SELECT definition->'destinations'->0->'plexFolder' FROM defined_libraries",
    )
    .fetch_one(fx.pool())
    .await
    .unwrap();
    assert_eq!(stored, json!("/plexdata/films"));
    // Updates, each at the library's revision.
    let id = created["id"].as_str().unwrap().to_string();
    let revision_sql = format!("SELECT revision FROM defined_libraries WHERE id = '{id}'");
    let update = |revision: i64, definition: Value, unlink: bool| {
        let app = app.clone();
        let at = format!("/api/v1/libraries/{id}");
        let mut body = json!({"revision": revision, "definition": definition});
        if unlink {
            body["unlinkPlexSource"] = json!(true);
        }
        async move { call(&app, "PATCH", &at, OWNER, Some(&body.to_string())).await }
    };
    // Plex's section moved: an unchanged destination is not read again, a changed one is.
    sqlx::query("UPDATE libraries SET locations = '{/plexdata/moved}' WHERE id = 'plex-1'")
        .execute(fx.pool())
        .await
        .unwrap();
    let renamed = definition(
        "Native films renamed",
        vec![destination(&root, "Films", Some("/plexdata/films"))],
        Some(section("1")),
    );
    let (status, _, out) = update(count(&fx, &revision_sql).await, renamed, false).await;
    assert_eq!(status, StatusCode::OK, "unchanged destination: {out}");
    let (status, _, problem) = update(
        count(&fx, &revision_sql).await,
        films(Some("/plexdata/films/sub")),
        false,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "changed destination: {problem}"
    );
    assert!(
        problem.to_string().contains("media server section"),
        "{problem}"
    );
    // Another section: every destination is read against its folders.
    let other = definition(
        "Native films",
        vec![destination(&root, "Films", Some("/plexdata/films"))],
        Some(section("3")),
    );
    let (status, _, problem) = update(count(&fx, &revision_sql).await, other, false).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "changed section: {problem}"
    );
    assert!(
        problem.to_string().contains("media server section"),
        "{problem}"
    );
    // Unlinked, a destination may not name a Plex folder.
    let (status, _, problem) = update(
        count(&fx, &revision_sql).await,
        definition(
            "Native films",
            vec![destination(&root, "Films", Some("/plexdata/films"))],
            None,
        ),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "unlinked: {problem}");
    assert!(
        problem
            .to_string()
            .contains("Choose a media server section"),
        "{problem}"
    );
    // A destination outside today's mount, saved before the mount changed: setting its Plex
    // folder does not probe it again; choosing another folder there does.
    sqlx::query("UPDATE libraries SET locations = '{/plexdata/films}' WHERE id = 'plex-1'")
        .execute(fx.pool())
        .await
        .unwrap();
    sqlx::query(
        "UPDATE defined_libraries SET revision = revision + 1,
                definition = jsonb_set(definition, '{destinations}', $2)
          WHERE id = $1",
    )
    .bind(&id)
    .bind(json!([{"root": "/old/movies", "relative": "Films"}]))
    .execute(fx.pool())
    .await
    .unwrap();
    let outside = |relative: &str| {
        definition(
            "Native films",
            vec![destination(
                "/old/movies",
                relative,
                Some("/plexdata/films"),
            )],
            Some(section("1")),
        )
    };
    let (status, _, out) = update(count(&fx, &revision_sql).await, outside("Films"), false).await;
    assert_eq!(status, StatusCode::OK, "Plex folder alone: {out}");
    assert_eq!(
        out["definition"]["destinations"][0]["plexFolder"],
        json!("/plexdata/films"),
        "{out}"
    );
    let (status, _, problem) =
        update(count(&fx, &revision_sql).await, outside("Elsewhere"), false).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "another folder: {problem}");
    assert!(problem.to_string().contains("unavailable"), "{problem}");
    fx.db.drop_db().await;
}

#[tokio::test]
async fn replacement_waits_for_the_new_file_before_fulfilling_the_request() {
    use super::native_place::{allow_replacement, upgrade_act, upgrade_request};
    let Some((fx, _top, _worker, deps)) = with_plex("server_upgrade").await else {
        return;
    };
    allow_replacement(&fx, true).await;
    library(&fx, "films", "movie", "Films", "1").await;
    let old = fx
        .movies
        .join("Films/Fixture Film (1999) {tmdb-4242}/Fixture Film (1999) [WEBDL-720p]-OLD.mkv");
    video(&old);
    let mut bytes = std::fs::read(&old).unwrap();
    bytes.extend_from_slice(&[0; 512]);
    std::fs::write(&old, &bytes).unwrap();
    video(&fx.downloads.join(FILM).join(format!("{FILM}.mkv")));
    grab(&fx, &film("films", "SERVUP1"), "confirmed", true).await;
    request(&fx, "SERVUP1", "films", "movie", 4242, None).await;
    download(&fx, "SERVUP1", &fx.content(FILM), 1.0).await;
    settle(&fx.deps).await;
    let review = upgrade_request(&fx, Value::Null, StatusCode::OK).await;
    upgrade_request(&fx, review, StatusCode::OK).await;
    let id = upgrade_act(&fx).await;
    deps.outbox.send(id).await.unwrap();
    deps.outbox.confirm(id, 1, 1).await.unwrap();
    settle(&fx.deps).await;
    assert_eq!(states(&fx).await, ["placed:placed"]);
    assert_eq!(request_state(&fx).await, "importing");
    let (_, path, size) = placed_file(&fx).await;
    sections(&fx);
    films(
        &fx,
        vec![movie(
            "501",
            4242,
            None,
            old.to_str().unwrap(),
            bytes.len() as i64,
        )],
    );
    started_ago(&fx, 20).await;
    import::pass(&deps).await.unwrap();
    assert_eq!(states(&fx).await, ["placed:placed"]);
    assert_eq!(request_state(&fx).await, "importing");
    films(&fx, vec![movie("502", 4242, None, &path, size)]);
    started_ago(&fx, 120).await;
    import::pass(&deps).await.unwrap();
    assert_eq!(states(&fx).await, ["imported:in_server"]);
    assert_eq!(request_state(&fx).await, "available");
    fx.db.drop_db().await;
}

async fn attempt(fx: &Fx) -> Value {
    let app = routes::router(fx.st.clone());
    let path = "/api/v1/activity/deliveries?intent=7";
    let (status, _, data) = call(&app, "GET", path, OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{data}");
    assert_eq!(data["total"], 1);
    let row = data["items"][0].clone();
    assert_eq!(row["intent"], INTENT);
    assert!(row["requestedAt"].is_string());
    assert!(row["decidedAt"].is_string());
    assert!(row["placedAt"].is_string());
    assert!(row["events"].as_array().is_some_and(|v| !v.is_empty()));
    let by_id = format!("/api/v1/activity/deliveries?import={}", row["importId"]);
    let (_, _, same) = call(&app, "GET", &by_id, OWNER, None).await;
    assert_eq!(same["items"][0], row);
    let scoped = format!("{path}&library={}", row["libraryId"].as_str().unwrap());
    let (_, _, selected) = call(&app, "GET", &scoped, OWNER, None).await;
    assert_eq!(selected["total"], 1);
    assert_eq!(selected["items"][0], row);
    let (_, _, other) = call(
        &app,
        "GET",
        &format!("{path}&library=other-library"),
        OWNER,
        None,
    )
    .await;
    assert_eq!(other["total"], 0);
    assert_eq!(other["items"], json!([]));
    row
}

#[tokio::test]
async fn delivery_keeps_the_attempt_when_a_job_disappears_or_is_reused() {
    let Some((fx, _top, _worker, _deps)) = with_plex("delivery_attempt").await else {
        return;
    };
    placed_movie(&fx, "SAME").await;
    let app = routes::router(fx.st.clone());
    let path = "/api/v1/activity/deliveries";
    let (key, _) = granted(&fx.st, "other", vec![Grant::whole(Area::All)]).await;
    let (status, _, data) = call(&app, "GET", path, &[("authorization", &key)], None).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{data}");
    assert!(!data.to_string().contains("SAME"));
    let (_, _, other) = call(
        &app,
        "GET",
        "/api/v1/activity/deliveries?intent=8",
        OWNER,
        None,
    )
    .await;
    assert_eq!(other["total"], 0);
    let before = attempt(&fx).await;
    assert_eq!(before["downloadId"], "SAME");
    assert!(before["availableAt"].is_null());
    assert_eq!(before["conflict"], false);
    let events = before["events"].clone();
    for change in [
        "UPDATE native_requests SET library_id='other'",
        "UPDATE native_requests SET library_id='films', approved_edition='Extended'",
    ] {
        sqlx::query(change).execute(fx.pool()).await.unwrap();
        let (_, _, page) = call(&app, "GET", path, OWNER, None).await;
        assert_eq!(page["items"][0]["conflict"], true);
        assert!(page["items"][0]["intent"].is_null());
        assert!(page["items"][0]["importId"].is_null());
        let (_, _, jobs) = call(&app, "GET", "/api/v1/activity/queue", OWNER, None).await;
        assert!(jobs["queue"][0]["import"].is_null());
    }
    sqlx::query("UPDATE native_requests SET approved_edition=NULL")
        .execute(fx.pool())
        .await
        .unwrap();
    let (_, _, jobs) = call(&app, "GET", "/api/v1/activity/queue", OWNER, None).await;
    assert_eq!(jobs["queue"][0]["deliveryAct"], before["act"]);
    sqlx::query("UPDATE downloads SET added_at=now(), status='failed', stuck=true")
        .execute(fx.pool())
        .await
        .unwrap();
    let after = attempt(&fx).await;
    assert_eq!(after["conflict"], true);
    assert!(after["clientState"].is_null());
    assert_eq!(after["importId"], before["importId"]);
    let (_, _, jobs) = call(&app, "GET", "/api/v1/activity/queue", OWNER, None).await;
    assert!(jobs["queue"][0]["deliveryAct"].is_null());
    assert!(jobs["queue"][0]["import"].is_null());
    sqlx::query("UPDATE downloads SET client='second-client', added_at=NULL")
        .execute(fx.pool())
        .await
        .unwrap();
    let absent = attempt(&fx).await;
    assert!(absent["reportedAt"].is_null());
    assert_eq!(absent["events"], events);
    assert_eq!(absent["placedAt"], before["placedAt"]);
    assert_eq!(absent["conflict"], false);
    sqlx::query("UPDATE native_imports SET library_id='other'")
        .execute(fx.pool())
        .await
        .unwrap();
    let (_, _, conflict) = call(&app, "GET", path, OWNER, None).await;
    let bad = &conflict["items"][0];
    assert_eq!(bad["conflict"], true);
    assert!(bad["importId"].is_null());
    assert!(bad["placedAt"].is_null());
    assert_eq!(bad["events"], json!([]));
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_manual_resolution_does_not_prove_acceptance_or_remove_a_duplicate_claim() {
    let Some((fx, _top, _worker, _deps)) = with_plex("delivery_duplicate").await else {
        return;
    };
    placed_movie(&fx, "JOB").await;
    let other = grab(&fx, &film("elsewhere", "MANUAL"), "confirmed", false).await;
    sqlx::query("UPDATE acts SET error_class='done_by_hand', settled_at=now() WHERE id=$1")
        .bind(other)
        .execute(fx.pool())
        .await
        .unwrap();
    let app = routes::router(fx.st.clone());
    let path = format!("/api/v1/activity/deliveries?act={other}");
    let (_, _, reply) = call(&app, "GET", &path, OWNER, None).await;
    let row = &reply["items"][0];
    assert_eq!(row["command"], "manual");
    assert!(row["acceptedAt"].is_null());
    assert!(row["settledAt"].is_string());
    assert!(row["listedAt"].is_null());

    // A second claim with the wrong library cannot disappear during approval checks.
    sqlx::query("UPDATE native_grabs SET download_id='JOB', intent_id=7 WHERE act_id=$1")
        .bind(other)
        .execute(fx.pool())
        .await
        .unwrap();
    for state in ["confirmed", "failed", "cancelled"] {
        sqlx::query("UPDATE acts SET state=$2 WHERE id=$1")
            .bind(other)
            .bind(state)
            .execute(fx.pool())
            .await
            .unwrap();
        let (_, _, history) = call(&app, "GET", "/api/v1/activity/deliveries", OWNER, None).await;
        assert_eq!(history["total"], 2);
        for row in history["items"].as_array().unwrap() {
            assert_eq!(row["conflict"], true);
        }
        let (_, _, jobs) = call(&app, "GET", "/api/v1/activity/queue", OWNER, None).await;
        assert_eq!(jobs["queue"].as_array().unwrap().len(), 1);
        assert!(jobs["queue"][0]["deliveryAct"].is_null());
        assert!(jobs["queue"][0]["import"].is_null());
    }
    // Both claims are durable even after the client drops the job.
    sqlx::query("UPDATE downloads SET absent_since=now()")
        .execute(fx.pool())
        .await
        .unwrap();
    let (_, _, history) = call(&app, "GET", "/api/v1/activity/deliveries", OWNER, None).await;
    assert_eq!(history["total"], 2);
    for row in history["items"].as_array().unwrap() {
        assert_eq!(row["conflict"], true);
        assert!(row["reportedAt"].is_null());
    }
    fx.db.drop_db().await;
}

#[tokio::test]
async fn delivery_cannot_retry_over_a_later_cancellation() {
    let Some((fx, _top, _worker, _deps)) = with_plex("delivery_revision").await else {
        return;
    };
    placed_movie(&fx, "REVISION").await;
    let app = routes::router(fx.st.clone());
    let id = count(&fx, "SELECT max(id) FROM native_imports").await;
    sqlx::query("UPDATE native_imports SET state='found'")
        .execute(fx.pool())
        .await
        .unwrap();
    let path = format!("/api/v1/imports/{id}");
    let (_, _, before) = call(&app, "GET", &path, OWNER, None).await;
    let revision = before["revision"].as_i64().unwrap();
    let (status, _, after) = call(
        &app,
        "POST",
        &format!("{path}/cancel?revision={revision}"),
        OWNER,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{after}");
    assert_eq!(after["state"], "cancelled");
    for action in ["retry", "cancel"] {
        let (status, _, _) = call(
            &app,
            "POST",
            &format!("{path}/{action}?revision={revision}"),
            OWNER,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
    }
    let (_, _, latest) = call(&app, "GET", &path, OWNER, None).await;
    assert_eq!(latest["state"], "cancelled");
    assert_eq!(latest["revision"], after["revision"]);
    fx.db.drop_db().await;
}
