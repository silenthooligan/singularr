//! One text subtitle beside its video (#660): written under a free name, in the place of the one
//! Singularr wrote before, or taken away. A file whose content is not the one the request names is
//! never touched, whatever its name.
//!
//! The content is made ready in the recovery folder, on the library's own mount, and moves to its
//! name whole. The file it replaces moves aside first and is read again there: one that changed at
//! the last moment goes back. Nothing stays in the recovery folder afterwards. A stop between two
//! steps leaves the old file, the new one or none, and the next request or the worker's next start
//! finishes it.
use super::filesystem::{
    OUTSIDE, RECOVERY, check_journal_mount, check_mount, child, lock_named, open_directory,
    present, publish_record, refused, remove_partial,
};
use super::moves::NAME_TAKEN;
use super::{Content, SUBTITLE_BYTES, SubtitleFile, WriterRoots, is_text_subtitle};
use rustix::fs::{AtFlags, Mode, RenameFlags, fchmod, fchown, renameat_with, unlinkat};
use rustix::io::Errno;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Error, ErrorKind, Read};
use std::path::Path;

/// The request, before the first step.
const REQUEST: &str = "subtitle.json";
/// The whole new content, not yet in the library.
const READY: &str = "ready";
/// The file it replaces.
const OLD: &str = "old";

pub(super) const NO_VIDEO: &str = "The video changed or is gone";
pub(super) const NOT_OURS: &str = "The subtitle file changed since Singularr wrote it";
pub(super) const NOT_TEXT: &str = "Not a text subtitle";
const NOT_A_SUBTITLE: &str = "Not a subtitle of this video";

/// A request the worker takes: a subtitle's name that starts with its video's, in the same folder.
fn valid(request: &SubtitleFile) -> io::Result<(&Path, &OsStr, &OsStr)> {
    let bad = || refused(NOT_A_SUBTITLE);
    let folder = request.video.parent().ok_or_else(bad)?;
    let video = request.video.file_name().ok_or_else(bad)?;
    let name = request.path.file_name().ok_or_else(bad)?;
    let stem = request
        .video
        .file_stem()
        .and_then(OsStr::to_str)
        .ok_or_else(bad)?;
    let carries = name
        .to_str()
        .and_then(|n| n.strip_prefix(stem))
        .is_some_and(|rest| rest.starts_with('.'));
    let size = |c: &Option<Content>| {
        c.as_ref()
            .is_none_or(|c| c.bytes > 0 && c.bytes <= SUBTITLE_BYTES)
    };
    if request.path.parent() != Some(folder)
        || !carries
        || name == video
        || super::subtitle_format(&request.path).is_none()
        || (request.content.is_none() && request.replaces.is_none())
        || !size(&request.content)
        || !size(&request.replaces)
    {
        return Err(bad());
    }
    Ok((folder, video, name))
}

/// Write the subtitle, or take it away when the request has no content. Asked again, it is done.
/// A definite no is `InvalidData`: nothing was written.
pub(super) fn subtitle(
    roots: &WriterRoots,
    request: &SubtitleFile,
    content: &[u8],
) -> io::Result<()> {
    let (folder, video, name) = valid(request)?;
    match &request.content {
        Some(wanted) => {
            if Content::of(content) != *wanted || !is_text_subtitle(&request.path, content) {
                return Err(refused(NOT_TEXT));
            }
        }
        None if !content.is_empty() => return Err(refused(NOT_A_SUBTITLE)),
        None => {}
    }
    let (root, parent) = opened(roots, folder)?;
    // A subtitle is taken away from a video that is gone as well.
    if request.content.is_some() {
        let there = present(&parent, video)
            .ok()
            .flatten()
            .and_then(|f| f.metadata().ok())
            .is_some_and(|m| m.len() == request.video_bytes);
        if !there {
            return Err(refused(NO_VIDEO));
        }
    }
    // Read before anything is written: a request refused here leaves no trace.
    match held(&parent, name)? {
        Held::None if request.content.is_none() => return forget(&root, request),
        Held::Same(now) if Some(&now) == request.content.as_ref() => {
            return forget(&root, request);
        }
        Held::None => {}
        Held::Same(now) if Some(&now) == request.replaces.as_ref() => {}
        _ if request.replaces.is_some() => return Err(refused(NOT_OURS)),
        _ => return Err(refused(NAME_TAKEN)),
    }
    let job = lock_named(&root, request.id)?;
    if let Err(e) = check_journal_mount(&job, &parent) {
        forget_locked(&root, &job, request)?;
        return Err(refused(&e.to_string()));
    }
    match read(&job)? {
        Some(begun) if begun != *request => {
            return Err(refused("The subtitle's ID already names another one"));
        }
        Some(_) => {}
        None => publish_record(&job, REQUEST, &serde_json::to_vec(request)?)?,
    }
    if request.content.is_some() && present(&job, READY.as_ref())?.is_none() {
        publish_record(&job, READY, content)?;
    }
    finish(&root, &parent, &job, name, request)
}

fn opened(roots: &WriterRoots, folder: &Path) -> io::Result<(File, File)> {
    super::filesystem::chosen(&roots.libraries, folder).map_err(|_| refused(OUTSIDE))?;
    let (root, parent) = open_directory(&roots.libraries, folder).map_err(|e| match e.kind() {
        ErrorKind::NotFound => refused(NO_VIDEO),
        _ => e,
    })?;
    check_mount(roots, folder, &root, &parent).map_err(|e| refused(&e.to_string()))?;
    Ok((root, parent))
}

/// What has the name now.
enum Held {
    None,
    Same(Content),
    /// A folder, a link, an empty file or one too big to be a subtitle.
    Other,
}

fn held(dir: &File, name: &OsStr) -> io::Result<Held> {
    let file = match present(dir, name) {
        Ok(Some(file)) => file,
        Ok(None) => return Ok(Held::None),
        Err(e)
            if e.kind() == ErrorKind::InvalidData
                || e.raw_os_error() == Some(Errno::LOOP.raw_os_error()) =>
        {
            return Ok(Held::Other);
        }
        Err(e) => return Err(e),
    };
    if !(1..=SUBTITLE_BYTES).contains(&file.metadata()?.len()) {
        return Ok(Held::Other);
    }
    Content::read(&file).map(Held::Same)
}

/// The steps in the library, each safe to repeat: the old file aside, the new one to its name.
fn finish(
    root: &File,
    parent: &File,
    job: &File,
    name: &OsStr,
    request: &SubtitleFile,
) -> io::Result<()> {
    if let Some(expected) = &request.replaces {
        let ours = |dir: &File, name: &OsStr| -> io::Result<bool> {
            Ok(matches!(held(dir, name)?, Held::Same(now) if now == *expected))
        };
        if present(job, OLD.as_ref())?.is_none() && ours(parent, name)? {
            step((parent, name), (job, OLD.as_ref()))?;
            #[cfg(test)]
            stop_here(1)?;
        }
        // Read again where nobody else writes: one that changed at the last moment goes back, and
        // stays in the recovery folder when its name was taken meanwhile.
        if present(job, OLD.as_ref())?.is_some() && !ours(job, OLD.as_ref())? {
            match step((job, OLD.as_ref()), (parent, name)) {
                Ok(()) => forget_locked(root, job, request)?,
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
            return Err(refused(NOT_OURS));
        }
    }
    if let Some(wanted) = &request.content {
        let taken = |job: &File| {
            forget_locked(root, job, request)?;
            Err(refused(NAME_TAKEN))
        };
        match held(parent, name)? {
            Held::Same(now) if now == *wanted => {}
            Held::None => {
                let ready = present(job, READY.as_ref())?
                    .ok_or_else(|| Error::other("the subtitle's content is missing"))?;
                access(&ready)?;
                match step((job, READY.as_ref()), (parent, name)) {
                    Err(e) if e.kind() == ErrorKind::AlreadyExists => return taken(job),
                    done => done?,
                }
                #[cfg(test)]
                stop_here(2)?;
            }
            _ => return taken(job),
        }
    }
    forget_locked(root, job, request)
}

/// As a file placed into an empty slot: the worker's group reads it.
fn access(file: &File) -> io::Result<()> {
    fchown(file, None, Some(rustix::process::getegid()))?;
    fchmod(file, Mode::from_raw_mode(0o640))?;
    file.sync_all()
}

fn step(from: (&File, &OsStr), to: (&File, &OsStr)) -> io::Result<()> {
    renameat_with(from.0, from.1, to.0, to.1, RenameFlags::NOREPLACE)?;
    to.0.sync_all()?;
    from.0.sync_all()
}

fn read(job: &File) -> io::Result<Option<SubtitleFile>> {
    let Some(file) = present(job, REQUEST.as_ref())? else {
        return Ok(None);
    };
    let mut bytes = Vec::new();
    file.take(64 * 1024).read_to_end(&mut bytes)?;
    Ok(Some(serde_json::from_slice(&bytes)?))
}

/// Nothing is left to do: what an earlier try of the same request kept goes.
fn forget(root: &File, request: &SubtitleFile) -> io::Result<()> {
    let known = child(root, RECOVERY.as_ref())
        .and_then(|journal| child(&journal, request.id.to_string().as_ref()));
    match known {
        Ok(_) => {}
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    }
    let job = lock_named(root, request.id)?;
    match read(&job)? {
        Some(begun) if begun == *request => forget_locked(root, &job, request),
        _ => Ok(()),
    }
}

/// The job's files, its request last, and its folder.
fn forget_locked(root: &File, job: &File, request: &SubtitleFile) -> io::Result<()> {
    for name in [OLD, READY, "record.tmp", REQUEST] {
        remove_partial(job, name)?;
    }
    job.sync_all()?;
    let journal = child(root, RECOVERY.as_ref())?;
    match unlinkat(&journal, request.id.to_string(), AtFlags::REMOVEDIR) {
        Ok(()) | Err(Errno::NOTEMPTY | Errno::EXIST | Errno::NOENT) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// At the worker's start: one a stop cut short is finished, or forgotten when its content never
/// arrived whole. False when the job is something else's.
pub(super) fn recover(roots: &WriterRoots, root: &File, job: &File) -> io::Result<bool> {
    let Some(request) = read(job)? else {
        return Ok(false);
    };
    let (folder, _, name) = valid(&request)?;
    let ready = request.content.is_none() || present(job, READY.as_ref())?.is_some();
    let begun = present(job, OLD.as_ref())?.is_some();
    match opened(roots, folder) {
        Ok((_, parent)) if ready || begun => {
            check_journal_mount(job, &parent)?;
            match finish(root, &parent, job, name, &request) {
                Err(e) if e.kind() == ErrorKind::InvalidData => {}
                done => done?,
            }
        }
        Ok(_) => forget_locked(root, job, &request)?,
        Err(e) if e.kind() == ErrorKind::InvalidData => forget_locked(root, job, &request)?,
        Err(e) => return Err(e),
    }
    Ok(true)
}

#[cfg(test)]
thread_local! {
    static STOP: std::cell::Cell<Option<u8>> = const { std::cell::Cell::new(None) };
    static MEANWHILE: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

/// The next subtitle on this thread stops after its step `n`, as a killed worker would.
#[cfg(test)]
pub(super) fn stop_next_at(n: u8) {
    STOP.with(|s| s.set(Some(n)));
}

/// Run `what` once where the next subtitle's old file has just moved aside.
#[cfg(test)]
pub(super) fn meanwhile(what: Box<dyn FnOnce()>) {
    MEANWHILE.with(|m| *m.borrow_mut() = Some(what));
}

#[cfg(test)]
fn stop_here(n: u8) -> io::Result<()> {
    if n == 1
        && let Some(what) = MEANWHILE.with(|m| m.borrow_mut().take())
    {
        what();
    }
    if STOP.with(std::cell::Cell::get) == Some(n) {
        STOP.with(|s| s.set(None));
        return Err(Error::new(ErrorKind::Interrupted, "stopped"));
    }
    Ok(())
}
