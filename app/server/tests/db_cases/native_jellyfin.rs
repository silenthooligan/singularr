//! Libraries on Jellyfin and Emby (#688): the import of a placed file is read back from the server
//! its library is on, a folder is named to it only with write access, and the server pass reads
//! the files it holds, two versions of a movie as two files. The server answers from recorded
//! answers of a real one (`fixtures/jellyfin`) or from ones of their shape, through its adapter
//! and the real allowlist. Nothing here reaches a real service.
use super::native_import::{Fx, OWNER, deps_of, fixture_with, kinds_after};
use super::native_place::{Worker, socket_in, start};
use super::native_server::{
    PlexFolder, count, placed_episode_on, placed_file, placed_movie_on, request_state, scans,
    started_ago, states, wait,
};
use super::{
    EngineSet, Folder, Journal, Method, Recorded, StatusCode, call, deps_on, fixture, get_ok,
    routes,
};
use serde_json::{Value, json};
use singularr::core::config::Config;
use singularr::core::outbound::Outbound;
use singularr::engines::jellyfin::item_number;
use singularr::engines::service::allowlist;
use singularr::import::{self, ImportDeps};
use singularr::policy::ActivePolicy;
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::sync::Arc;

/// A server under test: its integration id, its address and the root of its API.
#[derive(Clone, Copy)]
struct Server {
    id: &'static str,
    name: &'static str,
    address: &'static str,
    api: &'static str,
    env: (&'static str, &'static str),
}

const JELLYFIN: Server = Server {
    id: "jellyfin",
    name: "Jellyfin",
    address: "http://10.0.0.40:8096",
    api: "http://10.0.0.40:8096",
    env: ("JELLYFIN_URL", "JELLYFIN_API_KEY"),
};
const EMBY: Server = Server {
    id: "emby",
    name: "Emby",
    address: "http://10.0.0.41:8096",
    api: "http://10.0.0.41:8096/emby",
    env: ("EMBY_URL", "EMBY_API_KEY"),
};
/// The libraries of the recorded server: its movies and its shows.
const FILMS: &str = "f137a2dd21bbc1b99aa5c0f6bf02a805";
const SERIES: &str = "a656b907eb3a73532e40e44b968d0225";
const FILM_ID: &str = "11111111111111111111111111111111";
const PART_ID: &str = "22222222222222222222222222222222";
const SHOW_ID: &str = "33333333333333333333333333333333";
const EPISODE_ID: &str = "44444444444444444444444444444444";

/// A fixture with the placement worker running and the server configured.
async fn with_server(name: &str, server: Server) -> Option<(Fx, Folder, Worker, ImportDeps)> {
    let top = Folder::new(&format!("{name}-worker"));
    let socket = socket_in(&top.0).display().to_string();
    let fx = fixture_with(
        name,
        &[
            ("SINGULARR_PLACEMENT_SOCKET", socket.as_str()),
            (server.env.0, server.address),
            (server.env.1, "0123456789abcdef0123456789abcdef"),
        ],
    )
    .await?;
    let worker = start(&top.0, &[&fx.movies, &fx.shows], &fx.downloads);
    let deps = deps_of(&fx.st).with_media(fx.st.engines.clone());
    Some((fx, top, worker, deps))
}

fn page(items: Vec<Value>) -> String {
    json!({"TotalRecordCount": items.len(), "Items": items, "StartIndex": 0}).to_string()
}

/// The server's libraries, each at its root as the workspace sees it, and its users.
fn libraries(fx: &Fx, on: Server) {
    let folders = json!([
        {"Name": "Films", "CollectionType": "movies", "ItemId": FILMS,
         "Locations": [fx.movies.join("Films").display().to_string()]},
        {"Name": "Series", "CollectionType": "tvshows", "ItemId": SERIES,
         "Locations": [fx.shows.join("Series").display().to_string()]}]);
    // Emby answers with a page of them.
    let answer = if on.id == "emby" {
        json!({"Items": folders, "TotalRecordCount": 2})
    } else {
        folders
    };
    fx.recorded.answer(
        Method::Get,
        &format!("{}/Library/VirtualFolders", on.api),
        200,
        &answer.to_string(),
    );
    fx.recorded
        .answer(Method::Get, &format!("{}/Users", on.api), 200, "[]");
}

/// A media source as the server lists it.
fn source(path: &str, bytes: i64) -> Value {
    json!({"Id": PART_ID, "Protocol": "File", "Type": "Default", "IsRemote": false, "Path": path,
        "Size": bytes, "Container": "mkv", "RunTimeTicks": 60_000_000_000_i64,
        "MediaStreams": [
            {"Type": "Video", "Codec": "h264", "Width": 1920, "Height": 1080, "IsDefault": true},
            {"Type": "Audio", "Codec": "eac3", "Channels": 6, "Language": "eng"}]})
}

/// The server lists these items of a kind in a library, each with its record.
fn listed(fx: &Fx, on: Server, library: &str, kind: &str, items: Vec<Value>) {
    for item in &items {
        let id = item["Id"].as_str().unwrap();
        fx.recorded.answer(
            Method::Get,
            &format!("{}/Items?Ids={id}&", on.api),
            200,
            &page(vec![item.clone()]),
        );
    }
    fx.recorded.answer(
        Method::Get,
        &format!(
            "{}/Items?ParentId={library}&IncludeItemTypes={kind}&",
            on.api
        ),
        200,
        &page(items),
    );
}

fn film(tmdb: i64, path: &str, bytes: i64) -> Value {
    json!({"Id": FILM_ID, "Type": "Movie", "Name": "Fixture Film", "ProductionYear": 1999,
        "ProviderIds": {"Tmdb": tmdb.to_string()}, "Path": path,
        "MediaSources": [source(path, bytes)]})
}

fn show(id: &str, tmdb: i64) -> Value {
    json!({"Id": id, "Type": "Series", "Name": "Fixture Show",
        "ProviderIds": {"Tmdb": tmdb.to_string()}})
}

fn episode(series: &str, number: i64, path: &str, bytes: i64) -> Value {
    json!({"Id": EPISODE_ID, "Type": "Episode", "Name": "An episode", "SeriesId": series,
        "ParentIndexNumber": 1, "IndexNumber": number, "LocationType": "FileSystem", "Path": path,
        "MediaSources": [source(path, bytes)]})
}

/// Every call to the server that is no read.
fn acted(recorded: &Recorded) -> Vec<(String, String)> {
    recorded
        .calls_sent()
        .into_iter()
        .filter(|c| c.method != Method::Get)
        .map(|c| (c.method.as_str().to_string(), c.url.clone()))
        .collect()
}

async fn scan_on(fx: &Fx, on: Server) {
    let (status, _, detail) = call(
        &routes::router(fx.st.clone()),
        "PATCH",
        &format!("/api/v1/integrations/{}", on.id),
        OWNER,
        Some(r#"{"actions": {"scan": "act"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{detail}");
}

/// A movie placed for a library on the server: it waits while the server lists nothing, says why
/// when another title has the file, and closes once the title with its TMDB id lists it. Its
/// request is Available once. With write access off the server was sent reads alone.
async fn a_movie_is_read_back(name: &str, on: Server) {
    let Some((fx, _top, _worker, deps)) = with_server(name, on).await else {
        return;
    };
    // The kind of the server, as its first sync writes it.
    sqlx::query("INSERT INTO engine_state (engine, kind) VALUES ($1, $1) ON CONFLICT DO NOTHING")
        .bind(on.id)
        .execute(fx.pool())
        .await
        .unwrap();
    placed_movie_on(&fx, "JLYM1", (on.id, FILMS), PlexFolder::Same).await;
    assert_eq!(request_state(&fx).await, "importing");
    let (_, path, bytes) = placed_file(&fx).await;
    libraries(&fx, on);
    listed(&fx, on, FILMS, "Movie", Vec::new());
    started_ago(&fx, 3 * 3600).await;
    import::pass(&deps).await.unwrap();
    assert_eq!(
        wait(&fx).await.0,
        Some(format!("Not in {}", on.name)),
        "{:?}",
        states(&fx).await
    );
    // The server stops answering: nothing is decided.
    fx.recorded.answer(
        Method::Get,
        &format!("{}/Items?ParentId={FILMS}&IncludeItemTypes=Movie&", on.api),
        500,
        "",
    );
    started_ago(&fx, 20).await;
    import::pass(&deps).await.unwrap();
    assert_eq!(wait(&fx).await.0, Some(format!("{} unavailable", on.name)));
    // The file under another title.
    listed(&fx, on, FILMS, "Movie", vec![film(9999, &path, bytes)]);
    started_ago(&fx, 20).await;
    import::pass(&deps).await.unwrap();
    assert_eq!(states(&fx).await, ["placed:placed"]);
    assert_eq!(
        wait(&fx).await.0,
        Some(format!("{} matched another title", on.name))
    );
    // Another file of the title is not the placed one.
    listed(&fx, on, FILMS, "Movie", vec![film(4242, &path, bytes + 1)]);
    started_ago(&fx, 20).await;
    import::pass(&deps).await.unwrap();
    assert_eq!(states(&fx).await, ["placed:placed"]);
    // Its own.
    listed(&fx, on, FILMS, "Movie", vec![film(4242, &path, bytes)]);
    started_ago(&fx, 20).await;
    import::pass(&deps).await.unwrap();
    assert_eq!(states(&fx).await, ["imported:in_server"]);
    let (item, part, why): (String, String, String) = sqlx::query_as(
        "SELECT f.plex_item, f.plex_part, i.closed_why FROM native_import_files f
           JOIN native_imports i ON i.id = f.import_id WHERE f.state = 'in_server'",
    )
    .fetch_one(fx.pool())
    .await
    .unwrap();
    assert_eq!(item, FILM_ID);
    assert_eq!(part, item_number(PART_ID).unwrap().to_string());
    assert_eq!(why, format!("In {}", on.name));
    assert_eq!(kinds_after(fx.pool(), "request_fulfilled").await, 1);
    assert_eq!(request_state(&fx).await, "available");
    let id = count(&fx, "SELECT max(id) FROM native_imports").await;
    let view = get_ok(
        &routes::router(fx.st.clone()),
        &format!("/api/v1/imports/{id}"),
    )
    .await;
    assert!(
        view["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["result"] == format!("In {}", on.name).as_str()),
        "{view}"
    );
    assert!(acted(&fx.recorded).is_empty(), "{:?}", acted(&fx.recorded));
    fx.db.drop_db().await;
}

#[tokio::test]
async fn a_placed_movie_is_read_back_from_jellyfin() {
    a_movie_is_read_back("jellyfin_movie", JELLYFIN).await;
}

#[tokio::test]
async fn a_placed_movie_is_read_back_from_emby() {
    a_movie_is_read_back("emby_movie", EMBY).await;
}

/// An episode is the one of the show with the TMDB id, by season and number.
#[tokio::test]
async fn a_placed_episode_is_read_back_from_jellyfin() {
    let Some((fx, _top, _worker, deps)) = with_server("jellyfin_episode", JELLYFIN).await else {
        return;
    };
    let on = JELLYFIN;
    placed_episode_on(&fx, "JLYE1", (on.id, SERIES)).await;
    let (_, path, bytes) = placed_file(&fx).await;
    libraries(&fx, on);
    listed(&fx, on, SERIES, "Series", vec![show(SHOW_ID, 4343)]);
    // The show lists the file as its third episode.
    for library in [SHOW_ID, SERIES] {
        listed(
            &fx,
            on,
            library,
            "Episode",
            vec![episode(SHOW_ID, 3, &path, bytes)],
        );
    }
    started_ago(&fx, 20).await;
    import::pass(&deps).await.unwrap();
    assert_eq!(states(&fx).await, ["placed:skipped,placed,skipped"]);
    assert_eq!(
        wait(&fx).await.0.as_deref(),
        Some("Jellyfin matched another title")
    );
    listed(
        &fx,
        on,
        SHOW_ID,
        "Episode",
        vec![episode(SHOW_ID, 2, &path, bytes)],
    );
    started_ago(&fx, 20).await;
    import::pass(&deps).await.unwrap();
    assert_eq!(states(&fx).await, ["imported:skipped,in_server,skipped"]);
    assert_eq!(
        count(
            &fx,
            "SELECT count(*) FROM native_fulfillments WHERE scope = 's1e2'"
        )
        .await,
        1
    );
    fx.db.drop_db().await;
}

/// The titles a library's folders hold, as a scan reads them first.
fn titles(fx: &Fx, on: Server, library: &str, paths: &[&str]) {
    let items = paths
        .iter()
        .map(|p| json!({"Id": SHOW_ID, "Type": "Movie", "Name": "Another Film", "Path": p}))
        .collect();
    fx.recorded.answer(
        Method::Get,
        &format!(
            "{}/Items?ParentId={library}&IncludeItemTypes=Movie,Series&",
            on.api
        ),
        200,
        &page(items),
    );
}

/// With write access the placed file's folder is named to the server, once, and nothing else is
/// written; without it no scan is ever asked. A library that never held a file is unknown to the
/// server by its folder: the scan of every library is asked for. A folder outside the library is
/// never sent.
#[tokio::test]
async fn a_folder_is_named_to_jellyfin_only_with_write_access_and_inside_its_library() {
    let Some((fx, _top, _worker, deps)) = with_server("jellyfin_scan", JELLYFIN).await else {
        return;
    };
    let on = JELLYFIN;
    placed_movie_on(&fx, "JLYS1", (on.id, FILMS), PlexFolder::Same).await;
    libraries(&fx, on);
    listed(&fx, on, FILMS, "Movie", Vec::new());
    fx.recorded.answer(
        Method::Post,
        &format!("{}/Library/Media/Updated", on.api),
        204,
        "",
    );
    fx.recorded.answer(
        Method::Post,
        &format!("{}/Library/Refresh", on.api),
        204,
        "",
    );
    let (_, path, _) = placed_file(&fx).await;
    let folder = path.rsplit_once('/').unwrap().0.to_string();
    let beside = fx.movies.join("Films/Another Film (2001)/Another.mkv");
    titles(&fx, on, FILMS, &[&beside.display().to_string()]);
    started_ago(&fx, 0).await;
    import::pass(&deps).await.unwrap();
    assert!(scans(&fx).await.is_empty());
    let app = routes::router(fx.st.clone());
    started_ago(&fx, 3 * 3600).await;
    import::pass(&deps).await.unwrap();
    let id = count(&fx, "SELECT max(id) FROM native_imports").await;
    let again = format!("/api/v1/imports/{id}/scan");
    let (status, _, problem) = call(&app, "POST", &again, OWNER, None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(
        problem
            .to_string()
            .contains("Needs write access to Jellyfin"),
        "{problem}"
    );
    scan_on(&fx, on).await;
    let (status, _, view) = call(&app, "POST", &again, OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    let asked = scans(&fx).await;
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(asked[0].2, json!(folder));
    fx.st.outbox().send(asked[0].0).await.unwrap();
    assert_eq!(scans(&fx).await[0].1, "confirmed");
    assert_eq!(
        acted(&fx.recorded),
        vec![(
            "POST".to_string(),
            format!("{}/Library/Media/Updated", on.api)
        )]
    );
    // Every title is gone, or lies in a folder beside the library's own.
    let app_scan = fx.st.engines.library_server("jellyfin").cloned().unwrap();
    for held in [vec![], vec!["/elsewhere/Films 2/Another.mkv"]] {
        titles(&fx, on, FILMS, &held);
        app_scan.scan(FILMS, Some(&folder)).await.unwrap();
        assert_eq!(
            acted(&fx.recorded).last().unwrap().1,
            format!("{}/Library/Refresh", on.api)
        );
    }
    assert_eq!(acted(&fx.recorded).len(), 3);
    // The server moves the library: the folder is no longer one of its own.
    fx.recorded.answer(
        Method::Get,
        &format!("{}/Library/VirtualFolders", on.api),
        200,
        &json!([{"Name": "Films", "CollectionType": "movies", "ItemId": FILMS,
                 "Locations": ["/elsewhere"]}])
        .to_string(),
    );
    started_ago(&fx, 3 * 3600).await;
    sqlx::query("UPDATE acts SET created_at = now() - interval '3 hours' WHERE action = 'scan'")
        .execute(fx.pool())
        .await
        .unwrap();
    import::pass(&deps).await.unwrap();
    let (status, _, _) = call(&app, "POST", &again, OWNER, None).await;
    assert!(matches!(status, StatusCode::OK | StatusCode::CONFLICT));
    let last = scans(&fx).await.pop().unwrap();
    assert_eq!(last.1, "pending", "{last:?}");
    fx.st.outbox().send(last.0).await.unwrap();
    assert_eq!(scans(&fx).await.pop().unwrap().1, "failed");
    assert_eq!(acted(&fx.recorded).len(), 3);
    fx.db.drop_db().await;
}

/// The recorded server as the engines of a configuration read it.
fn engines(recorded: &Arc<Recorded>) -> Arc<EngineSet> {
    let env = BTreeMap::from([
        ("DATABASE_URL", "postgres://x@127.0.0.1:1/x"),
        (JELLYFIN.env.0, JELLYFIN.address),
        (JELLYFIN.env.1, "0123456789abcdef0123456789abcdef"),
    ]);
    let config = Config::from(&env).unwrap();
    let out = Outbound::with_transport(allowlist(&config).unwrap(), recorded.clone());
    Arc::new(EngineSet::from_config(&config, &out))
}

async fn pass(pool: &PgPool, engines: &Arc<EngineSet>) -> Result<(), String> {
    let policy = Arc::new(ActivePolicy::builtin());
    let server = engines.media_server_of("jellyfin").cloned().unwrap();
    let deps = deps_on(pool, &Journal::new(), engines.clone(), &policy, "native");
    singularr::lifecycle::server::server_pass(&deps, &server)
        .await
        .map(|_| ())
}

type HeldFile = (i64, Option<i32>, Vec<i32>, Option<String>);

async fn held(pool: &PgPool, library: &str) -> Vec<HeldFile> {
    sqlx::query_as(
        "SELECT engine_file_id, season_number, episode_numbers, media_info->>'audioLanguages'
           FROM copies WHERE engine = 'jellyfin' AND library_id = $1 ORDER BY relative_path",
    )
    .bind(format!("jellyfin-{library}"))
    .fetch_all(pool)
    .await
    .unwrap()
}

/// The server pass over a library on Jellyfin: each media source is a file of its title, both
/// versions of a movie among them, each episode under its show, and what the files are proves the
/// titles available. A listing that fails or answers empty changes nothing.
#[tokio::test]
async fn the_files_jellyfin_holds_are_the_librarys() {
    let Some(fx) = super::native_monitoring::setup("jellyfin_files").await else {
        return;
    };
    let pool = &fx.t.pool;
    for (library, section, kind) in [("films", FILMS, "movie"), ("series", SERIES, "show")] {
        sqlx::query(
            "UPDATE defined_libraries SET definition = jsonb_set(definition, '{plexSource}', $2),
                    revision = revision + 1
             WHERE id = $1",
        )
        .bind(library)
        .bind(
            json!({"source": "jellyfin", "machine": "f0b3381645f04afb9a0e392e74b6a1b0",
                     "section": section, "kind": kind}),
        )
        .execute(pool)
        .await
        .unwrap();
    }
    sqlx::query("INSERT INTO engine_state (engine, kind) VALUES ('jellyfin', 'jellyfin')")
        .execute(pool)
        .await
        .unwrap();
    let at = |path: &str| format!("{}{path}", JELLYFIN.address);
    let of = |library: &str, kind: &str| {
        at(&format!(
            "/Items?ParentId={library}&IncludeItemTypes={kind}&"
        ))
    };
    let films = of(FILMS, "Movie");
    let music = "7e64e319657a9516ec78490da03edccb";
    for (path, file) in [
        (at("/System/Info"), "system_info"),
        (at("/Library/VirtualFolders"), "virtual_folders"),
        (at("/Users"), "users"),
        (films.clone(), "items_versions"),
        (of(SERIES, "Series"), "items_shows"),
        (of(SERIES, "Episode"), "items_episodes"),
        (of(music, "MusicArtist"), "items_artists"),
        (of(music, "MusicAlbum"), "items_albums"),
        (of(music, "Audio"), "items_tracks"),
    ] {
        fx.recorded.answer(
            Method::Get,
            &path,
            200,
            &fixture(&format!("jellyfin/{file}.json")),
        );
    }
    let server = engines(&fx.recorded);
    pass(pool, &server).await.unwrap();
    let movies = held(pool, FILMS).await;
    assert_eq!(
        movies.len(),
        3,
        "two versions and one more movie: {movies:?}"
    );
    let dracula = item_number("c002f0f88ee970cce7f138bbc925de64").unwrap();
    let versions: Vec<i64> = sqlx::query_scalar(
        "SELECT c.engine_file_id FROM copies c JOIN title_server ts
             ON ts.server = c.engine AND ts.item_number = c.engine_title_id
          WHERE c.engine_title_id = $1 ORDER BY c.relative_path",
    )
    .bind(dracula)
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(
        versions,
        vec![
            dracula,
            item_number("1300a998343212b2a55b5b7c09cf783d").unwrap()
        ],
        "the number of the key in the database is the adapter's"
    );
    // A language in words, as Plex writes it; an undetermined one is none.
    assert!(
        movies.iter().any(|m| m.3.as_deref() == Some("English")),
        "{movies:?}"
    );
    let episodes = held(pool, SERIES).await;
    assert_eq!(
        episodes
            .iter()
            .map(|e| (e.1, e.2.clone()))
            .collect::<Vec<_>>(),
        (1..=6).map(|n| (Some(1), vec![n])).collect::<Vec<_>>()
    );
    let proven = |table: &'static str| async move {
        sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
            .fetch_one(pool)
            .await
            .unwrap()
    };
    assert_eq!(proven("request_plex_parts").await, 9);
    assert_eq!(proven("request_inventory_checks").await, 2);
    // The episodes' listing answers with none, then fails: their files stay.
    let listing = of(SERIES, "Episode");
    let none = r#"{"Items": [], "TotalRecordCount": 0, "StartIndex": 0}"#;
    for (status, body) in [(200, none), (500, "")] {
        fx.recorded.answer(Method::Get, &listing, status, body);
        pass(pool, &server).await.unwrap();
        assert_eq!(held(pool, SERIES).await, episodes, "{status}");
        assert_eq!(proven("request_inventory_checks").await, 1, "{status}");
    }
    // The movies' listing fails: the pass fails, writes nothing and proves nothing any more.
    fx.recorded.answer(Method::Get, &films, 500, "");
    assert!(pass(pool, &server).await.is_err());
    assert_eq!(held(pool, FILMS).await, movies);
    assert_eq!(proven("request_inventory_checks").await, 0);
    fx.t.drop_db().await;
}
