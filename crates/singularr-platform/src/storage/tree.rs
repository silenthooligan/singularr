//! Files read where they lie, without following a link: every folder from a root is opened with
//! `O_NOFOLLOW`, a link or a special file is listed and never opened, and a file is opened
//! read-only through the same chain. Nothing is created, renamed or removed. Native import reads a
//! download and a library's folders through it.
//!
//! [`held`] reads a library, whose files may be links an import made: such a link is followed to a
//! regular file below a folder Singularr is given, and nowhere else.
use std::fs::File;
use std::io;
use std::path::Path;

/// What an entry is, as its folder lists it: a link is not followed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Folder,
    Link,
    Special,
}

/// One entry below a walked path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Below the walked path, `/` between parts: `Sample/a.mkv`. A name that is not UTF-8 is
    /// written lossily and its entry is `Special`: it is never opened.
    pub relative: String,
    pub kind: EntryKind,
    /// A file's length as its folder lists it; 0 for anything else.
    pub size: u64,
    /// When a file was last written to; none for anything else.
    pub modified: Option<std::time::SystemTime>,
    /// A file's device and inode, which a new name for it keeps; none for anything else.
    pub inode: Option<(u64, u64)>,
    /// Where a link of a library leads ([`held`]). One that leads to a file is that file here:
    /// its kind, size, time and inode are the file's.
    pub link: Option<Link>,
    /// The path such a link holds.
    pub target: Option<String>,
}

/// Where a library's link leads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    /// To a regular file below a folder Singularr is given.
    File,
    /// Into such a folder, where nothing is any more.
    Gone,
    /// Into such a folder, which holds nothing at all or cannot be read: it may not be mounted.
    Away,
    /// Anywhere else, or to something that is no file.
    Outside,
}

/// What a walk found at its path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Walked {
    /// Nothing is there.
    Missing,
    /// The path is one file, of this length.
    File(u64),
    /// The path is a folder: its entries at most `depth` levels below it, folders included, in
    /// the order of their paths. `deeper`: a folder of the last level holds more.
    Folder { entries: Vec<Entry>, deeper: bool },
    /// The folder holds more entries than allowed.
    TooMany,
    /// The path is a link or a special file: never opened.
    Other(EntryKind),
}

/// The parts of a path below a root: none empty, `.` or `..`, longer than 255 bytes or holding a
/// control character. An empty path is the root itself.
fn parts(relative: &str) -> io::Result<Vec<&str>> {
    let relative = relative.trim_matches('/');
    if !super::folders::valid_relative(relative) {
        return Err(io::Error::other("an invalid path below the root"));
    }
    Ok(relative.split('/').filter(|p| !p.is_empty()).collect())
}

/// Walk `relative` below `root`: a file, or a folder's entries at most `depth` levels down and at
/// most `max` of them. The walk holds a descriptor for each level it stands in, never one for
/// each folder it has yet to read; a process out of descriptors for a reason of its own gets an
/// error (`EMFILE`, `ENFILE`), which its caller may try again later.
pub fn walk(root: &Path, relative: &str, depth: usize, max: usize) -> io::Result<Walked> {
    let peek = true;
    walk_with(root, relative, Reach { depth, max, peek }, false)
}

/// How far a walk goes. `peek`: look into the folders of the last level for `deeper`.
#[derive(Clone, Copy)]
struct Reach {
    depth: usize,
    max: usize,
    peek: bool,
}

/// `held`: as a library is read, its links to files followed.
fn walk_with(root: &Path, relative: &str, reach: Reach, held: bool) -> io::Result<Walked> {
    let parts = parts(relative)?;
    #[cfg(target_os = "linux")]
    {
        linux::walk(root, &parts, reach, held)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (root, parts, reach.depth, reach.max, reach.peek, held);
        Err(unsupported())
    }
}

/// The entries directly in the folder at `relative` below `root`, at most `max`. `None` when
/// nothing is there; an error for a path that is no folder or holds more.
pub fn list(root: &Path, relative: &str, max: usize) -> io::Result<Option<Vec<Entry>>> {
    list_with(root, relative, max, false)
}

fn list_with(
    root: &Path,
    relative: &str,
    max: usize,
    held: bool,
) -> io::Result<Option<Vec<Entry>>> {
    let reach = Reach {
        depth: 1,
        max,
        peek: false,
    };
    match walk_with(root, relative, reach, held)? {
        Walked::Missing => Ok(None),
        Walked::Folder { entries, .. } => Ok(Some(entries)),
        Walked::TooMany => Err(io::Error::other("the folder holds too many entries")),
        Walked::File(_) | Walked::Other(_) => Err(io::Error::other("not a folder")),
    }
}

/// What is at `relative` below `root`, its link not followed: `None` when nothing is there.
pub fn stat(root: &Path, relative: &str) -> io::Result<Option<(EntryKind, u64)>> {
    let parts = parts(relative)?;
    #[cfg(target_os = "linux")]
    {
        linux::stat(root, &parts)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (root, parts);
        Err(unsupported())
    }
}

/// Metadata of the directory opened without following a link, for validating
/// a bounded listing before reusing it on another file in the same folder.
pub fn folder_metadata(root: &Path, relative: &str) -> io::Result<std::fs::Metadata> {
    let parts = parts(relative)?;
    #[cfg(target_os = "linux")]
    {
        File::from(linux::folder(root, &parts)?).metadata()
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (root, parts);
        Err(unsupported())
    }
}

/// The regular file at `relative` below `root`, opened read-only: every folder of the way and the
/// file itself with `O_NOFOLLOW`.
pub fn open(root: &Path, relative: &str) -> io::Result<File> {
    let parts = parts(relative)?;
    #[cfg(target_os = "linux")]
    {
        linux::open_file(root, &parts)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (root, parts);
        Err(unsupported())
    }
}

/// A library's folders and files. A file there may be a symbolic link an import made: it is
/// followed to a regular file below one of the folders given ([`held::given`]), by its full path,
/// no other link on the way.
pub mod held {
    use super::{Entry, Link, Reach, Walked, list_with, walk_with};
    use std::fs::File;
    use std::io;
    use std::path::{Path, PathBuf};
    use std::sync::RwLock;

    static GIVEN: RwLock<Vec<PathBuf>> = RwLock::new(Vec::new());

    /// Why a link is not opened.
    pub const GONE: &str = "Broken link";
    pub const AWAY: &str = "The folder it links to is empty";
    pub const OUTSIDE: &str = "It links to a folder Singularr is not given";

    /// Links lead into these folders too: those the imports read. Said once, at the start.
    pub fn given<P: Into<PathBuf>>(folders: impl IntoIterator<Item = P>) {
        let mut all = GIVEN.write().unwrap_or_else(|e| e.into_inner());
        for folder in folders {
            let folder = folder.into();
            if !all.contains(&folder) {
                all.push(folder);
            }
        }
    }

    /// The folder given that a link's target lies in, and the target below it.
    #[cfg(target_os = "linux")]
    pub(super) fn within(target: &Path) -> Option<(PathBuf, String)> {
        let all = GIVEN.read().unwrap_or_else(|e| e.into_inner());
        all.iter()
            .filter_map(|root| {
                let below = target.strip_prefix(root).ok()?.to_str()?;
                Some((root.clone(), below.to_string()))
            })
            .max_by_key(|(root, _)| root.as_os_str().len())
    }

    /// [`super::walk`] of a library.
    pub fn walk(root: &Path, relative: &str, depth: usize, max: usize) -> io::Result<Walked> {
        let peek = true;
        walk_with(root, relative, Reach { depth, max, peek }, true)
    }

    /// [`super::list`] of a library.
    pub fn list(root: &Path, relative: &str, max: usize) -> io::Result<Option<Vec<Entry>>> {
        list_with(root, relative, max, true)
    }

    /// [`super::open`] of a library's file. A link that leads to none is `InvalidData`, but for
    /// one into a folder that may not be mounted.
    pub fn open(root: &Path, relative: &str) -> io::Result<File> {
        #[cfg(target_os = "linux")]
        {
            super::linux::open_held(root, &super::parts(relative)?)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (root, relative);
            Err(super::unsupported())
        }
    }

    /// Whether a name of a library is free: nothing is there, or a link whose file is gone, which
    /// makes way for an import.
    pub fn free(root: &Path, relative: &str) -> io::Result<bool> {
        #[cfg(target_os = "linux")]
        {
            super::linux::free(root, &super::parts(relative)?)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (root, relative);
            Err(super::unsupported())
        }
    }

    /// The words for a link that leads to no file.
    pub fn why(link: Link) -> &'static str {
        match link {
            Link::Away => AWAY,
            Link::Outside => OUTSIDE,
            Link::File | Link::Gone => GONE,
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn unsupported() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "files are read without following links on Linux only",
    )
}

#[cfg(target_os = "linux")]
mod linux {
    use super::{Entry, EntryKind, Link, Reach, Walked, held};
    use rustix::fs::{Mode, OFlags, open, openat, readlinkat};
    use rustix::io::Errno;
    use std::ffi::OsString;
    use std::fs::{File, Metadata};
    use std::io::{self, ErrorKind};
    use std::os::fd::{AsRawFd, OwnedFd};
    use std::os::unix::ffi::OsStringExt;
    use std::os::unix::fs::MetadataExt;
    use std::path::{Path, PathBuf};

    const DIR: OFlags = OFlags::RDONLY
        .union(OFlags::DIRECTORY)
        .union(OFlags::NOFOLLOW)
        .union(OFlags::CLOEXEC);
    const READ: OFlags = OFlags::RDONLY
        .union(OFlags::NOFOLLOW)
        .union(OFlags::NONBLOCK)
        .union(OFlags::CLOEXEC);

    /// The folder at `parts` below `root`, each part opened as a folder without following a link.
    pub(super) fn folder(root: &Path, parts: &[&str]) -> io::Result<OwnedFd> {
        let mut fd = open(root, DIR, Mode::empty())?;
        for part in parts {
            fd = openat(&fd, *part, DIR, Mode::empty())?;
        }
        Ok(fd)
    }

    /// The open folder as a path: its entries are read through the descriptor, not by its name.
    fn anchor(fd: &OwnedFd) -> PathBuf {
        PathBuf::from(format!("/proc/self/fd/{}", fd.as_raw_fd()))
    }

    fn kind_of(meta: &Metadata) -> EntryKind {
        let t = meta.file_type();
        if t.is_symlink() {
            EntryKind::Link
        } else if t.is_dir() {
            EntryKind::Folder
        } else if t.is_file() {
            EntryKind::File
        } else {
            EntryKind::Special
        }
    }

    fn missing(e: &io::Error) -> bool {
        matches!(e.kind(), ErrorKind::NotFound)
    }

    /// The entry `name` of an open folder, its link not followed.
    fn entry(dir: &OwnedFd, name: &str) -> io::Result<Option<(EntryKind, u64)>> {
        match std::fs::symlink_metadata(anchor(dir).join(name)) {
            Ok(m) => {
                let kind = kind_of(&m);
                Ok(Some((
                    kind,
                    if kind == EntryKind::File { m.len() } else { 0 },
                )))
            }
            Err(e) if missing(&e) => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn stat(root: &Path, parts: &[&str]) -> io::Result<Option<(EntryKind, u64)>> {
        let Some((name, parents)) = parts.split_last() else {
            return match std::fs::symlink_metadata(root) {
                Ok(m) => Ok(Some((kind_of(&m), 0))),
                Err(e) if missing(&e) => Ok(None),
                Err(e) => Err(e),
            };
        };
        match folder(root, parents) {
            Ok(dir) => entry(&dir, name),
            Err(e) if missing(&e) => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub(super) fn walk(
        root: &Path,
        parts: &[&str],
        reach: Reach,
        held: bool,
    ) -> io::Result<Walked> {
        let Some((name, parents)) = parts.split_last() else {
            return walk_folder(folder(root, &[])?, reach, held);
        };
        let parent = match folder(root, parents) {
            Ok(fd) => fd,
            Err(e) if missing(&e) => return Ok(Walked::Missing),
            Err(e) => return Err(e),
        };
        match entry(&parent, name)? {
            None => Ok(Walked::Missing),
            Some((EntryKind::File, size)) => Ok(Walked::File(size)),
            Some((EntryKind::Folder, _)) => {
                walk_folder(openat(&parent, *name, DIR, Mode::empty())?, reach, held)
            }
            Some((other, _)) => Ok(Walked::Other(other)),
        }
    }

    /// The entries below `top`. A folder's entries are read and its listing closed before any
    /// folder in it is opened, and each such folder is closed before the next: the walk holds a
    /// descriptor for each level it stands in.
    fn walk_folder(top: OwnedFd, reach: Reach, held: bool) -> io::Result<Walked> {
        let mut walk = Walk {
            entries: Vec::new(),
            deeper: false,
            reach,
            held,
        };
        if !walk.folder(&top, "", 1)? {
            return Ok(Walked::TooMany);
        }
        let Walk {
            mut entries,
            deeper,
            ..
        } = walk;
        entries.sort_by(|a, b| a.relative.cmp(&b.relative));
        Ok(Walked::Folder { entries, deeper })
    }

    /// A walk under way: the entries so far and its bounds.
    struct Walk {
        entries: Vec<Entry>,
        deeper: bool,
        reach: Reach,
        held: bool,
    }

    impl Walk {
        /// The folder `dir` at `level`, then each folder in it. `false`: more entries than allowed.
        fn folder(&mut self, dir: &OwnedFd, prefix: &str, level: usize) -> io::Result<bool> {
            let mut folders: Vec<(String, String)> = Vec::new();
            for item in std::fs::read_dir(anchor(dir))? {
                let item = item?;
                let (name, utf8) = match item.file_name().into_string() {
                    Ok(name) => (name, true),
                    Err(raw) => (raw.to_string_lossy().into_owned(), false),
                };
                let mut meta = item.metadata()?;
                let mut kind = if utf8 {
                    kind_of(&meta)
                } else {
                    EntryKind::Special
                };
                let (mut link, mut target) = (None, None);
                if self.held && kind == EntryKind::Link {
                    let (leads, file, path) = followed(dir, &name)?;
                    (link, target) = (Some(leads), path);
                    if let Some(file) = file {
                        meta = file.metadata()?;
                        kind = EntryKind::File;
                    }
                }
                if self.entries.len() >= self.reach.max {
                    return Ok(false);
                }
                let relative = if prefix.is_empty() {
                    name.clone()
                } else {
                    format!("{prefix}/{name}")
                };
                if kind == EntryKind::Folder {
                    folders.push((name, relative.clone()));
                }
                let file = kind == EntryKind::File;
                self.entries.push(Entry {
                    relative,
                    kind,
                    size: if file { meta.len() } else { 0 },
                    // A link that leads to no file says when it was made itself.
                    modified: meta.modified().ok().filter(|_| file || link.is_some()),
                    inode: file.then(|| (meta.dev(), meta.ino())),
                    link,
                    target,
                });
            }
            for (name, relative) in folders {
                if level < self.reach.depth {
                    let child = openat(dir, name.as_str(), DIR, Mode::empty())?;
                    if !self.folder(&child, &relative, level + 1)? {
                        return Ok(false);
                    }
                } else if self.reach.peek && !self.deeper {
                    // A folder of the last level that holds anything: the walk goes no deeper.
                    let child = openat(dir, name.as_str(), DIR, Mode::empty())?;
                    if std::fs::read_dir(anchor(&child))?.next().is_some() {
                        self.deeper = true;
                    }
                }
            }
            Ok(true)
        }
    }

    pub fn open_file(root: &Path, parts: &[&str]) -> io::Result<File> {
        let Some((name, parents)) = parts.split_last() else {
            return Err(io::Error::other("a file name is required"));
        };
        regular(&folder(root, parents)?, name)
    }

    fn regular(dir: &OwnedFd, name: &str) -> io::Result<File> {
        let file: File = openat(dir, name, READ, Mode::empty())?.into();
        if !file.metadata()?.is_file() {
            return Err(io::Error::other("a regular file is required"));
        }
        Ok(file)
    }

    /// Where the link `name` of an open folder leads, the file it leads to, and the path it holds.
    fn followed(dir: &OwnedFd, name: &str) -> io::Result<(Link, Option<File>, Option<String>)> {
        let target = match readlinkat(dir, name, Vec::new()) {
            Ok(target) => PathBuf::from(OsString::from_vec(target.into_bytes())),
            // Gone since the folder was listed, or a file now: another reading says.
            Err(Errno::NOENT | Errno::INVAL) => return Ok((Link::Away, None, None)),
            Err(e) => return Err(e.into()),
        };
        let (leads, file) = led(&target);
        Ok((leads, file, target.to_str().map(str::to_string)))
    }

    fn led(target: &Path) -> (Link, Option<File>) {
        let Some((root, below)) = held::within(target) else {
            return (Link::Outside, None);
        };
        let Ok(parts) = super::parts(&below) else {
            return (Link::Outside, None);
        };
        match open_file(&root, &parts) {
            Ok(file) => (Link::File, Some(file)),
            Err(e) if missing(&e) => {
                let holds = std::fs::read_dir(&root).is_ok_and(|mut r| r.next().is_some());
                (if holds { Link::Gone } else { Link::Away }, None)
            }
            Err(e) if e.raw_os_error() == Some(Errno::IO.raw_os_error()) => (Link::Away, None),
            Err(_) => (Link::Outside, None),
        }
    }

    pub(super) fn open_held(root: &Path, parts: &[&str]) -> io::Result<File> {
        let Some((name, parents)) = parts.split_last() else {
            return Err(io::Error::other("a file name is required"));
        };
        let dir = folder(root, parents)?;
        match regular(&dir, name) {
            Err(e) if e.raw_os_error() == Some(Errno::LOOP.raw_os_error()) => {
                let (leads, file, _) = followed(&dir, name)?;
                file.ok_or_else(|| {
                    let kind = match leads {
                        Link::Away => ErrorKind::Other,
                        _ => ErrorKind::InvalidData,
                    };
                    io::Error::new(kind, held::why(leads))
                })
            }
            other => other,
        }
    }

    pub(super) fn free(root: &Path, parts: &[&str]) -> io::Result<bool> {
        let Some((name, parents)) = parts.split_last() else {
            return Ok(false);
        };
        let dir = match folder(root, parents) {
            Ok(dir) => dir,
            Err(e) if missing(&e) => return Ok(true),
            Err(e) => return Err(e),
        };
        Ok(match entry(&dir, name)? {
            None => true,
            Some((EntryKind::Link, _)) => followed(&dir, name)?.0 == Link::Gone,
            Some(_) => false,
        })
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn a_walk_lists_links_and_never_follows_them() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir_all(root.join("Film/Sample")).unwrap();
        std::fs::write(root.join("Film/film.mkv"), b"film").unwrap();
        std::fs::write(root.join("Film/Sample/sample.mkv"), b"s").unwrap();
        std::fs::create_dir_all(root.join("elsewhere")).unwrap();
        std::fs::write(root.join("elsewhere/secret.mkv"), b"secret").unwrap();
        std::os::unix::fs::symlink(root.join("elsewhere"), root.join("Film/link")).unwrap();
        let Walked::Folder { entries, deeper } = walk(&root, "Film", 4, 100).unwrap() else {
            panic!("a folder");
        };
        let listed: Vec<(&str, EntryKind)> = entries
            .iter()
            .map(|e| (e.relative.as_str(), e.kind))
            .collect();
        assert_eq!(
            listed,
            [
                ("Sample", EntryKind::Folder),
                ("Sample/sample.mkv", EntryKind::File),
                ("film.mkv", EntryKind::File),
                ("link", EntryKind::Link),
            ]
        );
        assert!(!deeper);
        assert_eq!(
            walk(&root, "Film/film.mkv", 4, 100).unwrap(),
            Walked::File(4)
        );
        assert_eq!(
            walk(&root, "Film/link", 4, 100).unwrap(),
            Walked::Other(EntryKind::Link)
        );
        assert_eq!(walk(&root, "Gone", 4, 100).unwrap(), Walked::Missing);
        assert_eq!(walk(&root, "Film", 4, 2).unwrap(), Walked::TooMany);
        let Walked::Folder { deeper, .. } = walk(&root, "Film", 1, 100).unwrap() else {
            panic!("a folder");
        };
        assert!(deeper, "the sample folder holds more than one level shows");
        // A file is opened through the chain; nothing through a link.
        assert!(open(&root, "Film/film.mkv").is_ok());
        assert!(open(&root, "Film/link/secret.mkv").is_err());
        assert!(open(&root, "Film/link").is_err());
        assert!(open(&root, "Film/../elsewhere/secret.mkv").is_err());
        assert_eq!(
            stat(&root, "Film/link").unwrap(),
            Some((EntryKind::Link, 0))
        );
        assert_eq!(stat(&root, "Film/none.mkv").unwrap(), None);
        assert_eq!(list(&root, "Gone", 10).unwrap(), None);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_library_is_read_through_a_link_to_a_file_in_a_folder_given_and_no_other() {
        use std::os::unix::fs::symlink;
        let base = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let (library, given, empty) =
            (base.join("library"), base.join("given"), base.join("empty"));
        for d in [
            &library.join("Film"),
            &given.join("Film"),
            &empty,
            &base.join("else"),
        ] {
            std::fs::create_dir_all(d).unwrap();
        }
        held::given([given.clone(), empty.clone()]);
        std::fs::write(given.join("Film/film.mkv"), b"film").unwrap();
        std::fs::write(base.join("else/secret.mkv"), b"secret").unwrap();
        symlink(base.join("else/secret.mkv"), given.join("Film/on.mkv")).unwrap();
        for (target, name) in [
            (given.join("Film/film.mkv"), "film.mkv"),
            (given.join("Film/gone.mkv"), "gone.mkv"),
            (given.join("Nowhere/gone.mkv"), "lost.mkv"),
            (empty.join("film.mkv"), "away.mkv"),
            (base.join("else/secret.mkv"), "secret.mkv"),
            (given.join("../else/secret.mkv"), "out.mkv"),
            (given.join("Film/on.mkv"), "on.mkv"),
            (given.join("Film"), "folder.mkv"),
            ("../../given/Film/film.mkv".into(), "short.mkv"),
        ] {
            symlink(target, library.join("Film").join(name)).unwrap();
        }
        let listed = held::list(&library, "Film", 100).unwrap().unwrap();
        let links: Vec<(&str, EntryKind, Option<Link>)> = listed
            .iter()
            .map(|e| (e.relative.as_str(), e.kind, e.link))
            .collect();
        let link = |name, leads| (name, EntryKind::Link, Some(leads));
        assert_eq!(
            links,
            [
                link("away.mkv", Link::Away),
                ("film.mkv", EntryKind::File, Some(Link::File)),
                link("folder.mkv", Link::Outside),
                link("gone.mkv", Link::Gone),
                link("lost.mkv", Link::Gone),
                link("on.mkv", Link::Outside),
                link("out.mkv", Link::Outside),
                link("secret.mkv", Link::Outside),
                link("short.mkv", Link::Outside),
            ]
        );
        // The entry is the file it leads to.
        let film = std::fs::metadata(given.join("Film/film.mkv")).unwrap();
        assert_eq!(listed[1].size, 4);
        assert_eq!(listed[1].modified, film.modified().ok());
        assert_eq!(
            listed[1].target.as_deref(),
            given.join("Film/film.mkv").to_str()
        );
        assert!(held::open(&library, "Film/film.mkv").is_ok());
        for (name, why) in [
            ("gone.mkv", held::GONE),
            ("secret.mkv", held::OUTSIDE),
            ("out.mkv", held::OUTSIDE),
            ("on.mkv", held::OUTSIDE),
            ("away.mkv", held::AWAY),
        ] {
            let e = held::open(&library, &format!("Film/{name}")).unwrap_err();
            assert_eq!(e.to_string(), why, "{name}");
            // One whose folder is empty may lead to its file again.
            assert_eq!(
                e.kind() == io::ErrorKind::InvalidData,
                why != held::AWAY,
                "{name}"
            );
        }
        let free: Vec<bool> = ["none.mkv", "gone.mkv", "away.mkv", "film.mkv", "secret.mkv"]
            .iter()
            .map(|n| held::free(&library, &format!("Film/{n}")).unwrap())
            .collect();
        assert_eq!(free, [true, true, false, false, false]);
        assert!(held::free(&library, "New/film.mkv").unwrap());
        // A download is read as before: no link is followed.
        assert!(open(&library, "Film/film.mkv").is_err());
        let strict = list(&library, "Film", 100).unwrap().unwrap();
        assert!(
            strict
                .iter()
                .all(|e| e.kind == EntryKind::Link && e.link.is_none())
        );
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn a_link_to_a_file_outside_the_root_is_never_opened() {
        let base = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let (root, outside) = (base.join("root"), base.join("outside"));
        std::fs::create_dir_all(root.join("Film")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.mkv"), b"secret").unwrap();
        std::os::unix::fs::symlink(outside.join("secret.mkv"), root.join("Film/film.mkv")).unwrap();
        assert!(open(&root, "Film/film.mkv").is_err());
        assert_eq!(
            stat(&root, "Film/film.mkv").unwrap(),
            Some((EntryKind::Link, 0))
        );
        std::fs::remove_dir_all(base).unwrap();
    }
}
