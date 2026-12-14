//! Local IPC. Only the dedicated process needs writable library mounts or a recovery journal.
use super::{Placement, Receipt, WriterRoots};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::io::{self, BufRead, BufReader, Error, Read, Write};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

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
    Place {
        placement: Placement,
    },
    Status {
        placement: Placement,
    },
    Release {
        placement: Placement,
    },
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "status", rename_all = "camelCase", deny_unknown_fields)]
enum Reply {
    Ready,
    Placed { receipt: Receipt },
    Pending,
    Absent,
    Review { message: String },
    Released { bytes: u64 },
}

fn read<T: DeserializeOwned>(socket: &UnixStream) -> io::Result<T> {
    let mut bytes = Vec::new();
    BufReader::new(socket)
        .take(LIMIT + 1)
        .read_until(b'\n', &mut bytes)?;
    if bytes.len() > LIMIT as usize || !bytes.ends_with(b"\n") {
        return Err(Error::other("invalid placement protocol message"));
    }
    Ok(serde_json::from_slice(&bytes)?)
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
    let mut conn = UnixStream::connect(socket)?;
    conn.set_write_timeout(Some(Duration::from_secs(10)))?;
    let seconds = if matches!(body, Request::Ping | Request::CheckPaths { .. }) {
        2
    } else {
        30
    };
    conn.set_read_timeout(Some(Duration::from_secs(seconds)))?;
    send(&mut conn, &body)?;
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
        _ => Err(Error::other("unexpected placement receipt")),
    }
}

/// Release what a finished placement retains, once its installed file is still the one its
/// receipt recorded. Answers the bytes of the original removed by this call (0 when an earlier
/// call removed it).
pub fn release(socket: &Path, placement: &Placement) -> io::Result<u64> {
    match request(
        socket,
        Request::Release {
            placement: placement.clone(),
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

fn handle(mut socket: UnixStream, roots: &WriterRoots) -> io::Result<()> {
    socket.set_read_timeout(Some(Duration::from_secs(5)))?;
    socket.set_write_timeout(Some(Duration::from_secs(5)))?;
    let reply = match read::<Request>(&socket)? {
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
        Request::Place { placement } => match super::place(roots, &placement) {
            Ok(receipt) => Reply::Placed { receipt },
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Reply::Pending,
            Err(e) => Reply::Review {
                message: e.to_string(),
            },
        },
        Request::Status { placement } => match super::filesystem::receipt(roots, &placement) {
            Ok(Some(receipt)) => Reply::Placed { receipt },
            Ok(None) => Reply::Pending,
            Err(e) if e.kind() == io::ErrorKind::NotConnected => Reply::Absent,
            Err(e) => Reply::Review {
                message: e.to_string(),
            },
        },
        Request::Release { placement } => match super::filesystem::release(roots, &placement) {
            Ok(bytes) => Reply::Released { bytes },
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Reply::Pending,
            Err(e) if e.kind() == io::ErrorKind::NotConnected => Reply::Absent,
            Err(e) => Reply::Review {
                message: e.to_string(),
            },
        },
    };
    send(&mut socket, &reply)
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
    // Health and receipt reads can proceed while a library file is being copied.
    let (send, receive) = std::sync::mpsc::sync_channel::<UnixStream>(16);
    let receive = std::sync::Mutex::new(receive);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                loop {
                    let next = receive.lock().expect("placement queue").recv();
                    let Ok(conn) = next else { break };
                    if let Err(e) = handle(conn, &roots) {
                        tracing::warn!(error = %e, "placement connection ended");
                    }
                }
            });
        }
        for conn in listener.incoming() {
            send.send(conn?).map_err(Error::other)?;
        }
        drop(send);
        Ok(())
    })
}
