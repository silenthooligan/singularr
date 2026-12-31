//! An original brought back, and a kept one removed, after another tool changed the library's file:
//! re-encoded, renamed, upgraded again or gone. And the check of what is kept.
use super::*;
use crate::placement::filesystem::{KEPT_CHANGED, KEPT_GONE, intact, recover, release, undo};
use std::io::ErrorKind::{InvalidData, NotConnected, WouldBlock};
use std::os::unix::fs::MetadataExt;

/// The file as the app reads it.
fn standing(path: &Path) -> Standing {
    let file = File::open(path).unwrap();
    Standing {
        path: path.to_path_buf(),
        bytes: file.metadata().unwrap().len(),
        print: sampled_print(&file).unwrap(),
    }
}

/// What a transcoder does: a new file, then its name in the old one's place.
fn encoded(at: &Path, bytes: &[u8]) -> Standing {
    let partial = at.with_extension("partial");
    fs::write(&partial, bytes).unwrap();
    fs::rename(&partial, at).unwrap();
    standing(at)
}

fn original(job: &Placement) -> Content {
    job.expected.clone().unwrap()
}

#[test]
fn an_original_comes_back_in_place_of_whatever_stands_there() {
    for (name, renamed) in [
        ("Film.mkv", false),
        ("Film [1080p].mkv", false),
        ("Film [1080p] [hevc].mkv", true),
        ("Film.mkv", true),
    ] {
        let (_area, roots, mut job) = fixture();
        if name != "Film.mkv" || renamed {
            job.destination = job.original.with_file_name("Film [1080p].mkv");
        }
        place(&roots, &job).unwrap();
        // Another tool re-encodes it, and may give it another name: the original's own too.
        let now = job.original.with_file_name(name);
        if renamed {
            fs::remove_file(&job.destination).unwrap();
        }
        let seen = encoded(&now, b"re-encoded");
        // Without the file the app saw, a changed one stops it.
        if !renamed {
            let no = undo(&roots, &job, None, true).unwrap_err();
            assert_eq!(no.kind(), InvalidData);
        }
        undo(&roots, &job, Some(&seen), true).unwrap();
        let kept = journal_of(&roots, &job);
        assert_eq!(digest(&job.original), original(&job));
        assert!(now == job.original || !now.exists());
        assert_eq!(fs::read(kept.join("removed")).unwrap(), b"re-encoded");
        assert_eq!(digest(&kept.join("ready")), job.output);
        // Asked again, and at the worker's next start, nothing moves.
        undo(&roots, &job, Some(&seen), true).unwrap();
        recover(&roots).unwrap();
        assert_eq!(digest(&job.original), original(&job));
        // Both files that were aside go with the release.
        let freed = release(&roots, &job, None).unwrap();
        assert_eq!(freed, job.output.bytes + 10);
        assert!(!kept.join("removed").exists() && !kept.join("ready").exists());
        assert_eq!(digest(&job.original), original(&job));
    }
}

#[test]
fn an_original_comes_back_to_an_empty_place() {
    let (_area, roots, mut job) = fixture();
    job.destination = job.original.with_file_name("Film [1080p].mkv");
    place(&roots, &job).unwrap();
    fs::remove_file(&job.destination).unwrap();
    undo(&roots, &job, None, true).unwrap();
    assert_eq!(digest(&job.original), original(&job));
    assert!(!journal_of(&roots, &job).join("removed").exists());
}

#[test]
fn an_original_comes_back_to_a_title_folder_that_is_gone() {
    let (_area, roots, mut job) = fixture();
    let folder = roots.libraries[0].join("Film (2019)");
    fs::create_dir(&folder).unwrap();
    fs::rename(&job.original, folder.join("Film.mkv")).unwrap();
    job.original = folder.join("Film.mkv");
    job.destination = folder.join("Film [1080p].mkv");
    place(&roots, &job).unwrap();
    fs::remove_dir_all(&folder).unwrap();
    intact(&roots, &job).unwrap();
    assert!(release(&roots, &job, None).is_err());
    undo(&roots, &job, None, true).unwrap();
    assert_eq!(digest(&job.original), original(&job));
    // Gone again, with the original: the kept replacement stays for lack of any other.
    fs::remove_dir_all(&folder).unwrap();
    assert!(release(&roots, &job, None).is_err());
    intact(&roots, &job).unwrap();
}

#[test]
fn a_file_that_changed_since_the_app_read_it_or_another_s_name_stops_the_way_back() {
    let (_area, roots, job) = fixture();
    place(&roots, &job).unwrap();
    let seen = encoded(&job.destination, b"re-encoded");
    fs::write(&job.destination, b"re-encoded again").unwrap();
    let no = undo(&roots, &job, Some(&seen), true).unwrap_err();
    assert_eq!(no.kind(), InvalidData);
    fs::remove_file(&job.destination).unwrap();
    let no = undo(&roots, &job, Some(&seen), true).unwrap_err();
    assert_eq!(no.kind(), InvalidData);
    assert!(!journal_of(&roots, &job).join("undoing").exists());

    // The original's name belongs to another file than the one that makes way.
    let (_area, roots, mut job) = fixture();
    job.destination = job.original.with_file_name("Film [1080p].mkv");
    place(&roots, &job).unwrap();
    let seen = encoded(&job.destination, b"re-encoded");
    fs::write(&job.original, b"another film").unwrap();
    let no = undo(&roots, &job, Some(&seen), true).unwrap_err();
    assert_eq!(no.kind(), InvalidData);
    assert_eq!(fs::read(&job.original).unwrap(), b"another film");
    assert_eq!(fs::read(&job.destination).unwrap(), b"re-encoded");
    // Outside the worker's libraries it touches nothing.
    let outside = roots.staging[0].join("Film.mkv");
    fs::write(&outside, b"re-encoded").unwrap();
    assert!(undo(&roots, &job, Some(&standing(&outside)), true).is_err());
    assert!(outside.exists());
}

#[test]
fn a_way_back_past_a_re_encoded_file_survives_a_stop_at_each_step() {
    for step in 0..3 {
        for start in [true, false] {
            let (_area, roots, mut job) = fixture();
            job.destination = job.original.with_file_name("Film [1080p].mkv");
            place(&roots, &job).unwrap();
            fs::remove_file(&job.destination).unwrap();
            let now = job.original.with_file_name("Film [hevc].mkv");
            encoded(&now, b"re-encoded");
            let kept = journal_of(&roots, &job);
            let inode = fs::metadata(&now).unwrap().ino();
            let record = serde_json::json!({"file": [now, inode]});
            fs::write(kept.join("undoing"), record.to_string()).unwrap();
            if step > 0 {
                fs::rename(&now, kept.join("removed")).unwrap();
            }
            if step > 1 {
                fs::hard_link(kept.join("original"), &job.original).unwrap();
            }
            assert_eq!(intact(&roots, &job).unwrap(), (), "it is still there");
            let busy = release(&roots, &job, None).unwrap_err();
            assert_eq!(busy.kind(), WouldBlock);
            if start {
                recover(&roots).unwrap();
            } else {
                undo(&roots, &job, None, false).unwrap();
            }
            assert_eq!(digest(&job.original), original(&job));
            assert!(!now.exists() && kept.join("undone").exists());
            assert_eq!(fs::read(kept.join("removed")).unwrap(), b"re-encoded");
        }
    }
    // Another file took its name between the record and the move: it returns, and nothing is begun.
    let (_area, roots, job) = fixture();
    place(&roots, &job).unwrap();
    let kept = journal_of(&roots, &job);
    let record = serde_json::json!({"file": [job.destination, 1]});
    fs::write(kept.join("undoing"), record.to_string()).unwrap();
    encoded(&job.destination, b"a later file");
    let no = undo(&roots, &job, None, false).unwrap_err();
    assert_eq!(no.kind(), InvalidData);
    assert_eq!(fs::read(&job.destination).unwrap(), b"a later file");
    assert!(!kept.join("undoing").exists() && !kept.join("removed").exists());
}

#[test]
fn two_replacements_in_a_row_go_back_to_the_first_original() {
    let (_area, roots, mut first) = fixture();
    first.destination = first.original.with_file_name("Film [1080p].mkv");
    place(&roots, &first).unwrap();
    let staged = roots.staging[0].join("better.mkv");
    fs::write(&staged, b"a still better video").unwrap();
    let second = Placement {
        mode: Destination::Replace,
        id: Uuid::new_v4(),
        original: first.destination.clone(),
        destination: first.original.with_file_name("Film [2160p].mkv"),
        expected: Some(first.output.clone()),
        output: digest(&staged),
        staged,
        folders: 0,
        link: false,
        method: None,
    };
    place(&roots, &second).unwrap();
    // The first original's days pass: the title has a file.
    let now = standing(&second.destination);
    assert_eq!(
        release(&roots, &first, None).unwrap_err().kind(),
        InvalidData
    );
    undo(&roots, &first, Some(&now), true).unwrap();
    assert_eq!(digest(&first.original), original(&first));
    assert!(!second.destination.exists());
    // The second's own original is still kept, and comes back in its turn.
    intact(&roots, &second).unwrap();
    undo(&roots, &second, Some(&standing(&first.original)), true).unwrap();
    assert_eq!(digest(&first.destination), first.output);
}

#[test]
fn a_kept_original_goes_beside_a_re_encoded_file_and_never_as_the_only_copy() {
    let (_area, roots, job) = fixture();
    place(&roots, &job).unwrap();
    let seen = encoded(&job.destination, b"re-encoded");
    assert!(release(&roots, &job, None).is_err());
    // The library has no file: it stays.
    fs::remove_file(&job.destination).unwrap();
    let no = release(&roots, &job, Some(&seen)).unwrap_err();
    assert_eq!(no.kind(), InvalidData);
    // An empty file is none.
    let empty = encoded(&job.destination, b"");
    assert!(release(&roots, &job, Some(&empty)).is_err());
    let kept = journal_of(&roots, &job);
    assert_eq!(digest(&kept.join("original")), original(&job));
    let seen = encoded(&job.destination, b"re-encoded");
    let freed = release(&roots, &job, Some(&seen)).unwrap();
    assert_eq!(freed, original(&job).bytes);
    assert!(!kept.join("original").exists() && !kept.join("ready").exists());
    assert_eq!(fs::read(&job.destination).unwrap(), b"re-encoded");
}

#[test]
fn what_is_kept_is_checked_without_a_write() {
    let (_area, roots, job) = fixture();
    assert_eq!(intact(&roots, &job).unwrap_err().kind(), NotConnected);
    place(&roots, &job).unwrap();
    let kept = journal_of(&roots, &job);
    let names = || {
        let mut all: Vec<_> = fs::read_dir(&kept)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        all.sort();
        all
    };
    let before = names();
    intact(&roots, &job).unwrap();
    // Whatever became of the library's file says nothing of the original.
    encoded(&job.destination, b"re-encoded");
    intact(&roots, &job).unwrap();
    assert_eq!(names(), before);
    let bytes = fs::read(kept.join("original")).unwrap();
    fs::write(kept.join("original"), b"damaged  video").unwrap();
    assert_eq!(intact(&roots, &job).unwrap_err().to_string(), KEPT_CHANGED);
    fs::remove_file(kept.join("original")).unwrap();
    assert_eq!(intact(&roots, &job).unwrap_err().to_string(), KEPT_GONE);
    // Restored from a backup it is another inode with the same bytes.
    fs::write(kept.join("original"), bytes).unwrap();
    intact(&roots, &job).unwrap();
    // Once it came back, the replacement's own file is what is kept.
    undo(&roots, &job, Some(&standing(&job.destination)), true).unwrap();
    intact(&roots, &job).unwrap();
    fs::remove_file(kept.join("ready")).unwrap();
    assert_eq!(intact(&roots, &job).unwrap_err().to_string(), KEPT_GONE);
}
