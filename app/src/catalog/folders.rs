//! The folders of libraries: the mount each kind of library takes its folders from, the
//! libraries whose folders Singularr reads itself (music, home videos, other videos) with their
//! folders as paths, and each such library's last scan (`library_scans`).
use super::defined::LibraryDefinition;
use crate::core::config::Config;
use crate::core::journal::{Journal, event};
use crate::core::model::{FolderScan, SINGULARR};
use crate::core::runtime::{self, Asked, Ended};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgConnection, PgExecutor, PgPool, types::Json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use utoipa::ToSchema;

/// The kinds of library whose folders Singularr reads: music, home videos and other videos.
pub const FOLDER_KINDS: [&str; 3] = ["music", "homevideo", "video"];

/// Whether Singularr reads the folders of a library of this kind itself.
pub fn reads_folders(kind: &str) -> bool {
    FOLDER_KINDS.contains(&kind)
}

/// A path without its last slash; the root stays `/`.
pub fn trimmed(path: &str) -> &str {
    match path.trim_end_matches('/') {
        "" if path.starts_with('/') => "/",
        t => t,
    }
}

/// Whether two folders are one, or one lies inside the other, by whole components.
pub fn overlaps(a: &str, b: &str) -> bool {
    let (a, b) = (trimmed(a), trimmed(b));
    a == b
        || a == "/"
        || b == "/"
        || b.starts_with(&format!("{a}/"))
        || a.starts_with(&format!("{b}/"))
}

/// A library folder as one absolute path: its mount and the folder below it.
pub fn folder_path(root: &str, relative: &str) -> String {
    let root = trimmed(root);
    match (root, relative) {
        (_, "") => root.to_string(),
        ("/", r) => format!("/{r}"),
        (root, r) => format!("{root}/{r}"),
    }
}

/// Where the libraries of a kind take their folders from: a folder the installation mounts in
/// the container and names in the environment, or the default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LibraryMount {
    /// `movie`, `show`, `music`, `homevideo` or `video`.
    pub kind: String,
    /// `library`: a library's folders are chosen under it. `scan`: the folders the movie scan
    /// reads for files no manager tracks (no library chooses them).
    pub purpose: String,
    /// The mounted folders; none when nothing names one.
    pub paths: Vec<String>,
    /// `environment` or `default`; `unset` when neither names a folder.
    pub source: String,
    /// The variable that names it.
    pub variable: String,
}

fn mount(kind: &str, purpose: &str, paths: Vec<String>, source: &str, var: &str) -> LibraryMount {
    LibraryMount {
        kind: kind.to_string(),
        purpose: purpose.to_string(),
        source: if paths.is_empty() { "unset" } else { source }.to_string(),
        paths,
        variable: var.to_string(),
    }
}

/// Every mount libraries take folders from, by kind, and the movie scan's folders.
pub fn mounts(config: &Config) -> Vec<LibraryMount> {
    let folder = |kind: &str, f: &crate::core::config::FolderConfig, var: &str| {
        mount(
            kind,
            "library",
            vec![trimmed(&f.root).to_string()],
            if f.from_environment {
                "environment"
            } else {
                "default"
            },
            var,
        )
    };
    vec![
        mount(
            "movie",
            "library",
            config.native_storage.movies.clone(),
            "environment",
            "SINGULARR_NATIVE_MOVIE_ROOT",
        ),
        mount(
            "show",
            "library",
            config.native_storage.shows.clone(),
            "environment",
            "SINGULARR_NATIVE_SHOW_ROOT",
        ),
        folder("music", &config.music, "SINGULARR_MUSIC_ROOT"),
        folder(
            "homevideo",
            &config.home_movies,
            "SINGULARR_HOME_MOVIES_ROOT",
        ),
        folder("video", &config.videos, "SINGULARR_VIDEOS_ROOT"),
        mount(
            "movie",
            "scan",
            config.movie_folders.roots.clone(),
            "environment",
            "SINGULARR_MOVIE_ROOTS",
        ),
    ]
}

/// The movie scan's folders that lie in or over one of these folders.
pub fn scanned_in(config: &Config, folders: &[String]) -> Vec<String> {
    let within = |inner: &str, outer: &str| {
        let (inner, outer) = (trimmed(inner), trimmed(outer));
        inner == outer || outer == "/" || inner.starts_with(&format!("{outer}/"))
    };
    config
        .movie_folders
        .roots
        .iter()
        .filter(|root| folders.iter().any(|f| within(f, root) || within(root, f)))
        .cloned()
        .collect()
}

/// One active library whose folders Singularr reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderLibrary {
    pub id: String,
    pub kind: String,
    pub name: String,
    /// Its folders as absolute paths, in the library's order.
    pub folders: Vec<String>,
    /// Why its scan is refused before a folder is read: one of its folders is, holds or lies in
    /// another folder its scan reads with.
    pub overlap: Option<String>,
}

/// The active libraries of these kinds, by name, with every folder as saved.
async fn listed<'e>(
    db: impl PgExecutor<'e>,
    kinds: &[&str],
) -> Result<Vec<FolderLibrary>, sqlx::Error> {
    let rows: Vec<(String, Json<LibraryDefinition>)> = sqlx::query_as(
        "SELECT id, definition FROM defined_libraries
         WHERE NOT archived AND definition->>'kind' = ANY($1)
         ORDER BY lower(definition->'choices'->>'displayName'), id",
    )
    .bind(kinds.iter().map(|k| k.to_string()).collect::<Vec<_>>())
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, Json(d))| FolderLibrary {
            id,
            name: d.choices.display_name.clone().unwrap_or_default(),
            folders: d
                .destinations
                .iter()
                .map(|x| folder_path(&x.root, &x.relative))
                .collect(),
            kind: d.kind,
            overlap: None,
        })
        .collect())
}

/// Whether two kinds of library keep their rows in one table, read by one scan: music alone, home
/// videos and other videos together.
fn one_scan(a: &str, b: &str) -> bool {
    (a == "music") == (b == "music")
}

/// The active libraries of these kinds, by name, with every folder as saved. A library with a
/// folder that is, holds or lies in another of its folders, or a folder of another library its
/// scan reads with, carries why (`overlap`): its scan fails and changes nothing, and no folder
/// is left out of a walk while its rows stay known. Add library and the editor refuse such
/// folders; the data may hold them anyway.
pub async fn active<'e>(
    pool: impl PgExecutor<'e>,
    kinds: &[&str],
) -> Result<Vec<FolderLibrary>, sqlx::Error> {
    let all = listed(pool, &FOLDER_KINDS).await?;
    let mut out = Vec::new();
    for (i, library) in all.iter().enumerate() {
        if !kinds.contains(&library.kind.as_str()) {
            continue;
        }
        let mut library = library.clone();
        library.overlap = clash(&all, i);
        out.push(library);
    }
    Ok(out)
}

/// The first folder of `all[i]` that is, holds or lies in an earlier folder of the library or a
/// folder of another library its scan reads with: what it overlaps.
fn clash(all: &[FolderLibrary], i: usize) -> Option<String> {
    let me = &all[i];
    for (n, folder) in me.folders.iter().enumerate() {
        if let Some(other) = me.folders[..n].iter().find(|o| overlaps(o, folder)) {
            return Some(format!(
                "{folder} overlaps {other}, another folder of the library"
            ));
        }
        let other = all.iter().enumerate().find(|(j, l)| {
            *j != i && one_scan(&l.kind, &me.kind) && l.folders.iter().any(|o| overlaps(o, folder))
        });
        if let Some((_, l)) = other {
            return Some(format!("{folder} overlaps a folder of {}", l.name));
        }
    }
    None
}

/// The first active library whose folders Singularr reads, other than `except`, with a folder
/// that is, holds or lies in one of `folders`: its name.
pub async fn overlapping(
    conn: &mut PgConnection,
    except: Option<&str>,
    folders: &[String],
) -> Result<Option<String>, sqlx::Error> {
    Ok(listed(conn, &FOLDER_KINDS)
        .await?
        .into_iter()
        .filter(|l| Some(l.id.as_str()) != except)
        .find(|l| {
            l.folders
                .iter()
                .any(|theirs| folders.iter().any(|f| overlaps(theirs, f)))
        })
        .map(|l| l.name))
}

/// One edit took one folder out of a music library and added one: the artists found under the
/// old folder move to the new one and keep their ids, with their albums. The next scan keeps the
/// albums at the same place in the new folder; an artist whose place the new folder has one for
/// already stays for that scan. Recordings never move here: a file of the same name in another
/// folder may be another recording, and the scan's match by size relinks the ones that moved.
pub async fn move_rows(
    conn: &mut PgConnection,
    library: &str,
    from: &str,
    to: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE music_artists a SET root = $3
         WHERE a.library_id = $1 AND a.root = $2
           AND NOT EXISTS (SELECT FROM music_artists o
                           WHERE o.library_id = $1 AND o.root = $3 AND o.folder = a.folder)",
    )
    .bind(library)
    .bind(from)
    .bind(to)
    .execute(&mut *conn)
    .await
    .map(|_| ())
}

/// A library folder as it stands now under its kind's mount: the mount resolved once (it may be
/// a link), then each component below it a folder and no link. The path to read, or why the
/// folder cannot be read: outside the mount, a link, gone.
pub fn resolve(mount: &str, folder: &str) -> Result<PathBuf, String> {
    let (mount, folder) = (trimmed(mount), trimmed(folder));
    let below = if folder == mount {
        ""
    } else if mount == "/" {
        folder.strip_prefix('/').unwrap_or_default()
    } else {
        folder
            .strip_prefix(mount)
            .and_then(|rest| rest.strip_prefix('/'))
            .unwrap_or_default()
    };
    if below.is_empty() && folder != mount {
        return Err(format!("{folder} is outside the mount {mount}"));
    }
    let mut path =
        std::fs::canonicalize(mount).map_err(|e| format!("{mount} cannot be read: {e}"))?;
    if below.is_empty() {
        return if path.is_dir() {
            Ok(path)
        } else {
            Err(format!("{folder} is not a folder"))
        };
    }
    for part in below.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return Err(format!("{folder} is not a folder under {mount}"));
        }
        path.push(part);
        let meta = std::fs::symlink_metadata(&path)
            .map_err(|e| format!("{folder} cannot be read: {e}"))?;
        if meta.file_type().is_symlink() {
            return Err(format!("{folder} is a link"));
        }
        if !meta.is_dir() {
            return Err(format!("{folder} is not a folder"));
        }
    }
    Ok(path)
}

/// Whether a mount holds something to read: a visible folder, or for home videos a video file.
fn holds_media(root: &Path, videos: bool) -> bool {
    let Ok(entries) = std::fs::read_dir(root) else {
        return false;
    };
    entries.flatten().take(10_000).any(|e| {
        let name = e.file_name().to_string_lossy().to_lowercase();
        let kind = e.file_type().ok();
        let video = || {
            name.rsplit_once('.').is_some_and(|(stem, ext)| {
                !stem.is_empty() && crate::homemovies::scan::VIDEO.contains(&ext)
            })
        };
        !name.starts_with('.')
            && (kind.is_some_and(|k| k.is_dir())
                || (videos && kind.is_some_and(|k| k.is_file()) && video()))
    })
}

/// What reads a mount at start: whether it holds a visible folder (`true` for home videos: or a
/// video file).
pub type Lister = Arc<dyn Fn(&Path, bool) -> bool + Send + Sync>;

/// How long the start waits for a mount's listing.
pub const LIST_LIMIT: Duration = Duration::from_secs(5);

/// At start: the music and the home video mount each become a catalog library of their type when
/// no library of that type exists, archived or not, and the mount is read and holds a folder
/// (home videos: or a video file) and is, holds or lies in no active library's folder. Made once
/// (`mount:<kind>`); other videos never are. The database is asked first: a mount is listed only
/// for a type with no library, and a listing that takes longer than [`LIST_LIMIT`] (a network
/// mount whose server is down) is given up with one log line. The ids made.
pub async fn adopt_mounts(
    pool: &PgPool,
    journal: &Journal,
    config: &Config,
) -> Result<Vec<String>, sqlx::Error> {
    adopt_mounts_with(pool, journal, config, Arc::new(holds_media), LIST_LIMIT).await
}

/// [`adopt_mounts`] with the mounts read by `list`, each listing given `limit`.
pub async fn adopt_mounts_with(
    pool: &PgPool,
    journal: &Journal,
    config: &Config,
    list: Lister,
    limit: Duration,
) -> Result<Vec<String>, sqlx::Error> {
    let mut made = Vec::new();
    for (kind, name, mount) in [
        ("music", "Music", &config.music.root),
        ("homevideo", "Home videos", &config.home_movies.root),
    ] {
        let has: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT FROM defined_libraries WHERE definition->>'kind' = $1)",
        )
        .bind(kind)
        .fetch_one(pool)
        .await?;
        if has {
            continue;
        }
        let root = trimmed(mount).to_string();
        let probe = root.clone();
        let videos = kind == "homevideo";
        let lister = list.clone();
        let listing = tokio::task::spawn_blocking(move || lister(Path::new(&probe), videos));
        let holds = match tokio::time::timeout(limit, listing).await {
            Ok(listed) => listed.unwrap_or(false),
            Err(_) => {
                // The listing thread stays blocked until the mount answers; the start goes on.
                tracing::warn!(mount = %root, waited_ms = u64::try_from(limit.as_millis()).unwrap_or(u64::MAX),
                    "the mount did not answer: no library is made for it at this start");
                continue;
            }
        };
        if !holds {
            continue;
        }
        let definition = json!({"kind": kind,
            "choices": {"displayName": name, "mode": "catalog", "manager": null, "profile": null,
                        "visible": true},
            "destinations": [{"root": root, "relative": ""}]});
        let mut tx = journal.begin(pool).await?;
        // A mount that is, holds or lies in an active library's folder would read its files
        // twice: no library is made for it.
        if let Some(other) = overlapping(tx.conn(), None, std::slice::from_ref(&root)).await? {
            tracing::warn!(mount = %root, library = %other,
                "the mount overlaps a folder of another library: no library is made for it");
            continue;
        }
        let id: Option<String> = sqlx::query_scalar(
            "INSERT INTO defined_libraries (creation_key, definition)
             SELECT $1, $2 WHERE NOT EXISTS (SELECT FROM defined_libraries
                                            WHERE definition->>'kind' = $3)
             ON CONFLICT (creation_key) DO NOTHING RETURNING id",
        )
        .bind(format!("mount:{kind}"))
        .bind(&definition)
        .bind(kind)
        .fetch_optional(tx.conn())
        .await?;
        let Some(id) = id else {
            continue;
        };
        tx.append_one(event(
            "library_created",
            "library",
            &id,
            SINGULARR,
            json!({"kind": kind, "revision": 1}),
        ))
        .await?;
        tx.commit().await?;
        made.push(id);
    }
    Ok(made)
}

/// Run a folder scan's job with this payload as a run of its own, and wait for its end. A run
/// queued already keeps its own payload: it is let end, and the ask is made again. `None`: no
/// schedule that is on has this key.
pub async fn run_own(
    pool: &PgPool,
    key: &str,
    payload: Value,
) -> Result<Option<Ended>, sqlx::Error> {
    loop {
        match runtime::store::ask(pool, key, payload.clone()).await? {
            Asked::Unknown => return Ok(None),
            Asked::Queued { id, .. } => return runtime::ended(pool, id).await,
            Asked::Waiting(id) | Asked::Running(id) => {
                runtime::ended(pool, id).await?;
            }
        }
    }
}

/// A refused short listing the owner applies in one run: the library, its folder, and the rows
/// confirmed gone there (albums removed or recordings marked missing). A folder that would lose
/// more is refused again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Applied<'a> {
    pub library: &'a str,
    pub folder: &'a str,
    pub gone: usize,
}

/// The folder whose short listing a library's last scan refused: the folder, the rows known
/// there, the rows the scan found, and the rows it would remove (albums) or mark missing
/// (recordings).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ScanRefusal {
    pub folder: String,
    pub known: i64,
    pub found: i64,
    pub gone: i64,
}

/// A library's last scan.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ScanRow {
    pub library_id: String,
    pub folders: Vec<String>,
    pub ok: bool,
    pub last_scan_at: DateTime<Utc>,
    pub last_ok_at: Option<DateTime<Utc>>,
    pub took_ms: Option<i64>,
    pub error: Option<String>,
    pub counts: serde_json::Value,
    /// What the scan refused, when it refused a short listing ([`ScanRefusal`]).
    pub refused: Option<serde_json::Value>,
}

impl ScanRow {
    /// The refused short listing of a scan that failed on one.
    pub fn refusal(&self) -> Option<ScanRefusal> {
        self.refused
            .clone()
            .filter(|_| !self.ok)
            .and_then(|v| serde_json::from_value(v).ok())
    }
}

/// Record a library's scan. A failed scan keeps the counts of the last one that succeeded;
/// `refused`: the short listing it refused ([`ScanRefusal`]), kept until the next scan.
pub async fn record_scan(
    pool: &PgPool,
    library: &FolderLibrary,
    ok: bool,
    took_ms: i64,
    error: Option<&str>,
    counts: &serde_json::Value,
    refused: Option<&ScanRefusal>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO library_scans (library_id, folders, ok, last_scan_at, last_ok_at, took_ms,
                                    error, counts, refused)
         VALUES ($1, $2, $3, now(), CASE WHEN $3 THEN now() END, $4, $5, $6, $7)
         ON CONFLICT (library_id) DO UPDATE SET
             folders = EXCLUDED.folders, ok = EXCLUDED.ok, last_scan_at = now(),
             last_ok_at = COALESCE(EXCLUDED.last_ok_at, library_scans.last_ok_at),
             took_ms = EXCLUDED.took_ms, error = EXCLUDED.error,
             counts = CASE WHEN EXCLUDED.ok THEN EXCLUDED.counts ELSE library_scans.counts END,
             refused = EXCLUDED.refused",
    )
    .bind(&library.id)
    .bind(&library.folders)
    .bind(ok)
    .bind(took_ms)
    .bind(error)
    .bind(counts)
    .bind(refused.map(|r| Json(r.clone())))
    .execute(pool)
    .await
    .map(|_| ())
}

/// The last scan of every library that has one.
pub async fn scans(pool: &PgPool) -> Result<Vec<ScanRow>, sqlx::Error> {
    sqlx::query_as(
        "SELECT library_id, folders, ok, last_scan_at, last_ok_at, took_ms, error, counts, refused
         FROM library_scans ORDER BY library_id",
    )
    .fetch_all(pool)
    .await
}

/// The last scan of every active library whose folders Singularr reads, by name; a library never
/// scanned has a blank one.
pub async fn states(pool: &PgPool) -> Result<Vec<FolderScan>, sqlx::Error> {
    let scans = scans(pool).await?;
    Ok(active(pool, &FOLDER_KINDS)
        .await?
        .into_iter()
        .map(|l| {
            let scan = scans.iter().find(|s| s.library_id == l.id);
            FolderScan {
                folder: if l.kind == "music" {
                    "music"
                } else {
                    "home_movies"
                }
                .to_string(),
                root: l.folders.first().cloned().unwrap_or_default(),
                ok: scan.is_some_and(|s| s.ok),
                last_scan_at: scan.map(|s| s.last_scan_at),
                last_ok_at: scan.and_then(|s| s.last_ok_at),
                took_ms: scan.and_then(|s| s.took_ms),
                error: scan.and_then(|s| s.error.clone()),
                counts: scan
                    .map(|s| s.counts.clone())
                    .unwrap_or_else(|| serde_json::json!({})),
                library: Some(l.id),
                name: Some(l.name),
                folders: l.folders,
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_is_its_mount_and_the_folder_below() {
        assert_eq!(folder_path("/media/music/", ""), "/media/music");
        assert_eq!(
            folder_path("/media/music", "Rock/Live"),
            "/media/music/Rock/Live"
        );
        assert_eq!(folder_path("/", "music"), "/music");
        assert_eq!(trimmed("/"), "/");
        assert!(reads_folders("video") && !reads_folders("movie"));
        assert!(overlaps("/media/music/", "/media/music"));
        assert!(overlaps("/media/music", "/media/music/Classical"));
        assert!(overlaps("/media/music/Classical", "/media/music"));
        assert!(overlaps("/", "/media"));
        assert!(!overlaps("/media/music", "/media/music-old"));
        assert!(!overlaps("/media/music/a", "/media/music/b"));
    }

    #[test]
    fn a_folder_is_read_only_under_its_mount_and_through_no_link() {
        let base = std::env::temp_dir().join(format!("mq-resolve-{}", std::process::id()));
        std::fs::create_dir_all(base.join("mount/a/b")).unwrap();
        std::fs::create_dir_all(base.join("other")).unwrap();
        let mount = base.join("mount").display().to_string();
        let real = std::fs::canonicalize(base.join("mount")).unwrap();
        assert_eq!(resolve(&mount, &mount).unwrap(), real);
        assert_eq!(
            resolve(&format!("{mount}/"), &format!("{mount}/a/b")).unwrap(),
            real.join("a/b")
        );
        assert!(
            resolve(&mount, &format!("{mount}-x")).is_err(),
            "a name that starts like it"
        );
        assert!(resolve(&mount, &base.join("other").display().to_string()).is_err());
        assert!(resolve(&mount, &format!("{mount}/a/../a")).is_err());
        assert!(resolve(&mount, &format!("{mount}/missing")).is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(base.join("other"), base.join("mount/link")).unwrap();
            assert!(
                resolve(&mount, &format!("{mount}/link")).is_err(),
                "a link below the mount"
            );
            std::os::unix::fs::symlink(base.join("mount"), base.join("mount-link")).unwrap();
            let linked = base.join("mount-link").display().to_string();
            assert_eq!(
                resolve(&linked, &format!("{linked}/a")).unwrap(),
                real.join("a"),
                "a mount that is a link"
            );
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn each_kind_has_its_mount_with_its_source() {
        let env = std::collections::BTreeMap::from([
            ("DATABASE_URL", "postgres://x@127.0.0.1:1/x"),
            ("SINGULARR_MUSIC_ROOT", "/data/music/"),
            ("SINGULARR_MOVIE_ROOTS", "/storage/movies,/storage/4k"),
        ]);
        let config = Config::from(&env).unwrap();
        let all = mounts(&config);
        let of = |kind: &str, purpose: &str| {
            all.iter()
                .find(|m| m.kind == kind && m.purpose == purpose)
                .unwrap()
                .clone()
        };
        let music = of("music", "library");
        assert_eq!(
            (music.paths, music.source.as_str()),
            (vec!["/data/music".to_string()], "environment")
        );
        let home = of("homevideo", "library");
        assert_eq!(
            (home.paths, home.source.as_str()),
            (vec!["/media/homemovies".to_string()], "default")
        );
        assert_eq!(of("video", "library").variable, "SINGULARR_VIDEOS_ROOT");
        assert_eq!(of("movie", "library").source, "unset");
        assert_eq!(of("movie", "scan").paths.len(), 2);
        assert!(all.iter().all(|m| m.kind != "photo"));
        assert_eq!(
            scanned_in(&config, &["/storage/movies".into()]),
            vec!["/storage/movies"]
        );
        assert_eq!(scanned_in(&config, &["/storage".into()]).len(), 2);
        assert!(scanned_in(&config, &["/storage/movies-old".into()]).is_empty());
        // Every variable shown where it is used has its place here, on a download client or, for the
        // folders files are imported from, on the page that lists them.
        let elsewhere = [
            "SINGULARR_NATIVE_DOWNLOAD_ROOT",
            "SINGULARR_NATIVE_IMPORT_ROOT",
        ];
        for var in crate::core::config::SHOWN_WHERE_USED {
            assert!(
                all.iter().any(|m| m.variable == var) || elsewhere.contains(&var),
                "{var}"
            );
        }
    }
}
