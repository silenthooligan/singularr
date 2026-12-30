//! Libraries of every type: the upgrade of the old folder settings (migration 0067) and adding
//! each type with its folders under its kind's mount.
use super::*;
use serde_json::{Value, json};

const OWNER: &[(&str, &str)] = &[("x-auth-request-email", "owner@example.com")];

/// A database at the migrations before 0067, the seed written as the old settings left it, then
/// upgraded as a start upgrades it.
async fn upgraded(test: &str, seed: &str) -> Option<TestDb> {
    let t = TestDb::bare(test).await?;
    db::MIGRATOR.run_to(66, &t.pool).await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(seed.to_string()))
        .execute(&t.pool)
        .await
        .unwrap();
    db::migrate(&t.pool).await.expect("the upgrade applies");
    Some(t)
}

/// The owner libraries of a kind, as stored.
async fn owned(pool: &PgPool, kind: &str) -> Vec<(String, Value)> {
    sqlx::query_as(
        "SELECT id, definition FROM defined_libraries
         WHERE definition->>'kind' = $1 AND NOT archived ORDER BY id",
    )
    .bind(kind)
    .fetch_all(pool)
    .await
    .unwrap()
}

/// Music with covers scanned at the default folder, recordings with notes whose last scan failed
/// at a folder the environment set, and the media server's one music and one personal video
/// section: both folders become libraries linked to their sections, and every row, note, cover
/// path and scan is kept.
#[tokio::test]
async fn the_music_and_home_video_folders_become_libraries_with_their_notes_covers_and_scans() {
    let seed = r#"
        INSERT INTO engine_state (engine, kind) VALUES ('plex', 'plex');
        INSERT INTO libraries (id, name, kind, integration, section_key, machine_id, locations) VALUES
            ('plex-3', 'Music', 'music', 'plex', '3', 'machine-a', '{/data/music}'),
            ('plex-4', 'Family', 'homevideo', 'plex', '4', 'machine-a', '{/data/family}'),
            ('plex-1', 'Films', 'movie', 'plex', '1', 'machine-a', '{/data/films}');
        INSERT INTO music_artists (id, folder, name, sort_name, first_seen_at) VALUES
            (11, 'Artist One', 'Artist One', 'Artist One', '2026-01-02T03:04:05Z'),
            (12, 'The Band', 'The Band', 'Band, The', '2026-01-02T03:04:05Z');
        INSERT INTO music_albums (id, artist_id, folder, name, name_key, year, track_count,
                                  size_bytes, formats, cover_path, other_files, facts_hash,
                                  first_seen_at) VALUES
            (21, 11, 'First (1999)', 'First', 'first', 1999, 2, 500, '{flac}',
             'Artist One/First (1999)/cover.jpg', 0, 'h1', '2026-01-03T00:00:00Z'),
            (22, 11, 'Second (2001)', 'Second', 'second', 2001, 1, 100, '{mp3}', NULL, 1, 'h2',
             '2026-01-04T00:00:00Z'),
            (23, 12, 'Live (0000)', 'Live', 'live', NULL, 1, 50, '{mp3}',
             'The Band/Live (0000)/folder.png', 0, 'h3', '2026-01-05T00:00:00Z');
        INSERT INTO music_tracks (album_id, file_name, track_number, title, format, size_bytes)
        VALUES (21, '01 - One.flac', 1, 'One', 'flac', 300), (21, '02 - Two.flac', 2, 'Two', 'flac', 200),
               (22, '01 - Three.mp3', 1, 'Three', 'mp3', 100), (23, '01 - Four.mp3', 1, 'Four', 'mp3', 50);
        INSERT INTO music_scan (id, root, ok, last_scan_at, last_ok_at, took_ms, error, counts)
        VALUES (1, '/media/music', true, '2026-12-01T06:00:00Z', '2026-12-01T06:00:00Z', 840, NULL,
                '{"artists": 2, "albums": 3, "tracks": 4, "skipped": 0}');
        INSERT INTO home_movies (id, path, size_bytes, read_title, read_year_from, read_year_to,
                                 read_uncertain, read_chapters, annotation, annotated_at,
                                 missing_since, first_seen_at) VALUES
            (31, '1986 - lake.mp4', 120, 'Lake', 1986, 1986, false, '["Lake"]',
             '{"title": "At the lake", "people": ["Grandmother"], "notes": "Tape 4, side B"}',
             '2026-02-01T00:00:00Z', NULL, '2026-01-10T00:00:00Z'),
            (32, 'old/1990 - harbor.mp4', 80, 'Harbor', 1990, 1990, false, '["Harbor"]',
             '{"places": ["Harbor"]}', '2026-02-02T00:00:00Z', '2026-11-01T00:00:00Z',
             '2026-01-10T00:00:00Z'),
            (33, 'party.mp4', 60, 'Party', NULL, NULL, true, '["Party"]', '{}', NULL, NULL,
             '2026-01-11T00:00:00Z');
        INSERT INTO home_movie_scan (id, root, ok, last_scan_at, last_ok_at, took_ms, error, counts)
        VALUES (1, '/srv/home-videos/', false, '2026-12-02T06:00:00Z', '2026-11-30T06:00:00Z', 12,
                'the folder holds 0 tapes where 2 are known', '{"tapes": 2, "skipped": 0}');
        INSERT INTO movie_folder_scan (id, roots, ok, last_scan_at, last_ok_at, took_ms, error, counts)
        VALUES (1, '{/data/films}', true, '2026-12-03T06:00:00Z', '2026-12-03T06:00:00Z', 30, NULL,
                '{"folders": 412}');
    "#;
    let Some(t) = upgraded("libtypes_up", seed).await else {
        return;
    };
    let p = &t.pool;

    let music = owned(p, "music").await;
    assert_eq!(music.len(), 1, "one music library: {music:?}");
    let (music_id, d) = &music[0];
    assert_eq!(d["choices"]["displayName"], "Music");
    assert_eq!(d["choices"]["mode"], "catalog");
    assert_eq!(d["choices"]["visible"], true);
    assert_eq!(
        d["destinations"],
        json!([{"root": "/media/music", "relative": ""}])
    );
    assert_eq!(
        d["plexSource"],
        json!({"source": "plex", "machine": "machine-a", "section": "3", "kind": "music"})
    );
    let homes = owned(p, "homevideo").await;
    assert_eq!(homes.len(), 1, "one home video library: {homes:?}");
    let (home_id, d) = &homes[0];
    assert_eq!(
        d["choices"]["displayName"], "Family",
        "named after the section it stands for"
    );
    assert_eq!(
        d["destinations"],
        json!([{"root": "/srv/home-videos", "relative": ""}]),
        "the environment's folder, without its last slash"
    );
    assert_eq!(d["plexSource"]["section"], "4");
    assert!(owned(p, "video").await.is_empty());

    // Every row belongs to its library and its folder; the facts, notes and dates are as they were.
    let artists: Vec<(i64, String, String)> =
        sqlx::query_as("SELECT id, library_id, root FROM music_artists ORDER BY id")
            .fetch_all(p)
            .await
            .unwrap();
    assert_eq!(
        artists,
        vec![
            (11, music_id.clone(), "/media/music".to_string()),
            (12, music_id.clone(), "/media/music".to_string())
        ]
    );
    let albums: Vec<(i64, i64, Option<String>, String)> = sqlx::query_as(
        "SELECT id, artist_id, cover_path, to_char(first_seen_at AT TIME ZONE 'UTC', 'YYYY-MM-DD') FROM music_albums ORDER BY id",
    )
    .fetch_all(p)
    .await
    .unwrap();
    assert_eq!(albums.len(), 3);
    assert_eq!(
        albums[0].2.as_deref(),
        Some("Artist One/First (1999)/cover.jpg")
    );
    assert_eq!(
        albums[2].2.as_deref(),
        Some("The Band/Live (0000)/folder.png")
    );
    assert!(albums[0].3.starts_with("2026-01-03"));
    let tracks: i64 = sqlx::query_scalar("SELECT count(*) FROM music_tracks")
        .fetch_one(p)
        .await
        .unwrap();
    assert_eq!(tracks, 4);
    type TapeKept = (i64, String, String, Value, Option<String>, Option<String>);
    let tapes: Vec<TapeKept> = sqlx::query_as(
        "SELECT id, library_id, root, annotation, to_char(annotated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD'),
                to_char(missing_since AT TIME ZONE 'UTC', 'YYYY-MM-DD')
         FROM home_movies ORDER BY id",
    )
    .fetch_all(p)
    .await
    .unwrap();
    assert_eq!(tapes.len(), 3);
    assert!(
        tapes
            .iter()
            .all(|t| t.1 == *home_id && t.2 == "/srv/home-videos")
    );
    assert_eq!(tapes[0].3["notes"], "Tape 4, side B");
    assert_eq!(tapes[0].3["people"], json!(["Grandmother"]));
    assert!(tapes[1].5.as_deref().unwrap().starts_with("2026-11-01"));
    assert_eq!(tapes[2].4, None, "an inbox recording stays in the inbox");

    // The last scan of each folder is its library's.
    type Scan = (
        String,
        Vec<String>,
        bool,
        String,
        Option<String>,
        Option<i64>,
        Option<String>,
        Value,
    );
    let scans: Vec<Scan> = sqlx::query_as(
        "SELECT library_id, folders, ok, to_char(last_scan_at AT TIME ZONE 'UTC', 'YYYY-MM-DD'),
                to_char(last_ok_at AT TIME ZONE 'UTC', 'YYYY-MM-DD'), took_ms, error, counts
         FROM library_scans ORDER BY last_scan_at",
    )
    .fetch_all(p)
    .await
    .unwrap();
    assert_eq!(scans.len(), 2);
    assert_eq!(
        (&scans[0].0, &scans[0].1, scans[0].2, scans[0].5),
        (music_id, &vec!["/media/music".to_string()], true, Some(840))
    );
    assert_eq!(scans[0].7["albums"], 3);
    assert_eq!(
        (&scans[1].0, scans[1].2, scans[1].6.as_deref()),
        (
            home_id,
            false,
            Some("the folder holds 0 tapes where 2 are known")
        )
    );
    assert!(scans[1].4.as_deref().unwrap().starts_with("2026-11-30"));

    // The movie scan's history is untouched; its folders stay in the environment.
    let movie_scan: i64 =
        sqlx::query_scalar("SELECT count(*) FROM movie_folder_scan WHERE roots = '{/data/films}'")
            .fetch_one(p)
            .await
            .unwrap();
    assert_eq!(movie_scan, 1, "the movie scan's history is kept");

    // The routes read the libraries; the movie scan's folders show on the movie library holding them.
    let app = routes::router(state_with(
        p,
        Journal::new(),
        &[("SINGULARR_MOVIE_ROOTS", "/data/films")],
    ));
    let listed = get_ok(&app, "/api/v1/libraries").await;
    let rows = listed["libraries"].as_array().unwrap();
    let row = |id: &str| rows.iter().find(|r| r["id"] == id).cloned();
    let m = row(music_id).expect("the music library is listed");
    assert_eq!(
        (&m["kind"], &m["ownerDefined"], &m["roots"]),
        (&json!("music"), &json!(true), &json!(["/media/music"]))
    );
    assert_eq!(m["albums"], 3);
    assert_eq!(m["tracks"], 4);
    assert!(row("plex-3").is_none(), "the linked section is the library");
    let films = row("plex-1").expect("the movie section is listed");
    assert_eq!(films["scanFolders"], json!(["/data/films"]));
    let scan_mount = listed["mounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["purpose"] == "scan")
        .cloned()
        .unwrap();
    assert_eq!(
        (&scan_mount["source"], &scan_mount["variable"]),
        (&json!("environment"), &json!("SINGULARR_MOVIE_ROOTS"))
    );
    let h = row(home_id).expect("the home video library is listed");
    assert_eq!(h["kind"], "homevideo");
    assert_eq!(h["scanError"], "the folder holds 0 tapes where 2 are known");
    let tape = get_ok(&app, "/api/v1/home-movies/31").await;
    assert_eq!(
        (&tape["title"], &tape["notes"]),
        (&json!("At the lake"), &json!("Tape 4, side B"))
    );
    assert_eq!(get_ok(&app, "/api/v1/music/albums").await["total"], 3);
    let summary = get_ok(&app, "/api/v1/summary").await;
    assert_eq!(summary["home_movies_inbox"], 1);
    let folders = summary["folders"].as_array().unwrap();
    assert_eq!(folders.len(), 2);
    assert!(
        folders
            .iter()
            .any(|f| f["library"] == *music_id && f["ok"] == true)
    );
    t.drop_db().await;
}

/// The other shapes: a music folder that was scanned and found empty is a library (it was
/// mounted); a music folder whose scans always failed, and home videos never scanned, are none;
/// with two music sections on the media server the library links to neither.
#[tokio::test]
async fn folders_that_held_nothing_become_no_library_and_two_sections_link_none() {
    let empty = r#"
        INSERT INTO engine_state (engine, kind) VALUES ('plex', 'plex');
        INSERT INTO libraries (id, name, kind, integration, section_key, machine_id) VALUES
            ('plex-3', 'Music', 'music', 'plex', '3', 'machine-a'),
            ('plex-5', 'Concerts', 'music', 'plex', '5', 'machine-a');
        INSERT INTO music_scan (id, root, ok, last_scan_at, last_ok_at, took_ms, error, counts)
        VALUES (1, '/media/music', true, now(), now(), 3, NULL,
                '{"artists": 0, "albums": 0, "tracks": 0, "skipped": 0}');
    "#;
    let Some(t) = upgraded("libtypes_empty", empty).await else {
        return;
    };
    let music = owned(&t.pool, "music").await;
    assert_eq!(music.len(), 1);
    assert!(
        music[0].1.get("plexSource").is_none(),
        "two music sections: the owner links one"
    );
    assert!(owned(&t.pool, "homevideo").await.is_empty());
    t.drop_db().await;

    let never = r#"
        INSERT INTO music_scan (id, root, ok, last_scan_at, last_ok_at, took_ms, error, counts)
        VALUES (1, '/media/music', false, now(), NULL, 1, '/media/music cannot be read', '{}');
        INSERT INTO home_movie_scan (id, root, ok, last_scan_at, last_ok_at, took_ms, error, counts)
        VALUES (1, '/media/homemovies', false, now(), NULL, 1, '/media/homemovies cannot be read', '{}');
    "#;
    let Some(t) = upgraded("libtypes_never", never).await else {
        return;
    };
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM defined_libraries")
        .fetch_one(&t.pool)
        .await
        .unwrap();
    assert_eq!(count, 0, "no folder was ever read");
    let scans: i64 = sqlx::query_scalar("SELECT count(*) FROM library_scans")
        .fetch_one(&t.pool)
        .await
        .unwrap();
    assert_eq!(scans, 0);
    t.drop_db().await;
}

/// Add library takes each type. Music, home videos and other videos are catalogs whose folders
/// are chosen under their kind's mount, which says where it comes from; a scan reads each
/// library's folders and its pages read what the scan found.
#[tokio::test]
async fn each_type_is_added_with_folders_under_its_mount() {
    let Some(t) = TestDb::new("libtypes_add").await else {
        return;
    };
    let music = Folder::new("types-music");
    music.file("Artist One/First (1999)/01 - One.flac", 30);
    music.file("Artist One/First (1999)/cover.jpg", 4);
    music.file("Classical/Composer/Suite (1720)/01 - Prelude.flac", 20);
    let home = Folder::new("types-home");
    home.file("1986 - lake - picnic.mp4", 10);
    let videos = Folder::new("types-videos");
    videos.file("Concerts/encore.mkv", 12);
    let (m, h, v) = (music.root(), home.root(), videos.root());
    let st = state_with(
        &t.pool,
        Journal::new(),
        &[
            ("SINGULARR_MUSIC_ROOT", m.as_str()),
            ("SINGULARR_HOME_MOVIES_ROOT", h.as_str()),
            ("SINGULARR_VIDEOS_ROOT", v.as_str()),
        ],
    );
    let app = routes::router(st.clone());

    // Each folder kind browses its own mount and says where the mount comes from.
    for (kind, root, var) in [
        ("music", &m, "SINGULARR_MUSIC_ROOT"),
        ("homevideo", &h, "SINGULARR_HOME_MOVIES_ROOT"),
        ("video", &v, "SINGULARR_VIDEOS_ROOT"),
    ] {
        let page = get_ok(&app, &format!("/api/v1/libraries/folders?kind={kind}")).await;
        assert_eq!(page["root"], json!(root), "{kind}: {page}");
        assert_eq!(page["visible"], true, "{kind}");
        assert_eq!(
            (&page["source"], &page["variable"]),
            (&json!("environment"), &json!(var)),
            "{kind}"
        );
    }
    let classical = get_ok(
        &app,
        "/api/v1/libraries/folders?kind=music&relative=Classical",
    )
    .await;
    assert_eq!(classical["children"], json!(["Composer"]));

    let create = |key: &'static str, body: Value| {
        let app = app.clone();
        async move {
            call(
                &app,
                "POST",
                "/api/v1/libraries",
                &[OWNER[0], ("idempotency-key", key)],
                Some(&body.to_string()),
            )
            .await
        }
    };
    let catalog = |name: &str| json!({"displayName": name, "mode": "catalog", "visible": true});
    // A type with no acquisition is a catalog; a folder outside the mount is refused.
    let native = json!({"kind": "music", "choices": {"displayName": "Records", "mode": "native",
        "profile": "movies-hd", "visible": true}, "destinations": [{"root": m, "relative": ""}]});
    assert_eq!(create("native", native).await.0, StatusCode::BAD_REQUEST);
    let outside = json!({"kind": "music", "choices": catalog("Records"),
        "destinations": [{"root": h, "relative": ""}]});
    assert_eq!(create("outside", outside).await.0, StatusCode::BAD_REQUEST);

    let records = create(
        "records",
        json!({"kind": "music", "choices": catalog("Records"),
            "destinations": [{"root": m, "relative": ""}]}),
    )
    .await;
    assert_eq!(records.0, StatusCode::CREATED, "{}", records.2);
    // A second music library, and one inside Records' folder: refused, naming Records.
    let classical = create(
        "classical",
        json!({"kind": "music", "choices": catalog("Classical"),
            "destinations": [{"root": m, "relative": "Classical"}]}),
    )
    .await;
    assert_eq!(classical.0, StatusCode::BAD_REQUEST, "{}", classical.2);
    assert!(
        classical.2.to_string().contains("Records"),
        "{}",
        classical.2
    );
    let family = create(
        "family",
        json!({"kind": "homevideo", "choices": catalog("Family"),
            "destinations": [{"root": h, "relative": ""}]}),
    )
    .await;
    assert_eq!(family.0, StatusCode::CREATED, "{}", family.2);
    let other = create(
        "other",
        json!({"kind": "video", "choices": catalog("Concerts"),
            "destinations": [{"root": v, "relative": "Concerts"}]}),
    )
    .await;
    assert_eq!(other.0, StatusCode::CREATED, "{}", other.2);

    // The scans read every library's folders.
    let jobs = start_jobs(&st).await;
    let (status, _, report) = call(&app, "POST", "/api/v1/music/scan", OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{report}");
    let albums = get_ok(&app, "/api/v1/music/albums").await;
    let names: Vec<&str> = albums["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        albums["total"], 2,
        "First, and Composer of the Classical folder, read once: {names:?}"
    );
    let (status, _, report) = call(&app, "POST", "/api/v1/home-movies/scan", OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{report}");
    let family_id = family.2["id"].as_str().unwrap();
    let recordings = get_ok(&app, &format!("/api/v1/library/videos?id={family_id}")).await;
    assert_eq!(recordings["library"]["name"], "Family");
    assert_eq!(recordings["recordings"].as_array().unwrap().len(), 1);
    assert_eq!(recordings["recordings"][0]["year"], 1986);
    let other_id = other.2["id"].as_str().unwrap();
    let concerts = get_ok(&app, &format!("/api/v1/library/videos?id={other_id}")).await;
    assert_eq!(concerts["library"]["kind"], "video");
    assert_eq!(concerts["recordings"][0]["file"], "encore.mkv");
    let inbox = get_ok(&app, "/api/v1/home-movies/inbox").await;
    assert_eq!(inbox["total"], 1, "other videos are no inbox of notes");

    let listed = get_ok(&app, "/api/v1/libraries").await;
    let kinds: Vec<&str> = listed["libraries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["ownerDefined"] == true)
        .map(|r| r["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds.len(), 3);
    for kind in ["music", "homevideo", "video"] {
        assert!(kinds.contains(&kind), "{kind} in {kinds:?}");
    }
    jobs.stop().await;
    t.drop_db().await;
}

/// Point a library at other folders, as an edit of its folders does.
async fn set_folders(pool: &PgPool, id: &str, folders: &[&str]) {
    let destinations: Vec<Value> = folders
        .iter()
        .map(|f| json!({"root": f, "relative": ""}))
        .collect();
    sqlx::query(
        "UPDATE defined_libraries SET revision = revision + 1,
             definition = jsonb_set(definition, '{destinations}', $2)
         WHERE id = $1",
    )
    .bind(id)
    .bind(json!(destinations))
    .execute(pool)
    .await
    .unwrap();
}

/// A folder the owner takes out of a library is no short listing: its albums go, its recordings
/// stay as missing with their notes and are matched when they turn up in another folder of the
/// library. An archived library's recordings are out of sight, and a library added for the same
/// folder takes them back with their notes.
#[tokio::test]
async fn a_library_s_folders_change_and_its_notes_outlive_an_archive() {
    let Some(t) = TestDb::new("libtypes_folders").await else {
        return;
    };
    let journal = Journal::new();
    let (a, b) = (Folder::new("lt-a"), Folder::new("lt-b"));
    for n in 0..25 {
        a.file(&format!("Artist {n}/Album (2000)/01 - One.flac"), 10);
    }
    b.file("Other/Second (2001)/01 - Two.flac", 10);
    let (ra, rb) = (a.root(), b.root());
    let music_id = folder_library(&t.pool, "music", "Music", &[ra.as_str(), rb.as_str()]).await;
    // The folders lie in the temporary folder, the mount of both kinds here.
    let mount = std::env::temp_dir().display().to_string();
    let lib = MusicLibrary::new(&mount);
    let report = music::scan(&t.pool, &journal, &lib, "test").await.unwrap();
    assert_eq!((report.found, report.added), (26, 26));
    // The owner keeps the second folder only: 25 of 26 albums go, refused as no short listing.
    set_folders(&t.pool, &music_id, &[rb.as_str()]).await;
    let report = music::scan(&t.pool, &journal, &lib, "test").await.unwrap();
    assert_eq!((report.found, report.removed), (1, 25));
    let albums = music::albums(&t.pool, &AlbumQuery::default())
        .await
        .unwrap();
    assert_eq!(albums.total, 1);
    assert_eq!(albums.items[0].name, "Second");

    // Recordings: one with notes, moved by the owner to a new folder of the library.
    let (c, d) = (Folder::new("lt-c"), Folder::new("lt-d"));
    c.file("1986 - lake.mp4", 1234);
    let (rc, rd) = (c.root(), d.root());
    let home_id = folder_library(&t.pool, "homevideo", "Home videos", &[rc.as_str()]).await;
    let home = HomeMovies::new(&mount, &mount);
    homemovies::scan(&t.pool, &journal, &home, "test")
        .await
        .unwrap();
    let page = homemovies::list(&t.pool, &TapeQuery::default())
        .await
        .unwrap();
    let tape = page.items[0].id;
    assert_eq!(page.items[0].library, home_id);
    let patch: TapePatch =
        serde_json::from_value(json!({"title": "At the lake", "notes": "Tape 4"})).unwrap();
    homemovies::patch(&t.pool, &journal, "user:owner@example.com", tape, &patch)
        .await
        .unwrap();
    std::fs::rename(
        c.0.join("1986 - lake.mp4"),
        d.0.join("1986 - lake, side B.mp4"),
    )
    .unwrap();
    set_folders(&t.pool, &home_id, &[rd.as_str()]).await;
    let mark = core_store::latest_event_id(&t.pool).await.unwrap();
    let report = homemovies::scan(&t.pool, &journal, &home, "test")
        .await
        .unwrap();
    assert_eq!((report.added, report.changed), (0, 1));
    assert_eq!(kinds(&t.pool, mark).await, vec!["tape_moved"]);
    let moved = homemovies::get(&t.pool, tape).await.unwrap();
    assert_eq!(moved.path, "1986 - lake, side B.mp4");
    assert_eq!(moved.notes.as_deref(), Some("Tape 4"));

    // Archived: out of sight. Added again for the same folder: the same recording, its notes.
    let app = routes::router(state(&t.pool, journal.clone()));
    let (status, _, _) = call(
        &app,
        "DELETE",
        &format!("/api/v1/libraries/{home_id}?revision=2"),
        OWNER,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _, _) = call(
        &app,
        "GET",
        &format!("/api/v1/home-movies/{tape}"),
        OWNER,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        get_ok(&app, "/api/v1/home-movies").await["total"],
        0,
        "an archived library's recordings are not listed"
    );
    let again = folder_library(&t.pool, "homevideo", "Family", &[rd.as_str()]).await;
    homemovies::scan(&t.pool, &journal, &home, "test")
        .await
        .unwrap();
    let back = get_ok(&app, &format!("/api/v1/home-movies/{tape}")).await;
    assert_eq!(
        (&back["library"], &back["title"], &back["notes"]),
        (&json!(again), &json!("At the lake"), &json!("Tape 4"))
    );
    assert_eq!(get_ok(&app, "/api/v1/home-movies").await["total"], 1);
    t.drop_db().await;
}

/// The completed downloads folder is shown on each download client, read-only, with the
/// variable that names it, to the owner; a key without the settings grant sees it withheld.
#[tokio::test]
async fn a_download_client_shows_its_completed_downloads_folder() {
    let Some(t) = TestDb::new("libtypes_downloads").await else {
        return;
    };
    let st = state_with(
        &t.pool,
        Journal::new(),
        &[
            ("QBIT_URL", "http://192.0.2.62:8080"),
            ("SINGULARR_NATIVE_DOWNLOAD_ROOT", "/downloads/complete/"),
        ],
    );
    let (reader, _) = granted(&st, "Reader", vec![]).await;
    let app = routes::router(st);
    let field = |detail: &Value| {
        detail["settings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["key"] == "integrations.qbittorrent.downloadsFolder")
            .cloned()
            .unwrap_or_else(|| panic!("no downloads folder in {detail}"))
    };
    let owner = field(&get_ok(&app, "/api/v1/integrations/qbittorrent").await);
    assert_eq!(owner["value"], "/downloads/complete");
    assert_eq!(
        (&owner["source"], &owner["env"], &owner["editable"]),
        (
            &json!("environment"),
            &json!("SINGULARR_NATIVE_DOWNLOAD_ROOT"),
            &json!(false)
        )
    );
    let (status, _, detail) = call(
        &app,
        "GET",
        "/api/v1/integrations/qbittorrent",
        &[("authorization", reader.as_str())],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    let withheld = field(&detail);
    assert!(withheld["withheld"] == true && withheld["value"].is_null());
    // What a finished download showed of the client's own paths is told to the owner alone.
    let folders = |detail: &Value| {
        detail["settings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["key"] == "integrations.qbittorrent.clientFolders")
            .cloned()
    };
    assert!(folders(&detail).is_none());
    sqlx::query(
        "INSERT INTO client_folders (client, named, folder)
         VALUES ('qbittorrent', '/data/complete', '/downloads/complete')",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let shown = folders(&get_ok(&app, "/api/v1/integrations/qbittorrent").await).unwrap();
    assert_eq!(
        (&shown["value"], &shown["editable"]),
        (
            &json!("/data/complete is /downloads/complete here"),
            &json!(false)
        )
    );
    let (_, _, detail) = call(
        &app,
        "GET",
        "/api/v1/integrations/qbittorrent",
        &[("authorization", reader.as_str())],
        None,
    )
    .await;
    assert!(folders(&detail).is_none(), "{detail}");

    // N3. Unset, nothing names the folder: no value and no default, with the variable to set.
    let app = routes::router(state_with(
        &t.pool,
        Journal::new(),
        &[("QBIT_URL", "http://192.0.2.62:8080")],
    ));
    let unset = field(&get_ok(&app, "/api/v1/integrations/qbittorrent").await);
    assert_eq!(
        (&unset["value"], &unset["source"], &unset["env"]),
        (
            &Value::Null,
            &json!("unset"),
            &json!("SINGULARR_NATIVE_DOWNLOAD_ROOT")
        )
    );
    t.drop_db().await;
}

/// Each type links to the media server's section of its kind: music to a music section, home
/// videos and other videos to a section of personal media, never across kinds; a section holds
/// one library at a time; the linked library stands in the list for its section.
#[tokio::test]
async fn each_type_links_to_the_media_server_section_of_its_kind() {
    let Some(t) = TestDb::new("libtypes_links").await else {
        return;
    };
    sqlx::raw_sql(
        "INSERT INTO engine_state (engine, kind) VALUES ('plex', 'plex');
         INSERT INTO libraries (id, name, kind, integration, section_key, machine_id) VALUES
             ('plex-1', 'Films', 'movie', 'plex', '1', 'machine-a'),
             ('plex-3', 'Records', 'music', 'plex', '3', 'machine-a'),
             ('plex-4', 'Family', 'homevideo', 'plex', '4', 'machine-a'),
             ('plex-5', 'Lectures', 'homevideo', 'plex', '5', 'machine-a');",
    )
    .execute(&t.pool)
    .await
    .unwrap();
    let app = routes::router(state(&t.pool, Journal::new()));
    let options = get_ok(&app, "/api/v1/libraries/options").await;
    let sections = options["plexSources"].as_array().unwrap().clone();
    assert_eq!(
        sections.len(),
        4,
        "music and personal media sections link: {sections:?}"
    );
    let binding = |section: &str| {
        sections
            .iter()
            .find(|s| s["binding"]["section"] == section)
            .unwrap()["binding"]
            .clone()
    };
    let add = |key: &'static str, kind: &str, section: &str| {
        let app = app.clone();
        let body = json!({"kind": kind, "choices": {"displayName": key, "mode": "catalog",
            "visible": true}, "destinations": [], "plexSource": binding(section)});
        async move {
            call(
                &app,
                "POST",
                "/api/v1/libraries",
                &[OWNER[0], ("idempotency-key", key)],
                Some(&body.to_string()),
            )
            .await
        }
    };
    assert_eq!(add("across", "music", "1").await.0, StatusCode::BAD_REQUEST);
    assert_eq!(
        add("tapes-music", "homevideo", "3").await.0,
        StatusCode::BAD_REQUEST
    );
    let music = add("records", "music", "3").await;
    assert_eq!(music.0, StatusCode::CREATED, "{}", music.2);
    let home = add("family", "homevideo", "4").await;
    assert_eq!(home.0, StatusCode::CREATED, "{}", home.2);
    let other = add("lectures", "video", "5").await;
    assert_eq!(other.0, StatusCode::CREATED, "{}", other.2);
    assert_eq!(
        add("twice", "video", "4").await.0,
        StatusCode::CONFLICT,
        "a section holds one library"
    );
    let listed = get_ok(&app, "/api/v1/libraries").await;
    let rows = listed["libraries"].as_array().unwrap();
    let ids: Vec<&str> = rows.iter().map(|r| r["id"].as_str().unwrap()).collect();
    for section in ["plex-3", "plex-4", "plex-5"] {
        assert!(
            !ids.contains(&section),
            "{section} stands as its library: {ids:?}"
        );
    }
    assert!(ids.contains(&"plex-1"));
    let lectures = rows.iter().find(|r| r["id"] == other.2["id"]).unwrap();
    assert_eq!(
        (&lectures["kind"], &lectures["plexKey"]),
        (&json!("video"), &json!("5"))
    );
    t.drop_db().await;
}
