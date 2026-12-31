//! Files of a library that move together: to other names, aside and back.

use super::super::filesystem::{recover, simulate_remount};
use super::super::moves::{
    FILE_CHANGED, NAME_TAKEN, REMOVED, change, purge, stop_next_after, undo,
};
use super::super::*;
use super::{Library, fixture, served};
use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

const OLD: [&str; 2] = ["Film.2019.mkv", "Film.2019.en.srt"];
const NEW: [&str; 2] = ["Film (2019).mkv", "Film (2019).en.srt"];

fn moved(from: &Path, to: Option<&Path>) -> Moved {
    let file = File::open(from).unwrap();
    Moved {
        from: from.to_path_buf(),
        to: to.map(Path::to_path_buf),
        bytes: file.metadata().unwrap().len(),
        print: sampled_print(&file).unwrap(),
    }
}

/// A film in its folder with its subtitle, and the change that renames both or sets both aside.
fn film(rename: bool) -> (Library, WriterRoots, PathBuf, FileChange) {
    let (area, roots, _) = fixture();
    let folder = roots.libraries[0].join("Films/Film (2019)");
    fs::create_dir_all(&folder).unwrap();
    for name in OLD {
        fs::write(folder.join(name), format!("content of {name}")).unwrap();
    }
    let change = of(&folder, rename);
    (area, roots, folder, change)
}

fn of(folder: &Path, rename: bool) -> FileChange {
    FileChange {
        id: Uuid::new_v4(),
        files: OLD
            .iter()
            .zip(NEW)
            .map(|(old, new)| {
                let new = folder.join(new);
                moved(&folder.join(old), rename.then_some(new.as_path()))
            })
            .collect(),
        folder: None,
        folders: if rename { 0 } else { 1 },
    }
}

fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(folder)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort_unstable();
    names
}

fn job(roots: &WriterRoots, change: &FileChange) -> PathBuf {
    roots.libraries[0]
        .join(".singularr-recovery")
        .join(change.id.to_string())
}

fn no(result: io::Result<()>, why: &str) {
    let e = result.unwrap_err();
    assert_eq!(
        (e.kind(), e.to_string().as_str()),
        (ErrorKind::InvalidData, why)
    );
}

fn sorted(names: [&str; 2]) -> Vec<String> {
    let mut names = names.map(str::to_string).to_vec();
    names.sort_unstable();
    names
}

#[test]
fn a_set_is_renamed_once_and_comes_back() {
    let (_area, roots, folder, set) = film(true);
    let inode = fs::metadata(folder.join(OLD[0])).unwrap().ino();
    assert_eq!(
        change(&roots, &set, false).unwrap_err().kind(),
        ErrorKind::NotConnected
    );
    assert!(!roots.libraries[0].join(".singularr-recovery").exists());
    change(&roots, &set, true).unwrap();
    assert_eq!(names(&folder), sorted(NEW));
    assert_eq!(fs::metadata(folder.join(NEW[0])).unwrap().ino(), inode);
    // Asked again, with or without leave to begin, it is done.
    change(&roots, &set, true).unwrap();
    change(&roots, &set, false).unwrap();
    // Nothing was set aside: there is nothing to remove, and it still comes back.
    assert_eq!(
        undo(&roots, &set, false).unwrap_err().kind(),
        ErrorKind::NotConnected
    );
    undo(&roots, &set, true).unwrap();
    undo(&roots, &set, false).unwrap();
    assert_eq!(names(&folder), sorted(OLD));
    assert_eq!(fs::metadata(folder.join(OLD[0])).unwrap().ino(), inode);
    no(change(&roots, &set, true), "The change was taken back");
    // Another request under its ID is refused.
    let mut other = set.clone();
    other.files.pop();
    no(
        undo(&roots, &other, true),
        "The change's ID already names another one",
    );
}

#[test]
fn files_set_aside_take_their_empty_folder_along_and_bring_it_back() {
    let (_area, roots, folder, set) = film(false);
    change(&roots, &set, true).unwrap();
    assert!(!folder.exists());
    assert!(folder.parent().unwrap().exists(), "one folder at most");
    assert_eq!(
        fs::read(job(&roots, &set).join("file-0")).unwrap(),
        format!("content of {}", OLD[0]).as_bytes()
    );
    undo(&roots, &set, true).unwrap();
    assert_eq!(names(&folder), sorted(OLD));
    assert_eq!(
        purge(&roots, &set).unwrap_err().to_string(),
        "The files are back in the library"
    );
    assert_eq!(names(&folder), sorted(OLD));

    // A folder that holds something else stays, and a library's own folder always does.
    fs::write(folder.join("poster.jpg"), b"poster").unwrap();
    let again = of(&folder, false);
    change(&roots, &again, true).unwrap();
    assert_eq!(names(&folder), ["poster.jpg"]);
    let bytes: u64 = again.files.iter().map(|f| f.bytes).sum();
    assert_eq!(purge(&roots, &again).unwrap(), bytes);
    assert_eq!(purge(&roots, &again).unwrap(), 0);
    assert!(!job(&roots, &again).join("file-0").exists());
    no(undo(&roots, &again, true), REMOVED);
    assert_eq!(names(&folder), ["poster.jpg"]);

    let top = roots.libraries[0].join("Alone.mkv");
    fs::remove_file(roots.libraries[0].join("Film.mkv")).unwrap();
    fs::write(&top, b"alone").unwrap();
    let alone = FileChange {
        id: Uuid::new_v4(),
        files: vec![moved(&top, None)],
        folder: None,
        folders: 2,
    };
    change(&roots, &alone, true).unwrap();
    assert!(roots.libraries[0].exists());
}

#[test]
fn one_file_that_cannot_go_keeps_all_of_them() {
    for case in ["taken", "changed", "gone", "link"] {
        let (_area, roots, folder, set) = film(true);
        let second = folder.join(OLD[1]);
        let why = match case {
            "taken" => {
                fs::write(folder.join(NEW[1]), b"another file").unwrap();
                NAME_TAKEN
            }
            "changed" => {
                fs::write(&second, b"edited since").unwrap();
                FILE_CHANGED
            }
            "gone" => {
                fs::remove_file(&second).unwrap();
                FILE_CHANGED
            }
            _ => {
                fs::rename(&second, folder.join("kept.srt")).unwrap();
                std::os::unix::fs::symlink("kept.srt", &second).unwrap();
                FILE_CHANGED
            }
        };
        let before = names(&folder);
        no(change(&roots, &set, true), why);
        assert_eq!(names(&folder), before, "{case}");
        assert!(!job(&roots, &set).exists(), "{case}");
    }
}

/// The name is taken after the check, between the two moves: the first goes back.
#[test]
fn a_name_taken_between_two_moves_puts_the_first_back() {
    let (_area, roots, folder, set) = film(true);
    stop_next_after(0);
    assert_eq!(
        change(&roots, &set, true).unwrap_err().kind(),
        ErrorKind::Interrupted
    );
    assert_eq!(names(&folder), sorted([NEW[0], OLD[1]]));
    fs::write(folder.join(NEW[1]), b"another file").unwrap();
    no(change(&roots, &set, false), NAME_TAKEN);
    let mut left = sorted(OLD);
    left.push(NEW[1].to_string());
    left.sort_unstable();
    assert_eq!(names(&folder), left);
    assert_eq!(fs::read(folder.join(NEW[1])).unwrap(), b"another file");
    assert!(!job(&roots, &set).exists());
}

#[test]
fn a_stop_between_two_moves_is_finished_by_the_next_call_or_start() {
    for restart in [false, true] {
        let (_area, roots, folder, set) = film(false);
        stop_next_after(0);
        assert!(change(&roots, &set, true).is_err());
        assert_eq!(names(&folder), [OLD[1]]);
        assert_eq!(
            undo(&roots, &set, true).unwrap_err().kind(),
            ErrorKind::WouldBlock
        );
        assert_eq!(
            purge(&roots, &set).unwrap_err().kind(),
            ErrorKind::WouldBlock
        );
        if restart {
            recover(&roots).unwrap();
        } else {
            change(&roots, &set, false).unwrap();
        }
        assert!(!folder.exists());
        // The way back, stopped after one file.
        let journal = job(&roots, &set);
        fs::create_dir(&folder).unwrap();
        fs::write(journal.join("undoing"), b"").unwrap();
        fs::rename(journal.join("file-1"), folder.join(OLD[1])).unwrap();
        assert_eq!(
            purge(&roots, &set).unwrap_err().kind(),
            ErrorKind::WouldBlock
        );
        if restart {
            recover(&roots).unwrap();
        } else {
            undo(&roots, &set, false).unwrap();
        }
        assert_eq!(names(&folder), sorted(OLD));
        undo(&roots, &set, true).unwrap();
    }
}

#[test]
fn a_way_back_that_is_not_free_leaves_the_change_as_it_was() {
    let (_area, roots, folder, set) = film(true);
    change(&roots, &set, true).unwrap();
    fs::write(folder.join(OLD[1]), b"a new subtitle").unwrap();
    no(undo(&roots, &set, true), NAME_TAKEN);
    assert_eq!(names(&folder).len(), 3);
    fs::remove_file(folder.join(OLD[1])).unwrap();
    fs::write(folder.join(NEW[0]), b"another cut").unwrap();
    no(undo(&roots, &set, true), FILE_CHANGED);
    assert_eq!(names(&folder), sorted(NEW));
    // Begun, and one name taken since: the other one goes forward again.
    let (_area, roots, folder, set) = film(true);
    change(&roots, &set, true).unwrap();
    fs::write(job(&roots, &set).join("undoing"), b"").unwrap();
    fs::write(folder.join(OLD[0]), b"another film").unwrap();
    no(undo(&roots, &set, false), NAME_TAKEN);
    let mut left = sorted(NEW);
    left.push(OLD[0].to_string());
    left.sort_unstable();
    assert_eq!(names(&folder), left);
    fs::remove_file(folder.join(OLD[0])).unwrap();
    undo(&roots, &set, true).unwrap();
    assert_eq!(names(&folder), sorted(OLD));
}

#[test]
fn only_files_of_one_library_in_their_own_folders_are_moved() {
    let (area, mut roots, folder, set) = film(true);
    let refused = |set: &FileChange, roots: &WriterRoots| {
        assert_eq!(
            change(roots, set, true).unwrap_err().kind(),
            ErrorKind::InvalidData,
            "{set:?}"
        );
        assert_eq!(names(&folder), sorted(OLD));
        assert!(!job(roots, set).exists());
    };
    let with = |edit: &dyn Fn(&mut FileChange)| {
        let mut changed = set.clone();
        changed.id = Uuid::new_v4();
        edit(&mut changed);
        changed
    };
    for edit in [
        &(|c: &mut FileChange| c.files.clear()) as &dyn Fn(&mut FileChange),
        &|c| c.folders = 3,
        &|c| c.files[0].to = Some(folder.parent().unwrap().join("Film.mkv")),
        &|c| c.files[0].to = Some(c.files[0].from.clone()),
        &|c| c.files[0].to = Some(folder.join(".singularr-recovery")),
        &|c| c.files[1].to = c.files[0].to.clone(),
        &|c| c.files[1].from = c.files[0].from.clone(),
        &|c| c.files[0].from = area.0.join("staging/processed.mkv"),
        &|c| c.files[0].from = folder.join("../Film (2019)").join(OLD[0]),
        &|c| c.files = vec![c.files[0].clone(); CHANGE_FILES + 1],
    ] {
        refused(&with(edit), &roots);
    }
    // Another library's file in the same set.
    let second = area.0.join("other");
    fs::create_dir(&second).unwrap();
    fs::write(second.join("Other.mkv"), b"other").unwrap();
    roots.libraries.push(second.clone());
    let other = moved(&second.join("Other.mkv"), None);
    refused(
        &with(&|c| {
            c.files[0].to = None;
            c.files[1] = other.clone();
        }),
        &roots,
    );
    assert!(second.join("Other.mkv").exists());
}

#[test]
fn a_change_goes_over_the_socket() {
    let (_area, roots, folder, set) = film(false);
    let (_socket, path) = served(&roots);
    let kind = |e: io::Error| e.kind();
    assert_eq!(
        socket::change(&path, &set, false).map_err(kind),
        Err(ErrorKind::NotConnected)
    );
    assert!(socket::change(&path, &set, true).unwrap());
    assert!(!folder.exists());
    assert!(socket::undo_change(&path, &set, true).unwrap());
    assert_eq!(names(&folder), sorted(OLD));
    let again = of(&folder, false);
    assert!(socket::change(&path, &again, true).unwrap());
    let bytes: u64 = again.files.iter().map(|f| f.bytes).sum();
    assert_eq!(socket::purge_change(&path, &again).unwrap(), bytes);
    let e = socket::undo_change(&path, &again, true).unwrap_err();
    assert_eq!(
        (e.kind(), e.to_string().as_str()),
        (ErrorKind::InvalidData, REMOVED)
    );
}

/// The library reopened on another mount while the journal is held: nothing moves.
#[test]
fn a_journal_on_another_mount_moves_nothing() {
    let (_area, roots, folder, set) = film(false);
    let journal = job(&roots, &set);
    fs::create_dir_all(&journal).unwrap();
    simulate_remount(Some(&journal));
    let refused = change(&roots, &set, true);
    simulate_remount(None);
    no(refused, JOURNAL_MISMATCH);
    assert_eq!(names(&folder), sorted(OLD));
    change(&roots, &set, true).unwrap();
}
