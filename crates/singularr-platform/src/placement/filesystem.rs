use super::{Content, Destination, Placement, Receipt, WriterRoots};
use rustix::fs::{
    AtFlags, FlockOperation, Mode, OFlags, RenameFlags, flock, linkat, mkdirat, open, openat,
    renameat_with, unlinkat,
};
use rustix::io::Errno;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Error, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path};

const RECOVERY: &str = ".singularr-recovery";
const DIR: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
const READ: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK)
    .union(OFlags::CLOEXEC);

fn child(parent: &File, name: &OsStr) -> io::Result<File> {
    Ok(openat(parent, name, DIR, Mode::empty())?.into())
}

fn directory(parent: &File, name: &OsStr) -> io::Result<File> {
    match mkdirat(parent, name, Mode::from_raw_mode(0o700)) {
        Ok(()) => parent.sync_all()?,
        Err(Errno::EXIST) => (),
        Err(e) => return Err(e.into()),
    }
    child(parent, name)
}

fn regular(parent: &File, name: &OsStr) -> io::Result<File> {
    let file: File = openat(parent, name, READ, Mode::empty())?.into();
    if !file.metadata()?.is_file() {
        return Err(Error::other("a regular file is required"));
    }
    Ok(file)
}

fn create(parent: &File, name: &str) -> io::Result<File> {
    Ok(openat(
        parent,
        name,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o600),
    )?
    .into())
}

fn remove_partial(parent: &File, name: &str) -> io::Result<()> {
    match unlinkat(parent, name, AtFlags::empty()) {
        Ok(()) | Err(Errno::NOENT) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

fn publish_record(dir: &File, name: &str, data: &[u8]) -> io::Result<()> {
    remove_partial(dir, "record.tmp")?;
    let mut file = create(dir, "record.tmp")?;
    file.write_all(data)?;
    file.sync_all()?;
    renameat_with(dir, "record.tmp", dir, name, RenameFlags::NOREPLACE)?;
    dir.sync_all()
}

struct Location<'a> {
    root: File,
    parent: File,
    name: &'a OsStr,
}

fn open_directory(roots: &[std::path::PathBuf], path: &Path) -> io::Result<(File, File)> {
    let root = roots
        .iter()
        .filter(|root| root.is_absolute() && path.starts_with(root))
        .max_by_key(|root| root.components().count())
        .ok_or_else(|| Error::other("directory is outside the configured roots"))?;
    let relative = path.strip_prefix(root).map_err(Error::other)?;
    let root: File = open(root, DIR, Mode::empty())?.into();
    let mut dir = root.try_clone()?;
    for component in relative.components() {
        let Component::Normal(name) = component else {
            return Err(Error::other("invalid directory within a configured root"));
        };
        if name == RECOVERY {
            return Err(Error::other("the recovery directory is reserved"));
        }
        dir = child(&dir, name)?;
    }
    Ok((root, dir))
}

fn locate<'a>(roots: &[std::path::PathBuf], path: &'a Path) -> io::Result<Location<'a>> {
    let name = path
        .file_name()
        .filter(|n| *n != RECOVERY)
        .ok_or_else(|| Error::other("a library or staging filename is required"))?;
    let directory = path
        .parent()
        .ok_or_else(|| Error::other("a parent directory is required"))?;
    let (root, parent) = open_directory(roots, directory)?;
    Ok(Location { root, parent, name })
}

/// Read the same pinned directories used during placement before an owner queues an encode.
pub(super) fn check_paths(
    roots: &WriterRoots,
    source: &Path,
    queue: &Path,
    output_folder: Option<&Path>,
) -> io::Result<()> {
    locate(&roots.libraries, source)
        .and_then(|loc| regular(&loc.parent, loc.name))
        .map_err(|_| Error::other("The placement worker cannot read this source in its selected libraries. Check its library mounts and roots.json."))?;
    open_directory(&roots.staging, queue)
        .map_err(|_| Error::other("The placement worker cannot read this processing queue. Check its staging mount and roots.json."))?;
    if let Some(folder) = output_folder {
        open_directory(&roots.libraries, folder).map_err(|_| {
            Error::other(
                "The export folder must exist in a library selected for the placement worker.",
            )
        })?;
    }
    Ok(())
}

/// Publish a private processing input from the exact approved library bytes. The encoder can
/// open this path independently of later library renames or edits.
pub fn stage_input(root: &Path, path: &Path, source: &Path, expected: &Content) -> io::Result<()> {
    let dest = locate(&[root.to_path_buf()], path)?;
    flock(&dest.parent, FlockOperation::LockExclusive)?;
    if let Some(file) = present(&dest.parent, dest.name)? {
        return if Content::read(&file)? == *expected {
            Ok(())
        } else {
            Err(Error::other(
                "processing input differs from the approved source",
            ))
        };
    }
    let temp = ".singularr-input.partial";
    remove_partial(&dest.parent, temp)?;
    let result = (|| -> io::Result<()> {
        let mut input: File = open(source, READ, Mode::empty())?.into();
        if !input.metadata()?.is_file() {
            return Err(Error::other("processing source must be a regular file"));
        }
        let mut output = create(&dest.parent, temp)?;
        match rustix::fs::ioctl_ficlone(&output, &input) {
            Ok(()) => (),
            Err(Errno::OPNOTSUPP | Errno::XDEV | Errno::NOTTY | Errno::INVAL | Errno::NOSYS) => {
                io::copy(&mut input, &mut output)?;
            }
            Err(e) => return Err(e.into()),
        }
        rustix::fs::fchmod(&output, Mode::from_raw_mode(0o440))?;
        output.sync_all()?;
        if Content::read(&regular(&dest.parent, temp.as_ref())?)? != *expected {
            return Err(Error::other(
                "source changed while staging the processing input",
            ));
        }
        renameat_with(
            &dest.parent,
            temp,
            &dest.parent,
            dest.name,
            RenameFlags::NOREPLACE,
        )?;
        dest.parent.sync_all()
    })();
    if result.is_err() {
        remove_partial(&dest.parent, temp)?;
    }
    result
}

fn present(dir: &File, name: &OsStr) -> io::Result<Option<File>> {
    match regular(dir, name) {
        Ok(file) => Ok(Some(file)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn same_file(a: &File, b: &File) -> io::Result<bool> {
    let (a, b) = (a.metadata()?, b.metadata()?);
    Ok((a.dev(), a.ino()) == (b.dev(), b.ino()))
}

fn restore(job: &File, original: &Location<'_>) -> io::Result<()> {
    match renameat_with(
        job,
        "original",
        &original.parent,
        original.name,
        RenameFlags::NOREPLACE,
    ) {
        Ok(()) => {
            original.parent.sync_all()?;
            job.sync_all()
        }
        Err(Errno::EXIST) => Err(Error::other(
            "library changed; the displaced original is retained for review",
        )),
        Err(e) => Err(e.into()),
    }
}

fn preserve_access(original: &File, ready: &File) -> io::Result<()> {
    use rustix::fs::{Gid, Mode, Uid, XattrFlags, fchmod, fchown, fgetxattr, fsetxattr};
    let from = original.metadata()?;
    let to = ready.metadata()?;
    if (from.uid(), from.gid()) != (to.uid(), to.gid()) {
        fchown(
            ready,
            Some(Uid::from_raw(from.uid())),
            Some(Gid::from_raw(from.gid())),
        )
        .map_err(|_| Error::other("the worker cannot preserve the library owner and group"))?;
    }
    fchmod(ready, Mode::from_raw_mode(from.mode() & 0o777))?;
    let acl = "system.posix_acl_access";
    // Linux limits a single extended attribute value to 64 KiB.
    let mut data = vec![0; 65_536];
    match fgetxattr(original, acl, &mut data[..]) {
        Ok(used) => {
            fsetxattr(ready, acl, &data[..used], XattrFlags::empty())?;
        }
        Err(Errno::NODATA) => match rustix::fs::fremovexattr(ready, acl) {
            Ok(()) | Err(Errno::NODATA | Errno::OPNOTSUPP) => (),
            Err(e) => return Err(e.into()),
        },
        Err(Errno::OPNOTSUPP) => (),
        Err(e) => return Err(e.into()),
    }
    ready.sync_all()
}

fn ensure_staged(
    job: &File,
    roots: &WriterRoots,
    path: &Path,
    output: &Content,
) -> io::Result<File> {
    if let Some(file) = present(job, "ready".as_ref())? {
        if &Content::read(&file)? != output {
            return Err(Error::other("retained output changed"));
        }
        return Ok(file);
    }
    remove_partial(job, "output.tmp")?;
    let source = locate(&roots.staging, path)?;
    let mut input = regular(&source.parent, source.name)?;
    let mut candidate = create(job, "output.tmp")?;
    io::copy(&mut input, &mut candidate)?;
    candidate.sync_all()?;
    let checked = regular(job, "output.tmp".as_ref())?;
    if &Content::read(&checked)? != output {
        return Err(Error::other(
            "staged output differs from the approved media",
        ));
    }
    renameat_with(job, "output.tmp", job, "ready", RenameFlags::NOREPLACE)?;
    job.sync_all()?;
    Ok(checked)
}

// A private receipt binds the verified data to the exact inodes and metadata at publication.
fn stamp(file: &File) -> io::Result<[i128; 7]> {
    let m = file.metadata()?;
    Ok([
        m.dev().into(),
        m.ino().into(),
        m.len().into(),
        m.mtime().into(),
        m.mtime_nsec().into(),
        m.ctime().into(),
        m.ctime_nsec().into(),
    ])
}

fn backup_dir(roots: &WriterRoots, request: &Placement, create: bool) -> io::Result<File> {
    let location = locate(&roots.libraries, &request.original)?;
    let open_dir = if create { directory } else { child };
    let journal = open_dir(&location.root, RECOVERY.as_ref())?;
    open_dir(&journal, request.id.to_string().as_ref())
}

fn stamps(
    roots: &WriterRoots,
    job: &File,
    dest: &Location<'_>,
    request: &Placement,
) -> io::Result<Vec<u8>> {
    let installed = regular(&dest.parent, dest.name)?;
    if !same_file(&installed, &regular(job, "ready".as_ref())?)? {
        return Err(Error::other("the installed file changed"));
    }
    let retained = if request.expected.is_some() && request.mode != Destination::CopyToFolder {
        Some(stamp(&regular(
            &backup_dir(roots, request, false)?,
            "original".as_ref(),
        )?)?)
    } else {
        None
    };
    Ok(serde_json::to_vec(&(stamp(&installed)?, retained))?)
}

fn record_placement(
    roots: &WriterRoots,
    job: &File,
    dest: &Location<'_>,
    request: &Placement,
) -> io::Result<()> {
    publish_record(job, "placed", &stamps(roots, job, dest, request)?)
}

/// Read-only reconciliation after an RPC timeout or controller restart.
pub(super) fn receipt(roots: &WriterRoots, request: &Placement) -> io::Result<Option<Receipt>> {
    let dest = locate(&roots.libraries, &request.destination)?;
    let job = match child(&dest.root, RECOVERY.as_ref())
        .and_then(|r| child(&r, request.id.to_string().as_ref()))
    {
        Ok(job) => job,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Err(Error::new(
                io::ErrorKind::NotConnected,
                "No placement journal",
            ));
        }
        Err(e) => return Err(e),
    };
    let Some(mut saved) = present(&job, "intent.json".as_ref())? else {
        return match flock(&job, FlockOperation::NonBlockingLockShared) {
            Err(Errno::AGAIN) => Ok(None),
            Ok(()) => Err(Error::new(
                io::ErrorKind::NotConnected,
                "No placement intent",
            )),
            Err(e) => Err(e.into()),
        };
    };
    let mut bytes = Vec::new();
    (&mut saved).take(32_769).read_to_end(&mut bytes)?;
    if bytes != serde_json::to_vec(request)? {
        return Err(Error::other("placement receipt belongs to another request"));
    }
    let Some(marker) = present(&job, "placed".as_ref())? else {
        // An exclusive lock identifies an active copy. The startup pass resolves an interruption.
        return match flock(&job, FlockOperation::NonBlockingLockShared) {
            Err(Errno::AGAIN) => Ok(None),
            Ok(()) => Err(Error::new(
                io::ErrorKind::InvalidData,
                "The previous placement stopped. Review the retained files and retry.",
            )),
            Err(e) => Err(e.into()),
        };
    };
    let mut recorded = Vec::new();
    marker.take(1024).read_to_end(&mut recorded)?;
    if recorded != stamps(roots, &job, &dest, request)? {
        return Err(Error::other("installed file or recovery copy has changed"));
    }
    Ok(Some(Receipt {
        id: request.id,
        path: request.destination.clone(),
        output: request.output.clone(),
    }))
}

/// The worker is the sole owner of its journal and never unlinks an existing library entry.
/// Publishing a name and restoring a displaced file both require an empty destination.
pub fn place(roots: &WriterRoots, request: &Placement) -> io::Result<Receipt> {
    if (request.mode == Destination::Replace
        && request.original.parent() != request.destination.parent())
        || (request.mode != Destination::Replace
            && (request.expected.is_none() || request.original == request.destination))
        || roots.staging.iter().any(|s| {
            roots
                .libraries
                .iter()
                .any(|l| s.starts_with(l) || l.starts_with(s))
        })
    {
        return Err(Error::other("invalid staging and library destinations"));
    }
    let original = locate(&roots.libraries, &request.original)?;
    let dest = locate(&roots.libraries, &request.destination)?;
    let same_dir = same_file(&original.parent, &dest.parent)?;
    let same_name = same_dir && original.name == dest.name;
    if (request.mode == Destination::Replace && !same_dir)
        || (request.mode != Destination::Replace && same_name)
    {
        return Err(Error::other("library directory changed"));
    }
    let journal = directory(&dest.root, RECOVERY.as_ref())?;
    let job = directory(&journal, request.id.to_string().as_ref())?;
    flock(&job, FlockOperation::NonBlockingLockExclusive)?;
    let backup = if request.mode == Destination::MoveToFolder {
        backup_dir(roots, request, true)?
    } else {
        job.try_clone()?
    };
    let body = serde_json::to_vec(request)?;
    if let Some(mut file) = present(&job, "intent.json".as_ref())? {
        let mut saved = Vec::new();
        (&mut file).take(32_769).read_to_end(&mut saved)?;
        if saved != body {
            return Err(Error::other(
                "the placement ID already names another request",
            ));
        }
    } else {
        publish_record(&job, "intent.json", &body)?;
    }
    let receipt = Receipt {
        id: request.id,
        path: request.destination.clone(),
        output: request.output.clone(),
    };
    let finished = present(&job, "placed".as_ref())?.is_some();
    let ready = ensure_staged(&job, roots, &request.staged, &request.output)?;
    if let Some(current) = present(&dest.parent, dest.name)? {
        if same_file(&current, &ready)? {
            if finished {
                return self::receipt(roots, request)?
                    .ok_or_else(|| Error::other("missing placement receipt"));
            }
            record_placement(roots, &job, &dest, request)?;
            return Ok(receipt);
        }
        if finished || !same_name {
            if !finished && present(&backup, "original".as_ref())?.is_some() {
                restore(&backup, &original)?;
            }
            return Err(Error::other("a different file owns the destination"));
        }
    } else if finished {
        return Err(Error::other(
            "the previously placed file has moved; review the library",
        ));
    }
    if request.mode == Destination::CopyToFolder {
        let source = regular(&original.parent, original.name)?;
        if Some(Content::read(&source)?) != request.expected {
            return Err(Error::other("folder copy source changed"));
        }
        preserve_access(&source, &ready)?;
    } else if let Some(expected) = &request.expected {
        if present(&backup, "original".as_ref())?.is_none() {
            let old = regular(&original.parent, original.name)?;
            if Content::read(&old)? != *expected {
                return Err(Error::other(
                    "library original differs from the approved file",
                ));
            }
            preserve_access(&old, &ready)?;
            // Refuse unsupported no-replace operations before modifying other directory entries.
            renameat_with(
                &original.parent,
                original.name,
                &backup,
                "original",
                RenameFlags::NOREPLACE,
            )?;
            backup.sync_all()?;
            original.parent.sync_all()?;
            let displaced = regular(&backup, "original".as_ref())?;
            if !same_file(&old, &displaced)? {
                restore(&backup, &original)?;
                return Err(Error::other("library original changed during placement"));
            }
        }
        let displaced = regular(&backup, "original".as_ref())?;
        if !Content::read(&displaced).is_ok_and(|content| content == *expected) {
            restore(&backup, &original)?;
            return Err(Error::other(
                "displaced original differs from the approved file",
            ));
        }
    } else {
        if present(&original.parent, original.name)?.is_some()
            || present(&backup, "original".as_ref())?.is_some()
        {
            return Err(Error::other("recovery requires an empty library slot"));
        }
        rustix::fs::fchmod(&ready, Mode::from_raw_mode(0o660))?;
        ready.sync_all()?;
    }
    // For a renamed edition, recheck the old name as well. Retain the original on any conflict.
    if request.mode != Destination::CopyToFolder
        && !same_name
        && present(&original.parent, original.name)?.is_some()
    {
        return Err(Error::other(
            "library original was replaced; retained the recovery file",
        ));
    }
    if let Err(e) = linkat(&job, "ready", &dest.parent, dest.name, AtFlags::empty()) {
        if request.expected.is_some() && request.mode != Destination::CopyToFolder {
            restore(&backup, &original)?;
        }
        return Err(e.into());
    }
    dest.parent.sync_all()?;
    record_placement(roots, &job, &dest, request)?;
    Ok(receipt)
}

pub(super) fn recover(roots: &WriterRoots) -> io::Result<()> {
    for library in &roots.libraries {
        let root: File = open(library, DIR, Mode::empty())?.into();
        let journal = match child(&root, RECOVERY.as_ref()) {
            Ok(j) => j,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        use std::os::fd::AsRawFd;
        for entry in std::fs::read_dir(format!("/proc/self/fd/{}", journal.as_raw_fd()))? {
            let name = entry?.file_name();
            let Some(id) = name.to_str().and_then(|s| uuid::Uuid::parse_str(s).ok()) else {
                continue;
            };
            let result = (|| -> io::Result<()> {
                let job = child(&journal, &name)?;
                if present(&job, "placed".as_ref())?.is_some() {
                    return Ok(());
                }
                let Some(intent) = present(&job, "intent.json".as_ref())? else {
                    return Ok(());
                };
                let request: Placement = serde_json::from_reader(intent.take(32_769))?;
                let dest = locate(&roots.libraries, &request.destination)?;
                if request.id != id || !same_file(&root, &dest.root)? {
                    return Err(Error::other("placement journal does not match its root"));
                }
                let published = match (
                    present(&job, "ready".as_ref())?,
                    present(&dest.parent, dest.name)?,
                ) {
                    (Some(ready), Some(current)) => same_file(&ready, &current)?,
                    _ => false,
                };
                let displaced = if request.mode == Destination::CopyToFolder {
                    false
                } else {
                    match backup_dir(roots, &request, false) {
                        Ok(backup) => present(&backup, "original".as_ref())?.is_some(),
                        Err(e) if e.kind() == io::ErrorKind::NotFound => false,
                        Err(e) => return Err(e),
                    }
                };
                if published || displaced {
                    place(roots, &request)?;
                }
                Ok(())
            })();
            if let Err(e) = result {
                tracing::warn!(placement = %id, error = %e, "placement requires review");
            }
        }
    }
    Ok(())
}
