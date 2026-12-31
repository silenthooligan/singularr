use super::links::{self, held, media};
use super::{Content, Destination, Method, Methods, Placement, Receipt, Standing, WriterRoots};
use rustix::fs::{
    AtFlags, FlockOperation, Mode, OFlags, RenameFlags, flock, linkat, mkdirat, open, openat,
    renameat, renameat_with, unlinkat,
};
use rustix::io::Errno;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Error, Read, Seek, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path};

pub(super) const RECOVERY: &str = ".singularr-recovery";
const DIR: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
const READ: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK)
    .union(OFlags::CLOEXEC);

pub(super) fn child(parent: &File, name: &OsStr) -> io::Result<File> {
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

pub(super) fn regular(parent: &File, name: &OsStr) -> io::Result<File> {
    let file: File = openat(parent, name, READ, Mode::empty())?.into();
    if !file.metadata()?.is_file() {
        return Err(Error::new(
            io::ErrorKind::InvalidData,
            "a regular file is required",
        ));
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

pub(super) fn remove_partial(parent: &File, name: &str) -> io::Result<()> {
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

/// The journal's output as a file of its own: a clone where the filesystem can, a copy otherwise.
pub(super) fn create_copy(job: &File, input: &File) -> io::Result<()> {
    let candidate = create(job, "output.tmp")?;
    clone_or_copy(input, &candidate)?;
    candidate.sync_all()
}

/// Whether the folder has an entry of this name, whatever it is.
pub(super) fn there(dir: &File, name: &OsStr) -> io::Result<bool> {
    match rustix::fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(_) => Ok(true),
        Err(Errno::NOENT) => Ok(false),
        Err(e) => Err(e.into()),
    }
}

pub(super) fn replace_record(dir: &File, name: &str, data: &[u8]) -> io::Result<()> {
    remove_partial(dir, name)?;
    publish_record(dir, name, data)
}

pub(super) fn publish_record(dir: &File, name: &str, data: &[u8]) -> io::Result<()> {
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

fn configured_root<'a>(roots: &'a [std::path::PathBuf], path: &Path) -> io::Result<&'a Path> {
    roots
        .iter()
        .filter(|root| root.is_absolute() && path.starts_with(root))
        .max_by_key(|root| root.components().count())
        .map(|root| root.as_path())
        .ok_or_else(|| Error::other("directory is outside the configured roots"))
}

/// The root a path lies under, the longest of them, and the path's folders below it: plain names
/// only, the journal's name never among them.
pub(super) fn chosen<'a>(
    roots: &[std::path::PathBuf],
    path: &'a Path,
) -> io::Result<(File, Vec<&'a OsStr>)> {
    let root = configured_root(roots, path)?;
    let mut names = Vec::new();
    for component in path.strip_prefix(root).map_err(Error::other)?.components() {
        let Component::Normal(name) = component else {
            return Err(Error::other("invalid directory within a configured root"));
        };
        if name == RECOVERY {
            return Err(Error::other("the recovery directory is reserved"));
        }
        names.push(name);
    }
    Ok((open(root, DIR, Mode::empty())?.into(), names))
}

pub(super) fn open_directory(
    roots: &[std::path::PathBuf],
    path: &Path,
) -> io::Result<(File, File)> {
    let (root, names) = chosen(roots, path)?;
    let mut dir = root.try_clone()?;
    for name in names {
        dir = child(&dir, name)?;
    }
    Ok((root, dir))
}

/// The open folder of a file below one of the roots, and its name there.
pub(super) fn walk_to(roots: &[std::path::PathBuf], path: &Path) -> io::Result<(File, OsString)> {
    let at = locate(roots, path)?;
    Ok((at.parent, at.name.to_os_string()))
}

/// A folder opened from its root as far as it exists: the root, the deepest folder that exists
/// and the names below it that do not, outermost first.
pub(super) fn nearest<'a>(
    roots: &[std::path::PathBuf],
    path: &'a Path,
) -> io::Result<(File, File, Vec<&'a OsStr>)> {
    let (root, names) = chosen(roots, path)?;
    let mut dir = root.try_clone()?;
    let mut missing = Vec::new();
    for name in names {
        if missing.is_empty() {
            match child(&dir, name) {
                Ok(next) => {
                    dir = next;
                    continue;
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        missing.push(name);
    }
    Ok((root, dir, missing))
}

/// The answer for a placement whose destination lies under none of the worker's library roots.
pub(super) const OUTSIDE: &str =
    "Library folder unavailable: the destination is under none of the worker's library roots";

/// The journal of a placement on its destination's library root, opened without its
/// destination's folders: a placement whose folders are still missing has one only once its
/// intent is recorded.
fn job_of(roots: &WriterRoots, request: &Placement) -> io::Result<File> {
    let folder = request
        .destination
        .parent()
        .ok_or_else(|| Error::other("a parent directory is required"))?;
    // A destination under none of the worker's library roots is none it serves, now or later:
    // a definite answer.
    if !roots
        .libraries
        .iter()
        .any(|root| root.is_absolute() && folder.starts_with(root))
    {
        return Err(Error::new(io::ErrorKind::InvalidData, OUTSIDE));
    }
    let (root, _) = chosen(&roots.libraries, folder)?;
    match child(&root, RECOVERY.as_ref()).and_then(|r| child(&r, request.id.to_string().as_ref())) {
        Ok(job) => Ok(job),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Err(Error::new(
            io::ErrorKind::NotConnected,
            "No placement journal",
        )),
        Err(e) => Err(e),
    }
}

/// Record a placement's intent once: a job that has one takes only the same request again.
fn journal_intent(job: &File, backup: &File, request: &Placement) -> io::Result<()> {
    let body = serde_json::to_vec(request)?;
    if let Some(mut file) = present(job, "intent.json".as_ref())? {
        let mut saved = Vec::new();
        (&mut file).take(32_769).read_to_end(&mut saved)?;
        if saved != body {
            return Err(Error::other(
                "the placement ID already names another request",
            ));
        }
        if present(job, RELEASED.as_ref())?.is_some() {
            return Err(Error::other("the placement's retained files were released"));
        }
    } else {
        if present(job, "preparing".as_ref())?.is_none()
            && !there(job, "ready".as_ref())?
            && !there(backup, "original".as_ref())?
        {
            publish_record(job, "preparing", b"")?;
        }
        publish_record(job, "intent.json", &body)?;
    }
    Ok(())
}

/// The record of the folders an import's placement makes, written before the first is made.
const MADE: &str = "folders.json";

/// A placement's journal on its library root, locked exclusive without waiting: one request of an
/// intent at a time. Another request of it meanwhile is told the placement is in progress
/// (`WouldBlock`), and a status read answers Pending.
fn lock_job(root: &File, request: &Placement) -> io::Result<File> {
    lock_named(root, request.id)
}

/// The journal folder of a request of this id, made where it is missing and locked as above.
pub(super) fn lock_named(root: &File, id: uuid::Uuid) -> io::Result<File> {
    #[cfg(test)]
    LOCKS.with(|n| n.set(n.get() + 1));
    let journal = directory(root, RECOVERY.as_ref())?;
    let job = directory(&journal, id.to_string().as_ref())?;
    flock(&job, FlockOperation::NonBlockingLockExclusive)?;
    Ok(job)
}

/// Make the missing folders above an empty slot, as many as the placement may make. The job's
/// lock comes first and stays with the placement to its record: a status read or a resend while
/// the folders are made waits for it. The intent is journaled and the folders' names recorded
/// before the first is made, each as open as its parent (and with the setgid bit that one passes
/// on) and of the worker's group. A folder another hand made meanwhile is left as it is. The worker never removes
/// a folder. Answers the root and the locked job once it made a folder, nothing when none was
/// missing.
fn make_folders(roots: &WriterRoots, request: &Placement) -> io::Result<Option<(File, File)>> {
    let folder = request
        .destination
        .parent()
        .ok_or_else(|| Error::other("a parent directory is required"))?;
    let (root, dir, missing) = nearest(&roots.libraries, folder)?;
    if missing.is_empty() {
        return Ok(None);
    }
    check_mount(roots, folder, &root, &dir)?;
    if missing.len() > usize::from(request.folders) {
        return Err(Error::new(
            io::ErrorKind::NotFound,
            "Library folder unavailable",
        ));
    }
    let job = lock_job(&root, request)?;
    check_journal_mount(&job, &dir)?;
    journal_intent(&job, &job, request)?;
    if present(&job, MADE.as_ref())?.is_none() {
        let names: Vec<String> = missing
            .iter()
            .map(|n| n.to_string_lossy().into_owned())
            .collect();
        publish_record(&job, MADE, &serde_json::to_vec(&names)?)?;
    }
    make_all(roots, folder, &root, dir, missing)?;
    Ok(Some((root, job)))
}

/// What a new name in `folder` is opened to beside the worker and the readers of its group: the
/// others who may look into the folder, and its group's right to write there, where that group is
/// the worker's. Never more than the folder itself allows.
fn openness(folder: &File) -> io::Result<u32> {
    let m = folder.metadata()?;
    let group = if m.gid() == rustix::process::getegid().as_raw() {
        0o020
    } else {
        0
    };
    Ok(m.mode() & (group | 0o005))
}

/// A new file in `folder` gets the worker's group and the folder's openness: a media server that
/// reads the rest of the library reads it too.
pub(super) fn open_as(folder: &File, file: &File) -> io::Result<()> {
    let mode = 0o640 | (openness(folder)? & 0o024);
    rustix::fs::fchown(file, None, Some(rustix::process::getegid()))?;
    rustix::fs::fchmod(file, Mode::from_raw_mode(mode))?;
    file.sync_all()
}

/// Make the named folders, one inside the other below `dir`, each as open as the one it is in
/// and of the worker's group. Answers the innermost.
pub(super) fn make_all(
    roots: &WriterRoots,
    folder: &Path,
    root: &File,
    mut dir: File,
    missing: Vec<&OsStr>,
) -> io::Result<File> {
    for name in missing {
        let made = match mkdirat(&dir, name, Mode::from_raw_mode(0o750)) {
            Ok(()) => true,
            Err(Errno::EXIST) => false,
            Err(e) => return Err(e.into()),
        };
        let next = child(&dir, name)?;
        check_mount(roots, folder, root, &next)?;
        if made {
            // A parent kept with setgid passes the bit on, as a folder made by hand keeps it.
            let inherited = next.metadata()?.mode() & 0o2000;
            rustix::fs::fchown(&next, None, Some(rustix::process::getegid()))?;
            let mode = 0o750 | openness(&dir)? | inherited;
            rustix::fs::fchmod(&next, Mode::from_raw_mode(mode))?;
            next.sync_all()?;
            dir.sync_all()?;
        }
        dir = next;
    }
    Ok(dir)
}

/// What a test does where a placement's folders are made and `make_folders` has returned, its job
/// still locked: another request of the same intent meanwhile.
#[cfg(test)]
pub(super) type Look = Box<dyn FnOnce(&WriterRoots, &Placement)>;

#[cfg(test)]
thread_local! {
    static AFTER_FOLDERS: std::cell::RefCell<Option<Look>> = const { std::cell::RefCell::new(None) };
}

/// Run `look` once, on this thread, where the next placement has made its folders.
#[cfg(test)]
pub(super) fn look_after_folders(look: Look) {
    AFTER_FOLDERS.with(|slot| *slot.borrow_mut() = Some(look));
}

#[cfg(test)]
fn after_folders(roots: &WriterRoots, request: &Placement) {
    if let Some(look) = AFTER_FOLDERS.with(|slot| slot.borrow_mut().take()) {
        look(roots, request);
    }
}

#[cfg(test)]
thread_local! {
    static LOCKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many job locks this thread took since the last call.
#[cfg(test)]
pub(super) fn locks_taken() -> usize {
    LOCKS.with(|n| n.replace(0))
}

#[cfg(test)]
thread_local! {
    static BEFORE_LINK: std::cell::RefCell<Option<Look>> = const { std::cell::RefCell::new(None) };
    static FAIL_DROP: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Run `look` once, on this thread, where the next placement has checked its slot and links its
/// file into it.
#[cfg(test)]
pub(super) fn look_before_link(look: Look) {
    BEFORE_LINK.with(|slot| *slot.borrow_mut() = Some(look));
}

#[cfg(test)]
fn before_link(roots: &WriterRoots, request: &Placement) {
    if let Some(look) = BEFORE_LINK.with(|slot| slot.borrow_mut().take()) {
        look(roots, request);
    }
}

/// The next removal of a second name on this thread fails, once.
#[cfg(test)]
pub(super) fn fail_next_drop() {
    FAIL_DROP.with(|fail| fail.set(true));
}

/// The placements whose status cannot be read, for a reason that may pass: an I/O error.
#[cfg(test)]
pub(super) static UNREADABLE: std::sync::Mutex<Vec<uuid::Uuid>> = std::sync::Mutex::new(Vec::new());

/// Compare open folders. A bind mount can have its parent's device number
/// but the journal's copy cannot be linked across the mount boundary.
fn mount_id(dir: &File) -> Option<u64> {
    use rustix::fs::{StatxFlags, statx};
    let id = StatxFlags::MNT_ID;
    let info = statx(dir, "", AtFlags::EMPTY_PATH, id).ok()?;
    (info.stx_mask & id.bits() != 0).then_some(info.stx_mnt_id)
}

pub(super) fn different_mount(root: (u64, Option<u64>), folder: (u64, Option<u64>)) -> bool {
    root.0 != folder.0 || matches!((root.1, folder.1), (Some(a), Some(b)) if a != b)
}

#[test]
fn a_bind_mount_can_share_its_library_device() {
    assert!(different_mount((4, Some(1)), (4, Some(2))));
    assert!(!different_mount((4, Some(1)), (4, Some(1))));
    assert!(!different_mount((4, None), (4, Some(1))));
    assert!(!different_mount((4, Some(1)), (4, None)));
    assert!(different_mount((4, None), (5, None)));
}

pub(super) fn mount_key(file: &File) -> io::Result<(u64, Option<u64>)> {
    let metadata = file.metadata()?;
    #[cfg(test)]
    if let Some(job) = DIFFERENT_JOB.with(std::cell::Cell::get) {
        // Same files and device, different mount IDs only for the held job in this test.
        let held = job == (metadata.dev(), metadata.ino());
        return Ok((metadata.dev(), Some(if held { 2 } else { 1 })));
    }
    Ok((metadata.dev(), mount_id(file)))
}

#[cfg(test)]
thread_local! {
    static DIFFERENT_JOB: std::cell::Cell<Option<(u64, u64)>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub(super) fn simulate_remount(job: Option<&Path>) {
    let identity = job.map(|path| {
        let metadata = std::fs::metadata(path).unwrap();
        (metadata.dev(), metadata.ino())
    });
    DIFFERENT_JOB.with(|slot| slot.set(identity));
}

/// Whether two open folders lie on different mounts: Linux renames nothing between them.
pub(super) fn mount_differs(a: &File, b: &File) -> io::Result<bool> {
    Ok(different_mount(mount_key(a)?, mount_key(b)?))
}

/// A job lock can predate the final path walk. Even the same root inode can be
/// reopened on a new mount. Check the two handles actually used for publication.
pub(super) fn check_journal_mount(job: &File, parent: &File) -> io::Result<()> {
    if different_mount(mount_key(job)?, mount_key(parent)?) {
        return Err(Error::new(
            io::ErrorKind::InvalidInput,
            super::JOURNAL_MISMATCH,
        ));
    }
    Ok(())
}

/// Check the handles in use now, even if a previous import check passed.
pub(super) fn check_mount(
    roots: &WriterRoots,
    folder: &Path,
    root: &File,
    dir: &File,
) -> io::Result<()> {
    let unavailable = || Error::new(io::ErrorKind::InvalidInput, "Library folder unavailable");
    let mount = |file: &File| mount_key(file).map_err(|_| unavailable());
    if different_mount(mount(root)?, mount(dir)?) {
        let library = configured_root(&roots.libraries, folder).map_err(|_| unavailable())?;
        tracing::warn!(
            ?library,
            ?folder,
            "The import folder is on a different mount than its library"
        );
        return Err(Error::new(
            io::ErrorKind::InvalidInput,
            super::MOUNT_MISMATCH,
        ));
    }
    Ok(())
}

/// Whether the worker may give a file one more name. Linux refuses it for a file of another
/// owner that the worker may not both read and write (`fs.protected_hardlinks`).
pub(super) fn may_link(parent: &File, name: &OsStr, file: &File) -> io::Result<bool> {
    use rustix::fs::{Access, accessat};
    let guarded = std::fs::read_to_string("/proc/sys/fs/protected_hardlinks")
        .map_or(true, |on| on.trim() != "0");
    Ok(!guarded
        || file.metadata()?.uid() == rustix::process::geteuid().as_raw()
        || accessat(
            parent,
            name,
            Access::READ_OK | Access::WRITE_OK,
            AtFlags::EACCESS,
        )
        .is_ok())
}

/// The import check, before an import's act: the source a regular file under a staging root,
/// the destination's nearest folder under a library root, on the root's mount, with no more
/// missing folders than the placement may make, its slot empty, the worker able to write there,
/// and room for `bytes`. A hard link needs no room: the source must be on the same mount, and one
/// the worker may link. A symbolic link needs none either. A move takes the source out of its
/// folder, and needs room only on another mount. A broken link in the slot is no file.
/// Each refusal in the words the import shows. It opens, reads and writes nothing else.
pub(super) fn check_import(
    roots: &WriterRoots,
    source: &Path,
    destination: &Path,
    bytes: u64,
    folders: u8,
    method: Method,
) -> io::Result<()> {
    let refused = |words: &str| Error::new(io::ErrorKind::InvalidInput, words.to_string());
    let staged = match locate(&roots.staging, source) {
        Ok(staged) => staged,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Err(refused("Download not readable"));
        }
        Err(_) => return Err(refused("Download folder not mapped")),
    };
    let input =
        regular(&staged.parent, staged.name).map_err(|_| refused("Download not readable"))?;
    let unavailable = || refused("Library folder unavailable");
    let name = destination
        .file_name()
        .filter(|n| *n != RECOVERY)
        .ok_or_else(unavailable)?;
    let folder = destination.parent().ok_or_else(unavailable)?;
    let (root, nearest, missing) = nearest(&roots.libraries, folder).map_err(|_| unavailable())?;
    if missing.len() > usize::from(folders.min(super::FOLDERS)) {
        return Err(unavailable());
    }
    check_mount(roots, folder, &root, &nearest)?;
    if missing.is_empty() {
        match rustix::fs::statat(&nearest, name, AtFlags::SYMLINK_NOFOLLOW) {
            Err(Errno::NOENT) => {}
            Ok(_) if links::is_broken(roots, &nearest, name).unwrap_or(false) => {}
            Ok(_) => return Err(refused("Name in use")),
            Err(_) => return Err(unavailable()),
        }
    }
    if !writable(&nearest) {
        return Err(refused("Library not writable"));
    }
    let near = || -> io::Result<bool> {
        Ok(!different_mount(
            mount_key(&staged.parent)?,
            mount_key(&nearest)?,
        ))
    };
    match method {
        Method::Copy => {}
        Method::Hardlink => {
            if !near()? {
                return Err(refused(super::LINK_MOUNT));
            }
            if !may_link(&staged.parent, staged.name, &input)? {
                return Err(refused(super::LINK_OWNER));
            }
            return Ok(());
        }
        Method::Symlink => {
            return if links::may_name(source) {
                Ok(())
            } else {
                Err(refused(super::SYMLINK_PATH))
            };
        }
        Method::Move => {
            if !writable(&staged.parent) {
                return Err(refused(super::MOVE_SOURCE));
            }
            if near()? && may_link(&staged.parent, staged.name, &input)? {
                return Ok(());
            }
        }
    }
    let space = rustix::fs::fstatvfs(&nearest).map_err(|_| unavailable())?;
    if space.f_bavail.saturating_mul(space.f_frsize) < bytes {
        return Err(refused("Not enough space"));
    }
    Ok(())
}

/// Whether the worker may add and remove names in the folder.
fn writable(folder: &File) -> bool {
    rustix::fs::accessat(
        folder,
        ".",
        rustix::fs::Access::WRITE_OK | rustix::fs::Access::EXEC_OK,
        AtFlags::EACCESS,
    )
    .is_ok()
}

/// Which methods bring a file from the folder `source` into the folder `library`. Both are looked
/// at only.
pub(super) fn methods(roots: &WriterRoots, source: &Path, library: &Path) -> io::Result<Methods> {
    let open = |list: &[std::path::PathBuf], path: &Path, words: &str| {
        open_directory(list, path)
            .map(|(_, dir)| dir)
            .map_err(|_| refused(words))
    };
    let from = open(&roots.staging, source, "Download folder not mapped")?;
    let to = open(&roots.libraries, library, "Library folder unavailable")?;
    Ok(Methods {
        writable: writable(&to),
        hardlink: !different_mount(mount_key(&from)?, mount_key(&to)?),
        movable: writable(&from),
    })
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
        .and_then(|loc| media(roots, &loc.parent, loc.name))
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
        // A library's file may be a link to its download. What it leads to is held to the
        // approved bytes below, like any other source.
        let input: File = match open(source, READ, Mode::empty()) {
            Err(Errno::LOOP) => open(&source.canonicalize()?, READ, Mode::empty())?.into(),
            other => other?.into(),
        };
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

pub(super) fn present(dir: &File, name: &OsStr) -> io::Result<Option<File>> {
    match regular(dir, name) {
        Ok(file) => Ok(Some(file)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

pub(super) fn same_file(a: &File, b: &File) -> io::Result<bool> {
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

/// The first words of a refusal about the placement's source: the download, or a processed file.
pub(super) const SOURCE_UNREADABLE: &str = "Source unreadable";

fn ensure_staged(job: &File, roots: &WriterRoots, request: &Placement) -> io::Result<File> {
    let output = &request.output;
    if let Some(file) = held(roots, job, "ready".as_ref())? {
        if &Content::read(&file)? != output {
            return Err(Error::other("retained output changed"));
        }
        return Ok(file);
    }
    remove_partial(job, "output.tmp")?;
    // The source's side in the worker's words: a refusal here is about the placement's source
    // (an import's download, a processed file), never the library.
    let unreadable = |e: Error| Error::new(e.kind(), format!("{SOURCE_UNREADABLE}: {e}"));
    let source = locate(&roots.staging, &request.staged).map_err(unreadable)?;
    let input = regular(&source.parent, source.name).map_err(unreadable)?;
    let staged = (|| {
        match request.arrives() {
            // The staged file is only read.
            Method::Copy => create_copy(job, &input)?,
            Method::Hardlink => link_staged(&source.parent, source.name, job)?,
            Method::Symlink => links::symlink_staged(job, &request.staged)?,
            Method::Move => links::take_staged(job, &source.parent, source.name, &input)?,
        }
        let checked = media(roots, job, "output.tmp".as_ref())?;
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

/// One more name of the staged file, in the journal. Its bytes, owner and mode stay untouched.
pub(super) fn link_staged(parent: &File, name: &OsStr, job: &File) -> io::Result<()> {
    linkat(parent, name, job, "output.tmp", AtFlags::empty()).map_err(|e| match e {
        Errno::XDEV | Errno::MLINK | Errno::OPNOTSUPP => refused(super::LINK_MOUNT),
        Errno::PERM | Errno::ACCESS => refused(super::LINK_OWNER),
        e => e.into(),
    })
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
    if present(job, "placed".as_ref())?.is_some() || there(backup, "original".as_ref())? {
        return Ok(());
    }
    // A symbolic link holds nothing: it goes unless the library already has it.
    if request.arrives() == Method::Symlink
        && there(job, "ready".as_ref())?
        && !published(roots, job, dest).unwrap_or(false)
    {
        remove_partial(job, "ready")?;
        job.sync_all()?;
    }
    let linked = links::shares_source(job, request)?;
    let snapshot = present(backup, "original.snapshot".as_ref())?;
    let ready = held(roots, job, "ready".as_ref())?;
    if snapshot.is_none() && ready.is_none() {
        return Ok(());
    }
    // A hard link's name in the journal goes while the download has its own: nothing goes with it.
    if linked && snapshot.is_none() {
        let staged = locate(&roots.staging, &request.staged)?;
        if let Some(file) = &ready
            && same_file(file, &regular(&staged.parent, staged.name)?)?
            && !published(roots, job, dest)?
        {
            remove_partial(job, "ready")?;
            job.sync_all()?;
        }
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
        let Some(source) = held(roots, &original.parent, original.name)? else {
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
        if !linked && file.metadata()?.nlink() != 1 {
            return Ok(());
        }
        if let Some(current) = held(roots, &dest.parent, dest.name)?
            && same_file(file, &current)?
        {
            return Ok(());
        }
        let staged = locate(&roots.staging, &request.staged)?;
        let source = regular(&staged.parent, staged.name)?;
        // A second name goes only while the download still has the first.
        if linked && !same_file(file, &source)? {
            return Ok(());
        }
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
            &media(roots, &original.parent, original.name)?.metadata()?,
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

/// Where a finished placement keeps its original. A replacement in one folder keeps it in its own
/// journal, also once that folder is gone.
fn kept_dir(roots: &WriterRoots, job: &File, request: &Placement) -> io::Result<File> {
    if request.original.parent() == request.destination.parent() {
        job.try_clone()
    } else {
        backup_dir(roots, request, false)
    }
}

/// Where an original returns to, its folders made again when another tool removed them.
fn place_of<'a>(roots: &WriterRoots, original: &'a Path) -> io::Result<Location<'a>> {
    match locate(&roots.libraries, original) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        other => return other,
    }
    let folder = original
        .parent()
        .ok_or_else(|| Error::other("a parent directory is required"))?;
    let (root, dir, missing) = nearest(&roots.libraries, folder)?;
    if missing.len() > usize::from(super::FOLDERS) {
        return Err(refused("Library folder unavailable"));
    }
    check_mount(roots, folder, &root, &dir)?;
    make_all(roots, folder, &root, dir, missing)?;
    locate(&roots.libraries, original)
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

/// The installed file and the retained original of a placement. The job's output is the installed
/// file's second name until the record; an install into an empty slot keeps none after it
/// (`drop_output`), and its record's identity alone binds the installed file.
fn receipt_files(
    roots: &WriterRoots,
    job: &File,
    dest: &Location<'_>,
    request: &Placement,
) -> io::Result<(File, Option<File>)> {
    let installed = media(roots, &dest.parent, dest.name)?;
    match held(roots, job, "ready".as_ref())? {
        Some(ready) if !same_file(&installed, &ready)? => {
            return Err(Error::new(
                io::ErrorKind::InvalidData,
                "the installed file changed",
            ));
        }
        Some(_) => {}
        None if request.expected.is_none() => {}
        None => {
            return Err(Error::new(
                io::ErrorKind::NotFound,
                "the placement's output is missing",
            ));
        }
    }
    let retained = if request.expected.is_some() && request.mode != Destination::CopyToFolder {
        Some(media(
            roots,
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
    // Keep the actual displaced inode available for rollback until publication succeeds. A link
    // is kept as it is.
    if let Some(expected) = &request.expected
        && request.mode != Destination::CopyToFolder
        && !links::is_link(backup, "original".as_ref())?
    {
        commit_snapshot(backup, expected)?;
    }
    publish_record(job, "placed", &stamps(roots, job, dest, request)?)?;
    take_moved(roots, job, request);
    drop_recorded_output(job, request);
    Ok(())
}

/// The end of a move, once its placement is recorded: the source leaves its folder, and a file
/// that was the download's own gets the library's access. The placement stands whatever this
/// does: a source that could not go is tried again at the worker's next start, and the receipt
/// says that it is still there.
fn take_moved(roots: &WriterRoots, job: &File, request: &Placement) {
    if request.arrives() != Method::Move {
        return;
    }
    let taken = (|| -> io::Result<()> {
        for marker in [UNDOING, UNDONE, RELEASED] {
            if there(job, marker.as_ref())? {
                return Ok(());
            }
        }
        if !links::take_source(roots, job, request)? {
            return Ok(());
        }
        let dest = locate(&roots.libraries, &request.destination)?;
        let installed = regular(&dest.parent, dest.name)?;
        match present(job, "original".as_ref()) {
            Ok(Some(original)) => preserve_access(&original, &installed),
            _ => open_as(&dest.parent, &installed),
        }
    })();
    if let Err(error) = taken {
        tracing::warn!(placement = %request.id, %error, "a moved file's source or access is not settled");
    }
}

/// [`drop_output`] once the placement is recorded: the placement stands whatever the removal
/// does. A second name a failed removal leaves is removed at the worker's next start
/// ([`recover`]).
fn drop_recorded_output(job: &File, request: &Placement) {
    if let Err(error) = drop_output(job, request) {
        tracing::warn!(placement = %request.id, %error, "a placed file's second name stays until the worker starts again");
    }
}

/// An install into an empty slot whose link failed: its copy has no other name and nothing reads
/// it (a Place sent again copies anew), so the journal keeps none of it. A copy with another name
/// stays. A hard link's name in the journal goes while the download still has its own. The link's
/// error is the answer whatever the removal does.
fn drop_unlinked(roots: &WriterRoots, job: &File, ready: &File, request: &Placement) {
    let unused = || -> io::Result<bool> {
        if request.arrives() == Method::Symlink {
            return Ok(true);
        }
        if !links::shares_source(job, request)? {
            return Ok(ready.metadata()?.nlink() == 1);
        }
        let staged = locate(&roots.staging, &request.staged)?;
        let dest = locate(&roots.libraries, &request.destination)?;
        Ok(same_file(ready, &regular(&staged.parent, staged.name)?)?
            && !published(roots, job, &dest)?)
    };
    let dropped = (|| -> io::Result<()> {
        if unused()? {
            remove_partial(job, "ready")?;
            job.sync_all()?;
        }
        Ok(())
    })();
    if let Err(error) = dropped {
        tracing::warn!(placement = %request.id, %error, "a copy not linked stays in the journal");
    }
}

/// An install into an empty slot keeps no second name of its file once its placement is recorded:
/// there is no original to restore, the record's identity binds the installed file, and a file
/// deleted from the library frees its space. A replacement keeps its output until its release.
fn drop_output(job: &File, request: &Placement) -> io::Result<()> {
    #[cfg(test)]
    if FAIL_DROP.with(|fail| fail.replace(false)) {
        return Err(Error::other("the second name could not be removed"));
    }
    if request.expected.is_none() && there(job, "ready".as_ref())? {
        remove_partial(job, "ready")?;
        job.sync_all()?;
    }
    Ok(())
}

/// The answer for a recorded placement whose installed file or retained original is no longer the
/// one recorded.
fn changed() -> Error {
    Error::new(
        io::ErrorKind::InvalidData,
        "installed file or recovery copy has changed",
    )
}

/// An error that says a recorded file is not as it was: gone, a link or no regular file, below a
/// name that is no folder, or another file. Any other error may pass, and the next read answers.
fn not_as_recorded(e: &Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::InvalidData
    ) || matches!(Errno::from_io_error(e), Some(Errno::LOOP | Errno::NOTDIR))
}

fn if_there<T>(found: io::Result<T>) -> io::Result<Option<T>> {
    match found {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        other => other.map(Some),
    }
}

/// Whether a placement that stopped left the library as it was: its original was not taken out, and
/// its own file has no name there.
fn untouched(roots: &WriterRoots, job: &File, request: &Placement) -> io::Result<bool> {
    let backup = if request.mode == Destination::MoveToFolder {
        if_there(backup_dir(roots, request, false))?
    } else {
        Some(job.try_clone()?)
    };
    if let Some(backup) = backup
        && there(&backup, "original".as_ref())?
    {
        return Ok(false);
    }
    // Without its folder no file stands there.
    let dest = if_there(locate(&roots.libraries, &request.destination))?;
    dest.map_or(Ok(true), |dest| Ok(!published(roots, job, &dest)?))
}

/// Read-only reconciliation after an RPC timeout or controller restart. The definite answers are
/// `NotConnected` (no intent, or one that stopped before the library changed: it may be sent again)
/// and `InvalidData` (another request's intent, its files released, a placement that stopped with
/// the library changed, a file no longer as recorded). Any other error is one that may pass.
pub(super) fn receipt(roots: &WriterRoots, request: &Placement) -> io::Result<Option<Receipt>> {
    #[cfg(test)]
    if UNREADABLE.lock().expect("unreadable").contains(&request.id) {
        return Err(Error::from_raw_os_error(
            rustix::io::Errno::IO.raw_os_error(),
        ));
    }
    // The journal first: a placement whose folders are still missing was never taken.
    let job = job_of(roots, request)?;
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
        return Err(Error::new(
            io::ErrorKind::InvalidData,
            "placement receipt belongs to another request",
        ));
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
            Ok(()) if untouched(roots, &job, request)? => Err(Error::new(
                io::ErrorKind::NotConnected,
                "The placement stopped before the library changed",
            )),
            Ok(()) => Err(Error::new(
                io::ErrorKind::InvalidData,
                "The previous placement stopped. Review the retained files and retry.",
            )),
            Err(e) => Err(e.into()),
        };
    };
    let mut recorded = Vec::new();
    marker.take(1024).read_to_end(&mut recorded)?;
    let holds = locate(&roots.libraries, &request.destination)
        .and_then(|dest| receipt_holds(roots, &job, &dest, request, &recorded));
    match holds {
        Ok(true) => Ok(Some(receipt_as_of(&job, request))),
        Ok(false) => Err(changed()),
        Err(e) if not_as_recorded(&e) => Err(changed()),
        Err(e) => Err(e),
    }
}

fn receipt_as_of(job: &File, request: &Placement) -> Receipt {
    Receipt {
        id: request.id,
        path: request.destination.clone(),
        output: request.output.clone(),
        left: request.arrives() == Method::Move
            && there(job, links::SOURCE.as_ref()).unwrap_or(true),
    }
}

/// The marker of a placement whose retained files were released.
pub(super) const RELEASED: &str = "released";

/// The markers of a replacement taken back ([`undo`]): begun, then done.
pub(super) const UNDOING: &str = "undoing";
pub(super) const UNDONE: &str = "undone";
/// The replacement's file on its way out of the library.
const REMOVED: &str = "removed";

/// A placement's journal locked for one request, its intent the one asked for.
fn held_job(roots: &WriterRoots, request: &Placement) -> io::Result<File> {
    let job = job_of(roots, request)?;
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
        return Err(Error::other("the placement journal names another request"));
    }
    Ok(job)
}

/// A definite no: asked again, the answer is the same.
pub(super) fn refused(why: &str) -> Error {
    Error::new(io::ErrorKind::InvalidData, why)
}

/// The placement finished, and the installed file and the retained copy are the ones its receipt
/// recorded: the replacement is still in the library.
fn still_placed(roots: &WriterRoots, job: &File, request: &Placement) -> io::Result<()> {
    let Some(marker) = present(job, "placed".as_ref())? else {
        return Err(refused(
            "The placement did not finish. Its retained files stay for review.",
        ));
    };
    let mut recorded = Vec::new();
    marker.take(1024).read_to_end(&mut recorded)?;
    let holds = locate(&roots.libraries, &request.destination)
        .and_then(|dest| receipt_holds(roots, job, &dest, request, &recorded));
    if holds.unwrap_or(false) {
        Ok(())
    } else {
        Err(refused(
            "The library file changed since the placement. Its retained files stay for review.",
        ))
    }
}

/// Release what a finished placement retains: the verified copy of the displaced original and
/// the private link to the installed output. Only while the library's file is the one its receipt
/// recorded or, with `standing`, while the title has that file: another tool may have re-encoded
/// it. Once a replacement was taken back, what goes is its own file, and the one that held the
/// title's place then, and only while the original or `standing` is in the library. The intent
/// and the receipt record stay, with a marker. A release cut short is finished by the next one.
/// Answers the bytes of the files this call removed.
pub(super) fn release(
    roots: &WriterRoots,
    request: &Placement,
    standing: Option<&Standing>,
) -> io::Result<u64> {
    let job = held_job(roots, request)?;
    let undone = present(&job, UNDONE.as_ref())?.is_some();
    if !undone && present(&job, UNDOING.as_ref())?.is_some() {
        return Err(Error::new(
            io::ErrorKind::WouldBlock,
            "The original is on its way back",
        ));
    }
    if present(&job, RELEASED.as_ref())?.is_none() {
        if let Some(standing) = standing {
            if present(&job, "placed".as_ref())?.is_none() {
                return Err(refused(UNFINISHED));
            }
            stands(roots, standing)?;
        } else if undone {
            let original = locate(&roots.libraries, &request.original)?;
            if !same_name_held(roots, &job, &original)? {
                return Err(refused(
                    "The library file changed since the original came back. The replaced file stays for review.",
                ));
            }
        } else {
            still_placed(roots, &job, request)?;
        }
        publish_record(&job, RELEASED, b"")?;
    }
    let mut freed = 0;
    if request.expected.is_some() && request.mode != Destination::CopyToFolder {
        let backup = match kept_dir(roots, &job, request) {
            Ok(backup) => Some(backup),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        if let Some(backup) = backup {
            let goes = if undone { "ready" } else { "original" };
            freed = links::bytes_of(&backup, goes.as_ref())?;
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
    if undone {
        freed += links::bytes_of(&job, REMOVED.as_ref())?;
        remove_partial(&job, REMOVED)?;
    }
    // A second name of the installed file: the library's own entry stays.
    remove_partial(&job, "ready")?;
    job.sync_all()?;
    Ok(freed)
}

const UNFINISHED: &str = "The placement did not finish. Its retained files stay for review.";

/// The library's file the app read just now: its folder, its name and its inode.
fn stands<'a>(roots: &WriterRoots, standing: &'a Standing) -> io::Result<(Location<'a>, u64)> {
    let gone = |e: Error| match e.kind() {
        io::ErrorKind::NotFound => refused(super::moves::FILE_CHANGED),
        _ => e,
    };
    let at = locate(&roots.libraries, &standing.path).map_err(gone)?;
    let inode =
        super::moves::as_reviewed(roots, &at.parent, at.name, standing.bytes, &standing.print)?;
    if standing.bytes == 0 {
        return Err(refused("The library's file is empty"));
    }
    Ok((at, inode))
}

/// Whether the library's entry is the retained original itself.
fn same_name_held(roots: &WriterRoots, job: &File, original: &Location<'_>) -> io::Result<bool> {
    match (
        held(roots, job, "original".as_ref())?,
        held(roots, &original.parent, original.name)?,
    ) {
        (Some(kept), Some(current)) => same_file(&kept, &current),
        _ => Ok(false),
    }
}

/// The library's file that makes way for an original, by its path and inode: the record of
/// [`UNDOING`]. Without one (an earlier worker wrote none) it is the replacement itself.
#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct MakesWay {
    file: Option<(std::path::PathBuf, u64)>,
}

impl MakesWay {
    fn read(roots: &WriterRoots, job: &File, request: &Placement) -> io::Result<MakesWay> {
        let mut bytes = Vec::new();
        if let Some(marker) = present(job, UNDOING.as_ref())? {
            marker.take(32_769).read_to_end(&mut bytes)?;
        }
        if !bytes.is_empty() {
            return Ok(serde_json::from_slice(&bytes)?);
        }
        let ready = media(roots, job, "ready".as_ref())?;
        Ok(MakesWay {
            file: Some((request.destination.clone(), ready.metadata()?.ino())),
        })
    }
}

/// Take a finished replacement back: the retained original returns to its name, and the file that
/// holds the title's place goes into the journal. That is the replacement as its receipt recorded
/// it or, with `standing`, the file the app read there just now, whatever another tool made of it.
/// Nothing is there: the original only returns. Begun, it is finished by the next call or by the
/// worker's next start. `begin` false only finishes one already begun, and answers `NotConnected`
/// without one.
pub(super) fn undo(
    roots: &WriterRoots,
    request: &Placement,
    standing: Option<&Standing>,
    begin: bool,
) -> io::Result<()> {
    if request.mode != Destination::Replace
        || request.original.parent() != request.destination.parent()
    {
        return Err(refused("Only a replacement can be taken back"));
    }
    let Some(expected) = &request.expected else {
        return Err(refused("Only a replacement can be taken back"));
    };
    let job = held_job(roots, request)?;
    if present(&job, UNDONE.as_ref())?.is_some() {
        return Ok(());
    }
    if present(&job, UNDOING.as_ref())?.is_some() {
        return finish_undo(roots, &job, request);
    }
    if !begin {
        return Err(Error::new(
            io::ErrorKind::NotConnected,
            "The original was not asked back",
        ));
    }
    if present(&job, RELEASED.as_ref())?.is_some() {
        return Err(refused("The original was removed"));
    }
    if present(&job, "placed".as_ref())?.is_none() {
        return Err(refused(UNFINISHED));
    }
    if Content::read(&media(roots, &job, "original".as_ref())?)? != *expected {
        return Err(refused("The original changed. Both files stay for review."));
    }
    let original = place_of(roots, &request.original)?;
    check_journal_mount(&job, &original.parent)?;
    let makes_way = match standing {
        Some(standing) => {
            let (at, inode) = stands(roots, standing)?;
            check_journal_mount(&job, &at.parent)?;
            Some((standing.path.clone(), inode))
        }
        None if there(&original.parent, file_name(&request.destination)?)? => {
            still_placed(roots, &job, request)?;
            let ready = media(roots, &job, "ready".as_ref())?;
            Some((request.destination.clone(), ready.metadata()?.ino()))
        }
        None => None,
    };
    if makes_way.as_ref().map(|(path, _)| path) != Some(&request.original)
        && there(&original.parent, original.name)?
    {
        return Err(refused(NAME_TAKEN));
    }
    let record = serde_json::to_vec(&MakesWay { file: makes_way })?;
    publish_record(&job, UNDOING, &record)?;
    finish_undo(roots, &job, request)
}

fn file_name(path: &Path) -> io::Result<&OsStr> {
    path.file_name()
        .ok_or_else(|| Error::other("a library or staging filename is required"))
}

const NAME_TAKEN: &str = "Another file has the original's name";

/// The moves of [`undo`], each one safe to repeat. The library is without the file between two
/// renames only. A name another file took in between, or a file that is not the one that makes way,
/// puts everything back.
fn undo_locked(
    roots: &WriterRoots,
    job: &File,
    original: &Location<'_>,
    makes_way: Option<(&Location<'_>, u64)>,
) -> io::Result<()> {
    if !same_name_held(roots, job, original)? {
        if let Some((at, _)) = makes_way
            && !there(job, REMOVED.as_ref())?
            && there(&at.parent, at.name)?
        {
            renameat_with(&at.parent, at.name, job, REMOVED, RenameFlags::NOREPLACE)?;
            job.sync_all()?;
            at.parent.sync_all()?;
        }
        let taken = held(roots, job, REMOVED.as_ref())?;
        let ours = match (&taken, makes_way) {
            (Some(file), Some((_, inode))) => file.metadata()?.ino() == inode,
            _ => true,
        };
        let linked = if ours {
            linkat(
                job,
                "original",
                &original.parent,
                original.name,
                AtFlags::empty(),
            )
            .map_err(|e| match e {
                Errno::EXIST => refused(NAME_TAKEN),
                e => e.into(),
            })
        } else {
            Err(refused(
                "The library file changed. Both files stay for review.",
            ))
        };
        if let Err(e) = linked {
            if let (Some(_), Some((at, _))) = (&taken, makes_way) {
                renameat_with(job, REMOVED, &at.parent, at.name, RenameFlags::NOREPLACE)?;
                at.parent.sync_all()?;
            }
            remove_partial(job, UNDOING)?;
            job.sync_all()?;
            return Err(e);
        }
        original.parent.sync_all()?;
    }
    // The replacement itself has a second name, `ready`, which stays. Any other file stays here.
    if let (Some(taken), Some(ready)) = (
        held(roots, job, REMOVED.as_ref())?,
        held(roots, job, "ready".as_ref())?,
    ) && same_file(&taken, &ready)?
    {
        remove_partial(job, REMOVED)?;
    }
    publish_record(job, UNDONE, b"")
}

/// A replacement whose way back was begun: finished here, or at the worker's start after a stop
/// cut it short.
fn finish_undo(roots: &WriterRoots, job: &File, request: &Placement) -> io::Result<()> {
    if present(job, UNDOING.as_ref())?.is_none() || present(job, UNDONE.as_ref())?.is_some() {
        return Ok(());
    }
    let original = place_of(roots, &request.original)?;
    check_journal_mount(job, &original.parent)?;
    let record = MakesWay::read(roots, job, request)?;
    let at = match &record.file {
        Some((path, inode)) => {
            let at = place_of(roots, path)?;
            check_journal_mount(job, &at.parent)?;
            Some((at, *inode))
        }
        None => None,
    };
    undo_locked(
        roots,
        job,
        &original,
        at.as_ref().map(|(at, inode)| (at, *inode)),
    )
}

/// Whether what a finished replacement retains is still there and still the same: the original, or
/// the replacement's own file once the original came back. Nothing is written.
pub(super) fn intact(roots: &WriterRoots, request: &Placement) -> io::Result<()> {
    let job = job_of(roots, request)?;
    match flock(&job, FlockOperation::NonBlockingLockShared) {
        Ok(()) => {}
        Err(Errno::AGAIN) => {
            return Err(Error::new(
                io::ErrorKind::WouldBlock,
                "The placement is in progress",
            ));
        }
        Err(e) => return Err(e.into()),
    }
    if present(&job, RELEASED.as_ref())?.is_some() {
        return Err(refused("The original was removed"));
    }
    let Some(marker) = present(&job, "placed".as_ref())? else {
        return Err(refused(UNFINISHED));
    };
    let mut recorded = Vec::new();
    marker.take(1024).read_to_end(&mut recorded)?;
    let recorded: serde_json::Value = serde_json::from_slice(&recorded)?;
    let undone = present(&job, UNDONE.as_ref())?.is_some();
    let (dir, name, record, bytes) = if undone {
        let bytes = request.output.bytes;
        (job, "ready", &recorded["installed"], bytes)
    } else {
        let bytes = request.expected.as_ref().map_or(0, |c| c.bytes);
        (
            kept_dir(roots, &job, request)?,
            "original",
            &recorded["retained"],
            bytes,
        )
    };
    let file = held(roots, &dir, name.as_ref())
        .and_then(|f| f.ok_or_else(|| refused(KEPT_GONE)))
        .map_err(|e| {
            if not_as_recorded(&e) {
                refused(KEPT_GONE)
            } else {
                e
            }
        })?;
    // A receipt of an earlier worker recorded no print: its size alone is held against it.
    let same = file.metadata()?.len() == bytes
        && match record[3].as_str().filter(|p| p.starts_with("sha256:")) {
            Some(print) => super::sampled_print(&file)? == print,
            None => true,
        };
    if same {
        Ok(())
    } else {
        Err(refused(KEPT_CHANGED))
    }
}

pub(super) const KEPT_GONE: &str = "The kept file is gone";
pub(super) const KEPT_CHANGED: &str = "The kept file changed";

/// The worker is the sole owner of its journal and never unlinks an existing library entry.
/// Publishing a name and restoring a displaced file both require an empty destination.
pub fn place(roots: &WriterRoots, request: &Placement) -> io::Result<Receipt> {
    place_or_resume(roots, request, None)
}

/// Recovery holds both journal locks and the location that proved publication
/// or displacement. Never turn that evidence into a new job at a reopened path.
struct Pending<'a> {
    job: &'a File,
    backup: &'a File,
    dest: &'a Location<'a>,
}

fn published(roots: &WriterRoots, job: &File, dest: &Location<'_>) -> io::Result<bool> {
    match (
        held(roots, job, "ready".as_ref())?,
        held(roots, &dest.parent, dest.name)?,
    ) {
        (Some(ready), Some(current)) => same_file(&ready, &current),
        _ => Ok(false),
    }
}

fn place_or_resume(
    roots: &WriterRoots,
    request: &Placement,
    pending: Option<Pending<'_>>,
) -> io::Result<Receipt> {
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
    if request.arrives() != Method::Copy && request.mode != Destination::Replace {
        return Err(Error::other("only an import is linked or moved"));
    }
    if request.clone().arriving(request.arrives()) != *request {
        return Err(Error::other("the placement names two methods"));
    }
    // A library file's name, never the journal's: checked before any folder is made.
    if [&request.original, &request.destination]
        .iter()
        .any(|path| path.file_name().is_none_or(|name| name == RECOVERY))
    {
        return Err(Error::other("a library filename is required"));
    }
    // Folders are made only above an empty slot, the title's and a season folder at most.
    if request.folders > super::FOLDERS
        || (request.folders > 0
            && (request.mode != Destination::Replace || request.expected.is_some()))
    {
        return Err(Error::other(
            "only an install into an empty slot makes folders, two at most",
        ));
    }
    let made = if pending.is_none() && request.folders > 0 {
        make_folders(roots, request)?
    } else {
        None
    };
    // Between the folders and the placement: the job's lock taken for the first folder holds.
    #[cfg(test)]
    after_folders(roots, request);
    let original = locate(&roots.libraries, &request.original)?;
    let dest = locate(&roots.libraries, &request.destination)?;
    if request.expected.is_none() {
        let folder = request
            .destination
            .parent()
            .ok_or_else(|| Error::other("a parent directory is required"))?;
        check_mount(roots, folder, &dest.root, &dest.parent)?;
    }
    let same_dir = same_file(&original.parent, &dest.parent)?;
    let same_name = same_dir && original.name == dest.name;
    if (request.mode == Destination::Replace && !same_dir)
        || (request.mode != Destination::Replace && same_name)
    {
        return Err(Error::other("library directory changed"));
    }
    let finish = |job: &File, backup: &File, dest: &Location<'_>| {
        let result = place_locked(roots, request, job, backup, &original, dest, same_name);
        if result.is_err()
            && let Err(error) = reclaim_unpublished(roots, request, job, backup, &original, dest)
        {
            tracing::warn!(placement = %request.id, %error, "placement copies retained for review");
        }
        result
    };
    if let Some(held) = pending {
        check_journal_mount(held.job, &dest.parent)?;
        if !same_file(&held.dest.root, &dest.root)?
            || !same_file(&held.dest.parent, &dest.parent)?
            || !same_file(held.job, &job_of(roots, request)?)?
            || present(held.job, "intent.json".as_ref())?.is_none()
        {
            return Err(Error::other("placement journal or library changed"));
        }
        if request.mode == Destination::MoveToFolder
            && !same_file(held.backup, &backup_dir(roots, request, false)?)?
        {
            return Err(Error::other("placement backup changed"));
        }
        journal_intent(held.job, held.backup, request)?;
        if !published(roots, held.job, held.dest)? && !there(held.backup, "original".as_ref())? {
            return Err(Error::other("placement recovery evidence changed"));
        }
        return finish(held.job, held.backup, held.dest);
    }
    // One lock per request of an intent: taken before its first folder where it made one.
    let job = match made {
        Some((root, job)) => {
            if !same_file(&root, &dest.root)? {
                return Err(Error::other("library directory changed"));
            }
            job
        }
        None => lock_job(&dest.root, request)?,
    };
    check_journal_mount(&job, &dest.parent)?;
    let backup = if request.mode == Destination::MoveToFolder {
        backup_dir(roots, request, true)?
    } else {
        job.try_clone()?
    };
    lock_backup(&job, &backup)?;
    journal_intent(&job, &backup, request)?;
    finish(&job, &backup, &dest)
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
    let finished = present(job, "placed".as_ref())?.is_some();
    // An install into an empty slot answers from its record: it keeps no output to stage again.
    if finished && request.expected.is_none() {
        take_moved(roots, job, request);
        let recorded = self::receipt(roots, request)?
            .ok_or_else(|| Error::other("missing placement receipt"))?;
        drop_recorded_output(job, request);
        return Ok(recorded);
    }
    let ready = ensure_staged(job, roots, request)?;
    if request.expected.is_none() {
        links::clear_broken(roots, job, &dest.parent, dest.name)?;
    }
    if let Some(current) = held(roots, &dest.parent, dest.name)? {
        if same_file(&current, &ready)? {
            if finished {
                return self::receipt(roots, request)?
                    .ok_or_else(|| Error::other("missing placement receipt"));
            }
            record_placement(roots, job, backup, dest, request)?;
            return Ok(receipt_as_of(job, request));
        }
        if finished || !same_name {
            if !finished && there(backup, "original".as_ref())? {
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
        let source = media(roots, &original.parent, original.name)?;
        if Some(Content::read(&source)?) != request.expected {
            return Err(Error::other("folder copy source changed"));
        }
        preserve_access(&source, &ready)?;
    } else if let Some(expected) = &request.expected {
        if !there(backup, "original".as_ref())? {
            let old = media(roots, &original.parent, original.name)?;
            let link = links::is_link(&original.parent, original.name)?;
            if Content::read(&old)? != *expected {
                return Err(Error::other(
                    "library original differs from the approved file",
                ));
            }
            // A hard link has the download's owner and mode: a change here would change those.
            // A symbolic link has none, and one in the library says nothing of who reads there.
            if own_file(job, request)? {
                if link {
                    open_as(&dest.parent, &ready)?;
                } else {
                    preserve_access(&old, &ready)?;
                }
            }
            if !link {
                snapshot_original(backup, &old, expected)?;
            }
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
            let displaced = media(roots, backup, "original".as_ref())?;
            if !same_file(&old, &displaced)? {
                restore(backup, original)?;
                return Err(Error::other("library original changed during placement"));
            }
        }
        let displaced = media(roots, backup, "original".as_ref())?;
        if !Content::read(&displaced).is_ok_and(|content| content == *expected) {
            restore(backup, original)?;
            return Err(Error::other(
                "displaced original differs from the approved file",
            ));
        }
    } else {
        if there(&original.parent, original.name)? || there(backup, "original".as_ref())? {
            return Err(Error::other("recovery requires an empty library slot"));
        }
        // An empty slot has no original from which to inherit access: the folder says who reads.
        // The configured worker group is also the selected library's reader group.
        if own_file(job, request)? {
            open_as(&dest.parent, &ready)?;
        }
    }
    // For a renamed edition, recheck the old name as well. Retain the original on any conflict.
    if request.mode != Destination::CopyToFolder
        && !same_name
        && there(&original.parent, original.name)?
    {
        return Err(Error::other(
            "library original was replaced; retained the recovery file",
        ));
    }
    begin_library_write(job)?;
    #[cfg(test)]
    before_link(roots, request);
    if let Err(e) = linkat(job, "ready", &dest.parent, dest.name, AtFlags::empty()) {
        if request.expected.is_some() && request.mode != Destination::CopyToFolder {
            restore(backup, original)?;
        } else if request.expected.is_none() {
            drop_unlinked(roots, job, &ready, request);
        }
        return Err(e.into());
    }
    record_placement(roots, job, backup, dest, request)?;
    Ok(receipt_as_of(job, request))
}

/// Whether the journal's output is a file of its own, whose owner and mode the worker sets: no
/// link of any kind to the download's.
fn own_file(job: &File, request: &Placement) -> io::Result<bool> {
    Ok(request.arrives() != Method::Symlink && !links::shares_source(job, request)?)
}

fn remove_pending_output(job: &File) -> io::Result<()> {
    if there(job, "output.tmp".as_ref())? {
        remove_partial(job, "output.tmp")?;
        job.sync_all()?;
    }
    Ok(())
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
                if super::moves::recover(roots, &root, &job)?
                    || super::subtitles::recover(roots, &root, &job)?
                {
                    return Ok(());
                }
                let Some(intent) = present(&job, "intent.json".as_ref())? else {
                    return Ok(());
                };
                let request: Placement = serde_json::from_reader(intent.take(32_769))?;
                if request.id != id {
                    return Err(Error::other("placement journal has a different ID"));
                }
                // Recorded: a stop between the record and the removal of an empty-slot install's
                // second name left it.
                if present(&job, "placed".as_ref())?.is_some() {
                    finish_undo(roots, &job, &request)?;
                    take_moved(roots, &job, &request);
                    return drop_output(&job, &request);
                }
                // Do not clean a pending job on a different mount, even when a title
                // folder is gone. Check again against the actual destination below.
                check_journal_mount(&job, &root)?;
                let dest = match locate(&roots.libraries, &request.destination) {
                    Ok(dest) => dest,
                    // Its folders were never made: nothing of it is in the library.
                    Err(e)
                        if e.kind() == io::ErrorKind::NotFound
                            && !there(&job, "ready".as_ref())? =>
                    {
                        let folder = request.destination.parent().ok_or(e)?;
                        let (current, parent, _) = nearest(&roots.libraries, folder)?;
                        if !same_file(&root, &current)? {
                            return Err(Error::other("placement journal does not match its root"));
                        }
                        check_journal_mount(&job, &parent)?;
                        remove_pending_output(&job)?;
                        return Ok(());
                    }
                    Err(e) => return Err(e),
                };
                if !same_file(&root, &dest.root)? {
                    return Err(Error::other("placement journal does not match its root"));
                }
                check_journal_mount(&job, &dest.parent)?;
                remove_pending_output(&job)?;
                let installed = published(roots, &job, &dest)?;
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
                let displaced = there(&backup, "original".as_ref())?;
                if installed || displaced {
                    let pending = Pending {
                        job: &job,
                        backup: &backup,
                        dest: &dest,
                    };
                    place_or_resume(roots, &request, Some(pending))?;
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
