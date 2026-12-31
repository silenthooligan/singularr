//! A reviewed set of library files moved together (#650): each to another name in its own folder,
//! or aside into the recovery folder. All of them move or none does, and nothing is overwritten.
//!
//! The job's folder in the recovery journal holds the request with each file's inode, written
//! before the first move, and a marker for each step done. A change or a way back that a stop cut
//! short is finished by the next call or at the worker's next start. A file is moved only while it
//! is the one the review saw: its size and sampled print at the start, its inode and size at each
//! move.
use super::filesystem::{
    KEPT_CHANGED, KEPT_GONE, RECOVERY, RELEASED, UNDOING, UNDONE, check_journal_mount, check_mount,
    child, chosen, lock_named, make_all, nearest, open_directory, present, publish_record, refused,
    remove_partial, same_file, there,
};
use super::links::{bytes_of, held};
use super::{CHANGE_FILES, FOLDERS, FileChange, WriterRoots, sampled_print};
use rustix::fs::{AtFlags, RenameFlags, renameat_with, statat, unlinkat};
use rustix::io::Errno;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Error, ErrorKind, Read};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

/// The request and each file's inode, before the first move.
pub(super) const CHANGE: &str = "change.json";
/// Every file is at its new place.
pub(super) const CHANGED: &str = "changed";

pub(super) const FILE_CHANGED: &str = "A file changed since the review";
pub(super) const NAME_TAKEN: &str = "Name in use";
pub(super) const REMOVED: &str = "The deleted files were removed";
const HALF: &str = "Some files moved and could not be put back. The recovery folder holds them.";
const NOT_BEGUN: &str = "The worker has no record of this change";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Record {
    pub(super) change: FileChange,
    /// By file, in the request's order. A title's folder has the one.
    pub(super) inodes: Vec<u64>,
}

/// The inode of a record's file, or of its folder at 0.
pub(super) fn file_of(record: &Record, i: usize) -> u64 {
    record.inodes.get(i).copied().unwrap_or_default()
}

pub(super) fn not_begun() -> Error {
    Error::new(ErrorKind::NotConnected, NOT_BEGUN)
}

/// A file's folder, its name there and where it goes: another name there, or the job's folder.
struct Spot<'a> {
    roots: &'a WriterRoots,
    parent: File,
    from: &'a OsStr,
    to: Option<&'a OsStr>,
    aside: String,
    bytes: u64,
    inode: u64,
}

impl Spot<'_> {
    fn target<'b>(&'b self, job: &'b File) -> (&'b File, &'b OsStr) {
        match self.to {
            Some(name) => (&self.parent, name),
            None => (job, self.aside.as_ref()),
        }
    }

    /// Whether the entry is this very file.
    fn at(&self, dir: &File, name: &OsStr) -> io::Result<bool> {
        Ok(match entry(self.roots, dir, name)? {
            Some(file) => {
                let m = file.metadata()?;
                (m.ino(), m.len()) == (self.inode, self.bytes)
            }
            None => false,
        })
    }
}

/// The media file of this name: a regular file, or an import's link to one. A broken link, a
/// folder or anything else is none.
fn entry(roots: &WriterRoots, dir: &File, name: &OsStr) -> io::Result<Option<File>> {
    match held(roots, dir, name) {
        Err(e)
            if e.kind() == ErrorKind::InvalidData
                || e.raw_os_error() == Some(Errno::LOOP.raw_os_error()) =>
        {
            Ok(None)
        }
        other => other,
    }
}

/// A set the worker takes: some files of one library root, each named once and going to a name of
/// its own in the same folder.
fn valid(roots: &WriterRoots, request: &FileChange) -> io::Result<()> {
    let bad = || refused("Not a change of library files");
    if let Some(folder) = &request.folder {
        let alone = request.files.is_empty() && request.folders == 0 && request.fits();
        return if alone && super::folders::valid(roots, folder) {
            Ok(())
        } else {
            Err(bad())
        };
    }
    let (mut from, mut to) = (HashSet::new(), HashSet::new());
    if request.files.is_empty()
        || request.files.len() > CHANGE_FILES
        || request.folders > FOLDERS
        || !request.fits()
    {
        return Err(bad());
    }
    for file in &request.files {
        let named = |path: &Path| path.file_name().is_some_and(|n| n != RECOVERY);
        if !named(&file.from) || !from.insert(&file.from) {
            return Err(bad());
        }
        if let Some(name) = &file.to
            && (!named(name)
                || name.parent() != file.from.parent()
                || *name == file.from
                || !to.insert(name))
        {
            return Err(bad());
        }
    }
    Ok(())
}

/// The library root all files of the set lie under, or the title's folder before its move.
fn root_of(roots: &WriterRoots, request: &FileChange) -> io::Result<File> {
    if let Some(folder) = &request.folder {
        let above = folder.from.parent().ok_or_else(|| refused(NOT_BEGUN))?;
        return chosen(&roots.libraries, above)
            .map(|(root, _)| root)
            .map_err(|_| refused(super::filesystem::OUTSIDE));
    }
    let mut root: Option<File> = None;
    for file in &request.files {
        let folder = file.from.parent().ok_or_else(|| refused(NOT_BEGUN))?;
        let (at, _) =
            chosen(&roots.libraries, folder).map_err(|_| refused(super::filesystem::OUTSIDE))?;
        match &root {
            Some(first) if !same_file(first, &at)? => {
                return Err(refused("The files are in different libraries"));
            }
            Some(_) => {}
            None => root = Some(at),
        }
    }
    root.ok_or_else(|| refused(NOT_BEGUN))
}

/// The set's files where the request names them. `make`: folders of a file set aside that are gone
/// are made again, as many as the change may have removed.
fn spots<'a>(
    roots: &'a WriterRoots,
    request: &'a FileChange,
    inodes: &[u64],
    make: bool,
) -> io::Result<Vec<Spot<'a>>> {
    let mut spots = Vec::with_capacity(request.files.len());
    for (i, file) in request.files.iter().enumerate() {
        let (Some(folder), Some(from)) = (file.from.parent(), file.from.file_name()) else {
            return Err(refused(NOT_BEGUN));
        };
        let opened = match open_directory(&roots.libraries, folder) {
            Err(e) if e.kind() == ErrorKind::NotFound && make && file.to.is_none() => {
                let (root, dir, missing) = nearest(&roots.libraries, folder)?;
                if missing.len() > usize::from(request.folders) {
                    return Err(refused("Library folder unavailable"));
                }
                check_mount(roots, folder, &root, &dir)?;
                let dir = make_all(roots, folder, &root, dir, missing)?;
                Ok((root, dir))
            }
            Err(e) if e.kind() == ErrorKind::NotFound => Err(refused(FILE_CHANGED)),
            other => other,
        };
        let (root, parent) = opened?;
        check_mount(roots, folder, &root, &parent).map_err(|e| refused(&e.to_string()))?;
        spots.push(Spot {
            roots,
            parent,
            from,
            to: file.to.as_deref().and_then(Path::file_name),
            aside: format!("file-{i}"),
            bytes: file.bytes,
            inode: inodes.get(i).copied().unwrap_or_default(),
        });
    }
    Ok(spots)
}

/// The job's folder and what it recorded, locked. `None`: this change was never begun.
pub(super) fn recorded(root: &File, request: &FileChange) -> io::Result<Option<(File, Record)>> {
    let known = child(root, RECOVERY.as_ref())
        .and_then(|journal| child(&journal, request.id.to_string().as_ref()));
    match known {
        Ok(_) => {}
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    }
    let job = lock_named(root, request.id)?;
    let Some(record) = read(&job)? else {
        return Ok(None);
    };
    let known = if request.folder.is_some() {
        1
    } else {
        request.files.len()
    };
    if record.change != *request || record.inodes.len() != known {
        return Err(refused("The change's ID already names another one"));
    }
    Ok(Some((job, record)))
}

fn read(job: &File) -> io::Result<Option<Record>> {
    let Some(file) = present(job, CHANGE.as_ref())? else {
        return Ok(None);
    };
    let mut bytes = Vec::new();
    file.take(64 * 1024).read_to_end(&mut bytes)?;
    Ok(Some(serde_json::from_slice(&bytes)?))
}

pub(super) fn has(job: &File, marker: &str) -> io::Result<bool> {
    Ok(present(job, marker.as_ref())?.is_some())
}

/// Move the set, or finish one a stop cut short. `begin` false only finishes one already begun,
/// and answers `NotConnected` without one. A definite no is `InvalidData`, with every file where it
/// was.
pub(super) fn change(roots: &WriterRoots, request: &FileChange, begin: bool) -> io::Result<()> {
    valid(roots, request)?;
    let root = root_of(roots, request)?;
    if let Some(folder) = &request.folder {
        return super::folders::change(roots, &root, request, folder, begin);
    }
    let (job, record) = match recorded(&root, request)? {
        Some((job, record)) => {
            if has(&job, UNDOING)? || has(&job, UNDONE)? {
                return Err(refused("The change was taken back"));
            }
            if has(&job, CHANGED)? {
                return Ok(());
            }
            (job, record)
        }
        None if !begin => return Err(not_begun()),
        None => {
            // Everything is read before anything is written: a set refused here leaves no trace.
            let found = spots(roots, request, &[], false)?;
            let mut inodes = Vec::with_capacity(found.len());
            for (spot, file) in found.iter().zip(&request.files) {
                inodes.push(as_reviewed(
                    roots,
                    &spot.parent,
                    spot.from,
                    file.bytes,
                    &file.print,
                )?);
                if let Some(name) = spot.to {
                    free(&spot.parent, name)?;
                }
            }
            let job = lock_named(&root, request.id)?;
            if has(&job, CHANGE)? {
                return Err(Error::new(
                    ErrorKind::WouldBlock,
                    "The change is in progress",
                ));
            }
            for spot in &found {
                if let Err(e) = check_journal_mount(&job, &spot.parent) {
                    forget(&root, &job, request)?;
                    return Err(refused(&e.to_string()));
                }
            }
            let record = Record {
                change: request.clone(),
                inodes,
            };
            publish_record(&job, CHANGE, &serde_json::to_vec(&record)?)?;
            (job, record)
        }
    };
    forward(roots, &root, &job, &record)
}

/// The file a review saw: its size and its sampled print. Answers its inode.
pub(super) fn as_reviewed(
    roots: &WriterRoots,
    dir: &File,
    name: &OsStr,
    bytes: u64,
    print: &str,
) -> io::Result<u64> {
    let file = entry(roots, dir, name)?.ok_or_else(|| refused(FILE_CHANGED))?;
    if file.metadata()?.len() != bytes || sampled_print(&file)? != print {
        return Err(refused(FILE_CHANGED));
    }
    Ok(file.metadata()?.ino())
}

pub(super) fn free(dir: &File, name: &OsStr) -> io::Result<()> {
    match statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Err(Errno::NOENT) => Ok(()),
        Ok(_) => Err(refused(NAME_TAKEN)),
        Err(e) => Err(e.into()),
    }
}

pub(super) fn step(from: (&File, &OsStr), to: (&File, &OsStr)) -> io::Result<()> {
    renameat_with(from.0, from.1, to.0, to.1, RenameFlags::NOREPLACE).map_err(|e| match e {
        Errno::EXIST => refused(NAME_TAKEN),
        Errno::NOENT => refused(FILE_CHANGED),
        e => Error::from(e),
    })?;
    to.0.sync_all()?;
    from.0.sync_all()
}

/// Every file to its new place, each move safe to repeat. One that cannot go puts back those that
/// went, and the job leaves the journal.
fn forward(roots: &WriterRoots, root: &File, job: &File, record: &Record) -> io::Result<()> {
    let files = spots(roots, &record.change, &record.inodes, true)?;
    for (i, spot) in files.iter().enumerate() {
        let (dir, name) = spot.target(job);
        if spot.at(dir, name)? {
            continue;
        }
        let moved = if spot.at(&spot.parent, spot.from)? {
            step((&spot.parent, spot.from), (dir, name))
        } else {
            Err(refused(FILE_CHANGED))
        };
        #[cfg(test)]
        let moved = moved.and_then(|()| stop_after(i));
        if let Err(e) = moved {
            if e.kind() == ErrorKind::Interrupted {
                return Err(e);
            }
            back(job, &files[..i]).map_err(|e| match e.kind() {
                ErrorKind::InvalidData => refused(HALF),
                _ => e,
            })?;
            forget(root, job, &record.change)?;
            return Err(refused(&e.to_string()));
        }
    }
    publish_record(job, CHANGED, b"")?;
    prune(roots, &record.change);
    Ok(())
}

/// Every file back to its name, each move safe to repeat.
fn back(job: &File, files: &[Spot<'_>]) -> io::Result<()> {
    for spot in files.iter().rev() {
        let (dir, name) = spot.target(job);
        if spot.at(dir, name)? {
            step((dir, name), (&spot.parent, spot.from))?;
        } else if !spot.at(&spot.parent, spot.from)? {
            return Err(refused(FILE_CHANGED));
        }
    }
    Ok(())
}

/// A change that moved nothing leaves no job behind.
pub(super) fn forget(root: &File, job: &File, request: &FileChange) -> io::Result<()> {
    remove_partial(job, CHANGE)?;
    job.sync_all()?;
    let journal = child(root, RECOVERY.as_ref())?;
    match unlinkat(&journal, request.id.to_string(), AtFlags::REMOVEDIR) {
        Ok(()) | Err(Errno::NOTEMPTY | Errno::EXIST | Errno::NOENT) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// Remove the folders the set left empty: the season's and the title's, as many as the request
/// names, never one that holds anything and never a library's own folder. One that cannot go stays.
fn prune(roots: &WriterRoots, request: &FileChange) {
    let mut seen = HashSet::new();
    for file in request.files.iter().filter(|f| f.to.is_none()) {
        let mut folder = file.from.parent();
        for _ in 0..request.folders {
            let Some(path) = folder else { break };
            let (Some(name), Some(above)) = (path.file_name(), path.parent()) else {
                break;
            };
            folder = Some(above);
            if roots.libraries.iter().any(|l| l.starts_with(path)) || !seen.insert(path) {
                continue;
            }
            if let Ok((_, parent)) = open_directory(&roots.libraries, above)
                && unlinkat(&parent, name, AtFlags::REMOVEDIR).is_ok()
            {
                let _ = parent.sync_all();
            }
        }
    }
}

/// Take a finished change back: every file returns to its name. Only while each is the one that
/// was moved, and into free names. `begin` false only finishes one already begun, and answers
/// `NotConnected` without one.
pub(super) fn undo(roots: &WriterRoots, request: &FileChange, begin: bool) -> io::Result<()> {
    valid(roots, request)?;
    let root = root_of(roots, request)?;
    if let Some(folder) = &request.folder {
        return super::folders::undo(roots, &root, request, folder, begin);
    }
    let Some((job, record)) = recorded(&root, request)? else {
        return Err(not_begun());
    };
    if has(&job, UNDONE)? {
        return Ok(());
    }
    let begun = has(&job, UNDOING)?;
    if !begun && !begin {
        return Err(Error::new(
            ErrorKind::NotConnected,
            "The files were not asked back",
        ));
    }
    if !begun {
        if has(&job, RELEASED)? {
            return Err(refused(REMOVED));
        }
        if !has(&job, CHANGED)? {
            return Err(Error::new(
                ErrorKind::WouldBlock,
                "The change is in progress",
            ));
        }
    }
    let files = spots(roots, request, &record.inodes, true)?;
    if !begun {
        for (spot, file) in files.iter().zip(&request.files) {
            let (dir, name) = spot.target(&job);
            if as_reviewed(roots, dir, name, file.bytes, &file.print)? != spot.inode {
                return Err(refused(FILE_CHANGED));
            }
            free(&spot.parent, spot.from)?;
        }
        publish_record(&job, UNDOING, b"")?;
    }
    if let Err(e) = back(&job, &files) {
        // One cannot go back: those that did go forward again, and the change stands.
        for spot in &files {
            let (dir, name) = spot.target(&job);
            if !spot.at(dir, name)? && spot.at(&spot.parent, spot.from)? {
                step((&spot.parent, spot.from), (dir, name))?;
            }
        }
        remove_partial(&job, UNDOING)?;
        job.sync_all()?;
        return Err(refused(&e.to_string()));
    }
    publish_record(&job, UNDONE, b"")
}

/// Remove for good the files a finished change set aside. A removal cut short is finished by the
/// next one. Answers the bytes this call removed.
pub(super) fn purge(roots: &WriterRoots, request: &FileChange) -> io::Result<u64> {
    valid(roots, request)?;
    if request.folder.is_some() {
        return Err(refused("A moved folder keeps nothing aside"));
    }
    let root = root_of(roots, request)?;
    let Some((job, record)) = recorded(&root, request)? else {
        return Err(not_begun());
    };
    if has(&job, UNDONE)? {
        return Err(refused("The files are back in the library"));
    }
    if has(&job, UNDOING)? || !has(&job, CHANGED)? {
        return Err(Error::new(
            ErrorKind::WouldBlock,
            "The change is in progress",
        ));
    }
    if !has(&job, RELEASED)? {
        publish_record(&job, RELEASED, b"")?;
    }
    let mut freed = 0;
    for (i, file) in record.change.files.iter().enumerate() {
        let name = format!("file-{i}");
        if file.to.is_none() && there(&job, name.as_ref())? {
            freed += bytes_of(&job, name.as_ref())?;
            remove_partial(&job, &name)?;
        }
    }
    job.sync_all()?;
    Ok(freed)
}

/// Whether the files a finished change set aside are still there and still the same. Nothing is
/// written.
pub(super) fn intact(roots: &WriterRoots, request: &FileChange) -> io::Result<()> {
    valid(roots, request)?;
    let root = root_of(roots, request)?;
    let Some((job, _)) = recorded(&root, request)? else {
        return Err(not_begun());
    };
    if has(&job, RELEASED)? {
        return Err(refused(REMOVED));
    }
    if has(&job, UNDONE)? {
        return Err(refused("The files are back in the library"));
    }
    if has(&job, UNDOING)? || !has(&job, CHANGED)? {
        return Err(Error::new(
            ErrorKind::WouldBlock,
            "The change is in progress",
        ));
    }
    for (i, file) in request.files.iter().enumerate() {
        if file.to.is_none() {
            let name = format!("file-{i}");
            let Some(kept) = entry(roots, &job, name.as_ref())? else {
                return Err(refused(KEPT_GONE));
            };
            if kept.metadata()?.len() != file.bytes || sampled_print(&kept)? != file.print {
                return Err(refused(KEPT_CHANGED));
            }
        }
    }
    Ok(())
}

/// At the worker's start: a change or a way back a stop cut short is finished. False when the job
/// is a placement's.
pub(super) fn recover(roots: &WriterRoots, root: &File, job: &File) -> io::Result<bool> {
    let Some(record) = read(job)? else {
        return Ok(false);
    };
    valid(roots, &record.change)?;
    if let Some(folder) = &record.change.folder {
        super::folders::recover(roots, root, job, &record, folder)?;
        return Ok(true);
    }
    if has(job, UNDONE)? {
        return Ok(true);
    }
    if has(job, UNDOING)? {
        let files = spots(roots, &record.change, &record.inodes, true)?;
        back(job, &files)?;
        publish_record(job, UNDONE, b"")?;
    } else if !has(job, CHANGED)? {
        forward(roots, root, job, &record)?;
    }
    Ok(true)
}

#[cfg(test)]
thread_local! {
    static STOP: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// The next change on this thread stops after its file `i`, as a killed worker would.
#[cfg(test)]
pub(super) fn stop_next_after(i: usize) {
    STOP.with(|s| s.set(Some(i)));
}

#[cfg(test)]
pub(super) fn stop_after(i: usize) -> io::Result<()> {
    if STOP.with(std::cell::Cell::get) == Some(i) {
        STOP.with(|s| s.set(None));
        return Err(Error::new(ErrorKind::Interrupted, "stopped"));
    }
    Ok(())
}
