//! Remove a single controller-owned work directory after inspecting its recovery evidence.
use std::io::{Error, ErrorKind, Result};
use std::path::Path;

/// Run one operation inside an existing job without ever removing the directory.
/// The callback receives the pinned job directory, valid only until it returns.
pub fn with_job<T>(
    root: &Path,
    flow: &str,
    job: &str,
    work: impl FnOnce(&Path) -> Result<T>,
) -> Result<T> {
    remove_unless(root, flow, job, |dir| work(dir).map(Some))?
        .ok_or_else(|| Error::new(ErrorKind::NotFound, "missing queue directory"))
}

/// Open one regular output in a directory supplied by `with_job`. A link to the
/// staged input or to a different run cannot be a trial's independent output.
pub fn trial_output(dir: &Path, name: &std::ffi::OsStr) -> Result<std::fs::File> {
    if Path::new(name).file_name() != Some(name) {
        return Err(Error::other("Invalid trial output name"));
    }
    #[cfg(target_os = "linux")]
    {
        use rustix::fs::{Mode, OFlags, open};
        use std::os::unix::fs::MetadataExt;

        let flags = OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::RDONLY;
        let file = std::fs::File::from(open(dir.join(name), flags, Mode::empty())?);
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.nlink() != 1 {
            return Err(Error::other("Expected an independent trial output"));
        }
        Ok(file)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = dir;
        Err(Error::other("Native trials require Linux staging"))
    }
}

/// Returns the evidence that prevented removal. A missing job is already clean.
pub fn remove_unless<T>(
    root: &Path,
    flow: &str,
    job: &str,
    hold: impl FnOnce(&Path) -> Result<Option<T>>,
) -> Result<Option<T>> {
    for name in [flow, job] {
        if Path::new(name).file_name().and_then(|n| n.to_str()) != Some(name) {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "invalid queue directory name",
            ));
        }
    }
    let root = root.canonicalize()?;
    #[cfg(target_os = "linux")]
    {
        use rustix::fs::{Mode, OFlags, open, openat};
        use rustix::io::Errno;
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::MetadataExt;
        use std::path::PathBuf;

        let flags = OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::RDONLY;
        let root_fd = open(&root, flags, Mode::empty())?;
        let flow_fd = match openat(&root_fd, flow, flags, Mode::empty()) {
            Err(Errno::NOENT) => return Ok(None),
            other => other?,
        };
        let job_fd = match openat(&flow_fd, job, flags, Mode::empty()) {
            Err(Errno::NOENT) => return Ok(None),
            other => other?,
        };
        let pinned = PathBuf::from(format!("/proc/self/fd/{}", job_fd.as_raw_fd()));
        if let Some(reason) = hold(&pinned)? {
            return Ok(Some(reason));
        }
        let child = PathBuf::from(format!("/proc/self/fd/{}", flow_fd.as_raw_fd())).join(job);
        let seen = pinned.metadata()?;
        let named = child.symlink_metadata()?;
        if (seen.dev(), seen.ino()) != (named.dev(), named.ino()) {
            return Err(Error::other("queue directory changed during cleanup"));
        }
        std::fs::remove_dir_all(child)?;
    }
    #[cfg(not(target_os = "linux"))]
    {
        let mut child = root;
        for name in [flow, job] {
            child.push(name);
            match child.symlink_metadata() {
                Ok(meta) if meta.file_type().is_dir() && child.canonicalize()? == child => {}
                Ok(_) => return Err(Error::other("unexpected queue directory")),
                Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
                Err(err) => return Err(err),
            }
        }
        if let Some(reason) = hold(&child)? {
            return Ok(Some(reason));
        }
        std::fs::remove_dir_all(child)?;
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_recovery_decision_precedes_removal_and_cleanup_is_repeatable() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let folder = root.join("flow").join("job");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("result.json"), "{}").unwrap();
        assert_eq!(
            remove_unless(&root, "flow", "job", |dir| {
                Ok(dir.join("result.json").is_file().then_some("result"))
            })
            .unwrap(),
            Some("result")
        );
        assert!(folder.is_dir());
        assert!(
            with_job(&root, "flow", "job", |dir| Ok(dir
                .join("result.json")
                .is_file()))
            .unwrap()
        );
        assert!(with_job(&root, "flow", "../job", |_| Ok(())).is_err());
        assert!(with_job(&root, "flow", "missing", |_| Ok(())).is_err());
        assert!(
            remove_unless::<()>(&root, "flow", "job", |_| Ok(None))
                .unwrap()
                .is_none()
        );
        assert!(
            remove_unless::<()>(&root, "flow", "job", |_| unreachable!())
                .unwrap()
                .is_none()
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
