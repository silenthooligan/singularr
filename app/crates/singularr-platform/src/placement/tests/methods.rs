//! Imports by symbolic link and by move: what each leaves of the download, the way back, a stop
//! between any two steps, and a library's file read, renamed and set aside through its link.
use super::*;
use crate::placement::filesystem::{
    check_import, look_before_link, methods, receipt, recover, release, undo,
};
use crate::placement::links::{fail_next_take, move_apart};
use crate::placement::moves;
use std::io::ErrorKind::InvalidData;
use std::os::unix::fs::symlink;

const NEW: &str = "New Film (2002)/New Film (2002).mkv";

fn by(method: Method, roots: &WriterRoots) -> Placement {
    import_job(roots, NEW, 1).arriving(method)
}

fn is_link(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_symlink())
}

#[test]
fn an_intent_by_copy_or_hard_link_keeps_its_bytes_and_names_one_method() {
    let (_area, roots, _) = fixture();
    let copy = by(Method::Copy, &roots);
    let text = serde_json::to_string(&copy).unwrap();
    assert!(!text.contains("method") && !text.contains("link"), "{text}");
    let hard = copy.clone().arriving(Method::Hardlink);
    let text = serde_json::to_string(&hard).unwrap();
    assert!(
        text.contains(r#""link":true"#) && !text.contains("method"),
        "{text}"
    );
    for method in [
        Method::Copy,
        Method::Hardlink,
        Method::Symlink,
        Method::Move,
    ] {
        assert_eq!(copy.clone().arriving(method).arrives(), method);
    }
    let mut two = by(Method::Symlink, &roots);
    two.link = true;
    assert!(place(&roots, &two).is_err());
    assert!(!two.destination.exists());
}

#[test]
fn a_symbolic_link_leaves_the_download_as_it_is_and_reads_as_its_file() {
    let (_area, roots, _) = fixture();
    let job = by(Method::Symlink, &roots);
    let before = seen(&job.staged);
    let placed = place(&roots, &job).unwrap();
    assert_eq!(fs::read_link(&job.destination).unwrap(), job.staged);
    assert_eq!(seen(&job.staged), before);
    assert_eq!(digest(&job.destination), job.output);
    assert!(!is_link(&job_dir(&roots, &job).join("ready")));
    assert_eq!(place(&roots, &job).unwrap(), placed);
    recover(&roots).unwrap();
    assert_eq!(receipt(&roots, &job).unwrap(), Some(placed));
    // The download goes: what stands in the library is no longer what was placed.
    fs::remove_file(&job.staged).unwrap();
    assert_eq!(receipt(&roots, &job).unwrap_err().kind(), InvalidData);
}

#[test]
fn a_symbolic_link_takes_a_file_s_place_and_gives_it_back() {
    let (_area, roots, job) = fixture();
    let job = job.arriving(Method::Symlink);
    let original = fs::read(&job.original).unwrap();
    let before = seen(&job.staged);
    place(&roots, &job).unwrap();
    assert_eq!(fs::read_link(&job.destination).unwrap(), job.staged);
    undo(&roots, &job, None, true).unwrap();
    assert!(!is_link(&job.original));
    assert_eq!(fs::read(&job.original).unwrap(), original);
    // The replaced link held no bytes of its own.
    assert_eq!(release(&roots, &job, None).unwrap(), 0);
    assert_eq!(seen(&job.staged), before);
}

#[test]
fn a_replaced_link_is_kept_as_a_link_and_its_download_is_never_touched() {
    for method in [Method::Copy, Method::Symlink, Method::Move] {
        let (_area, roots, job) = fixture();
        let job = job.arriving(method);
        // The library's file is a link to an earlier download.
        let earlier = roots.staging[0].join("earlier.mkv");
        fs::rename(&job.original, &earlier).unwrap();
        fs::set_permissions(&earlier, fs::Permissions::from_mode(0o600)).unwrap();
        symlink(&earlier, &job.original).unwrap();
        let before = seen(&earlier);
        place(&roots, &job).unwrap();
        assert_eq!(digest(&job.destination), job.output, "{method:?}");
        let kept = job_dir(&roots, &job).join("original");
        assert_eq!(fs::read_link(&kept).unwrap(), earlier);
        if method != Method::Symlink {
            let mode = fs::metadata(&job.destination).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o640, "the library's, not the download's");
        }
        assert!(receipt(&roots, &job).unwrap().is_some());
        undo(&roots, &job, None, true).unwrap();
        assert_eq!(fs::read_link(&job.original).unwrap(), earlier);
        release(&roots, &job, None).unwrap();
        assert_eq!(fs::read_link(&job.original).unwrap(), earlier);
        assert_eq!(seen(&earlier), before);
    }
}

#[test]
fn a_link_names_only_a_file_of_the_download_folders() {
    let (area, roots, _) = fixture();
    let staging = roots.staging[0].clone();
    let check = |job: &Placement, method: Method| {
        check_import(&roots, &job.staged, &job.destination, 24, 1, method)
            .unwrap_err()
            .to_string()
    };
    // A download that is a link itself, to a file of the machine.
    let secret = area.0.join("secret.mkv");
    fs::write(&secret, b"verified processed video").unwrap();
    let mut job = by(Method::Symlink, &roots);
    job.staged = staging.join("swapped.mkv");
    symlink(&secret, &job.staged).unwrap();
    for method in [
        Method::Copy,
        Method::Hardlink,
        Method::Symlink,
        Method::Move,
    ] {
        assert_eq!(check(&job, method), "Download not readable");
        assert!(place(&roots, &job.clone().arriving(method)).is_err());
    }
    assert!(is_link(&job.staged) && secret.exists());
    // A folder, a file outside, a name with a line break.
    job.staged = staging.join("folder");
    fs::create_dir(&job.staged).unwrap();
    assert_eq!(check(&job, Method::Symlink), "Download not readable");
    assert!(place(&roots, &job).is_err());
    job.staged = secret.clone();
    assert_eq!(check(&job, Method::Symlink), "Download folder not mapped");
    assert!(place(&roots, &job).is_err());
    job.id = Uuid::new_v4();
    job.staged = staging.join("a\nb.mkv");
    fs::write(&job.staged, b"verified processed video").unwrap();
    assert_eq!(check(&job, Method::Symlink), SYMLINK_PATH);
    assert_eq!(place(&roots, &job).unwrap_err().to_string(), SYMLINK_PATH);
    assert!(!job.destination.exists());
    // A library's link to anywhere else is no media file, whatever it leads to.
    let slot = roots.libraries[0].join("Other.mkv");
    symlink(&secret, &slot).unwrap();
    let change = FileChange {
        id: Uuid::new_v4(),
        files: vec![Moved {
            from: slot.clone(),
            to: None,
            bytes: 24,
            print: sampled_print(&File::open(&secret).unwrap()).unwrap(),
        }],
        folder: None,
        folders: 0,
    };
    assert!(moves::change(&roots, &change, true).is_err());
    assert!(is_link(&slot));
}

#[test]
fn a_broken_link_makes_way_for_an_import_and_no_other_entry_does() {
    let (area, roots, _) = fixture();
    let job = by(Method::Copy, &roots);
    let check = || check_import(&roots, &job.staged, &job.destination, 24, 1, Method::Copy);
    fs::create_dir(job.destination.parent().unwrap()).unwrap();
    // To a place that is no download folder: the owner's own.
    symlink(area.0.join("gone.mkv"), &job.destination).unwrap();
    assert_eq!(check().unwrap_err().to_string(), "Name in use");
    assert!(place(&roots, &job).is_err());
    assert!(is_link(&job.destination));
    // To a download that is there.
    fs::remove_file(&job.destination).unwrap();
    let other = roots.staging[0].join("other.mkv");
    fs::write(&other, b"another download").unwrap();
    symlink(&other, &job.destination).unwrap();
    assert_eq!(check().unwrap_err().to_string(), "Name in use");
    assert!(place(&roots, &job).is_err());
    assert_eq!(fs::read_link(&job.destination).unwrap(), other);
    // Its download is gone.
    fs::remove_file(&other).unwrap();
    check().unwrap();
    place(&roots, &job).unwrap();
    assert!(!is_link(&job.destination));
    assert_eq!(digest(&job.destination), job.output);
    assert!(is_link(&job_dir(&roots, &job).join("broken-link")));
}

#[test]
fn a_link_into_an_empty_download_folder_is_not_taken_for_broken() {
    let (area, mut roots, _) = fixture();
    let away = area.0.join("unmounted");
    fs::create_dir(&away).unwrap();
    roots.staging.push(away.clone());
    let job = by(Method::Copy, &roots);
    fs::create_dir(job.destination.parent().unwrap()).unwrap();
    symlink(away.join("Film/film.mkv"), &job.destination).unwrap();
    assert!(place(&roots, &job).is_err());
    assert!(is_link(&job.destination));
}

#[test]
fn a_move_takes_the_file_itself_and_gives_it_the_library_s_access() {
    let (_area, roots, _) = fixture();
    let job = by(Method::Move, &roots);
    fs::set_permissions(&job.staged, fs::Permissions::from_mode(0o600)).unwrap();
    let before = seen(&job.staged);
    let placed = place(&roots, &job).unwrap();
    assert!(!placed.left);
    assert!(!job.staged.exists());
    let after = seen(&job.destination);
    assert_eq!((after.0, after.1, &after.5), (before.0, 1, &before.5));
    assert_eq!(after.4, 0o640, "as open as the library");
    assert_eq!(place(&roots, &job).unwrap(), placed);
    assert_eq!(receipt(&roots, &job).unwrap(), Some(placed));
}

#[test]
fn a_move_between_two_mounts_copies_and_removes_only_the_file_it_read() {
    let (_area, roots, _) = fixture();
    let job = by(Method::Move, &roots);
    let before = seen(&job.staged);
    move_apart();
    assert!(!place(&roots, &job).unwrap().left);
    assert!(!job.staged.exists());
    let after = seen(&job.destination);
    assert_ne!(after.0, before.0);
    assert_eq!(after.5, before.5);

    // The source is another file by the time the library has its copy: it stays, and is said.
    let (_area, roots, _) = fixture();
    let job = by(Method::Move, &roots);
    move_apart();
    look_before_link(Box::new(|_, request| {
        fs::write(&request.staged, b"the client wrote on").unwrap();
    }));
    let placed = place(&roots, &job).unwrap();
    assert!(placed.left);
    assert_eq!(fs::read(&job.staged).unwrap(), b"the client wrote on");
    assert_eq!(digest(&job.destination), job.output);
    recover(&roots).unwrap();
    assert_eq!(fs::read(&job.staged).unwrap(), b"the client wrote on");
    // Swapped for a link: neither the link nor what it names goes.
    let (area, roots, _) = fixture();
    let job = by(Method::Move, &roots);
    let secret = area.0.join("secret.mkv");
    fs::write(&secret, b"verified processed video").unwrap();
    look_before_link(Box::new(move |roots, request| {
        fs::remove_file(&request.staged).unwrap();
        symlink(
            roots.staging[0].parent().unwrap().join("secret.mkv"),
            &request.staged,
        )
        .unwrap();
    }));
    assert!(place(&roots, &job).unwrap().left);
    assert!(is_link(&job.staged) && secret.exists());
}

#[test]
fn a_move_not_placed_leaves_the_source_as_it_was() {
    for apart in [false, true] {
        let (_area, roots, _) = fixture();
        let job = by(Method::Move, &roots);
        let before = seen(&job.staged);
        if apart {
            move_apart();
        }
        look_before_link(Box::new(|_, request| {
            fs::write(&request.destination, b"a file of the owner's").unwrap();
        }));
        place(&roots, &job).unwrap_err();
        assert_eq!(seen(&job.staged), before);
        assert_eq!(
            fs::read(&job.destination).unwrap(),
            b"a file of the owner's"
        );
        assert!(!job_dir(&roots, &job).join("ready").exists());
        // The slot is free again: the same request goes on.
        fs::remove_file(&job.destination).unwrap();
        assert!(!place(&roots, &job).unwrap().left);
        assert!(!job.staged.exists());
    }
}

#[test]
fn a_stop_after_the_record_leaves_the_source_until_the_next_start() {
    for apart in [false, true] {
        let (_area, roots, _) = fixture();
        let job = by(Method::Move, &roots);
        if apart {
            move_apart();
        }
        fail_next_take();
        assert!(place(&roots, &job).unwrap().left);
        assert!(job.staged.exists());
        assert_eq!(digest(&job.destination), job.output);
        recover(&roots).unwrap();
        assert!(!job.staged.exists());
        let now = receipt(&roots, &job).unwrap().unwrap();
        assert!(!now.left);
        assert_eq!(digest(&job.destination), job.output);
        let mode = fs::metadata(&job.destination).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o640);
    }
}

#[test]
fn a_stop_before_the_record_finishes_or_leaves_nothing() {
    for method in [Method::Symlink, Method::Move] {
        // The journal has the file, the library not yet.
        let (_area, roots, _) = fixture();
        let job = by(method, &roots);
        let before = seen(&job.staged);
        look_before_link(Box::new(|_, request| {
            fs::write(&request.destination, b"x").unwrap();
        }));
        place(&roots, &job).unwrap_err();
        fs::remove_file(&job.destination).unwrap();
        let kept = job_dir(&roots, &job);
        match method {
            Method::Symlink => symlink(&job.staged, kept.join("ready")).unwrap(),
            _ => fs::hard_link(&job.staged, kept.join("ready")).unwrap(),
        }
        recover(&roots).unwrap();
        assert!(!is_link(&kept.join("ready")) && !kept.join("ready").exists());
        assert!(!is_link(&job.destination) && !job.destination.exists());
        assert_eq!(seen(&job.staged), before, "{method:?}");
        // The library has it, without a record of it.
        match method {
            Method::Symlink => symlink(&job.staged, kept.join("ready")).unwrap(),
            _ => fs::hard_link(&job.staged, kept.join("ready")).unwrap(),
        }
        // The link itself where it is one. Not through `ln`: until its exec a child holds a copy of
        // every open file here, and with it the journal locks of the tests that run beside this one.
        fs::hard_link(kept.join("ready"), &job.destination).unwrap();
        recover(&roots).unwrap();
        assert!(receipt(&roots, &job).unwrap().is_some_and(|r| !r.left));
        assert_eq!(digest(&job.destination), job.output);
        assert_eq!(job.staged.exists(), method == Method::Symlink);
    }
}

#[test]
fn a_moved_replacement_keeps_its_original_and_both_files_until_the_release() {
    let (_area, roots, job) = fixture();
    let job = job.arriving(Method::Move);
    let original = fs::read(&job.original).unwrap();
    place(&roots, &job).unwrap();
    assert!(!job.staged.exists());
    let mode = fs::metadata(&job.destination).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o640);
    undo(&roots, &job, None, true).unwrap();
    assert_eq!(fs::read(&job.original).unwrap(), original);
    assert_eq!(digest(&job_dir(&roots, &job).join("ready")), job.output);
    recover(&roots).unwrap();
    assert!(!job.staged.exists());
}

#[test]
fn a_linked_file_is_renamed_set_aside_and_brought_back_as_the_link_it_is() {
    let (_area, roots, _) = fixture();
    let job = by(Method::Symlink, &roots);
    place(&roots, &job).unwrap();
    let before = seen(&job.staged);
    let print = sampled_print(&File::open(&job.staged).unwrap()).unwrap();
    let change = |from: &Path, to: Option<&Path>| FileChange {
        id: Uuid::new_v4(),
        files: vec![Moved {
            from: from.to_path_buf(),
            to: to.map(Path::to_path_buf),
            bytes: job.output.bytes,
            print: print.clone(),
        }],
        folder: None,
        folders: 0,
    };
    let named = job.destination.with_file_name("New Film (2002) [x].mkv");
    moves::change(&roots, &change(&job.destination, Some(&named)), true).unwrap();
    assert_eq!(fs::read_link(&named).unwrap(), job.staged);
    let aside = change(&named, None);
    moves::change(&roots, &aside, true).unwrap();
    assert!(!is_link(&named));
    moves::undo(&roots, &aside, true).unwrap();
    assert_eq!(fs::read_link(&named).unwrap(), job.staged);
    let gone = change(&named, None);
    moves::change(&roots, &gone, true).unwrap();
    moves::intact(&roots, &gone).unwrap();
    assert_eq!(
        moves::purge(&roots, &gone).unwrap(),
        0,
        "a link frees nothing"
    );
    assert_eq!(seen(&job.staged), before);
}

#[test]
fn the_folders_say_which_methods_they_allow() {
    let (_area, mut roots, _) = fixture();
    let (_ipc, socket) = served(&roots);
    let (from, to) = (roots.staging[0].clone(), roots.libraries[0].clone());
    let all = super::super::socket::methods(&socket, from.clone(), to.clone()).unwrap();
    assert_eq!(
        all,
        Methods {
            writable: true,
            hardlink: true,
            movable: true
        }
    );
    let no = super::super::socket::methods(&socket, to.clone(), to.clone()).unwrap_err();
    assert_eq!(no.to_string(), "Download folder not mapped");
    let no = super::super::socket::methods(&socket, from, PathBuf::from("/etc")).unwrap_err();
    assert_eq!(no.to_string(), "Library folder unavailable");
    roots.staging.push(PathBuf::from("/proc"));
    let apart = methods(&roots, Path::new("/proc"), &to).unwrap();
    assert!(apart.writable && !apart.hardlink);
}
