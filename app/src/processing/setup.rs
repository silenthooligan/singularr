//! Processing setup in Settings (`.agent/topics/processing-pipelines.md`, sections 1.6 and 14,
//! slice S2): the queue roots runs wait under for Tdarr, and the library defaults every library
//! Singularr writes in Tdarr starts from. Both are settings of `integrations.processing`, so an
//! installation sets up processing without a flows folder.
//!
//! The controller file of the flows folder (`_controller.toml`) stays a source that pins them:
//! the queue roots it names, and the library template it names, are in force, and the settings
//! show them as set by the file and not editable ([`pinned`]). What the file leaves out comes
//! from the settings. The flows folder's read merges the two ([`super::flows::setup`]).
//!
//! A queue root is a folder the server writes runs into, so a root set here is held to the mounts
//! the process has: absolute, no `.` or `..` part (the settings' `rows` check), no link itself,
//! inside a mounted volume that is not read-only with its links followed ([`resolved`]), apart
//! from every other root, and neither it nor its cache in or above a folder of the app's own:
//! the data, backups and flows folders ([`refuse_roots`], [`own_folders`]). In one is under the
//! folder on the folder's own mount; a volume mounted below the folder lies apart from it
//! ([`Mounts::on_own_mount`]). The doctor checks each root and cache as it is in force
//! ([`doctor_lines`]).
//!
//! The library document is made from Tdarr's own library fields (section 3): `containerFilter`,
//! `scannerThreadCount`, `exifToolScan`, `mediaInfoScan` and `closedCaptionScan` from the
//! settings, with `priority` 1 and `scanButtons` on, the fields Tdarr 3.10.00 took in the stock
//! job. The compiler writes the library's own fields over it (`compile.rs`, `OWN_FIELDS`).

use super::flows::{CONTROLLER_FILE, Folder};
use crate::core::config::Config;
use crate::settings::Settings;
use serde_json::{Value, json};
use singularr_core::flow::compile::Root;
use singularr_core::flow::valid_root_id;
use std::path::Path;

/// The queue roots: a list of rows, each with an `id`, a `path` and a `cache`.
pub const ROOTS: &str = "integrations.processing.queueRoots";
/// The file extensions a library scans for.
pub const CONTAINERS: &str = "integrations.processing.containers";
pub const SCAN_THREADS: &str = "integrations.processing.scanThreads";
pub const EXIF_TOOL: &str = "integrations.processing.exifTool";
pub const MEDIA_INFO: &str = "integrations.processing.mediaInfo";
pub const CLOSED_CAPTIONS: &str = "integrations.processing.closedCaptions";

/// The library settings, each with the field of Tdarr's library it writes.
pub const LIBRARY: [(&str, &str); 5] = [
    (CONTAINERS, "containerFilter"),
    (SCAN_THREADS, "scannerThreadCount"),
    (EXIF_TOOL, "exifToolScan"),
    (MEDIA_INFO, "mediaInfoScan"),
    (CLOSED_CAPTIONS, "closedCaptionScan"),
];

/// The containers a new library of Tdarr scans for.
pub const CONTAINERS_DEFAULT: &[&str] = &[
    "mkv", "mp4", "mov", "m4v", "mpg", "mpeg", "avi", "flv", "webm", "wmv", "vob", "evo", "iso",
    "m2ts", "ts",
];
/// The scanner threads of a new library of Tdarr.
pub const SCAN_THREADS_DEFAULT: i64 = 2;
/// The most queue roots the settings hold.
pub const MOST_ROOTS: usize = 16;

/// The upper bound on a saved list and a filter built from older settings.
pub const MOST_CONTAINERS: usize = 64;

/// A container's file extension: 1 to 8 letters or digits, stored in lower case without a dot.
pub fn container(text: &str) -> Result<String, String> {
    let t = text.trim().trim_start_matches('.').to_ascii_lowercase();
    if (1..=8).contains(&t.len()) && t.chars().all(|c| c.is_ascii_alphanumeric()) {
        Ok(t)
    } else {
        Err("Extension of 1 to 8 letters or digits, such as mkv".to_string())
    }
}

/// The queue roots a value of [`ROOTS`] lists. A row that does not read is left out: a saved
/// value was checked at its save.
pub fn roots_of(value: &Value) -> Vec<Root> {
    value
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|r| {
                    Some(Root {
                        id: r["id"].as_str()?.to_string(),
                        path: r["path"].as_str()?.to_string(),
                        cache: r["cache"].as_str()?.to_string(),
                        reserved: Vec::new(),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The queue roots as the settings hold them, in the settings' order: saved or the default, past
/// the controller file's pin ([`pinned`]), which [`super::flows::setup`] merges over them.
pub fn roots(settings: &Settings) -> Vec<Root> {
    roots_of(&settings.unpinned(ROOTS))
}

/// The library document the settings make, Tdarr's own fields only, from the values saved or
/// the defaults, past the controller file's pin.
pub fn library(settings: &Settings) -> Value {
    let containers: Vec<String> = settings
        .unpinned(CONTAINERS)
        .as_array()
        .map(|items| {
            let mut seen = std::collections::HashSet::new();
            items
                .iter()
                .filter_map(|v| container(v.as_str()?).ok())
                .filter(|v| seen.insert(v.clone()))
                .take(MOST_CONTAINERS)
                .collect()
        })
        .filter(|items: &Vec<String>| !items.is_empty())
        .unwrap_or_else(|| CONTAINERS_DEFAULT.iter().map(|c| c.to_string()).collect());
    let flag = |key: &str, default: bool| settings.unpinned(key).as_bool().unwrap_or(default);
    json!({
        "containerFilter": containers.join(","),
        "scannerThreadCount": settings
            .unpinned(SCAN_THREADS)
            .as_i64()
            .unwrap_or(SCAN_THREADS_DEFAULT),
        "exifToolScan": flag(EXIF_TOOL, true),
        "mediaInfoScan": flag(MEDIA_INFO, true),
        "closedCaptionScan": flag(CLOSED_CAPTIONS, false),
        "priority": 1,
        "scanButtons": true,
    })
}

/// What the settings give the processing setup, for a flows folder's controller file to be
/// merged with: the queue roots and the library document, each saved or the default. Never what
/// the file pinned at its last read: a file that stops naming a value hands it to these.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Saved {
    pub roots: Vec<Root>,
    pub template: Value,
}

impl Saved {
    pub fn of(settings: &Settings) -> Saved {
        Saved {
            roots: roots(settings),
            template: library(settings),
        }
    }
}

/// A queue root as a row of [`ROOTS`].
fn row(r: &Root) -> Value {
    json!({"id": r.id, "path": r.path, "cache": r.cache})
}

/// A value of the processing setup the controller file pins, with the file: the queue roots
/// when it names any, a library field when it names a library template (the template's value of
/// the field, `null` when it holds none). `None` for a value it leaves to the settings. While the
/// folder or the file does not read, the file pins each value with none in force: no root, and
/// `null` for a library field.
pub fn pinned(folder: &Folder, key: &str) -> Option<(Value, String)> {
    let dir = folder.path.trim_end_matches('/');
    if folder.pins.unread.is_some() {
        let value = match key {
            ROOTS => json!([]),
            k if LIBRARY.iter().any(|(l, _)| *l == k) => Value::Null,
            _ => return None,
        };
        return Some((value, format!("{dir}/{CONTROLLER_FILE}")));
    }
    if key == ROOTS {
        let c = folder.controller.as_ref().filter(|_| folder.pins.roots)?;
        return Some((
            Value::Array(c.roots.iter().map(row).collect()),
            format!("{dir}/{CONTROLLER_FILE}"),
        ));
    }
    let (_, field) = LIBRARY.iter().find(|(k, _)| *k == key)?;
    let file = folder.pins.template.as_ref()?;
    let value = folder
        .template
        .as_ref()
        .map(|t| t[*field].clone())
        .unwrap_or(Value::Null);
    let value = match (key, value) {
        (CONTAINERS, Value::String(list)) => json!(
            list.split(',')
                .map(str::trim)
                .filter(|c| !c.is_empty())
                .collect::<Vec<_>>()
        ),
        (_, v) => v,
    };
    Some((value, format!("{dir}/{file}")))
}

// The mounts ------------------------------------------------------------------------------------

/// A volume mounted in the process: where, whether it takes writes, and what it shows: the
/// filesystem (`dev`, its device as `major:minor`) and the folder of that filesystem mounted
/// there (`root`, `/` for its top; a bind mount shows a folder below it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mount {
    pub path: String,
    pub writable: bool,
    pub dev: String,
    pub root: String,
}

/// The volumes mounted in the process, as `/proc/self/mountinfo` lists them: every mount point
/// but `/` and the system's own (`/proc`, `/sys`, `/dev`). A queue root lies on one of them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Mounts(pub Vec<Mount>);

/// A path as the system resolves it, its links followed (`canonicalize`): for a path that does
/// not exist yet, the deepest folder above it that does, with the rest as written. A path none of
/// which resolves stays as written. The mounts and the app's own folders are held against this,
/// so a link in the middle that leads off a volume, or into an own folder, is seen.
pub fn resolved(path: &str) -> String {
    let mut at = Path::new(path);
    let mut rest = Vec::new();
    loop {
        if let Ok(mut real) = std::fs::canonicalize(at) {
            for part in rest.iter().rev() {
                real.push(part);
            }
            return real.to_string_lossy().into_owned();
        }
        match (at.parent(), at.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name);
                at = parent;
            }
            _ => return path.to_string(),
        }
    }
}

/// The path is itself a link. A run refuses a queue root that is one (`runs::write_run_folder`).
fn is_link(path: &str) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

/// A path is the folder or lies under it.
fn within(path: &str, folder: &str) -> bool {
    path == folder
        || path
            .strip_prefix(folder)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// A mount point as `mountinfo` writes it, its spaces, tabs, line breaks and backslashes as
/// three octal digits after a backslash.
fn unescape(field: &str) -> String {
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && i + 3 < bytes.len()
            && (b'0'..=b'3').contains(&bytes[i + 1])
            && bytes[i + 2..i + 4]
                .iter()
                .all(|b| (b'0'..=b'7').contains(b))
        {
            let n = (bytes[i + 1] - b'0') * 64 + (bytes[i + 2] - b'0') * 8 + (bytes[i + 3] - b'0');
            out.push(n);
            i += 4;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl Mounts {
    /// The mounts a `mountinfo` text lists, in its order.
    pub fn parse(text: &str) -> Mounts {
        let system = ["/proc", "/sys", "/dev"];
        Mounts(
            text.lines()
                .filter_map(|line| {
                    let fields: Vec<&str> = line.split(' ').collect();
                    let path = unescape(fields.get(4)?);
                    let options = fields.get(5)?;
                    if path == "/" || system.iter().any(|s| within(&path, s)) {
                        return None;
                    }
                    Some(Mount {
                        writable: options.split(',').any(|o| o == "rw"),
                        path,
                        dev: fields.get(2)?.to_string(),
                        root: unescape(fields.get(3)?),
                    })
                })
                .collect(),
        )
    }

    /// The process's mounts that are folders. None where the system lists none.
    pub fn read() -> Mounts {
        let text = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
        let Mounts(all) = Mounts::parse(&text);
        Mounts(
            all.into_iter()
                .filter(|m| Path::new(&m.path).is_dir())
                .collect(),
        )
    }

    /// The mount a path lies on: the deepest that holds it, the last listed of equals (a mount
    /// over another).
    pub fn of(&self, path: &str) -> Option<&Mount> {
        let mut best: Option<&Mount> = None;
        for m in &self.0 {
            if within(path, &m.path) && best.is_none_or(|b| m.path.len() >= b.path.len()) {
                best = Some(m);
            }
        }
        best
    }

    /// Two different mount points can show the same storage. Neither a shared
    /// parent device nor a common path prefix alone means a folder is inside another.
    fn kept_inside(&self, path: &str, folder: &str) -> bool {
        matches!((self.kept(path),self.kept(folder)),
            (Some((dev,at)),Some((other,base))) if dev==other && (base=="/" || within(&at,&base)))
    }

    /// Where a path is kept: the filesystem of the mount it lies on and its place in that
    /// filesystem (the mount's `root`, then the rest of the path below the mount point). None for
    /// a path on no listed mount.
    fn kept(&self, path: &str) -> Option<(&str, String)> {
        let m = self.of(path)?;
        let at = format!("{}{}", m.root.trim_end_matches('/'), &path[m.path.len()..]);
        Some((m.dev.as_str(), if at.is_empty() { "/".into() } else { at }))
    }

    /// `path`, which lies under `folder`, is on the folder's own mount: the mount that holds it
    /// keeps it inside the folder's part of the folder's filesystem. A path on the mount that
    /// holds the folder is; one on a volume mounted below the folder is not, unless that volume
    /// shows a folder of the same filesystem inside the folder's part (the folder's own content
    /// mounted again). A folder that is a filesystem mounted whole (its place `/`) holds every
    /// place of that filesystem. With neither on a listed mount, both are on the system's own
    /// filesystem. Both paths as the system resolves them ([`resolved`]).
    pub fn on_own_mount(&self, path: &str, folder: &str) -> bool {
        match (self.kept(path), self.kept(folder)) {
            (None, None) => true,
            (Some((dev, at)), Some((folder_dev, folder_at))) => {
                dev == folder_dev && (folder_at == "/" || within(&at, &folder_at))
            }
            _ => false,
        }
    }
}

/// A folder of the app's own: no queue root or cache lies in it on its own mount
/// ([`Mounts::on_own_mount`]), or above it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Own {
    /// Its words in a refusal: `the data folder`.
    pub what: &'static str,
    /// The doctor's hint for a root or cache in or above it: the way out, the variable that
    /// moves the folder, and the rule.
    pub hint: &'static str,
    pub path: String,
}

impl Own {
    /// The data folder, `SINGULARR_DATA_DIR`.
    pub fn data(path: &str) -> Own {
        Own {
            what: "the data folder",
            hint: "Put the root on a volume mounted below the data folder or apart from it, or move the data folder with SINGULARR_DATA_DIR. A root or cache inside the folder on the folder's own volume, or one that holds the folder, is refused",
            path: path.to_string(),
        }
    }

    /// The backups folder, `SINGULARR_BACKUP_DIR`.
    pub fn backups(path: &str) -> Own {
        Own {
            what: "the backups folder",
            hint: "Put the root on a volume mounted below the backups folder or apart from it, or move the backups folder with SINGULARR_BACKUP_DIR. A root or cache inside the folder on the folder's own volume, or one that holds the folder, is refused",
            path: path.to_string(),
        }
    }

    /// The flows folder, `SINGULARR_FLOWS`.
    pub fn flows(path: &str) -> Own {
        Own {
            what: "the flows folder",
            hint: "Put the root on a volume mounted below the flows folder or apart from it, or move the flows folder with SINGULARR_FLOWS. A root or cache inside the folder on the folder's own volume, or one that holds the folder, is refused",
            path: path.to_string(),
        }
    }
}

/// The app's own folders the configuration names: the data folder (`SINGULARR_DATA_DIR`, which
/// holds the connection key), the backups folder (`SINGULARR_BACKUP_DIR`, as `singularrd backup`
/// reads it) and the flows folder (`SINGULARR_FLOWS`) when one is set.
pub fn own_folders(config: &Config) -> Vec<Own> {
    let mut own = vec![
        Own::data(&config.geoip.data_dir),
        Own::backups(
            &crate::backup::Setup::from_config(config)
                .dir
                .to_string_lossy(),
        ),
    ];
    if let Some(flows) = &config.flows_path {
        own.push(Own::flows(flows));
    }
    own
}

/// The folder of the app's own that `path` lies in or above, each as written and as the system
/// resolves it ([`resolved`]). In: under the folder and on the folder's own mount
/// ([`Mounts::on_own_mount`]), so a volume mounted below the folder is apart from it. Above: the
/// path holds the folder, whatever its mount. A folder named as `/` or as nothing is left out: it
/// would hold every root.
fn own_at<'a>(path: &str, mounts: &Mounts, own: &'a [Own]) -> Option<&'a Own> {
    let real = resolved(path);
    own.iter().find(|o| {
        let named = o.path.trim_end_matches('/').to_string();
        let real_folder = resolved(&named);
        if !real_folder.is_empty()
            && real_folder != "/"
            && (mounts.kept_inside(&real, &real_folder) || mounts.kept_inside(&real_folder, &real))
        {
            return true;
        }
        let on_own_mount = mounts.on_own_mount(&real, &real_folder);
        let folders = [real_folder, named];
        folders.iter().any(|folder| {
            !folder.is_empty()
                && folder != "/"
                && [path, real.as_str()]
                    .iter()
                    .any(|p| within(folder, p) || (within(p, folder) && on_own_mount))
        })
    })
}

/// Why queue roots, as a save of [`ROOTS`] would hold them, cannot be served by these mounts, in a
/// few words naming the row: an id that is no root's id or is named twice, a path that is itself a
/// link, a path or cache outside every mount, a path on a read-only one, a path or cache in a
/// folder of the app's own (`own`) on that folder's own mount, or above one, a cache that is the
/// path, or a folder inside another root's. The mounts and the own folders hold the path as the
/// system resolves it ([`resolved`]). `None`: they can be saved.
pub fn refuse_roots(value: &Value, mounts: &Mounts, own: &[Own]) -> Option<String> {
    let roots = roots_of(value);
    let paths: Vec<_> = roots
        .iter()
        .map(|r| (resolved(&r.path), resolved(&r.cache)))
        .collect();
    let inside =
        |path: &str, folder: &str| within(path, folder) || mounts.kept_inside(path, folder);
    for (i, r) in roots.iter().enumerate() {
        let (path, cache) = &paths[i];
        let n = i + 1;
        if !valid_root_id(&r.id) {
            return Some(format!(
                "Row {n}, ID: lowercase letters and digits, at most 16"
            ));
        }
        if roots[..i].iter().any(|o| o.id == r.id) {
            return Some(format!("Row {n}, ID: named twice"));
        }
        if is_link(&r.path) {
            return Some(format!(
                "Row {n}, Path: a link; name the folder it leads to"
            ));
        }
        match mounts.of(path) {
            None => return Some(format!("Row {n}, Path: outside the mounted volumes")),
            Some(m) if !m.writable => {
                return Some(format!("Row {n}, Path: on a read-only volume"));
            }
            Some(_) => {}
        }
        if let Some(o) = own_at(&r.path, mounts, own) {
            return Some(format!("Row {n}, Path: in or above {}", o.what));
        }
        if mounts.of(cache).is_none() {
            return Some(format!("Row {n}, Cache: outside the mounted volumes"));
        }
        if let Some(o) = own_at(&r.cache, mounts, own) {
            return Some(format!("Row {n}, Cache: in or above {}", o.what));
        }
        if within(&r.cache, &r.path)
            || within(&r.path, &r.cache)
            || inside(path, cache)
            || inside(cache, path)
        {
            return Some(format!("Row {n}, Cache: a folder apart from the path"));
        }
        for (j, o) in roots.iter().enumerate().filter(|(j, _)| *j != i) {
            let (other, other_cache) = &paths[j];
            if within(&r.path, &o.path)
                || within(&r.path, &o.cache)
                || inside(path, other)
                || inside(path, other_cache)
            {
                return Some(format!("Row {n}, Path: inside row {}", j + 1));
            }
            if within(&r.cache, &o.path) || inside(cache, other) {
                return Some(format!("Row {n}, Cache: inside row {}", j + 1));
            }
        }
    }
    None
}

// The doctor ------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Ok,
    Warn,
    Fail,
}

/// One line of the doctor's report on the processing setup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorLine {
    pub level: Level,
    pub what: String,
    pub found: String,
    pub hint: &'static str,
}

/// The doctor's hint for a root or cache that fails for any reason but an own folder.
const HINT: &str = "Create the folder on a volume writable by uid 10001, apart from the data, backups and flows folders, or change the root";

/// What is wrong with a folder the server writes runs into, in a few words: missing, no folder,
/// or it takes no file. The probe is a file made and removed.
fn probe(path: &str) -> Result<(), String> {
    let dir = Path::new(path);
    match std::fs::metadata(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err("missing".into()),
        Err(e) => return Err(format!("unreadable ({})", e.kind())),
        Ok(m) if !m.is_dir() => return Err("not a folder".into()),
        Ok(_) => {}
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    let file = dir.join(format!(".singularr-probe-{}-{nanos}", std::process::id()));
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&file)
        .map_err(|e| format!("takes no file ({})", e.kind()))?;
    let _ = std::fs::remove_file(&file);
    Ok(())
}

/// The doctor's lines on the queue roots in force: each root and each cache lies apart from the
/// app's own folders as the save holds them (`own`, never probed; the hint names the variable that
/// moves the folder and the rule), exists, is a folder, takes a file from the server,
/// and lies on a mounted volume as the system resolves the path ([`resolved`]); a root is no link
/// itself, which a run refuses. Each line names where the root is set: the setting [`ROOTS`] or
/// the controller file. A root that fails is a failure (no run can wait in it); a cache that
/// fails is a warning (Tdarr writes it, the server never does). No root while a processor is
/// configured is a warning. A flows folder or controller file that does not read is one line
/// naming it and the reader's words: no root is in force (a failure while a processor is
/// configured).
pub fn doctor_lines(
    folder: &Folder,
    processor: bool,
    mounts: &Mounts,
    own: &[Own],
) -> Vec<DoctorLine> {
    checked_roots(folder, processor, true, mounts, own)
}

/// A failed database read cannot establish that no roots are configured.
/// A controller file can still pin the roots or report its own read error.
pub fn checked_roots(
    folder: &Folder,
    processor: bool,
    saved_roots_read: bool,
    mounts: &Mounts,
    own: &[Own],
) -> Vec<DoctorLine> {
    if !saved_roots_read && !folder.pins.roots && folder.pins.unread.is_none() {
        return if processor {
            vec![DoctorLine {
                level: Level::Warn,
                what: "Queue roots".into(),
                found: "The saved queue roots could not be read".into(),
                hint: "Check the database connection and the settings read permissions",
            }]
        } else {
            Vec::new()
        };
    }
    let dir = folder.path.trim_end_matches('/');
    if let Some(file) = folder.pins.unread.as_deref() {
        // The file pins the setup and does not read: no root is in force, the settings' neither.
        let said = folder
            .problems
            .iter()
            .find(|p| p.file == file)
            .and_then(|p| p.detail.as_deref())
            .and_then(|d| d.lines().next())
            .map(|d| format!(" ({d})"))
            .unwrap_or_default();
        let (what, hint) = if file == "." {
            (
                dir.to_string(),
                "Make the flows folder readable by uid 10001, or unset SINGULARR_FLOWS",
            )
        } else {
            (
                format!("{dir}/{file}"),
                "Correct the file, or remove it to set the queue roots in Settings",
            )
        };
        return vec![DoctorLine {
            level: if processor { Level::Fail } else { Level::Warn },
            what: "Queue roots".into(),
            found: format!("{what} could not be read{said}: no queue root is in force"),
            hint,
        }];
    }
    let source = if folder.pins.roots {
        format!("{dir}/{CONTROLLER_FILE}")
    } else {
        ROOTS.to_string()
    };
    let roots = folder
        .controller
        .as_ref()
        .map(|c| c.roots.as_slice())
        .unwrap_or_default();
    let mut out = Vec::new();
    if roots.is_empty() {
        if processor {
            out.push(DoctorLine {
                level: Level::Warn,
                what: "Queue roots".into(),
                found: format!("None set in {source}"),
                hint: "Add one in Settings, Integrations, Processing",
            });
        }
        return out;
    }
    for r in roots {
        for (what, path, root) in [
            (format!("Queue root {}", r.id), &r.path, true),
            (format!("Queue root {} cache", r.id), &r.cache, false),
        ] {
            // A run refuses a root that is itself a link; the mount is the resolved path's. A root
            // in or above an own folder has that folder's hint.
            let checked = match own_at(path, mounts, own) {
                Some(o) => Err((format!("in or above {}", o.what), o.hint)),
                None if root && is_link(path) => Err(("a link, which runs refuse".into(), HINT)),
                None => probe(path).map_err(|why| (why, HINT)),
            }
            .and_then(|()| match mounts.of(&resolved(path)) {
                Some(_) => Ok(()),
                None => Err(("not on a mounted volume".into(), HINT)),
            });
            let failure = if root { Level::Fail } else { Level::Warn };
            out.push(match checked {
                Ok(()) => DoctorLine {
                    level: Level::Ok,
                    what,
                    found: format!("{path}, writable ({source})"),
                    hint: "",
                },
                Err((why, hint)) => DoctorLine {
                    level: failure,
                    what,
                    found: format!("{path} {why} ({source})"),
                    hint,
                },
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::processing::flows::Pins;
    use singularr_core::flow::compile::Controller;

    const INFO: &str = "\
22 1 0:21 / / rw,relatime - overlay overlay rw
23 22 0:22 / /proc rw,nosuid - proc proc rw
24 22 0:23 / /sys ro,nosuid - sysfs sysfs ro
25 22 0:24 / /dev rw,nosuid - tmpfs tmpfs rw
26 25 0:25 / /dev/shm rw - tmpfs shm rw
40 22 8:1 /srv/media /media rw,relatime - ext4 /dev/sda1 rw
41 40 8:2 /srv/archive /media/archive ro,relatime - ext4 /dev/sda2 rw
42 22 8:1 /srv/with\\040space /mnt/two\\040words rw - ext4 /dev/sda1 rw
43 22 8:1 /srv/cache /cache rw - ext4 /dev/sda1 rw
";

    fn mounts() -> Mounts {
        Mounts::parse(INFO)
    }

    #[test]
    fn the_mounts_leave_out_the_root_and_the_system_s_own() {
        let m = mounts();
        let paths: Vec<&str> = m.0.iter().map(|m| m.path.as_str()).collect();
        assert_eq!(
            paths,
            ["/media", "/media/archive", "/mnt/two words", "/cache"]
        );
        assert!(m.0[0].writable && !m.0[1].writable);
        // Each shows a filesystem and a folder of it, escaped as the mount point is.
        assert_eq!(
            (m.0[0].dev.as_str(), m.0[0].root.as_str()),
            ("8:1", "/srv/media")
        );
        assert_eq!(m.0[2].root, "/srv/with space");
        // The deepest mount holds a path; a name that only starts the same is another folder.
        assert_eq!(m.of("/media/archive/x").map(|m| m.writable), Some(false));
        assert_eq!(
            m.of("/media/queue").map(|m| m.path.as_str()),
            Some("/media")
        );
        assert!(m.of("/mediaqueue").is_none());
        assert!(m.of("/etc").is_none());
        assert!(m.of("/dev/shm/queue").is_none());
    }

    fn rows(list: &[(&str, &str, &str)]) -> Value {
        json!(
            list.iter()
                .map(|(id, path, cache)| json!({"id": id, "path": path, "cache": cache}))
                .collect::<Vec<_>>()
        )
    }

    #[test]
    fn queue_roots_lie_on_writable_mounts_apart_from_each_other() {
        let m = mounts();
        let ok = rows(&[
            ("media", "/media/queue", "/cache/media"),
            ("two", "/mnt/two words/queue", "/cache/two"),
        ]);
        assert_eq!(refuse_roots(&ok, &m, &[]), None);
        assert_eq!(refuse_roots(&json!([]), &m, &[]), None);
        let refused = |list: &[(&str, &str, &str)]| refuse_roots(&rows(list), &m, &[]).unwrap();
        assert_eq!(
            refused(&[("Media", "/media/q", "/cache/c")]),
            "Row 1, ID: lowercase letters and digits, at most 16"
        );
        assert_eq!(
            refused(&[("a", "/media/q", "/cache/a"), ("a", "/media/r", "/cache/b")]),
            "Row 2, ID: named twice"
        );
        assert_eq!(
            refused(&[("a", "/etc/q", "/cache/a")]),
            "Row 1, Path: outside the mounted volumes"
        );
        assert_eq!(
            refused(&[("a", "/media/archive/q", "/cache/a")]),
            "Row 1, Path: on a read-only volume"
        );
        assert_eq!(
            refused(&[("a", "/media/q", "/tmp/a")]),
            "Row 1, Cache: outside the mounted volumes"
        );
        assert_eq!(
            refused(&[("a", "/media/q", "/media/q/cache")]),
            "Row 1, Cache: a folder apart from the path"
        );
        assert_eq!(
            refused(&[
                ("a", "/media/q", "/cache/a"),
                ("b", "/media/q/b", "/cache/b")
            ]),
            "Row 2, Path: inside row 1"
        );
        assert_eq!(
            refused(&[
                ("a", "/media/q", "/cache/a"),
                ("b", "/media/r", "/media/q/c")
            ]),
            "Row 2, Cache: inside row 1"
        );
    }

    #[test]
    fn repeated_mounts_keep_their_places_in_the_filesystem() {
        let mut m = mounts();
        for (path, root) in [
            ("/other", "/srv/media/data"),
            ("/above", "/srv"),
            ("/again", "/srv/media"),
            ("/separate", "/srv/another"),
        ] {
            m.0.push(Mount {
                path: path.into(),
                root: root.into(),
                dev: "8:1".into(),
                writable: true,
            });
        }
        let own = own();
        for path in ["/other/queue", "/above/media", "/again/data"] {
            assert_eq!(
                refuse_roots(&rows(&[("a", path, "/cache/q")]), &m, &own).as_deref(),
                Some("Row 1, Path: in or above the data folder"),
                "{path}"
            );
        }
        assert_eq!(
            refuse_roots(&rows(&[("a", "/separate/queue", "/cache/q")]), &m, &own),
            None
        );
        assert_eq!(
            refuse_roots(&rows(&[("a", "/media/q", "/again/q/cache")]), &m, &own).as_deref(),
            Some("Row 1, Cache: a folder apart from the path")
        );
        assert_eq!(
            refuse_roots(
                &rows(&[
                    ("a", "/media/q", "/cache/a"),
                    ("b", "/again/q/sub", "/cache/b")
                ]),
                &m,
                &own
            )
            .as_deref(),
            Some("Row 2, Path: inside row 1")
        );
    }

    /// A writable volume at `path`, the top of its filesystem.
    fn volume(path: &str) -> Mount {
        Mount {
            path: path.to_string(),
            writable: true,
            dev: "0:90".into(),
            root: "/".into(),
        }
    }

    /// The app's own folders, on the mounts of [`INFO`].
    fn own() -> Vec<Own> {
        vec![
            Own::data("/media/data"),
            Own::backups("/cache/backups/"),
            Own::flows("/mnt/two words/flows"),
        ]
    }

    /// A queue root or a cache in or above the data, backups or flows folder is refused at the
    /// field, with the folder's words; a folder whose name only starts the same is another.
    #[test]
    fn queue_roots_in_or_above_the_app_s_own_folders_are_refused() {
        let m = mounts();
        let own = own();
        let refused = |list: &[(&str, &str, &str)]| refuse_roots(&rows(list), &m, &own);
        for (path, cache, why) in [
            (
                "/media/data/queue",
                "/cache/a",
                "Row 1, Path: in or above the data folder",
            ),
            (
                "/media",
                "/cache/a",
                "Row 1, Path: in or above the data folder",
            ),
            (
                "/mnt/two words/flows/queue",
                "/cache/a",
                "Row 1, Path: in or above the flows folder",
            ),
            (
                "/mnt/two words",
                "/cache/a",
                "Row 1, Path: in or above the flows folder",
            ),
            (
                "/media/queue",
                "/cache/backups/tdarr",
                "Row 1, Cache: in or above the backups folder",
            ),
            (
                "/media/queue",
                "/cache",
                "Row 1, Cache: in or above the backups folder",
            ),
            (
                "/media/queue",
                "/media/data/cache",
                "Row 1, Cache: in or above the data folder",
            ),
        ] {
            assert_eq!(
                refused(&[("a", path, cache)]).as_deref(),
                Some(why),
                "{path} {cache}"
            );
        }
        assert_eq!(refused(&[("a", "/media/datastore/q", "/cache/c")]), None);
        assert_eq!(refused(&[("a", "/media/queue", "/cache/backupsold")]), None);
        // A folder named as `/` would hold every root: it is left out.
        let root_own = [Own::data("/")];
        assert_eq!(
            refuse_roots(&rows(&[("a", "/media/q", "/cache/a")]), &m, &root_own),
            None
        );
    }

    /// The doctor fails a root, and warns for a cache, in or above a folder of the app's own,
    /// naming it and where the root is set; it writes no probe file there.
    #[test]
    fn the_doctor_names_a_root_in_the_app_s_own_folders() {
        let base = std::env::temp_dir().join(format!("singularr-own-{}", std::process::id()));
        let data = base.join("data");
        let queue = data.join("queue");
        std::fs::create_dir_all(&queue).unwrap();
        let other = base.join("other");
        std::fs::create_dir_all(&other).unwrap();
        let text = |p: &Path| p.to_string_lossy().into_owned();
        let here = Mounts(vec![volume(&text(&base))]);
        let own = [Own::data(&text(&data))];
        let f = folder(
            "/flows",
            vec![
                root("data", &text(&queue), &text(&other)),
                root("other", &text(&other), &text(&data)),
            ],
            Pins::default(),
        );
        let lines = doctor_lines(&f, true, &here, &own);
        let line = |what: &str| lines.iter().find(|l| l.what == what).unwrap();
        let data_root = line("Queue root data");
        assert_eq!(data_root.level, Level::Fail);
        assert_eq!(
            data_root.found,
            format!("{} in or above the data folder ({ROOTS})", text(&queue))
        );
        assert_eq!(line("Queue root data cache").level, Level::Ok);
        assert_eq!(line("Queue root other").level, Level::Ok);
        let cache = line("Queue root other cache");
        assert_eq!(cache.level, Level::Warn);
        assert_eq!(
            cache.found,
            format!("{} in or above the data folder ({ROOTS})", text(&data))
        );
        // Never probed: the folder holds only what the test made.
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A data folder that is a volume of its own (`data`, as the compose file mounts one at
    /// `/data`), with volumes mounted below it the way an installation mounts its media at the
    /// managers' paths: `media` from another disk, `tv` from elsewhere on the data volume's disk,
    /// and `keep`, a folder of the data volume itself mounted again. A cache volume lies apart.
    /// Paths as the system resolves them.
    struct Below {
        base: std::path::PathBuf,
        data: String,
        cache: String,
        mounts: Mounts,
    }

    fn below(test: &str) -> Below {
        let tmp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        let base = tmp.join(format!("singularr-below-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        for d in [
            "data/queue",
            "data/media/queue",
            "data/tv",
            "data/keep",
            "cache",
        ] {
            std::fs::create_dir_all(base.join(d)).unwrap();
        }
        let text = |p: std::path::PathBuf| p.to_string_lossy().into_owned();
        let data = text(base.join("data"));
        let mount = |path: String, dev: &str, root: &str| Mount {
            path,
            writable: true,
            dev: dev.into(),
            root: root.into(),
        };
        Below {
            mounts: Mounts(vec![
                mount(data.clone(), "8:1", "/volumes/data/_data"),
                mount(format!("{data}/media"), "8:17", "/media"),
                mount(format!("{data}/tv"), "8:1", "/srv/tv"),
                mount(format!("{data}/keep"), "8:1", "/volumes/data/_data/keep"),
                mount(text(base.join("cache")), "8:17", "/cache"),
            ]),
            cache: text(base.join("cache")),
            data,
            base,
        }
    }

    /// A queue root on a volume mounted below the data folder lies apart from the folder: the
    /// save takes it and the doctor passes it. So does one on a volume from elsewhere on the data
    /// volume's disk, and a cache on such a volume.
    #[test]
    fn a_root_on_a_volume_mounted_below_the_data_folder_is_apart_from_it() {
        let b = below("apart");
        let (data, cache) = (&b.data, &b.cache);
        let own = [Own::data(data)];
        let queue = format!("{data}/media/queue");
        let refused = |path: &str, cache: &str| {
            refuse_roots(&rows(&[("media", path, cache)]), &b.mounts, &own)
        };
        assert_eq!(refused(&queue, &format!("{cache}/media")), None);
        assert_eq!(
            refused(&format!("{data}/tv/queue"), &format!("{cache}/tv")),
            None
        );
        assert_eq!(refused(&queue, &format!("{data}/tv/cache")), None);
        let f = folder(
            "/flows",
            vec![root("media", &queue, cache)],
            Pins::default(),
        );
        let lines = doctor_lines(&f, true, &b.mounts, &own);
        let line = |what: &str| lines.iter().find(|l| l.what == what).unwrap();
        let media = line("Queue root media");
        assert_eq!(
            (media.level, media.found.clone()),
            (Level::Ok, format!("{queue}, writable ({ROOTS})"))
        );
        assert_eq!(line("Queue root media cache").level, Level::Ok);
        let _ = std::fs::remove_dir_all(&b.base);
    }

    /// A plain folder of the data folder lies on the data folder's own mount, and so does one on
    /// a volume that shows a folder of the data volume itself: the save refuses each, and the
    /// doctor fails it with a hint that names the variable that moves the folder.
    #[test]
    fn a_root_in_the_data_folder_on_its_own_mount_is_still_refused() {
        let b = below("own");
        let (data, cache) = (&b.data, &b.cache);
        let own = [Own::data(data)];
        let refused = |path: String, cache: String| {
            refuse_roots(&rows(&[("a", &path, &cache)]), &b.mounts, &own)
        };
        assert_eq!(
            refused(format!("{data}/queue"), format!("{cache}/a")).as_deref(),
            Some("Row 1, Path: in or above the data folder")
        );
        assert_eq!(
            refused(format!("{data}/media/queue"), format!("{data}/cache")).as_deref(),
            Some("Row 1, Cache: in or above the data folder")
        );
        assert_eq!(
            refused(format!("{data}/keep/queue"), format!("{cache}/a")).as_deref(),
            Some("Row 1, Path: in or above the data folder")
        );
        let queue = format!("{data}/queue");
        let f = folder("/flows", vec![root("data", &queue, cache)], Pins::default());
        let lines = doctor_lines(&f, true, &b.mounts, &own);
        let line = lines.iter().find(|l| l.what == "Queue root data").unwrap();
        assert_eq!(
            (line.level, line.found.clone()),
            (
                Level::Fail,
                format!("{queue} in or above the data folder ({ROOTS})")
            )
        );
        assert!(line.hint.contains("SINGULARR_DATA_DIR"), "{}", line.hint);
        // Never probed: the folder holds only what the test made.
        let _ = std::fs::remove_dir_all(&b.base);
    }

    /// A data folder that is a filesystem mounted whole (a disk, a dataset or a block volume, its
    /// `root` `/`) holds every place of that filesystem: a plain folder of it, a cache there, and
    /// the filesystem's own folder mounted again below it are refused at save, and the doctor
    /// fails such a root without probing it. A volume of another disk below it is still apart.
    #[test]
    fn a_root_in_a_data_folder_mounted_whole_is_refused() {
        let mut b = below("whole");
        b.mounts.0[0].root = "/".into();
        b.mounts.0[3].root = "/keep".into();
        let (data, cache) = (&b.data, &b.cache);
        let own = [Own::data(data)];
        let refused = |path: String, cache: String| {
            refuse_roots(&rows(&[("a", &path, &cache)]), &b.mounts, &own)
        };
        for path in [format!("{data}/queue"), format!("{data}/keep/queue")] {
            assert_eq!(
                refused(path.clone(), format!("{cache}/a")).as_deref(),
                Some("Row 1, Path: in or above the data folder"),
                "{path}"
            );
        }
        assert_eq!(
            refused(format!("{data}/media/queue"), format!("{data}/cache")).as_deref(),
            Some("Row 1, Cache: in or above the data folder")
        );
        assert_eq!(
            refused(format!("{data}/media/queue"), format!("{cache}/a")),
            None
        );
        let queue = format!("{data}/queue");
        let f = folder("/flows", vec![root("data", &queue, cache)], Pins::default());
        let lines = doctor_lines(&f, true, &b.mounts, &own);
        let line = lines.iter().find(|l| l.what == "Queue root data").unwrap();
        assert_eq!(
            (line.level, line.found.clone()),
            (
                Level::Fail,
                format!("{queue} in or above the data folder ({ROOTS})")
            )
        );
        let _ = std::fs::remove_dir_all(&b.base);
    }

    /// A root that holds the data folder is refused whatever its mount: one on the volume below
    /// the data folder holds it, and so does the volume above, though the data folder lies on
    /// another mount.
    #[test]
    fn a_root_above_the_data_folder_is_still_refused() {
        let b = below("above");
        let (data, cache) = (&b.data, &b.cache);
        // The data folder moved onto the media volume.
        let own = [Own::data(&format!("{data}/media/singularr"))];
        for path in [format!("{data}/media"), data.clone()] {
            assert_eq!(
                refuse_roots(
                    &rows(&[("a", &path, &format!("{cache}/a"))]),
                    &b.mounts,
                    &own
                )
                .as_deref(),
                Some("Row 1, Path: in or above the data folder"),
                "{path}"
            );
        }
        let f = folder("/flows", vec![root("data", data, cache)], Pins::default());
        let lines = doctor_lines(&f, true, &b.mounts, &own);
        let line = lines.iter().find(|l| l.what == "Queue root data").unwrap();
        assert_eq!(
            (line.level, line.found.clone()),
            (
                Level::Fail,
                format!("{data} in or above the data folder ({ROOTS})")
            )
        );
        let _ = std::fs::remove_dir_all(&b.base);
    }

    /// A volume, a folder off it and an own data folder on it, with links: `vol/off` leads off
    /// the volume, `vol/into` into the data folder, `vol/linked` (a root that is itself a link) to
    /// a folder on the volume. Paths as the system resolves them.
    #[cfg(unix)]
    struct Linked {
        base: std::path::PathBuf,
        vol: String,
        off: String,
        mounts: Mounts,
        own: Vec<Own>,
    }

    #[cfg(unix)]
    fn linked(test: &str) -> Linked {
        use std::os::unix::fs::symlink;
        let tmp = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        let base = tmp.join(format!("singularr-links-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        for d in ["vol/real", "vol/data", "off/queue", "off/cache"] {
            std::fs::create_dir_all(base.join(d)).unwrap();
        }
        symlink(base.join("off"), base.join("vol/off")).unwrap();
        symlink(base.join("vol/data"), base.join("vol/into")).unwrap();
        symlink(base.join("vol/real"), base.join("vol/linked")).unwrap();
        let text = |p: std::path::PathBuf| p.to_string_lossy().into_owned();
        let vol = text(base.join("vol"));
        Linked {
            off: text(base.join("off")),
            mounts: Mounts(vec![volume(&vol)]),
            own: vec![Own::data(&format!("{vol}/data"))],
            vol,
            base,
        }
    }

    /// At save, a path is held to the mounts and the own folders as the system resolves it: a
    /// link in the middle that leads off the volume, or into the data folder, is refused, as is a
    /// root that is itself a link (a run refuses one). A path that does not exist yet keeps the
    /// check of its text.
    #[cfg(unix)]
    #[test]
    fn links_in_a_queue_root_are_resolved_before_the_mounts_are_checked() {
        let l = linked("save");
        let vol = &l.vol;
        let refused = |path: String, cache: String| {
            refuse_roots(&rows(&[("a", &path, &cache)]), &l.mounts, &l.own)
        };
        let cache = format!("{vol}/cache");
        assert_eq!(refused(format!("{vol}/real/queue"), cache.clone()), None);
        assert_eq!(
            refused(
                format!("{vol}/real/queue"),
                format!("{vol}/linked/queue/cache")
            )
            .as_deref(),
            Some("Row 1, Cache: a folder apart from the path")
        );
        let aliases = rows(&[
            ("a", &format!("{vol}/real/queue"), &cache),
            ("b", &format!("{vol}/linked/queue/sub"), &cache),
        ]);
        assert_eq!(
            refuse_roots(&aliases, &l.mounts, &l.own).as_deref(),
            Some("Row 2, Path: inside row 1")
        );
        assert_eq!(
            resolved(&format!("{vol}/off/queue")),
            format!("{}/queue", l.off)
        );
        // A link in the middle, to a folder that is there and to one that is not yet.
        for path in [format!("{vol}/off/queue"), format!("{vol}/off/new/queue")] {
            assert_eq!(
                refused(path.clone(), cache.clone()).as_deref(),
                Some("Row 1, Path: outside the mounted volumes"),
                "{path}"
            );
        }
        assert_eq!(
            refused(format!("{vol}/real/queue"), format!("{vol}/off/cache")).as_deref(),
            Some("Row 1, Cache: outside the mounted volumes")
        );
        assert_eq!(
            refused(format!("{vol}/into/queue"), cache.clone()).as_deref(),
            Some("Row 1, Path: in or above the data folder")
        );
        // A root that is itself a link, though it leads to a folder on the volume.
        assert_eq!(
            refused(format!("{vol}/linked"), cache.clone()).as_deref(),
            Some("Row 1, Path: a link; name the folder it leads to")
        );
        // Nothing of it there: the text is checked.
        assert_eq!(refused(format!("{vol}/new/queue"), cache), None);
        let _ = std::fs::remove_dir_all(&l.base);
    }

    /// The doctor resolves a root as the save does: a root reached through a link that leads off
    /// the volume is not on a mounted volume, though it takes a file; a root that is itself a link
    /// fails, as a run refuses it.
    #[cfg(unix)]
    #[test]
    fn the_doctor_resolves_links_and_fails_a_root_that_is_one() {
        let l = linked("doctor");
        let vol = &l.vol;
        let real = format!("{vol}/real");
        let f = folder(
            "/flows",
            vec![
                root("real", &real, &format!("{vol}/data")),
                root(
                    "off",
                    &format!("{vol}/off/queue"),
                    &format!("{vol}/off/cache"),
                ),
                root("linked", &format!("{vol}/linked"), &real),
            ],
            Pins::default(),
        );
        let lines = doctor_lines(&f, true, &l.mounts, &[]);
        let line = |what: &str| lines.iter().find(|l| l.what == what).unwrap();
        assert_eq!(line("Queue root real").level, Level::Ok);
        let off = line("Queue root off");
        assert_eq!(
            (off.level, off.found.clone()),
            (
                Level::Fail,
                format!("{vol}/off/queue not on a mounted volume ({ROOTS})")
            )
        );
        assert_eq!(line("Queue root off cache").level, Level::Warn);
        let linked = line("Queue root linked");
        assert_eq!(
            (linked.level, linked.found.clone()),
            (
                Level::Fail,
                format!("{vol}/linked a link, which runs refuse ({ROOTS})")
            )
        );
        let _ = std::fs::remove_dir_all(&l.base);
    }

    #[test]
    fn containers_are_short_extensions_in_lower_case() {
        let field = crate::settings::registry::field(CONTAINERS).unwrap();
        let checked = |list: &Value| singularr_platform::settings::validate(field, list);
        assert_eq!(
            checked(&json!([".MKV", "mp4", "mkv", ".MP4"])).unwrap(),
            json!(["mkv", "mp4"])
        );
        let mut entries: Vec<_> = (0..MOST_CONTAINERS).map(|i| format!("v{i}")).collect();
        assert_eq!(checked(&json!(entries)).unwrap(), json!(entries));
        entries.push(".V0".to_string());
        assert_eq!(
            checked(&json!(entries)).unwrap().as_array().unwrap().len(),
            MOST_CONTAINERS
        );
        entries.push("extra".to_string());
        assert!(checked(&json!(entries)).unwrap_err().contains("64"));
        assert_eq!(container(".MKV").as_deref(), Ok("mkv"));
        assert_eq!(container("m2ts").as_deref(), Ok("m2ts"));
        assert!(container("mkv,mp4").is_err());
        assert!(container("").is_err());
        assert!(container("toolongext").is_err());
        assert!(
            CONTAINERS_DEFAULT
                .iter()
                .all(|c| container(c).as_deref() == Ok(*c))
        );
    }

    fn folder(path: &str, roots: Vec<Root>, pins: Pins) -> Folder {
        Folder {
            path: path.to_string(),
            controller: Some(Controller {
                roots,
                ..Controller::default()
            }),
            template: Some(json!({"containerFilter": "mkv, mp4", "exifToolScan": false})),
            pins,
            ..Folder::default()
        }
    }

    fn root(id: &str, path: &str, cache: &str) -> Root {
        Root {
            id: id.into(),
            path: path.into(),
            cache: cache.into(),
            reserved: Vec::new(),
        }
    }

    #[test]
    fn the_controller_file_pins_what_it_names() {
        let roots = vec![root("media", "/media/queue", "/cache/media")];
        let both = folder(
            "/flows/",
            roots.clone(),
            Pins {
                roots: true,
                template: Some("_library.json".into()),
                unread: None,
            },
        );
        assert_eq!(
            pinned(&both, ROOTS),
            Some((
                rows(&[("media", "/media/queue", "/cache/media")]),
                "/flows/_controller.toml".to_string()
            ))
        );
        assert_eq!(
            pinned(&both, CONTAINERS),
            Some((json!(["mkv", "mp4"]), "/flows/_library.json".to_string()))
        );
        assert_eq!(pinned(&both, EXIF_TOOL).map(|p| p.0), Some(json!(false)));
        assert_eq!(pinned(&both, SCAN_THREADS).map(|p| p.0), Some(Value::Null));
        assert_eq!(pinned(&both, "integrations.timeout"), None);
        // A file that names no root and no template pins neither.
        let none = folder("/flows", roots, Pins::default());
        assert_eq!(pinned(&none, ROOTS), None);
        assert_eq!(pinned(&none, CONTAINERS), None);
    }

    /// A flows folder of its own in the system's temporary folder, and the settings of a
    /// configuration that names it.
    fn flows_settings(test: &str) -> (std::path::PathBuf, &'static str, Settings) {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!("singularr-setup-{test}-{nanos:x}"));
        std::fs::create_dir_all(&dir).unwrap();
        let path: &'static str = Box::leak(dir.to_string_lossy().into_owned().into_boxed_str());
        let env = std::collections::BTreeMap::from([
            ("DATABASE_URL", "postgres://x@127.0.0.1:1/x"),
            ("SINGULARR_OWNER_EMAILS", "owner@example.org"),
            ("SINGULARR_FLOWS", path),
        ]);
        let config = crate::core::config::Config::from(&env).unwrap();
        let settings = Settings::new(&config, &env, None);
        (dir, path, settings)
    }

    #[test]
    fn an_older_saved_filter_is_bounded_without_changing_the_saved_value() {
        use crate::settings::INSTANCE;
        let (dir, _, settings) = flows_settings("older-containers");
        let mut old = vec![json!(".MKV"), json!("mkv"), json!("a,b"), json!(false)];
        old.extend((0..MOST_CONTAINERS).map(|i| json!(format!("v{i}"))));
        settings.remember(INSTANCE, CONTAINERS, json!(old));
        let document = library(&settings);
        let fields: Vec<_> = document["containerFilter"]
            .as_str()
            .unwrap()
            .split(',')
            .collect();
        assert_eq!(fields.len(), MOST_CONTAINERS);
        assert_eq!(&fields[..2], &["mkv", "v0"]);
        assert_eq!(fields.last(), Some(&"v62"));
        assert_eq!(settings.value(CONTAINERS), json!(old));
        let _ = std::fs::remove_dir(&dir);
    }

    /// A controller file that pinned the queue roots and the library template, then stops naming
    /// them: the very next read serves the settings' own values, saved or the default, never the
    /// file's old ones (which the settings showed pinned after the first read).
    #[tokio::test]
    async fn a_file_that_stops_pinning_hands_the_settings_own_values_to_the_next_read() {
        use crate::processing::flows;
        use crate::settings::INSTANCE;
        let (dir, path, settings) = flows_settings("unpin");
        settings.remember(
            INSTANCE,
            ROOTS,
            rows(&[("media", "/srv/media/queue", "/srv/media/cache")]),
        );
        settings.remember(INSTANCE, CONTAINERS, json!(["mkv"]));
        std::fs::write(
            dir.join(CONTROLLER_FILE),
            "library_template = \"_library.json\"\n[[root]]\nid = \"lib\"\npath = \"/srv/lib/queue\"\ncache = \"/srv/lib/cache\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("_library.json"),
            json!({"containerFilter": "avi", "scannerThreadCount": 7}).to_string(),
        )
        .unwrap();
        let ids = |f: &Folder| -> Vec<String> {
            f.controller
                .as_ref()
                .map(|c| c.roots.iter().map(|r| r.id.clone()).collect())
                .unwrap_or_default()
        };
        let pinned = flows::setup(Some(path), &settings, false).await;
        assert_eq!(ids(&pinned), ["lib"]);
        assert_eq!(pinned.template.as_ref().unwrap()["containerFilter"], "avi");
        // The settings show the file's values once it was read.
        assert_eq!(settings.source_of(ROOTS), Some("file"));
        assert_eq!(settings.value(CONTAINERS), json!(["avi"]));

        // The file names neither any more (a shorter text: the folder's files changed).
        std::fs::write(
            dir.join(CONTROLLER_FILE),
            "# The queue roots and the library template are set in Settings.\n",
        )
        .unwrap();
        let unpinned = flows::setup(Some(path), &settings, false).await;
        assert_eq!(ids(&unpinned), ["media"], "{:?}", unpinned.controller);
        let template = unpinned.template.as_ref().unwrap();
        assert_eq!(
            (
                &template["containerFilter"],
                &template["scannerThreadCount"]
            ),
            (&json!("mkv"), &json!(SCAN_THREADS_DEFAULT)),
            "{template}"
        );
        assert_eq!(unpinned.pins, Pins::default());
        assert_eq!(settings.source_of(ROOTS), Some("saved"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A controller file that pins the queue roots, with other roots saved in Settings, and then
    /// does not parse keeps its pin: no root is in force, the saved ones neither; the fields stay
    /// the file's and not editable; the compiler writes nothing (so Apply neither writes nor
    /// removes a library) and says why, as the doctor does. Removed, the file hands the setup to
    /// the settings. A flows folder that does not read pins it the same way.
    #[tokio::test]
    async fn a_controller_file_that_does_not_read_keeps_the_pin_with_no_root_in_force() {
        use crate::core::auth::Caller;
        use crate::processing::flows;
        use crate::settings::INSTANCE;
        let (dir, path, settings) = flows_settings("unread");
        settings.remember(
            INSTANCE,
            ROOTS,
            rows(&[("media", "/srv/media/queue", "/srv/media/cache")]),
        );
        let controller = dir.join(CONTROLLER_FILE);
        let text =
            "[[root]]\nid = \"lib\"\npath = \"/srv/lib/queue\"\ncache = \"/srv/lib/cache\"\n";
        std::fs::write(&controller, text).unwrap();
        // Another file, so the folder's files change when it goes.
        std::fs::write(dir.join("_library.json"), "{}").unwrap();
        let ids = |f: &Folder| -> Vec<String> {
            f.controller
                .as_ref()
                .map(|c| c.roots.iter().map(|r| r.id.clone()).collect())
                .unwrap_or_default()
        };
        let pinned = flows::setup(Some(path), &settings, false).await;
        assert_eq!(ids(&pinned), ["lib"]);

        // A typo: the file does not parse.
        std::fs::write(&controller, text.replacen("[[root]]", "[[root]", 1)).unwrap();
        let unread = flows::setup(Some(path), &settings, false).await;
        assert!(ids(&unread).is_empty(), "{:?}", unread.controller);
        assert_eq!(unread.pins.unread.as_deref(), Some(CONTROLLER_FILE));
        let file = format!("{path}/{CONTROLLER_FILE}");
        let owner = Caller::Owner {
            email: "owner@example.org".into(),
        };
        let roots = settings.field(ROOTS, &owner).unwrap();
        assert_eq!(
            (&roots.value, roots.source.as_str(), roots.file.as_deref()),
            (&Some(json!([])), "file", Some(file.as_str()))
        );
        assert!(!roots.editable);
        assert!(!settings.field(SCAN_THREADS, &owner).unwrap().editable);
        let health = singularr_core::flow::Flow::from_json(json!({
            "key": "check-health", "name": "Check health",
            "steps": [{"kind": "verify", "health": "quick"}], "output": {"to": "check_only"}
        }))
        .unwrap();
        assert_eq!(
            flows::written(&health, Some(&unread), None, false)
                .err()
                .as_deref(),
            Some("_controller.toml in the flows folder could not be read")
        );
        let lines = doctor_lines(&unread, true, &Mounts::default(), &[]);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(
            (lines[0].level, lines[0].what.as_str()),
            (Level::Fail, "Queue roots")
        );
        assert!(
            lines[0]
                .found
                .starts_with(&format!("{file} could not be read ("))
                && lines[0].found.ends_with("): no queue root is in force"),
            "{lines:?}"
        );

        // Removed, the file pins nothing: the settings' roots come into force.
        std::fs::remove_file(&controller).unwrap();
        let absent = flows::setup(Some(path), &settings, false).await;
        assert_eq!(ids(&absent), ["media"]);
        assert!(settings.field(ROOTS, &owner).unwrap().editable);

        // A flows folder that does not read: no root, and the compiler says why.
        let _ = std::fs::remove_dir_all(&dir);
        let gone = flows::setup(Some(path), &settings, false).await;
        assert!(ids(&gone).is_empty(), "{:?}", gone.controller);
        assert_eq!(
            flows::written(&health, Some(&gone), None, false)
                .err()
                .as_deref(),
            Some("The flows folder could not be read")
        );
        assert_eq!(settings.source_of(ROOTS), Some("file"));
    }

    #[test]
    fn the_doctor_names_a_missing_or_read_only_root_by_its_setting() {
        let base = std::env::temp_dir().join(format!("singularr-setup-{}", std::process::id()));
        let queue = base.join("queue");
        std::fs::create_dir_all(&queue).unwrap();
        let queue = queue.to_string_lossy().into_owned();
        let missing = base.join("gone").to_string_lossy().into_owned();
        // The test's own folder lies on the mount it is told of; /proc takes no file, as a root
        // the server cannot write to.
        let here = Mounts(vec![volume(&base.to_string_lossy()), volume("/proc")]);
        let f = folder(
            "/flows",
            vec![
                root("media", &queue, &queue),
                root("gone", &missing, &queue),
                root("proc", "/proc", &missing),
            ],
            Pins::default(),
        );
        let lines = doctor_lines(&f, true, &here, &[]);
        let line = |what: &str| lines.iter().find(|l| l.what == what).unwrap();
        assert_eq!(line("Queue root media").level, Level::Ok);
        assert_eq!(
            line("Queue root media").found,
            format!("{queue}, writable ({ROOTS})")
        );
        let gone = line("Queue root gone");
        assert_eq!(gone.level, Level::Fail);
        assert_eq!(gone.found, format!("{missing} missing ({ROOTS})"));
        let proc = line("Queue root proc");
        assert_eq!(proc.level, Level::Fail);
        assert!(
            proc.found.starts_with("/proc takes no file")
                && proc.found.ends_with(&format!("({ROOTS})")),
            "{proc:?}"
        );
        // A cache that fails is a warning: Tdarr writes it.
        assert_eq!(line("Queue root proc cache").level, Level::Warn);
        // Pinned by the controller file, the line names the file.
        let pinned = folder(
            "/flows",
            vec![root("gone", &missing, &queue)],
            Pins {
                roots: true,
                template: None,
                unread: None,
            },
        );
        let lines = doctor_lines(&pinned, true, &here, &[]);
        assert_eq!(
            lines[0].found,
            format!("{missing} missing (/flows/_controller.toml)")
        );
        // No root while a processor is configured.
        let empty = folder("/flows", Vec::new(), Pins::default());
        let lines = doctor_lines(&empty, true, &here, &[]);
        assert_eq!(
            (lines[0].level, lines[0].found.as_str()),
            (
                Level::Warn,
                "None set in integrations.processing.queueRoots"
            )
        );
        assert!(doctor_lines(&empty, false, &here, &[]).is_empty());
        let missing = checked_roots(&empty, true, false, &here, &[]);
        assert_eq!(missing.len(), 1);
        assert_eq!(missing[0].found, "The saved queue roots could not be read");
        assert_eq!(
            checked_roots(&pinned, true, false, &here, &[]),
            doctor_lines(&pinned, true, &here, &[])
        );
        assert_eq!(checked_roots(&empty, true, true, &here, &[]), lines);
        assert!(checked_roots(&empty, false, false, &here, &[]).is_empty());
        let _ = std::fs::remove_dir_all(&base);
    }
}
