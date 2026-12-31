//! Text subtitles beside their videos: written, replaced and taken away.

use super::super::filesystem::recover;
use super::super::moves::NAME_TAKEN;
use super::super::subtitles::{NO_VIDEO, NOT_OURS, NOT_TEXT, meanwhile, stop_next_at, subtitle};
use super::super::*;
use super::{Library, fixture, served};
use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;

const FIRST: &[u8] = b"1\n00:00:01,000 --> 00:00:02,500\nHello.\n";
const SECOND: &[u8] = b"1\n00:00:01,200 --> 00:00:02,700\nHello.\n";
const NAME: &str = "Film (2019).en.srt";

/// A film in its folder, and a subtitle to write beside it.
fn film() -> (Library, WriterRoots, PathBuf, SubtitleFile) {
    let (area, roots, _) = fixture();
    let folder = roots.libraries[0].join("Films/Film (2019)");
    fs::create_dir_all(&folder).unwrap();
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
    let video = folder.join("Film (2019).mkv");
    fs::write(&video, b"a film").unwrap();
    let request = SubtitleFile {
        id: Uuid::new_v4(),
        video,
        video_bytes: 6,
        path: folder.join(NAME),
        content: Some(Content::of(FIRST)),
        replaces: None,
    };
    (area, roots, folder, request)
}

/// The same subtitle with other content, in the place of the first.
fn better(request: &SubtitleFile) -> SubtitleFile {
    SubtitleFile {
        id: Uuid::new_v4(),
        content: Some(Content::of(SECOND)),
        replaces: request.content.clone(),
        ..request.clone()
    }
}

fn away(request: &SubtitleFile) -> SubtitleFile {
    SubtitleFile {
        id: Uuid::new_v4(),
        content: None,
        replaces: request.content.clone(),
        ..request.clone()
    }
}

/// What the recovery folder holds.
fn kept(roots: &WriterRoots) -> Vec<PathBuf> {
    fs::read_dir(roots.libraries[0].join(".singularr-recovery"))
        .map(|d| d.map(|e| e.unwrap().path()).collect())
        .unwrap_or_default()
}

fn no(result: io::Result<()>, why: &str) {
    let e = result.unwrap_err();
    assert_eq!(
        (e.kind(), e.to_string().as_str()),
        (ErrorKind::InvalidData, why)
    );
}

#[test]
fn a_subtitle_is_written_replaced_and_taken_away() {
    let (_area, roots, folder, first) = film();
    let file = folder.join(NAME);
    for _ in 0..2 {
        subtitle(&roots, &first, FIRST).unwrap();
        assert_eq!(fs::read(&file).unwrap(), FIRST);
    }
    assert_eq!(
        fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o644
    );
    // Another request with the same content finds it there.
    let again = SubtitleFile {
        id: Uuid::new_v4(),
        ..first.clone()
    };
    subtitle(&roots, &again, FIRST).unwrap();
    let second = better(&first);
    for _ in 0..2 {
        subtitle(&roots, &second, SECOND).unwrap();
        assert_eq!(fs::read(&file).unwrap(), SECOND);
    }
    // The first content is no longer there: what would take it away takes nothing.
    no(subtitle(&roots, &away(&first), b""), NOT_OURS);
    let gone = away(&second);
    for _ in 0..2 {
        subtitle(&roots, &gone, b"").unwrap();
        assert!(!file.exists());
    }
    assert_eq!(kept(&roots), Vec::<PathBuf>::new());
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
}

#[test]
fn a_file_singularr_did_not_write_stays() {
    let (_area, roots, folder, first) = film();
    let file = folder.join(NAME);
    fs::write(&file, SECOND).unwrap();
    no(subtitle(&roots, &first, FIRST), NAME_TAKEN);
    no(subtitle(&roots, &away(&first), b""), NOT_OURS);
    assert_eq!(fs::read(&file).unwrap(), SECOND);
    // One edited since it was written counts as somebody else's.
    fs::remove_file(&file).unwrap();
    subtitle(&roots, &first, FIRST).unwrap();
    let mut edited = FIRST.to_vec();
    edited.extend_from_slice(b"\n2\n");
    fs::write(&file, &edited).unwrap();
    no(subtitle(&roots, &better(&first), SECOND), NOT_OURS);
    no(subtitle(&roots, &away(&first), b""), NOT_OURS);
    assert_eq!(fs::read(&file).unwrap(), edited);
    // A folder, a link and an empty file of the name are not replaced either.
    fs::remove_file(&file).unwrap();
    fs::create_dir(&file).unwrap();
    no(subtitle(&roots, &first, FIRST), NAME_TAKEN);
    fs::remove_dir(&file).unwrap();
    std::os::unix::fs::symlink(folder.join("Film (2019).mkv"), &file).unwrap();
    no(subtitle(&roots, &first, FIRST), NAME_TAKEN);
    fs::remove_file(&file).unwrap();
    fs::write(&file, b"").unwrap();
    no(subtitle(&roots, &first, FIRST), NAME_TAKEN);
    assert_eq!(kept(&roots), Vec::<PathBuf>::new());
}

#[test]
fn a_file_changed_at_the_last_moment_goes_back() {
    let (_area, roots, folder, first) = film();
    let file = folder.join(NAME);
    subtitle(&roots, &first, FIRST).unwrap();
    let second = better(&first);
    let aside = roots.libraries[0]
        .join(".singularr-recovery")
        .join(second.id.to_string())
        .join("old");
    let (at, content) = (aside.clone(), b"edited".to_vec());
    meanwhile(Box::new(move || fs::write(at, content).unwrap()));
    no(subtitle(&roots, &second, SECOND), NOT_OURS);
    assert_eq!(fs::read(&file).unwrap(), b"edited");
    assert_eq!(kept(&roots), Vec::<PathBuf>::new());

    // Its name taken meanwhile: both files are kept, neither is overwritten.
    fs::write(&file, FIRST).unwrap();
    let (at, name) = (aside.clone(), file.clone());
    meanwhile(Box::new(move || {
        fs::write(at, b"edited").unwrap();
        fs::write(name, b"another").unwrap();
    }));
    no(subtitle(&roots, &second, SECOND), NOT_OURS);
    assert_eq!(fs::read(&file).unwrap(), b"another");
    assert_eq!(fs::read(&aside).unwrap(), b"edited");
    no(subtitle(&roots, &second, SECOND), NOT_OURS);
    recover(&roots).unwrap();
    assert_eq!(fs::read(&aside).unwrap(), b"edited");
}

#[test]
fn a_name_taken_while_the_old_file_is_aside_is_left_alone() {
    let (_area, roots, folder, first) = film();
    let file = folder.join(NAME);
    subtitle(&roots, &first, FIRST).unwrap();
    let name = file.clone();
    meanwhile(Box::new(move || fs::write(name, b"another").unwrap()));
    no(subtitle(&roots, &better(&first), SECOND), NAME_TAKEN);
    assert_eq!(fs::read(&file).unwrap(), b"another");
    assert_eq!(kept(&roots), Vec::<PathBuf>::new());
}

#[test]
fn a_stop_at_any_step_is_finished_by_the_next_request_or_the_worker_s_start() {
    for step in [1, 2] {
        for restarted in [false, true] {
            let (_area, roots, folder, first) = film();
            let file = folder.join(NAME);
            subtitle(&roots, &first, FIRST).unwrap();
            let second = better(&first);
            stop_next_at(step);
            let e = subtitle(&roots, &second, SECOND).unwrap_err();
            assert_eq!(e.kind(), ErrorKind::Interrupted);
            assert_eq!(file.exists(), step == 2);
            if restarted {
                recover(&roots).unwrap();
            } else {
                subtitle(&roots, &second, SECOND).unwrap();
            }
            assert_eq!(fs::read(&file).unwrap(), SECOND);
            assert_eq!(kept(&roots), Vec::<PathBuf>::new());

            let gone = away(&second);
            stop_next_at(1);
            subtitle(&roots, &gone, b"").unwrap_err();
            if restarted {
                recover(&roots).unwrap();
            } else {
                subtitle(&roots, &gone, b"").unwrap();
            }
            assert!(!file.exists());
            assert_eq!(kept(&roots), Vec::<PathBuf>::new());
        }
    }
}

#[test]
fn a_request_whose_content_never_arrived_is_forgotten_at_the_start() {
    let (_area, roots, folder, first) = film();
    let job = roots.libraries[0]
        .join(".singularr-recovery")
        .join(first.id.to_string());
    fs::create_dir_all(&job).unwrap();
    fs::write(
        job.join("subtitle.json"),
        serde_json::to_vec(&first).unwrap(),
    )
    .unwrap();
    fs::write(job.join("record.tmp"), b"1\n00:00").unwrap();
    recover(&roots).unwrap();
    assert!(!folder.join(NAME).exists());
    assert_eq!(kept(&roots), Vec::<PathBuf>::new());
}

#[test]
fn only_a_text_subtitle_of_the_video_is_written() {
    let (_area, roots, folder, first) = film();
    let with = |path: &str, content: &[u8]| {
        let request = SubtitleFile {
            path: folder.join(path),
            content: Some(Content::of(content)),
            ..first.clone()
        };
        subtitle(&roots, &request, content)
    };
    let mut program = b"\x7fELF".to_vec();
    program.extend_from_slice(FIRST);
    program.push(0);
    for content in [
        &program[..],
        b"#!/bin/sh\necho 'a --> b'\n",
        b"plain text",
        b"[Script Info]\n",
    ] {
        no(with(NAME, content), NOT_TEXT);
    }
    no(with("Film (2019).en.ass", FIRST), NOT_TEXT);
    no(with("Film (2019).en.vtt", FIRST), NOT_TEXT);
    for path in [
        "Film (2019).mkv",
        "Film (2019).nfo",
        "Film (2019).en.sub",
        "Other (2019).en.srt",
        "Film (2019)-en.srt",
        "../Film (2019).en.srt",
    ] {
        assert_eq!(
            with(path, FIRST).unwrap_err().kind(),
            ErrorKind::InvalidData,
            "{path}"
        );
    }
    // The bytes are the ones the request names.
    no(subtitle(&roots, &first, SECOND), NOT_TEXT);
    let huge = SubtitleFile {
        content: Some(Content {
            bytes: SUBTITLE_BYTES + 1,
            sha256: String::new(),
        }),
        ..first.clone()
    };
    subtitle(&roots, &huge, FIRST).unwrap_err();
    // Its video is the one the request saw.
    let other = SubtitleFile {
        video_bytes: 7,
        ..first.clone()
    };
    no(subtitle(&roots, &other, FIRST), NO_VIDEO);
    fs::remove_file(folder.join("Film (2019).mkv")).unwrap();
    no(subtitle(&roots, &first, FIRST), NO_VIDEO);
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 0);
    assert_eq!(kept(&roots), Vec::<PathBuf>::new());
}

#[test]
fn every_text_format_is_read_for_what_it_is() {
    let read = |name: &str, content: &str| is_text_subtitle(Path::new(name), content.as_bytes());
    assert!(read(
        "a.srt",
        "\u{feff}1\r\n0:00:01.5 --> 0:00:02.5\r\nHi\r\n"
    ));
    assert!(read(
        "a.VTT",
        "WEBVTT\n\n00:01.000 --> 00:02.000 line:0\nHi\n"
    ));
    assert!(read("a.ass", "[Script Info]\nTitle: x\n"));
    assert!(read("a.ssa", "\u{feff}[script info]\n"));
    assert!(!read("a.srt", ""));
    assert!(!read("a.srt", "one --> two"));
    assert!(!read("a.txt", "0:00:01.5 --> 0:00:02.5"));
}

#[test]
fn a_subtitle_longer_than_a_request_line_goes_over_the_socket() {
    let (_area, roots, folder, mut first) = film();
    let (_ipc, path) = served(&roots);
    let mut long = FIRST.to_vec();
    while long.len() < 200_000 {
        long.extend_from_slice(b"A line of the film that takes some room.\n");
    }
    first.content = Some(Content::of(&long));
    assert!(super::super::socket::subtitle(&path, &first, &long).unwrap());
    assert_eq!(fs::read(folder.join(NAME)).unwrap(), long);
    // Not the bytes it names: a refusal in the worker's words.
    let other = SubtitleFile {
        id: Uuid::new_v4(),
        path: folder.join("Film (2019).de.srt"),
        ..first.clone()
    };
    long.reverse();
    let e = super::super::socket::subtitle(&path, &other, &long).unwrap_err();
    assert_eq!(e.kind(), ErrorKind::InvalidData);
    assert_eq!(e.to_string(), NOT_TEXT);
    assert!(!other.path.exists());
    let gone = away(&first);
    assert!(super::super::socket::subtitle(&path, &gone, b"").unwrap());
    assert!(!folder.join(NAME).exists());
}
