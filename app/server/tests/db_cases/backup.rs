//! Backups (`singularr::backup`): a seeded workspace backed up, restored into an empty database
//! and checked, with the PostgreSQL 18 tools of the check stage (SINGULARR_PG_BIN, else
//! /usr/lib/postgresql/18/bin). The tools run through wrappers that note their arguments.
use super::*;
use axum::http::HeaderMap;
use singularr::backup::{self, Setup, Verdict, manifest};
use singularr_platform::credentials::{CredentialKey, KeyPlace};
use singularr_platform::signin::{self, SignIn, password::Hashing, totp};
use std::net::IpAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// The connection key in force in these tests, and another one.
const KEY: &str = "5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a";
const OTHER_KEY: &str = "a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5";

/// A row committed by another session after the snapshot of a backup and before its dump reads.
const AFTER_SNAPSHOT: &str = "INSERT INTO plays (server, kind, title, started_at) VALUES ($$plex$$, $$movie$$, $$After the snapshot$$, now())";

/// The folder of the real `pg_dump`, `pg_restore` and `psql`.
fn real_bin() -> PathBuf {
    std::env::var_os("SINGULARR_PG_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/usr/lib/postgresql/18/bin"))
}

/// The password of the logins that back up and restore over TCP. The gate sets a new one for
/// each run and checks that the server's log never holds it (tools/gate.sh).
fn backup_password() -> String {
    std::env::var("SINGULARR_TEST_BACKUP_PASSWORD")
        .unwrap_or_else(|_| "backup-password-of-the-tests".to_string())
}

/// `pg_dump` and `pg_restore` that note each call's arguments in `args.txt`, whether PGPASSWORD
/// was set and whether this process's SINGULARR_TEST_DATABASE_URL reached them, then run the
/// real program. With `after_snapshot`, a dump of a snapshot first has psql run that SQL as its
/// login: after the snapshot, before the dump reads it, its output kept out of the dump (pg_dump's
/// standard output is the dump). A load (a run of `pg_restore` that is not
/// `--version`) runs the shell lines `before_load` first and `after_load` once the real program
/// has loaded.
struct Tools(Folder);

impl Tools {
    fn new(tag: &str, after_snapshot: Option<&str>) -> Tools {
        Tools::with(tag, after_snapshot, "", "")
    }

    fn with(tag: &str, after_snapshot: Option<&str>, before_load: &str, after_load: &str) -> Tools {
        let folder = Folder::new(tag);
        let real = real_bin();
        let log = folder.0.join("args.txt");
        for program in ["pg_dump", "pg_restore"] {
            let mut script = format!(
                "#!/bin/sh\nprintf '%s\\n' \"{program} $*\" >> '{log}'\nif [ -n \"$PGPASSWORD\" ]; then echo '{program}: PGPASSWORD set' >> '{log}'; fi\nif [ -n \"$SINGULARR_TEST_DATABASE_URL\" ]; then echo '{program}: SINGULARR_TEST_DATABASE_URL set' >> '{log}'; fi\ncase \"$*\" in *--version*) exec '{real}/{program}' \"$@\" ;; esac\n",
                log = log.display(),
                real = real.display()
            );
            if let (true, Some(sql)) = (program == "pg_dump", after_snapshot) {
                script += &format!(
                    "case \"$*\" in *--snapshot=*) '{real}/psql' -X -q -v ON_ERROR_STOP=1 -c '{sql}' >&2 || exit 9 ;; esac\n",
                    real = real.display()
                );
            }
            if program == "pg_restore" {
                script += &format!(
                    "{before_load}\n'{}/pg_restore' \"$@\" || exit $?\n{after_load}\nexit 0\n",
                    real.display()
                );
            } else {
                script += &format!("exec '{}/{program}' \"$@\"\n", real.display());
            }
            let path = folder.0.join(program);
            std::fs::write(&path, script).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        Tools(folder)
    }

    fn args(&self) -> String {
        std::fs::read_to_string(self.0.0.join("args.txt")).unwrap_or_default()
    }
}

/// The test server's database `name` as its superuser, over the server's socket.
fn url_of(name: &str) -> String {
    let url = std::env::var("SINGULARR_TEST_DATABASE_URL").unwrap();
    let base = url.rsplit_once('/').map(|(b, _)| b).unwrap_or(&url);
    format!("{base}/{name}")
}

/// The test server's database `db` as `login` with `password`, over TCP.
fn tcp_url(db: &str, login: &str, password: &str) -> String {
    let o = over_tcp(db, login, password);
    format!(
        "postgres://{login}:{password}@{}:{}/{db}",
        o.get_host(),
        o.get_port()
    )
}

fn setup_for(url: String, out: &Folder, tools: &Tools, keys: &Folder, key: &str) -> Setup {
    Setup {
        database_url: url,
        dir: out.0.clone(),
        pg_bin: Some(tools.0.0.clone()),
        data_dir: keys.0.clone(),
        connection_key: Some(key.to_string()),
    }
}

fn key_of(keys: &Folder, hex: &str) -> CredentialKey {
    CredentialKey::load(&keys.0, Some(hex), false).unwrap()
}

/// A listener at the address the seeded integrations name: it counts who connects.
struct Listener(std::net::TcpListener);

impl Listener {
    fn new() -> Listener {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.set_nonblocking(true).unwrap();
        Listener(l)
    }

    fn url(&self) -> String {
        format!("http://{}", self.0.local_addr().unwrap())
    }

    /// The connections made to it so far.
    fn connections(&self) -> usize {
        let mut n = 0;
        while self.0.accept().is_ok() {
            n += 1;
        }
        n
    }
}

/// A saved Plex connection with its sealed token, a native indexer with its sealed key and a
/// sealed release link of that indexer, each sealed with `key` and naming `at`.
async fn seed_sealed(pool: &PgPool, key: &CredentialKey, at: &str) {
    let installation: String =
        sqlx::query_scalar("SELECT installation::text FROM plex_connection WHERE singleton")
            .fetch_one(pool)
            .await
            .unwrap();
    let manager = singularr::engines::manager_connection::Saved {
        installation: installation.clone(),
        manager: "catalog".into(),
        kind: "radarr".into(),
        endpoint: at.into(),
        display_name: None,
        revision: 1,
        sealed_key: vec![],
    };
    let secret = key
        .seal(manager.context().as_bytes(), b"fixture-manager-key")
        .unwrap();
    sqlx::query("INSERT INTO manager_connections(manager,kind,endpoint,revision,sealed_key) VALUES('catalog','radarr',$1,1,$2)")
        .bind(at).bind(secret).execute(pool).await.unwrap();
    let context = singularr::engines::connection::token_context(&installation, at, 1);
    let token = key
        .seal(context.as_bytes(), b"plex-token-of-the-backup")
        .unwrap();
    sqlx::query(
        "UPDATE plex_connection SET endpoint = $1, sealed_token = $2, revision = 1 WHERE singleton",
    )
    .bind(at)
    .bind(token)
    .execute(pool)
    .await
    .unwrap();
    let mut service = singularr::engines::service_connection::Saved {
        installation: installation.clone(),
        service: "whisper".into(),
        address: Some(at.into()),
        account: None,
        model: None,
        revision: 1,
        sealed: None,
    };
    let context = service.context();
    let sealed = key.seal(context.as_bytes(), br#"{"key":"whisper-key"}"#);
    service.sealed = Some(sealed.unwrap());
    sqlx::query("INSERT INTO service_connections(service,address,revision,sealed) VALUES('whisper',$1,1,$2)")
        .bind(at).bind(&service.sealed).execute(pool).await.unwrap();
    // The signing key of the devices, sealed as its owner seals it.
    let public = "B".repeat(87);
    let context = singularr::notify::push_key::context(&installation, &public);
    let sealed = key.seal(context.as_bytes(), b"push-signing-key-of-the-backup");
    sqlx::query("INSERT INTO push_signing_key(public_key,sealed) VALUES($1,$2)")
        .bind(&public)
        .bind(sealed.unwrap())
        .execute(pool)
        .await
        .unwrap();
    let endpoint = format!("{at}/api");
    let (id, revision): (String, i64) = sqlx::query_as(
        "INSERT INTO native_indexers (name, protocol, endpoint) VALUES ('Backup indexer', 'torznab', $1)
         RETURNING id::text, revision",
    )
    .bind(&endpoint)
    .fetch_one(pool)
    .await
    .unwrap();
    let context = singularr::engines::feeds::key_context(&id, revision, "torznab", &endpoint);
    let sealed = key.seal(context.as_bytes(), b"indexer-key").unwrap();
    sqlx::query("UPDATE native_indexers SET sealed_key = $2 WHERE id::text = $1")
        .bind(&id)
        .bind(sealed)
        .execute(pool)
        .await
        .unwrap();
    let source = format!("feed-{id}");
    let context = singularr::acquire::grabs::store::link_context(&source, 1, "item-1");
    let link = key
        .seal(context.as_bytes(), b"https://indexer.example.org/dl/1")
        .unwrap();
    sqlx::query(
        "INSERT INTO release_links (source, indexer, item_key, protocol, sealed, name, indexer_name)
         VALUES ($1, 1, 'item-1', 'torrent', $2, 'Some.Release.2024.1080p', 'Backup indexer')",
    )
    .bind(&source)
    .bind(link)
    .execute(pool)
    .await
    .unwrap();
}

/// The owner account with its authenticator key sealed with `key`: the key in force and one being
/// set up, so every sealed column of the sign-in holds a value. Test values.
async fn seed_owner_keys(pool: &PgPool, key: &CredentialKey) {
    let context = signin::KEY_CONTEXT.as_bytes();
    sqlx::query(
        "INSERT INTO owner_account (id, email, password_hash, password_changed_at, created_at,
                                    totp_key_sealed, totp_pending_sealed)
         VALUES (1, 'owner@example.com', 'a test hash', now(), now(), $1, $2)",
    )
    .bind(key.seal(context, b"authenticator-key-in-force").unwrap())
    .bind(key.seal(context, b"authenticator-key-set-up").unwrap())
    .execute(pool)
    .await
    .unwrap();
}

async fn seed_pending_request_mail(pool: &PgPool) {
    use singularr::{
        face::session::{new_token, token_sha256},
        requests::store as rs,
    };
    rs::set_portal_viewer(pool, 7012, "Viewer", true)
        .await
        .unwrap();
    let token = new_token();
    rs::insert_session(
        pool,
        &token_sha256(&token),
        7012,
        chrono::Utc::now() + chrono::Duration::hours(1),
    )
    .await
    .unwrap();
    rs::insert_intent(
        pool,
        &token,
        &rs::IntentWrite {
            kind: "movie",
            tmdb_id: 603,
            seasons: &[],
            episode_number: None,
            episode_tmdb_id: None,
            episode_tvdb_id: None,
            title: Some("Request fixture"),
            year: None,
        },
    )
    .await
    .unwrap();
    rs::end_session(pool, &token).await.unwrap();
    sqlx::raw_sql("INSERT INTO request_watchlists
            (plex_account_id,generation,portal_revision,movies,shows,follow_movies,baseline,seen)
        SELECT a.plex_account_id,a.generation,p.revision,true,false,true,true,ARRAY['movie:example']
        FROM request_viewer_access a CROSS JOIN request_portal_policy p WHERE a.plex_account_id=7012;
        INSERT INTO request_inventory_checks(server,library_id,library_revision,observed_at)
            VALUES ('plex','test_library',1,now());
        INSERT INTO request_devices(plex_account_id,generation,portal_revision,name,endpoint,p256dh,auth,origin,mark)
            VALUES (7012,99,1,'Phone','https://push.example/x',repeat('B',87),repeat('A',22),
                'https://requests.example.org',repeat('ab',32));
        INSERT INTO request_addresses(plex_account_id,generation,portal_revision,sealed,shown,origin)
            VALUES (7012,99,1,decode(repeat('ab',60),'hex'),'s…@example.org','https://requests.example.org');
        WITH channel AS (
        INSERT INTO notification_channels(type,name,created_by,updated_by,destination_by)
        VALUES('email','Private','user:fixture','user:fixture','user:fixture') RETURNING id,updated_at
    ), recipient AS (
        INSERT INTO request_recipients(plex_account_id,generation,portal_revision,channel_id,channel_revision,expires_at,verified_at,decisions)
        SELECT a.plex_account_id,a.generation,p.revision,c.id,c.updated_at,now(),now(),true
        FROM channel c CROSS JOIN request_viewer_access a CROSS JOIN request_portal_policy p WHERE a.plex_account_id=7012
        RETURNING id)
        INSERT INTO request_updates(event_id,intent_id,stage,happened_at,recipient_id,mail_state)
        SELECT 1,i.id,'approved',now(),r.id,'pending' FROM recipient r CROSS JOIN request_intents i WHERE i.plex_account_id=7012")
        .execute(pool).await.unwrap();
}

/// What a workspace holds besides its catalog: a setting, a key with narrowed grants, a rule,
/// plays, a run, and acts pending, sending and confirmed.
async fn seed_workspace(pool: &PgPool) {
    sqlx::raw_sql(
        "INSERT INTO settings (scope, key, value, saved_by)
             VALUES ('instance', 'system.policySource', '\"saved\"', 'test');
         INSERT INTO api_keys (name, prefix, sha256, scopes, created_by, grants)
             VALUES ('narrow', 'mq_backup01', repeat('ab', 32), ARRAY['read'],
                     'user:owner@example.com',
                     '[{\"area\": \"processing\", \"actions\": {\"tdarr\": [\"pause\"]}}]');
         INSERT INTO processing_rules (name, enabled, run_on, service, flow, created_by, updated_by)
             VALUES ('Opus audio', true, 'import', 'bridge', 'audio', 'user:o', 'user:o');
         INSERT INTO plays (server, kind, title, started_at) VALUES
             ('plex', 'movie', 'First play', now() - interval '2 days'),
             ('plex', 'movie', 'Second play', now() - interval '1 day');
         INSERT INTO processing_runs (id, integration, job_id, flow, state, created_at, queue_path, raw)
             VALUES ('run-backup-1', 'tdarr', 'run-backup-1', 'singularr-convert-hevc', 'staged',
                     now(), '/queue/a.mkv', '{}');
         INSERT INTO acts (integration, kind, action, idempotency_key, request_hash, request, state,
                           actor) VALUES
             ('radarr', 'manager', 'search', 'backup-pending', 'fixture', '{}', 'pending', 'user:o'),
             ('radarr', 'manager', 'search', 'backup-sending', 'fixture', '{}', 'sending', 'user:o'),
             ('radarr', 'manager', 'search', 'backup-done', 'fixture', '{}', 'confirmed', 'user:o');",
    )
    .execute(pool)
    .await
    .unwrap();
}

/// The tables of the schema public.
async fn tables_of(pool: &PgPool) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT c.relname::text FROM pg_class c
         WHERE c.relnamespace = 'public'::regnamespace AND c.relkind IN ('r', 'p')
           AND NOT c.relispartition
         ORDER BY 1",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

/// Every row of a table as text, in order; `filter` a condition on its rows (`t`).
async fn rows_of(pool: &PgPool, table: &str, filter: &str) -> Vec<String> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT t::text FROM public.\"{table}\" t WHERE {filter} ORDER BY 1"
    )))
    .fetch_all(pool)
    .await
    .unwrap()
}

/// The built-in search index's documents, without the time each was written.
async fn documents_of(pool: &PgPool) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT (to_jsonb(d) - 'indexed_at')::text FROM search_documents d ORDER BY d.id",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

/// Nothing in the schema public but what an extension made: no relation, and no other object
/// of any kind (a routine, a type, a collation) that depends on the schema.
async fn holds_nothing(pool: &PgPool) -> bool {
    sqlx::query_scalar(
        "SELECT NOT EXISTS (
             SELECT 1 FROM pg_class c WHERE c.relnamespace = 'public'::regnamespace
               AND NOT EXISTS (SELECT 1 FROM pg_depend d WHERE d.classid = 'pg_class'::regclass
                                 AND d.objid = c.oid AND d.deptype = 'e'))
         AND NOT EXISTS (
             SELECT 1 FROM pg_depend d
             WHERE d.refclassid = 'pg_namespace'::regclass
               AND d.refobjid = 'public'::regnamespace AND d.deptype = 'n'
               AND d.classid <> 'pg_extension'::regclass
               AND NOT EXISTS (SELECT 1 FROM pg_depend e WHERE e.classid = d.classid
                                 AND e.objid = d.objid AND e.deptype = 'e'))",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Every privilege of the database: the ACL of each relation, column, function (those of the
/// schema public, and those of pg_catalog that have one), type, of the schema public and of the
/// database itself. `login` is written LOGIN.
async fn acl_state(pool: &PgPool, login: Option<&str>) -> Vec<String> {
    let rows: Vec<String> = sqlx::query_scalar(
        "WITH objects (kind, name, acl) AS (
             SELECT 'relation', c.relname::text, c.relacl::text FROM pg_class c
             WHERE c.relnamespace = 'public'::regnamespace
             UNION ALL
             SELECT 'column', c.relname::text || '.' || a.attname::text, a.attacl::text
             FROM pg_attribute a JOIN pg_class c ON c.oid = a.attrelid
             WHERE c.relnamespace = 'public'::regnamespace AND a.attnum > 0
               AND a.attacl IS NOT NULL
             UNION ALL
             SELECT 'function', p.oid::regprocedure::text, p.proacl::text FROM pg_proc p
             WHERE p.pronamespace = 'public'::regnamespace
                OR (p.pronamespace = 'pg_catalog'::regnamespace AND p.proacl IS NOT NULL)
             UNION ALL
             SELECT 'type', t.typname::text, t.typacl::text FROM pg_type t
             WHERE t.typnamespace = 'public'::regnamespace AND t.typacl IS NOT NULL
             UNION ALL
             SELECT 'schema', n.nspname::text, n.nspacl::text FROM pg_namespace n
             WHERE n.nspname = 'public'
             UNION ALL
             SELECT 'database', '', d.datacl::text FROM pg_database d
             WHERE d.datname = current_database())
         SELECT format('%s %s %s', kind, name, coalesce(acl, '-')) FROM objects ORDER BY 1",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    match login {
        Some(login) => rows
            .into_iter()
            .map(|r| r.replace(login, "LOGIN"))
            .collect(),
        None => rows,
    }
}

/// A copy of a backup's folder under `out` as `name`, changed by `change`.
fn variant(made: &Path, out: &Folder, name: &str, change: impl FnOnce(&Path)) -> PathBuf {
    let folder = out.0.join(name);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
    for file in [manifest::FILE, manifest::DUMP] {
        std::fs::copy(made.join(file), folder.join(file)).unwrap();
    }
    change(&folder);
    folder
}

/// A backup's manifest changed by `change` and sealed again with `key`.
fn resealed(folder: &Path, key: &CredentialKey, change: impl FnOnce(&mut manifest::Manifest)) {
    let path = folder.join(manifest::FILE);
    let mut m = manifest::open(&std::fs::read(&path).unwrap())
        .unwrap()
        .manifest;
    change(&mut m);
    std::fs::write(&path, manifest::sealed(&m, key)).unwrap();
}

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[tokio::test]
async fn the_tables_and_columns_a_backup_names_exist() {
    let Some(t) = TestDb::new("bknames").await else {
        return;
    };
    let tables = tables_of(&t.pool).await;
    for table in backup::LEFT_OUT
        .iter()
        .chain(backup::RECORDS)
        .chain(backup::SIGN_IN)
    {
        assert!(tables.iter().any(|t| t == table), "{table} is gone");
    }
    for (_, group) in backup::GROUPS {
        for table in *group {
            assert!(tables.iter().any(|t| t == table), "{table} is gone");
        }
    }
    // Every column that holds sealed values is one the check opens, or an address that a restore
    // removes.
    let sealed: Vec<String> = sqlx::query_scalar(
        "SELECT c.relname::text || '.' || a.attname::text
         FROM pg_attribute a JOIN pg_class c ON c.oid = a.attrelid
         WHERE c.relnamespace = 'public'::regnamespace AND c.relkind = 'r'
           AND a.atttypid = 'bytea'::regtype AND a.attname::text LIKE '%seal%'
           AND NOT a.attisdropped
         ORDER BY 1",
    )
    .fetch_all(&t.pool)
    .await
    .unwrap();
    let mut named = [backup::SEALED, backup::SEALED_ADDRESSES].concat();
    named.sort_unstable();
    assert_eq!(sealed, named);
    t.drop_db().await;
}

#[tokio::test]
async fn a_seeded_workspace_backs_up_restores_and_checks_whole() {
    let Some(source) = TestDb::new("bkwhole").await else {
        return;
    };
    let journal = Journal::new();
    let recorded = Recorded::new();
    recorded_catalog(&source.pool, &journal, &recorded).await;
    face_data(&source.pool).await;
    let keys = Folder::new("bkwhole-keys");
    let key = key_of(&keys, KEY);
    let listener = Listener::new();
    seed_sealed(&source.pool, &key, &listener.url()).await;
    seed_owner_keys(&source.pool, &key).await;
    seed_workspace(&source.pool).await;
    seed_pending_request_mail(&source.pool).await;
    // The index pass of a start fills the search tables a backup leaves out.
    let st = state_on(&source.pool, journal.clone(), &[], recorded.clone());
    let report = singularr::search::index::pass(&source.pool, &st.search, &st.metadata)
        .await
        .unwrap();
    assert!(report.builtin.is_ok(), "{report:?}");
    let documents = documents_of(&source.pool).await;
    assert!(!documents.is_empty());
    let plays_before = rows_of(&source.pool, "plays", "true").await;

    let (reference, historical) = super::native_decision::seed_history(&source.pool).await;
    let tools = Tools::new("bkwhole-tools", Some(AFTER_SNAPSHOT));
    let out = Folder::new("bkwhole-out");
    let setup = setup_for(url_of(&source.name), &out, &tools, &keys, KEY);
    // The doctor before any backup: both tools with their versions, and no backup yet.
    let lines = backup::doctor_lines(&setup, Some(&source.pool)).await;
    assert!(!lines[0].warn, "{lines:?}");
    assert!(lines[0].found.starts_with("pg_dump "), "{lines:?}");
    assert!(lines[0].found.contains(", pg_restore "), "{lines:?}");
    assert!(lines[1].warn, "{lines:?}");
    assert!(
        lines[1]
            .found
            .ends_with("writable; no backup yet; no check yet"),
        "{lines:?}"
    );
    // A partial folder a killed backup left more than a day ago goes with the next backup.
    let left = out.0.join(".singularr-20260101T000000Z.partial");
    std::fs::create_dir(&left).unwrap();
    std::fs::File::open(&left)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 86_400))
        .unwrap();
    let made = backup::backup(&setup).await.unwrap();
    eprintln!("{}", made.lines.join("\n"));

    // One folder, 0700, its two files 0600; nothing else is left in the backup folder.
    let name = made
        .folder
        .file_name()
        .unwrap()
        .to_string_lossy()
        .to_string();
    assert!(name.starts_with("singularr-"), "{name}");
    let entries: Vec<_> = std::fs::read_dir(&out.0).unwrap().collect();
    assert_eq!(entries.len(), 1);
    assert_eq!(mode(&made.folder), 0o700);
    for file in [manifest::FILE, manifest::DUMP] {
        assert_eq!(mode(&made.folder.join(file)), 0o600, "{file}");
    }
    let file = std::fs::read(made.folder.join(manifest::FILE)).unwrap();
    let opened = manifest::open(&file).unwrap();
    assert!(opened.verifies(&key));
    assert!(!opened.verifies(&key_of(&keys, OTHER_KEY)));
    assert_eq!(opened.manifest, made.manifest);
    // The connection key is in no file of the backup.
    let text = String::from_utf8_lossy(&file).to_string();
    assert!(!text.contains(KEY));
    let dump = std::fs::read(made.folder.join(manifest::DUMP)).unwrap();
    assert!(!dump.windows(KEY.len()).any(|w| w == KEY.as_bytes()));
    let m = &made.manifest;
    assert_eq!(m.format, manifest::FORMAT);
    let mut left_out: Vec<&str> = backup::LEFT_OUT
        .iter()
        .chain(backup::RECORDS)
        .chain(backup::SIGN_IN)
        .copied()
        .collect();
    left_out.sort();
    assert_eq!(m.left_out, left_out);
    assert_eq!(
        m.migrations.len(),
        db::MIGRATOR.iter().count(),
        "every migration is in the manifest"
    );
    for column in backup::SEALED {
        let sealed = m.sealed.iter().find(|s| s.column == *column).unwrap();
        assert_eq!(sealed.values, 1, "{column}");
    }
    // The row committed after the snapshot is in neither the dump nor the manifest.
    let plays_now = rows_of(&source.pool, "plays", "true").await;
    assert_eq!(plays_now.len(), plays_before.len() + 1);
    let plays = m.tables.iter().find(|t| t.name == "plays").unwrap();
    assert_eq!(plays.rows, plays_before.len() as i64);
    assert!(
        m.tables
            .iter()
            .all(|t| !left_out.contains(&t.name.as_str()))
    );
    // The backup is a row of the workspace, written after the dump.
    let (result, folder, sha): (String, String, String) =
        sqlx::query_as("SELECT result, folder, dump_sha256 FROM backups")
            .fetch_one(&source.pool)
            .await
            .unwrap();
    assert_eq!(result, "made");
    assert_eq!(folder, made.folder.display().to_string());
    assert_eq!(sha, m.dump.sha256);

    // Restored into an empty database: every table kept whole.
    let target = TestDb::bare("bkwholet").await.unwrap();
    let on_target = Setup {
        database_url: url_of(&target.name),
        ..setup.clone()
    };
    let restored = backup::restore(&on_target, &made.folder, false)
        .await
        .unwrap();
    eprintln!("{}", restored.lines.join("\n"));
    assert!(restored.verified);
    assert_eq!(restored.acts.len(), 2);
    assert_eq!(
        super::native_decision::history(&target.pool, &reference, "interactive").await,
        historical
    );
    let tables = tables_of(&source.pool).await;
    assert_eq!(tables, tables_of(&target.pool).await);
    let events_at_backup: i64 = sqlx::query_scalar("SELECT max(id) FROM events")
        .fetch_one(&source.pool)
        .await
        .unwrap();
    for table in &tables {
        match table.as_str() {
            "search_documents" | "search_state" | "backups" | "restore_checks" => {
                assert!(
                    rows_of(&target.pool, table, "true").await.is_empty(),
                    "{table}"
                );
            }
            "request_recipients"
            | "request_watchlists"
            | "request_inventory_checks"
            | "request_addresses"
            | "request_devices" => {
                assert_eq!(
                    rows_of(&source.pool, table, "true").await.len(),
                    1,
                    "{table}"
                );
                assert!(
                    rows_of(&target.pool, table, "true").await.is_empty(),
                    "{table}"
                );
            }
            "request_updates" => {
                assert_eq!(
                    rows_of(&source.pool, table, "t.mail_state='pending'")
                        .await
                        .len(),
                    1
                );
                assert_eq!(
                    rows_of(&target.pool, table, "t.mail_state='cancelled'")
                        .await
                        .len(),
                    1
                );
                assert!(
                    rows_of(&target.pool, table, "t.mail_state='pending'")
                        .await
                        .is_empty()
                );
            }
            "plays" => assert_eq!(rows_of(&target.pool, table, "true").await, plays_before),
            "acts" => assert_eq!(
                rows_of(&source.pool, table, "t.state NOT IN ('pending', 'sending')").await,
                rows_of(
                    &target.pool,
                    table,
                    "t.error_class IS DISTINCT FROM 'restored'"
                )
                .await,
            ),
            "events" => {
                let at_backup = format!("t.id <= {events_at_backup}");
                assert_eq!(
                    rows_of(&source.pool, table, "true").await,
                    rows_of(&target.pool, table, &at_backup).await
                );
            }
            _ => assert_eq!(
                rows_of(&source.pool, table, "true").await,
                rows_of(&target.pool, table, "true").await,
                "{table}"
            ),
        }
    }
    // The acts open at the backup are unknown, each with its event, and the restore is journaled.
    let open: Vec<(String, String, Option<String>)> = sqlx::query_as(
        "SELECT idempotency_key, state, error_class FROM acts
         WHERE idempotency_key LIKE 'backup-%' ORDER BY id",
    )
    .fetch_all(&target.pool)
    .await
    .unwrap();
    assert_eq!(
        open,
        vec![
            (
                "backup-pending".to_string(),
                "unknown".to_string(),
                Some("restored".to_string())
            ),
            (
                "backup-sending".to_string(),
                "unknown".to_string(),
                Some("restored".to_string())
            ),
            ("backup-done".to_string(), "confirmed".to_string(), None),
        ]
    );
    let new = kinds(&target.pool, events_at_backup).await;
    assert_eq!(new, ["act_unknown", "act_unknown", "workspace_restored"]);
    let (actor, body): (String, serde_json::Value) =
        sqlx::query_as("SELECT actor, body FROM events WHERE kind = 'workspace_restored'")
            .fetch_one(&target.pool)
            .await
            .unwrap();
    assert_eq!(actor, backup::ACTOR);
    assert_eq!(body["dump_sha256"], m.dump.sha256);
    assert_eq!(body["verified"], true);
    // Every privilege as on a freshly migrated database: the source is one, migrated by the same
    // login that restored.
    assert_eq!(
        acl_state(&source.pool, None).await,
        acl_state(&target.pool, None).await
    );

    // The index pass of the first start fills the search tables again.
    let st = state_on(&target.pool, journal.clone(), &[], recorded.clone());
    let report = singularr::search::index::pass(&target.pool, &st.search, &st.metadata)
        .await
        .unwrap();
    assert!(report.builtin.is_ok(), "{report:?}");
    assert_eq!(documents_of(&target.pool).await, documents);
    // And what each provider was given.
    let providers = "SELECT provider, documents, state FROM search_state ORDER BY provider";
    let given: Vec<(String, i64, String)> = sqlx::query_as(providers)
        .fetch_all(&target.pool)
        .await
        .unwrap();
    assert!(!given.is_empty());
    let at_source: Vec<(String, i64, String)> = sqlx::query_as(providers)
        .fetch_all(&source.pool)
        .await
        .unwrap();
    assert_eq!(given, at_source);

    // The check: restored into a scratch database and read back. It calls nothing.
    let scratch = TestDb::bare("bkwholes").await.unwrap();
    let checked = backup::restore_check(&setup, &made.folder, &url_of(&scratch.name), false)
        .await
        .unwrap();
    eprintln!("{}", checked.lines.join("\n"));
    assert_eq!(checked.verdict, Verdict::Verified, "{:?}", checked.lines);
    for (group, _) in backup::GROUPS {
        assert!(
            checked.lines.iter().any(|l| l.starts_with(group)),
            "{group}: {:?}",
            checked.lines
        );
    }
    assert!(
        checked.lines.iter().any(|l| l.contains("8 of 8")),
        "{:?}",
        checked.lines
    );
    assert_eq!(listener.connections(), 0);
    let (result, reason): (String, Option<String>) =
        sqlx::query_as("SELECT result, reason FROM restore_checks")
            .fetch_one(&source.pool)
            .await
            .unwrap();
    assert_eq!((result.as_str(), reason), ("verified", None));
    // The doctor after them: the last backup's age and folder, and the check verified.
    let lines = backup::doctor_lines(&setup, Some(&source.pool)).await;
    assert!(!lines[1].warn, "{lines:?}");
    let shown = format!(" ago ({})", made.folder.display());
    assert!(lines[1].found.contains(&shown), "{lines:?}");
    assert!(
        lines[1].found.contains("the last check verified"),
        "{lines:?}"
    );
    // An attempt that failed after it is a warning, with its reason.
    sqlx::query(
        "INSERT INTO backups (started_at, folder, result, error)
         VALUES (now(), 'failed-folder', 'failed', 'disk full')",
    )
    .execute(&source.pool)
    .await
    .unwrap();
    let lines = backup::doctor_lines(&setup, Some(&source.pool)).await;
    assert!(lines[1].warn, "{lines:?}");
    assert!(lines[1].found.contains(" ago: disk full"), "{lines:?}");
    // The wrappers saw every run: the tools' versions, the dump, the two loads.
    let args = tools.args();
    assert!(args.contains("--snapshot="), "{args}");
    assert!(args.contains("--single-transaction"), "{args}");

    // The standalone role fixture below requires an empty intake queue.
    // Only discard this test's synthetic mail receipt after verifying recovery.
    assert_eq!(
        sqlx::query("DELETE FROM request_intents WHERE plex_account_id=7012")
            .execute(&target.pool)
            .await
            .unwrap()
            .rows_affected(),
        1
    );
    // The portal's role, kept at the next start, reads what it read before.
    super::requests_portal::the_face_role_holds(target, &journal, &recorded).await;
    scratch.drop_db().await;
    source.drop_db().await;
}

#[tokio::test]
async fn restore_refuses_what_it_cannot_trust_and_loads_nothing() {
    let Some(source) = TestDb::new("bkrefuse").await else {
        return;
    };
    let keys = Folder::new("bkrefuse-keys");
    let key = key_of(&keys, KEY);
    let other = key_of(&keys, OTHER_KEY);
    let listener = Listener::new();
    seed_sealed(&source.pool, &key, &listener.url()).await;
    seed_workspace(&source.pool).await;
    let tools = Tools::new("bkrefuse-tools", None);
    let out = Folder::new("bkrefuse-out");
    let setup = setup_for(url_of(&source.name), &out, &tools, &keys, KEY);
    let made = backup::backup(&setup).await.unwrap();

    // A database that holds a table.
    let full = TestDb::new("bkrefusef").await.unwrap();
    let on_full = Setup {
        database_url: url_of(&full.name),
        ..setup.clone()
    };
    let e = backup::restore(&on_full, &made.folder, false)
        .await
        .unwrap_err();
    assert!(e.0.contains("holds"), "{e}");
    full.drop_db().await;

    let target = TestDb::bare("bkrefuset").await.unwrap();
    let on_target = Setup {
        database_url: url_of(&target.name),
        ..setup.clone()
    };
    // A dump changed by one byte.
    let dump = variant(&made.folder, &out, "dump", |f| {
        let path = f.join(manifest::DUMP);
        let mut bytes = std::fs::read(&path).unwrap();
        let at = bytes.len() / 2;
        bytes[at] ^= 0x01;
        std::fs::write(&path, bytes).unwrap();
    });
    let e = backup::restore(&on_target, &dump, false).await.unwrap_err();
    assert!(e.0.contains("database.dump"), "{e}");
    // A manifest changed by one byte: a digit of the dump's digest.
    let changed = variant(&made.folder, &out, "manifest", |f| {
        let path = f.join(manifest::FILE);
        let text = std::fs::read_to_string(&path).unwrap();
        let sha = &made.manifest.dump.sha256;
        let first = if sha.starts_with('0') { "1" } else { "0" };
        let other_sha = format!("{first}{}", &sha[1..]);
        std::fs::write(&path, text.replacen(sha.as_str(), &other_sha, 1)).unwrap();
    });
    let e = backup::restore(&on_target, &changed, false)
        .await
        .unwrap_err();
    assert!(e.0.contains("seal"), "{e}");
    // A manifest sealed under another key.
    let foreign = variant(&made.folder, &out, "foreign", |f| {
        resealed(f, &other, |_| {})
    });
    let e = backup::restore(&on_target, &foreign, false)
        .await
        .unwrap_err();
    assert!(
        e.0.contains("seal") && e.0.contains("--unverified-source"),
        "{e}"
    );
    // A migration this program does not know.
    let later = variant(&made.folder, &out, "later", |f| {
        resealed(f, &key, |m| {
            m.migrations.push(manifest::Migration {
                version: 99_999,
                description: "from a later Singularr".into(),
                checksum: "00".repeat(48),
            })
        })
    });
    let e = backup::restore(&on_target, &later, false)
        .await
        .unwrap_err();
    assert!(e.0.contains("99999"), "{e}");
    assert!(holds_nothing(&target.pool).await);
    // A table whose rows differ from the manifest's: the load is undone.
    let differs = variant(&made.folder, &out, "differs", |f| {
        resealed(f, &key, |m| {
            let plays = m.tables.iter_mut().find(|t| t.name == "plays").unwrap();
            plays.rows += 1;
        })
    });
    let e = backup::restore(&on_target, &differs, false)
        .await
        .unwrap_err();
    assert!(e.0.contains("plays"), "{e}");
    assert!(e.0.contains("holds nothing again"), "{e}");
    assert!(holds_nothing(&target.pool).await);
    // A collation alone is held too: the restore refuses before it loads anything.
    sqlx::query("CREATE COLLATION public.left_behind (provider = icu, locale = 'und')")
        .execute(&target.pool)
        .await
        .unwrap();
    let e = backup::restore(&on_target, &made.folder, false)
        .await
        .unwrap_err();
    assert!(e.0.contains("holds 1 object in"), "{e}");
    sqlx::query("DROP COLLATION public.left_behind")
        .execute(&target.pool)
        .await
        .unwrap();

    // The check refuses the workspace's own database and one that holds a table.
    let e = backup::restore_check(&setup, &made.folder, &url_of(&source.name), false)
        .await
        .unwrap_err();
    assert!(e.0.contains("DATABASE_URL"), "{e}");
    // Under another connection key the seal fails; with --unverified-source the backup loads
    // and its sealed values do not open.
    let under_other = Setup {
        connection_key: Some(OTHER_KEY.to_string()),
        ..setup.clone()
    };
    let scratch = TestDb::bare("bkrefuses").await.unwrap();
    let checked = backup::restore_check(&under_other, &made.folder, &url_of(&scratch.name), false)
        .await
        .unwrap();
    match &checked.verdict {
        Verdict::Failed(why) => assert!(why.contains("seal"), "{why}"),
        v => panic!("{v:?}"),
    }
    assert!(holds_nothing(&scratch.pool).await);
    let checked = backup::restore_check(&under_other, &made.folder, &url_of(&scratch.name), true)
        .await
        .unwrap();
    match &checked.verdict {
        Verdict::Failed(why) => assert!(why.contains("0 of 6"), "{why}"),
        v => panic!("{v:?}"),
    }
    let e = backup::restore_check(&setup, &made.folder, &url_of(&scratch.name), false)
        .await
        .unwrap_err();
    assert!(e.0.contains("holds"), "{e}");
    scratch.drop_db().await;
    // A changed table fails the check.
    let scratch = TestDb::bare("bkrefusec").await.unwrap();
    let checked = backup::restore_check(&setup, &differs, &url_of(&scratch.name), false)
        .await
        .unwrap();
    match &checked.verdict {
        Verdict::Failed(why) => assert!(why.contains("plays"), "{why}"),
        v => panic!("{v:?}"),
    }
    let results: Vec<String> = sqlx::query_scalar("SELECT result FROM restore_checks ORDER BY id")
        .fetch_all(&source.pool)
        .await
        .unwrap();
    assert_eq!(results, ["failed", "failed", "failed"]);
    scratch.drop_db().await;
    assert_eq!(listener.connections(), 0);

    // --unverified-source restores the backup sealed under another key, and says so.
    let restored = backup::restore(&on_target, &foreign, true).await.unwrap();
    assert!(!restored.verified);
    let body: serde_json::Value =
        sqlx::query_scalar("SELECT body FROM events WHERE kind = 'workspace_restored'")
            .fetch_one(&target.pool)
            .await
            .unwrap();
    assert_eq!(body["verified"], false);
    assert_eq!(body["unverified_source"], true);
    target.drop_db().await;
    source.drop_db().await;
}

/// A login of the test's own with `password` and a database it owns, signed in over TCP; the
/// migrations applied as that login when `migrate`.
async fn login_db(test: &str, password: &str, migrate: bool) -> Option<(TestDb, String)> {
    let Ok(url) = std::env::var("SINGULARR_TEST_DATABASE_URL") else {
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
    let login = format!("mq_{test}_{}", uuid_like());
    let name = format!("mq_{test}db_{}", uuid_like());
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE ROLE {login} LOGIN")))
        .execute(&admin)
        .await
        .unwrap();
    give_password(&admin, &login, password).await;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE DATABASE \"{name}\" OWNER {login}"
    )))
    .execute(&admin)
    .await
    .unwrap();
    let pool = sign_in(&name, &login, password).await;
    if migrate {
        db::migrate(&pool)
            .await
            .expect("the migrations apply as the database's owner");
    }
    Some((TestDb { pool, admin, name }, login))
}

#[tokio::test]
async fn a_plain_login_backs_up_and_restores_with_its_password_in_the_environment_alone() {
    let password = backup_password();
    let Some((source, owner)) = login_db("bklogin", &password, true).await else {
        return;
    };
    let keys = Folder::new("bklogin-keys");
    let key = key_of(&keys, KEY);
    seed_sealed(&source.pool, &key, "http://192.0.2.1:9").await;
    seed_workspace(&source.pool).await;
    let tools = Tools::new("bklogin-tools", None);
    let out = Folder::new("bklogin-out");
    let setup = setup_for(
        tcp_url(&source.name, &owner, &password),
        &out,
        &tools,
        &keys,
        KEY,
    );
    let made = backup::backup(&setup).await.unwrap();

    let (target, restorer) = login_db("bkloginb", &password, false).await.unwrap();
    let on_target = Setup {
        database_url: tcp_url(&target.name, &restorer, &password),
        ..setup.clone()
    };
    let restored = backup::restore(&on_target, &made.folder, false)
        .await
        .unwrap();
    assert!(restored.verified);

    // The password reached the tools in PGPASSWORD: no argument, line or file holds it.
    let args = tools.args();
    assert!(args.contains("pg_dump: PGPASSWORD set"), "{args}");
    assert!(args.contains("pg_restore: PGPASSWORD set"), "{args}");
    assert!(!args.contains(&password));
    // Review 2, finding 1: pg_dump writes the file the backup made, its standard output: it is
    // given no path to open.
    assert!(
        args.contains("pg_dump --no-password --format=custom"),
        "{args}"
    );
    assert!(!args.contains("--file="), "{args}");
    // The tools get the connection's variables and PATH, HOME, LANG and TZ: none of this
    // process's other variables (its database's address, the connection key, the integrations'
    // keys).
    assert!(!args.contains("SINGULARR_TEST_DATABASE_URL set"), "{args}");
    for lines in [&made.lines, &restored.lines] {
        assert!(lines.iter().all(|l| !l.contains(&password)), "{lines:?}");
    }
    for file in [manifest::FILE, manifest::DUMP] {
        let bytes = std::fs::read(made.folder.join(file)).unwrap();
        assert!(
            !bytes
                .windows(password.len())
                .any(|w| w == password.as_bytes()),
            "{file}"
        );
    }
    // Every privilege as on the database the migrations made, each login written LOGIN.
    assert_eq!(
        acl_state(&source.pool, Some(&owner)).await,
        acl_state(&target.pool, Some(&restorer)).await
    );
    let admin = source.admin.clone();
    source.drop_db().await;
    target.drop_db().await;
    drop_roles(&admin, &[owner.as_str(), restorer.as_str()]).await;
}

/// A seeded workspace backed up: its database, the folder of its keys, the backup folder, the
/// tools that made it, the setup and the backup.
struct Backed {
    source: TestDb,
    keys: Folder,
    out: Folder,
    tools: Tools,
    setup: Setup,
    made: backup::Made,
}

impl Backed {
    async fn new(tag: &str) -> Option<Backed> {
        let source = TestDb::new(tag).await?;
        let keys = Folder::new(&format!("{tag}-keys"));
        seed_sealed(&source.pool, &key_of(&keys, KEY), "http://192.0.2.1:9").await;
        seed_workspace(&source.pool).await;
        let tools = Tools::new(&format!("{tag}-tools"), None);
        let out = Folder::new(&format!("{tag}-out"));
        let setup = setup_for(url_of(&source.name), &out, &tools, &keys, KEY);
        let made = backup::backup(&setup).await.unwrap();
        Some(Backed {
            source,
            keys,
            out,
            tools,
            setup,
            made,
        })
    }

    /// The setup that restores into `db` with the tools that made the backup.
    fn on(&self, db: &TestDb) -> Setup {
        self.on_with(db, &self.tools)
    }

    /// The setup that restores into `db` with `tools`.
    fn on_with(&self, db: &TestDb, tools: &Tools) -> Setup {
        Setup {
            database_url: url_of(&db.name),
            pg_bin: Some(tools.0.0.clone()),
            ..self.setup.clone()
        }
    }
}

/// Whether the database has the schema.
async fn has_schema(pool: &PgPool, name: &str) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_namespace WHERE nspname = $1)")
        .bind(name)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Review B1: a dump put in the place of the backup's after its digest was checked is not the
/// one that loads. The wrapper of pg_restore moves another backup's dump, of a database with a
/// schema of its own, over the folder's dump just before the real program starts.
#[tokio::test]
async fn the_dump_that_loads_is_the_one_whose_digest_was_checked() {
    let Some(b) = Backed::new("bkswap").await else {
        return;
    };
    let other = TestDb::new("bkswapo").await.unwrap();
    sqlx::raw_sql("CREATE SCHEMA planted; CREATE TABLE planted.t (x int)")
        .execute(&other.pool)
        .await
        .unwrap();
    let other_out = Folder::new("bkswapo-out");
    let other_made = backup::backup(&Setup {
        database_url: url_of(&other.name),
        dir: other_out.0.clone(),
        ..b.setup.clone()
    })
    .await
    .unwrap();
    let planted = other_out.0.join("planted.dump");
    std::fs::copy(other_made.folder.join(manifest::DUMP), &planted).unwrap();
    let copy = variant(&b.made.folder, &b.out, "swapped", |_| {});
    let tools = Tools::with(
        "bkswap-tools",
        None,
        &format!(
            "mv -f '{}' '{}'",
            planted.display(),
            copy.join(manifest::DUMP).display()
        ),
        "",
    );
    let target = TestDb::bare("bkswapt").await.unwrap();
    let restored = backup::restore(&b.on_with(&target, &tools), &copy, false).await;
    let swapped = !planted.exists();
    let planted_schema = has_schema(&target.pool, "planted").await;
    target.drop_db().await;
    other.drop_db().await;
    b.source.drop_db().await;
    assert!(swapped, "the wrapper did not move the other dump in");
    assert!(restored.is_ok(), "{:?}", restored.as_ref().err());
    assert!(!planted_schema, "the dump put in its place loaded");
}

/// Review B1: a backup whose folder another account may write is refused before anything loads.
#[tokio::test]
async fn a_backup_another_account_may_write_is_refused() {
    let Some(b) = Backed::new("bkmode").await else {
        return;
    };
    let open = variant(&b.made.folder, &b.out, "open", |f| {
        std::fs::set_permissions(f, std::fs::Permissions::from_mode(0o770)).unwrap();
    });
    let target = TestDb::bare("bkmodet").await.unwrap();
    let restored = backup::restore(&b.on(&target), &open, false).await;
    let nothing = holds_nothing(&target.pool).await;
    // A dump another account may write, in a private folder.
    let writable = variant(&b.made.folder, &b.out, "writable", |f| {
        let dump = f.join(manifest::DUMP);
        std::fs::set_permissions(dump, std::fs::Permissions::from_mode(0o620)).unwrap();
    });
    let again = backup::restore(&b.on(&target), &writable, false).await;
    let still_nothing = holds_nothing(&target.pool).await;
    target.drop_db().await;
    b.source.drop_db().await;
    let e = restored.expect_err("a folder of mode 0770 is refused");
    assert!(e.0.contains("0770"), "{e}");
    assert!(nothing);
    let e = again.expect_err("a dump of mode 0620 is refused");
    assert!(e.0.contains("0620"), "{e}");
    assert!(still_nothing);
}

/// Review S1: a restore stopped after pg_restore committed, before the privileges, the acts and
/// the journal: what a start runs first refuses the database, so the acts open at the backup are
/// never sent.
#[tokio::test]
async fn a_restore_stopped_after_its_load_leaves_a_database_no_start_takes() {
    let Some(b) = Backed::new("bkstop").await else {
        return;
    };
    let loaded = b.out.0.join("loaded");
    let tools = Tools::with(
        "bkstop-tools",
        None,
        "",
        &format!("touch '{}'; sleep 60", loaded.display()),
    );
    let target = TestDb::bare("bkstopt").await.unwrap();
    let on_target = b.on_with(&target, &tools);
    let mut restoring = Box::pin(backup::restore(&on_target, &b.made.folder, false));
    let waited = tokio::time::timeout(std::time::Duration::from_secs(120), async {
        while !loaded.exists() {
            tokio::select! {
                r = &mut restoring => panic!("the restore ended: {:?}", r.map(|r| r.lines)),
                _ = tokio::time::sleep(std::time::Duration::from_millis(100)) => {}
            }
        }
    })
    .await;
    // The restore stops here: its process ends, its connection closes.
    drop(restoring);
    waited.expect("pg_restore loaded the dump");
    let started = db::migrate(&target.pool).await;
    let pending: Vec<String> = sqlx::query_scalar(
        "SELECT state FROM acts WHERE idempotency_key IN ('backup-pending', 'backup-sending')
         ORDER BY id",
    )
    .fetch_all(&target.pool)
    .await
    .unwrap();
    assert_eq!(pending, ["pending", "sending"]);
    let e = started.expect_err("a start takes a database whose restore did not finish");
    assert!(e.to_string().contains("did not finish"), "{e}");
    assert!(
        backup::restore(&b.on(&target), &b.made.folder, false)
            .await
            .is_err()
    );

    // Preserve both databases and retry the original sealed backup on a fresh target.
    let retry = TestDb::bare("bkstopretry").await.unwrap();
    let restored = backup::restore(&b.on(&retry), &b.made.folder, false)
        .await
        .unwrap();
    assert!(restored.verified);
    db::migrate(&retry.pool).await.unwrap();
    same_contents(
        &b.source.pool,
        &retry.pool,
        &["manager_connections", "plays", "api_keys"],
    )
    .await;
    assert_eq!(
        rows_of(
            &retry.pool,
            "acts",
            "state = 'unknown' AND error_class = 'restored'"
        )
        .await
        .len(),
        2
    );
    assert_eq!(
        rows_of(&retry.pool, "workspace_holds", "resumed_at IS NULL")
            .await
            .len(),
        1
    );
    retry.drop_db().await;
    target.drop_db().await;
    b.source.drop_db().await;
}

/// Review S2: with no connection key, a backup of a database that holds sealed values stops
/// and makes no key: a new one would open none of them.
#[tokio::test]
async fn a_backup_makes_no_connection_key_over_sealed_values() {
    let Some(source) = TestDb::new("bknokey").await else {
        return;
    };
    let keys = Folder::new("bknokey-keys");
    seed_sealed(&source.pool, &key_of(&keys, KEY), "http://192.0.2.1:9").await;
    let tools = Tools::new("bknokey-tools", None);
    let out = Folder::new("bknokey-out");
    let data = Folder::new("bknokey-data");
    let setup = Setup {
        data_dir: data.0.clone(),
        connection_key: None,
        ..setup_for(url_of(&source.name), &out, &tools, &keys, KEY)
    };
    let made = backup::backup(&setup).await;
    source.drop_db().await;
    let e = made.expect_err("a backup without the key is refused");
    assert!(e.0.contains("connection key"), "{e}");
    assert!(!data.0.join("connection.key").exists());
    assert_eq!(std::fs::read_dir(&out.0).unwrap().count(), 0);
}

/// Review S4: a check of a backup whose seal does not verify is not Verified, and is not
/// recorded as verified, whatever else holds.
#[tokio::test]
async fn a_check_whose_seal_does_not_verify_is_not_verified() {
    let Some(b) = Backed::new("bkseal").await else {
        return;
    };
    let other = key_of(&b.keys, OTHER_KEY);
    let foreign = variant(&b.made.folder, &b.out, "foreign", |f| {
        resealed(f, &other, |_| {})
    });
    let scratch = TestDb::bare("bkseals").await.unwrap();
    let checked = backup::restore_check(&b.setup, &foreign, &url_of(&scratch.name), true)
        .await
        .unwrap();
    let (result, sealed): (String, Option<bool>) =
        sqlx::query_as("SELECT result, seal_verified FROM restore_checks ORDER BY id DESC LIMIT 1")
            .fetch_one(&b.source.pool)
            .await
            .unwrap();
    scratch.drop_db().await;
    b.source.drop_db().await;
    assert_ne!(checked.verdict, Verdict::Verified, "{:?}", checked.lines);
    assert_eq!((result.as_str(), sealed), ("failed", Some(false)));
    // The load and every other check held: what fails it is the seal alone.
    assert!(
        checked.lines.iter().any(|l| l.contains("6 of 6")),
        "{:?}",
        checked.lines
    );
    match &checked.verdict {
        Verdict::Failed(why) => assert!(why.contains("seal did not verify"), "{why}"),
        v => panic!("{v:?}"),
    }
}

/// Review S6: a template database is no target, for a restore or a check.
#[tokio::test]
async fn a_template_database_is_no_target() {
    let Some(b) = Backed::new("bktpl").await else {
        return;
    };
    let tpl = TestDb::bare("bktplt").await.unwrap();
    let set = |on: bool| format!("ALTER DATABASE \"{}\" IS_TEMPLATE {on}", tpl.name);
    sqlx::query(sqlx::AssertSqlSafe(set(true)))
        .execute(&tpl.admin)
        .await
        .unwrap();
    let restored = backup::restore(&b.on(&tpl), &b.made.folder, false).await;
    let checked = backup::restore_check(&b.setup, &b.made.folder, &url_of(&tpl.name), false).await;
    sqlx::query(sqlx::AssertSqlSafe(set(false)))
        .execute(&tpl.admin)
        .await
        .unwrap();
    let nothing = holds_nothing(&tpl.pool).await;
    tpl.drop_db().await;
    b.source.drop_db().await;
    let e = restored.expect_err("a restore into a template is refused");
    assert!(e.0.contains("template"), "{e}");
    let e = checked.expect_err("a check in a template is refused");
    assert!(e.0.contains("template"), "{e}");
    assert!(nothing);
}

/// Review T1: the check knows the workspace's own database by any address: another parameter,
/// another login, the socket or TCP.
#[tokio::test]
async fn the_check_knows_the_workspace_s_database_by_any_address() {
    let password = backup_password();
    let Some((db, login)) = login_db("bkself", &password, true).await else {
        return;
    };
    let keys = Folder::new("bkself-keys");
    let tools = Tools::new("bkself-tools", None);
    let out = Folder::new("bkself-out");
    let setup = setup_for(
        tcp_url(&db.name, &login, &password),
        &out,
        &tools,
        &keys,
        KEY,
    );
    let nowhere = out.0.join("none");
    let mut refused = Vec::new();
    for scratch in [
        format!("{}?application_name=check", url_of(&db.name)),
        url_of(&db.name),
        format!(
            "{}?application_name=check",
            tcp_url(&db.name, &login, &password)
        ),
    ] {
        refused.push(backup::restore_check(&setup, &nowhere, &scratch, false).await);
    }
    let admin = db.admin.clone();
    db.drop_db().await;
    drop_roles(&admin, &[login.as_str()]).await;
    for r in refused {
        let e = r.expect_err("the workspace's own database is refused");
        assert!(e.0.contains("DATABASE_URL"), "{e}");
    }
}

/// Review T2: a backup whose extension the target cannot make stops before anything loads.
#[tokio::test]
async fn an_extension_the_target_cannot_make_stops_the_restore() {
    let Some(b) = Backed::new("bkext").await else {
        return;
    };
    let key = key_of(&b.keys, KEY);
    let ext = variant(&b.made.folder, &b.out, "extension", |f| {
        resealed(f, &key, |m| {
            m.extensions.push(manifest::Extension {
                name: "no_such_extension".into(),
                version: "1.0".into(),
            })
        })
    });
    let target = TestDb::bare("bkextt").await.unwrap();
    let restored = backup::restore(&b.on(&target), &ext, false).await;
    let nothing = holds_nothing(&target.pool).await;
    target.drop_db().await;
    b.source.drop_db().await;
    let e = restored.expect_err("an extension that cannot be made stops it");
    assert!(
        e.0.contains("no_such_extension") && e.0.contains("contrib"),
        "{e}"
    );
    assert!(nothing);
}

/// Review T3: an object made in the target while the restore waits for the migrations' lock
/// stops it: it looks again once it holds the lock.
#[tokio::test]
async fn an_object_made_while_the_restore_waits_for_the_lock_stops_it() {
    use sqlx::Connection;
    use sqlx::migrate::Migrate;
    let Some(b) = Backed::new("bklock").await else {
        return;
    };
    let target = TestDb::bare("bklockt").await.unwrap();
    let mut holder = sqlx::PgConnection::connect(&url_of(&target.name))
        .await
        .unwrap();
    holder.lock().await.unwrap();
    let on_target = b.on(&target);
    let restoring = backup::restore(&on_target, &b.made.folder, false);
    let meanwhile = async {
        // The restore waits for the lock the holder has.
        loop {
            let waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_locks l JOIN pg_database d ON d.oid = l.database
                                WHERE l.locktype = 'advisory' AND NOT l.granted
                                  AND d.datname = current_database())",
            )
            .fetch_one(&target.pool)
            .await
            .unwrap();
            if waiting {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        sqlx::query("CREATE TABLE public.made_meanwhile (x int)")
            .execute(&target.pool)
            .await
            .unwrap();
        holder.unlock().await.unwrap();
    };
    let (restored, ()) = tokio::join!(restoring, meanwhile);
    let tables = tables_of(&target.pool).await;
    target.drop_db().await;
    b.source.drop_db().await;
    let e = restored.expect_err("the object made meanwhile stops the restore");
    assert!(e.0.contains("holds 1 object"), "{e}");
    assert_eq!(tables, ["made_meanwhile"]);
}

/// The upgrade to 0075 and no further: once a later migration is applied, the down script of
/// 0075 refuses, as it should, so its test stops at 75 whatever migrations come after it.
async fn upgrade_to_0075(pool: &PgPool) -> Result<(), sqlx::migrate::MigrateError> {
    db::MIGRATOR.run_to(75, pool).await
}

/// Review N7: 0075 rolls back with its down script, and applies again.
#[tokio::test]
async fn migration_0075_rolls_back_and_applies_again() {
    let Some(t) = TestDb::bare("bkdown").await else {
        return;
    };
    upgrade_to_0075(&t.pool).await.expect("the upgrade applies");
    let down = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/rollback/0075_backups.sql"
    ))
    .expect("server/rollback/0075_backups.sql");
    sqlx::raw_sql(sqlx::AssertSqlSafe(down))
        .execute(&t.pool)
        .await
        .unwrap();
    let after_down = tables_of(&t.pool).await;
    let newest: i64 = sqlx::query_scalar("SELECT max(version) FROM _sqlx_migrations")
        .fetch_one(&t.pool)
        .await
        .unwrap();
    upgrade_to_0075(&t.pool)
        .await
        .expect("the upgrade applies again");
    let after_up = tables_of(&t.pool).await;
    t.drop_db().await;
    assert!(newest < 75, "{newest}");
    for table in backup::RECORDS {
        assert!(!after_down.iter().any(|t| t == table), "{table}");
        assert!(after_up.iter().any(|t| t == table), "{table}");
    }
}

/// Review T4: the check's privilege verdict names what grants PUBLIC a privilege the
/// migrations took: a function of theirs, and the database's TEMPORARY that 0062 takes.
#[tokio::test]
async fn the_check_names_what_grants_public_what_the_migrations_closed() {
    let Some(t) = TestDb::new("bkpublic").await else {
        return;
    };
    let mut conn = t.pool.acquire().await.unwrap();
    let (closed, open) = backup::open_to_public(&mut conn).await.unwrap();
    assert!(closed > 0);
    assert!(open.is_empty(), "{open:?}");
    sqlx::query("GRANT EXECUTE ON FUNCTION public.end_face_session() TO PUBLIC")
        .execute(&mut *conn)
        .await
        .unwrap();
    let (_, open) = backup::open_to_public(&mut conn).await.unwrap();
    assert_eq!(open, ["end_face_session()"]);
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "GRANT TEMPORARY ON DATABASE \"{}\" TO PUBLIC",
        t.name
    )))
    .execute(&mut *conn)
    .await
    .unwrap();
    let (_, open) = backup::open_to_public(&mut conn).await.unwrap();
    drop(conn);
    t.drop_db().await;
    assert_eq!(open.len(), 2, "{open:?}");
    assert!(
        open.iter()
            .any(|o| o.starts_with("TEMPORARY on the database ")),
        "{open:?}"
    );
}

/// `path`'s modification time set `secs` seconds back.
fn aged(path: &Path, secs: u64) {
    std::fs::File::open(path)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(secs))
        .unwrap();
}

/// The names in a folder, in order.
fn names_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    names.sort();
    names
}

/// Refuse the configured link itself however the last component was written.
#[tokio::test]
async fn a_backup_refuses_a_link_even_with_a_trailing_separator() {
    let Some(mut b) = Backed::new("bklinkdir").await else {
        return;
    };
    let target = b.out.0.join("existing");
    std::fs::create_dir(&target).unwrap();
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o750)).unwrap();
    let link = b.out.0.join("linked");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    for path in [link.clone(), link.join(""), link.join(".")] {
        b.setup.dir = path;
        let Err(refused) = backup::backup(&b.setup).await else {
            panic!("a linked folder must be refused");
        };
        assert!(refused.0.contains("is not a folder"), "{refused}");
    }
    assert!(names_in(&target).is_empty());
    assert_eq!(
        std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
        0o750
    );
    b.source.drop_db().await;
}

/// A first backup must create its own private folder without an earlier doctor run.
#[tokio::test]
async fn the_first_backup_creates_a_private_folder() {
    let Some(mut b) = Backed::new("bkprivate").await else {
        return;
    };
    b.setup.dir = b.out.0.join("new").join("backups");
    let made = backup::backup(&b.setup).await;
    let mode = std::fs::metadata(&b.setup.dir)
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    b.source.drop_db().await;
    made.expect("first backup");
    assert_eq!(mode, 0o700);
}

/// Review 2, finding 1: a backup folder another account may write is refused before anything in
/// it is touched: no partial folder is made, and the one a killed backup left stays.
#[tokio::test]
async fn a_backup_folder_another_account_may_write_is_refused() {
    let Some(b) = Backed::new("bkopen").await else {
        return;
    };
    // The test's own backup moves aside: a backup in the same second would be refused for its
    // name, whatever the folder's mode.
    std::fs::rename(&b.made.folder, b.out.0.join("kept")).unwrap();
    let left = b.out.0.join(".singularr-20260101T000000Z.partial");
    std::fs::create_dir(&left).unwrap();
    aged(&left, 2 * 86_400);
    let before = names_in(&b.out.0);
    std::fs::set_permissions(&b.out.0, std::fs::Permissions::from_mode(0o777)).unwrap();
    let made = backup::backup(&b.setup).await;
    std::fs::set_permissions(&b.out.0, std::fs::Permissions::from_mode(0o700)).unwrap();
    let after = names_in(&b.out.0);
    let recorded: i64 = sqlx::query_scalar("SELECT count(*) FROM backups WHERE result = 'made'")
        .fetch_one(&b.source.pool)
        .await
        .unwrap();
    b.source.drop_db().await;
    let e = made.expect_err("a backup folder of mode 0777 is refused");
    assert!(
        e.0.contains("may be written by other accounts (mode 0777)"),
        "{e}"
    );
    assert_eq!(after, before);
    // The backup the test began with, alone.
    assert_eq!(recorded, 1);
}

/// Review 2, finding 2: the cleanup removes only what a backup that did not finish left. A
/// finished backup renamed as a partial folder, two days old, holds its manifest: it stays.
#[tokio::test]
async fn a_finished_backup_under_a_partial_name_is_kept() {
    let Some(b) = Backed::new("bkkeep").await else {
        return;
    };
    let renamed = b.out.0.join(".singularr-x.partial");
    std::fs::rename(&b.made.folder, &renamed).unwrap();
    let left = b.out.0.join(".singularr-y.partial");
    std::fs::create_dir(&left).unwrap();
    for path in [
        renamed.join(manifest::FILE),
        renamed.join(manifest::DUMP),
        renamed.clone(),
        left.clone(),
    ] {
        aged(&path, 2 * 86_400);
    }
    let made = backup::backup(&b.setup).await;
    b.source.drop_db().await;
    let made = made.unwrap();
    assert!(
        renamed.join(manifest::FILE).exists() && renamed.join(manifest::DUMP).exists(),
        "the finished backup was removed: {:?}",
        made.lines
    );
    assert!(!left.exists(), "{:?}", made.lines);
    assert!(
        made.lines
            .iter()
            .any(|l| l.starts_with("Removed: 1 partial folder ")),
        "{:?}",
        made.lines
    );
}

/// Review 2, finding 6: a database a restore did not finish is not backed up: its dump would hold
/// the acts open at the backup, and could never load. Nothing is recorded as made.
#[tokio::test]
async fn a_database_whose_restore_did_not_finish_is_not_backed_up() {
    let Some(source) = TestDb::new("bkunfin").await else {
        return;
    };
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE TABLE public.{} (started_at timestamptz NOT NULL DEFAULT now())",
        db::RESTORE_OPEN
    )))
    .execute(&source.pool)
    .await
    .unwrap();
    let keys = Folder::new("bkunfin-keys");
    let tools = Tools::new("bkunfin-tools", None);
    let out = Folder::new("bkunfin-out");
    let setup = setup_for(url_of(&source.name), &out, &tools, &keys, KEY);
    let made = backup::backup(&setup).await;
    let recorded: i64 = sqlx::query_scalar("SELECT count(*) FROM backups WHERE result = 'made'")
        .fetch_one(&source.pool)
        .await
        .unwrap();
    source.drop_db().await;
    let e = made.expect_err("a database a restore did not finish is not backed up");
    assert!(e.0.contains(db::RESTORE_UNFINISHED), "{e}");
    assert_eq!(recorded, 0);
    assert!(names_in(&out.0).is_empty(), "{:?}", names_in(&out.0));
}

/// Review 2, finding 5: what a manifest names reaches a restore's lines printable: an extension's
/// name, a table's name and a table's digest, each with an escape sequence.
#[tokio::test]
async fn what_a_manifest_names_reaches_the_restore_s_lines_printable() {
    let Some(b) = Backed::new("bkshown").await else {
        return;
    };
    let key = key_of(&b.keys, KEY);
    let esc = "\u{1b}[2J";
    let extension = variant(&b.made.folder, &b.out, "extension", |f| {
        resealed(f, &key, |m| {
            m.extensions.push(manifest::Extension {
                name: format!("{esc}x"),
                version: "1.0".into(),
            })
        })
    });
    let table = variant(&b.made.folder, &b.out, "table", |f| {
        resealed(f, &key, |m| {
            let mut t = m.tables[0].clone();
            t.name = format!("{esc}t");
            m.tables.push(t);
        })
    });
    let digest = variant(&b.made.folder, &b.out, "digest", |f| {
        resealed(f, &key, |m| {
            let t = m.tables.iter_mut().find(|t| t.sha256.is_some()).unwrap();
            t.sha256 = Some(format!("{esc}00"));
        })
    });
    let target = TestDb::bare("bkshownt").await.unwrap();
    let mut refused = Vec::new();
    for folder in [&extension, &table, &digest] {
        refused.push(backup::restore(&b.on(&target), folder, false).await);
    }
    let nothing = holds_nothing(&target.pool).await;
    target.drop_db().await;
    b.source.drop_db().await;
    for r in refused {
        let e = r.expect_err("each is refused");
        assert!(!e.0.contains('\u{1b}'), "{:?}", e.0);
        assert!(e.0.contains("?[2J"), "{:?}", e.0);
    }
    assert!(nothing);
}

/// Review 2, finding 8: a backup's manifest or dump that is a link is refused, even to a private
/// file of its own folder: they are opened with no link followed (O_NOFOLLOW).
#[tokio::test]
async fn a_manifest_or_dump_that_is_a_link_is_refused() {
    let Some(b) = Backed::new("bklink").await else {
        return;
    };
    let target = TestDb::bare("bklinkt").await.unwrap();
    let mut refused = Vec::new();
    for file in [manifest::FILE, manifest::DUMP] {
        let linked = variant(&b.made.folder, &b.out, &format!("link-{file}"), |f| {
            let real = f.join(format!("real-{file}"));
            std::fs::rename(f.join(file), &real).unwrap();
            std::os::unix::fs::symlink(&real, f.join(file)).unwrap();
        });
        refused.push((file, backup::restore(&b.on(&target), &linked, false).await));
    }
    let nothing = holds_nothing(&target.pool).await;
    target.drop_db().await;
    b.source.drop_db().await;
    for (file, r) in refused {
        let e = r.expect_err(file);
        assert!(
            e.0.contains(&format!("{file} cannot be opened")),
            "{file}: {e}"
        );
    }
    assert!(nothing);
}

/// Review 2, finding 8: a start that waited for the migrations' lock while a restore held it
/// looks again once it has the lock: a restore that stopped meanwhile left its marker, and the
/// start refuses the database (core::db::migrate's second look).
#[tokio::test]
async fn a_start_that_waited_for_a_restore_refuses_what_it_left() {
    use sqlx::Connection;
    use sqlx::migrate::Migrate;
    let Some(t) = TestDb::new("bkwait").await else {
        return;
    };
    let mut holder = sqlx::PgConnection::connect(&url_of(&t.name)).await.unwrap();
    holder.lock().await.unwrap();
    let starting = db::migrate(&t.pool);
    let meanwhile = async {
        // The start waits for the lock the holder has.
        loop {
            let waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_locks l JOIN pg_database d ON d.oid = l.database
                                WHERE l.locktype = 'advisory' AND NOT l.granted
                                  AND d.datname = current_database())",
            )
            .fetch_one(&t.pool)
            .await
            .unwrap();
            if waiting {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "CREATE TABLE public.{} (started_at timestamptz NOT NULL DEFAULT now())",
            db::RESTORE_OPEN
        )))
        .execute(&mut holder)
        .await
        .unwrap();
        holder.unlock().await.unwrap();
    };
    let (started, ()) = tokio::join!(starting, meanwhile);
    t.drop_db().await;
    let e = started.expect_err("a start takes a database whose restore did not finish");
    assert!(e.to_string().contains("did not finish"), "{e}");
}

/// Review 2, finding 8: the server's maintenance database is no target by its name alone (it is
/// no template), for a restore or a check. The backup names an extension no server has, so that a
/// restore its name did not stop ends before it writes anything.
#[tokio::test]
async fn the_maintenance_database_is_no_target_by_its_name() {
    let Some(b) = Backed::new("bkmaint").await else {
        return;
    };
    let key = key_of(&b.keys, KEY);
    let guarded = variant(&b.made.folder, &b.out, "guarded", |f| {
        resealed(f, &key, |m| {
            m.extensions.push(manifest::Extension {
                name: "no_such_extension".into(),
                version: "1.0".into(),
            })
        })
    });
    let on_maintenance = Setup {
        database_url: url_of("postgres"),
        ..b.setup.clone()
    };
    let restored = backup::restore(&on_maintenance, &guarded, false).await;
    let checked = backup::restore_check(&b.setup, &guarded, &url_of("postgres"), false).await;
    b.source.drop_db().await;
    let e = restored.expect_err("a restore into the maintenance database is refused");
    assert!(e.0.contains("maintenance database"), "{e}");
    let e = checked.expect_err("a check in the maintenance database is refused");
    assert!(e.0.contains("maintenance database"), "{e}");
}

/// Review 2, finding 7: a plain login restores into a database where a superuser made the
/// backup's extension, as the refusal of T2 advises: the dump's comment on the extension, which
/// only the extension's owner may write, does not stop it.
#[tokio::test]
async fn a_plain_login_restores_where_a_superuser_made_the_extension() {
    let password = backup_password();
    let Some((source, owner)) = login_db("bksuext", &password, true).await else {
        return;
    };
    let keys = Folder::new("bksuext-keys");
    let tools = Tools::new("bksuext-tools", None);
    let out = Folder::new("bksuext-out");
    let setup = setup_for(
        tcp_url(&source.name, &owner, &password),
        &out,
        &tools,
        &keys,
        KEY,
    );
    let made = backup::backup(&setup).await.unwrap();
    let extensions: Vec<String> = made
        .manifest
        .extensions
        .iter()
        .map(|e| e.name.clone())
        .collect();
    let (target, restorer) = login_db("bksuextb", &password, false).await.unwrap();
    // The server's superuser makes them in the bare target, before the plain login restores.
    let superuser = PgPoolOptions::new()
        .max_connections(1)
        .connect(&url_of(&target.name))
        .await
        .unwrap();
    for name in &extensions {
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "CREATE EXTENSION IF NOT EXISTS \"{name}\""
        )))
        .execute(&superuser)
        .await
        .unwrap();
    }
    superuser.close().await;
    let on_target = Setup {
        database_url: tcp_url(&target.name, &restorer, &password),
        ..setup.clone()
    };
    let restored = backup::restore(&on_target, &made.folder, false).await;
    let admin = source.admin.clone();
    source.drop_db().await;
    target.drop_db().await;
    drop_roles(&admin, &[owner.as_str(), restorer.as_str()]).await;
    assert!(extensions.iter().any(|e| e == "pg_trgm"), "{extensions:?}");
    let restored = restored.expect("the plain login restores");
    assert!(restored.verified);
}

// The owner's sign-in in a backup (#282) ---------------------------------------------------------

/// The sign-in's tables whose rows a backup leaves out: its sessions, known devices and pending
/// codes.
const SIGN_IN_STATE: [&str; 3] = ["owner_codes", "owner_devices", "owner_sessions"];
const OWNER_EMAIL: &str = "owner@example.com";
const OWNER_PASSWORD: &str = "test password one";

/// The time the sign-in's clock stands at in these tests.
fn signin_t0() -> chrono::DateTime<chrono::Utc> {
    "2026-12-01T12:00:00Z".parse().unwrap()
}

/// The owner's sign-in over `pool` with the connection key in force ([`KEY`]), its clock at
/// [`signin_t0`].
fn owner_sign_in(pool: &PgPool, keys: &Folder) -> SignIn {
    let settings = signin::Settings {
        password: true,
        idle: chrono::Duration::hours(12),
        limit: chrono::Duration::days(30),
        hashing: Hashing::FOR_TESTS,
    };
    let place = KeyPlace {
        dir: keys.0.clone(),
        deployment: Some(KEY.to_string()),
    };
    let sign_in = SignIn::new(
        pool.clone(),
        Journal::new(),
        settings,
        false,
        Vec::new(),
        Some(place),
    );
    sign_in.set_now(Some(signin_t0()));
    sign_in
}

/// A browser's headers carrying these cookies.
fn cookies(pairs: &[(&str, &str)]) -> HeaderMap {
    let jar: Vec<String> = pairs.iter().map(|(n, v)| format!("{n}={v}")).collect();
    let mut headers = HeaderMap::new();
    headers.insert(axum::http::header::COOKIE, jar.join("; ").parse().unwrap());
    headers
}

/// The bytes of an authenticator key written in base32.
fn base32_bytes(text: &str) -> Vec<u8> {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let (mut bits, mut held, mut out) = (0u32, 0u32, Vec::new());
    for c in text.bytes() {
        let v = ALPHABET.iter().position(|a| *a == c).unwrap() as u32;
        bits = (bits << 5) | v;
        held += 5;
        if held >= 8 {
            held -= 8;
            out.push((bits >> held) as u8);
            bits &= (1 << held) - 1;
        }
    }
    out
}

/// The app's code for the sign-in's present step.
fn app_code(sign_in: &SignIn, key: &[u8]) -> String {
    let step = totp::step_of(sign_in.now().timestamp());
    format!("{:06}", totp::code_at(key, step as u64))
}

/// What an owner leaves in the database: the account made with the setup code, the second factor
/// on with its recovery codes, a signed-in session, a known device and a pending reset code. The
/// session's token and the app's key.
async fn seed_owner(sign_in: &SignIn) -> (String, Vec<u8>) {
    let here = sign_in.source(Some(IpAddr::from([127, 0, 0, 1])), &HeaderMap::new());
    let setup = sign_in.prepare().await.unwrap().expect("a setup code");
    let started = sign_in
        .setup(
            &here,
            &HeaderMap::new(),
            &setup,
            OWNER_EMAIL,
            OWNER_PASSWORD,
        )
        .await
        .unwrap();
    let device = started.device.clone().expect("a new known device");
    let browser = cookies(&[
        (signin::SESSION_COOKIE, &started.token),
        (signin::DEVICE_COOKIE, &device),
    ]);
    let session = sign_in
        .session(&browser)
        .await
        .unwrap()
        .expect("the session");
    let new = sign_in
        .second_factor_begin(&here, &browser, OWNER_PASSWORD)
        .await
        .unwrap();
    let key = base32_bytes(&new.key);
    let codes = sign_in
        .second_factor_confirm(&session, &here, &browser, &app_code(sign_in, &key))
        .await
        .unwrap();
    assert_eq!(codes.len(), signin::RECOVERY_CODES);
    sign_in.reset_code().await.unwrap().expect("a reset code");
    (started.token.clone(), key)
}

/// On a restored database: the owner signs in from another browser with the password and the
/// app's code, a minute on; the password alone is refused.
async fn owner_signs_in_again(restored: &SignIn, key: &[u8]) {
    restored.set_now(Some(signin_t0() + chrono::Duration::seconds(60)));
    let there = restored.source(Some(IpAddr::from([10, 0, 0, 21])), &HeaderMap::new());
    let refused = restored
        .sign_in(&there, &HeaderMap::new(), OWNER_EMAIL, OWNER_PASSWORD, None)
        .await;
    assert!(
        matches!(refused, Err(signin::Refused::Wrong)),
        "{refused:?}"
    );
    let started = restored
        .sign_in(
            &there,
            &HeaderMap::new(),
            OWNER_EMAIL,
            OWNER_PASSWORD,
            Some(&app_code(restored, key)),
        )
        .await
        .unwrap();
    let now = cookies(&[(signin::SESSION_COOKIE, &started.token)]);
    assert!(restored.session(&now).await.unwrap().is_some());
}

impl Tools {
    /// pg_dump keeps the rows of `tables` whatever the backup leaves out, as the version before
    /// dumped them.
    fn keeping_rows_of(self, tables: &[&str]) -> Tools {
        let path = self.0.0.join("pg_dump");
        let script = std::fs::read_to_string(&path).unwrap();
        let names: Vec<String> = tables.iter().map(|t| format!("*{t}*")).collect();
        let filter = format!(
            "for a do shift; case \"$a\" in --exclude-table-data=*) case \"$a\" in {}) continue ;; esac ;; esac; set -- \"$@\" \"$a\"; done\n",
            names.join("|")
        );
        let script = script.replacen("#!/bin/sh\n", &format!("#!/bin/sh\n{filter}"), 1);
        std::fs::write(&path, script).unwrap();
        self
    }
}

/// #282: a backup leaves out the sign-in's sessions, known devices and pending codes, and its
/// manifest names them; it keeps the owner account, the second factor and the recovery codes. A
/// restore of it signs the owner in with the password and the second factor, and the session
/// cookie of before is refused. Its check opens the second factor's sealed key.
#[tokio::test]
async fn a_backup_keeps_the_owner_account_and_leaves_out_sessions_devices_and_codes() {
    let Some(source) = TestDb::new("bksignin").await else {
        return;
    };
    let keys = Folder::new("bksignin-keys");
    let sign_in = owner_sign_in(&source.pool, &keys);
    let (cookie, key) = seed_owner(&sign_in).await;
    for table in SIGN_IN_STATE {
        assert!(
            !rows_of(&source.pool, table, "true").await.is_empty(),
            "{table}"
        );
    }
    let tools = Tools::new("bksignin-tools", None);
    let out = Folder::new("bksignin-out");
    let setup = setup_for(url_of(&source.name), &out, &tools, &keys, KEY);
    let made = backup::backup(&setup).await.unwrap();
    eprintln!("{}", made.lines.join("\n"));
    let m = &made.manifest;
    for table in SIGN_IN_STATE {
        assert!(
            m.left_out.iter().any(|t| t == table),
            "{table}: {:?}",
            m.left_out
        );
        assert!(!m.tables.iter().any(|t| t.name == table), "{table}");
    }
    for table in ["owner_account", "owner_recovery_codes"] {
        assert!(
            m.tables.iter().any(|t| t.name == table && t.rows > 0),
            "{table}"
        );
    }

    let target = TestDb::bare("bksignint").await.unwrap();
    let on_target = Setup {
        database_url: url_of(&target.name),
        ..setup.clone()
    };
    let restored = backup::restore(&on_target, &made.folder, false)
        .await
        .unwrap();
    eprintln!("{}", restored.lines.join("\n"));
    for table in SIGN_IN_STATE {
        assert!(
            rows_of(&target.pool, table, "true").await.is_empty(),
            "{table}"
        );
    }
    for table in ["owner_account", "owner_recovery_codes"] {
        assert_eq!(
            rows_of(&source.pool, table, "true").await,
            rows_of(&target.pool, table, "true").await,
            "{table}"
        );
    }
    // The restored installation's start, then the owner.
    let again = owner_sign_in(&target.pool, &keys);
    assert!(again.prepare().await.unwrap().is_none(), "a setup code");
    let before = cookies(&[(signin::SESSION_COOKIE, &cookie)]);
    assert!(
        again.session(&before).await.unwrap().is_none(),
        "the session of before is in force"
    );
    owner_signs_in_again(&again, &key).await;

    // The check restores it into a scratch database and opens the sealed key there.
    let scratch = TestDb::bare("bksignins").await.unwrap();
    let checked = backup::restore_check(&setup, &made.folder, &url_of(&scratch.name), false)
        .await
        .unwrap();
    eprintln!("{}", checked.lines.join("\n"));
    assert_eq!(checked.verdict, Verdict::Verified, "{:?}", checked.lines);
    assert!(
        checked
            .lines
            .iter()
            .any(|l| l == "Sealed values: 1 of 1 open with the connection key in force"),
        "{:?}",
        checked.lines
    );
    scratch.drop_db().await;
    target.drop_db().await;
    source.drop_db().await;
}

/// #282: a backup made before the sign-in's sessions, devices and codes were left out (its dump
/// holds their rows, its manifest names them among its tables) still restores, and the owner
/// signs in with the password and the second factor.
#[tokio::test]
async fn a_backup_from_before_that_holds_sessions_and_codes_restores() {
    let Some(source) = TestDb::new("bkbefore").await else {
        return;
    };
    let keys = Folder::new("bkbefore-keys");
    let sign_in = owner_sign_in(&source.pool, &keys);
    let (_, key) = seed_owner(&sign_in).await;
    let mut rows = Vec::new();
    for table in SIGN_IN_STATE {
        let n = rows_of(&source.pool, table, "true").await.len() as i64;
        assert!(n > 0, "{table}");
        rows.push((table, n));
    }
    let tools = Tools::new("bkbefore-tools", None).keeping_rows_of(&SIGN_IN_STATE);
    let out = Folder::new("bkbefore-out");
    let setup = setup_for(url_of(&source.name), &out, &tools, &keys, KEY);
    let made = backup::backup(&setup).await.unwrap();
    // The manifest as the version before wrote it: the tables among its tables, with their rows.
    resealed(&made.folder, &key_of(&keys, KEY), |m| {
        for (table, n) in &rows {
            m.left_out.retain(|t| t != table);
            if !m.tables.iter().any(|t| t.name == *table) {
                m.tables.push(manifest::Table {
                    name: table.to_string(),
                    rows: *n,
                    sha256: None,
                });
            }
        }
        m.tables.sort_by(|a, b| a.name.cmp(&b.name));
    });
    let target = TestDb::bare("bkbeforet").await.unwrap();
    let on_target = Setup {
        database_url: url_of(&target.name),
        ..setup.clone()
    };
    let restored = backup::restore(&on_target, &made.folder, false)
        .await
        .unwrap();
    eprintln!("{}", restored.lines.join("\n"));
    assert!(restored.verified);
    for table in ["owner_account", "owner_recovery_codes"] {
        assert_eq!(
            rows_of(&source.pool, table, "true").await,
            rows_of(&target.pool, table, "true").await,
            "{table}"
        );
    }
    for table in SIGN_IN_STATE {
        assert!(
            rows_of(&target.pool, table, "true").await.is_empty(),
            "{table}"
        );
    }
    let again = owner_sign_in(&target.pool, &keys);
    assert!(again.prepare().await.unwrap().is_none(), "a setup code");
    owner_signs_in_again(&again, &key).await;
    target.drop_db().await;
    source.drop_db().await;
}

async fn same_contents(source: &PgPool, target: &PgPool, tables: &[&str]) {
    for table in tables {
        let before = rows_of(source, table, "true").await;
        assert!(!before.is_empty(), "empty fixture for {table}");
        // Never include credentials, grants or paths in a mismatch.
        assert!(
            before == rows_of(target, table, "true").await,
            "changed {table}"
        );
    }
}

/// Restore a populated 0112 workspace alongside the source. Rehearse the schema
/// change in both directions without ever starting another writer on that library.
#[tokio::test]
async fn populated_upgrade_and_rollback_keep_the_library_and_saved_policy() {
    use singularr_core::profile::{List, ListKind};
    let Some(template) = super::native_import::template() else {
        return;
    };
    let Some(source) = TestDb::bare("bkupgrade").await else {
        return;
    };
    db::MIGRATOR.run_to(112, &source.pool).await.unwrap();
    let media = Folder::new("bk-media");
    let movie = media.0.join("Clip.mkv");
    let subtitle = media.0.join("Clip.en.srt");
    let captions = b"1\n00:00:00,000 --> 00:00:00,500\nTest\n";
    super::native_import::video(&movie);
    std::fs::write(&subtitle, captions).unwrap();
    let root = media.root();
    let lib = folder_library(&source.pool, "video", "Recovery clips", &[root.as_str()]).await;

    let journal = Journal::new();
    // Today's passes fill the older database. What it does not have yet stands in empty while they
    // run.
    sqlx::raw_sql(
        "CREATE TABLE title_numbers (kind text, known text, number bigint, found_by text,
         asked_at timestamptz);
         CREATE TABLE file_releases (title_id bigint, file text, release_name text);
         ALTER TABLE copies ADD COLUMN recorded_languages text[]",
    )
    .execute(&source.pool)
    .await
    .unwrap();
    recorded_catalog(&source.pool, &journal, &Recorded::new()).await;
    sqlx::raw_sql(
        "DROP TABLE title_numbers; DROP TABLE file_releases;
         ALTER TABLE copies DROP COLUMN recorded_languages",
    )
    .execute(&source.pool)
    .await
    .unwrap();
    face_data(&source.pool).await;
    seed_workspace(&source.pool).await;
    let st = state_with(&source.pool, journal.clone(), &[]);
    let (_, expected, _) = policy::saved::change(
        &source.pool,
        &journal,
        policy::saved::Change {
            action: "list_saved",
            subject: "list:recovery",
            actor: "user:fixture",
        },
        || policy::saved::imported(&ActivePolicy::builtin(), &st.config, None),
        |m| {
            m.lists.push(List {
                id: "recovery".into(),
                name: "Recovery groups".into(),
                kind: ListKind::Group,
                members: vec!["EXAMPLE".into()],
                ..Default::default()
            });
            Ok(())
        },
    )
    .await
    .unwrap();
    let tools = Tools::new("bkupgrade-tools", None);
    let keys = Folder::new("bkupgrade-keys");
    seed_owner_keys(&source.pool, &key_of(&keys, KEY)).await;
    let out = Folder::new("bkupgrade-out");
    let setup = setup_for(url_of(&source.name), &out, &tools, &keys, KEY);
    let made = backup::backup(&setup).await.unwrap();

    let scratch = TestDb::bare("bkupcheck").await.unwrap();
    let check = backup::restore_check(&setup, &made.folder, &url_of(&scratch.name), false)
        .await
        .unwrap();
    assert_eq!(check.verdict, Verdict::Verified);
    scratch.drop_db().await;
    let dest = TestDb::bare("bkupdest").await.unwrap();
    let target = Setup {
        database_url: url_of(&dest.name),
        ..setup
    };
    assert!(
        backup::restore(&target, &made.folder, false)
            .await
            .unwrap()
            .verified
    );
    let tables = [
        "policy_models",
        "defined_libraries",
        "titles",
        "copies",
        "plays",
        "requests",
        "api_keys",
        "processing_rules",
        "settings",
        "owner_account",
    ];
    let acl = acl_state(&source.pool, None).await;
    for version in [113, 112, 113] {
        if version == 112 {
            sqlx::raw_sql(include_str!("../../rollback/0113_manager_connections.sql"))
                .execute(&dest.pool)
                .await
                .unwrap();
            assert_eq!(acl_state(&dest.pool, None).await, acl);
        } else {
            // Pin only this historical step, then take the hold as db::migrate does.
            db::MIGRATOR.run_to(version, &dest.pool).await.unwrap();
            singularr_platform::hold::take_up(&dest.pool).await.unwrap();
        }
        let latest: i64 =
            sqlx::query_scalar("SELECT max(version) FROM _sqlx_migrations WHERE success")
                .fetch_one(&dest.pool)
                .await
                .unwrap();
        assert_eq!(latest, version);
        same_contents(&source.pool, &dest.pool, &tables).await;
        let saved = policy::saved::latest(&dest.pool).await.unwrap().unwrap();
        assert!(saved.hash == expected.hash && saved.version == expected.version);
        assert!(!saved.model.profiles.is_empty());
        assert!(
            saved
                .model
                .lists
                .iter()
                .any(|l| l.id == "recovery" && l.members == ["EXAMPLE"])
        );
        assert_eq!(
            rows_of(&dest.pool, "workspace_holds", "resumed_at IS NULL")
                .await
                .len(),
            1
        );
    }

    // The database holds the path. The real files must still be mounted separately.
    let recovered: String = sqlx::query_scalar(
        "SELECT definition #>> '{destinations,0,root}' FROM defined_libraries WHERE id=$1",
    )
    .bind(lib)
    .fetch_one(&dest.pool)
    .await
    .unwrap();
    assert!(recovered == root);
    let clip = Path::new(&recovered).join("Clip.mkv");
    assert!(std::fs::read(clip.as_path()).unwrap() == std::fs::read(template).unwrap());
    assert!(std::fs::read(Path::new(&recovered).join("Clip.en.srt")).unwrap() == captions);
    assert!(
        std::process::Command::new("/usr/local/bin/ffmpeg")
            .args(["-nostdin", "-v", "error", "-xerror", "-i"])
            .arg(clip)
            .args(["-map", "0:v:0", "-map", "0:a:0", "-f", "null", "-"])
            .status()
            .unwrap()
            .success()
    );
    dest.drop_db().await;
    source.drop_db().await;
}
