//! The folders of music, home video and other video libraries: the way back from 0067, the first
//! scans after the upgrade, folders that overlap, notes that follow their file out of an archived
//! library, a refused scan and its way out, a mount read at start, folders checked against their
//! mount, edits of a folder library, and the notes on a media server section's page.
use super::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use singularr::catalog::folders;
use std::path::{Path, PathBuf};

const OWNER: &[(&str, &str)] = &[("x-auth-request-email", "owner@example.com")];

/// The down script of 0067, read when the test runs.
const DOWN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/rollback/0067_library_types.sql"
);

fn down_script() -> String {
    std::fs::read_to_string(DOWN).expect("server/rollback/0067_library_types.sql")
}

/// Run the down script of 0067 as one string on one connection. A refusal leaves the script's
/// own transaction aborted: it is rolled back before the connection goes back to the pool.
async fn roll_back(pool: &PgPool) -> Result<(), sqlx::Error> {
    let mut conn = pool.acquire().await?;
    let done = sqlx::raw_sql(sqlx::AssertSqlSafe(down_script()))
        .execute(&mut *conn)
        .await
        .map(|_| ());
    if done.is_err() {
        sqlx::raw_sql("ROLLBACK").execute(&mut *conn).await?;
    }
    done
}

/// The statements of a script as psql sends them: split at each semicolon outside a comment, a
/// quoted string and a dollar-quoted body.
fn statements(script: &str) -> Vec<String> {
    let (mut out, mut current) = (Vec::new(), String::new());
    let (mut quoted, mut dollar, mut comment) = (false, false, false);
    let mut chars = script.chars().peekable();
    while let Some(c) = chars.next() {
        if comment {
            if c == '\n' {
                comment = false;
                current.push(c);
            }
            continue;
        }
        match c {
            '-' if !quoted && !dollar && chars.peek() == Some(&'-') => {
                comment = true;
                continue;
            }
            '$' if !quoted && chars.peek() == Some(&'$') => {
                chars.next();
                current.push_str("$$");
                dollar = !dollar;
                continue;
            }
            '\'' if !dollar => quoted = !quoted,
            ';' if !quoted && !dollar => {
                let statement = current.trim();
                if !statement.is_empty() {
                    out.push(statement.to_string());
                }
                current.clear();
                continue;
            }
            _ => {}
        }
        current.push(c);
    }
    if !current.trim().is_empty() {
        out.push(current.trim().to_string());
    }
    out
}

/// Run a script the bare way, as `psql -f` runs a file given no flag: each statement on its own
/// (in autocommit unless the script opened a transaction), going on after an error. The errors.
async fn run_bare(pool: &PgPool, script: &str) -> Vec<String> {
    let mut conn = pool.acquire().await.unwrap();
    let mut errors = Vec::new();
    for statement in statements(script) {
        if let Err(e) = sqlx::raw_sql(sqlx::AssertSqlSafe(statement))
            .execute(&mut *conn)
            .await
        {
            errors.push(e.to_string());
        }
    }
    // A transaction the script left open ends as it does when psql exits: rolled back.
    let _ = sqlx::raw_sql("ROLLBACK").execute(&mut *conn).await;
    errors
}

/// An installation as the migrations before 0067 and their scans left it: a music folder read
/// with a last slash in its variable, covers and tracks; recordings with notes, one missing; both
/// last scans; a music and a personal media section; a movie and an archived show library.
const MAIN_SHAPE: &str = r#"
    INSERT INTO engine_state (engine, kind) VALUES ('plex', 'plex');
    INSERT INTO libraries (id, name, kind, integration, section_key, machine_id, locations) VALUES
        ('plex-3', 'Music', 'music', 'plex', '3', 'machine-a', '{/data/music}'),
        ('plex-4', 'Home Movies', 'homevideo', 'plex', '4', 'machine-a', '{/data/home}'),
        ('plex-1', 'Films', 'movie', 'plex', '1', 'machine-a', '{/data/films}');
    INSERT INTO defined_libraries (creation_key, definition, archived) VALUES
        ('k-films', '{"kind": "movie", "choices": {"displayName": "Films", "mode": "catalog",
          "manager": null, "profile": null, "visible": true}, "destinations": []}', false),
        ('k-shows', '{"kind": "show", "choices": {"displayName": "Old shows", "mode": "catalog",
          "manager": null, "profile": null, "visible": true}, "destinations": []}', true);
    INSERT INTO music_artists (id, folder, name, sort_name, first_seen_at) VALUES
        (11, 'Artist One', 'Artist One', 'Artist One', '2026-01-02T03:04:05Z'),
        (12, 'The Band', 'The Band', 'Band, The', '2026-01-02T03:04:05Z');
    INSERT INTO music_albums (id, artist_id, folder, name, name_key, year, track_count,
                              size_bytes, formats, cover_path, other_files, facts_hash,
                              first_seen_at) VALUES
        (21, 11, 'First (1999)', 'First', 'first', 1999, 2, 500, '{flac}',
         'Artist One/First (1999)/cover.jpg', 0, 'h1', '2026-01-03T00:00:00Z'),
        (22, 12, 'Live (0000)', 'Live', 'live', NULL, 1, 50, '{mp3}', NULL, 1, 'h2',
         '2026-01-05T00:00:00Z');
    INSERT INTO music_tracks (album_id, file_name, track_number, title, format, size_bytes)
    VALUES (21, '01 - One.flac', 1, 'One', 'flac', 300), (21, '02 - Two.flac', 2, 'Two', 'flac', 200),
           (22, '01 - Four.mp3', 1, 'Four', 'mp3', 50);
    INSERT INTO music_scan (id, root, ok, last_scan_at, last_ok_at, took_ms, error, counts)
    VALUES (1, '/media/music/', true, '2026-12-01T06:00:00.123456Z', '2026-12-01T06:00:00.123456Z',
            840, NULL, '{"artists": 2, "albums": 2, "tracks": 3, "skipped": 0}');
    INSERT INTO home_movies (id, path, size_bytes, modified_at, read_title, read_year_from,
                             read_year_to, read_uncertain, read_chapters, annotation, annotated_at,
                             missing_since, first_seen_at, updated_at) VALUES
        (31, '1986 - lake.mp4', 120, '2025-05-05T05:05:05.5Z', 'Lake', 1986, 1986, false,
         '["Lake"]', '{"title": "At the lake", "people": ["Grandmother"], "notes": "Tape 4, side B"}',
         '2026-02-01T00:00:00Z', NULL, '2026-01-10T00:00:00Z', '2026-02-01T00:00:00Z'),
        (32, 'old/1990 - harbor.mp4', 80, NULL, 'Harbor', 1990, 1990, false, '["Harbor"]',
         '{"places": ["Harbor"]}', '2026-02-02T00:00:00Z', '2026-11-01T00:00:00Z',
         '2026-01-10T00:00:00Z', '2026-11-01T00:00:00Z');
    INSERT INTO home_movie_scan (id, root, ok, last_scan_at, last_ok_at, took_ms, error, counts)
    VALUES (1, '/media/homemovies', false, '2026-12-02T06:00:00Z', '2026-11-30T06:00:00Z', 12,
            'the folder holds 0 tapes where 1 are known', '{"tapes": 1, "skipped": 0}');
    SELECT setval('music_artists_id_seq', 12), setval('music_albums_id_seq', 22),
           setval('home_movies_id_seq', 32);
"#;

/// The tables 0067 and its down script read or write.
const KEPT: [&str; 12] = [
    "music_artists",
    "music_albums",
    "music_tracks",
    "music_scan",
    "home_movies",
    "home_movie_scan",
    "defined_libraries",
    "defined_library_revisions",
    "events",
    "libraries",
    "engine_state",
    "movie_folder_scan",
];

/// The tables of [`KEPT`] as 0067 leaves them: the libraries' scans in place of the two scan
/// states.
const UPGRADED: [&str; 11] = [
    "music_artists",
    "music_albums",
    "music_tracks",
    "library_scans",
    "home_movies",
    "defined_libraries",
    "defined_library_revisions",
    "events",
    "libraries",
    "engine_state",
    "movie_folder_scan",
];

/// The schema of `public` (columns, constraints, indexes, views, triggers), the migrations
/// applied, and every row of the tables 0067 touches, as values that compare exactly.
async fn snapshot(pool: &PgPool) -> Vec<(String, Value)> {
    snapshot_of(pool, &KEPT).await
}

/// [`snapshot`] with the rows of these tables.
async fn snapshot_of(pool: &PgPool, tables: &[&str]) -> Vec<(String, Value)> {
    let mut parts: Vec<(String, String)> = [
        (
            "columns",
            "SELECT coalesce(jsonb_agg(jsonb_build_array(table_name, column_name, ordinal_position,
                    data_type, is_nullable, column_default) ORDER BY table_name, ordinal_position), '[]')
             FROM information_schema.columns WHERE table_schema = 'public'",
        ),
        (
            "constraints",
            "SELECT coalesce(jsonb_agg(jsonb_build_array(conrelid::regclass::text, conname,
                    pg_get_constraintdef(oid)) ORDER BY conrelid::regclass::text, conname), '[]')
             FROM pg_constraint WHERE connamespace = 'public'::regnamespace",
        ),
        (
            "indexes",
            "SELECT coalesce(jsonb_agg(jsonb_build_array(tablename, indexname, indexdef)
                    ORDER BY tablename, indexname), '[]')
             FROM pg_indexes WHERE schemaname = 'public'",
        ),
        (
            "views",
            "SELECT coalesce(jsonb_agg(jsonb_build_array(viewname, definition) ORDER BY viewname), '[]')
             FROM pg_views WHERE schemaname = 'public'",
        ),
        (
            "triggers",
            "SELECT coalesce(jsonb_agg(jsonb_build_array(event_object_table, trigger_name,
                    event_manipulation, action_statement)
                    ORDER BY event_object_table, trigger_name, event_manipulation), '[]')
             FROM information_schema.triggers WHERE trigger_schema = 'public'",
        ),
        (
            "migrations",
            "SELECT jsonb_agg(jsonb_build_array(version, description, success, encode(checksum, 'hex'))
                    ORDER BY version)
             FROM _sqlx_migrations",
        ),
    ]
    .into_iter()
    .map(|(n, q)| (n.to_string(), q.to_string()))
    .collect();
    for table in tables {
        parts.push((
            table.to_string(),
            format!(
                "SELECT coalesce(jsonb_agg(to_jsonb(t) ORDER BY to_jsonb(t)::text), '[]') FROM {table} t"
            ),
        ));
    }
    let mut out = Vec::new();
    for (name, sql) in parts {
        // A table that is not there reads as null.
        let gone = tables.contains(&name.as_str())
            && sqlx::query_scalar::<_, bool>("SELECT to_regclass($1) IS NULL")
                .bind(format!("public.{name}"))
                .fetch_one(pool)
                .await
                .unwrap();
        let value: Value = if gone {
            Value::Null
        } else {
            sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
                .fetch_one(pool)
                .await
                .unwrap_or_else(|e| panic!("{name}: {e}"))
        };
        out.push((name, value));
    }
    out
}

async fn applied(pool: &PgPool, version: i64) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT FROM _sqlx_migrations WHERE version = $1)")
        .bind(version)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The upgrade to 0067 and no further: once a later migration is applied, the down script of
/// 0067 refuses, as it should, so its tests stop at 67 whatever migrations come after it.
async fn upgrade_to_0067(pool: &PgPool) -> Result<(), sqlx::migrate::MigrateError> {
    db::MIGRATOR.run_to(67, pool).await
}

/// B1. After the upgrade, the down script gives back the schema and every row, note, cover path
/// and scan field as the migrations before 0067 left them; the upgrade then applies again.
#[tokio::test]
async fn the_down_script_of_0067_gives_back_what_main_left_and_the_upgrade_applies_again() {
    let Some(t) = TestDb::bare("libtypes_down").await else {
        return;
    };
    let p = &t.pool;
    db::MIGRATOR.run_to(66, p).await.unwrap();
    sqlx::raw_sql(MAIN_SHAPE).execute(p).await.unwrap();
    let before = snapshot(p).await;
    upgrade_to_0067(p).await.expect("the upgrade applies");
    let made: Vec<String> = sqlx::query_scalar(
        "SELECT definition->>'kind' FROM defined_libraries
         WHERE creation_key LIKE 'upgrade:0067:%' ORDER BY 1",
    )
    .fetch_all(p)
    .await
    .unwrap();
    assert_eq!(made, ["homevideo", "music"]);

    roll_back(p).await.expect("the down script applies");
    let after = snapshot(p).await;
    assert_eq!(after.len(), before.len());
    for ((name, was), (_, now)) in before.iter().zip(&after) {
        assert_eq!(now, was, "{name} differs after the down script");
    }

    db::migrate(p).await.expect("the upgrade applies again");
    let linked: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM music_artists a JOIN defined_libraries d ON d.id = a.library_id
         WHERE d.creation_key = 'upgrade:0067:music' AND a.root = '/media/music'",
    )
    .fetch_one(p)
    .await
    .unwrap();
    assert_eq!(linked, 2);
    t.drop_db().await;
}

/// B1. The down script refuses what the migrations before 0067 cannot hold, and then changes
/// nothing: a migration applied after 67 (another branch's, out of order), a second music
/// library, archived or not.
#[tokio::test]
async fn the_down_script_of_0067_refuses_what_main_cannot_hold() {
    let Some(t) = TestDb::bare("libtypes_down_refused").await else {
        return;
    };
    let p = &t.pool;
    db::MIGRATOR.run_to(66, p).await.unwrap();
    sqlx::raw_sql(MAIN_SHAPE).execute(p).await.unwrap();
    upgrade_to_0067(p).await.expect("the upgrade applies");
    let scans_table = move || async move {
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT FROM pg_tables WHERE tablename = 'library_scans')",
        )
        .fetch_one(p)
        .await
        .unwrap()
    };

    // Another branch's migration takes a version below 67 that none of these migrations uses.
    let other = sqlx::query_scalar::<_, Option<i64>>(
        "SELECT max(v)::bigint FROM generate_series(1, 66) v
         WHERE NOT EXISTS (SELECT FROM _sqlx_migrations WHERE version = v)",
    )
    .fetch_one(p)
    .await
    .unwrap()
    .expect("a version below 67 that no migration uses");
    sqlx::query(
        "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time)
         VALUES ($1, 'another branch', true, '\\x00'::bytea, 0)",
    )
    .bind(other)
    .execute(p)
    .await
    .unwrap();
    let refused = roll_back(p)
        .await
        .expect_err("a migration applied after 67");
    assert!(refused.to_string().contains("0067"), "{refused}");
    assert!(applied(p, 67).await && scans_table().await);
    sqlx::query("DELETE FROM _sqlx_migrations WHERE version = $1")
        .bind(other)
        .execute(p)
        .await
        .unwrap();

    let second = folder_library(p, "music", "Second", &["/media/second"]).await;
    let refused = roll_back(p).await.expect_err("a second music library");
    assert!(refused.to_string().contains("0067"), "{refused}");
    sqlx::query(
        "UPDATE defined_libraries SET archived = true, revision = revision + 1 WHERE id = $1",
    )
    .bind(&second)
    .execute(p)
    .await
    .unwrap();
    roll_back(p)
        .await
        .expect_err("a second music library, archived");
    assert!(applied(p, 67).await && scans_table().await);

    for sql in [
        "DELETE FROM defined_library_revisions WHERE library_id = $1",
        "DELETE FROM defined_libraries WHERE id = $1",
    ] {
        sqlx::query(sql).bind(&second).execute(p).await.unwrap();
    }
    roll_back(p)
        .await
        .expect("the down script applies once the second library is gone");
    assert!(!applied(p, 67).await && !scans_table().await);
    t.drop_db().await;
}

/// T6 of the review of #187: the migrations after 67 themselves (0069, 0071 and any later one),
/// applied by the upgrade, make the down script of 0067 refuse, and it changes nothing.
#[tokio::test]
async fn the_down_script_of_0067_refuses_once_later_migrations_are_applied() {
    let Some(t) = TestDb::bare("libtypes_down_later").await else {
        return;
    };
    let p = &t.pool;
    db::MIGRATOR.run_to(66, p).await.unwrap();
    sqlx::raw_sql(MAIN_SHAPE).execute(p).await.unwrap();
    db::migrate(p).await.expect("every migration applies");
    assert!(applied(p, 67).await && applied(p, 69).await && applied(p, 71).await);
    let before = snapshot(p).await;
    let refused = roll_back(p).await.expect_err("migrations applied after 67");
    assert!(
        refused
            .to_string()
            .contains("the down script of 0067 refuses: a migration was applied after 67"),
        "{refused}"
    );
    let after = snapshot(p).await;
    assert_eq!(after.len(), before.len());
    for ((name, was), (_, now)) in before.iter().zip(&after) {
        assert_eq!(now, was, "{name} changed by the refused down script");
    }
    t.drop_db().await;
}

/// R1. Run bare, as `psql -f` runs a file given no flag (each statement on its own, going on
/// after an error), the down script holds its own transaction: when its guard refuses, nothing
/// changes.
#[tokio::test]
async fn the_down_script_of_0067_run_bare_changes_nothing_when_it_refuses() {
    let Some(t) = TestDb::bare("libtypes_down_bare").await else {
        return;
    };
    let p = &t.pool;
    db::MIGRATOR.run_to(66, p).await.unwrap();
    sqlx::raw_sql(MAIN_SHAPE).execute(p).await.unwrap();
    upgrade_to_0067(p).await.expect("the upgrade applies");
    // An other videos library added after the upgrade, with a recording: the guard refuses.
    let clips = folder_library(p, "video", "Clips", &["/media/videos/clips"]).await;
    sqlx::query(
        "INSERT INTO home_movies (library_id, root, path, size_bytes, read_title)
         VALUES ($1, '/media/videos/clips', 'clip.mp4', 10, 'Clip')",
    )
    .bind(&clips)
    .execute(p)
    .await
    .unwrap();
    let before = snapshot_of(p, &UPGRADED).await;
    let script = down_script();
    let errors = run_bare(p, &script).await;
    assert!(
        errors
            .iter()
            .any(|e| e.contains("the down script of 0067 refuses")),
        "{errors:?}"
    );
    let after = snapshot_of(p, &UPGRADED).await;
    assert_eq!(after.len(), before.len());
    for ((name, was), (_, now)) in before.iter().zip(&after) {
        assert_eq!(now, was, "{name} changed by the refused down script");
    }
    // As one string with its own BEGIN (`sqlx::raw_sql`): refused, nothing changed either.
    let refused = roll_back(p).await.expect_err("the guard refuses");
    assert!(
        refused
            .to_string()
            .contains("the down script of 0067 refuses"),
        "{refused}"
    );
    let again = snapshot_of(p, &UPGRADED).await;
    for ((name, was), (_, now)) in before.iter().zip(&again) {
        assert_eq!(
            now, was,
            "{name} changed by the down script run as one string"
        );
    }
    let list = statements(&script);
    assert_eq!(
        (
            list.first().map(String::as_str),
            list.last().map(String::as_str)
        ),
        (Some("BEGIN"), Some("COMMIT"))
    );
    t.drop_db().await;
}

/// R2. Run as another role than the migration owner (here the server's superuser), the down
/// script leaves the two scan states to the owner of the music and recording tables, as the
/// migrations before 0067 made them: the earlier version reads and writes them.
#[tokio::test]
async fn the_down_script_of_0067_gives_the_scan_states_to_the_owner() {
    let Some((t, owner, superuser)) = owned_bare("libtypes_down_owner", false).await else {
        return;
    };
    let p = &t.pool;
    db::MIGRATOR.run_to(66, p).await.unwrap();
    sqlx::raw_sql(MAIN_SHAPE).execute(p).await.unwrap();
    upgrade_to_0067(p)
        .await
        .expect("the upgrade applies as the owner");
    roll_back(&superuser)
        .await
        .expect("the down script applies as the superuser");
    let mut owners: Vec<(String, String)> = sqlx::query_as(
        "SELECT c.relname::text, pg_get_userbyid(c.relowner)::text FROM pg_class c
         WHERE c.relnamespace = 'public'::regnamespace
           AND c.relname IN ('music_artists', 'music_scan', 'home_movies', 'home_movie_scan')",
    )
    .fetch_all(&superuser)
    .await
    .unwrap();
    owners.sort();
    assert_eq!(
        owners,
        [
            "home_movie_scan",
            "home_movies",
            "music_artists",
            "music_scan"
        ]
        .map(|table| (table.to_string(), owner.clone()))
    );
    for table in ["music_scan", "home_movie_scan"] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE {table} SET took_ms = took_ms"
        )))
        .execute(p)
        .await
        .unwrap_or_else(|e| panic!("the owner writes {table}: {e}"));
    }
    superuser.close().await;
    let admin = t.admin.clone();
    t.drop_db().await;
    drop_roles(&admin, &[owner.as_str()]).await;
}

/// T1, N1, N2. Rows the old scans wrote for real folders: after the upgrade the first scans add,
/// remove and change nothing, and every id stays. The upgrade journals the libraries it makes,
/// each named after the media server section it stands for.
#[tokio::test]
async fn the_first_scans_after_the_upgrade_change_nothing() {
    let music = Folder::new("first-music");
    music.file("Artist One/First (1999)/01 - One.flac", 30);
    music.file("Artist One/First (1999)/cover.jpg", 4);
    music.file("The Band/Live (2004)/01 - Four.mp3", 20);
    let home = Folder::new("first-home");
    home.file("1986 - lake.mp4", 120);
    home.file("old/1990 - harbor.mp4", 80);
    let (m, h) = (music.root(), home.root());
    let Some(t) = TestDb::bare("libtypes_first_scans").await else {
        return;
    };
    let p = &t.pool;
    db::MIGRATOR.run_to(66, p).await.unwrap();
    sqlx::raw_sql(
        "INSERT INTO engine_state (engine, kind) VALUES ('plex', 'plex');
         INSERT INTO libraries (id, name, kind, integration, section_key, machine_id) VALUES
             ('plex-3', 'Music', 'music', 'plex', '3', 'machine-a'),
             ('plex-4', ' Home Movies ', 'homevideo', 'plex', '4', 'machine-a');",
    )
    .execute(p)
    .await
    .unwrap();
    // What the old music scan wrote, its hash made as the scan makes it.
    let tree = singularr::music::scan::scan(Path::new(&m)).unwrap();
    for artist in &tree.artists {
        sqlx::query("INSERT INTO music_artists (folder, name, sort_name) VALUES ($1, $1, $2)")
            .bind(artist)
            .bind(singularr::music::scan::sort_name(artist))
            .execute(p)
            .await
            .unwrap();
    }
    for a in &tree.albums {
        let hash = hex::encode(Sha256::digest(serde_json::to_string(a).unwrap().as_bytes()));
        sqlx::query(
            "INSERT INTO music_albums (artist_id, folder, name, name_key, year, track_count,
                                      size_bytes, formats, cover_path, other_files, facts_hash)
             SELECT id, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11 FROM music_artists WHERE folder = $1",
        )
        .bind(&a.artist_folder)
        .bind(&a.folder)
        .bind(&a.name)
        .bind(&a.name_key)
        .bind(a.year)
        .bind(i32::try_from(a.tracks.len()).unwrap())
        .bind(a.size_bytes())
        .bind(a.formats())
        .bind(&a.cover_path)
        .bind(a.other_files)
        .bind(hash)
        .execute(p)
        .await
        .unwrap();
    }
    // The variable named the folder with a last slash.
    sqlx::query(
        "INSERT INTO music_scan (id, root, ok, last_scan_at, last_ok_at, took_ms, counts)
         VALUES (1, $1, true, now(), now(), 5, '{}')",
    )
    .bind(format!("{m}/"))
    .execute(p)
    .await
    .unwrap();
    let (tapes, _) = singularr::homemovies::scan::scan(Path::new(&h)).unwrap();
    assert_eq!(tapes.len(), 2);
    for tape in &tapes {
        let r = singularr::homemovies::scan::read_name(&tape.path);
        sqlx::query(
            "INSERT INTO home_movies (path, size_bytes, modified_at, read_title, read_year_from,
                                     read_year_to, read_uncertain, read_chapters, annotation)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
        )
        .bind(&tape.path)
        .bind(tape.size_bytes)
        .bind(tape.modified_at)
        .bind(&r.title)
        .bind(r.year_from)
        .bind(r.year_to)
        .bind(r.uncertain)
        .bind(sqlx::types::Json(&r.chapters))
        .bind(json!({"notes": format!("Noted: {}", tape.path)}))
        .execute(p)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO home_movie_scan (id, root, ok, last_scan_at, last_ok_at, took_ms, counts)
         VALUES (1, $1, true, now(), now(), 3, '{}')",
    )
    .bind(&h)
    .execute(p)
    .await
    .unwrap();
    db::migrate(p).await.expect("the upgrade applies");

    let rows = move || async move {
        let q = |table: &str| {
            format!("SELECT coalesce(jsonb_agg(to_jsonb(t) ORDER BY t.id), '[]') FROM {table} t")
        };
        let mut all = Vec::new();
        for table in [
            "music_artists",
            "music_albums",
            "music_tracks",
            "home_movies",
        ] {
            let v: Value = sqlx::query_scalar(sqlx::AssertSqlSafe(q(table)))
                .fetch_one(p)
                .await
                .unwrap();
            all.push((table, v));
        }
        all
    };
    let upgraded = rows().await;
    let mark = core_store::latest_event_id(p).await.unwrap();
    let st = state_with(
        p,
        Journal::new(),
        &[
            ("SINGULARR_MUSIC_ROOT", m.as_str()),
            ("SINGULARR_HOME_MOVIES_ROOT", h.as_str()),
        ],
    );
    // The scans of the start run first; these run after them.
    let jobs = start_jobs(&st).await;
    let app = routes::router(st);
    for path in ["/api/v1/music/scan", "/api/v1/home-movies/scan"] {
        let (status, _, report) = call(&app, "POST", path, OWNER, None).await;
        assert_eq!(status, StatusCode::OK, "{path}: {report}");
        assert_eq!(
            (
                &report["found"],
                &report["added"],
                &report["removed"],
                &report["changed"]
            ),
            (&json!(2), &json!(0), &json!(0), &json!(0)),
            "{path}: {report}"
        );
    }
    jobs.stop().await;
    assert!(
        kinds(p, mark).await.is_empty(),
        "no album or recording was added, removed or moved"
    );
    for ((table, was), (_, now)) in upgraded.iter().zip(rows().await) {
        assert_eq!(&now, was, "{table}: the scans changed rows");
    }

    // N1: the upgrade journals what it made. N2: each library is named after its section.
    let created: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT e.actor, e.body->>'kind', d.definition->'choices'->>'displayName'
         FROM events e JOIN defined_libraries d ON d.id = e.subject_id
         WHERE e.kind = 'library_created' AND e.subject_type = 'library' ORDER BY e.id",
    )
    .fetch_all(p)
    .await
    .unwrap();
    assert_eq!(
        created,
        vec![
            (
                "upgrade:0067".to_string(),
                "music".to_string(),
                "Music".to_string()
            ),
            (
                "upgrade:0067".to_string(),
                "homevideo".to_string(),
                "Home Movies".to_string()
            ),
        ]
    );
    t.drop_db().await;
}

async fn create(app: &axum::Router, key: &str, body: Value) -> (StatusCode, Value) {
    let (status, _, out) = call(
        app,
        "POST",
        "/api/v1/libraries",
        &[OWNER[0], ("idempotency-key", key)],
        Some(&body.to_string()),
    )
    .await;
    (status, out)
}

async fn edit(app: &axum::Router, id: &str, body: Value) -> (StatusCode, Value) {
    let (status, _, out) = call(
        app,
        "PATCH",
        &format!("/api/v1/libraries/{id}"),
        OWNER,
        Some(&body.to_string()),
    )
    .await;
    (status, out)
}

async fn post(app: &axum::Router, path: &str) -> (StatusCode, Value) {
    let (status, _, out) = call(app, "POST", path, OWNER, None).await;
    (status, out)
}

async fn archive(app: &axum::Router, id: &str, revision: i64) {
    let (status, _, out) = call(
        app,
        "DELETE",
        &format!("/api/v1/libraries/{id}?revision={revision}"),
        OWNER,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{out}");
}

fn library(kind: &str, name: &str, folders: &[(&str, &str)]) -> Value {
    json!({"kind": kind,
        "choices": {"displayName": name, "mode": "catalog", "visible": true},
        "destinations": folders.iter().map(|(root, relative)| json!({"root": root, "relative": relative})).collect::<Vec<_>>()})
}

/// A library's row on the libraries page.
async fn row(app: &axum::Router, id: &str) -> Value {
    let listed = get_ok(app, "/api/v1/libraries").await;
    listed["libraries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == id)
        .cloned()
        .unwrap_or_else(|| panic!("{id} is listed: {listed}"))
}

async fn definition(pool: &PgPool, id: &str) -> Value {
    sqlx::query_scalar("SELECT definition FROM defined_libraries WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn ids(pool: &PgPool, sql: &'static str) -> Vec<i64> {
    sqlx::query_scalar(sql).fetch_all(pool).await.unwrap()
}

/// S1, S6. A folder that is, holds or lies in another folder of the library or of any active
/// folder library is refused with that library's name; a root is kept without its last slash;
/// one music library at most; an archived library's folders are free again.
#[tokio::test]
async fn overlapping_folders_are_refused_and_one_music_library_at_most() {
    let Some(t) = TestDb::new("libtypes_overlap").await else {
        return;
    };
    let music = Folder::new("overlap-music");
    music.file("Artist/Album (2000)/01 - One.flac", 10);
    music.file("Classical/Composer/Suite (1720)/01 - Prelude.flac", 10);
    let home = Folder::new("overlap-home");
    home.file("Family/1980s/1986 - lake.mp4", 10);
    home.file("Concerts/encore.mkv", 10);
    let (m, h) = (music.root(), home.root());
    let app = routes::router(state_with(
        &t.pool,
        Journal::new(),
        &[
            ("SINGULARR_MUSIC_ROOT", m.as_str()),
            ("SINGULARR_HOME_MOVIES_ROOT", h.as_str()),
            ("SINGULARR_VIDEOS_ROOT", h.as_str()),
        ],
    ));
    let slash = format!("{m}/");
    let (status, out) = create(
        &app,
        "nested",
        library(
            "music",
            "Records",
            &[(m.as_str(), ""), (m.as_str(), "Classical")],
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "a folder inside another: {out}"
    );
    let (status, out) = create(
        &app,
        "twice",
        library(
            "music",
            "Records",
            &[(slash.as_str(), ""), (m.as_str(), "")],
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "one folder spelled twice: {out}"
    );
    let (status, records) = create(
        &app,
        "records",
        library("music", "Records", &[(slash.as_str(), "")]),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{records}");
    let records = records["id"].as_str().unwrap().to_string();
    assert_eq!(
        definition(&t.pool, &records).await["destinations"],
        json!([{"root": m, "relative": ""}]),
        "the root is kept without its last slash"
    );
    let (status, out) = create(
        &app,
        "classical",
        library("music", "Classical", &[(m.as_str(), "Classical")]),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{out}");
    assert!(out.to_string().contains("Records"), "{out}");
    let (status, out) = create(&app, "second", library("music", "Second", &[])).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "one music library: {out}");

    let (status, family) = create(
        &app,
        "family",
        library("homevideo", "Family", &[(h.as_str(), "Family")]),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{family}");
    let family = family["id"].as_str().unwrap().to_string();
    for (key, kind, relative) in [
        ("inside", "homevideo", "Family/1980s"),
        ("around", "video", ""),
        ("same", "video", "Family"),
    ] {
        let (status, out) =
            create(&app, key, library(kind, "Tapes", &[(h.as_str(), relative)])).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{key}: {out}");
        assert!(
            out.to_string().contains("Family"),
            "{key} names Family: {out}"
        );
    }
    let (status, out) = create(
        &app,
        "concerts",
        library("video", "Concerts", &[(h.as_str(), "Concerts")]),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "a folder beside another: {out}"
    );
    archive(&app, &family, 1).await;
    let (status, out) = create(
        &app,
        "tapes",
        library("homevideo", "Tapes", &[(h.as_str(), "Family/1980s")]),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "an archived library's folder: {out}"
    );
    t.drop_db().await;
}

/// T4, N7, N1. An edit of a folder library goes through the same checks as Add library; one that
/// takes out one folder and adds another keeps the albums found at the same place in the new
/// folder; an archived library's albums are journaled as removed.
#[tokio::test]
async fn an_edit_of_a_folder_library_is_checked_and_keeps_its_albums() {
    let Some(t) = TestDb::new("libtypes_edit").await else {
        return;
    };
    let music = Folder::new("edit-music");
    for folder in ["a", "b"] {
        music.file(&format!("{folder}/Artist/Album (2000)/01 - One.flac"), 10);
        music.file(&format!("{folder}/Artist/Album (2000)/cover.jpg"), 4);
        music.file(&format!("{folder}/Artist/Second (2001)/01 - Two.flac"), 12);
    }
    let home = Folder::new("edit-home");
    home.file("f/1986 - lake.mp4", 10);
    home.file("f/sub/1990 - harbor.mp4", 10);
    home.file("c/encore.mkv", 10);
    let (m, h) = (music.root(), home.root());
    let st = state_with(
        &t.pool,
        Journal::new(),
        &[
            ("SINGULARR_MUSIC_ROOT", m.as_str()),
            ("SINGULARR_HOME_MOVIES_ROOT", h.as_str()),
            ("SINGULARR_VIDEOS_ROOT", h.as_str()),
        ],
    );
    let app = routes::router(st.clone());
    let (status, records) = create(
        &app,
        "records",
        library("music", "Records", &[(m.as_str(), "a")]),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{records}");
    let records = records["id"].as_str().unwrap().to_string();
    let (status, out) = create(
        &app,
        "family",
        library("homevideo", "Family", &[(h.as_str(), "f")]),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{out}");
    let (status, concerts) = create(
        &app,
        "concerts",
        library("video", "Concerts", &[(h.as_str(), "c")]),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{concerts}");
    let concerts = concerts["id"].as_str().unwrap().to_string();
    let jobs = start_jobs(&st).await;
    // Finish indexing the three recordings before marking the journal
    // for the library edit and album removals. A queued video scan can
    // otherwise add its first tape events between either mark and read.
    let (status, report) = post(&app, "/api/v1/home-movies/scan").await;
    assert_eq!(status, StatusCode::OK, "{report}");
    assert_eq!(ids(&t.pool, "SELECT id FROM home_movies").await.len(), 3);
    let (status, report) = post(&app, "/api/v1/music/scan").await;
    assert_eq!(status, StatusCode::OK, "{report}");
    let albums = ids(&t.pool, "SELECT id FROM music_albums ORDER BY id").await;
    assert_eq!(albums.len(), 2);

    let (status, out) = edit(
        &app,
        &records,
        json!({"revision": 1, "definition": library("music", "Records", &[(m.as_str(), "a"), (m.as_str(), "a/Artist")])}),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "a folder inside another: {out}"
    );
    let (status, out) = edit(
        &app,
        &records,
        json!({"revision": 1, "definition": library("music", "Records", &[("/elsewhere", "")])}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "outside the mount: {out}");
    let (status, out) = edit(
        &app,
        &concerts,
        json!({"revision": 1, "definition": library("video", "Concerts", &[(h.as_str(), "f/sub")])}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "inside Family: {out}");
    assert!(out.to_string().contains("Family"), "{out}");

    // Folder a out, folder b in: the albums at the same place in b keep their ids.
    let mark = core_store::latest_event_id(&t.pool).await.unwrap();
    let slash = format!("{m}/");
    let (status, out) = edit(
        &app,
        &records,
        json!({"revision": 1, "definition": library("music", "Records", &[(slash.as_str(), "b")])}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(out["revision"], 2, "{out}");
    assert_eq!(
        definition(&t.pool, &records).await["destinations"],
        json!([{"root": m, "relative": "b"}])
    );
    let kept: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM defined_library_revisions WHERE library_id = $1 AND revision = 2",
    )
    .bind(&records)
    .fetch_one(&t.pool)
    .await
    .unwrap();
    assert_eq!(kept, 1, "the revision is kept");
    assert_eq!(kinds(&t.pool, mark).await, vec!["library_updated"]);
    let (status, report) = post(&app, "/api/v1/music/scan").await;
    assert_eq!(status, StatusCode::OK, "{report}");
    assert_eq!(
        (&report["added"], &report["removed"]),
        (&json!(0), &json!(0)),
        "{report}"
    );
    assert_eq!(
        ids(&t.pool, "SELECT id FROM music_albums ORDER BY id").await,
        albums
    );
    let roots: Vec<String> = sqlx::query_scalar("SELECT DISTINCT root FROM music_artists")
        .fetch_all(&t.pool)
        .await
        .unwrap();
    assert_eq!(roots, vec![format!("{m}/b")]);

    // Archived: its albums go at the next scan, each journaled.
    archive(&app, &records, 2).await;
    let mark = core_store::latest_event_id(&t.pool).await.unwrap();
    let (status, report) = post(&app, "/api/v1/music/scan").await;
    assert_eq!(status, StatusCode::OK, "{report}");
    assert_eq!(
        kinds(&t.pool, mark).await,
        vec!["album_removed", "album_removed"]
    );
    jobs.stop().await;
    t.drop_db().await;
}

/// S2, T3. An archived video library's recordings come back with their notes to a library of
/// either video type whose folder holds their file, written in the new library's folder; when
/// two archived libraries hold the same file, the lowest id comes back and the scans go on.
#[tokio::test]
async fn notes_follow_their_file_out_of_an_archived_library() {
    let Some(t) = TestDb::new("libtypes_notes_follow").await else {
        return;
    };
    let home = Folder::new("follow-home");
    home.file("f/Tapes/1986 - lake.mp4", 100);
    home.file("f/1990 - harbor.mp4", 200);
    home.file("g/Tapes/1995 - garden.mp4", 300);
    let h = home.root();
    let st = state_with(
        &t.pool,
        Journal::new(),
        &[
            ("SINGULARR_HOME_MOVIES_ROOT", h.as_str()),
            ("SINGULARR_VIDEOS_ROOT", h.as_str()),
        ],
    );
    let app = routes::router(st.clone());
    let (status, family) = create(
        &app,
        "family",
        library("homevideo", "Family", &[(h.as_str(), "f")]),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{family}");
    let family = family["id"].as_str().unwrap().to_string();
    let jobs = start_jobs(&st).await;
    let (status, report) = post(&app, "/api/v1/home-movies/scan").await;
    assert_eq!(status, StatusCode::OK, "{report}");
    let lake: i64 =
        sqlx::query_scalar("SELECT id FROM home_movies WHERE path = 'Tapes/1986 - lake.mp4'")
            .fetch_one(&t.pool)
            .await
            .unwrap();
    let (status, _, out) = call(
        &app,
        "PATCH",
        &format!("/api/v1/home-movies/{lake}"),
        OWNER,
        Some(&json!({"title": "At the lake", "notes": "Tape 4"}).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{out}");
    let at = |id: i64| {
        let pool = t.pool.clone();
        async move {
            sqlx::query_as::<_, (String, String, String, Option<String>)>(
                "SELECT library_id, root, path, annotation->>'notes' FROM home_movies WHERE id = $1",
            )
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };

    // Home videos archived, the same folder as other videos: the recordings and notes come back.
    archive(&app, &family, 1).await;
    let (status, clips) = create(
        &app,
        "clips",
        library("video", "Clips", &[(h.as_str(), "f")]),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{clips}");
    let clips = clips["id"].as_str().unwrap().to_string();
    let (status, report) = post(&app, "/api/v1/home-movies/scan").await;
    assert_eq!(status, StatusCode::OK, "{report}");
    assert_eq!(report["added"], 0, "{report}");
    assert_eq!(
        at(lake).await,
        (
            clips.clone(),
            format!("{h}/f"),
            "Tapes/1986 - lake.mp4".to_string(),
            Some("Tape 4".to_string())
        )
    );

    // Other videos archived, a subfolder as home videos: the path is the new folder's.
    archive(&app, &clips, 1).await;
    let (status, tapes) = create(
        &app,
        "tapes",
        library("homevideo", "Tapes", &[(h.as_str(), "f/Tapes")]),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{tapes}");
    let tapes = tapes["id"].as_str().unwrap().to_string();
    let (status, report) = post(&app, "/api/v1/home-movies/scan").await;
    assert_eq!(status, StatusCode::OK, "{report}");
    assert_eq!(
        at(lake).await,
        (
            tapes.clone(),
            format!("{h}/f/Tapes"),
            "1986 - lake.mp4".to_string(),
            Some("Tape 4".to_string())
        )
    );

    // Two archived libraries of either type held the same file: the lowest id comes back.
    let (g, g_tapes) = (format!("{h}/g"), format!("{h}/g/Tapes"));
    let old_home = folder_library(&t.pool, "homevideo", "Old home", &[g.as_str()]).await;
    let old_clips = folder_library(&t.pool, "video", "Old clips", &[g_tapes.as_str()]).await;
    sqlx::query(
        "UPDATE defined_libraries SET archived = true, revision = revision + 1 WHERE id = ANY($1)",
    )
    .bind(vec![old_home.clone(), old_clips.clone()])
    .execute(&t.pool)
    .await
    .unwrap();
    let insert = |library: String, root: String, path: &'static str, notes: &'static str| {
        let pool = t.pool.clone();
        async move {
            sqlx::query_scalar::<_, i64>(
                "INSERT INTO home_movies (library_id, root, path, size_bytes, read_title, annotation)
                 VALUES ($1, $2, $3, 300, 'Garden', jsonb_build_object('notes', $4::text)) RETURNING id",
            )
            .bind(library)
            .bind(root)
            .bind(path)
            .bind(notes)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    let first = insert(
        old_home.clone(),
        g.clone(),
        "Tapes/1995 - garden.mp4",
        "first",
    )
    .await;
    let second = insert(
        old_clips.clone(),
        g_tapes.clone(),
        "1995 - garden.mp4",
        "second",
    )
    .await;
    let (status, again) = create(
        &app,
        "again",
        library("homevideo", "Again", &[(h.as_str(), "g/Tapes")]),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{again}");
    let again = again["id"].as_str().unwrap().to_string();
    for _ in 0..2 {
        let (status, report) = post(&app, "/api/v1/home-movies/scan").await;
        assert_eq!(status, StatusCode::OK, "{report}");
    }
    assert_eq!(
        at(first).await,
        (
            again.clone(),
            g_tapes.clone(),
            "1995 - garden.mp4".to_string(),
            Some("first".to_string())
        )
    );
    assert_eq!(
        at(second).await.0,
        old_clips,
        "the other copy stays archived"
    );
    jobs.stop().await;
    t.drop_db().await;
}

async fn post_json(app: &axum::Router, path: &str, body: Value) -> (StatusCode, Value) {
    let (status, _, out) = call(app, "POST", path, OWNER, Some(&body.to_string())).await;
    (status, out)
}

/// S3, T2, nit a. A scan that would remove most of one folder of a library of several folders is
/// refused and shown with its folder and counts; Apply scan runs that library's scan once without
/// the refusal, as far as the count the owner confirmed: albums go, recordings are marked missing
/// and keep their notes. A folder that would lose more than confirmed is refused again.
#[tokio::test]
async fn a_refused_scan_is_shown_and_applied_once() {
    let Some(t) = TestDb::new("libtypes_refused").await else {
        return;
    };
    let music = Folder::new("refused-music");
    for n in 0..3 {
        music.file(&format!("a/Artist {n}/Album (2000)/01 - One.flac"), 10);
    }
    music.file("b/Other/Second (2001)/01 - Two.flac", 10);
    let home = Folder::new("refused-home");
    home.file("x/1986 - lake.mp4", 100);
    home.file("y/1990 - harbor.mp4", 200);
    let (m, h) = (music.root(), home.root());
    let (ma, mb, hx, hy) = (
        format!("{m}/a"),
        format!("{m}/b"),
        format!("{h}/x"),
        format!("{h}/y"),
    );
    let records = folder_library(&t.pool, "music", "Records", &[ma.as_str(), mb.as_str()]).await;
    let family = folder_library(&t.pool, "homevideo", "Family", &[hx.as_str(), hy.as_str()]).await;
    let st = state_with(
        &t.pool,
        Journal::new(),
        &[
            ("SINGULARR_MUSIC_ROOT", m.as_str()),
            ("SINGULARR_HOME_MOVIES_ROOT", h.as_str()),
        ],
    );
    let jobs = start_jobs(&st).await;
    let app = routes::router(st);
    let (status, report) = post(&app, "/api/v1/music/scan").await;
    assert_eq!(
        (status, &report["found"]),
        (StatusCode::OK, &json!(4)),
        "{report}"
    );

    // The second folder's share is gone: refused, shown, nothing removed.
    std::fs::remove_dir_all(music.0.join("b/Other")).unwrap();
    let (status, report) = post(&app, "/api/v1/music/scan").await;
    assert_ne!(status, StatusCode::OK, "{report}");
    assert_eq!(get_ok(&app, "/api/v1/music/albums").await["total"], 4);
    let r = row(&app, &records).await;
    assert_eq!(
        r["scanRefused"],
        json!({"folder": mb, "known": 1, "found": 0, "gone": 1}),
        "{r}"
    );
    let apply = format!("/api/v1/libraries/{records}/apply-scan");

    // Nit a. The share comes back with one more album and goes again while the dialog that said
    // 1 album is open: the folder would lose 2, and the apply of 1 is refused again.
    music.file("b/Other/Second (2001)/01 - Two.flac", 10);
    music.file("b/Other/Third (2002)/01 - Three.flac", 10);
    let (status, report) = post(&app, "/api/v1/music/scan").await;
    assert_eq!(
        (status, &report["found"]),
        (StatusCode::OK, &json!(5)),
        "{report}"
    );
    std::fs::remove_dir_all(music.0.join("b/Other")).unwrap();
    let (status, report) = post(&app, "/api/v1/music/scan").await;
    assert_ne!(status, StatusCode::OK, "{report}");
    let (status, out) = post_json(&app, &apply, json!({"gone": 1})).await;
    assert_eq!(status, StatusCode::CONFLICT, "more than confirmed: {out}");
    assert_eq!(get_ok(&app, "/api/v1/music/albums").await["total"], 5);
    let r = row(&app, &records).await;
    assert_eq!(
        r["scanRefused"],
        json!({"folder": mb, "known": 2, "found": 0, "gone": 2}),
        "{r}"
    );
    let (status, report) = post_json(&app, &apply, json!({"gone": 2})).await;
    assert_eq!(status, StatusCode::OK, "{report}");
    assert_eq!(report["removed"], 2, "{report}");
    assert_eq!(get_ok(&app, "/api/v1/music/albums").await["total"], 3);
    let r = row(&app, &records).await;
    assert!(
        r["scanRefused"].is_null() && r["scanError"].is_null(),
        "{r}"
    );
    let (status, report) = post(&app, "/api/v1/music/scan").await;
    assert_eq!(
        status,
        StatusCode::OK,
        "the next scan is ordinary: {report}"
    );

    // Recordings: the second folder empty; applied, its recording is missing with its notes.
    let (status, report) = post(&app, "/api/v1/home-movies/scan").await;
    assert_eq!(
        (status, &report["found"]),
        (StatusCode::OK, &json!(2)),
        "{report}"
    );
    let harbor: i64 =
        sqlx::query_scalar("SELECT id FROM home_movies WHERE path = '1990 - harbor.mp4'")
            .fetch_one(&t.pool)
            .await
            .unwrap();
    let (status, _, out) = call(
        &app,
        "PATCH",
        &format!("/api/v1/home-movies/{harbor}"),
        OWNER,
        Some(&json!({"notes": "Harbor day"}).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{out}");
    std::fs::remove_file(home.0.join("y/1990 - harbor.mp4")).unwrap();
    let (status, report) = post(&app, "/api/v1/home-movies/scan").await;
    assert_ne!(status, StatusCode::OK, "{report}");
    let r = row(&app, &family).await;
    assert_eq!(
        r["scanRefused"],
        json!({"folder": hy, "known": 1, "found": 0, "gone": 1}),
        "{r}"
    );
    let apply = format!("/api/v1/libraries/{family}/apply-scan");
    let (status, out) = post_json(&app, &apply, json!({"gone": 0})).await;
    assert_eq!(status, StatusCode::CONFLICT, "more than confirmed: {out}");
    assert_eq!(
        get_ok(&app, &format!("/api/v1/home-movies/{harbor}")).await["missing"],
        false
    );
    let (status, report) = post_json(&app, &apply, json!({"gone": 1})).await;
    assert_eq!(status, StatusCode::OK, "{report}");
    assert_eq!(report["removed"], 1, "{report}");
    let tape = get_ok(&app, &format!("/api/v1/home-movies/{harbor}")).await;
    assert_eq!(
        (&tape["missing"], &tape["notes"]),
        (&json!(true), &json!("Harbor day"))
    );
    let (status, out) = post_json(&app, &apply, json!({"gone": 1})).await;
    assert_eq!(status, StatusCode::CONFLICT, "nothing left to apply: {out}");
    jobs.stop().await;
    t.drop_db().await;
}

/// S4. At start, a music or home video mount that is read and holds a folder becomes a catalog
/// library when no library of its type exists, archived or not: once. Other videos never do.
#[tokio::test]
async fn a_mount_that_holds_folders_becomes_a_library_once() {
    let Some(t) = TestDb::new("libtypes_mount_library").await else {
        return;
    };
    let (music, home, videos) = (
        Folder::new("mount-music"),
        Folder::new("mount-home"),
        Folder::new("mount-videos"),
    );
    videos.file("Concerts/encore.mkv", 12);
    let (m, h, v) = (music.root(), home.root(), videos.root());
    let env = [
        ("SINGULARR_MUSIC_ROOT", m.as_str()),
        ("SINGULARR_HOME_MOVIES_ROOT", h.as_str()),
        ("SINGULARR_VIDEOS_ROOT", v.as_str()),
    ];
    let count = |sql: &'static str| {
        let pool = t.pool.clone();
        async move {
            sqlx::query_scalar::<_, i64>(sql)
                .fetch_one(&pool)
                .await
                .unwrap()
        }
    };
    // Empty mounts: no library.
    let st = state_with(&t.pool, Journal::new(), &env);
    start_jobs(&st).await.stop().await;
    assert_eq!(count("SELECT count(*) FROM defined_libraries").await, 0);

    music.file("Artist/Album (2000)/01 - One.flac", 10);
    home.file("Tapes/1986 - lake.mp4", 100);
    let st = state_with(&t.pool, Journal::new(), &env);
    let jobs = start_jobs(&st).await;
    let made: Vec<(String, String, Value)> = sqlx::query_as(
        "SELECT creation_key, id, definition FROM defined_libraries ORDER BY creation_key",
    )
    .fetch_all(&t.pool)
    .await
    .unwrap();
    let keys: Vec<&str> = made.iter().map(|(k, _, _)| k.as_str()).collect();
    assert_eq!(keys, ["mount:homevideo", "mount:music"]);
    assert_eq!(
        (
            &made[1].2["choices"]["displayName"],
            &made[1].2["choices"]["mode"],
            &made[1].2["destinations"]
        ),
        (
            &json!("Music"),
            &json!("catalog"),
            &json!([{"root": m, "relative": ""}])
        )
    );
    assert_eq!(made[0].2["choices"]["displayName"], "Home videos");
    assert_eq!(
        made[0].2["destinations"],
        json!([{"root": h, "relative": ""}])
    );
    assert_eq!(
        count("SELECT count(*) FROM events WHERE kind = 'library_created' AND actor = 'singularr'")
            .await,
        2
    );
    let app = routes::router(st);
    let (status, report) = post(&app, "/api/v1/music/scan").await;
    assert_eq!(
        (status, &report["found"]),
        (StatusCode::OK, &json!(1)),
        "{report}"
    );
    archive(&app, &made[1].1, 1).await;
    jobs.stop().await;

    // Archived, it is not made again.
    let st = state_with(&t.pool, Journal::new(), &env);
    start_jobs(&st).await.stop().await;
    assert_eq!(
        count("SELECT count(*) FROM defined_libraries WHERE definition->>'kind' = 'music'").await,
        1
    );
    assert_eq!(
        count("SELECT count(*) FROM defined_libraries WHERE definition->>'kind' = 'video'").await,
        0
    );
    t.drop_db().await;
}

/// The kinds of the libraries made at start, by creation key.
async fn made_kinds(pool: &PgPool) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT definition->>'kind' FROM defined_libraries
         WHERE creation_key LIKE 'mount:%' ORDER BY 1",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

/// R3. At start a mount is listed only for a type with no library: an installation that has
/// both libraries reads neither mount.
#[tokio::test]
async fn a_mount_is_listed_at_start_only_for_a_type_with_no_library() {
    let Some(t) = TestDb::new("libtypes_mount_asked_first").await else {
        return;
    };
    let (music, home) = (Folder::new("asked-music"), Folder::new("asked-home"));
    music.file("Artist/Album (2000)/01 - One.flac", 10);
    home.file("Tapes/1986 - lake.mp4", 100);
    let (m, h) = (music.root(), home.root());
    folder_library(&t.pool, "music", "Records", &[m.as_str()]).await;
    let st = state_with(
        &t.pool,
        Journal::new(),
        &[
            ("SINGULARR_MUSIC_ROOT", m.as_str()),
            ("SINGULARR_HOME_MOVIES_ROOT", h.as_str()),
        ],
    );
    let listed = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let list: folders::Lister = {
        let listed = listed.clone();
        Arc::new(move |path: &Path, _: bool| {
            listed.lock().unwrap().push(path.display().to_string());
            true
        })
    };
    let adopt = || {
        folders::adopt_mounts_with(
            &t.pool,
            &st.journal,
            &st.config,
            list.clone(),
            folders::LIST_LIMIT,
        )
    };
    let made = adopt().await.unwrap();
    assert_eq!(made.len(), 1, "{made:?}");
    assert_eq!(made_kinds(&t.pool).await, ["homevideo"]);
    assert_eq!(
        *listed.lock().unwrap(),
        [h.as_str()],
        "the music mount is not read"
    );
    assert!(adopt().await.unwrap().is_empty());
    assert_eq!(
        *listed.lock().unwrap(),
        [h.as_str()],
        "neither mount is read"
    );
    t.drop_db().await;
}

/// R3. A mount that never answers (a hard network mount whose server is down) is given up at
/// start after the limit: the start goes on, and the other mount becomes its library.
#[tokio::test]
async fn a_mount_that_never_answers_does_not_hold_the_start() {
    let Some(t) = TestDb::new("libtypes_mount_hangs").await else {
        return;
    };
    let (music, home) = (Folder::new("hangs-music"), Folder::new("hangs-home"));
    music.file("Artist/Album (2000)/01 - One.flac", 10);
    home.file("Tapes/1986 - lake.mp4", 100);
    let (m, h) = (music.root(), home.root());
    let st = state_with(
        &t.pool,
        Journal::new(),
        &[
            ("SINGULARR_MUSIC_ROOT", m.as_str()),
            ("SINGULARR_HOME_MOVIES_ROOT", h.as_str()),
        ],
    );
    // The music mount's listing waits until the test lets it go.
    let (release, held) = std::sync::mpsc::channel::<()>();
    let held = std::sync::Mutex::new(held);
    let hung = PathBuf::from(&m);
    let list: folders::Lister = Arc::new(move |path: &Path, _: bool| {
        if path == hung.as_path() {
            let _ = held.lock().unwrap().recv();
            return false;
        }
        true
    });
    let started = Instant::now();
    let made = tokio::time::timeout(
        Duration::from_secs(5),
        folders::adopt_mounts_with(
            &t.pool,
            &st.journal,
            &st.config,
            list,
            Duration::from_millis(300),
        ),
    )
    .await;
    drop(release);
    let made = made
        .expect("the start waited on a mount that never answers")
        .unwrap();
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(made.len(), 1, "{made:?}");
    assert_eq!(made_kinds(&t.pool).await, ["homevideo"]);
    t.drop_db().await;
}

/// R4. A mount that is, holds or lies in an active library's folder becomes no library at start.
/// The reviewer's sequence: other videos at `<mount>/Concerts` while no home video library
/// exists, then a start with the home video and other video mounts one folder. The other videos
/// library keeps its recording and its notes, and no file is a recording twice.
#[tokio::test]
async fn a_mount_over_another_library_s_folder_becomes_no_library() {
    let Some(t) = TestDb::new("libtypes_mount_overlap").await else {
        return;
    };
    let media = Folder::new("mount-overlap");
    media.file("Concerts/encore.mkv", 12);
    media.file("Family/1986 - lake.mp4", 100);
    let v = media.root();
    let env = [
        ("SINGULARR_HOME_MOVIES_ROOT", v.as_str()),
        ("SINGULARR_VIDEOS_ROOT", v.as_str()),
    ];
    let st = state_with(&t.pool, Journal::new(), &env);
    let app = routes::router(st.clone());
    let (status, videos) = create(
        &app,
        "videos",
        library("video", "Videos", &[(v.as_str(), "Concerts")]),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{videos}");
    let videos = videos["id"].as_str().unwrap().to_string();
    let jobs = start_jobs(&st).await;
    assert!(
        made_kinds(&t.pool).await.is_empty(),
        "no home video library over Videos' folder"
    );
    let (status, report) = post(&app, "/api/v1/home-movies/scan").await;
    assert_eq!(
        (status, &report["found"]),
        (StatusCode::OK, &json!(1)),
        "{report}"
    );
    let encore: i64 = sqlx::query_scalar("SELECT id FROM home_movies WHERE path = 'encore.mkv'")
        .fetch_one(&t.pool)
        .await
        .unwrap();
    let (status, _, out) = call(
        &app,
        "PATCH",
        &format!("/api/v1/home-movies/{encore}"),
        OWNER,
        Some(&json!({"notes": "Encore"}).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{out}");
    jobs.stop().await;

    // Started again: still no library over it, and the scan keeps the recording as it was.
    let st = state_with(&t.pool, Journal::new(), &env);
    let jobs = start_jobs(&st).await;
    let app = routes::router(st);
    assert!(made_kinds(&t.pool).await.is_empty());
    let (status, report) = post(&app, "/api/v1/home-movies/scan").await;
    assert_eq!(status, StatusCode::OK, "{report}");
    let rows: Vec<(i64, String, bool, Option<String>)> = sqlx::query_as(
        "SELECT id, library_id, missing_since IS NULL, annotation->>'notes' FROM home_movies",
    )
    .fetch_all(&t.pool)
    .await
    .unwrap();
    assert_eq!(rows, [(encore, videos, true, Some("Encore".to_string()))]);
    jobs.stop().await;
    t.drop_db().await;
}

/// R4. Folders that overlap in the data (as a start before that check could leave them): each
/// library with such a folder fails its scan and changes nothing. No folder is left out of a walk
/// while its recordings stay known.
#[tokio::test]
async fn overlapping_folders_in_the_data_fail_their_scans_and_change_nothing() {
    let Some(t) = TestDb::new("libtypes_overlap_data").await else {
        return;
    };
    let media = Folder::new("overlap-data");
    media.file("Concerts/encore.mkv", 12);
    media.file("Family/1986 - lake.mp4", 100);
    let empty = Folder::new("overlap-data-home");
    let (v, e) = (media.root(), empty.root());
    let concerts = format!("{v}/Concerts");
    let videos = folder_library(&t.pool, "video", "Videos", &[concerts.as_str()]).await;
    let st = state_with(
        &t.pool,
        Journal::new(),
        &[
            ("SINGULARR_HOME_MOVIES_ROOT", e.as_str()),
            ("SINGULARR_VIDEOS_ROOT", v.as_str()),
        ],
    );
    let jobs = start_jobs(&st).await;
    let app = routes::router(st);
    let (status, report) = post(&app, "/api/v1/home-movies/scan").await;
    assert_eq!(
        (status, &report["found"]),
        (StatusCode::OK, &json!(1)),
        "{report}"
    );
    sqlx::query("UPDATE home_movies SET annotation = '{\"notes\": \"Encore\"}'")
        .execute(&t.pool)
        .await
        .unwrap();
    jobs.stop().await;

    // A home video library for the whole mount, over Videos' folder.
    let family = folder_library(&t.pool, "homevideo", "Family", &[v.as_str()]).await;
    let kept = |pool: PgPool| async move {
        sqlx::query_as::<_, (String, String, String, bool, Option<String>)>(
            "SELECT library_id, root, path, missing_since IS NULL, annotation->>'notes'
             FROM home_movies ORDER BY id",
        )
        .fetch_all(&pool)
        .await
        .unwrap()
    };
    let before = kept(t.pool.clone()).await;
    assert_eq!(
        before,
        [(
            videos.clone(),
            concerts.clone(),
            "encore.mkv".to_string(),
            true,
            Some("Encore".to_string())
        )]
    );
    let st = state_with(
        &t.pool,
        Journal::new(),
        &[
            ("SINGULARR_HOME_MOVIES_ROOT", v.as_str()),
            ("SINGULARR_VIDEOS_ROOT", v.as_str()),
        ],
    );
    let jobs = start_jobs(&st).await;
    let app = routes::router(st);
    let (status, report) = post(&app, "/api/v1/home-movies/scan").await;
    assert_ne!(status, StatusCode::OK, "{report}");
    assert_eq!(
        kept(t.pool.clone()).await,
        before,
        "the scans changed nothing"
    );
    for (id, other) in [(&family, "Videos"), (&videos, "Family")] {
        let r = row(&app, id).await;
        let error = r["scanError"].as_str().unwrap_or_default();
        assert!(error.contains(other), "{id} names {other}: {r}");
    }
    jobs.stop().await;
    t.drop_db().await;
}

/// R5. An edit that takes one folder out of a home video library and adds another moves no
/// recording: a file of the same name in the new folder, of another size, is a new recording, and
/// the notes stay with the old one, missing with its folder.
#[tokio::test]
async fn an_edit_moves_no_recording_to_a_file_of_the_same_name() {
    let Some(t) = TestDb::new("libtypes_edit_recordings").await else {
        return;
    };
    let home = Folder::new("edit-recordings");
    home.file("Camcorder 2009/00001.MTS", 100);
    home.file("Camcorder 2011/00001.MTS", 200);
    let h = home.root();
    let st = state_with(
        &t.pool,
        Journal::new(),
        &[("SINGULARR_HOME_MOVIES_ROOT", h.as_str())],
    );
    let app = routes::router(st.clone());
    let (status, camcorder) = create(
        &app,
        "camcorder",
        library("homevideo", "Camcorder", &[(h.as_str(), "Camcorder 2009")]),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{camcorder}");
    let camcorder = camcorder["id"].as_str().unwrap().to_string();
    let jobs = start_jobs(&st).await;
    let (status, report) = post(&app, "/api/v1/home-movies/scan").await;
    assert_eq!(status, StatusCode::OK, "{report}");
    let old: i64 = sqlx::query_scalar("SELECT id FROM home_movies")
        .fetch_one(&t.pool)
        .await
        .unwrap();
    let (status, _, out) = call(
        &app,
        "PATCH",
        &format!("/api/v1/home-movies/{old}"),
        OWNER,
        Some(&json!({"notes": "Wedding, 2009"}).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{out}");
    let (status, out) = edit(
        &app,
        &camcorder,
        json!({"revision": 1, "definition": library("homevideo", "Camcorder", &[(h.as_str(), "Camcorder 2011")])}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{out}");
    let (status, report) = post(&app, "/api/v1/home-movies/scan").await;
    assert_eq!(status, StatusCode::OK, "{report}");
    let rows: Vec<(i64, String, i64, bool, Option<String>)> = sqlx::query_as(
        "SELECT id, root, size_bytes, missing_since IS NOT NULL, annotation->>'notes'
         FROM home_movies ORDER BY id",
    )
    .fetch_all(&t.pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(
        rows[0],
        (
            old,
            format!("{h}/Camcorder 2009"),
            100,
            true,
            Some("Wedding, 2009".to_string())
        )
    );
    assert_eq!(
        (&rows[1].1, rows[1].2, rows[1].3, &rows[1].4),
        (&format!("{h}/Camcorder 2011"), 200, false, &None)
    );
    jobs.stop().await;
    t.drop_db().await;
}

/// S5. A folder outside its kind's mount, or replaced by a link, fails its library's scan: its
/// albums stay as they were and its covers are not served.
#[tokio::test]
async fn a_folder_outside_its_mount_or_now_a_link_fails_its_scan() {
    let Some(t) = TestDb::new("libtypes_mount_check").await else {
        return;
    };
    let music = Folder::new("check-music");
    music.file("a/Artist/Album (2000)/01 - One.flac", 10);
    music.file("a/Artist/Album (2000)/cover.jpg", 4);
    music.file("b/Other/Second (2001)/01 - Two.flac", 10);
    music.file("elsewhere/Someone/Third (2002)/01 - Three.flac", 10);
    let m = music.root();
    let a = format!("{m}/a");
    let records = folder_library(&t.pool, "music", "Records", &[a.as_str()]).await;
    let under =
        |mount: &str| state_with(&t.pool, Journal::new(), &[("SINGULARR_MUSIC_ROOT", mount)]);
    let st = under(&m);
    let jobs = start_jobs(&st).await;
    let app = routes::router(st);
    let (status, report) = post(&app, "/api/v1/music/scan").await;
    assert_eq!(
        (status, &report["found"]),
        (StatusCode::OK, &json!(1)),
        "{report}"
    );
    let album = ids(&t.pool, "SELECT id FROM music_albums").await;
    let cover = format!("/api/v1/music/albums/{}/cover", album[0]);
    let (status, _, _) = call(&app, "GET", &cover, OWNER, None).await;
    assert_eq!(status, StatusCode::OK);
    jobs.stop().await;

    // The mount narrowed to another folder: Records' folder is outside it.
    let st = under(&format!("{m}/b"));
    let jobs = start_jobs(&st).await;
    let app = routes::router(st);
    let (status, report) = post(&app, "/api/v1/music/scan").await;
    assert_ne!(status, StatusCode::OK, "{report}");
    assert_eq!(ids(&t.pool, "SELECT id FROM music_albums").await, album);
    let (status, _, _) = call(&app, "GET", &cover, OWNER, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(row(&app, &records).await["scanError"].is_string());
    jobs.stop().await;

    // Under its mount again, the folder is now a link to another folder.
    #[cfg(unix)]
    {
        std::fs::rename(music.0.join("a"), music.0.join("a-old")).unwrap();
        std::os::unix::fs::symlink(music.0.join("elsewhere"), music.0.join("a")).unwrap();
        let st = under(&m);
        let jobs = start_jobs(&st).await;
        let app = routes::router(st);
        let (status, report) = post(&app, "/api/v1/music/scan").await;
        assert_ne!(status, StatusCode::OK, "{report}");
        assert_eq!(ids(&t.pool, "SELECT id FROM music_albums").await, album);
        let (status, _, _) = call(&app, "GET", &cover, OWNER, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        jobs.stop().await;
    }
    t.drop_db().await;
}

/// T5. A media server section's page finds each file's notes by the end of its path, among the
/// home video libraries only: two files of one name in two folders each get their own.
#[tokio::test]
async fn a_section_page_finds_each_file_s_notes_by_its_path() {
    let Some(t) = TestDb::new("libtypes_section_notes").await else {
        return;
    };
    let p = &t.pool;
    sqlx::raw_sql(
        "INSERT INTO engine_state (engine, kind) VALUES ('plex', 'plex') ON CONFLICT DO NOTHING;
         INSERT INTO libraries (id, name, kind, integration, section_key, machine_id, locations)
         VALUES ('plex-5', 'Home Movies', 'homevideo', 'plex', '5', 'machine-a', '{/plexmedia/home}');",
    )
    .execute(p)
    .await
    .unwrap();
    let family = folder_library(p, "homevideo", "Family", &["/media/family"]).await;
    let clips = folder_library(p, "video", "Clips", &["/media/clips"]).await;
    let tape = move |library: String,
                     root: &'static str,
                     path: &'static str,
                     title: &'static str| async move {
        sqlx::query_scalar::<_, i64>(
            "INSERT INTO home_movies (library_id, root, path, size_bytes, read_title, annotation)
             VALUES ($1, $2, $3, 10, 'tape', jsonb_build_object('title', $4::text)) RETURNING id",
        )
        .bind(library)
        .bind(root)
        .bind(path)
        .bind(title)
        .fetch_one(p)
        .await
        .unwrap()
    };
    let first = tape(family.clone(), "/media/family", "2001/tape.mp4", "First").await;
    let second = tape(family.clone(), "/media/family", "2002/tape.mp4", "Second").await;
    tape(clips, "/media/clips", "clip.mp4", "Clip").await;
    let recorded = Recorded::new();
    recorded.answer(
        Method::Get,
        &format!("{PLEX}/library/sections/5/all?includeGuids=1&type=1"),
        200,
        r#"{"MediaContainer": {"size": 3, "totalSize": 3, "Metadata": [
            {"ratingKey": "1", "title": "tape", "Media": [{"Part": [{"file": "/plexmedia/home/2001/tape.mp4", "size": 10}]}]},
            {"ratingKey": "2", "title": "tape", "Media": [{"Part": [{"file": "/plexmedia/home/2002/tape.mp4", "size": 10}]}]},
            {"ratingKey": "3", "title": "clip", "Media": [{"Part": [{"file": "/plexmedia/home/clip.mp4", "size": 10}]}]}]}}"#,
    );
    let app = routes::router(state_on(
        p,
        Journal::new(),
        &[("PLEX_URL", PLEX), ("PLEX_TOKEN", "plex-token")],
        recorded,
    ));
    let page = get_ok(&app, "/api/v1/library/videos?id=plex-5").await;
    let of = |id: &str| {
        page["recordings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == id)
            .cloned()
            .unwrap_or_else(|| panic!("{id} in {page}"))
    };
    assert_eq!(
        (&of("video-1")["tape"], &of("video-1")["title"]),
        (&json!(first), &json!("First"))
    );
    assert_eq!(
        (&of("video-2")["tape"], &of("video-2")["title"]),
        (&json!(second), &json!("Second"))
    );
    assert!(
        of("video-3")["tape"].is_null(),
        "other videos' notes are not a section's"
    );
    t.drop_db().await;
}

/// Read only a current recording. Nothing from the media file is stored in its notes.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn indexed_video_details_require_the_current_file_and_library() {
    use super::native_import::{template, video};
    if template().is_none() {
        return;
    }
    let Some(t) = TestDb::new("video_read").await else {
        return;
    };
    let root = Folder::new("read-video");
    let path = root.0.join("Family/Holiday (1986).mkv");
    video(&root.0.join("Family/Holiday.S01E01.mkv"));
    video(&path);
    root.file("Family/Broken.mkv", 16);
    let family = folder_library(
        &t.pool,
        "homevideo",
        "Family",
        &[&format!("{}/Family", root.root())],
    )
    .await;
    let st = state_with(
        &t.pool,
        Journal::new(),
        &[("SINGULARR_HOME_MOVIES_ROOT", &root.root())],
    );
    let jobs = start_jobs(&st).await;
    let (key, _) = granted(&st, "Read", vec![Grant::only(Area::Library, &[])]).await;
    let app = routes::router(st);
    let (status, report) = post(&app, "/api/v1/home-movies/scan").await;
    assert_eq!(status, StatusCode::OK, "{report}");
    jobs.stop().await;
    let id = |name: &'static str| {
        sqlx::query_scalar::<_, i64>("SELECT id FROM home_movies WHERE path=$1")
            .bind(name)
            .fetch_one(&t.pool)
    };
    let tape = id("Holiday (1986).mkv").await.unwrap();
    let uri = format!("/api/v1/home-movies/{tape}/facts");
    let (status, _, facts) = call(&app, "GET", &uri, OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{facts}");
    assert_eq!(facts["width"], 320);
    assert_eq!(facts["height"], 240);
    assert_eq!(facts["codec"], "ffv1");
    assert_eq!(facts["audioTracks"], 1);
    assert_eq!(facts["subtitleTracks"], 0);
    assert_eq!(facts["durationSeconds"], 1.0);
    assert!(!facts.to_string().contains(&root.root()));
    assert_eq!(facts["flows"], json!([]));
    let absent = root.0.join("absent-flows");
    let unreadable = routes::router(state_with(
        &t.pool,
        Journal::new(),
        &[
            ("SINGULARR_HOME_MOVIES_ROOT", &root.root()),
            ("SINGULARR_FLOWS", absent.to_str().unwrap()),
        ],
    ));
    let (status, _, no_flows) = call(&unreadable, "GET", &uri, OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{no_flows}");
    assert_eq!(no_flows["audioTracks"], 1);
    assert_eq!(no_flows.get("flows"), Some(&serde_json::Value::Null));
    for (key, selector) in [
        (
            "matching",
            format!(
                "applies = {{ libraries = [\"{family}\"], height = {{ max = 240 }}, container = [\"mkv\"] }}"
            ),
        ),
        (
            "different",
            "applies = { libraries = [\"another\"] }".into(),
        ),
        ("manager", "managers = [\"movies\"]".into()),
        ("folder", "managers = []".into()),
        (
            "cinema",
            r#"applies = { file = { kind = ["Movie", "Episode"] } }"#.into(),
        ),
        (
            "measured",
            r#"applies = { file = { resolution = ["480p"], audio_codec = ["Flac"] } }"#.into(),
        ),
        ("large", "applies = { height = { min = 720 } }".into()),
    ] {
        let text = format!(
            r#"
[flow]
key = "{key}"
name = "Check {key}"
{selector}

[[step]]
kind = "verify"
health = "quick"

[output]
to = "check_only"
"#
        );
        let flow = singularr_core::flow::Flow::from_toml(&text).unwrap();
        singularr::processing::flows::save(&t.pool, &Journal::new(), &flow, "saved", "owner")
            .await
            .unwrap();
    }
    for (key, output) in [
        ("shrink", json!({"to":"in_place"})),
        (
            "deliver",
            json!({"to":"folder","folder":"/media/export","remove_source":true}),
        ),
        ("handoff", json!({"to":"manager"})),
    ] {
        let mut steps = vec![json!({"kind":"video","codec":"hevc","quality":{"cq":23}})];
        if key == "shrink" {
            steps.insert(
                0,
                json!({"kind":"check","when":{"file":{"max_size_gb":1.0}},
                "then":"skip","reason":"At most 1 GiB"}),
            );
        }
        let flow = singularr_core::flow::Flow::from_json(json!({
            "key":key, "name":key, "steps":steps, "output":output
        }))
        .unwrap();
        singularr::processing::flows::save(&t.pool, &Journal::new(), &flow, "saved", "owner")
            .await
            .unwrap();
    }
    let (status, _, result) = call(&app, "GET", &uri, OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{result}");
    let plans = result["flows"].as_array().unwrap();
    let episode_uri = format!(
        "/api/v1/home-movies/{}/facts",
        id("Holiday.S01E01.mkv").await.unwrap()
    );
    let (status, _, other) = call(&app, "GET", &episode_uri, OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{other}");
    for recording in [&result, &other] {
        let matched = recording["flows"].as_array().unwrap();
        assert!(
            matched
                .iter()
                .any(|p| p["key"] == "measured" && p["outcome"] == "match")
                && !matched.iter().any(|p| p["key"] == "cinema"),
            "{recording}"
        );
    }
    assert_eq!(plans.len(), 6, "{result}");
    for (key, outcome, target, recycles) in [
        ("shrink", "skip", "in_place", true),
        ("deliver", "match", "folder", true),
        ("handoff", "manager_required", "manager", false),
    ] {
        let plan = plans.iter().find(|p| p["key"] == key).unwrap();
        assert_eq!(plan["outcome"], outcome, "{plan}");
        assert_eq!(plan["output"], target);
        assert_eq!(plan["recycles"], recycles);
    }
    assert!(!result.to_string().contains("/media/export"));
    assert!(plans.iter().all(|row| row.get("placement").is_none()));
    let check = format!("{uri}?checkFlow=deliver");
    let (status, _, checked) = call(&app, "GET", &check, OWNER, None).await;
    assert_eq!(status, StatusCode::OK, "{checked}");
    assert!(!checked.to_string().contains("/media/export"));
    assert!(!checked.to_string().contains(&root.root()));
    for row in checked["flows"].as_array().unwrap() {
        if row["key"] == "deliver" {
            assert_eq!(row["placement"], "flow_needs_update", "{row}");
        } else {
            assert!(row.get("placement").is_none(), "{row}");
        }
    }
    assert_eq!(
        call(
            &app,
            "GET",
            &check,
            &[("authorization", key.as_str())],
            None
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM processing_runs")
            .fetch_one(&t.pool)
            .await
            .unwrap(),
        0
    );
    for name in ["Check matching", "Check folder"] {
        let plan = plans.iter().find(|p| p["name"] == name).unwrap();
        assert_eq!(plan["output"], "check_only");
        assert_eq!(plan["outcome"], "match");
    }
    assert!(!result.to_string().contains(&root.root()));
    assert_eq!(
        std::fs::read(&path).unwrap(),
        std::fs::read(template().unwrap()).unwrap()
    );
    let as_key = [("authorization", key.as_str())];
    let (status, _, denied) = call(&app, "GET", &uri, &as_key, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        denied["detail"],
        "Only the owner may read recording media details."
    );
    assert_eq!(
        call(&app, "GET", "/api/v1/home-movies/-1/facts", OWNER, None)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    let invalid = format!(
        "/api/v1/home-movies/{}/facts",
        id("Broken.mkv").await.unwrap()
    );
    assert_eq!(
        call(&app, "GET", &invalid, OWNER, None).await.0,
        StatusCode::BAD_REQUEST
    );
    let read = || call(&app, "GET", &uri, OWNER, None);
    std::fs::rename(&path, path.with_extension("saved")).unwrap();
    assert_eq!(read().await.0, StatusCode::NOT_FOUND);
    std::os::unix::fs::symlink(path.with_extension("saved"), &path).unwrap();
    assert_eq!(read().await.0, StatusCode::NOT_FOUND);
    std::fs::remove_file(&path).unwrap();
    std::fs::rename(path.with_extension("saved"), &path).unwrap();
    sqlx::query("UPDATE home_movies SET size_bytes=size_bytes+1 WHERE id=$1")
        .bind(tape)
        .execute(&t.pool)
        .await
        .unwrap();
    assert_eq!(read().await.0, StatusCode::NOT_FOUND);
    sqlx::query("UPDATE home_movies SET size_bytes=size_bytes-1 WHERE id=$1")
        .bind(tape)
        .execute(&t.pool)
        .await
        .unwrap();
    let move_folder = |folder: &'static str| {
        sqlx::query(
            "UPDATE defined_libraries SET definition=jsonb_set(definition, '{destinations,0,root}', to_jsonb($1::text)), revision=revision+1 WHERE id=$2",
        )
        .bind(format!("{}/{folder}", root.root()))
        .bind(&family)
        .execute(&t.pool)
    };
    move_folder("Moved").await.unwrap();
    assert_eq!(read().await.0, StatusCode::NOT_FOUND);
    move_folder("Family").await.unwrap();
    assert_eq!(read().await.0, StatusCode::OK);
    sqlx::query("UPDATE home_movies SET modified_at=modified_at - interval '1 second' WHERE id=$1")
        .bind(tape)
        .execute(&t.pool)
        .await
        .unwrap();
    assert_eq!(read().await.0, StatusCode::NOT_FOUND);
    sqlx::query("UPDATE home_movies SET modified_at=modified_at + interval '1 second' WHERE id=$1")
        .bind(tape)
        .execute(&t.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE defined_libraries SET archived=true, revision=revision+1 WHERE id=$1")
        .bind(&family)
        .execute(&t.pool)
        .await
        .unwrap();
    assert_eq!(read().await.0, StatusCode::NOT_FOUND);
    t.drop_db().await;
}
