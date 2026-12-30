//! A title's folder that moves to another library folder, and back (#755).

use super::super::filesystem::{recover, simulate_remount};
use super::super::folders::{FOLDER_CHANGED, FOLDER_TAKEN, TWO_MOUNTS};
use super::super::moves::{change, purge, stop_next_after, undo};
use super::super::*;
use super::{Library, fixture, served};
use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::Path;

const NAME: &str = "Film (2019)";

/// A film with a subtitle and a folder of artwork in the first library, a second library beside
/// it, and the move from the one to the other.
fn film() -> (Library, WriterRoots, FileChange) {
    let (area, mut roots, _) = fixture();
    let second = area.0.join("other");
    fs::create_dir(&second).unwrap();
    roots.libraries.push(second.clone());
    let folder = roots.libraries[0].join("Films").join(NAME);
    fs::create_dir_all(folder.join("extras")).unwrap();
    fs::write(folder.join("Film (2019).mkv"), b"a film").unwrap();
    fs::write(folder.join("Film (2019).en.srt"), b"its words").unwrap();
    fs::write(folder.join("extras/poster.jpg"), b"a picture").unwrap();
    let request = to(&folder, &second.join(NAME));
    (area, roots, request)
}

fn to(from: &Path, to: &Path) -> FileChange {
    FileChange {
        id: Uuid::new_v4(),
        files: Vec::new(),
        folder: Some(FolderMove {
            from: from.to_path_buf(),
            to: to.to_path_buf(),
        }),
        folders: 0,
    }
}

fn ends(request: &FileChange) -> (&Path, &Path) {
    let folder = request.folder.as_ref().unwrap();
    (&folder.from, &folder.to)
}

fn job(roots: &WriterRoots, request: &FileChange) -> PathBuf {
    roots.libraries[0]
        .join(".singularr-recovery")
        .join(request.id.to_string())
}

/// All of the film is in this folder, the very same files.
fn whole(folder: &Path, inode: u64) {
    assert_eq!(fs::metadata(folder).unwrap().ino(), inode);
    assert_eq!(fs::read(folder.join("Film (2019).mkv")).unwrap(), b"a film");
    assert_eq!(
        fs::read(folder.join("extras/poster.jpg")).unwrap(),
        b"a picture"
    );
}

fn no(result: io::Result<()>, why: &str) {
    let e = result.unwrap_err();
    assert_eq!(
        (e.kind(), e.to_string().as_str()),
        (ErrorKind::InvalidData, why)
    );
}

#[test]
fn a_folder_moves_with_all_it_holds_and_comes_back() {
    let (_area, roots, request) = film();
    let (from, there) = ends(&request);
    let inode = fs::metadata(from).unwrap().ino();
    assert_eq!(
        change(&roots, &request, false).unwrap_err().kind(),
        ErrorKind::NotConnected,
        "a read begins nothing"
    );
    for _ in 0..2 {
        change(&roots, &request, true).unwrap();
        whole(there, inode);
        assert!(!from.exists());
    }
    assert!(purge(&roots, &request).is_err(), "nothing was set aside");
    assert_eq!(
        undo(&roots, &request, false).unwrap_err().kind(),
        ErrorKind::NotConnected
    );
    for _ in 0..2 {
        undo(&roots, &request, true).unwrap();
        whole(from, inode);
        assert!(!there.exists());
    }
    no(change(&roots, &request, true), "The change was taken back");
    whole(from, inode);
}

/// The record is written and the folder has not moved yet when the worker stops, on both ways.
#[test]
fn a_move_cut_short_is_finished_by_the_next_call_or_start() {
    for restart in [false, true] {
        let (_area, roots, request) = film();
        let (from, there) = ends(&request);
        let inode = fs::metadata(from).unwrap().ino();
        stop_next_after(0);
        assert!(change(&roots, &request, true).is_err());
        whole(from, inode);
        assert_eq!(
            undo(&roots, &request, true).unwrap_err().kind(),
            ErrorKind::WouldBlock
        );
        if restart {
            recover(&roots).unwrap();
        } else {
            change(&roots, &request, false).unwrap();
        }
        whole(there, inode);
        // Moved, and the marker not written.
        fs::remove_file(job(&roots, &request).join("changed")).unwrap();
        change(&roots, &request, false).unwrap();
        whole(there, inode);

        stop_next_after(0);
        assert!(undo(&roots, &request, true).is_err());
        whole(there, inode);
        if restart {
            recover(&roots).unwrap();
        } else {
            undo(&roots, &request, false).unwrap();
        }
        whole(from, inode);
    }
}

#[test]
fn a_move_that_cannot_be_leaves_everything_and_no_trace() {
    let (area, roots, request) = film();
    let (from, there) = ends(&request);
    let inode = fs::metadata(from).unwrap().ino();
    let refused = |request: &FileChange, why: &str| {
        no(change(&roots, request, true), why);
        whole(from, inode);
        assert!(!job(&roots, request).exists());
    };
    // The name is in use there, by a folder, a file or a link to nothing.
    fs::create_dir(there).unwrap();
    refused(&request, FOLDER_TAKEN);
    fs::remove_dir(there).unwrap();
    symlink("/nowhere", there).unwrap();
    refused(&request, FOLDER_TAKEN);
    fs::remove_file(there).unwrap();
    // Two mounts of one disk.
    simulate_remount(roots.libraries.get(1).map(PathBuf::as_path));
    refused(&request, TWO_MOUNTS);
    simulate_remount(None);
    // Outside the libraries, the journal, a library itself, another name, into itself.
    let not = "Not a change of library files";
    let outside = area.0.join("staging").join(NAME);
    refused(&to(from, &outside), super::super::filesystem::OUTSIDE);
    let library = &roots.libraries[0];
    refused(&to(from, &library.join("Films/Film")), not);
    refused(&to(from, &from.join("extras").join(NAME)), not);
    refused(&to(library, &roots.libraries[1].join("movies")), not);
    refused(
        &to(from, &roots.libraries[1].join("none").join(NAME)),
        "Library folder unavailable",
    );
    let mut both = request.clone();
    both.folders = 1;
    refused(&both, not);
    // The folder is gone, or a link is in its place.
    let gone = to(
        &library.join("Films/Gone (2020)"),
        &roots.libraries[1].join("Gone (2020)"),
    );
    refused(&gone, FOLDER_CHANGED);
    let linked = library.join("Films/Linked (2020)");
    symlink(from, &linked).unwrap();
    refused(
        &to(&linked, &roots.libraries[1].join("Linked (2020)")),
        FOLDER_CHANGED,
    );
}

/// Between the two something took the old name, or another folder stands at the new place: the
/// move stands, and can be taken back once the way is free.
#[test]
fn a_way_back_that_is_blocked_leaves_the_folder_where_it_is() {
    let (_area, roots, request) = film();
    let (from, there) = ends(&request);
    let inode = fs::metadata(from).unwrap().ino();
    change(&roots, &request, true).unwrap();
    fs::create_dir(from).unwrap();
    no(undo(&roots, &request, true), FOLDER_TAKEN);
    whole(there, inode);
    fs::remove_dir(from).unwrap();
    let aside = there.with_file_name("aside");
    fs::rename(there, &aside).unwrap();
    fs::create_dir(there).unwrap();
    no(undo(&roots, &request, true), FOLDER_CHANGED);
    fs::remove_dir(there).unwrap();
    fs::rename(&aside, there).unwrap();
    undo(&roots, &request, true).unwrap();
    whole(from, inode);
}

/// An original kept from before the move is released beside the film at its new place.
#[test]
fn a_kept_original_goes_while_its_replacement_stands_in_the_moved_folder() {
    let (area, mut roots, mut placement) = fixture();
    let second = area.0.join("other");
    fs::create_dir(&second).unwrap();
    roots.libraries.push(second.clone());
    let folder = roots.libraries[0].join(NAME);
    fs::create_dir(&folder).unwrap();
    let film = folder.join("Film.mkv");
    fs::rename(&placement.original, &film).unwrap();
    placement.original = film.clone();
    placement.destination = film;
    place(&roots, &placement).unwrap();
    change(&roots, &to(&folder, &second.join(NAME)), true).unwrap();
    let release = |standing: Option<&Standing>| {
        super::super::filesystem::release(&roots, &placement, standing)
    };
    assert!(release(None).is_err(), "it is not where it was put");
    let now = second.join(NAME).join("Film.mkv");
    let file = File::open(&now).unwrap();
    let standing = Standing {
        path: now.clone(),
        bytes: file.metadata().unwrap().len(),
        print: sampled_print(&file).unwrap(),
    };
    assert_eq!(
        release(Some(&standing)).unwrap(),
        b"original video".len() as u64
    );
    assert_eq!(fs::read(&now).unwrap(), b"verified processed video");
}

#[test]
fn a_folder_moves_over_the_worker_s_socket() {
    let (_area, roots, request) = film();
    let (from, there) = ends(&request);
    let inode = fs::metadata(from).unwrap().ino();
    let (_socket, path) = served(&roots);
    assert!(socket::change(&path, &request, true).unwrap());
    whole(there, inode);
    assert!(socket::undo_change(&path, &request, true).unwrap());
    whole(from, inode);
}
