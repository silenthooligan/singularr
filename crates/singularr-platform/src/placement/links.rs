//! Imports by symbolic link and by move (#785), and a library's files read through such a link.
//!
//! A link in a library is followed only where the worker may have made it: to a regular file
//! below a staging root, by its full path, with no other link on the way. Its bytes are those of
//! the download, which stays; the worker moves, keeps and removes the link itself, never what it
//! names. A link whose file is gone is broken: it is no file, and it makes way for an import.
//!
//! A move is one more name of the download's file where both sides share a mount, a copy
//! elsewhere. The download's own name goes last, once the placement is recorded, and only while
//! it is the file that was read: a stop before that leaves two names or two files, never none.
use super::filesystem::{
    chosen, create_copy, different_mount, link_staged, may_link, mount_key, present, regular,
    remove_partial, replace_record, there, walk_to,
};
use super::{Method, Placement, WriterRoots};
use rustix::fs::{AtFlags, FileType, readlinkat, statat, symlinkat, unlinkat};
use rustix::io::Errno;
use serde::{Deserialize, Serialize};
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Error, ErrorKind, Read};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// What a move took, until its source is gone.
pub(super) const SOURCE: &str = "source.json";
/// The broken link an import took the place of.
const BROKEN: &str = "broken-link";
const BROKEN_LINK: &str = "Broken link";

/// The media file an entry of a library or of the journal stands for: the regular file itself, or
/// the one a link names below a staging root. A broken link and one to anywhere else are
/// `InvalidData`, never "nothing is there".
pub(super) fn media(roots: &WriterRoots, dir: &File, name: &OsStr) -> io::Result<File> {
    match regular(dir, name) {
        Err(e) if Errno::from_io_error(&e) == Some(Errno::LOOP) => {
            let target = target_of(dir, name)?;
            let (parent, file) = walk_to(&roots.staging, &target).map_err(broken)?;
            regular(&parent, &file).map_err(broken)
        }
        other => other,
    }
}

/// [`media`], or `None` where the folder has no such entry at all.
pub(super) fn held(roots: &WriterRoots, dir: &File, name: &OsStr) -> io::Result<Option<File>> {
    match media(roots, dir, name) {
        Ok(file) => Ok(Some(file)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Anything but an error of the disk says that the link leads to no file it may.
fn broken(e: Error) -> Error {
    match e.raw_os_error() {
        Some(code) if code == Errno::IO.raw_os_error() => e,
        _ => Error::new(ErrorKind::InvalidData, BROKEN_LINK),
    }
}

fn target_of(dir: &File, name: &OsStr) -> io::Result<PathBuf> {
    let target = readlinkat(dir, name, Vec::new())?;
    Ok(OsString::from_vec(target.into_bytes()).into())
}

pub(super) fn is_link(dir: &File, name: &OsStr) -> io::Result<bool> {
    match statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(s) => Ok(FileType::from_raw_mode(s.st_mode) == FileType::Symlink),
        Err(Errno::NOENT) => Ok(false),
        Err(e) => Err(e.into()),
    }
}

/// The bytes an entry itself holds: a link holds none.
pub(super) fn bytes_of(dir: &File, name: &OsStr) -> io::Result<u64> {
    match statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(s) if FileType::from_raw_mode(s.st_mode) == FileType::RegularFile => {
            Ok(u64::try_from(s.st_size).unwrap_or(0))
        }
        Ok(_) | Err(Errno::NOENT) => Ok(0),
        Err(e) => Err(e.into()),
    }
}

/// Whether the entry is a link into a staging root whose file is gone. A staging root that is
/// missing or empty may only be unmounted: nothing in it counts as gone.
pub(super) fn is_broken(roots: &WriterRoots, dir: &File, name: &OsStr) -> io::Result<bool> {
    if !is_link(dir, name)? {
        return Ok(false);
    }
    let target = target_of(dir, name)?;
    let Ok((root, _)) = chosen(&roots.staging, &target) else {
        return Ok(false);
    };
    use std::os::fd::AsRawFd;
    if std::fs::read_dir(format!("/proc/self/fd/{}", root.as_raw_fd()))?
        .next()
        .is_none()
    {
        return Ok(false);
    }
    match walk_to(&roots.staging, &target) {
        Ok((parent, file)) => Ok(!there(&parent, &file)?),
        Err(e) => Ok(e.kind() == ErrorKind::NotFound),
    }
}

/// A broken link leaves its name to an import and goes into the journal.
pub(super) fn clear_broken(
    roots: &WriterRoots,
    job: &File,
    dir: &File,
    name: &OsStr,
) -> io::Result<()> {
    if is_broken(roots, dir, name)? {
        remove_partial(job, BROKEN)?;
        super::moves::step((dir, name), (job, BROKEN.as_ref()))?;
    }
    Ok(())
}

/// A path a link may name: absolute, and without control characters.
pub(super) fn may_name(path: &Path) -> bool {
    path.is_absolute()
        && path
            .to_str()
            .is_some_and(|p| !p.chars().any(char::is_control))
}

/// The library's link, made in the journal under `output.tmp`.
pub(super) fn symlink_staged(job: &File, target: &Path) -> io::Result<()> {
    if !may_name(target) {
        return Err(super::filesystem::refused(super::SYMLINK_PATH));
    }
    symlinkat(target, job, "output.tmp").map_err(|e| match e {
        Errno::PERM | Errno::OPNOTSUPP | Errno::NOSYS => {
            super::filesystem::refused(super::SYMLINK_SUPPORT)
        }
        e => e.into(),
    })
}

#[cfg(test)]
thread_local! {
    static APART: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static FAIL_TAKE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The next move on this thread copies, as between two mounts.
#[cfg(test)]
pub(super) fn move_apart() {
    APART.with(|a| a.set(true));
}

/// The next removal of a source on this thread fails, once.
#[cfg(test)]
pub(super) fn fail_next_take() {
    FAIL_TAKE.with(|f| f.set(true));
}

/// The file a move takes, as it was read.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Source {
    /// The library's file is this very one. Else it is a copy.
    linked: bool,
    dev: u64,
    ino: u64,
    len: u64,
    times: [i64; 4],
}

impl Source {
    fn of(file: &File, linked: bool) -> io::Result<Source> {
        let m = file.metadata()?;
        Ok(Source {
            linked,
            dev: m.dev(),
            ino: m.ino(),
            len: m.len(),
            times: [m.mtime(), m.mtime_nsec(), m.ctime(), m.ctime_nsec()],
        })
    }

    fn read(job: &File) -> io::Result<Option<Source>> {
        let Some(file) = present(job, SOURCE.as_ref())? else {
            return Ok(None);
        };
        let mut bytes = Vec::new();
        file.take(1024).read_to_end(&mut bytes)?;
        Ok(Some(serde_json::from_slice(&bytes)?))
    }

    /// Whether the file is still the one taken. A new name of it changes its times, not the file.
    fn is(&self, file: &File) -> io::Result<bool> {
        let now = Source::of(file, self.linked)?;
        Ok(
            (now.dev, now.ino, now.len) == (self.dev, self.ino, self.len)
                && (self.linked || now.times == self.times),
        )
    }
}

/// The download's file under `output.tmp` for a move, and what was taken: one more name of it
/// where it can have one, else a copy.
pub(super) fn take_staged(job: &File, parent: &File, name: &OsStr, input: &File) -> io::Result<()> {
    let near = !different_mount(mount_key(parent)?, mount_key(job)?);
    #[cfg(test)]
    let near = near && !APART.with(|a| a.replace(false));
    let linked = near && may_link(parent, name, input)? && link_staged(parent, name, job).is_ok();
    let source = Source::of(input, linked)?;
    if !linked {
        create_copy(job, input)?;
    }
    replace_record(job, SOURCE, &serde_json::to_vec(&source)?)
}

/// Whether the journal's output is one more name of the download's file, whose owner and mode are
/// not the library's to set.
pub(super) fn shares_source(job: &File, request: &Placement) -> io::Result<bool> {
    Ok(match request.arrives() {
        Method::Copy | Method::Symlink => false,
        Method::Hardlink => true,
        Method::Move => Source::read(job)?.is_some_and(|s| s.linked),
    })
}

/// The last step of a move, once the library has the file: the download's name goes. Answers
/// whether the file was the download's own and has only the library's name now. A source that is
/// another file meanwhile stays, and so does the record of it.
pub(super) fn take_source(
    roots: &WriterRoots,
    job: &File,
    request: &Placement,
) -> io::Result<bool> {
    let Some(source) = Source::read(job)? else {
        return Ok(false);
    };
    #[cfg(test)]
    if FAIL_TAKE.with(|f| f.replace(false)) {
        return Err(Error::other("the source could not be removed"));
    }
    let found = walk_to(&roots.staging, &request.staged).and_then(|(parent, name)| {
        let file = regular(&parent, &name)?;
        Ok((parent, name, file))
    });
    match found {
        Ok((parent, name, file)) if source.is(&file)? => {
            unlinkat(&parent, &name, AtFlags::empty())?;
            parent.sync_all()?;
        }
        Ok(_) => return Err(Error::other("the source changed and stays in its folder")),
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    remove_partial(job, SOURCE)?;
    job.sync_all()?;
    Ok(source.linked)
}
