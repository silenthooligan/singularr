//! Backups of the workspace's database, their restore into an empty database, and a check that
//! proves a backup restores (GitHub #73, part B1). Three commands of `singularrd`:
//!
//!   singularrd backup                    a folder `singularr-<UTC time>/` in SINGULARR_BACKUP_DIR
//!   singularrd restore <folder>          into the database of DATABASE_URL, which holds nothing
//!   SINGULARR_RESTORE_CHECK_DATABASE_URL=<scratch> singularrd restore-check <folder>
//!                                        (or --database-url <scratch>, which puts its password
//!                                        in the process list)
//!
//! A backup is `pg_dump --format=custom` of one snapshot (`database.dump`) and its manifest
//! (`manifest.json`, [`manifest`]), read in that snapshot and sealed with a key the connection key
//! derives. The connection key is never in it. The commands send no act and call no service.
//! `tools/public/overlay/docs/backup.md` is the owner's account.

pub mod manifest;
mod store;
mod tools;

pub use store::BackupHistory;
pub(crate) use store::history;

use crate::core::config::Config;
use crate::core::db::MIGRATOR;
use crate::core::hold;
use crate::core::journal::{self, Journal};
use crate::core::outbox;
use chrono::{DateTime, Utc};
use manifest::{Manifest, Opened};
use singularr_platform::credentials::CredentialKey;
use sqlx::migrate::Migrate;
use sqlx::{Connection, PgConnection};
use std::path::{Path, PathBuf};
use tools::{Target, Tool};

/// The tables whose rows a backup leaves out (their definitions are in it): a restored
/// installation fills them again at its first pass. The index pass after every start writes the
/// built-in search index whole, and what each provider was given.
pub const LEFT_OUT: &[&str] = &["search_documents", "search_state"];

/// The tables whose rows a backup leaves out by design: they describe this host's backup files
/// and the checks of them.
pub const RECORDS: &[&str] = &["backups", "restore_checks"];

/// The sign-in's tables whose rows a backup leaves out (#282): its sessions, its known devices
/// and its pending setup and reset codes. A restored installation has no session in force and
/// knows no device; its start makes a setup code when it needs one, and `singularrd
/// reset-password` a reset code. The owner account, the second factor and the recovery codes
/// stay in the backup. A backup made before holds their rows, and still restores.
pub const SIGN_IN: &[&str] = &["owner_codes", "owner_devices", "owner_sessions"];

/// The sealed columns, as `table.column`: each value opens with the connection key under the
/// context its owner builds.
pub const SEALED: &[&str] = &[
    "manager_connections.sealed_key",
    "native_indexers.sealed_key",
    "owner_account.totp_key_sealed",
    "owner_account.totp_pending_sealed",
    "plex_connection.sealed_token",
    "push_signing_key.sealed",
    "release_links.sealed",
    "service_connections.sealed",
];

/// The sealed columns the check does not open: the email addresses of the people who request,
/// sealed by the request site for the address key, which the connection key derives. A restore
/// removes them, and each person's next sign-in brings theirs again.
pub const SEALED_ADDRESSES: &[&str] =
    &["request_addresses.sealed", "request_letter_choices.sealed"];

/// What a restore check reads back, by group: one line each with its tables' rows.
pub const GROUPS: &[(&str, &[&str])] = &[
    (
        "Settings",
        &[
            "settings",
            "setup_state",
            "integration_access",
            "integration_actions",
            "manager_connections",
            "service_connections",
            "push_signing_key",
        ],
    ),
    ("Keys and grants", &["api_keys"]),
    (
        "Rules",
        &["processing_rules", "policy_models", "policy_versions"],
    ),
    (
        "Requests and their scopes",
        &["requests", "request_intents", "request_media"],
    ),
    ("History", &["events", "plays", "processing_runs", "acts"]),
];

/// The actor of the events a restore journals.
pub const ACTOR: &str = "restore";

/// Where backups go when SINGULARR_BACKUP_DIR is not set.
pub const DEFAULT_DIR: &str = "/backups";

/// What `--unverified-source` means, printed before such a restore.
pub const UNVERIFIED: &str = "--unverified-source: the backup's seal is not checked. Its dump is SQL that runs with this login's rights: restore it only when you know where it comes from.";

/// What a restore says when the manifest's seal fails.
const SEAL_FAILS: &str = "The manifest's seal does not verify with the connection key in force: the backup was changed, or it was sealed under another installation's key. Put that installation's key in place (SINGULARR_CONNECTION_KEY, or connection.key in the data folder), or restore with --unverified-source, only when you know where the backup comes from.";

/// What a check says when the manifest's seal did not verify and `--unverified-source` let it
/// go on.
const SEAL_UNVERIFIED: &str = "The manifest's seal did not verify with the connection key in force (--unverified-source): the dump loads, but nothing shows where it came from";

/// A partial folder a backup left is named by the doctor after this long, and removed by the
/// next backup after [`LEFT_PARTIAL_REMOVED`]: neither the folder nor a file in it changed since.
pub const LEFT_PARTIAL_SHOWN: std::time::Duration = std::time::Duration::from_secs(3600);
pub const LEFT_PARTIAL_REMOVED: std::time::Duration = std::time::Duration::from_secs(86_400);

/// The largest `manifest.json` a restore reads: a manifest of a few hundred tables is a few
/// dozen kilobytes.
const MANIFEST_MAX: u64 = 1 << 20;

/// What `pg_restore` printed when it failed starts with this, in the lines a check prints.
const RESTORE_SAID: &str = "pg_restore printed: ";

/// How the commands are run. The scratch database of a check is named by the environment
/// first: `--database-url` puts its password in the process list.
pub const USAGE: &str = "usage: singularrd backup | singularrd restore <folder> [--unverified-source] | SINGULARR_RESTORE_CHECK_DATABASE_URL=<scratch> singularrd restore-check <folder> [--unverified-source] (or --database-url <scratch>, which puts its password in the process list)";

/// What `--database-url` says when its address holds a password.
pub const PASSWORD_IN_FLAG: &str = "--database-url holds a password, which the process list shows while the check runs: name the scratch database in SINGULARR_RESTORE_CHECK_DATABASE_URL instead.";

/// The warning for a scratch database named by `--database-url`: `Some` when its address holds a
/// password.
pub fn flag_warning(url: &str) -> Option<&'static str> {
    Target::parse(url)
        .ok()
        .filter(Target::has_password)
        .map(|_| PASSWORD_IN_FLAG)
}

/// What a backup says of the key it never holds.
const KEEP_KEY: &str = "The connection key is not in the backup: keep it apart (SINGULARR_CONNECTION_KEY, or connection.key in the data folder). Without it the saved credentials do not open after a restore.";

/// What the commands read: the server's configuration, SINGULARR_BACKUP_DIR and SINGULARR_PG_BIN.
/// No `Debug`: it holds the database's password and the connection key.
#[derive(Clone)]
pub struct Setup {
    /// The workspace's database (`DATABASE_URL`): the one backed up, restored into, or whose
    /// backup is checked.
    pub database_url: String,
    /// Where `backup` writes its folders.
    pub dir: PathBuf,
    /// The folder of `pg_dump` and `pg_restore`. `None`: they are found on `PATH`.
    pub pg_bin: Option<PathBuf>,
    /// The data folder, which holds `connection.key` when the key is not in the environment.
    pub data_dir: PathBuf,
    /// The connection key from the environment (`SINGULARR_CONNECTION_KEY`).
    pub connection_key: Option<String>,
}

impl Setup {
    pub fn from_config(config: &Config) -> Setup {
        let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
        Setup {
            database_url: config.bootstrap.database_url.clone(),
            dir: var("SINGULARR_BACKUP_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(DEFAULT_DIR)),
            pg_bin: var("SINGULARR_PG_BIN").map(PathBuf::from),
            data_dir: PathBuf::from(&config.geoip.data_dir),
            connection_key: config.connection_key.clone(),
        }
    }
}

/// Why a command stopped, in one line for the owner. A restore that stopped leaves the database
/// as it found it: empty.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused(pub String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<String> for Refused {
    fn from(words: String) -> Refused {
        Refused(words)
    }
}

impl From<&str> for Refused {
    fn from(words: &str) -> Refused {
        Refused(words.to_string())
    }
}

/// A backup made.
#[derive(Debug, Clone)]
pub struct Made {
    /// Its folder: `singularr-<UTC time>` in the backup folder.
    pub folder: PathBuf,
    pub manifest: Manifest,
    /// What the command prints.
    pub lines: Vec<String>,
}

/// A backup restored.
#[derive(Debug, Clone)]
pub struct Restored {
    pub manifest: Manifest,
    /// The manifest's seal verified with the connection key in force. False only with
    /// `--unverified-source`.
    pub verified: bool,
    /// The acts that were pending or sending in the backup, now unknown.
    pub acts: Vec<i64>,
    pub lines: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Verified,
    /// Why not.
    Failed(String),
}

/// A backup checked: restored into a scratch database and read back.
#[derive(Debug, Clone)]
pub struct Checked {
    pub verdict: Verdict,
    /// The group lines, then the verdict's.
    pub lines: Vec<String>,
}

/// The program that makes a backup, as `singularrd version` names it.
fn program() -> String {
    format!(
        "singularrd {} (build {})",
        env!("CARGO_PKG_VERSION"),
        env!("SINGULARR_BUILD_ID")
    )
}

async fn connect(target: &Target) -> Result<PgConnection, Refused> {
    PgConnection::connect_with(&target.options)
        .await
        .map_err(|e| Refused(format!("The database {} did not answer: {e}", target.shown)))
}

fn read_failed(target: &Target, e: sqlx::Error) -> Refused {
    Refused(format!("The database {} was not read: {e}", target.shown))
}

fn connection_key(setup: &Setup, create: bool) -> Result<CredentialKey, Refused> {
    CredentialKey::load(&setup.data_dir, setup.connection_key.as_deref(), create).map_err(|e| {
        Refused(format!(
            "{e}: the connection key comes from SINGULARR_CONNECTION_KEY, or from connection.key in the data folder ({})",
            setup.data_dir.display()
        ))
    })
}

/// The key a backup's manifest is sealed with. A missing key is made only when the database
/// holds no sealed value, as saving the first connection makes it: a new key opens none of the
/// values sealed before, and would hide the lost one behind backups whose seals verify.
async fn backup_key(
    setup: &Setup,
    conn: &mut PgConnection,
    target: &Target,
) -> Result<CredentialKey, Refused> {
    let file = setup.data_dir.join("connection.key");
    let missing = setup.connection_key.is_none()
        && std::fs::symlink_metadata(&file)
            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
    if !missing {
        return connection_key(setup, false);
    }
    let mut sealed = 0i64;
    for column in SEALED {
        if store::has_column(conn, column)
            .await
            .map_err(|e| read_failed(target, e))?
        {
            sealed += store::sealed_count(conn, column)
                .await
                .map_err(|e| read_failed(target, e))?;
        }
    }
    if sealed > 0 {
        return Err(Refused(format!(
            "The database holds {} and the connection key is missing: put connection.key back in the data folder ({}), or set SINGULARR_CONNECTION_KEY, then back up. A new key would open none of them.",
            crate::core::units::counted(sealed, "sealed value", "sealed values"),
            setup.data_dir.display()
        )));
    }
    connection_key(setup, true)
}

/// `mode` on a file or folder of a backup. Other systems keep what they give.
fn restrict(path: &Path, mode: u32) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))?;
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
    Ok(())
}

/// Only a freshly created last component gets new permissions. An
/// existing directory or link must pass the normal ownership checks.
fn prepare_folder(dir: &Path) -> std::io::Result<()> {
    let dir: PathBuf = dir.components().collect();
    if let Some(parent) = dir.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // The parent can be shared. Set the mode at creation and never
    // change permissions on an entry found by this path afterward.
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(&dir) {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        result => result,
    }
}

/// A new folder only its owner reads: 0700.
fn private_dir(path: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)?;
    restrict(path, 0o700)
}

/// A new file only its owner reads (0600), made here (no file or link of that name is opened)
/// and open to write and read.
fn create_private(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(file)
}

/// A new file only its owner reads (0600), written and synced.
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut file = create_private(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// A file, or a folder's entries, on the disk.
fn sync(path: &Path) -> std::io::Result<()> {
    std::fs::File::open(path)?.sync_all()
}

/// The backup folder is this account's and no other account may write it (review 2, finding
/// 1): one that may renames a backup's partial folder away while the backup writes it, and
/// reads or changes the dump. The words are the refusal's and the doctor's.
fn owned_folder(dir: &Path) -> Result<(), String> {
    // A final slash or dot would make the metadata lookup follow a
    // directory link. Remove those without resolving any links.
    let dir: PathBuf = dir.components().collect();
    singularr_platform::credentials::check_owned_dir(&dir).map_err(|e| {
        format!(
            "{e}. The backup folder belongs to the account that backs up, and no other account may write it: another could read or change a backup while it is made."
        )
    })
}

/// The size and the SHA-256 of an open file's bytes, read from its start. The file is given
/// back at its start: what is read next is what was hashed.
async fn digest_open(file: std::fs::File) -> Result<(std::fs::File, u64, String), String> {
    tokio::task::spawn_blocking(move || -> std::io::Result<(std::fs::File, u64, String)> {
        use sha2::{Digest, Sha256};
        use std::io::{Read, Seek, SeekFrom};
        let mut file = file;
        file.seek(SeekFrom::Start(0))?;
        let mut hasher = Sha256::new();
        let mut buffer = vec![0u8; 1 << 20];
        let mut bytes = 0u64;
        loop {
            let n = file.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            hasher.update(&buffer[..n]);
            bytes += n as u64;
        }
        file.seek(SeekFrom::Start(0))?;
        Ok((file, bytes, hex::encode(hasher.finalize())))
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}

/// What a restore says of a backup's folder or file that another account may write, or that
/// is not this account's.
fn not_private(e: std::io::Error) -> Refused {
    Refused(format!(
        "{e}. A backup's folder and its files belong to the account that restores, and no other account may write them: mode 0700 and 0600, as singularrd backup makes them."
    ))
}

/// The partial folders (`.singularr-<time>.partial`) a backup that did not finish left in
/// `dir`, untouched for longer than `age`: neither the folder nor a file in it changed since.
fn partials(dir: &Path, age: std::time::Duration) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let now = std::time::SystemTime::now();
    let old = |m: &std::fs::Metadata| {
        m.modified()
            .ok()
            .and_then(|t| now.duration_since(t).ok())
            .is_some_and(|d| d > age)
    };
    let mut found: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| {
            let name = e.file_name();
            let name = name.to_string_lossy();
            name.starts_with(".singularr-") && name.ends_with(".partial")
        })
        .filter(|e| {
            // The entry itself, not where a link points.
            let Ok(meta) = std::fs::symlink_metadata(e.path()) else {
                return false;
            };
            meta.is_dir()
                && old(&meta)
                && std::fs::read_dir(e.path()).is_ok_and(|inner| {
                    inner
                        .flatten()
                        .all(|f| std::fs::symlink_metadata(f.path()).is_ok_and(|m| old(&m)))
                })
        })
        .map(|e| e.path())
        .collect();
    found.sort();
    found
}

/// `singularrd backup`.
pub async fn backup(setup: &Setup) -> Result<Made, Refused> {
    let started = Utc::now();
    let target = Target::parse(&setup.database_url)?;
    let mut conn = connect(&target).await?;
    let (server_num, server) = store::server_version(&mut conn)
        .await
        .map_err(|e| read_failed(&target, e))?;
    let tool = tools::tool(setup.pg_bin.as_deref(), "pg_dump").await?;
    tools::new_enough(&tool, server_num, &server)?;
    let workspace = store::has_table(&mut conn, "_sqlx_migrations")
        .await
        .map_err(|e| read_failed(&target, e))?;
    if !workspace {
        return Err(Refused(format!(
            "The database {} holds no workspace: no migration has run on it.",
            target.shown
        )));
    }
    // A restore into this database did not finish: its dump would hold the acts still open at
    // the backup, and no restore of it loads (review 2, finding 6).
    if store::has_table(&mut conn, crate::core::db::RESTORE_OPEN)
        .await
        .map_err(|e| read_failed(&target, e))?
    {
        return Err(Refused(format!(
            "The database {}: {}",
            target.shown,
            crate::core::db::RESTORE_UNFINISHED
        )));
    }
    let not_writable = |e: std::io::Error| {
        Refused(format!(
            "The backup folder {} is not writable: {e}",
            setup.dir.display()
        ))
    };
    // The folder before the key: a backup that cannot write makes no key. No other account may
    // write it, before anything in it is touched (review 2, findings 1 and 2).
    prepare_folder(&setup.dir).map_err(not_writable)?;
    owned_folder(&setup.dir).map_err(Refused)?;
    let name = format!("singularr-{}", started.format("%Y%m%dT%H%M%SZ"));
    let folder = setup.dir.join(&name);
    let partial = setup.dir.join(format!(".{name}.partial"));
    if folder.exists() || partial.exists() {
        return Err(Refused(format!(
            "{} exists: one backup a second.",
            folder.display()
        )));
    }
    // What backups killed more than a day ago left goes first. A folder that holds a manifest
    // is a finished backup under another name: it stays.
    let mut removed: i64 = 0;
    for left in partials(&setup.dir, LEFT_PARTIAL_REMOVED) {
        let finished = std::fs::symlink_metadata(left.join(manifest::FILE))
            .map_or_else(|e| e.kind() != std::io::ErrorKind::NotFound, |_| true);
        if !finished && std::fs::remove_dir_all(&left).is_ok() {
            removed += 1;
        }
    }
    private_dir(&partial).map_err(not_writable)?;
    let key = match backup_key(setup, &mut conn, &target).await {
        Ok(key) => key,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&partial);
            return Err(e);
        }
    };
    let mut lines = vec![
        format!("Database: {}, PostgreSQL {server}", target.shown),
        format!("{} {} ({})", tool.name, tool.version, tool.path.display()),
    ];
    if removed > 0 {
        lines.push(format!(
            "Removed: {} that backups which did not finish left more than a day ago",
            crate::core::units::counted(removed, "partial folder", "partial folders")
        ));
    }
    // The dump and its manifest go in a folder of a name no backup has, which takes the backup's
    // name once both are whole.
    let made = dump(
        &mut conn, &target, &tool, &key, &server, &partial, &mut lines,
    )
    .await
    .and_then(|manifest| {
        std::fs::rename(&partial, &folder)
            .and_then(|()| sync(&setup.dir))
            .map(|()| manifest)
            .map_err(|e| Refused(format!("{} was not named: {e}", folder.display())))
    });
    if made.is_err() {
        let _ = std::fs::remove_dir_all(&partial);
    }
    // The record, after the dump and outside its snapshot.
    lines.push(record_backup(&mut conn, started, &folder, &made).await);
    let manifest = made?;
    lines.push(format!("Backup: {}", folder.display()));
    lines.push(KEEP_KEY.to_string());
    Ok(Made {
        folder,
        manifest,
        lines,
    })
}

/// The dump and its manifest, of one snapshot, in the folder `partial`.
async fn dump(
    conn: &mut PgConnection,
    target: &Target,
    tool: &Tool,
    key: &CredentialKey,
    server: &str,
    partial: &Path,
    lines: &mut Vec<String>,
) -> Result<Manifest, Refused> {
    store::begin_reading(conn)
        .await
        .map_err(|e| read_failed(target, e))?;
    let made = dump_in_snapshot(conn, target, tool, key, server, partial, lines).await;
    let ended = if made.is_ok() {
        store::end(conn).await
    } else {
        store::abort(conn).await
    };
    let manifest = made?;
    ended.map_err(|e| read_failed(target, e))?;
    Ok(manifest)
}

async fn dump_in_snapshot(
    conn: &mut PgConnection,
    target: &Target,
    tool: &Tool,
    key: &CredentialKey,
    server: &str,
    partial: &Path,
    lines: &mut Vec<String>,
) -> Result<Manifest, Refused> {
    let (snapshot, taken_at) = store::export_snapshot(conn)
        .await
        .map_err(|e| read_failed(target, e))?;
    let listed = store::tables(conn)
        .await
        .map_err(|e| read_failed(target, e))?;
    let mut left_out: Vec<String> = LEFT_OUT
        .iter()
        .chain(RECORDS)
        .chain(SIGN_IN)
        .filter(|t| listed.iter().any(|l| l.name == **t))
        .map(|t| t.to_string())
        .collect();
    left_out.sort();
    // The dump is made once and reached only through this file from here (review 2, finding
    // 1): pg_dump writes it as its standard output, with no path of its own to open, and it is
    // synced and hashed from the same file.
    let path = partial.join(manifest::DUMP);
    let not_written =
        |e: std::io::Error| Refused(format!("{} was not written: {e}", path.display()));
    let file = create_private(&path).map_err(not_written)?;
    let out = file.try_clone().map_err(not_written)?;
    let mut child = tools::start_dump(tool, target, &snapshot, &left_out, out)?;
    // The manifest is read while pg_dump writes, in the snapshot pg_dump was given.
    let read = read_manifest(conn, &listed, &left_out).await;
    if read.is_err() {
        let _ = child.start_kill();
    }
    let dumped = tools::finished(child, "pg_dump").await;
    let read = read.map_err(|e| read_failed(target, e))?;
    dumped.map_err(|e| Refused(e.to_string()))?;
    file.sync_all().map_err(not_written)?;
    let (_, bytes, sha256) = digest_open(file)
        .await
        .map_err(|e| Refused(format!("{} was not read: {e}", path.display())))?;
    let manifest = Manifest {
        format: manifest::FORMAT,
        program: program(),
        taken_at,
        server: server.to_string(),
        installation: read.installation,
        migrations: read.migrations,
        extensions: read.extensions,
        session: store::SESSION
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect(),
        tables: read.tables,
        left_out,
        sealed: read.sealed,
        dump: manifest::Dump {
            file: manifest::DUMP.to_string(),
            bytes,
            sha256,
        },
    };
    let path = partial.join(manifest::FILE);
    write_private(&path, &manifest::sealed(&manifest, key))
        .map_err(|e| Refused(format!("{} was not written: {e}", path.display())))?;
    let rows: i64 = manifest.tables.iter().map(|t| t.rows).sum();
    lines.push(format!(
        "Snapshot {snapshot}, taken {}",
        manifest.taken_at.to_rfc3339()
    ));
    lines.push(format!(
        "Tables: {} with {rows} rows. Rows left out: {} (refilled at the first start, this host's records, or the sign-in's sessions, known devices and pending codes)",
        manifest.tables.len(),
        manifest.left_out.join(", ")
    ));
    let sealed: i64 = manifest.sealed.iter().map(|s| s.values).sum();
    lines.push(format!(
        "Sealed values: {sealed}, sealed as the database holds them; the key that opens them is not in the backup"
    ));
    lines.push(format!(
        "Dump: {} bytes, SHA-256 {}",
        manifest.dump.bytes, manifest.dump.sha256
    ));
    Ok(manifest)
}

/// What a manifest reads in the snapshot.
struct Readings {
    installation: Option<String>,
    migrations: Vec<manifest::Migration>,
    extensions: Vec<manifest::Extension>,
    tables: Vec<manifest::Table>,
    sealed: Vec<manifest::Sealed>,
}

async fn read_manifest(
    conn: &mut PgConnection,
    listed: &[store::Listed],
    left_out: &[String],
) -> Result<Readings, sqlx::Error> {
    let migrations = store::migrations(conn)
        .await?
        .into_iter()
        .map(|(version, description, checksum)| manifest::Migration {
            version,
            description,
            checksum: hex::encode(checksum),
        })
        .collect();
    let installation = store::installation(conn).await?;
    let extensions = store::extensions(conn)
        .await?
        .into_iter()
        .map(|(name, version)| manifest::Extension { name, version })
        .collect();
    let mut tables = Vec::new();
    for t in listed.iter().filter(|t| !left_out.contains(&t.name)) {
        let (rows, sha256) = store::rows(conn, t).await?;
        tables.push(manifest::Table {
            name: t.name.clone(),
            rows,
            sha256,
        });
    }
    let mut sealed = Vec::new();
    for column in SEALED {
        let table = column.split_once('.').map_or(*column, |(t, _)| t);
        if listed.iter().any(|l| l.name == table) && store::has_column(conn, column).await? {
            sealed.push(manifest::Sealed {
                column: column.to_string(),
                values: store::sealed_count(conn, column).await?,
            });
        }
    }
    Ok(Readings {
        installation,
        migrations,
        extensions,
        tables,
        sealed,
    })
}

/// A backup's row in `backups`, where the database has the table, and the line that says so.
async fn record_backup(
    conn: &mut PgConnection,
    started: DateTime<Utc>,
    folder: &Path,
    made: &Result<Manifest, Refused>,
) -> String {
    match store::has_table(conn, "backups").await {
        Ok(true) => {}
        Ok(false) => {
            return "Record: none, this database has no table of backups yet".to_string();
        }
        Err(e) => return format!("Record: not written: {e}"),
    }
    let folder = folder.display().to_string();
    let record = match made {
        Ok(m) => store::BackupRecord {
            started,
            folder: &folder,
            bytes: i64::try_from(m.dump.bytes).ok(),
            sha256: Some(&m.dump.sha256),
            manifest: serde_json::to_value(m).ok(),
            error: None,
        },
        Err(e) => store::BackupRecord {
            started,
            folder: &folder,
            bytes: None,
            sha256: None,
            manifest: None,
            error: Some(&e.0),
        },
    };
    match store::record_backup(conn, record).await {
        Ok(()) => "Record: a row of backups".to_string(),
        Err(e) => format!("Record: not written: {e}"),
    }
}

/// A backup's manifest, read from its folder. The folder and the file are this account's and
/// no other account may write them (review B1); the file is opened once, with no link followed,
/// and read up to [`MANIFEST_MAX`].
fn open_backup(folder: &Path) -> Result<Opened, Refused> {
    use std::io::Read;
    singularr_platform::credentials::check_owned_dir(folder).map_err(not_private)?;
    let path = folder.join(manifest::FILE);
    let file = singularr_platform::credentials::open_owned(&path).map_err(not_private)?;
    let mut bytes = Vec::new();
    file.take(MANIFEST_MAX + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| Refused(format!("{} cannot be read: {e}", path.display())))?;
    if bytes.len() as u64 > MANIFEST_MAX {
        return Err(Refused(format!(
            "{} is larger than {} bytes: it is not a backup's manifest",
            path.display(),
            MANIFEST_MAX
        )));
    }
    manifest::open(&bytes).map_err(Refused)
}

/// Whether the seal verifies with the connection key in force. Without `--unverified-source`
/// a seal that fails stops the command.
fn seal(setup: &Setup, opened: &Opened, unverified_source: bool) -> Result<bool, Refused> {
    let verified = match connection_key(setup, false) {
        Ok(key) => opened.verifies(&key),
        Err(_) if unverified_source => false,
        Err(e) => {
            return Err(Refused(format!(
                "{e}. The backup's seal is checked with the connection key of the installation that made it."
            )));
        }
    };
    if !verified && !unverified_source {
        return Err(SEAL_FAILS.into());
    }
    Ok(verified)
}

/// The dump, opened once, is the one the manifest describes: it is hashed from that open file
/// and given back at its start, and pg_restore reads that file (review B1). The path is not
/// opened again, so a dump renamed into its place after the digest is not the one that loads.
/// The file is this account's and no other account may write it.
async fn dump_matches(folder: &Path, manifest: &Manifest) -> Result<std::fs::File, Refused> {
    let path = folder.join(manifest::DUMP);
    let file = singularr_platform::credentials::open_owned(&path).map_err(not_private)?;
    let (file, bytes, sha256) = digest_open(file)
        .await
        .map_err(|e| Refused(format!("{} cannot be read: {e}", path.display())))?;
    if bytes != manifest.dump.bytes || sha256 != manifest.dump.sha256 {
        return Err(Refused(format!(
            "database.dump differs from its manifest: {bytes} bytes with SHA-256 {sha256}, the manifest says {} bytes with SHA-256 {}. The file was changed or damaged.",
            manifest.dump.bytes,
            manifest::shown(&manifest.dump.sha256)
        )));
    }
    Ok(file)
}

/// Every migration of the backup is one of this program's, unchanged.
fn known_migrations(manifest: &Manifest) -> Result<(), Refused> {
    for m in &manifest.migrations {
        match MIGRATOR.iter().find(|x| x.version == m.version) {
            None => {
                return Err(Refused(format!(
                    "The backup holds migration {} ({}), which this program does not know: restore it with the Singularr that made it ({}) or a later one.",
                    m.version,
                    manifest::shown(&m.description),
                    manifest::shown(&manifest.program)
                )));
            }
            Some(x) if hex::encode(&x.checksum[..]) != m.checksum => {
                return Err(Refused(format!(
                    "The backup's migration {} ({}) differs from this program's: restore it with the Singularr that made it ({}).",
                    m.version,
                    manifest::shown(&m.description),
                    manifest::shown(&manifest.program)
                )));
            }
            Some(_) => {}
        }
    }
    Ok(())
}

/// The databases a restore never goes into, whatever they hold: a template's copy would go to
/// every database made from it, and the maintenance database is the server's.
const NO_TARGET: &[&str] = &["postgres", "template0", "template1"];

/// The database holds nothing in its schema public and is no template, else the line that
/// refuses it. A restore that did not finish is named as such.
async fn refuse_held(conn: &mut PgConnection, target: &Target) -> Result<(), Refused> {
    let (name, template) = store::database(conn)
        .await
        .map_err(|e| read_failed(target, e))?;
    if template || NO_TARGET.contains(&name.as_str()) {
        return Err(Refused(format!(
            "The database {} is a template or the server's maintenance database: a restore goes only into a new, empty database made for it.",
            target.shown
        )));
    }
    if store::has_table(conn, crate::core::db::RESTORE_OPEN)
        .await
        .map_err(|e| read_failed(target, e))?
    {
        return Err(Refused(format!(
            "The database {}: {}",
            target.shown,
            crate::core::db::RESTORE_UNFINISHED
        )));
    }
    let held = store::held(conn)
        .await
        .map_err(|e| read_failed(target, e))?;
    if held > 0 {
        return Err(Refused(format!(
            "The database {} holds {} in its schema public: a restore goes only into a database that holds nothing. Make a new, empty database for it.",
            target.shown,
            crate::core::units::counted(held, "object", "objects")
        )));
    }
    Ok(())
}

/// `singularrd restore <folder>`, into the database of `setup`.
pub async fn restore(
    setup: &Setup,
    folder: &Path,
    unverified_source: bool,
) -> Result<Restored, Refused> {
    let opened = open_backup(folder)?;
    let verified = seal(setup, &opened, unverified_source)?;
    let dump = dump_matches(folder, &opened.manifest).await?;
    known_migrations(&opened.manifest)?;
    let target = Target::parse(&setup.database_url)?;
    let mut lines = about(folder, &opened.manifest, verified);
    let loaded = load(
        setup,
        &target,
        folder,
        dump,
        &opened.manifest,
        verified,
        unverified_source,
        &mut lines,
    )
    .await;
    let acts = match loaded {
        Ok(acts) => acts,
        // What pg_restore printed goes with the refusal: a restore records nothing.
        Err(e) => {
            return Err(match lines.iter().find(|l| l.starts_with(RESTORE_SAID)) {
                Some(said) => Refused(format!("{e} {said}")),
                None => e,
            });
        }
    };
    lines.push(
        "Next: start Singularr on this database. It applies the migrations newer than the backup's and sets the portal's role again.".to_string(),
    );
    lines.push(
        "Held: every session ended, and from that start nothing is sent and no API key is taken until the owner resumes on the Resume page, at /resume or through the banner at the top of every owner page.".to_string(),
    );
    Ok(Restored {
        manifest: opened.manifest,
        verified,
        acts,
        lines,
    })
}

/// The lines that describe a backup about to load.
fn about(folder: &Path, manifest: &Manifest, verified: bool) -> Vec<String> {
    vec![
        format!(
            "Backup: {}, taken {} by {}",
            folder.display(),
            manifest.taken_at.to_rfc3339(),
            manifest::shown(&manifest.program)
        ),
        if verified {
            "Seal: verified with the connection key in force".to_string()
        } else {
            "Seal: not verified (--unverified-source)".to_string()
        },
        format!(
            "Dump: {} bytes, SHA-256 {}, as its manifest says",
            manifest.dump.bytes,
            manifest::shown(&manifest.dump.sha256)
        ),
    ]
}

/// The backup loaded into `target`, which holds nothing, under the migrations' lock; then its
/// rows held to the manifest, and the privileges, the acts and the journal written in one
/// transaction. A failure after the load undoes it. The acts made unknown.
#[allow(clippy::too_many_arguments)]
async fn load(
    setup: &Setup,
    target: &Target,
    folder: &Path,
    dump: std::fs::File,
    manifest: &Manifest,
    verified: bool,
    unverified_source: bool,
    lines: &mut Vec<String>,
) -> Result<Vec<i64>, Refused> {
    let mut conn = connect(target).await?;
    let (server_num, server) = store::server_version(&mut conn)
        .await
        .map_err(|e| read_failed(target, e))?;
    let tool = tools::tool(setup.pg_bin.as_deref(), "pg_restore").await?;
    tools::new_enough(&tool, server_num, &server)?;
    refuse_held(&mut conn, target).await?;
    // The lock the migrations take: a Singularr that starts on this database meanwhile waits.
    conn.lock()
        .await
        .map_err(|e| Refused(format!("The migrations' lock was not taken: {e}")))?;
    lines.push(format!("Database: {}, PostgreSQL {server}", target.shown));
    lines.push(format!(
        "{} {} ({})",
        tool.name,
        tool.version,
        tool.path.display()
    ));
    let loaded = load_locked(
        &mut conn,
        target,
        &tool,
        folder,
        dump,
        manifest,
        verified,
        unverified_source,
        lines,
    )
    .await;
    let _ = conn.unlock().await;
    loaded
}

#[allow(clippy::too_many_arguments)]
async fn load_locked(
    conn: &mut PgConnection,
    target: &Target,
    tool: &Tool,
    folder: &Path,
    dump: std::fs::File,
    manifest: &Manifest,
    verified: bool,
    unverified_source: bool,
    lines: &mut Vec<String>,
) -> Result<Vec<i64>, Refused> {
    refuse_held(conn, target).await?;
    for e in &manifest.extensions {
        // The name is the manifest's, and the server's words quote it: both shown printable
        // (review 2, finding 5).
        store::can_make_extension(conn, &e.name).await.map_err(|err| {
            Refused(format!(
                "The backup's database has the extension {name}, which this database cannot make: {err}. Install PostgreSQL's extension {name} on its server (the contrib package), or have a superuser make it in this database, then restore again.",
                name = manifest::shown(&e.name),
                err = manifest::shown(&err.to_string())
            ))
        })?;
    }
    // Committed before the load, dropped with the last transaction (review S1): while it
    // exists, a start refuses the database (core::db::migrate), so a restore stopped between
    // the load and that transaction leaves no workspace that sends the acts open at the backup.
    store::open_restore(conn)
        .await
        .map_err(|e| read_failed(target, e))?;
    if let Err(failed) = tools::restore(tool, target, dump).await {
        // pg_restore's own words carry the row a COPY stopped on: printed, never recorded.
        lines.push(format!("{RESTORE_SAID}{}", failed.said));
        let undone = match store::empty_again(conn).await {
            Ok(0) => {
                "Nothing of the backup is in the database: the load is undone whole.".to_string()
            }
            Ok(left) => format!(
                "The load was not undone whole ({left} objects remain in the schema public): drop the database and make it again before another restore."
            ),
            Err(e) => format!(
                "The load was not undone ({e}): drop the database and make it again before another restore."
            ),
        };
        return Err(Refused(format!("{}. {undone}", failed.head)));
    }
    let after = match compare(conn, manifest).await {
        Ok(None) => finish(target, folder, manifest, verified, unverified_source).await,
        Ok(Some(why)) => Err(Refused(why)),
        Err(e) => Err(Refused(format!("The loaded rows were not read: {e}"))),
    };
    let acts = match after {
        Ok(acts) => acts,
        Err(why) => {
            return Err(Refused(match store::empty_again(conn).await {
                Ok(0) => format!("{why}. The load is undone: the database holds nothing again."),
                Ok(left) => format!(
                    "{why}. The load was not undone whole ({left} objects remain in the schema public): drop the database and make it again before another restore."
                ),
                Err(e) => format!(
                    "{why}. The load was not undone ({e}): drop the database and make it again before another restore."
                ),
            }));
        }
    };
    let rows: i64 = manifest.tables.iter().map(|t| t.rows).sum();
    lines.push(format!(
        "Loaded: {} tables with {rows} rows, each as the manifest says",
        manifest.tables.len()
    ));
    lines.push(format!(
        "Privileges: as the backup's migrations set them, for {}",
        target.options.get_username()
    ));
    lines.push(format!(
        "Acts pending or sending at the backup: {}, now unknown; each needs a look, as an act whose answer was lost does",
        acts.len()
    ));
    Ok(acts)
}

/// The loaded rows against the manifest, in one snapshot: `Some` with the first difference.
async fn compare(
    conn: &mut PgConnection,
    manifest: &Manifest,
) -> Result<Option<String>, sqlx::Error> {
    store::begin_reading(conn).await?;
    let compared = compare_in(conn, manifest).await;
    if compared.is_ok() {
        store::end(conn).await?;
    } else {
        store::abort(conn).await?;
    }
    compared
}

fn unlisted_table(name: &str) -> String {
    format!(
        "The loaded database holds the table {}, which the manifest does not name",
        manifest::shown(name)
    )
}

async fn compare_in(
    conn: &mut PgConnection,
    manifest: &Manifest,
) -> Result<Option<String>, sqlx::Error> {
    let listed = store::tables(conn).await?;
    if let Some(extra) = listed.iter().find(|t| {
        !manifest.tables.iter().any(|m| m.name == t.name)
            && !manifest.left_out.contains(&t.name)
            && t.name != crate::core::db::RESTORE_OPEN
    }) {
        return Ok(Some(unlisted_table(&extra.name)));
    }
    // What the manifest names is shown printable (review 2, finding 5).
    for m in &manifest.tables {
        let Some(t) = listed.iter().find(|t| t.name == m.name) else {
            return Ok(Some(format!(
                "The table {} of the manifest is not in the loaded database",
                manifest::shown(&m.name)
            )));
        };
        let (rows, sha256) = store::rows(conn, t).await?;
        if rows != m.rows {
            return Ok(Some(format!(
                "The table {} differs from the backup's manifest: {rows} rows, the manifest says {}",
                manifest::shown(&m.name),
                m.rows
            )));
        }
        if m.sha256.is_some() && sha256 != m.sha256 {
            return Ok(Some(format!(
                "The table {} differs from the backup's manifest: the SHA-256 of its rows is {}, the manifest says {}",
                manifest::shown(&m.name),
                sha256.as_deref().unwrap_or("none"),
                manifest::shown(m.sha256.as_deref().unwrap_or("none"))
            )));
        }
    }
    Ok(None)
}

/// The privileges, the acts open at the backup and the journal, in one transaction.
async fn finish(
    target: &Target,
    folder: &Path,
    manifest: &Manifest,
    verified: bool,
    unverified_source: bool,
) -> Result<Vec<i64>, Refused> {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect_with(target.options.clone())
        .await
        .map_err(|e| Refused(format!("The database {} did not answer: {e}", target.shown)))?;
    let book = Journal::new();
    let finished = async {
        let mut tx = book.begin(&pool).await?;
        let versions: Vec<i64> = manifest.migrations.iter().map(|m| m.version).collect();
        store::set_privileges(tx.conn(), &versions).await?;
        let acts = outbox::restored(&mut tx, ACTOR).await?;
        // Every session of the backup ends: the owner and each viewer sign in again.
        let (owner, viewers) = store::end_sessions(tx.conn()).await?;
        store::close_restore(tx.conn()).await?;
        let mut body = serde_json::json!({
            "folder": folder.display().to_string(),
            "taken_at": manifest.taken_at,
            "program": manifest::shown(&manifest.program),
            "dump_sha256": manifest.dump.sha256,
            "verified": verified,
            "unverified_source": unverified_source,
            "acts_unknown": acts.len(),
            "sessions_ended": owner,
            "viewer_sessions_ended": viewers,
        });
        // The hold: nothing is sent until the owner resumes. The first start writes it.
        body[hold::ASKED] = serde_json::Value::Bool(true);
        tx.append_one(journal::event(
            hold::RESTORED,
            "workspace",
            manifest.installation.as_deref().unwrap_or("workspace"),
            ACTOR,
            body,
        ))
        .await?;
        tx.commit().await?;
        Ok::<_, sqlx::Error>(acts.iter().map(|a| a.id).collect::<Vec<i64>>())
    }
    .await;
    pool.close().await;
    finished.map_err(|e| {
        Refused(format!(
            "The privileges, the acts and the journal were not written: {e}"
        ))
    })
}

/// `singularrd restore-check <folder> --database-url <scratch>`: the backup restored into the
/// scratch database and read back. The result is a row in the workspace's `restore_checks`.
pub async fn restore_check(
    setup: &Setup,
    folder: &Path,
    scratch: &str,
    unverified_source: bool,
) -> Result<Checked, Refused> {
    let started = Utc::now();
    let source = Target::parse(&setup.database_url)?;
    let scratch = Target::parse(scratch)?;
    let mut workspace = connect(&source).await.map_err(|e| {
        Refused(format!(
            "{e}. The check compares the scratch database with the workspace's (DATABASE_URL) and records its result there."
        ))
    })?;
    let mut spare = connect(&scratch).await?;
    let one = store::identity(&mut workspace)
        .await
        .map_err(|e| read_failed(&source, e))?;
    let other = store::identity(&mut spare)
        .await
        .map_err(|e| read_failed(&scratch, e))?;
    if one == other {
        return Err(
            "The scratch database is the workspace's own (DATABASE_URL): a check restores into another database, one that holds nothing.".into(),
        );
    }
    refuse_held(&mut spare, &scratch).await?;
    let _ = spare.close().await;
    let mut lines = Vec::new();
    let mut groups = Vec::new();
    let (verdict, sha256, sealed) = check(
        setup,
        folder,
        &scratch,
        unverified_source,
        &mut lines,
        &mut groups,
    )
    .await;
    lines.push(match &verdict {
        Verdict::Verified => {
            "Verified: the backup restores whole, its sealed values open and its privileges hold"
                .to_string()
        }
        Verdict::Failed(why) => format!("Failed: {why}"),
    });
    let reason = match &verdict {
        Verdict::Verified => None,
        Verdict::Failed(why) => Some(why.as_str()),
    };
    match store::has_table(&mut workspace, "restore_checks").await {
        Ok(true) => {
            let recorded = store::record_check(
                &mut workspace,
                store::CheckRecord {
                    folder: &folder.display().to_string(),
                    sha256: sha256.as_deref(),
                    started,
                    reason,
                    seal_verified: sealed,
                    groups: &serde_json::Value::Array(groups),
                },
            )
            .await;
            if let Err(e) = recorded {
                lines.push(format!("Record: not written: {e}"));
            }
        }
        Ok(false) => lines
            .push("Record: none, the workspace's database has no table of checks yet".to_string()),
        Err(e) => lines.push(format!("Record: not written: {e}")),
    }
    Ok(Checked { verdict, lines })
}

/// The check itself: its verdict, the dump's digest when the manifest was read, and whether its
/// seal verified.
async fn check(
    setup: &Setup,
    folder: &Path,
    scratch: &Target,
    unverified_source: bool,
    lines: &mut Vec<String>,
    groups: &mut Vec<serde_json::Value>,
) -> (Verdict, Option<String>, Option<bool>) {
    let opened = match open_backup(folder) {
        Ok(opened) => opened,
        Err(e) => return (Verdict::Failed(e.0), None, None),
    };
    let key = connection_key(setup, false).ok();
    let verified = key.as_ref().is_some_and(|k| opened.verifies(k));
    let (verdict, sha256) = check_opened(
        setup,
        folder,
        scratch,
        &opened,
        key.as_ref(),
        verified,
        unverified_source,
        lines,
        groups,
    )
    .await;
    // A seal that did not verify fails the check, whatever else held (review S4): nothing shows
    // where the backup came from.
    let verdict = match verdict {
        Verdict::Verified if !verified => Verdict::Failed(SEAL_UNVERIFIED.to_string()),
        verdict => verdict,
    };
    (verdict, sha256, Some(verified))
}

/// [`check`] once the manifest is read.
#[allow(clippy::too_many_arguments)]
async fn check_opened(
    setup: &Setup,
    folder: &Path,
    scratch: &Target,
    opened: &Opened,
    key: Option<&CredentialKey>,
    verified: bool,
    unverified_source: bool,
    lines: &mut Vec<String>,
    groups: &mut Vec<serde_json::Value>,
) -> (Verdict, Option<String>) {
    let sha256 = Some(opened.manifest.dump.sha256.clone());
    if !verified && !unverified_source {
        return (Verdict::Failed(SEAL_FAILS.to_string()), sha256);
    }
    lines.extend(about(folder, &opened.manifest, verified));
    let dump = match dump_matches(folder, &opened.manifest).await {
        Ok(dump) => dump,
        Err(e) => return (Verdict::Failed(e.0), sha256),
    };
    if let Err(e) = known_migrations(&opened.manifest) {
        return (Verdict::Failed(e.0), sha256);
    }
    let loaded = load(
        setup,
        scratch,
        folder,
        dump,
        &opened.manifest,
        verified,
        unverified_source,
        lines,
    )
    .await;
    if let Err(e) = loaded {
        return (Verdict::Failed(e.0), sha256);
    }
    // Each group's tables, with the rows the load held to the manifest.
    for (group, tables) in GROUPS {
        let counts: Vec<String> = tables
            .iter()
            .map(
                |t| match opened.manifest.tables.iter().find(|m| m.name == *t) {
                    Some(m) => format!("{t} {}", m.rows),
                    None => format!("{t} absent"),
                },
            )
            .collect();
        lines.push(format!("{group}: {}", counts.join(", ")));
        groups.push(serde_json::json!({ "group": group, "tables": counts }));
    }
    let mut conn = match connect(scratch).await {
        Ok(conn) => conn,
        Err(e) => return (Verdict::Failed(e.0), sha256),
    };
    let (open, total) = match open_sealed(&mut conn, key).await {
        Ok(counts) => counts,
        Err(e) => return (Verdict::Failed(read_failed(scratch, e).0), sha256),
    };
    lines.push(format!(
        "Sealed values: {open} of {total} open with the connection key in force"
    ));
    if open < total {
        return (
            Verdict::Failed(format!(
                "{open} of {total} sealed values open with the connection key in force: it is not the key the backup's installation sealed them with"
            )),
            sha256,
        );
    }
    let (closed, public) = match store::closed_to_public(&mut conn).await {
        Ok(found) => found,
        Err(e) => return (Verdict::Failed(read_failed(scratch, e).0), sha256),
    };
    if !public.is_empty() {
        return (
            Verdict::Failed(format!(
                "{} of the {closed} objects the migrations close grant PUBLIC a privilege: {}",
                public.len(),
                public.join(", ")
            )),
            sha256,
        );
    }
    lines.push(format!(
        "Privileges: the {closed} objects the migrations close grant PUBLIC nothing"
    ));
    (Verdict::Verified, sha256)
}

/// How many of the sealed values open with `key`, of how many, each under the context its owner
/// seals it for. What they hold is dropped unread.
pub(crate) async fn open_sealed(
    conn: &mut PgConnection,
    key: Option<&CredentialKey>,
) -> Result<(usize, usize), sqlx::Error> {
    let mut sealed: Vec<(String, Vec<u8>)> = Vec::new();
    if store::has_table(conn, "manager_connections").await? {
        for row in store::manager_keys(conn).await? {
            sealed.push((row.context(), row.sealed_key));
        }
    }
    if store::has_table(conn, "service_connections").await? {
        for row in crate::engines::service_connection::all(&mut *conn).await? {
            let context = row.context();
            sealed.extend(row.sealed.map(|value| (context, value)));
        }
    }
    if store::has_table(conn, "plex_connection").await? {
        for (installation, endpoint, revision, token) in store::plex_tokens(conn).await? {
            let context =
                crate::engines::connection::token_context(&installation, &endpoint, revision);
            sealed.push((context, token));
        }
    }
    if store::has_table(conn, "push_signing_key").await?
        && let Some((installation, public_key, value)) =
            crate::notify::push_key::saved(&mut *conn).await?
    {
        let context = crate::notify::push_key::context(&installation, &public_key);
        sealed.push((context, value));
    }
    if store::has_table(conn, "native_indexers").await? {
        for (id, revision, protocol, endpoint, value) in store::indexer_keys(conn).await? {
            let context = crate::engines::feeds::key_context(&id, revision, &protocol, &endpoint);
            sealed.push((context, value));
        }
    }
    if store::has_table(conn, "release_links").await? {
        for (source, indexer, item, link) in store::release_links(conn).await? {
            let context = crate::acquire::grabs::store::link_context(&source, indexer, &item);
            sealed.push((context, link));
        }
    }
    if store::has_column(conn, "owner_account.totp_key_sealed").await? {
        for value in store::owner_keys(conn).await? {
            sealed.push((singularr_platform::signin::KEY_CONTEXT.to_string(), value));
        }
    }
    let open = match key {
        Some(key) => sealed
            .iter()
            .filter(|(context, value)| key.open(context.as_bytes(), value).is_ok())
            .count(),
        None => 0,
    };
    Ok((open, sealed.len()))
}

/// Of what the migrations closed to PUBLIC, in the database of `conn`: how many objects there
/// are, and those that grant PUBLIC a privilege, by name. Among them the database's TEMPORARY,
/// CREATE on the schema public and the advisory-lock and large-object functions, where this
/// login could close them as migration 0062 does.
pub async fn open_to_public(conn: &mut PgConnection) -> Result<(i64, Vec<String>), sqlx::Error> {
    store::closed_to_public(conn).await
}

/// The doctor warns when the last backup made is older than this.
pub const STALE_DAYS: i64 = 7;

/// A line of the doctor's report on backups: a warning or not, what was checked, what was found,
/// and the hint the doctor prints with a warning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorLine {
    pub warn: bool,
    pub what: &'static str,
    pub found: String,
    pub hint: &'static str,
}

/// The doctor's lines on backups (`singularrd doctor`). "Backup tools": `pg_dump` and
/// `pg_restore`, found with their versions, and as new as the database server when `pool` reaches
/// it. "Backups": the backup folder takes a file and, with `pool`, the age of the last backup, an
/// attempt that failed after it, and the last check's result. Singularr runs without backups:
/// each line is a warning at most. Nothing is backed up and no service is called.
pub async fn doctor_lines(setup: &Setup, pool: Option<&sqlx::PgPool>) -> Vec<DoctorLine> {
    let mut conn = None;
    if let Some(pool) = pool {
        conn = pool.acquire().await.ok();
    }
    let mut server = None;
    if let Some(conn) = conn.as_mut() {
        server = store::server_version(conn).await.ok();
    }
    let mut found = Vec::new();
    let mut problem = None;
    for name in ["pg_dump", "pg_restore"] {
        let checked = tools::tool(setup.pg_bin.as_deref(), name)
            .await
            .and_then(|tool| {
                found.push(format!(
                    "{} {} at {}",
                    tool.name,
                    tool.version,
                    tool.path.display()
                ));
                match &server {
                    Some((num, words)) => tools::new_enough(&tool, *num, words),
                    None => Ok(()),
                }
            });
        if problem.is_none() {
            problem = checked.err();
        }
    }
    let tools_line = DoctorLine {
        warn: problem.is_some(),
        what: "Backup tools",
        found: problem.unwrap_or_else(|| found.join(", ")),
        hint: "The image carries pg_dump and pg_restore at /usr/local/bin. For a later server, set SINGULARR_PG_BIN to the folder of its client programs",
    };

    let mut warn = false;
    let mut said = Vec::new();
    let takes_no_file = |e| format!("{} takes no file: {e}", setup.dir.display());
    let folder = prepare_folder(&setup.dir)
        .map_err(takes_no_file)
        .and_then(|()| owned_folder(&setup.dir))
        .and_then(|()| crate::plays::locations::writable(&setup.dir).map_err(takes_no_file));
    match folder {
        Ok(()) => said.push(format!("{}, writable", setup.dir.display())),
        Err(words) => {
            warn = true;
            said.push(words);
        }
    }
    // A backup killed before it finished leaves its partial folder: the next backup removes
    // those older than a day. A name is shown printable (review 2, finding 4): another account
    // may have named it.
    let left = partials(&setup.dir, LEFT_PARTIAL_SHOWN);
    if !left.is_empty() {
        warn = true;
        let names: Vec<String> = left
            .iter()
            .filter_map(|p| p.file_name())
            .map(|n| manifest::shown(&n.to_string_lossy()))
            .collect();
        said.push(format!(
            "{} left by backups that did not finish: {}",
            crate::core::units::counted(names.len() as i64, "partial folder", "partial folders"),
            names.join(", ")
        ));
    }
    let now = Utc::now();
    let ago = |then: DateTime<Utc>| crate::core::units::span(now - then);
    let mut last = None;
    if let Some(conn) = conn.as_mut() {
        last = Some(store::last_runs(conn).await);
    }
    match last {
        // No database, or no record yet: the lines on the database and the migrations say why.
        None | Some(Ok(None)) => {}
        Some(Ok(Some(last))) => {
            match last.made {
                Some((finished, folder)) => {
                    warn |= now - finished > chrono::Duration::days(STALE_DAYS);
                    said.push(format!("the last backup {} ago ({folder})", ago(finished)));
                }
                None => {
                    warn = true;
                    said.push("no backup yet".to_string());
                }
            }
            if let Some((finished, error)) = last.failed {
                warn = true;
                said.push(format!(
                    "the last attempt failed {} ago: {}",
                    ago(finished),
                    manifest::shown(&error)
                ));
            }
            match last.checked {
                Some((finished, None)) => {
                    said.push(format!("the last check verified, {} ago", ago(finished)));
                }
                Some((finished, Some(reason))) => {
                    warn = true;
                    said.push(format!(
                        "the last check failed {} ago: {}",
                        ago(finished),
                        manifest::shown(&reason)
                    ));
                }
                None => said.push("no check yet".to_string()),
            }
        }
        Some(Err(e)) => {
            warn = true;
            said.push(format!("the record of backups was not read: {e}"));
        }
    }
    vec![
        tools_line,
        DoctorLine {
            warn,
            what: "Backups",
            found: said.join("; "),
            hint: "Mount a volume at /backups (SINGULARR_BACKUP_DIR), writable by uid 10001. Run singularrd backup from the host's scheduler, and check a backup now and then with singularrd restore-check",
        },
    ]
}

/// The doctor's line on the hold after a restore (`core::hold`, part B2): open, with its backup
/// and since when; asked for by a restore the next start takes up; or none. `None` without a
/// database, or with one the hold's migration (0092) has not reached.
pub async fn hold_line(pool: Option<&sqlx::PgPool>) -> Option<DoctorLine> {
    let pool = pool?;
    let ready: bool =
        sqlx::query_scalar("SELECT to_regclass('public.workspace_holds') IS NOT NULL")
            .fetch_one(pool)
            .await
            .ok()?;
    if !ready {
        return None;
    }
    let shown = |at: DateTime<Utc>| at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let (warn, found) = match (hold::held(pool).await, hold::asked(pool).await) {
        (Ok(Some(h)), _) => (
            true,
            format!(
                "held since {}: restored from the backup of {}; nothing is sent and every API key is refused until the owner resumes",
                shown(h.set_at),
                shown(h.backup_taken_at)
            ),
        ),
        (Ok(None), Ok(Some(a))) => (
            true,
            format!(
                "the restore of the backup of {} holds from the next start",
                shown(a.backup_taken_at)
            ),
        ),
        (Ok(None), Ok(None)) => (false, "none".to_string()),
        (Err(e), _) | (_, Err(e)) => (true, format!("not read: {e}")),
    };
    Some(DoctorLine {
        warn,
        what: "Hold after a restore",
        found,
        hint: "Signed in as the owner, open the Resume page (the banner at the top of every owner page, or /resume) and resume once the restored workspace looks right",
    })
}

/// The three commands as `singularrd` runs them: `args` from the command's name on. Exit 0 when
/// the backup is made, restored or verified; 1 when not; 2 for arguments it does not take.
pub async fn run(args: &[String]) -> std::process::ExitCode {
    use std::process::ExitCode;
    let command = args.first().map(String::as_str).unwrap_or_default();
    let mut folder: Option<PathBuf> = None;
    // The scratch database's address can come from the environment, out of the process list.
    let mut scratch = std::env::var("SINGULARR_RESTORE_CHECK_DATABASE_URL")
        .ok()
        .filter(|v| !v.is_empty());
    let mut unverified = false;
    let mut rest = args.iter().skip(1);
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--unverified-source" if command != "backup" => unverified = true,
            "--database-url" if command == "restore-check" => match rest.next() {
                Some(url) => {
                    if let Some(warning) = flag_warning(url) {
                        eprintln!("{warning}");
                    }
                    scratch = Some(url.clone())
                }
                None => {
                    eprintln!("{USAGE}");
                    return ExitCode::from(2);
                }
            },
            other if !other.starts_with("--") && folder.is_none() && command != "backup" => {
                folder = Some(PathBuf::from(other));
            }
            _ => {
                eprintln!("{USAGE}");
                return ExitCode::from(2);
            }
        }
    }
    let config = match Config::from_env() {
        Ok(config) => config,
        Err(e) => {
            eprintln!("singularrd {command}: {e}");
            return ExitCode::FAILURE;
        }
    };
    let setup = Setup::from_config(&config);
    fn print(lines: &[String]) {
        for line in lines {
            println!("{line}");
        }
    }
    let result = match (command, folder, scratch) {
        ("backup", None, _) => backup(&setup).await.map(|made| {
            print(&made.lines);
            true
        }),
        ("restore", Some(folder), _) => {
            if unverified {
                println!("{UNVERIFIED}");
            }
            restore(&setup, &folder, unverified).await.map(|restored| {
                print(&restored.lines);
                true
            })
        }
        ("restore-check", Some(folder), Some(scratch)) => {
            if unverified {
                println!("{UNVERIFIED}");
            }
            restore_check(&setup, &folder, &scratch, unverified)
                .await
                .map(|checked| {
                    print(&checked.lines);
                    checked.verdict == Verdict::Verified
                })
        }
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("singularrd {command}: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup_in(dir: PathBuf, pg_bin: PathBuf) -> Setup {
        Setup {
            database_url: "postgres://singularr@127.0.0.1:1/singularr".to_string(),
            dir,
            pg_bin: Some(pg_bin),
            data_dir: std::env::temp_dir(),
            connection_key: None,
        }
    }

    #[test]
    fn an_unlisted_table_fits_on_one_printable_line() {
        assert_eq!(
            unlisted_table("one\nmore\x1b[0m"),
            "The loaded database holds the table one?more?[0m, which the manifest does not name"
        );
    }

    #[test]
    fn every_system_database_is_reserved_by_name() {
        for name in ["postgres", "template0", "template1"] {
            assert!(NO_TARGET.contains(&name), "{name}");
        }
        assert!(!NO_TARGET.contains(&"workspace"));
    }

    #[tokio::test]
    async fn the_doctor_names_a_missing_tool_and_a_folder_that_takes_no_file() {
        let base =
            std::env::temp_dir().join(format!("singularr-backup-doctor-{}", std::process::id()));
        let bin = base.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        // No tools in SINGULARR_PG_BIN, a backup folder that takes files, no database.
        let dir = base.join("backups");
        let lines = doctor_lines(&setup_in(dir.clone(), bin.clone()), None).await;
        assert_eq!(lines.len(), 2);
        assert_eq!((lines[0].what, lines[0].warn), ("Backup tools", true));
        assert!(
            lines[0]
                .found
                .contains("pg_dump is not in SINGULARR_PG_BIN"),
            "{lines:?}"
        );
        assert_eq!((lines[1].what, lines[1].warn), ("Backups", false));
        assert_eq!(lines[1].found, format!("{}, writable", dir.display()));
        // A backup folder under a file takes none.
        let file = base.join("file");
        std::fs::write(&file, b"").unwrap();
        let lines = doctor_lines(&setup_in(file.join("backups"), bin), None).await;
        assert!(lines[1].warn, "{lines:?}");
        assert!(lines[1].found.contains("takes no file"), "{lines:?}");
        // Review 2, finding 1: a folder another account may write takes files, and no backup:
        // the doctor warns in the words of the backup's refusal.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
                0o700
            );
            let link = base.join("linked");
            std::os::unix::fs::symlink(&dir, &link).unwrap();
            for path in [link.clone(), link.join(""), link.join(".")] {
                let lines = doctor_lines(&setup_in(path.clone(), base.join("bin")), None).await;
                assert!(lines[1].warn, "{}: {lines:?}", path.display());
                assert_eq!(Err(lines[1].found.clone()), owned_folder(&link));
            }
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o777)).unwrap();
            let lines = doctor_lines(&setup_in(dir.clone(), base.join("bin")), None).await;
            assert!(lines[1].warn, "{lines:?}");
            assert_eq!(Err(lines[1].found.clone()), owned_folder(&dir), "{lines:?}");
            assert!(lines[1].found.contains("(mode 0777)"), "{lines:?}");
        }
        std::fs::remove_dir_all(&base).unwrap();
    }

    /// Review N3: the usage names the scratch database's variable before the flag, and the flag
    /// with a password in its address is warned of.
    #[test]
    fn the_usage_names_the_variable_first_and_a_password_in_the_flag_is_warned_of() {
        let variable = USAGE.find("SINGULARR_RESTORE_CHECK_DATABASE_URL").unwrap();
        let flag = USAGE.find("--database-url").unwrap();
        assert!(variable < flag, "{USAGE}");
        assert_eq!(
            flag_warning("postgres://check:secret@db.example.org:5432/singularr_check"),
            Some(PASSWORD_IN_FLAG)
        );
        assert_eq!(
            flag_warning("postgres://check@db.example.org:5432/singularr_check"),
            None
        );
    }

    /// Review S3: the doctor's probe of the backup folder follows no link: one planted at the
    /// probe's name, to a file the server's user may write, leaves that file as it was.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_doctor_s_probe_follows_no_link() {
        let base =
            std::env::temp_dir().join(format!("singularr-backup-probe-{}", std::process::id()));
        let bin = base.join("bin");
        let dir = base.join("backups");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        let victim = base.join("victim");
        std::fs::write(&victim, b"four").unwrap();
        std::os::unix::fs::symlink(&victim, dir.join(".singularr-write-check")).unwrap();
        let lines = doctor_lines(&setup_in(dir.clone(), bin), None).await;
        let left = std::fs::read(&victim).unwrap();
        std::fs::remove_dir_all(&base).unwrap();
        assert_eq!(left, b"four", "{lines:?}");
    }

    /// Review N4: the doctor names a partial folder a backup left for more than an hour. Review 2,
    /// finding 4: a name another account gave, with an escape sequence and a line end that would
    /// forge a line of its own, is shown printable.
    #[tokio::test]
    async fn the_doctor_names_a_partial_backup_left_behind() {
        let base =
            std::env::temp_dir().join(format!("singularr-backup-partial-{}", std::process::id()));
        let bin = base.join("bin");
        let dir = base.join("backups");
        let partial = dir.join(".singularr-20260101T000000Z.partial");
        let forged = dir.join(".singularr-\u{1b}[2J\nOK    Backups: fine.partial");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&partial).unwrap();
        #[cfg(unix)]
        std::fs::create_dir_all(&forged).unwrap();
        // A fresh one may be a backup that is writing.
        let fresh = doctor_lines(&setup_in(dir.clone(), bin.clone()), None).await;
        for folder in [&partial, &forged] {
            if folder.exists() {
                std::fs::File::open(folder)
                    .unwrap()
                    .set_modified(
                        std::time::SystemTime::now() - std::time::Duration::from_secs(7200),
                    )
                    .unwrap();
            }
        }
        let old = doctor_lines(&setup_in(dir.clone(), bin), None).await;
        std::fs::remove_dir_all(&base).unwrap();
        assert!(!fresh[1].warn, "{fresh:?}");
        assert!(old[1].warn, "{old:?}");
        assert!(
            old[1].found.contains(".singularr-20260101T000000Z.partial"),
            "{old:?}"
        );
        #[cfg(unix)]
        {
            assert!(
                old[1]
                    .found
                    .contains(".singularr-?[2J?OK    Backups: fine.partial"),
                "{old:?}"
            );
            assert!(!old[1].found.contains(['\u{1b}', '\n']), "{old:?}");
        }
    }
}
