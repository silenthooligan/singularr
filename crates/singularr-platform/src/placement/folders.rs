//! A title's folder moved to another folder of its libraries, with everything in it (#755): one
//! rename, so all of it is at one place or at the other, whatever stops the worker.
//!
//! The job lies in the recovery journal of the library the folder leaves, as for any other change
//! of library files ([`super::moves`]): the request with the folder's inode before the move, and a
//! marker once it is done. Linux renames nothing from one mount to another: such a move is refused
//! before anything is recorded.
use super::filesystem::{
    RECOVERY, UNDOING, UNDONE, child, chosen, mount_differs, open_directory, publish_record,
    refused, remove_partial,
};
use super::moves::{CHANGE, CHANGED, NAME_TAKEN, Record, file_of, forget, has, recorded, step};
use super::{FileChange, FolderMove, WriterRoots};
use rustix::io::Errno;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Error, ErrorKind};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

pub(super) const FOLDER_CHANGED: &str = "The folder changed since the review";
pub(super) const FOLDER_TAKEN: &str = "The library folder has a folder of this name";
/// Linux moves a folder only inside one mount.
pub(super) const TWO_MOUNTS: &str =
    "The folders are on different mounts. Mount them as one folder for the worker.";
const NO_FOLDER: &str = "Library folder unavailable";

/// One title's folder, going to another folder under its own name. Neither is a library's own
/// folder, and neither holds the other.
pub(super) fn valid(roots: &WriterRoots, folder: &FolderMove) -> bool {
    let (from, to) = (&folder.from, &folder.to);
    let named = |path: &Path| path.file_name().is_some_and(|n| n != RECOVERY);
    let library = |path: &Path| roots.libraries.iter().any(|l| l.starts_with(path));
    named(from)
        && from.file_name() == to.file_name()
        && from.parent() != to.parent()
        && !from.starts_with(to)
        && !to.starts_with(from)
        && !library(from)
        && !library(to)
}

/// The folders the title's folder lies in and goes to, and its name.
struct Ends<'a> {
    from: File,
    to: File,
    name: &'a OsStr,
}

impl<'a> Ends<'a> {
    fn open(roots: &WriterRoots, folder: &'a FolderMove) -> io::Result<Ends<'a>> {
        let parent = |path: &Path| -> io::Result<File> {
            let above = path.parent().ok_or_else(|| refused(NO_FOLDER))?;
            chosen(&roots.libraries, above).map_err(|_| refused(super::filesystem::OUTSIDE))?;
            match open_directory(&roots.libraries, above) {
                Ok((_, dir)) => Ok(dir),
                Err(e) if e.kind() == ErrorKind::NotFound => Err(refused(NO_FOLDER)),
                Err(e) => Err(e),
            }
        };
        Ok(Ends {
            from: parent(&folder.from)?,
            to: parent(&folder.to)?,
            name: folder.from.file_name().ok_or_else(|| refused(NO_FOLDER))?,
        })
    }
}

/// The folder of this name, by its inode. A link, a file or nothing is none.
fn inode(dir: &File, name: &OsStr) -> io::Result<Option<u64>> {
    match child(dir, name) {
        Ok(folder) => Ok(Some(folder.metadata()?.ino())),
        Err(e)
            if e.kind() == ErrorKind::NotFound
                || [Errno::LOOP, Errno::NOTDIR]
                    .iter()
                    .any(|no| e.raw_os_error() == Some(no.raw_os_error())) =>
        {
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

/// The folder from one place to the other, unless it is there already.
fn go(from: &File, to: &File, name: &OsStr, folder: u64) -> io::Result<()> {
    if inode(to, name)? == Some(folder) {
        return Ok(());
    }
    if inode(from, name)? != Some(folder) {
        return Err(refused(FOLDER_CHANGED));
    }
    step((from, name), (to, name)).map_err(|e| match e.raw_os_error() {
        Some(no) if no == Errno::XDEV.raw_os_error() => refused(TWO_MOUNTS),
        // A mount inside it.
        Some(no) if no == Errno::BUSY.raw_os_error() => refused("The folder is in use as a mount"),
        _ if e.kind() != ErrorKind::InvalidData => e,
        _ if e.to_string() == NAME_TAKEN => refused(FOLDER_TAKEN),
        _ => refused(FOLDER_CHANGED),
    })
}

/// Move the folder, or finish a move a stop cut short: as [`super::moves::change`].
pub(super) fn change(
    roots: &WriterRoots,
    root: &File,
    request: &FileChange,
    folder: &FolderMove,
    begin: bool,
) -> io::Result<()> {
    let (job, record) = match recorded(root, request)? {
        Some((job, record)) => {
            if has(&job, UNDOING)? || has(&job, UNDONE)? {
                return Err(refused("The change was taken back"));
            }
            if has(&job, CHANGED)? {
                return Ok(());
            }
            (job, record)
        }
        None if !begin => return Err(super::moves::not_begun()),
        None => {
            // Everything is read before anything is written: a move refused here leaves no trace.
            let ends = Ends::open(roots, folder)?;
            let seen = inode(&ends.from, ends.name)?.ok_or_else(|| refused(FOLDER_CHANGED))?;
            super::moves::free(&ends.to, ends.name).map_err(|_| refused(FOLDER_TAKEN))?;
            if mount_differs(&ends.from, &ends.to)? {
                return Err(refused(TWO_MOUNTS));
            }
            let job = super::filesystem::lock_named(root, request.id)?;
            if has(&job, CHANGE)? {
                return Err(Error::new(
                    ErrorKind::WouldBlock,
                    "The change is in progress",
                ));
            }
            let record = Record {
                change: request.clone(),
                inodes: vec![seen],
            };
            publish_record(&job, CHANGE, &serde_json::to_vec(&record)?)?;
            #[cfg(test)]
            super::moves::stop_after(0)?;
            (job, record)
        }
    };
    forward(roots, root, &job, &record, folder)
}

fn forward(
    roots: &WriterRoots,
    root: &File,
    job: &File,
    record: &Record,
    folder: &FolderMove,
) -> io::Result<()> {
    let moved = Ends::open(roots, folder)
        .and_then(|ends| go(&ends.from, &ends.to, ends.name, file_of(record, 0)));
    if let Err(e) = moved {
        // A definite no moved nothing: the job leaves the journal.
        if e.kind() == ErrorKind::InvalidData {
            forget(root, job, &record.change)?;
        }
        return Err(e);
    }
    publish_record(job, CHANGED, b"")
}

/// Take a finished move back, or finish that: as [`super::moves::undo`].
pub(super) fn undo(
    roots: &WriterRoots,
    root: &File,
    request: &FileChange,
    folder: &FolderMove,
    begin: bool,
) -> io::Result<()> {
    let Some((job, record)) = recorded(root, request)? else {
        return Err(super::moves::not_begun());
    };
    if has(&job, UNDONE)? {
        return Ok(());
    }
    if !has(&job, UNDOING)? {
        if !begin {
            return Err(Error::new(
                ErrorKind::NotConnected,
                "The folder was not asked back",
            ));
        }
        if !has(&job, CHANGED)? {
            return Err(Error::new(
                ErrorKind::WouldBlock,
                "The change is in progress",
            ));
        }
        publish_record(&job, UNDOING, b"")?;
        #[cfg(test)]
        super::moves::stop_after(0)?;
    }
    returned(roots, &job, &record, folder)
}

fn returned(
    roots: &WriterRoots,
    job: &File,
    record: &Record,
    folder: &FolderMove,
) -> io::Result<()> {
    let back = Ends::open(roots, folder)
        .and_then(|ends| go(&ends.to, &ends.from, ends.name, file_of(record, 0)));
    if let Err(e) = back {
        // It cannot return: the move stands.
        if e.kind() == ErrorKind::InvalidData {
            remove_partial(job, UNDOING)?;
            job.sync_all()?;
        }
        return Err(e);
    }
    publish_record(job, UNDONE, b"")
}

/// At the worker's start: a move or a way back a stop cut short is finished.
pub(super) fn recover(
    roots: &WriterRoots,
    root: &File,
    job: &File,
    record: &Record,
    folder: &FolderMove,
) -> io::Result<()> {
    if has(job, UNDONE)? {
        Ok(())
    } else if has(job, UNDOING)? {
        returned(roots, job, record, folder)
    } else if has(job, CHANGED)? {
        Ok(())
    } else {
        forward(roots, root, job, record, folder)
    }
}
