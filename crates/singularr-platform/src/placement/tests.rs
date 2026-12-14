use super::*;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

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
        assert!(super::filesystem::release(&roots, &job).is_err());
        place(&roots, &job).unwrap();
        let journal = roots.libraries[0]
            .join(".singularr-recovery")
            .join(job.id.to_string());
        let backup = journal.join("original");
        assert_eq!(digest(&backup), *job.expected.as_ref().unwrap());
        let freed = super::filesystem::release(&roots, &job).unwrap();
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
        assert_eq!(super::filesystem::release(&roots, &job).unwrap(), 0);
        assert_eq!(digest(&job.destination), job.output);
    }
    // A library file changed since the placement keeps everything for review.
    let (_area, roots, job) = fixture();
    place(&roots, &job).unwrap();
    fs::rename(&job.destination, job.destination.with_extension("moved")).unwrap();
    fs::write(&job.destination, b"a later download").unwrap();
    let error = super::filesystem::release(&roots, &job).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    let kept = roots.libraries[0]
        .join(".singularr-recovery")
        .join(job.id.to_string())
        .join("original");
    assert_eq!(digest(&kept), *job.expected.as_ref().unwrap());
    assert_eq!(fs::read(&job.destination).unwrap(), b"a later download");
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
        super::filesystem::release(&roots, &job).unwrap(),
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
