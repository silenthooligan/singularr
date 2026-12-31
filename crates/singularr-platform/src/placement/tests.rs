use super::*;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;

mod folders;
mod methods;
mod moves;
mod subtitles;
mod way_back;

struct Library(PathBuf);
impl Drop for Library {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn digest(path: &Path) -> Content {
    Content::read(&File::open(path).unwrap()).unwrap()
}

fn fixture() -> (Library, WriterRoots, Placement) {
    let root = std::env::temp_dir().join(format!("singularr-placement-{}", Uuid::new_v4()));
    fs::create_dir(&root).unwrap();
    let library = root.join("movies");
    let staging = root.join("staging");
    fs::create_dir(&library).unwrap();
    // For the worker and its group alone, whatever the umask: a new file and folder too.
    fs::set_permissions(&library, fs::Permissions::from_mode(0o750)).unwrap();
    fs::create_dir(&staging).unwrap();
    let original = library.join("Film.mkv");
    let staged = staging.join("processed.mkv");
    fs::write(&original, b"original video").unwrap();
    fs::set_permissions(&original, fs::Permissions::from_mode(0o640)).unwrap();
    fs::write(&staged, b"verified processed video").unwrap();
    let request = Placement {
        mode: Destination::Replace,
        id: Uuid::new_v4(),
        destination: original.clone(),
        expected: Some(digest(&original)),
        output: digest(&staged),
        staged,
        original,
        folders: 0,
        link: false,
        method: None,
    };
    (
        Library(root),
        WriterRoots {
            libraries: vec![library],
            staging: vec![staging],
        },
        request,
    )
}

#[test]
fn conversion_preflight_reads_selected_mounts_without_creating_a_job() {
    let (scratch, roots, job) = fixture();
    let queue = &roots.staging[0];
    let library = &roots.libraries[0];
    let export = library.join("export");
    fs::create_dir(&export).unwrap();
    let check = |source: &Path, queue: &Path, folder: Option<&Path>| {
        super::filesystem::check_paths(&roots, source, queue, folder)
    };
    check(&job.original, queue, Some(&export)).unwrap();
    assert!(check(&job.original, library, None).is_err());
    assert!(check(&job.original, queue, Some(&scratch.0)).is_err());
    assert!(check(&job.staged, queue, None).is_err());
    assert!(check(&job.original, queue, Some(&library.join("missing"))).is_err());
    assert!(!library.join(".singularr-recovery").exists());
    assert_eq!(fs::read_dir(&export).unwrap().count(), 0);
}

#[test]
fn same_name_placement_is_durable_and_retry_preserves_a_later_edition() {
    let (_area, roots, job) = fixture();
    let first = place(&roots, &job).unwrap();
    assert_eq!(place(&roots, &job).unwrap(), first);
    assert_eq!(digest(&job.destination), job.output);
    assert_eq!(
        fs::metadata(&job.destination).unwrap().permissions().mode() & 0o777,
        0o640
    );
    let kept = roots.libraries[0]
        .join(".singularr-recovery")
        .join(job.id.to_string())
        .join("original");
    assert_eq!(digest(&kept), *job.expected.as_ref().unwrap());
    fs::rename(&job.destination, job.destination.with_extension("previous")).unwrap();
    fs::write(&job.destination, b"later edition").unwrap();
    assert!(place(&roots, &job).is_err());
    assert_eq!(fs::read(&job.destination).unwrap(), b"later edition");
    assert_eq!(digest(&kept), *job.expected.as_ref().unwrap());
}

#[test]
fn an_occupied_new_name_or_changed_source_leaves_both_library_files_intact() {
    let (_area, roots, mut job) = fixture();
    job.destination = job.original.with_file_name("Film HEVC.mkv");
    fs::write(&job.destination, b"another edition").unwrap();
    assert!(place(&roots, &job).is_err());
    let ready = roots.libraries[0]
        .join(".singularr-recovery")
        .join(job.id.to_string())
        .join("ready");
    assert!(!ready.exists());
    assert_eq!(digest(&job.original), *job.expected.as_ref().unwrap());
    assert_eq!(fs::read(&job.destination).unwrap(), b"another edition");
    fs::remove_file(&job.destination).unwrap();
    fs::write(&job.original, b"replacement already owned by the library").unwrap();
    assert!(place(&roots, &job).is_err());
    assert!(!job.destination.exists());
    assert_eq!(
        fs::read(&job.original).unwrap(),
        b"replacement already owned by the library"
    );
}

#[test]
fn recovery_after_displacement_reuses_the_verified_copy() {
    let (_area, roots, mut job) = fixture();
    job.destination = job.original.with_file_name("Film HEVC.mkv");
    let receipt = place(&roots, &job).unwrap();
    let journal = roots.libraries[0]
        .join(".singularr-recovery")
        .join(job.id.to_string());
    // The durable state just after saving the original, before publishing the new name.
    fs::remove_file(journal.join("placed")).unwrap();
    fs::remove_file(&job.destination).unwrap();
    assert_eq!(place(&roots, &job).unwrap(), receipt);
    assert_eq!(
        digest(&journal.join("original")),
        *job.expected.as_ref().unwrap()
    );
    assert_eq!(digest(&job.destination), job.output);
}

#[test]
fn a_download_hard_link_cannot_change_the_retained_original_or_its_receipt() {
    for mode in [Destination::Replace, Destination::MoveToFolder] {
        let (area, mut roots, mut job) = fixture();
        let download = area.0.join("download.mkv");
        fs::hard_link(&job.original, &download).unwrap();
        let before = fs::metadata(&job.original).unwrap();
        if mode == Destination::MoveToFolder {
            let destination = area.0.join("exports");
            fs::create_dir(&destination).unwrap();
            roots.libraries.push(destination.clone());
            job.destination = destination.join("Film.mkv");
            job.mode = mode;
        }
        let receipt = place(&roots, &job).unwrap();
        let journal = roots.libraries[0]
            .join(".singularr-recovery")
            .join(job.id.to_string());
        let kept = journal.join("original");
        fs::write(&download, b"download changed independently").unwrap();
        assert_eq!(digest(&kept), *job.expected.as_ref().unwrap());
        let metadata = fs::metadata(&kept).unwrap();
        assert_eq!(metadata.modified().unwrap(), before.modified().unwrap());
        assert_eq!(metadata.permissions().mode(), before.permissions().mode());
        assert_eq!(
            super::filesystem::receipt(&roots, &job).unwrap(),
            Some(receipt)
        );
        assert!(!journal.join("original.tmp").exists());
        assert!(!journal.join("original.snapshot").exists());
    }
}

#[test]
fn an_open_writer_on_a_single_link_original_cannot_change_the_recovery_copy() {
    use std::io::Write;
    use std::os::unix::fs::MetadataExt;
    let (_area, roots, job) = fixture();
    assert_eq!(fs::metadata(&job.original).unwrap().nlink(), 1);
    let mut open = fs::OpenOptions::new()
        .write(true)
        .open(&job.original)
        .unwrap();
    let receipt = place(&roots, &job).unwrap();
    open.write_all(b"an older writer is still open").unwrap();
    open.sync_all().unwrap();
    let kept = roots.libraries[0]
        .join(".singularr-recovery")
        .join(job.id.to_string())
        .join("original");
    assert_eq!(digest(&kept), *job.expected.as_ref().unwrap());
    assert_eq!(digest(&job.destination), job.output);
    assert_eq!(
        super::filesystem::receipt(&roots, &job).unwrap(),
        Some(receipt)
    );
}

#[test]
fn restart_reclaims_only_redundant_unpublished_files_from_both_volumes() {
    for (mode, change_source, change_staging) in [
        (Destination::Replace, false, false),
        (Destination::MoveToFolder, false, false),
        (Destination::MoveToFolder, true, false),
        (Destination::MoveToFolder, false, true),
    ] {
        let (area, mut roots, mut job) = fixture();
        let source_root = roots.libraries[0].clone();
        let destination_root = if mode == Destination::MoveToFolder {
            let root = area.0.join("exports");
            fs::create_dir(&root).unwrap();
            roots.libraries.push(root.clone());
            job.destination = root.join("Film.mkv");
            root
        } else {
            source_root.clone()
        };
        job.mode = mode;
        let relative = Path::new(".singularr-recovery").join(job.id.to_string());
        let backup = source_root.join(&relative);
        let journal = destination_root.join(relative);
        fs::create_dir_all(&backup).unwrap();
        fs::create_dir_all(&journal).unwrap();
        fs::write(
            journal.join("intent.json"),
            serde_json::to_vec(&job).unwrap(),
        )
        .unwrap();
        fs::write(journal.join("preparing"), b"").unwrap();
        fs::copy(&job.staged, journal.join("ready")).unwrap();
        fs::copy(&job.original, backup.join("original.snapshot")).unwrap();
        if change_source {
            fs::write(&job.original, b"later original").unwrap();
        }
        if change_staging {
            fs::remove_file(&job.staged).unwrap();
        }
        super::filesystem::recover(&roots).unwrap();
        let uncertain = change_source || change_staging;
        assert_eq!(backup.join("original.snapshot").exists(), uncertain);
        assert_eq!(journal.join("ready").exists(), uncertain);
        assert!(journal.join("intent.json").is_file());
        assert!(!journal.join("placed").exists());
        assert!(job.original.is_file());
        if mode == Destination::MoveToFolder {
            assert!(!job.destination.exists());
        }
        if !uncertain {
            job.id = Uuid::new_v4();
            assert!(place(&roots, &job).is_ok());
        }
    }
}

#[test]
fn restart_after_displacing_a_hard_link_preserves_the_download_on_conflict_or_completion() {
    use std::os::unix::fs::MetadataExt;
    for conflict in [false, true] {
        let (area, roots, mut job) = fixture();
        job.destination = job.original.with_file_name("New.mkv");
        let download = area.0.join("download.mkv");
        fs::hard_link(&job.original, &download).unwrap();
        let journal = roots.libraries[0]
            .join(".singularr-recovery")
            .join(job.id.to_string());
        fs::create_dir_all(&journal).unwrap();
        fs::write(
            journal.join("intent.json"),
            serde_json::to_vec(&job).unwrap(),
        )
        .unwrap();
        fs::copy(&job.staged, journal.join("ready")).unwrap();
        fs::copy(&job.original, journal.join("original.snapshot")).unwrap();
        fs::rename(&job.original, journal.join("original")).unwrap();
        if conflict {
            fs::write(&job.destination, b"later edition").unwrap();
        }
        super::filesystem::recover(&roots).unwrap();
        if conflict {
            assert_eq!(
                fs::metadata(&job.original).unwrap().ino(),
                fs::metadata(&download).unwrap().ino()
            );
            assert_eq!(fs::read(&job.destination).unwrap(), b"later edition");
            assert!(!journal.join("placed").exists());
            assert!(!journal.join("ready").exists());
            assert!(!journal.join("original.snapshot").exists());
        } else {
            fs::write(&download, b"updated download").unwrap();
            assert_eq!(digest(&job.destination), job.output);
            assert_eq!(
                digest(&journal.join("original")),
                *job.expected.as_ref().unwrap()
            );
            assert!(super::filesystem::receipt(&roots, &job).unwrap().is_some());
        }
    }
}

#[test]
fn restart_rechecks_a_published_file_and_its_retained_original_before_certifying() {
    let (_area, roots, job) = fixture();
    let receipt = place(&roots, &job).unwrap();
    let journal = roots.libraries[0]
        .join(".singularr-recovery")
        .join(job.id.to_string());
    fs::remove_file(journal.join("placed")).unwrap();
    super::filesystem::recover(&roots).unwrap();
    assert_eq!(
        super::filesystem::receipt(&roots, &job).unwrap(),
        Some(receipt)
    );

    fs::remove_file(journal.join("placed")).unwrap();
    fs::write(journal.join("original"), b"changed during downtime").unwrap();
    super::filesystem::recover(&roots).unwrap();
    assert!(!journal.join("placed").exists());
    assert!(place(&roots, &job).is_err());
    assert_eq!(digest(&job.destination), job.output);
    assert_eq!(
        fs::read(journal.join("original")).unwrap(),
        b"changed during downtime"
    );
}

#[test]
fn a_substitute_with_identical_bytes_cannot_reconstruct_a_receipt() {
    let (area, roots, job) = fixture();
    let download = area.0.join("download.mkv");
    fs::hard_link(&job.original, &download).unwrap();
    place(&roots, &job).unwrap();
    let journal = roots.libraries[0]
        .join(".singularr-recovery")
        .join(job.id.to_string());
    fs::remove_file(journal.join("placed")).unwrap();
    fs::remove_file(journal.join("original")).unwrap();
    fs::hard_link(&download, journal.join("original")).unwrap();

    super::filesystem::recover(&roots).unwrap();
    assert!(!journal.join("placed").exists());
    assert!(place(&roots, &job).is_err());
    fs::write(download, b"changed download").unwrap();
    assert_eq!(
        digest(&journal.join("original.verified")),
        *job.expected.as_ref().unwrap()
    );
    assert_eq!(digest(&job.destination), job.output);
}

#[test]
fn restart_between_pinning_and_promoting_finishes_with_the_verified_inode() {
    use std::os::unix::fs::MetadataExt;
    let (area, roots, job) = fixture();
    let download = area.0.join("download.mkv");
    fs::hard_link(&job.original, &download).unwrap();
    let receipt = place(&roots, &job).unwrap();
    let journal = roots.libraries[0]
        .join(".singularr-recovery")
        .join(job.id.to_string());
    fs::remove_file(journal.join("placed")).unwrap();
    fs::rename(journal.join("original"), journal.join("original.snapshot")).unwrap();
    fs::hard_link(&download, journal.join("original")).unwrap();
    let verified = fs::metadata(journal.join("original.verified"))
        .unwrap()
        .ino();

    super::filesystem::recover(&roots).unwrap();
    assert_eq!(
        fs::metadata(journal.join("original")).unwrap().ino(),
        verified
    );
    assert!(!journal.join("original.snapshot").exists());
    assert_eq!(
        super::filesystem::receipt(&roots, &job).unwrap(),
        Some(receipt)
    );
}

#[test]
fn unsuccessful_copies_release_partial_files_on_failure_and_worker_restart() {
    let (_area, roots, job) = fixture();
    fs::write(&job.staged, b"unapproved output").unwrap();
    let journal = roots.libraries[0]
        .join(".singularr-recovery")
        .join(job.id.to_string());
    assert!(place(&roots, &job).is_err());
    let partial = journal.join("output.tmp");
    assert!(!partial.exists());
    assert!(journal.join("intent.json").is_file());
    assert!(!journal.join("ready").exists());

    // A stopped process cannot run its cleanup. Another live writer must keep its partial.
    fs::write(&partial, b"incomplete").unwrap();
    let active = File::open(&journal).unwrap();
    rustix::fs::flock(&active, rustix::fs::FlockOperation::LockExclusive).unwrap();
    super::filesystem::recover(&roots).unwrap();
    assert!(partial.is_file());
    drop(active);
    super::filesystem::recover(&roots).unwrap();
    assert!(!partial.exists());
    assert_eq!(digest(&job.original), *job.expected.as_ref().unwrap());
    fs::write(&job.staged, b"verified processed video").unwrap();
    place(&roots, &job).unwrap();
}

#[test]
fn a_copy_cut_short_may_be_sent_again_and_one_that_changed_the_library_may_not() {
    for mode in [Destination::Replace, Destination::MoveToFolder] {
        let (area, mut roots, mut job) = fixture();
        if mode == Destination::MoveToFolder {
            let folder = area.0.join("exports");
            fs::create_dir(&folder).unwrap();
            job.destination = folder.join("Film.mkv");
            roots.libraries.push(folder);
        }
        job.mode = mode;
        let status = || super::filesystem::receipt(&roots, &job);
        let root = job.destination.parent().unwrap();
        let journal = root.join(".singularr-recovery").join(job.id.to_string());
        let kept = roots.libraries[0]
            .join(".singularr-recovery")
            .join(job.id.to_string());
        fs::create_dir_all(&journal).unwrap();
        fs::create_dir_all(&kept).unwrap();
        fs::write(
            journal.join("intent.json"),
            serde_json::to_vec(&job).unwrap(),
        )
        .unwrap();
        // The worker's power went while it copied: its start removes the part.
        fs::write(journal.join("output.tmp"), b"verified pro").unwrap();
        super::filesystem::recover(&roots).unwrap();
        assert_eq!(status().unwrap_err().kind(), io::ErrorKind::NotConnected);
        assert_eq!(fs::read(&job.original).unwrap(), b"original video");
        // Out of the library, and not yet put back: a person looks.
        fs::rename(&job.original, kept.join("original")).unwrap();
        assert_eq!(status().unwrap_err().kind(), io::ErrorKind::InvalidData);
        fs::rename(kept.join("original"), &job.original).unwrap();
        // Sent again, it is placed as if nothing had been.
        let receipt = place(&roots, &job).unwrap();
        assert_eq!(status().unwrap(), Some(receipt));
        // Its file is in the library and its record is not written.
        fs::remove_file(journal.join("placed")).unwrap();
        fs::remove_file(kept.join("original")).unwrap();
        assert_eq!(status().unwrap_err().kind(), io::ErrorKind::InvalidData);
    }
}

#[test]
fn missing_file_recovery_can_only_publish_into_a_vacant_name() {
    let (_area, roots, mut job) = fixture();
    job.expected = None;
    assert!(place(&roots, &job).is_err());
    assert_eq!(fs::read(&job.original).unwrap(), b"original video");
    fs::remove_file(&job.original).unwrap();
    place(&roots, &job).unwrap();
    assert_eq!(digest(&job.destination), job.output);
    use std::os::unix::fs::MetadataExt;
    let metadata = fs::metadata(&job.destination).unwrap();
    assert_eq!(metadata.gid(), rustix::process::getegid().as_raw());
    assert_eq!(metadata.mode() & 0o777, 0o640);
}

#[test]
fn selected_folder_move_and_copy_respect_the_source_and_keep_the_original_on_its_own_volume() {
    for mode in [Destination::CopyToFolder, Destination::MoveToFolder] {
        let (area, mut roots, mut job) = fixture();
        let destination = area.0.join("exports");
        fs::create_dir(&destination).unwrap();
        roots.libraries.push(destination.clone());
        job.destination = destination.join(job.original.file_name().unwrap());
        job.mode = mode;
        let value = place(&roots, &job).unwrap();
        assert_eq!(
            super::filesystem::receipt(&roots, &job).unwrap(),
            Some(value)
        );
        assert_eq!(digest(&job.destination), job.output);
        assert_eq!(job.original.exists(), mode == Destination::CopyToFolder);
        if mode == Destination::MoveToFolder {
            let backup = roots.libraries[0]
                .join(".singularr-recovery")
                .join(job.id.to_string())
                .join("original");
            assert_eq!(digest(&backup), job.expected.unwrap());
        }
    }
}

#[test]
fn processing_input_keeps_the_approved_bytes_independently_of_later_library_writes() {
    let (_area, roots, job) = fixture();
    let queued = roots.staging[0].join("input.mkv");
    let expected = job.expected.unwrap();
    stage_input(&roots.staging[0], &queued, &job.original, &expected).unwrap();
    fs::write(&job.original, b"updated library media").unwrap();
    assert_eq!(digest(&queued), expected);
    stage_input(&roots.staging[0], &queued, &job.original, &expected).unwrap();
    let other = roots.staging[0].join("second.mkv");
    assert!(stage_input(&roots.staging[0], &other, &job.original, &expected).is_err());
    assert!(!other.exists());
}

#[test]
fn processing_reads_a_linked_title_and_takes_only_its_approved_bytes() {
    let (area, roots, job) = fixture();
    let (queued, expected) = (roots.staging[0].join("input.mkv"), job.expected.unwrap());
    let download = area.0.join("download.mkv");
    fs::rename(&job.original, &download).unwrap();
    symlink(&download, &job.original).unwrap();
    stage_input(&roots.staging[0], &queued, &job.original, &expected).unwrap();
    assert_eq!(digest(&queued), expected);
    assert!(!fs::symlink_metadata(&queued).unwrap().is_symlink());
    // Led elsewhere since it was approved, or to nothing.
    let other = roots.staging[0].join("second.mkv");
    fs::write(area.0.join("else.mkv"), b"another file").unwrap();
    for target in ["else.mkv", "gone.mkv"] {
        fs::remove_file(&job.original).unwrap();
        symlink(area.0.join(target), &job.original).unwrap();
        assert!(stage_input(&roots.staging[0], &other, &job.original, &expected).is_err());
        assert!(!other.exists());
    }
    assert_eq!(digest(&download), expected);
}

#[test]
fn a_release_removes_the_retained_copies_only_while_the_receipt_holds() {
    for mode in [Destination::Replace, Destination::MoveToFolder] {
        let (area, mut roots, mut job) = fixture();
        if mode == Destination::MoveToFolder {
            let exports = area.0.join("exports");
            fs::create_dir(&exports).unwrap();
            roots.libraries.push(exports.clone());
            job.destination = exports.join(job.original.file_name().unwrap());
            job.mode = mode;
        }
        // Nothing to release before a placement finished.
        assert!(super::filesystem::release(&roots, &job, None).is_err());
        place(&roots, &job).unwrap();
        let journal = roots.libraries[0]
            .join(".singularr-recovery")
            .join(job.id.to_string());
        let backup = journal.join("original");
        assert_eq!(digest(&backup), *job.expected.as_ref().unwrap());
        let freed = super::filesystem::release(&roots, &job, None).unwrap();
        assert_eq!(freed, job.expected.as_ref().unwrap().bytes);
        assert!(!backup.exists() && !journal.join("original.verified").exists());
        // The library's entry stays; the worker's second name of it goes.
        assert_eq!(digest(&job.destination), job.output);
        let dest_journal = job
            .destination
            .parent()
            .unwrap()
            .join(".singularr-recovery");
        assert!(!dest_journal.join(job.id.to_string()).join("ready").exists());
        assert!(super::filesystem::receipt(&roots, &job).is_err());
        assert!(place(&roots, &job).is_err());
        assert_eq!(super::filesystem::release(&roots, &job, None).unwrap(), 0);
        assert_eq!(digest(&job.destination), job.output);
    }
    // A library file changed since the placement keeps everything for review.
    let (_area, roots, job) = fixture();
    place(&roots, &job).unwrap();
    fs::rename(&job.destination, job.destination.with_extension("moved")).unwrap();
    fs::write(&job.destination, b"a later download").unwrap();
    let error = super::filesystem::release(&roots, &job, None).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    let kept = roots.libraries[0]
        .join(".singularr-recovery")
        .join(job.id.to_string())
        .join("original");
    assert_eq!(digest(&kept), *job.expected.as_ref().unwrap());
    assert_eq!(fs::read(&job.destination).unwrap(), b"a later download");
}

fn journal_of(roots: &WriterRoots, job: &Placement) -> PathBuf {
    roots.libraries[0]
        .join(".singularr-recovery")
        .join(job.id.to_string())
}

#[test]
fn a_replacement_is_taken_back_once_and_its_file_goes_with_the_release() {
    for renamed in [false, true] {
        let (_area, roots, mut job) = fixture();
        if renamed {
            job.destination = job.original.with_file_name("Film [1080p].mkv");
        }
        let undo = |begin| super::filesystem::undo(&roots, &job, None, begin);
        // Nothing to take back before the placement finished, and nothing begun by a read.
        assert_eq!(undo(true).unwrap_err().kind(), io::ErrorKind::NotConnected);
        place(&roots, &job).unwrap();
        assert_eq!(undo(false).unwrap_err().kind(), io::ErrorKind::NotConnected);
        assert_eq!(digest(&job.destination), job.output);
        undo(true).unwrap();
        let kept = journal_of(&roots, &job);
        assert_eq!(digest(&job.original), *job.expected.as_ref().unwrap());
        assert_eq!(
            fs::metadata(&job.original).unwrap().permissions().mode() & 0o777,
            0o640
        );
        assert_eq!(job.destination.exists(), !renamed);
        assert_eq!(digest(&kept.join("ready")), job.output);
        undo(true).unwrap();
        undo(false).unwrap();
        super::filesystem::recover(&roots).unwrap();
        assert_eq!(digest(&job.original), *job.expected.as_ref().unwrap());
        // Its end removes the replacement's file, never the library's.
        assert_eq!(
            super::filesystem::release(&roots, &job, None).unwrap(),
            job.output.bytes
        );
        assert!(!kept.join("ready").exists() && !kept.join("original").exists());
        assert_eq!(digest(&job.original), *job.expected.as_ref().unwrap());
    }
}

#[test]
fn a_replacement_that_changed_or_was_released_is_not_taken_back() {
    // The library's file is another one.
    let (_area, roots, job) = fixture();
    place(&roots, &job).unwrap();
    fs::rename(&job.destination, job.destination.with_extension("moved")).unwrap();
    fs::write(&job.destination, b"a later download").unwrap();
    let error = super::filesystem::undo(&roots, &job, None, true).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert_eq!(fs::read(&job.destination).unwrap(), b"a later download");
    assert!(journal_of(&roots, &job).join("original").exists());
    // The original's old name belongs to another file.
    let (_area, roots, mut job) = fixture();
    job.destination = job.original.with_file_name("Film [1080p].mkv");
    place(&roots, &job).unwrap();
    fs::write(&job.original, b"another film").unwrap();
    let error = super::filesystem::undo(&roots, &job, None, true).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert_eq!(fs::read(&job.original).unwrap(), b"another film");
    assert_eq!(digest(&job.destination), job.output);
    // The retained original is no longer the approved one.
    let (_area, roots, job) = fixture();
    place(&roots, &job).unwrap();
    fs::write(journal_of(&roots, &job).join("original"), b"damaged video!").unwrap();
    assert!(super::filesystem::undo(&roots, &job, None, true).is_err());
    assert_eq!(digest(&job.destination), job.output);
    // Its original was removed.
    let (_area, roots, job) = fixture();
    place(&roots, &job).unwrap();
    super::filesystem::release(&roots, &job, None).unwrap();
    let error = super::filesystem::undo(&roots, &job, None, true).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert_eq!(digest(&job.destination), job.output);
}

#[test]
fn a_way_back_cut_short_is_finished_by_the_worker_s_start_or_the_next_read() {
    for (moved, linked, start) in [
        (false, false, true),
        (true, false, true),
        (true, true, true),
        (false, false, false),
        (true, false, false),
        (true, true, false),
    ] {
        let (_area, roots, job) = fixture();
        place(&roots, &job).unwrap();
        let kept = journal_of(&roots, &job);
        fs::write(kept.join("undoing"), b"").unwrap();
        if moved {
            fs::rename(&job.destination, kept.join("removed")).unwrap();
        }
        if linked {
            fs::hard_link(kept.join("original"), &job.original).unwrap();
        }
        // Nothing of it is removed meanwhile.
        assert_eq!(
            super::filesystem::release(&roots, &job, None)
                .unwrap_err()
                .kind(),
            io::ErrorKind::WouldBlock
        );
        if start {
            super::filesystem::recover(&roots).unwrap();
        } else {
            super::filesystem::undo(&roots, &job, None, false).unwrap();
        }
        assert_eq!(digest(&job.original), *job.expected.as_ref().unwrap());
        assert_eq!(digest(&kept.join("ready")), job.output);
        assert!(kept.join("undone").exists() && !kept.join("removed").exists());
    }
}

#[test]
fn a_name_taken_on_the_way_back_returns_the_replacement() {
    let (_area, roots, mut job) = fixture();
    job.destination = job.original.with_file_name("Film [1080p].mkv");
    place(&roots, &job).unwrap();
    let kept = journal_of(&roots, &job);
    fs::write(kept.join("undoing"), b"").unwrap();
    fs::write(&job.original, b"another film").unwrap();
    let error = super::filesystem::undo(&roots, &job, None, false).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert_eq!(digest(&job.destination), job.output);
    assert_eq!(fs::read(&job.original).unwrap(), b"another film");
    assert!(!kept.join("undoing").exists() && !kept.join("removed").exists());
}

#[test]
fn a_receipt_holds_when_the_placed_file_s_times_and_mode_change() {
    let (_area, roots, job) = fixture();
    let placed = place(&roots, &job).unwrap();
    // A manager's file date setting, a permission setting or an ACL tool touches the files.
    let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
    let times = fs::FileTimes::new().set_accessed(old).set_modified(old);
    let retained = roots.libraries[0]
        .join(".singularr-recovery")
        .join(job.id.to_string())
        .join("original");
    for path in [&job.destination, &retained] {
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_times(times)
            .unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    }
    assert_eq!(
        super::filesystem::receipt(&roots, &job).unwrap(),
        Some(placed)
    );
    assert_eq!(
        super::filesystem::release(&roots, &job, None).unwrap(),
        job.expected.as_ref().unwrap().bytes
    );
    // The same bytes under another inode are not the placed file.
    let (_area, roots, job) = fixture();
    place(&roots, &job).unwrap();
    let copy = job.destination.with_extension("copy");
    fs::copy(&job.destination, &copy).unwrap();
    fs::rename(&copy, &job.destination).unwrap();
    assert!(super::filesystem::receipt(&roots, &job).is_err());
}

#[test]
fn the_sampled_print_reads_sixteen_blocks_of_a_large_file() {
    let (area, _roots, _job) = fixture();
    let small = area.0.join("small.bin");
    fs::write(&small, b"abc").unwrap();
    let print = sampled_print(&File::open(&small).unwrap()).unwrap();
    let mut whole = Sha256::new();
    whole.update(b"3");
    whole.update(b"abc");
    assert_eq!(print, format!("sha256:{}", hex::encode(whole.finalize())));
    let large = area.0.join("large.bin");
    let size = 17u64 << 20;
    let bytes: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
    fs::write(&large, &bytes).unwrap();
    let mut sampled = Sha256::new();
    sampled.update(size.to_string().as_bytes());
    for i in 0..16u64 {
        let at = ((size - (1 << 20)) * i / 15) as usize;
        sampled.update(&bytes[at..at + (1 << 20)]);
    }
    assert_eq!(
        sampled_print(&File::open(&large).unwrap()).unwrap(),
        format!("sha256:{}", hex::encode(sampled.finalize()))
    );
}

/// An import's placement into an empty slot of the fixture's library, as the workspace sends it:
/// the staged file is the download's, `folders` the missing folders above the slot the worker
/// may make (left out at 0, as the workspace leaves it out).
fn import_job(roots: &WriterRoots, below: &str, folders: u8) -> Placement {
    let staged = roots.staging[0].join("processed.mkv");
    let slot = roots.libraries[0].join(below);
    let mut wire = serde_json::json!({
        "mode": "replace", "id": Uuid::new_v4(), "original": slot, "destination": slot,
        "staged": staged, "expected": null, "output": digest(&staged),
    });
    if folders > 0 {
        wire["folders"] = folders.into();
    }
    serde_json::from_value(wire).unwrap()
}

fn job_dir(roots: &WriterRoots, job: &Placement) -> PathBuf {
    roots.libraries[0]
        .join(".singularr-recovery")
        .join(job.id.to_string())
}

/// The worker serving these roots on a socket of its own folder, as the workspace reaches it.
fn served(roots: &WriterRoots) -> (Library, PathBuf) {
    let dir = std::env::temp_dir().join(format!("singularr-ipc-{}", Uuid::new_v4()));
    fs::create_dir(&dir).unwrap();
    let socket = dir.join("writer.sock");
    let (path, serving) = (socket.clone(), roots.clone());
    std::thread::spawn(move || super::socket::serve(&path, serving));
    let ipc = Library(dir);
    wait_for_worker(std::time::Duration::from_secs(3), || {
        super::socket::ping(&socket)
    })
    .expect("placement worker did not answer its startup ping");
    (ipc, socket)
}

// The socket path may appear before the worker is listening.
fn wait_for_worker(
    timeout: std::time::Duration,
    mut ping: impl FnMut() -> io::Result<()>,
) -> io::Result<()> {
    use io::ErrorKind::{ConnectionRefused, NotFound};
    let start = std::time::Instant::now();
    loop {
        match ping() {
            Err(e) if matches!(e.kind(), NotFound | ConnectionRefused) => {
                let delay = std::time::Duration::from_millis(20);
                if timeout.saturating_sub(start.elapsed()) <= delay {
                    return Err(e);
                }
                std::thread::sleep(delay);
            }
            result => return result,
        }
    }
}

#[test]
fn startup_waits_for_an_answer_even_after_the_socket_appears() {
    use io::ErrorKind::{ConnectionRefused, NotFound, PermissionDenied};
    use std::time::Duration;

    let mut replies = [Err(NotFound.into()), Err(ConnectionRefused.into()), Ok(())].into_iter();
    wait_for_worker(Duration::from_secs(3), || replies.next().unwrap()).unwrap();
    assert_eq!(replies.len(), 0);

    let mut refused = [Err(ConnectionRefused.into())].into_iter();
    let err = wait_for_worker(Duration::ZERO, || refused.next().unwrap()).unwrap_err();
    assert_eq!(err.kind(), ConnectionRefused);

    let mut denied = [Err(PermissionDenied.into())].into_iter();
    let err = wait_for_worker(Duration::from_secs(3), || denied.next().unwrap()).unwrap_err();
    assert_eq!(err.kind(), PermissionDenied);
}

/// One request line to the worker and its answer line.
fn ask(socket: &Path, request: serde_json::Value) -> serde_json::Value {
    use std::io::{BufRead, Write};
    let mut conn = std::os::unix::net::UnixStream::connect(socket).unwrap();
    writeln!(conn, "{request}").unwrap();
    let mut line = String::new();
    std::io::BufReader::new(&conn).read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap_or(serde_json::Value::Null)
}

#[test]
fn an_import_makes_the_title_and_season_folders_it_may_and_journals_them_first() {
    use std::os::unix::fs::MetadataExt;
    let (_area, roots, _) = fixture();
    let staged = roots.staging[0].join("processed.mkv");
    let before = fs::metadata(&staged).unwrap();
    let job = import_job(&roots, "Show (2001)/Season 01/Show - S01E01.mkv", 2);
    let receipt = place(&roots, &job).unwrap();
    assert_eq!(receipt.path, job.destination);
    assert_eq!(digest(&job.destination), job.output);
    let group = rustix::process::getegid().as_raw();
    for folder in ["Show (2001)", "Show (2001)/Season 01"] {
        let made = fs::metadata(roots.libraries[0].join(folder)).unwrap();
        assert_eq!(
            (made.mode() & 0o777, made.gid()),
            (0o750, group),
            "{folder}"
        );
    }
    let journaled: Vec<String> =
        serde_json::from_slice(&fs::read(job_dir(&roots, &job).join("folders.json")).unwrap())
            .unwrap();
    assert_eq!(journaled, ["Show (2001)", "Season 01"]);
    // The installed file is a copy with one name, the library's: the journal keeps no second
    // name of it once its record is durable. The download keeps its one name, its inode, its
    // bytes and its mode.
    let installed = fs::metadata(&job.destination).unwrap();
    assert_eq!(installed.nlink(), 1, "the library's name alone");
    assert!(!job_dir(&roots, &job).join("ready").exists());
    assert_ne!(installed.ino(), before.ino());
    let after = fs::metadata(&staged).unwrap();
    assert_eq!(
        (after.ino(), after.nlink(), after.mode(), after.len()),
        (before.ino(), 1, before.mode(), before.len())
    );
    assert_eq!(fs::read(&staged).unwrap(), b"verified processed video");
    // Sent again: the same receipt, and so reads its status.
    assert_eq!(place(&roots, &job).unwrap(), receipt);
    assert_eq!(
        super::filesystem::receipt(&roots, &job).unwrap(),
        Some(receipt)
    );
}

#[test]
fn an_import_makes_no_more_folders_than_it_may_and_only_above_an_empty_slot() {
    let (_area, roots, _) = fixture();
    let library = &roots.libraries[0];
    // Two missing where one may be made: refused before anything is journaled or made.
    let job = import_job(&roots, "Show (2001)/Season 01/Show - S01E01.mkv", 1);
    assert!(place(&roots, &job).is_err());
    assert!(!library.join("Show (2001)").exists());
    assert!(!job_dir(&roots, &job).exists());
    // Never more than the title's folder and a season folder.
    let three = import_job(&roots, "A/B/C/Film.mkv", 3);
    assert!(place(&roots, &three).is_err());
    assert!(!library.join("A").exists());
    // Never for a replacement.
    let mut replace = import_job(&roots, "Film.mkv", 1);
    replace.expected = Some(digest(&library.join("Film.mkv")));
    assert!(place(&roots, &replace).is_err());
    assert_eq!(
        fs::read(library.join("Film.mkv")).unwrap(),
        b"original video"
    );
}

#[test]
fn the_status_of_an_import_never_placed_reads_absent_while_its_folder_is_missing() {
    let (_area, roots, _) = fixture();
    let job = import_job(&roots, "New Film (2002)/New Film (2002).mkv", 0);
    let status = super::filesystem::receipt(&roots, &job).map(|_| ());
    let release = super::filesystem::release(&roots, &job, None).map(|_| ());
    for answer in [status, release] {
        assert_eq!(answer.unwrap_err().kind(), io::ErrorKind::NotConnected);
    }
    super::filesystem::recover(&roots).unwrap();
    assert!(!roots.libraries[0].join("New Film (2002)").exists());
}

#[test]
fn the_import_check_reads_both_roots_and_the_room_and_writes_nothing() {
    let (area, roots, existing) = fixture();
    let (_ipc, socket) = served(&roots);
    let staged = roots.staging[0].join("processed.mkv");
    let library = &roots.libraries[0];
    let check = |source: &Path, destination: &Path, bytes: u64, folders: u8| {
        ask(
            &socket,
            serde_json::json!({"operation": "checkImport", "source": source,
                "destination": destination, "bytes": bytes, "folders": folders}),
        )
    };
    let ready = serde_json::json!({"status": "ready"});
    let review = |message: &str| serde_json::json!({"status": "review", "message": message});
    let slot = library.join("New Film (2002)/New Film (2002).mkv");
    assert_eq!(check(&staged, &slot, 24, 1), ready);
    assert_eq!(
        check(
            &staged,
            &library.join("Show (2001)/Season 01/E1.mkv"),
            24,
            2
        ),
        ready
    );
    // A source outside the staging roots, a link, a destination outside the library roots or
    // below more missing folders than allowed, an occupied slot, a volume without room.
    assert_eq!(
        check(&existing.original, &slot, 24, 1),
        review("Download folder not mapped")
    );
    let link = roots.staging[0].join("linked.mkv");
    std::os::unix::fs::symlink(&staged, &link).unwrap();
    assert_eq!(check(&link, &slot, 24, 1), review("Download not readable"));
    let unavailable = review("Library folder unavailable");
    assert_eq!(
        check(&staged, &area.0.join("elsewhere/Film.mkv"), 24, 1),
        unavailable
    );
    assert_eq!(
        check(&staged, &library.join("A/B/Film.mkv"), 24, 1),
        unavailable
    );
    assert_eq!(
        check(&staged, &existing.original, 24, 0),
        review("Name in use")
    );
    assert_eq!(
        check(&staged, &slot, u64::MAX / 2, 1),
        review("Not enough space")
    );
    // A check makes no folder and no journal.
    assert!(!library.join("New Film (2002)").exists());
    assert!(!library.join(".singularr-recovery").exists());
}

#[test]
fn an_install_into_an_empty_slot_keeps_no_second_name_once_recorded() {
    use std::os::unix::fs::MetadataExt;
    let (_area, roots, _) = fixture();
    let job = import_job(&roots, "New Film (2002)/New Film (2002).mkv", 1);
    let receipt = place(&roots, &job).unwrap();
    let ready = job_dir(&roots, &job).join("ready");
    assert_eq!(fs::metadata(&job.destination).unwrap().nlink(), 1);
    assert!(!ready.exists());
    // Its status and a resend answer from the record, the download gone meanwhile: nothing is
    // copied again.
    fs::remove_file(&job.staged).unwrap();
    assert_eq!(
        super::filesystem::receipt(&roots, &job).unwrap().as_ref(),
        Some(&receipt)
    );
    assert_eq!(place(&roots, &job).unwrap(), receipt);
    assert!(!ready.exists());
    // A stop between the record and the removal of the second name: the worker's start
    // removes it.
    fs::hard_link(&job.destination, &ready).unwrap();
    super::filesystem::recover(&roots).unwrap();
    assert!(!ready.exists());
    assert_eq!(fs::metadata(&job.destination).unwrap().nlink(), 1);
    assert_eq!(
        super::filesystem::receipt(&roots, &job).unwrap().as_ref(),
        Some(&receipt)
    );
    // Deleted from the library, its bytes have no other name; its status says the file is
    // gone, a definite answer.
    fs::remove_file(&job.destination).unwrap();
    assert_eq!(
        super::filesystem::receipt(&roots, &job).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
}

#[test]
fn a_remount_after_folder_creation_holds_the_job_before_staging() {
    let (_area, roots, _) = fixture();
    let job = import_job(&roots, "New Film (2002)/New Film (2002).mkv", 1);
    let dir = job_dir(&roots, &job);
    super::filesystem::look_after_folders(Box::new(|roots, request| {
        super::filesystem::simulate_remount(Some(&job_dir(roots, request)));
    }));
    let refusal = place(&roots, &job).unwrap_err();
    assert_eq!(refusal.kind(), io::ErrorKind::InvalidInput);
    assert_eq!(refusal.to_string(), super::JOURNAL_MISMATCH);
    assert_ne!(refusal.to_string(), super::MOUNT_MISMATCH);
    assert!(dir.join("intent.json").exists());
    for name in ["output.tmp", "ready", "placed"] {
        assert!(!dir.join(name).exists());
    }
    assert!(!job.destination.exists());
    assert_eq!(digest(&job.staged), job.output);

    // Restart with the mismatch still present. The private temporary and
    // the journal must survive. A retry with existing folders also refuses.
    let partial = dir.join("output.tmp");
    fs::write(&partial, b"pending").unwrap();
    super::filesystem::recover(&roots).unwrap();
    assert_eq!(fs::read(&partial).unwrap(), b"pending");
    assert_eq!(
        place(&roots, &job).unwrap_err().to_string(),
        super::JOURNAL_MISMATCH
    );
    assert!(!job.destination.exists());
    // When the job still shares the root handle's mount, the reopened
    // destination alone can differ. Neither case may discard the temporary.
    super::filesystem::simulate_remount(job.destination.parent());
    super::filesystem::recover(&roots).unwrap();
    assert_eq!(fs::read(&partial).unwrap(), b"pending");
    super::filesystem::simulate_remount(None);
    super::filesystem::recover(&roots).unwrap();
    assert!(!partial.exists());
    assert!(!job.destination.exists());
    let receipt = place(&roots, &job).unwrap();
    assert_eq!(digest(&job.destination), job.output);
    assert_eq!(place(&roots, &job).unwrap(), receipt);
}

#[test]
fn recovery_cannot_start_another_import_on_a_replacement_root() {
    let (area, roots, _) = fixture();
    let job = import_job(&roots, "New Film (2002)/New Film (2002).mkv", 1);
    let dir = job_dir(&roots, &job);
    let receipt = place(&roots, &job).unwrap();
    fs::remove_file(dir.join("placed")).unwrap();
    fs::hard_link(&job.destination, dir.join("ready")).unwrap();
    let library = &roots.libraries[0];
    let saved = area.0.join("held");
    let hold = saved.clone();
    super::filesystem::look_after_folders(Box::new(move |roots, request| {
        // Recovery already saw publication. Swap the library for an empty
        // tree with the same relative path while the download still exists.
        fs::rename(&roots.libraries[0], &hold).unwrap();
        fs::create_dir_all(request.destination.parent().unwrap()).unwrap();
    }));
    super::filesystem::recover(&roots).unwrap();
    assert!(saved.exists());
    assert!(!job.destination.exists());
    assert!(!library.join(".singularr-recovery").exists());
    assert_eq!(digest(&job.staged), job.output);
    fs::rename(library, area.0.join("replacement")).unwrap();
    fs::rename(saved, library).unwrap();
    assert!(!dir.join("placed").exists());
    super::filesystem::recover(&roots).unwrap();
    assert_eq!(
        super::filesystem::receipt(&roots, &job).unwrap(),
        Some(receipt)
    );
}

#[test]
fn a_status_read_while_the_folders_are_made_answers_pending() {
    let (_area, roots, _) = fixture();
    let (_ipc, socket) = served(&roots);
    let job = import_job(&roots, "New Film (2002)/New Film (2002).mkv", 1);
    let wire = serde_json::json!({"operation": "status", "placement": job});
    super::filesystem::look_after_folders(Box::new(move |roots, request| {
        // The job is locked from its first folder to its record: the copy is under way.
        assert_eq!(super::filesystem::receipt(roots, request).unwrap(), None);
        assert_eq!(ask(&socket, wire), serde_json::json!({"status": "pending"}));
    }));
    let receipt = place(&roots, &job).unwrap();
    assert_eq!(
        super::filesystem::receipt(&roots, &job).unwrap(),
        Some(receipt)
    );
}

#[test]
fn a_place_sent_again_while_the_first_runs_answers_pending_and_places_one_file() {
    let (_area, roots, _) = fixture();
    let (_ipc, socket) = served(&roots);
    let job = import_job(&roots, "New Film (2002)/New Film (2002).mkv", 1);
    let wire = serde_json::json!({"operation": "place", "placement": job});
    super::filesystem::look_after_folders(Box::new(move |roots, request| {
        // A resend while the copy runs: the same intent waits for the first.
        assert_eq!(
            place(roots, request).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(ask(&socket, wire), serde_json::json!({"status": "pending"}));
    }));
    let receipt = place(&roots, &job).unwrap();
    assert_eq!(digest(&job.destination), job.output);
    let library = &roots.libraries[0];
    let title = library.join("New Film (2002)");
    assert_eq!(fs::read_dir(&title).unwrap().count(), 1, "one file");
    let jobs = fs::read_dir(library.join(".singularr-recovery"))
        .unwrap()
        .count();
    assert_eq!(jobs, 1, "one job");
    assert_eq!(place(&roots, &job).unwrap(), receipt);
}

#[test]
fn a_place_that_makes_its_folders_takes_its_job_lock_once() {
    let (_area, roots, _) = fixture();
    let job = import_job(&roots, "New Film (2002)/New Film (2002).mkv", 1);
    assert!(!roots.libraries[0].join("New Film (2002)").exists());
    super::filesystem::locks_taken();
    place(&roots, &job).unwrap();
    // The lock taken before the first folder holds to the record: never dropped and taken again.
    assert_eq!(super::filesystem::locks_taken(), 1);
}

#[test]
fn a_ping_answers_while_four_connections_send_nothing() {
    let (_area, roots, _) = fixture();
    let (_ipc, socket) = served(&roots);
    let silent: Vec<_> = (0..4)
        .map(|_| std::os::unix::net::UnixStream::connect(&socket).unwrap())
        .collect();
    std::thread::sleep(std::time::Duration::from_millis(200));
    super::socket::ping(&socket).unwrap();
    // An import check and a status read have their own turn too.
    let staged = roots.staging[0].join("processed.mkv");
    let slot = roots.libraries[0].join("New Film (2002)/New Film (2002).mkv");
    super::socket::check_import(&socket, staged, slot, 24, 1, Method::Copy).unwrap();
    let never = import_job(&roots, "Other (2003)/Other (2003).mkv", 0);
    assert_eq!(
        super::socket::receipt(&socket, &never).unwrap_err().kind(),
        io::ErrorKind::NotConnected
    );
    drop(silent);
}

/// The process's umask, set back when dropped.
struct Umask(rustix::fs::Mode);

impl Drop for Umask {
    fn drop(&mut self) {
        rustix::process::umask(self.0);
    }
}

#[test]
fn a_made_folder_has_the_worker_s_group_and_its_parent_s_openness_whatever_the_umask() {
    use std::os::unix::fs::MetadataExt;
    let (_area, roots, _) = fixture();
    let library = &roots.libraries[0];
    let group = rustix::process::getegid().as_raw();
    let made = |path: &Path| {
        let m = fs::metadata(path).unwrap();
        (m.mode() & 0o7777, m.gid())
    };
    // Under umask 077, set back after.
    {
        let _umask = Umask(rustix::process::umask(rustix::fs::Mode::from_raw_mode(
            0o077,
        )));
        let job = import_job(&roots, "Show (2001)/Season 01/Show - S01E01.mkv", 2);
        place(&roots, &job).unwrap();
    }
    for folder in ["Show (2001)", "Show (2001)/Season 01"] {
        assert_eq!(made(&library.join(folder)), (0o750, group), "{folder}");
    }
    // Below a folder kept with setgid, the made folder keeps the bit; when that folder is of
    // another group (where the test may give it one), the made one takes the worker's.
    let shared = library.join("Shared");
    fs::create_dir(&shared).unwrap();
    let other = rustix::fs::chown(
        shared.as_path(),
        None,
        Some(rustix::fs::Gid::from_raw(group + 1)),
    )
    .is_ok();
    fs::set_permissions(&shared, fs::Permissions::from_mode(0o2770)).unwrap();
    let job = import_job(&roots, "Shared/Film (2002)/Film (2002).mkv", 1);
    place(&roots, &job).unwrap();
    // Its group may write where it is the parent's too.
    let mode = if other { 0o2750 } else { 0o2770 };
    assert_eq!(
        made(&shared.join("Film (2002)")),
        (mode, group),
        "parent of another group: {other}"
    );
}

/// New folders and files are as open as the folder they go into: a media server that is neither
/// the worker nor of its group reads them where it reads the rest, and nowhere else.
#[test]
fn new_folders_and_files_are_as_open_as_the_library_they_go_into() {
    use std::os::unix::fs::MetadataExt;
    for (library, folder, file) in [
        (0o700, 0o750, 0o640),
        (0o750, 0o750, 0o640),
        (0o755, 0o755, 0o644),
        (0o2775, 0o2775, 0o664),
        (0o2770, 0o2770, 0o660),
        (0o751, 0o751, 0o640),
        (0o777, 0o775, 0o664),
    ] {
        let (_area, roots, _) = fixture();
        let root = &roots.libraries[0];
        rustix::fs::chown(root.as_path(), None, Some(rustix::process::getegid())).unwrap();
        fs::set_permissions(root, fs::Permissions::from_mode(library)).unwrap();
        let mode = |path: &Path| fs::metadata(path).unwrap().mode() & 0o7777;
        let job = import_job(&roots, "Show (2001)/Season 01/Show - S01E01.mkv", 2);
        place(&roots, &job).unwrap();
        for made in ["Show (2001)", "Show (2001)/Season 01"] {
            assert_eq!(mode(&root.join(made)), folder, "{made} in {library:o}");
        }
        assert_eq!(mode(&job.destination), file, "a file in {library:o}");
    }
}

#[test]
fn an_import_makes_no_folder_through_a_parent_a_link_or_the_journal_s_name() {
    let (area, roots, _) = fixture();
    let (_ipc, socket) = served(&roots);
    let library = &roots.libraries[0];
    let staged = roots.staging[0].join("processed.mkv");
    let check = |destination: &Path| {
        ask(
            &socket,
            serde_json::json!({"operation": "checkImport", "source": staged,
                "destination": destination, "bytes": 24, "folders": 1}),
        )
    };
    let review = |message: &str| serde_json::json!({"status": "review", "message": message});
    let outside = area.0.join("outside");
    fs::create_dir(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, library.join("Linked (2002)")).unwrap();
    for below in [
        "../outside/Film (2002)/Film (2002).mkv",
        "Linked (2002)/Film (2002)/Film (2002).mkv",
        ".singularr-recovery/Film (2002).mkv",
        "Film (2002)/.singularr-recovery",
    ] {
        let job = import_job(&roots, below, 1);
        assert_eq!(
            check(&job.destination),
            review("Library folder unavailable"),
            "{below}"
        );
        assert!(place(&roots, &job).is_err(), "{below}");
    }
    // Nothing made outside the library, through the link, or above a slot of the journal's name.
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
    assert!(!library.join("Film (2002)").exists());
    // A slot that is a link to nothing: in use, and nothing is written at its target.
    let target = area.0.join("target.mkv");
    fs::create_dir(library.join("Dangling (2002)")).unwrap();
    let slot = library.join("Dangling (2002)/Dangling (2002).mkv");
    std::os::unix::fs::symlink(&target, &slot).unwrap();
    assert_eq!(check(&slot), review("Name in use"));
    let job = import_job(&roots, "Dangling (2002)/Dangling (2002).mkv", 1);
    assert!(place(&roots, &job).is_err());
    assert!(!target.exists());
    assert!(slot.is_symlink());
}

/// A Place sent on a thread of its own: its answer once the worker gives it.
fn sent(socket: &Path, job: &Placement) -> std::thread::JoinHandle<io::Result<Receipt>> {
    let (socket, job) = (socket.to_path_buf(), job.clone());
    std::thread::spawn(move || super::socket::submit(&socket, &job))
}

fn wait_for_placement(what: &str, mut ready: impl FnMut() -> bool) {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !ready() {
        assert!(
            std::time::Instant::now() < until,
            "timed out waiting for {what}"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

// A newly submitted intent may still be absent until the worker has read it.
fn wait_for_pending(socket: &Path, job: &Placement) {
    wait_for_placement(
        "the worker to take the intent",
        || match super::socket::receipt(socket, job) {
            Ok(None) => true,
            Err(e) if e.kind() == io::ErrorKind::NotConnected => false,
            other => panic!(
                "expected a pending intent for {:?}, got {other:?}",
                job.destination
            ),
        },
    );
}

#[test]
fn a_place_queued_behind_four_copies_reads_pending_while_reads_answer() {
    let (_area, roots, _) = fixture();
    let (_ipc, socket) = served(&roots);
    // Four copies in hand that do not end, a fifth Place queued behind them.
    super::socket::hold_writers(&socket, true);
    let jobs: Vec<Placement> = (0..5)
        .map(|n| import_job(&roots, &format!("Film {n} (2002)/Film {n} (2002).mkv"), 1))
        .collect();
    let answers: Vec<_> = jobs.iter().map(|job| sent(&socket, job)).collect();
    for job in &jobs {
        wait_for_pending(&socket, job);
    }
    // A ping, an import check and a status read have their own turn meanwhile.
    super::socket::ping(&socket).unwrap();
    let staged = roots.staging[0].join("processed.mkv");
    let slot = roots.libraries[0].join("New Film (2002)/New Film (2002).mkv");
    super::socket::check_import(&socket, staged, slot, 24, 1, Method::Copy).unwrap();
    let never = import_job(&roots, "Other (2003)/Other (2003).mkv", 0);
    assert_eq!(
        super::socket::receipt(&socket, &never).unwrap_err().kind(),
        io::ErrorKind::NotConnected
    );
    // The copies go on: each is placed once and read so.
    super::socket::hold_writers(&socket, false);
    for (job, answer) in jobs.iter().zip(answers) {
        let receipt = answer.join().unwrap().unwrap();
        assert_eq!(super::socket::receipt(&socket, job).unwrap(), Some(receipt));
    }
}

#[test]
fn with_the_writers_queue_full_a_ping_answers_and_only_unread_connections_count() {
    let (_area, roots, _) = fixture();
    let (_ipc, socket) = served(&roots);
    // Keep the previous 84-write burst. Four writers hold their copies and
    // the remaining eighty wait. No other connection waits for a queue slot.
    super::socket::hold_writers(&socket, true);
    let jobs: Vec<_> = (0..84)
        .map(|n| import_job(&roots, &format!("Film {n} (2002)/Film {n} (2002).mkv"), 1))
        .collect();
    let mut answers = Vec::new();
    for (i, job) in jobs.iter().enumerate() {
        answers.push(sent(&socket, job));
        wait_for_pending(&socket, job);
        if i == 3 {
            wait_for_placement("four held writers", || {
                super::socket::writers_held(&socket) == 4
            });
        }
    }
    let extra = import_job(&roots, "Extra (2004)/Extra (2004).mkv", 1);
    for job in [&extra, &jobs[0]] {
        let refused = sent(&socket, job);
        wait_for_placement("the excess connection to close", || refused.is_finished());
        assert!(refused.join().unwrap().is_err());
    }
    // A refused duplicate cannot cancel the first caller's pending status.
    assert_eq!(super::socket::receipt(&socket, &jobs[0]).unwrap(), None);
    assert_eq!(
        super::socket::receipt(&socket, &extra).unwrap_err().kind(),
        io::ErrorKind::NotConnected
    );
    assert!(!job_dir(&roots, &extra).exists());
    super::socket::ping(&socket).unwrap();
    // Sixty-four connections that send nothing: the next one is closed unread, until one of
    // them ends.
    let silent: Vec<_> = (0..64)
        .map(|_| std::os::unix::net::UnixStream::connect(&socket).unwrap())
        .collect();
    wait_for_placement("the unread connection limit", || {
        super::socket::ping(&socket).is_err()
    });
    drop(silent);
    wait_for_placement("a free reader", || super::socket::ping(&socket).is_ok());
    super::socket::hold_writers(&socket, false);
    for (job, answer) in jobs.iter().zip(answers) {
        let receipt = answer.join().unwrap().unwrap();
        assert_eq!(super::socket::receipt(&socket, job).unwrap(), Some(receipt));
    }
    let placed = super::socket::submit(&socket, &extra).unwrap();
    assert_eq!(
        super::socket::receipt(&socket, &extra).unwrap(),
        Some(placed)
    );
}

#[test]
fn a_request_sent_a_byte_at_a_time_is_closed_at_its_deadline_while_a_ping_answers() {
    use std::io::{Read, Write};
    let (_area, roots, _) = fixture();
    let (_ipc, socket) = served(&roots);
    let started = std::time::Instant::now();
    let mut slow = std::os::unix::net::UnixStream::connect(&socket).unwrap();
    slow.set_read_timeout(Some(std::time::Duration::from_secs(1)))
        .unwrap();
    // A byte a second, never a newline, until the worker closes the connection.
    let dribble = std::thread::spawn(move || {
        let mut answer = [0u8; 64];
        for _ in 0..16 {
            if slow.write_all(b" ").is_err() {
                return Some(started.elapsed());
            }
            match slow.read(&mut answer) {
                Ok(0) => return Some(started.elapsed()),
                Ok(_) => return None,
                Err(_) => {}
            }
        }
        None
    });
    std::thread::sleep(std::time::Duration::from_secs(2));
    super::socket::ping(&socket).unwrap();
    let closed = dribble.join().unwrap().expect("closed by the worker");
    assert!(
        closed < std::time::Duration::from_secs(13),
        "closed after {closed:?}"
    );
}

#[test]
fn a_status_for_a_destination_under_no_library_root_is_a_definite_answer() {
    let (area, roots, _) = fixture();
    let (_ipc, socket) = served(&roots);
    let mut job = import_job(&roots, "Film (2002)/Film (2002).mkv", 0);
    let elsewhere = area.0.join("elsewhere/Film (2002).mkv");
    job.original = elsewhere.clone();
    job.destination = elsewhere;
    let answer = ask(
        &socket,
        serde_json::json!({"operation": "status", "placement": job}),
    );
    assert_eq!(answer["status"], "review", "{answer}");
    assert_eq!(
        super::socket::receipt(&socket, &job).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
}

#[test]
fn a_status_not_read_for_a_reason_that_may_pass_answers_unread_in_the_worker_s_words() {
    let (_area, roots, _) = fixture();
    let (_ipc, socket) = served(&roots);
    let job = import_job(&roots, "New Film (2002)/New Film (2002).mkv", 1);
    place(&roots, &job).unwrap();
    super::filesystem::UNREADABLE.lock().unwrap().push(job.id);
    let answer = ask(
        &socket,
        serde_json::json!({"operation": "status", "placement": job}),
    );
    // Neither settled nor refused: the worker's words go with it.
    assert_eq!(answer["status"], "unread", "{answer}");
    assert!(
        answer["message"]
            .as_str()
            .is_some_and(|m| m.contains("Input/output error")),
        "{answer}"
    );
    let unread = super::socket::receipt(&socket, &job).unwrap_err();
    assert!(
        !matches!(
            unread.kind(),
            io::ErrorKind::NotConnected | io::ErrorKind::InvalidData
        ),
        "{unread}"
    );
    assert!(
        unread.to_string().contains("Input/output error"),
        "{unread}"
    );
}

#[test]
fn a_failed_removal_of_the_second_name_after_the_record_still_answers_the_receipt() {
    use std::os::unix::fs::MetadataExt;
    let (_area, roots, _) = fixture();
    let job = import_job(&roots, "New Film (2002)/New Film (2002).mkv", 1);
    super::filesystem::fail_next_drop();
    let receipt = place(&roots, &job).unwrap();
    let ready = job_dir(&roots, &job).join("ready");
    assert!(ready.exists());
    assert_eq!(
        super::filesystem::receipt(&roots, &job).unwrap().as_ref(),
        Some(&receipt)
    );
    // The worker's next start removes the second name.
    super::filesystem::recover(&roots).unwrap();
    assert!(!ready.exists());
    assert_eq!(fs::metadata(&job.destination).unwrap().nlink(), 1);
    assert_eq!(
        super::filesystem::receipt(&roots, &job).unwrap(),
        Some(receipt)
    );
}

#[test]
fn a_place_sent_again_after_its_record_removes_a_second_name_left_behind() {
    use std::os::unix::fs::MetadataExt;
    let (_area, roots, _) = fixture();
    let job = import_job(&roots, "New Film (2002)/New Film (2002).mkv", 1);
    let receipt = place(&roots, &job).unwrap();
    let ready = job_dir(&roots, &job).join("ready");
    fs::hard_link(&job.destination, &ready).unwrap();
    assert_eq!(place(&roots, &job).unwrap(), receipt);
    assert!(!ready.exists());
    assert_eq!(fs::metadata(&job.destination).unwrap().nlink(), 1);
}

#[test]
fn a_slot_filled_between_its_check_and_the_link_is_never_replaced() {
    let (_area, roots, _) = fixture();
    let job = import_job(&roots, "New Film (2002)/New Film (2002).mkv", 1);
    super::filesystem::look_before_link(Box::new(|_, request| {
        fs::write(&request.destination, b"a file of the owner's").unwrap();
    }));
    let refused = place(&roots, &job).unwrap_err();
    assert_eq!(refused.kind(), io::ErrorKind::AlreadyExists, "{refused}");
    assert_eq!(
        fs::read(&job.destination).unwrap(),
        b"a file of the owner's"
    );
    // The copy it could not link has no other name: the journal keeps none of it.
    let ready = job_dir(&roots, &job).join("ready");
    assert!(!ready.exists(), "{}", ready.display());
}

#[test]
fn a_failed_link_keeps_a_copy_that_already_has_another_name() {
    use std::os::unix::fs::MetadataExt;
    let (_area, roots, _) = fixture();
    let job = import_job(&roots, "New Film (2002)/New Film (2002).mkv", 1);
    super::filesystem::look_before_link(Box::new(|roots, request| {
        fs::hard_link(job_dir(roots, request).join("ready"), &request.destination).unwrap();
    }));
    let refused = place(&roots, &job).unwrap_err();
    assert_eq!(refused.kind(), io::ErrorKind::AlreadyExists, "{refused}");
    let ready = job_dir(&roots, &job).join("ready");
    assert!(ready.exists(), "a second name must keep the journal copy");
    assert_eq!(fs::metadata(&ready).unwrap().nlink(), 2);
    assert_eq!(digest(&ready), job.output);
}

#[test]
fn an_import_check_refuses_a_real_mount_inside_the_library() {
    use std::os::unix::fs::MetadataExt;
    let (_area, mut roots, job) = fixture();
    assert_ne!(
        fs::metadata("/").unwrap().dev(),
        fs::metadata("/proc").unwrap().dev()
    );
    roots.libraries = vec![PathBuf::from("/")];
    let slot = Path::new("/proc/Film.mkv");
    let refused = super::filesystem::check_import(&roots, &job.staged, slot, 24, 0, Method::Copy)
        .unwrap_err();
    assert_eq!(refused.kind(), io::ErrorKind::InvalidInput);
    assert_eq!(
        refused.to_string(),
        "Library folder is on another mount. Add that mount as a separate library root."
    );
}

#[test]
fn an_accept_that_fails_ends_no_later_connection() {
    let (_area, roots, _) = fixture();
    let (_ipc, socket) = served(&roots);
    super::socket::ping(&socket).unwrap();
    // The next accept fails, as at the open-file limit: that connection is closed unread.
    super::socket::fail_next_accept(&socket);
    assert!(super::socket::ping(&socket).is_err());
    // The worker serves on.
    super::socket::ping(&socket).unwrap();
    let staged = roots.staging[0].join("processed.mkv");
    let slot = roots.libraries[0].join("New Film (2002)/New Film (2002).mkv");
    super::socket::check_import(&socket, staged, slot, 24, 1, Method::Copy).unwrap();
}

#[test]
fn a_place_whose_download_is_gone_names_the_download_in_its_refusal() {
    let (_area, roots, _) = fixture();
    let job = import_job(&roots, "New Film (2002)/New Film (2002).mkv", 1);
    fs::remove_file(&job.staged).unwrap();
    let refused = place(&roots, &job).unwrap_err().to_string();
    assert!(refused.starts_with("Source unreadable"), "{refused}");
    assert!(!job.destination.exists());
}

/// An import placed as a hard link: `import_job`, one more name of the download's file.
fn link_job(roots: &WriterRoots, below: &str, folders: u8) -> Placement {
    let mut wire = serde_json::to_value(import_job(roots, below, folders)).unwrap();
    assert!(
        wire.get("link").is_none(),
        "a copy's intent stays as it was"
    );
    wire["link"] = true.into();
    serde_json::from_value(wire).unwrap()
}

/// What a client sees of its download's file: the inode, its names, owner, mode and bytes.
fn seen(path: &Path) -> (u64, u64, u32, u32, u32, Vec<u8>) {
    use std::os::unix::fs::MetadataExt;
    let m = fs::metadata(path).unwrap();
    (
        m.ino(),
        m.nlink(),
        m.uid(),
        m.gid(),
        m.mode() & 0o7777,
        fs::read(path).unwrap(),
    )
}

#[test]
fn a_hard_linked_import_is_the_download_s_file_and_changes_nothing_of_it() {
    let (_area, roots, _) = fixture();
    let staged = roots.staging[0].join("processed.mkv");
    fs::set_permissions(&staged, fs::Permissions::from_mode(0o604)).unwrap();
    let before = seen(&staged);
    let job = link_job(&roots, "New Film (2002)/New Film (2002).mkv", 1);
    let receipt = place(&roots, &job).unwrap();
    let after = seen(&staged);
    assert_eq!(after.1, 2, "the download's name and the library's");
    assert_eq!(
        (after.0, after.2, after.3, after.4, &after.5),
        (before.0, before.2, before.3, before.4, &before.5)
    );
    assert_eq!(seen(&job.destination), after);
    assert!(!job_dir(&roots, &job).join("ready").exists());
    assert_eq!(place(&roots, &job).unwrap(), receipt);
    // The client removes its download: the library's name keeps the bytes and the receipt holds.
    fs::remove_file(&staged).unwrap();
    assert_eq!(digest(&job.destination), job.output);
    assert_eq!(
        super::filesystem::receipt(&roots, &job).unwrap(),
        Some(receipt)
    );
}

#[test]
fn a_hard_linked_replacement_keeps_its_original_and_is_taken_back_without_the_download() {
    let (_area, roots, mut job) = fixture();
    job.link = true;
    let before = seen(&job.staged);
    let original = fs::read(&job.original).unwrap();
    place(&roots, &job).unwrap();
    let after = seen(&job.staged);
    assert_eq!(
        (after.0, after.4),
        (before.0, before.4),
        "its mode is its own"
    );
    assert_eq!(seen(&job.destination).0, before.0);
    assert_eq!(
        fs::read(job_dir(&roots, &job).join("original")).unwrap(),
        original
    );
    super::filesystem::undo(&roots, &job, None, true).unwrap();
    assert_eq!(fs::read(&job.original).unwrap(), original);
    assert_eq!(seen(&job.staged).5, before.5);
    // The release drops the journal's names, never the download's.
    super::filesystem::release(&roots, &job, None).unwrap();
    assert_eq!(seen(&job.staged), before);
}

#[test]
fn a_hard_link_not_placed_leaves_the_download_one_name() {
    let (_area, roots, _) = fixture();
    let staged = roots.staging[0].join("processed.mkv");
    let before = seen(&staged);
    let job = link_job(&roots, "New Film (2002)/New Film (2002).mkv", 1);
    super::filesystem::look_before_link(Box::new(|_, request| {
        fs::write(&request.destination, b"a file of the owner's").unwrap();
    }));
    place(&roots, &job).unwrap_err();
    assert_eq!(seen(&staged), before);
    // A stop after the journal's name was made: the worker's start removes it.
    fs::remove_file(&job.destination).unwrap();
    let ready = job_dir(&roots, &job).join("ready");
    fs::hard_link(&staged, &ready).unwrap();
    super::filesystem::recover(&roots).unwrap();
    assert!(!ready.exists());
    assert_eq!(seen(&staged), before);
    // The download is gone meanwhile: the journal's name is the last one, and stays.
    fs::hard_link(&staged, &ready).unwrap();
    fs::remove_file(&staged).unwrap();
    super::filesystem::recover(&roots).unwrap();
    assert_eq!(digest(&ready), job.output);
    place(&roots, &job).unwrap();
    assert_eq!(digest(&job.destination), job.output);
}

#[test]
fn a_hard_link_across_mounts_is_refused_before_and_by_the_placement_and_never_copied() {
    use std::os::unix::fs::MetadataExt;
    let (_area, mut roots, _) = fixture();
    assert_ne!(
        fs::metadata(&roots.libraries[0]).unwrap().dev(),
        fs::metadata("/proc").unwrap().dev()
    );
    let mut job = link_job(&roots, "New Film (2002)/New Film (2002).mkv", 1);
    roots.staging = vec![PathBuf::from("/proc")];
    job.staged = PathBuf::from("/proc/version");
    let check = |method: Method| {
        super::filesystem::check_import(&roots, &job.staged, &job.destination, 24, 1, method)
    };
    check(Method::Copy).unwrap();
    let refused = check(Method::Hardlink).unwrap_err();
    assert_eq!(refused.kind(), io::ErrorKind::InvalidInput);
    assert_eq!(refused.to_string(), LINK_MOUNT);
    assert_eq!(place(&roots, &job).unwrap_err().to_string(), LINK_MOUNT);
    assert!(!job.destination.exists());
    assert!(!job_dir(&roots, &job).join("ready").exists());
    // Only an import is placed so.
    job.mode = Destination::CopyToFolder;
    assert!(place(&roots, &job).is_err());
}

#[test]
fn only_the_check_of_a_copy_asks_for_room_on_one_mount() {
    let (_area, roots, _) = fixture();
    let (_ipc, socket) = served(&roots);
    let staged = roots.staging[0].join("processed.mkv");
    let slot = roots.libraries[0].join("New Film (2002)/New Film (2002).mkv");
    let check = |method: Method| {
        super::socket::check_import(
            &socket,
            staged.clone(),
            slot.clone(),
            u64::MAX / 2,
            1,
            method,
        )
    };
    assert_eq!(
        check(Method::Copy).unwrap_err().to_string(),
        "Not enough space"
    );
    for without in [Method::Hardlink, Method::Symlink, Method::Move] {
        check(without).unwrap();
    }
}
