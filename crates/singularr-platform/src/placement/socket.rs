//! Local IPC. Only the dedicated process needs writable library mounts or a recovery journal.
use super::{
    FileChange, Method, Methods, Placement, Receipt, SUBTITLE_BYTES, Standing, SubtitleFile,
    WriterRoots,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Error, Read, Write};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use uuid::Uuid;

const LIMIT: u64 = 32 * 1024;

#[derive(Deserialize, Serialize)]
#[serde(tag = "operation", rename_all = "camelCase", deny_unknown_fields)]
enum Request {
    Ping,
    CheckPaths {
        source: PathBuf,
        queue: PathBuf,
        output_folder: Option<PathBuf>,
    },
    /// An import's check before its act: the download's file under a staging root, the slot
    /// under a library root, room for its bytes.
    CheckImport {
        source: PathBuf,
        destination: PathBuf,
        bytes: u64,
        #[serde(default)]
        folders: u8,
        /// The download is to be linked, not copied.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        link: bool,
        /// A symbolic link or a move, as in a placement.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        method: Option<Method>,
    },
    /// Which import methods the two folders allow.
    Methods {
        source: PathBuf,
        library: PathBuf,
    },
    Place {
        placement: Placement,
    },
    Status {
        placement: Placement,
    },
    /// `standing`: the title's file, when it is no longer the one placed.
    Release {
        placement: Placement,
        #[serde(default)]
        standing: Option<Standing>,
    },
    /// Take a replacement back. `begin` false only finishes one already begun.
    Undo {
        placement: Placement,
        #[serde(default)]
        standing: Option<Standing>,
        begin: bool,
    },
    /// Whether what a replacement retains, or a change set aside, is there and unchanged.
    Intact {
        placement: Placement,
    },
    IntactChange {
        change: FileChange,
    },
    /// Move library files together. `begin` false only finishes a change already begun.
    Change {
        change: FileChange,
        begin: bool,
    },
    /// Take such a change back. `begin` false only finishes one already begun.
    UndoChange {
        change: FileChange,
        begin: bool,
    },
    /// Remove for good the files such a change set aside.
    PurgeChange {
        change: FileChange,
    },
    /// Write a text subtitle beside its video, or take one away. Its bytes follow the line.
    Subtitle {
        subtitle: SubtitleFile,
        #[serde(skip)]
        content: Vec<u8>,
    },
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "status", rename_all = "camelCase", deny_unknown_fields)]
enum Reply {
    Ready,
    Methods {
        methods: Methods,
    },
    Placed {
        receipt: Receipt,
    },
    Pending,
    Absent,
    Review {
        message: String,
    },
    Released {
        bytes: u64,
    },
    Undone,
    Changed,
    /// A status the worker could not read for a reason that may pass, in its words: the
    /// placement may still be under way, and the next read answers.
    Unread {
        message: String,
    },
}

/// A placement's status the worker could not read for a reason that may pass (an I/O error, a
/// journal it may not open), or a reply of the worker this version cannot read: its words.
/// Nothing is settled by it.
#[derive(Debug)]
pub struct Unread(pub String);

impl std::fmt::Display for Unread {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Unread {}

fn read<T: DeserializeOwned>(socket: &UnixStream) -> io::Result<T> {
    let mut bytes = Vec::new();
    BufReader::new(socket)
        .take(LIMIT + 1)
        .read_until(b'\n', &mut bytes)?;
    if bytes.len() > LIMIT as usize || !bytes.ends_with(b"\n") {
        return Err(Error::other("invalid placement protocol message"));
    }
    // A reply this version cannot read (a worker of another version) settles nothing: it reads as
    // a status not read, whichever request it answers, never as the worker's refusal.
    serde_json::from_slice(&bytes).map_err(|e| {
        tracing::warn!(error = %e, "a placement worker reply could not be read");
        Error::other(Unread(UNKNOWN_REPLY.to_string()))
    })
}

/// The words of a reply this version cannot read.
const UNKNOWN_REPLY: &str =
    "Reply not understood. Start the placement worker from the same Singularr image.";

/// How long a connection has, from its accept, to send its whole request.
const REQUEST: Duration = Duration::from_secs(10);

/// What a peer sends next, by `deadline`: each read waits what is left of it, 5 s at most, so one
/// that sends a byte now and then holds its connection no longer than the deadline.
fn more_by(mut socket: &UnixStream, deadline: Instant, bytes: &mut Vec<u8>) -> io::Result<()> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(Error::new(
            io::ErrorKind::TimedOut,
            "a placement request took too long",
        ));
    }
    socket.set_read_timeout(Some(left.min(Duration::from_secs(5))))?;
    let mut chunk = [0u8; 16 * 1024];
    let n = socket.read(&mut chunk)?;
    if n == 0 {
        return Err(Error::other("invalid placement protocol message"));
    }
    bytes.extend_from_slice(&chunk[..n]);
    Ok(())
}

/// A request line read by `deadline`, and what came after it.
fn read_by<T: DeserializeOwned>(
    socket: &UnixStream,
    deadline: Instant,
) -> io::Result<(T, Vec<u8>)> {
    let invalid = || Error::other("invalid placement protocol message");
    let mut bytes = Vec::new();
    let line = loop {
        if let Some(end) = bytes.iter().position(|b| *b == b'\n') {
            break end + 1;
        }
        if bytes.len() > LIMIT as usize {
            return Err(invalid());
        }
        more_by(socket, deadline, &mut bytes)?;
    };
    if line > LIMIT as usize {
        return Err(invalid());
    }
    let request = serde_json::from_slice(&bytes[..line])?;
    Ok((request, bytes.split_off(line)))
}

fn send(socket: &mut UnixStream, body: &impl Serialize) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(body)?;
    bytes.push(b'\n');
    if bytes.len() > LIMIT as usize {
        return Err(Error::other("placement message too large"));
    }
    socket.write_all(&bytes)
}

fn request(socket: &Path, body: Request) -> io::Result<Reply> {
    request_with(socket, body, &[])
}

/// A request and the bytes that follow it.
fn request_with(socket: &Path, body: Request, after: &[u8]) -> io::Result<Reply> {
    let mut conn = UnixStream::connect(socket)?;
    conn.set_write_timeout(Some(Duration::from_secs(10)))?;
    let seconds = if matches!(
        body,
        Request::Ping
            | Request::CheckPaths { .. }
            | Request::CheckImport { .. }
            | Request::Methods { .. }
    ) {
        2
    } else {
        30
    };
    conn.set_read_timeout(Some(Duration::from_secs(seconds)))?;
    send(&mut conn, &body)?;
    conn.write_all(after)?;
    read(&conn)
}

pub fn ping(socket: &Path) -> io::Result<()> {
    match request(socket, Request::Ping)? {
        Reply::Ready => Ok(()),
        _ => Err(Error::other("unexpected placement worker response")),
    }
}

pub fn check_paths(
    socket: &Path,
    source: PathBuf,
    queue: PathBuf,
    output_folder: Option<PathBuf>,
) -> io::Result<()> {
    match request(
        socket,
        Request::CheckPaths {
            source,
            queue,
            output_folder,
        },
    )? {
        Reply::Ready => Ok(()),
        Reply::Review { message } => Err(Error::new(io::ErrorKind::InvalidInput, message)),
        _ => Err(Error::other("unexpected placement worker response")),
    }
}

/// An import's check: `Ok` when the worker can place `bytes` from `source` at `destination`,
/// making at most `folders` missing folders, by `method`. A refusal is
/// `InvalidInput` with the worker's words.
pub fn check_import(
    socket: &Path,
    source: PathBuf,
    destination: PathBuf,
    bytes: u64,
    folders: u8,
    method: Method,
) -> io::Result<()> {
    match request(
        socket,
        Request::CheckImport {
            source,
            destination,
            bytes,
            folders,
            link: method == Method::Hardlink,
            method: matches!(method, Method::Symlink | Method::Move).then_some(method),
        },
    )? {
        Reply::Ready => Ok(()),
        Reply::Review { message } => Err(Error::new(io::ErrorKind::InvalidInput, message)),
        _ => Err(Error::other("unexpected placement worker response")),
    }
}

/// Which import methods bring a file from `source` into `library`, both folders. A folder the
/// worker cannot reach is `InvalidInput` with its words.
pub fn methods(socket: &Path, source: PathBuf, library: PathBuf) -> io::Result<Methods> {
    match request(socket, Request::Methods { source, library })? {
        Reply::Methods { methods } => Ok(methods),
        Reply::Review { message } => Err(Error::new(io::ErrorKind::InvalidInput, message)),
        _ => Err(Error::other("unexpected placement worker response")),
    }
}

/// A communication failure leaves the caller uncertain. Reconcile by the same durable ID.
pub fn submit(socket: &Path, placement: &Placement) -> io::Result<Receipt> {
    match request(
        socket,
        Request::Place {
            placement: placement.clone(),
        },
    )? {
        Reply::Placed { receipt } => Ok(receipt),
        Reply::Review { message } => Err(Error::new(io::ErrorKind::InvalidData, message)),
        _ => Err(Error::other("placement still pending")),
    }
}

pub fn receipt(socket: &Path, placement: &Placement) -> io::Result<Option<Receipt>> {
    match request(
        socket,
        Request::Status {
            placement: placement.clone(),
        },
    )? {
        Reply::Placed { receipt } => Ok(Some(receipt)),
        Reply::Pending => Ok(None),
        Reply::Absent => Err(Error::new(
            io::ErrorKind::NotConnected,
            "The worker has no placement intent",
        )),
        Reply::Review { message } => Err(Error::new(io::ErrorKind::InvalidData, message)),
        Reply::Unread { message } => Err(Error::other(Unread(message))),
        _ => Err(Error::other("unexpected placement receipt")),
    }
}

/// Release what a finished placement retains, once its installed file is still the one its
/// receipt recorded, or the title has the file `standing` names. Answers the bytes of the original removed by this call (0 when an earlier
/// call removed it).
pub fn release(
    socket: &Path,
    placement: &Placement,
    standing: Option<&Standing>,
) -> io::Result<u64> {
    match request(
        socket,
        Request::Release {
            placement: placement.clone(),
            standing: standing.cloned(),
        },
    )? {
        Reply::Released { bytes } => Ok(bytes),
        Reply::Pending => Err(Error::new(
            io::ErrorKind::WouldBlock,
            "The placement is in progress",
        )),
        Reply::Absent => Err(Error::new(
            io::ErrorKind::NotConnected,
            "The worker has no placement intent",
        )),
        Reply::Review { message } => Err(Error::new(io::ErrorKind::InvalidData, message)),
        _ => Err(Error::other("unexpected placement release")),
    }
}

/// Take a replacement back: its original returns to the library, and the file in its place
/// (`standing` where it is no longer the one placed) stays in the journal. True once it did, false while the worker is at it. `begin` false starts nothing and
/// only finishes what was begun. A definite no is `InvalidData`, one never begun `NotConnected`.
pub fn undo(
    socket: &Path,
    placement: &Placement,
    standing: Option<&Standing>,
    begin: bool,
) -> io::Result<bool> {
    match request(
        socket,
        Request::Undo {
            placement: placement.clone(),
            standing: standing.cloned(),
            begin,
        },
    )? {
        Reply::Undone => Ok(true),
        Reply::Pending => Ok(false),
        Reply::Absent => Err(Error::new(
            io::ErrorKind::NotConnected,
            "The original was not asked back",
        )),
        Reply::Review { message } => Err(Error::new(io::ErrorKind::InvalidData, message)),
        Reply::Unread { message } => Err(Error::other(Unread(message))),
        _ => Err(Error::other("unexpected placement worker response")),
    }
}

/// What the worker said to a change of library files or to its way back: true once it is done, false
/// while it is at it. A definite no is `InvalidData`, one never begun `NotConnected`.
fn moved(reply: Reply) -> io::Result<bool> {
    match reply {
        Reply::Changed => Ok(true),
        Reply::Pending => Ok(false),
        Reply::Absent => Err(Error::new(
            io::ErrorKind::NotConnected,
            "The worker has no record of this change",
        )),
        Reply::Review { message } => Err(Error::new(io::ErrorKind::InvalidData, message)),
        Reply::Unread { message } => Err(Error::other(Unread(message))),
        _ => Err(Error::other("unexpected placement worker response")),
    }
}

/// Move library files together, all of them or none. `begin` false starts nothing and only finishes
/// what was begun.
pub fn change(socket: &Path, change: &FileChange, begin: bool) -> io::Result<bool> {
    let change = change.clone();
    moved(request(socket, Request::Change { change, begin })?)
}

/// Take such a change back: every file returns to its name. `begin` as for [`change`].
pub fn undo_change(socket: &Path, change: &FileChange, begin: bool) -> io::Result<bool> {
    let change = change.clone();
    moved(request(socket, Request::UndoChange { change, begin })?)
}

/// Whether what a replacement retains is there and unchanged. A definite no is `InvalidData`, one
/// the worker never had `NotConnected`. False while the worker is at it.
pub fn intact(socket: &Path, placement: &Placement) -> io::Result<bool> {
    let placement = placement.clone();
    moved(request(socket, Request::Intact { placement })?)
}

/// The same of the files a change set aside.
pub fn intact_change(socket: &Path, change: &FileChange) -> io::Result<bool> {
    let change = change.clone();
    moved(request(socket, Request::IntactChange { change })?)
}

/// Remove for good the files a change set aside. Answers the bytes this call removed.
pub fn purge_change(socket: &Path, change: &FileChange) -> io::Result<u64> {
    let change = change.clone();
    match request(socket, Request::PurgeChange { change })? {
        Reply::Released { bytes } => Ok(bytes),
        Reply::Pending => Err(Error::new(
            io::ErrorKind::WouldBlock,
            "The change is in progress",
        )),
        Reply::Absent => Err(Error::new(
            io::ErrorKind::NotConnected,
            "The worker has no record of this change",
        )),
        Reply::Review { message } => Err(Error::new(io::ErrorKind::InvalidData, message)),
        Reply::Unread { message } => Err(Error::other(Unread(message))),
        _ => Err(Error::other("unexpected placement worker response")),
    }
}

/// Write a text subtitle beside its video, or take away one Singularr wrote. True once it is done,
/// false while the worker is at it. A definite no is `InvalidData`. Safe to ask again.
pub fn subtitle(socket: &Path, subtitle: &SubtitleFile, content: &[u8]) -> io::Result<bool> {
    let body = Request::Subtitle {
        subtitle: subtitle.clone(),
        content: Vec::new(),
    };
    moved(request_with(socket, body, content)?)
}

/// The connections being read at once. One more is closed unread until one of them is read: a
/// connection whose request is read, including a queued Place, holds no slot.
const CONNECTIONS: usize = 64;

/// The pause after an accept that failed: at the open-file limit the next one fails too until a
/// connection ends, and the loop does not spin meanwhile.
const ACCEPT_PAUSE: Duration = Duration::from_millis(100);

/// Preserve the tested burst of 84 writes, four in hand and 80 queued.
/// The previous 16-slot queue left another 64 threads blocked in that test
/// and had no bound on how many more could wait.
const WRITERS: usize = 4;
const QUEUED_WRITES: usize = 80;

/// The writes go to the queue of the four threads that place and release, in turn. Everything
/// else is answered at once, on the connection's own thread: a copy under way never holds up a
/// ping, an import check or a status read.
type Writes = std::sync::mpsc::SyncSender<(UnixStream, Request)>;

/// Count each admitted Place until its reply is worked out. A status read of
/// one answers Pending before its journal is read: a Place
/// still queued behind other copies has no journal yet, and is not absent.
#[derive(Default)]
struct Taken(Mutex<HashMap<Uuid, usize>>);

impl Taken {
    fn remove(&self, id: Uuid) {
        let mut taken = self.0.lock().expect("taken intents");
        if let Some(count) = taken.get_mut(&id) {
            *count -= 1;
            if *count == 0 {
                taken.remove(&id);
            }
        }
    }

    fn has(&self, id: Uuid) -> bool {
        self.0.lock().expect("taken intents").contains_key(&id)
    }
}

/// A connection's request, read on its own thread by [`REQUEST`] from its accept.
fn read_request(socket: &UnixStream, accepted: Instant) -> io::Result<Request> {
    socket.set_write_timeout(Some(Duration::from_secs(5)))?;
    let deadline = accepted + REQUEST;
    let (mut request, mut after) = read_by::<Request>(socket, deadline)?;
    if let Request::Subtitle { subtitle, content } = &mut request {
        let bytes = subtitle.content.as_ref().map_or(0, |c| c.bytes);
        // One that is too big is refused by its request alone.
        if bytes <= SUBTITLE_BYTES {
            let bytes = bytes as usize;
            while after.len() < bytes {
                more_by(socket, deadline, &mut after)?;
            }
            after.truncate(bytes);
            *content = after;
        }
    }
    Ok(request)
}

/// A write enters the queue only if there is room. Count a Place as taken
/// until its reply is worked out. Answer other requests here.
fn take(
    socket: UnixStream,
    request: Request,
    roots: &WriterRoots,
    writes: &Writes,
    taken: &Taken,
) -> io::Result<()> {
    let placing = match &request {
        Request::Place { placement } => Some(placement.id),
        Request::Release { .. }
        | Request::Undo { .. }
        | Request::Change { .. }
        | Request::UndoChange { .. }
        | Request::PurgeChange { .. }
        | Request::Subtitle { .. } => None,
        _ => return answer(socket, request, roots, taken),
    };
    // Keep admission and the pending count together. A fast writer cannot
    // remove an intent before we count it. A full queue drops the connection
    // without changing even a duplicate's count. The caller checks status.
    let mut pending = taken.0.lock().expect("taken intents");
    writes.try_send((socket, request)).map_err(|e| match e {
        std::sync::mpsc::TrySendError::Full(_) => Error::other("the placement queue is full"),
        std::sync::mpsc::TrySendError::Disconnected(_) => {
            Error::other("the placement queue is closed")
        }
    })?;
    if let Some(id) = placing {
        *pending.entry(id).or_default() += 1;
    }
    Ok(())
}

fn answer(
    mut socket: UnixStream,
    request: Request,
    roots: &WriterRoots,
    taken: &Taken,
) -> io::Result<()> {
    send(&mut socket, &reply_to(request, roots, taken))
}

/// The reply to a request, worked out before it is sent: a writer drops a Place's intent from
/// the taken list between the two.
fn reply_to(request: Request, roots: &WriterRoots, taken: &Taken) -> Reply {
    match request {
        Request::Ping => Reply::Ready,
        Request::CheckPaths {
            source,
            queue,
            output_folder,
        } => match super::filesystem::check_paths(roots, &source, &queue, output_folder.as_deref())
        {
            Ok(()) => Reply::Ready,
            Err(e) => Reply::Review {
                message: e.to_string(),
            },
        },
        Request::CheckImport {
            source,
            destination,
            bytes,
            folders,
            link,
            method,
        } => {
            let method = method.unwrap_or(if link { Method::Hardlink } else { Method::Copy });
            match super::filesystem::check_import(
                roots,
                &source,
                &destination,
                bytes,
                folders,
                method,
            ) {
                Ok(()) => Reply::Ready,
                Err(e) => Reply::Review {
                    message: e.to_string(),
                },
            }
        }
        Request::Methods { source, library } => {
            match super::filesystem::methods(roots, &source, &library) {
                Ok(methods) => Reply::Methods { methods },
                Err(e) => Reply::Review {
                    message: e.to_string(),
                },
            }
        }
        Request::Place { placement } => match super::place(roots, &placement) {
            Ok(receipt) => Reply::Placed { receipt },
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Reply::Pending,
            Err(e) => Reply::Review {
                message: e.to_string(),
            },
        },
        // A Place is in hand until its reply is worked out, whatever its journal says.
        Request::Status { placement } if taken.has(placement.id) => Reply::Pending,
        // Only a definite answer is one to review: another request's intent, its files released,
        // a placement that stopped with the library changed, a file no longer as recorded, a
        // destination under none of the worker's library roots. Any other error may pass: the
        // status is unread, in the worker's words, and the next read answers.
        Request::Status { placement } => match super::filesystem::receipt(roots, &placement) {
            Ok(Some(receipt)) => Reply::Placed { receipt },
            Ok(None) => Reply::Pending,
            Err(e) if e.kind() == io::ErrorKind::NotConnected => Reply::Absent,
            Err(e) if e.kind() == io::ErrorKind::InvalidData => Reply::Review {
                message: e.to_string(),
            },
            Err(e) => {
                tracing::warn!(placement = %placement.id, error = %e, "a placement's status was not read");
                Reply::Unread {
                    message: e.to_string(),
                }
            }
        },
        // Only a definite answer is one to review, as for a status: any other error may pass.
        Request::Undo {
            placement,
            standing,
            begin,
        } => match super::filesystem::undo(roots, &placement, standing.as_ref(), begin) {
            Ok(()) => Reply::Undone,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Reply::Pending,
            Err(e) if e.kind() == io::ErrorKind::NotConnected => Reply::Absent,
            Err(e) if e.kind() == io::ErrorKind::InvalidData => Reply::Review {
                message: e.to_string(),
            },
            Err(e) => {
                tracing::warn!(placement = %placement.id, error = %e, "an original was not brought back");
                Reply::Unread {
                    message: e.to_string(),
                }
            }
        },
        Request::Change { change, begin } => settled(
            change.id,
            super::moves::change(roots, &change, begin),
            |()| Reply::Changed,
        ),
        Request::UndoChange { change, begin } => {
            settled(change.id, super::moves::undo(roots, &change, begin), |()| {
                Reply::Changed
            })
        }
        Request::PurgeChange { change } => {
            settled(change.id, super::moves::purge(roots, &change), |bytes| {
                Reply::Released { bytes }
            })
        }
        Request::Subtitle { subtitle, content } => settled(
            subtitle.id,
            super::subtitles::subtitle(roots, &subtitle, &content),
            |()| Reply::Changed,
        ),
        Request::Intact { placement } => settled(
            placement.id,
            super::filesystem::intact(roots, &placement),
            |()| Reply::Changed,
        ),
        Request::IntactChange { change } => {
            settled(change.id, super::moves::intact(roots, &change), |()| {
                Reply::Changed
            })
        }
        Request::Release {
            placement,
            standing,
        } => match super::filesystem::release(roots, &placement, standing.as_ref()) {
            Ok(bytes) => Reply::Released { bytes },
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Reply::Pending,
            Err(e) if e.kind() == io::ErrorKind::NotConnected => Reply::Absent,
            Err(e) => Reply::Review {
                message: e.to_string(),
            },
        },
    }
}

/// The reply to a change of library files or to a subtitle. Only a definite answer is one to
/// review: any other error may pass, and the next request answers.
fn settled<T>(id: Uuid, done: io::Result<T>, reply: impl FnOnce(T) -> Reply) -> Reply {
    match done {
        Ok(done) => reply(done),
        Err(e) if e.kind() == io::ErrorKind::WouldBlock => Reply::Pending,
        Err(e) if e.kind() == io::ErrorKind::NotConnected => Reply::Absent,
        Err(e) if e.kind() == io::ErrorKind::InvalidData => Reply::Review {
            message: e.to_string(),
        },
        Err(e) => {
            tracing::warn!(change = %id, error = %e, "a change of library files was not finished");
            Reply::Unread {
                message: e.to_string(),
            }
        }
    }
}

/// The socket lives on a private shared volume. The process listens on no network interface.
pub fn serve(path: &Path, roots: WriterRoots) -> io::Result<()> {
    use rustix::fs::{FlockOperation, flock};
    if roots.libraries.is_empty() || roots.staging.is_empty() {
        return Err(Error::other(
            "select staging and library roots before starting the worker",
        ));
    }
    for root in roots.libraries.iter().chain(&roots.staging) {
        if root.parent().is_none()
            || !root.is_absolute()
            || root.canonicalize()? != *root
            || !root.is_dir()
        {
            return Err(Error::other(
                "writer roots must be existing absolute mount directories",
            ));
        }
    }
    if roots.libraries.iter().any(|l| {
        roots
            .staging
            .iter()
            .any(|s| l.starts_with(s) || s.starts_with(l))
    }) {
        return Err(Error::other(
            "writable libraries and read-only staging must be disjoint",
        ));
    }
    let parent = path
        .parent()
        .ok_or_else(|| Error::other("socket needs a dedicated directory"))?;
    if !path.is_absolute()
        || path.file_name().is_none()
        || roots
            .libraries
            .iter()
            .chain(&roots.staging)
            .any(|r| parent.starts_with(r) || r.starts_with(parent))
    {
        return Err(Error::other("use a separate socket directory"));
    }
    let guard = std::fs::File::open(parent)?;
    flock(&guard, FlockOperation::NonBlockingLockExclusive)?;
    if let Ok(meta) = path.symlink_metadata() {
        if !meta.file_type().is_socket() {
            return Err(Error::other("socket path is occupied"));
        }
        std::fs::remove_file(path)?;
    }
    super::filesystem::recover(&roots)?;
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o660))?;
    // Each connection is read on a thread of its own: one that sends nothing holds no other's
    // turn. Health, checks and receipt reads are answered there while a library file is copied.
    let (writes, queue) = std::sync::mpsc::sync_channel::<(UnixStream, Request)>(QUEUED_WRITES);
    let queue = Mutex::new(queue);
    let open = AtomicUsize::new(0);
    let taken = Taken::default();
    std::thread::scope(|scope| {
        for _ in 0..WRITERS {
            scope.spawn(|| {
                loop {
                    let next = queue.lock().expect("placement queue").recv();
                    let Ok((mut conn, request)) = next else { break };
                    #[cfg(test)]
                    wait_while_held(path);
                    let placing = match &request {
                        Request::Place { placement } => Some(placement.id),
                        _ => None,
                    };
                    let reply = reply_to(request, &roots, &taken);
                    // The intent leaves the taken list before its reply goes: a status read that
                    // follows the reply reads the journal the Place wrote, never Pending.
                    if let Some(id) = placing {
                        taken.remove(id);
                    }
                    if let Err(e) = send(&mut conn, &reply) {
                        tracing::warn!(error = %e, "placement connection ended");
                    }
                }
            });
        }
        for conn in listener.incoming() {
            #[cfg(test)]
            let conn = fail_accept(path, conn);
            // An accept that fails (the open-file limit, a peer gone before it was taken) ends no
            // other connection: logged, and the next one is accepted after a pause.
            let conn = match conn {
                Ok(conn) => conn,
                Err(e) => {
                    tracing::warn!(error = %e, "a placement connection could not be accepted");
                    std::thread::sleep(ACCEPT_PAUSE);
                    continue;
                }
            };
            let at = Instant::now();
            if open.fetch_add(1, Ordering::AcqRel) >= CONNECTIONS {
                open.fetch_sub(1, Ordering::AcqRel);
                tracing::warn!(
                    "a placement connection was closed unread: {CONNECTIONS} are being read"
                );
                continue;
            }
            let (writes, roots, open, taken) = (writes.clone(), &roots, &open, &taken);
            let reader = std::thread::Builder::new().spawn_scoped(scope, move || {
                let read = read_request(&conn, at);
                // Reading is done. A full write queue cannot block this thread.
                open.fetch_sub(1, Ordering::AcqRel);
                let done = read.and_then(|request| take(conn, request, roots, &writes, taken));
                if let Err(e) = done {
                    tracing::warn!(error = %e, "placement connection ended");
                }
            });
            if let Err(e) = reader {
                open.fetch_sub(1, Ordering::AcqRel);
                tracing::warn!(error = %e, "a placement connection was closed unread");
            }
        }
        // The four threads end once the last reader is done with the queue.
        drop(writes);
        Ok(())
    })
}

/// The sockets whose writers a test holds before they answer: a copy in hand that does not end.
#[cfg(test)]
static HELD: Mutex<Vec<(PathBuf, usize)>> = Mutex::new(Vec::new());
#[cfg(test)]
static RELEASED: std::sync::Condvar = std::sync::Condvar::new();

/// Hold the writers of the worker serving `socket` before their next answer, or let them go.
#[cfg(test)]
pub(super) fn hold_writers(socket: &Path, held: bool) {
    let mut sockets = HELD.lock().expect("held writers");
    sockets.retain(|(s, _)| s != socket);
    if held {
        sockets.push((socket.to_path_buf(), 0));
    }
    RELEASED.notify_all();
}

/// The sockets whose worker's next accept fails, once, as at the open-file limit.
#[cfg(test)]
static FAIL_ACCEPT: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// The next accept of the worker serving `socket` fails, once: its connection is closed unread.
#[cfg(test)]
pub(super) fn fail_next_accept(socket: &Path) {
    FAIL_ACCEPT
        .lock()
        .expect("failing accepts")
        .push(socket.to_path_buf());
}

#[cfg(test)]
fn fail_accept(socket: &Path, conn: io::Result<UnixStream>) -> io::Result<UnixStream> {
    let mut failing = FAIL_ACCEPT.lock().expect("failing accepts");
    let Some(at) = failing.iter().position(|s| s == socket) else {
        return conn;
    };
    failing.remove(at);
    drop(conn);
    Err(Error::from_raw_os_error(
        rustix::io::Errno::MFILE.raw_os_error(),
    ))
}

#[cfg(test)]
pub(super) fn writers_held(socket: &Path) -> usize {
    HELD.lock()
        .expect("held writers")
        .iter()
        .find(|(s, _)| s == socket)
        .map_or(0, |(_, active)| *active)
}

#[cfg(test)]
fn wait_while_held(socket: &Path) {
    let mut sockets = HELD.lock().expect("held writers");
    if let Some((_, active)) = sockets.iter_mut().find(|(s, _)| s == socket) {
        *active += 1;
    }
    while sockets.iter().any(|(s, _)| s == socket) {
        sockets = RELEASED.wait(sockets).expect("held writers");
    }
}
