//! Single-writer admission for the instance image cache. Readers never
//! need the lock. Files are published or retired as complete directories.
use super::{Size, directory, invalid, read};
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// The maximum number of retained images and the combined size of the two
/// renderings and their indexes after a successful keep. A new image is staged
/// before eviction, so one in-progress entry also needs temporary space.
#[derive(Clone, Copy)]
pub struct Budget {
    pub entries: usize,
    pub bytes: u64,
}

pub(super) struct Reservation {
    _lock: File,
    pub(super) present: bool,
    victims: Vec<PathBuf>,
}

fn writer(data: &Path) -> io::Result<File> {
    let path = data.join(".artwork.lock");
    let lock = match File::create_new(&path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            if !fs::symlink_metadata(&path)?.is_file() {
                return Err(invalid());
            }
            File::options().read(true).write(true).open(&path)?
        }
        Err(e) => return Err(e),
    };
    lock.lock()?;
    Ok(lock)
}

const PARTS: [&str; 3] = ["card", "detail", "index.json"];

/// Reject unexpected files and links before retiring any directory.
/// Interrupted writes may have only a subset of the three parts.
fn measure(path: &Path) -> io::Result<(u64, Option<SystemTime>)> {
    directory(path)?;
    let mut length = 0u64;
    let mut touched = None;
    let mut count = 0;
    for child in fs::read_dir(path)? {
        let child = child?;
        let name = child.file_name();
        let file = fs::symlink_metadata(child.path())?;
        if !file.is_file() || !PARTS.iter().any(|part| name == *part) {
            return Err(invalid());
        }
        if name == "index.json" {
            touched = Some(file.modified()?);
        }
        length = length.checked_add(file.len()).ok_or_else(invalid)?;
        count += 1;
    }
    Ok((length, touched.filter(|_| count == PARTS.len())))
}

fn discard(path: &Path) -> io::Result<()> {
    for name in PARTS {
        match fs::remove_file(path.join(name)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            result => result?,
        }
    }
    fs::remove_dir(path)
}

pub(super) fn reserve(
    data: &Path,
    root: &Path,
    id: &str,
    size: u64,
    budget: Budget,
) -> io::Result<Reservation> {
    if budget.entries == 0 || size > budget.bytes {
        return Err(invalid());
    }
    let lock = writer(data)?;
    let mut total = size;
    let mut present = false;
    let mut entries = Vec::new();
    let mut abandoned = Vec::new();
    for child in fs::read_dir(root)? {
        let child = child?;
        let Ok(name) = child.file_name().into_string() else {
            continue;
        };
        let path = child.path();
        if let Some(suffix) = name.strip_prefix(".pending-") {
            if uuid::Uuid::parse_str(suffix).is_ok_and(|uuid| uuid.to_string() == suffix) {
                measure(&path)?;
                abandoned.push(path);
            }
            continue;
        }
        if !super::valid_id(&name) {
            continue;
        }
        let (length, stamp) = measure(&path)?;
        let created = stamp.ok_or_else(invalid)?;
        if name == id {
            // A duplicate already consumes the bytes charged for the new entry.
            read(data, id, Size::Card)?;
            read(data, id, Size::Detail)?;
            present = true;
            if length != size {
                return Err(invalid());
            }
        } else {
            // A directory name and the expected files alone do not prove
            // this is one of our entries. Verify before it consumes budget.
            super::read_index(&path, &name)?;
            total = total.checked_add(length).ok_or_else(invalid)?;
            entries.push((created, path, length, name));
        }
    }
    // The lock covers staging too. These pending names can no longer
    // belong to an active writer.
    for path in abandoned {
        discard(&path)?;
    }
    let mut victims = Vec::new();
    if total > budget.bytes || entries.len() >= budget.entries {
        entries.sort_unstable();
        let mut count = entries.len();
        for (_, path, length, name) in entries {
            if total <= budget.bytes && count < budget.entries {
                break;
            }
            // Validate every candidate in full before retiring even the
            // first one. Keep unaffected images off the large read path.
            read(data, &name, Size::Card)?;
            read(data, &name, Size::Detail)?;
            total -= length;
            count -= 1;
            victims.push(path);
        }
    }
    Ok(Reservation {
        _lock: lock,
        present,
        victims,
    })
}

#[cfg(test)]
thread_local! {
    pub(super) static FAIL_RETIRE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

impl Reservation {
    pub(super) fn retire(&self, root: &Path) -> io::Result<()> {
        for victim in &self.victims {
            let retired = root.join(format!(".pending-{}", uuid::Uuid::new_v4()));
            #[cfg(test)]
            if FAIL_RETIRE.replace(false) {
                return Err(io::Error::other("simulated retirement failure"));
            }
            fs::rename(victim, &retired)?;
            discard(&retired)?;
        }
        #[cfg(unix)]
        File::open(root)?.sync_all()?;
        Ok(())
    }
}
