//! Enumerate destinations beneath an installation-declared directory using directory handles.
use super::DirectoryFacts;
use std::path::Path;

pub struct FolderPage {
    pub facts: DirectoryFacts,
    pub children: Vec<String>,
    pub more: bool,
}

pub fn valid_relative(relative: &str) -> bool {
    relative.is_empty()
        || (relative.len() <= 2048
            && relative.split('/').all(|part| {
                !matches!(part, "" | "." | "..")
                    && part.len() <= 255
                    && !part.chars().any(char::is_control)
            }))
}

/// No file is opened for writing. The root, the installation's mount, is resolved once: it may be
/// a link. Child components must be real directories, never links.
#[cfg(target_os = "linux")]
pub fn folder(root: &Path, relative: &str, prefix: &str, list: bool) -> Option<FolderPage> {
    use rustix::fs::{Mode, OFlags, open, openat};
    use std::{collections::BTreeSet, os::fd::AsRawFd};
    if !valid_relative(relative) {
        return None;
    }
    let root = std::fs::canonicalize(root).ok()?;
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
    let mut fd = open(&root, flags, Mode::empty()).ok()?;
    for part in relative.split('/').filter(|part| !part.is_empty()) {
        fd = openat(&fd, part, flags, Mode::empty()).ok()?;
    }
    let anchor = std::path::PathBuf::from(format!("/proc/self/fd/{}", fd.as_raw_fd()));
    let facts = super::inspect_directory(&anchor);
    let mut children = BTreeSet::new();
    let mut more = false;
    if list {
        let prefix = prefix.to_lowercase();
        for entry in std::fs::read_dir(&anchor).ok()? {
            let Ok(entry) = entry else { continue };
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if !valid_relative(&name)
                || !name.to_lowercase().starts_with(&prefix)
                || !entry.file_type().is_ok_and(|t| t.is_dir())
            {
                continue;
            }
            children.insert(name);
            if children.len() > 100 {
                children.pop_last();
                more = true;
            }
        }
    }
    Some(FolderPage {
        facts,
        children: children.into_iter().collect(),
        more,
    })
}

#[cfg(not(target_os = "linux"))]
pub fn folder(_: &Path, _: &str, _: &str, _: bool) -> Option<FolderPage> {
    None
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    #[test]
    fn picker_reads_only_directories_and_checks_every_selected_component() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir_all(root.join("Movies/Family")).unwrap();
        std::fs::File::create(root.join("Movies/file.mkv")).unwrap();
        std::os::unix::fs::symlink(&root, root.join("Movies/link")).unwrap();
        assert_eq!(
            folder(&root, "Movies", "", true).unwrap().children,
            ["Family"]
        );
        assert!(folder(&root, "Movies/Family", "", false).is_some());
        for p in [
            "Movies/link",
            "Movies/link/Movies",
            "../Movies",
            "/Movies",
            "Movies//Family",
        ] {
            assert!(folder(&root, p, "", false).is_none());
        }
        // A mount that is itself a link is read; links below it still are not.
        let mount = root.with_extension("mount");
        std::os::unix::fs::symlink(&root, &mount).unwrap();
        assert_eq!(
            folder(&mount, "Movies", "", true).unwrap().children,
            ["Family"]
        );
        assert!(folder(&mount, "Movies/link", "", false).is_none());
        std::fs::remove_file(mount).unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }
}
