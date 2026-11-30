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
fn missing_file_recovery_can_only_publish_into_a_vacant_name() {
    let (_area, roots, mut job) = fixture();
    job.expected = None;
    assert!(place(&roots, &job).is_err());
    assert_eq!(fs::read(&job.original).unwrap(), b"original video");
    fs::remove_file(&job.original).unwrap();
    place(&roots, &job).unwrap();
    assert_eq!(digest(&job.destination), job.output);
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
