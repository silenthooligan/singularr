use super::{Content, Destination, Placement, Receipt, WriterRoots};
use rustix::fs::{
    AtFlags, FlockOperation, Mode, OFlags, RenameFlags, flock, linkat, mkdirat, open, openat,
    renameat, renameat_with, unlinkat,
};
use rustix::io::Errno;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Error, Read, Seek, Write};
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

fn clone_or_copy(mut source: &File, mut output: &File) -> io::Result<()> {
    match rustix::fs::ioctl_ficlone(output, source) {
        Ok(()) => Ok(()),
        Err(Errno::OPNOTSUPP | Errno::XDEV | Errno::NOTTY | Errno::INVAL | Errno::NOSYS) => {
            source.rewind()?;
            io::copy(&mut source, &mut output)?;
            Ok(())
        }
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
pub fn stage_input(
    root: &Path,
    path: &Path,
    source: &Path,
    expected: &Content,
) -> io::Result<File> {
    let dest = locate(&[root.to_path_buf()], path)?;
    flock(&dest.parent, FlockOperation::LockExclusive)?;
    if let Some(file) = present(&dest.parent, dest.name)? {
        return if Content::read(&file)? == *expected {
            Ok(file)
        } else {
            Err(Error::other(
                "processing input differs from the approved source",
            ))
        };
    }
    let temp = ".singularr-input.partial";
    remove_partial(&dest.parent, temp)?;
    let result = (|| -> io::Result<File> {
        let input: File = open(source, READ, Mode::empty())?.into();
        if !input.metadata()?.is_file() {
            return Err(Error::other("processing source must be a regular file"));
        }
        let output = create(&dest.parent, temp)?;
        clone_or_copy(&input, &output)?;
        rustix::fs::fchmod(&output, Mode::from_raw_mode(0o440))?;
        output.sync_all()?;
        let verified = regular(&dest.parent, temp.as_ref())?;
        if Content::read(&verified)? != *expected {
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
        dest.parent.sync_all()?;
        Ok(verified)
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
    let staged = (|| {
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
    })();
    if staged.is_err() {
        remove_partial(job, "output.tmp")?;
        job.sync_all()?;
    }
    staged
}

// A download can share the old inode through a hard link or an already-open writable handle.
// Keep an independent verified snapshot on the source volume before displacement.
fn snapshot_original(backup: &File, source: &File, expected: &Content) -> io::Result<()> {
    if let Some(snapshot) = present(backup, "original.snapshot".as_ref())? {
        return if Content::read(&snapshot)? == *expected {
            Ok(())
        } else {
            Err(Error::other("retained original snapshot changed"))
        };
    }
    remove_partial(backup, "original.tmp")?;
    let result = (|| -> io::Result<()> {
        let copy = create(backup, "original.tmp")?;
        clone_or_copy(source, &copy)?;
        let checked = regular(backup, "original.tmp".as_ref())?;
        if Content::read(&checked)? != *expected {
            return Err(Error::other(
                "original changed while making its recovery copy",
            ));
        }
        let metadata = source.metadata()?;
        copy.set_times(
            std::fs::FileTimes::new()
                .set_accessed(metadata.accessed()?)
                .set_modified(metadata.modified()?),
        )?;
        preserve_access(source, &copy)?;
        renameat_with(
            backup,
            "original.tmp",
            backup,
            "original.snapshot",
            RenameFlags::NOREPLACE,
        )?;
        backup.sync_all()
    })();
    if result.is_err() {
        remove_partial(backup, "original.tmp")?;
        backup.sync_all()?;
    }
    result
}

fn commit_snapshot(backup: &File, expected: &Content) -> io::Result<()> {
    let original = regular(backup, "original".as_ref())?;
    if Content::read(&original)? != *expected {
        return Err(Error::other(
            "retained original differs from the approved file",
        ));
    }
    // Pin the verified copy in the private journal before promoting it. A second name
    // survives a restart without occupying another file's worth of blocks.
    let witness = present(backup, "original.verified".as_ref())?;
    if let Some(pinned) = &witness {
        if same_file(&original, pinned)? {
            return backup.sync_all();
        }
        let pending = regular(backup, "original.snapshot".as_ref())?;
        if !same_file(&pending, pinned)? || Content::read(&pending)? != *expected {
            return Err(Error::other("the verified recovery copy changed"));
        }
    } else {
        // Older unfinished journals have no identity witness. Verify or build their copy first.
        snapshot_original(backup, &original, expected)?;
        let pending = regular(backup, "original.snapshot".as_ref())?;
        if same_file(&original, &pending)? || pending.metadata()?.nlink() != 1 {
            return Err(Error::other("the recovery copy is not independent"));
        }
        linkat(
            backup,
            "original.snapshot",
            backup,
            "original.verified",
            AtFlags::empty(),
        )?;
    }
    // Persist the witness even if a previous attempt stopped before this sync.
    backup.sync_all()?;
    renameat(backup, "original.snapshot", backup, "original")?;
    backup.sync_all()
}

fn begin_library_write(job: &File) -> io::Result<()> {
    match unlinkat(job, "preparing", AtFlags::empty()) {
        Ok(()) => job.sync_all(),
        Err(Errno::NOENT) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

fn lock_backup(job: &File, backup: &File) -> io::Result<()> {
    if !same_file(job, backup)? {
        flock(backup, FlockOperation::NonBlockingLockExclusive)?;
        if present(backup, "intent.json".as_ref())?.is_some() {
            return Err(Error::other(
                "source recovery directory belongs to another placement",
            ));
        }
    }
    Ok(())
}

// The job lock is held. Remove only unlinked journal copies whose intended bytes still exist
// at their selected source paths. A receipt, displacement or ambiguous publication keeps them.
fn reclaim_unpublished(
    roots: &WriterRoots,
    request: &Placement,
    job: &File,
    backup: &File,
    original: &Location<'_>,
    dest: &Location<'_>,
) -> io::Result<()> {
    if present(job, "placed".as_ref())?.is_some() || present(backup, "original".as_ref())?.is_some()
    {
        return Ok(());
    }
    let snapshot = present(backup, "original.snapshot".as_ref())?;
    let ready = present(job, "ready".as_ref())?;
    if snapshot.is_none() && ready.is_none() {
        return Ok(());
    }
    let preparing = present(job, "preparing".as_ref())?.is_some();
    // An older/rolled-back replacement can also be recognized by its approved original back
    // in place and its absent recovery entry. Copies and empty-slot installs have no such proof.
    if !preparing && (request.expected.is_none() || request.mode == Destination::CopyToFolder) {
        return Ok(());
    }
    let original_version = if snapshot.is_some() || !preparing {
        let Some(expected) = &request.expected else {
            return Ok(());
        };
        let Some(source) = present(&original.parent, original.name)? else {
            return Ok(());
        };
        let version = source.metadata()?;
        if Content::read(&source)? != *expected {
            return Ok(());
        }
        if let Some(file) = &snapshot
            && (file.metadata()?.nlink() != 1 || Content::read(file)? != *expected)
        {
            return Ok(());
        }
        Some(version)
    } else {
        None
    };
    let staged_version = if let Some(file) = &ready {
        if file.metadata()?.nlink() != 1 {
            return Ok(());
        }
        if let Some(current) = present(&dest.parent, dest.name)?
            && same_file(file, &current)?
        {
            return Ok(());
        }
        let staged = locate(&roots.staging, &request.staged)?;
        let source = regular(&staged.parent, staged.name)?;
        let version = source.metadata()?;
        if Content::read(&source)? != request.output || Content::read(file)? != request.output {
            return Ok(());
        }
        Some((staged, version))
    } else {
        None
    };
    // Hashing both copies can take minutes. Recheck their named sources before reclaiming.
    if let Some((staged, version)) = staged_version
        && !super::same_version(&version, &regular(&staged.parent, staged.name)?.metadata()?)?
    {
        return Ok(());
    }
    if let Some(version) = original_version
        && !super::same_version(
            &version,
            &regular(&original.parent, original.name)?.metadata()?,
        )?
    {
        return Ok(());
    }
    if snapshot.is_some() {
        remove_partial(backup, "original.snapshot")?;
        backup.sync_all()?;
    }
    if ready.is_some() {
        remove_partial(job, "ready")?;
        job.sync_all()?;
    }
    Ok(())
}

// A private receipt binds the verified data to the exact inodes at publication: device, inode,
// length and the sampled print. Times and modes are left out: a manager's file date setting, a
// permission setting or an ACL tool may change them, and the content stays what was placed.
fn identity(file: &File) -> io::Result<(u64, u64, u64, String)> {
    let m = file.metadata()?;
    Ok((m.dev(), m.ino(), m.len(), super::sampled_print(file)?))
}

// The receipt of a placement published before receipts left times out: inode and times.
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

/// The installed file and the retained original as a receipt records them.
fn stamps(
    roots: &WriterRoots,
    job: &File,
    dest: &Location<'_>,
    request: &Placement,
) -> io::Result<Vec<u8>> {
    let (installed, retained) = receipt_files(roots, job, dest, request)?;
    let retained = retained.as_ref().map(identity).transpose()?;
    Ok(serde_json::to_vec(&serde_json::json!({
        "v": 2,
        "installed": identity(&installed)?,
        "retained": retained,
    }))?)
}

fn receipt_files(
    roots: &WriterRoots,
    job: &File,
    dest: &Location<'_>,
    request: &Placement,
) -> io::Result<(File, Option<File>)> {
    let installed = regular(&dest.parent, dest.name)?;
    if !same_file(&installed, &regular(job, "ready".as_ref())?)? {
        return Err(Error::other("the installed file changed"));
    }
    let retained = if request.expected.is_some() && request.mode != Destination::CopyToFolder {
        Some(regular(
            &backup_dir(roots, request, false)?,
            "original".as_ref(),
        )?)
    } else {
        None
    };
    Ok((installed, retained))
}

/// A recorded receipt still holds: the installed file and the retained original are the ones it
/// recorded. A receipt of an earlier worker recorded inode and times.
fn receipt_holds(
    roots: &WriterRoots,
    job: &File,
    dest: &Location<'_>,
    request: &Placement,
    recorded: &[u8],
) -> io::Result<bool> {
    if serde_json::from_slice::<serde_json::Value>(recorded).is_ok_and(|v| v.get("v").is_some()) {
        return Ok(stamps(roots, job, dest, request)? == recorded);
    }
    let (installed, retained) = receipt_files(roots, job, dest, request)?;
    let retained = retained.as_ref().map(stamp).transpose()?;
    Ok(serde_json::to_vec(&(stamp(&installed)?, retained))? == recorded)
}

fn record_placement(
    roots: &WriterRoots,
    job: &File,
    backup: &File,
    dest: &Location<'_>,
    request: &Placement,
) -> io::Result<()> {
    // Recovery may have found the link after a crash before this directory was synced.
    dest.parent.sync_all()?;
    // Keep the actual displaced inode available for rollback until publication succeeds.
    if let Some(expected) = &request.expected
        && request.mode != Destination::CopyToFolder
    {
        commit_snapshot(backup, expected)?;
    }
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
    if present(&job, RELEASED.as_ref())?.is_some() {
        return Err(Error::new(
            io::ErrorKind::InvalidData,
            "The placement's retained files were released",
        ));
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
    if !receipt_holds(roots, &job, &dest, request, &recorded)? {
        return Err(Error::other("installed file or recovery copy has changed"));
    }
    Ok(Some(Receipt {
        id: request.id,
        path: request.destination.clone(),
        output: request.output.clone(),
    }))
}

/// The marker of a placement whose retained files were released.
const RELEASED: &str = "released";

/// Release what a finished placement retains: the verified copy of the displaced original and
/// the private link to the installed output. Only while the installed file and the retained copy
/// are the ones its receipt recorded: the replacement is still in the library. The intent and the
/// receipt record stay, with a marker. A release cut short is finished by the next one. Answers
/// the bytes of the original this call removed.
pub(super) fn release(roots: &WriterRoots, request: &Placement) -> io::Result<u64> {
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
    match flock(&job, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => {}
        Err(Errno::AGAIN) => {
            return Err(Error::new(
                io::ErrorKind::WouldBlock,
                "The placement is in progress",
            ));
        }
        Err(e) => return Err(e.into()),
    }
    let Some(mut saved) = present(&job, "intent.json".as_ref())? else {
        return Err(Error::new(
            io::ErrorKind::NotConnected,
            "No placement intent",
        ));
    };
    let mut bytes = Vec::new();
    (&mut saved).take(32_769).read_to_end(&mut bytes)?;
    if bytes != serde_json::to_vec(request)? {
        return Err(Error::other("placement release belongs to another request"));
    }
    if present(&job, RELEASED.as_ref())?.is_none() {
        let Some(marker) = present(&job, "placed".as_ref())? else {
            return Err(Error::new(
                io::ErrorKind::InvalidData,
                "The placement did not finish. Its retained files stay for review.",
            ));
        };
        let mut recorded = Vec::new();
        marker.take(1024).read_to_end(&mut recorded)?;
        if !receipt_holds(roots, &job, &dest, request, &recorded).unwrap_or(false) {
            return Err(Error::new(
                io::ErrorKind::InvalidData,
                "The library file changed since the placement. Its retained files stay for review.",
            ));
        }
        publish_record(&job, RELEASED, b"")?;
    }
    let mut freed = 0;
    if request.expected.is_some() && request.mode != Destination::CopyToFolder {
        let backup = match backup_dir(roots, request, false) {
            Ok(backup) => Some(backup),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        if let Some(backup) = backup {
            if let Some(original) = present(&backup, "original".as_ref())? {
                freed = original.metadata()?.len();
            }
            for name in [
                "original",
                "original.verified",
                "original.snapshot",
                "original.tmp",
            ] {
                remove_partial(&backup, name)?;
            }
            backup.sync_all()?;
        }
    }
    // A second name of the installed file: the library's own entry stays.
    remove_partial(&job, "ready")?;
    job.sync_all()?;
    Ok(freed)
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
    lock_backup(&job, &backup)?;
    let body = serde_json::to_vec(request)?;
    if let Some(mut file) = present(&job, "intent.json".as_ref())? {
        let mut saved = Vec::new();
        (&mut file).take(32_769).read_to_end(&mut saved)?;
        if saved != body {
            return Err(Error::other(
                "the placement ID already names another request",
            ));
        }
        if present(&job, RELEASED.as_ref())?.is_some() {
            return Err(Error::other("the placement's retained files were released"));
        }
    } else {
        if present(&job, "preparing".as_ref())?.is_none()
            && present(&job, "ready".as_ref())?.is_none()
            && present(&backup, "original".as_ref())?.is_none()
        {
            publish_record(&job, "preparing", b"")?;
        }
        publish_record(&job, "intent.json", &body)?;
    }
    let result = place_locked(roots, request, &job, &backup, &original, &dest, same_name);
    if result.is_err()
        && let Err(error) = reclaim_unpublished(roots, request, &job, &backup, &original, &dest)
    {
        tracing::warn!(placement = %request.id, %error, "placement copies retained for review");
    }
    result
}

fn place_locked(
    roots: &WriterRoots,
    request: &Placement,
    job: &File,
    backup: &File,
    original: &Location<'_>,
    dest: &Location<'_>,
    same_name: bool,
) -> io::Result<Receipt> {
    let receipt = Receipt {
        id: request.id,
        path: request.destination.clone(),
        output: request.output.clone(),
    };
    let finished = present(job, "placed".as_ref())?.is_some();
    let ready = ensure_staged(job, roots, &request.staged, &request.output)?;
    if let Some(current) = present(&dest.parent, dest.name)? {
        if same_file(&current, &ready)? {
            if finished {
                return self::receipt(roots, request)?
                    .ok_or_else(|| Error::other("missing placement receipt"));
            }
            record_placement(roots, job, backup, dest, request)?;
            return Ok(receipt);
        }
        if finished || !same_name {
            if !finished && present(backup, "original".as_ref())?.is_some() {
                restore(backup, original)?;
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
        if present(backup, "original".as_ref())?.is_none() {
            let old = regular(&original.parent, original.name)?;
            if Content::read(&old)? != *expected {
                return Err(Error::other(
                    "library original differs from the approved file",
                ));
            }
            preserve_access(&old, &ready)?;
            snapshot_original(backup, &old, expected)?;
            begin_library_write(job)?;
            // Refuse unsupported no-replace operations before modifying other directory entries.
            renameat_with(
                &original.parent,
                original.name,
                backup,
                "original",
                RenameFlags::NOREPLACE,
            )?;
            backup.sync_all()?;
            original.parent.sync_all()?;
            let displaced = regular(backup, "original".as_ref())?;
            if !same_file(&old, &displaced)? {
                restore(backup, original)?;
                return Err(Error::other("library original changed during placement"));
            }
        }
        let displaced = regular(backup, "original".as_ref())?;
        if !Content::read(&displaced).is_ok_and(|content| content == *expected) {
            restore(backup, original)?;
            return Err(Error::other(
                "displaced original differs from the approved file",
            ));
        }
    } else {
        if present(&original.parent, original.name)?.is_some()
            || present(backup, "original".as_ref())?.is_some()
        {
            return Err(Error::other("recovery requires an empty library slot"));
        }
        // Empty-slot recovery has no original from which to inherit access. The configured
        // worker group is also the selected library's reader group.
        rustix::fs::fchown(&ready, None, Some(rustix::process::getegid()))?;
        rustix::fs::fchmod(&ready, Mode::from_raw_mode(0o640))?;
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
    begin_library_write(job)?;
    if let Err(e) = linkat(job, "ready", &dest.parent, dest.name, AtFlags::empty()) {
        if request.expected.is_some() && request.mode != Destination::CopyToFolder {
            restore(backup, original)?;
        }
        return Err(e.into());
    }
    record_placement(roots, job, backup, dest, request)?;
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
                flock(&job, FlockOperation::NonBlockingLockExclusive)?;
                if present(&job, "placed".as_ref())?.is_some() {
                    return Ok(());
                }
                let Some(intent) = present(&job, "intent.json".as_ref())? else {
                    return Ok(());
                };
                // An abandoned private temporary can also outlive its selected title folder.
                if present(&job, "output.tmp".as_ref())?.is_some() {
                    remove_partial(&job, "output.tmp")?;
                    job.sync_all()?;
                }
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
                let backup = if request.mode == Destination::MoveToFolder {
                    backup_dir(roots, &request, false)?
                } else {
                    job.try_clone()?
                };
                lock_backup(&job, &backup)?;
                if present(&backup, "original.tmp".as_ref())?.is_some() {
                    remove_partial(&backup, "original.tmp")?;
                    backup.sync_all()?;
                }
                let displaced = present(&backup, "original".as_ref())?.is_some();
                if published || displaced {
                    drop(backup);
                    drop(job);
                    place(roots, &request)?;
                } else {
                    let original = locate(&roots.libraries, &request.original)?;
                    reclaim_unpublished(roots, &request, &job, &backup, &original, &dest)?;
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
