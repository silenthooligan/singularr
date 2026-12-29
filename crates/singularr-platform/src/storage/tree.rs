//! Files read where they lie, without following a link: every folder from a root is opened with
//! `O_NOFOLLOW`, a link or a special file is listed and never opened, and a file is opened
//! read-only through the same chain. Nothing is created, renamed or removed. Native import reads a
//! download and a library's folders through it.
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
    walk_with(root, relative, depth, max, true)
}

/// [`walk`]; `peek`: look into the folders of the last level for `deeper`.
fn walk_with(
    root: &Path,
    relative: &str,
    depth: usize,
    max: usize,
    peek: bool,
) -> io::Result<Walked> {
    let parts = parts(relative)?;
    #[cfg(target_os = "linux")]
    {
        linux::walk(root, &parts, depth, max, peek)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (root, parts, depth, max, peek);
        Err(unsupported())
    }
}

/// The entries directly in the folder at `relative` below `root`, at most `max`. `None` when
/// nothing is there; an error for a path that is no folder or holds more.
pub fn list(root: &Path, relative: &str, max: usize) -> io::Result<Option<Vec<Entry>>> {
    match walk_with(root, relative, 1, max, false)? {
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

#[cfg(not(target_os = "linux"))]
fn unsupported() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "files are read without following links on Linux only",
    )
}

#[cfg(target_os = "linux")]
mod linux {
    use super::{Entry, EntryKind, Walked};
    use rustix::fs::{Mode, OFlags, open, openat};
    use std::fs::{File, Metadata};
    use std::io::{self, ErrorKind};
    use std::os::fd::{AsRawFd, OwnedFd};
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

    pub fn walk(
        root: &Path,
        parts: &[&str],
        depth: usize,
        max: usize,
        peek: bool,
    ) -> io::Result<Walked> {
        let Some((name, parents)) = parts.split_last() else {
            return walk_folder(folder(root, &[])?, depth, max, peek);
        };
        let parent = match folder(root, parents) {
            Ok(fd) => fd,
            Err(e) if missing(&e) => return Ok(Walked::Missing),
            Err(e) => return Err(e),
        };
        match entry(&parent, name)? {
            None => Ok(Walked::Missing),
            Some((EntryKind::File, size)) => Ok(Walked::File(size)),
            Some((EntryKind::Folder, _)) => walk_folder(
                openat(&parent, *name, DIR, Mode::empty())?,
                depth,
                max,
                peek,
            ),
            Some((other, _)) => Ok(Walked::Other(other)),
        }
    }

    /// The entries below `top`. A folder's entries are read and its listing closed before any
    /// folder in it is opened, and each such folder is closed before the next: the walk holds a
    /// descriptor for each level it stands in.
    fn walk_folder(top: OwnedFd, depth: usize, max: usize, peek: bool) -> io::Result<Walked> {
        let mut walk = Walk {
            entries: Vec::new(),
            deeper: false,
            depth,
            max,
            peek,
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
        depth: usize,
        max: usize,
        peek: bool,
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
                let meta = item.metadata()?;
                let kind = if utf8 {
                    kind_of(&meta)
                } else {
                    EntryKind::Special
                };
                if self.entries.len() >= self.max {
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
                    modified: meta.modified().ok().filter(|_| file),
                    inode: file.then(|| (meta.dev(), meta.ino())),
                });
            }
            for (name, relative) in folders {
                if level < self.depth {
                    let child = openat(dir, name.as_str(), DIR, Mode::empty())?;
                    if !self.folder(&child, &relative, level + 1)? {
                        return Ok(false);
                    }
                } else if self.peek && !self.deeper {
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
        let dir = folder(root, parents)?;
        let file: File = openat(&dir, *name, READ, Mode::empty())?.into();
        if !file.metadata()?.is_file() {
            return Err(io::Error::other("a regular file is required"));
        }
        Ok(file)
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
