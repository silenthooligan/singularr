//! A walk holds a descriptor for each level it stands in, not one for each folder it has yet to
//! read: a download of many folders cannot use up the process's descriptors. The test lowers the
//! process's own limit, so it is the one test of its binary.
#![cfg(target_os = "linux")]

use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
use singularr_platform::storage::tree::{self, Walked};

fn open_descriptors() -> usize {
    std::fs::read_dir("/proc/self/fd").unwrap().count()
}

#[test]
fn a_walk_of_many_folders_holds_few_descriptors() {
    let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    for n in 0..300 {
        let folder = root.join("Pack").join(format!("Folder {n:03}"));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("part.txt"), b"x").unwrap();
    }
    let before = getrlimit(Resource::Nofile);
    // Ten descriptors beyond those open now: a walk that held one for each folder runs out.
    let limit = u64::try_from(open_descriptors() + 10).unwrap();
    setrlimit(
        Resource::Nofile,
        Rlimit {
            current: Some(limit),
            maximum: before.maximum,
        },
    )
    .unwrap();
    let walked = tree::walk(&root, "Pack", 4, 2000);
    // A process with no descriptor left, for a reason of its own: an error, which the import
    // reads as a download not readable now and tries again; not a download of too many files.
    setrlimit(
        Resource::Nofile,
        Rlimit {
            current: Some(0),
            maximum: before.maximum,
        },
    )
    .unwrap();
    let short = tree::walk(&root, "Pack", 4, 2000);
    setrlimit(Resource::Nofile, before).unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    match walked {
        Ok(Walked::Folder { entries, deeper }) => {
            assert_eq!(entries.len(), 600);
            assert!(!deeper);
        }
        other => panic!("{other:?}"),
    }
    let emfile = rustix::io::Errno::MFILE.raw_os_error();
    assert!(
        matches!(&short, Err(e) if e.raw_os_error() == Some(emfile)),
        "{short:?}"
    );
}
