//! The media tools' tests that start a process (ffmpeg, ffprobe), in a test binary of their own.
//! Starting a process copies every open descriptor of the test process until the new program
//! runs, and with it a placement test's lock on its journal folder (`flock`). In one binary, a
//! placement test could find its folder locked by a process start of these tests for that moment
//! (`receipt` then answers a placement in progress). Cargo runs one test binary at a time.

use singularr_platform::media::{
    FFMPEG, FFPROBE, Limits, MediaError, file_arg, input_args, probe, run, scratch_dir, version,
    words,
};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The tools are at /usr/local/bin in the image and in the builder and check stages. Those
/// stages set SINGULARR_TEST_MEDIA=required: a test without the tools fails there. Elsewhere it
/// says so and passes.
fn tools(test: &str) -> bool {
    let present = Path::new(FFMPEG).is_file() && Path::new(FFPROBE).is_file();
    if !present {
        assert!(
            std::env::var("SINGULARR_TEST_MEDIA").as_deref() != Ok("required"),
            "{test}: {FFMPEG} and {FFPROBE} must be there (SINGULARR_TEST_MEDIA=required)"
        );
        eprintln!("{test}: skipped, no {FFMPEG} or {FFPROBE}");
    }
    present
}

/// A data folder of the test's own.
fn data_dir(test: &str) -> PathBuf {
    std::env::temp_dir().join(format!("singularr-{test}-{}", std::process::id()))
}

#[tokio::test]
async fn a_second_of_test_sources_probes_as_it_was_made() {
    if !tools("media_probe") {
        return;
    }
    let data = data_dir("media-probe");
    let scratch = scratch_dir(&data).unwrap();
    assert_eq!(scratch, data.join("scratch"));
    let cue = scratch.join("cue.srt");
    std::fs::write(&cue, "1\n00:00:00,000 --> 00:00:00,900\nA test cue\n").unwrap();
    let file = scratch.join("second.mkv");
    // ffmpeg's test sources make a picture with a clock and a 1 kHz tone, one second of each.
    // The cue is the subtitle stream. The codecs are lossless ones every build has.
    let mut args = words(&[
        "-hide_banner",
        "-v",
        "error",
        "-nostdin",
        "-y",
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=320x240:rate=25:duration=1",
        "-f",
        "lavfi",
        "-i",
        "sine=frequency=1000:sample_rate=48000:duration=1",
    ]);
    args.extend(input_args(&cue).unwrap());
    args.extend(words(&[
        "-map",
        "0:v",
        "-map",
        "1:a",
        "-map",
        "2:s",
        "-c:v",
        "ffv1",
        "-c:a",
        "flac",
        "-c:s",
        "copy",
        "-metadata:s:s:0",
        "language=eng",
        "-t",
        "1",
    ]));
    args.push(file_arg(&file).unwrap());
    let made = run(Path::new(FFMPEG), &args, Some(&scratch), Limits::default())
        .await
        .unwrap();
    assert_eq!(made.code, Some(0), "{}", made.last_error_line());

    let probe = probe(&file).await.unwrap();
    assert!(
        probe.format.format_name.split(',').any(|n| n == "matroska"),
        "{}",
        probe.format.format_name
    );
    assert_eq!(probe.format.nb_streams, 3);
    let seconds = probe.format.seconds().unwrap();
    assert!((0.9..=1.2).contains(&seconds), "{seconds} s");
    let kinds: Vec<(&str, &str)> = probe
        .streams
        .iter()
        .map(|s| {
            (
                s.codec_type.as_deref().unwrap_or(""),
                s.codec_name.as_deref().unwrap_or(""),
            )
        })
        .collect();
    assert_eq!(
        kinds,
        vec![("video", "ffv1"), ("audio", "flac"), ("subtitle", "subrip")]
    );
    assert_eq!(
        (probe.streams[0].width, probe.streams[0].height),
        (Some(320), Some(240))
    );
    assert_eq!(
        (
            probe.streams[1].sample_rate.as_deref(),
            probe.streams[1].channels
        ),
        (Some("48000"), Some(1))
    );
    assert_eq!(
        probe.streams[2].tags.get("language").map(String::as_str),
        Some("eng")
    );
    std::fs::remove_dir_all(&data).unwrap();
}

/// What only a frame carries is found in the first one. An MPEG-2 picture brings its pan and scan
/// with each frame, as an HDR10+ picture brings its own data; no stream says either.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_first_frame_says_what_it_carries() {
    use singularr_platform::media::first_frame_says;
    if !tools("media_frame") {
        return;
    }
    let data = data_dir("media-frame");
    let scratch = scratch_dir(&data).unwrap();
    let file = scratch.join("frames.mkv");
    let mut args = words(&[
        "-hide_banner",
        "-v",
        "error",
        "-nostdin",
        "-y",
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=320x240:rate=25:duration=1",
        "-c:v",
        "mpeg2video",
    ]);
    args.push(file_arg(&file).unwrap());
    let made = run(Path::new(FFMPEG), &args, Some(&scratch), Limits::default())
        .await
        .unwrap();
    assert_eq!(made.code, Some(0), "{}", made.last_error_line());
    let file = std::fs::File::open(&file).unwrap();
    assert!(first_frame_says(&file, "AVPanScan").await.unwrap());
    assert!(!first_frame_says(&file, "SMPTE2094-40").await.unwrap());
    std::fs::remove_dir_all(&data).unwrap();
}

#[tokio::test]
async fn a_run_past_its_time_is_killed_and_outputs_are_capped() {
    if !tools("media_limits") {
        return;
    }
    // Ten minutes of test picture at its own pace, sent nowhere: stopped after half a second.
    let started = std::time::Instant::now();
    let endless = words(&[
        "-hide_banner",
        "-nostdin",
        "-re",
        "-f",
        "lavfi",
        "-i",
        "testsrc2=duration=600",
        "-f",
        "null",
        "-",
    ]);
    let limits = Limits {
        time: Duration::from_millis(500),
        ..Limits::default()
    };
    let e = run(Path::new(FFMPEG), &endless, None, limits)
        .await
        .unwrap_err();
    let MediaError::TimedOut { pid, .. } = e else {
        panic!("{e}");
    };
    assert!(started.elapsed() < Duration::from_secs(10));
    // The process is gone: no process holds its id any more.
    let pid = pid.expect("the process id");
    if Path::new("/proc/self").exists() {
        assert!(
            !Path::new(&format!("/proc/{pid}")).exists(),
            "process {pid} still runs"
        );
    }
    // The version text, cut at ten bytes.
    let limits = Limits {
        stdout: 10,
        ..Limits::default()
    };
    let out = run(Path::new(FFPROBE), &words(&["-version"]), None, limits)
        .await
        .unwrap();
    assert_eq!((out.code, out.stdout.len(), out.cut), (Some(0), 10, true));
    assert!(version(Path::new(FFMPEG)).await.unwrap().len() > 1);
    assert!(version(Path::new(FFPROBE)).await.unwrap().len() > 1);
    // A file ffprobe cannot read is its error, in its words.
    let data = data_dir("media-limits");
    let scratch = scratch_dir(&data).unwrap();
    let junk = scratch.join("junk.mkv");
    std::fs::write(&junk, b"not a video").unwrap();
    let e = probe(&junk).await.unwrap_err();
    assert!(matches!(e, MediaError::Failed { .. }), "{e}");
    std::fs::remove_dir_all(&data).unwrap();
}
