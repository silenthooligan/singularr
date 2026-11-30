//! The media tools: ffmpeg and ffprobe at /usr/local/bin. The image carries both (the Dockerfile's
//! `FFMPEG` stages). A run passes an argument list to the program. No shell is involved. Its
//! stdin is closed and its environment is empty. Its stdout and stderr are capped. A time limit
//! ends it with a kill.
//! Scratch files go to the data folder (`scratch_dir`): `/tmp` is a small tmpfs in the compose
//! files. Nothing calls the tools yet except the doctor and the tests (platform design, step A2).

use serde::Deserialize;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader};
use tokio::process::Command;

/// Where the image puts ffmpeg.
pub const FFMPEG: &str = "/usr/local/bin/ffmpeg";
/// Where the image puts ffprobe.
pub const FFPROBE: &str = "/usr/local/bin/ffprobe";

/// What one run may take: its time, and how much of its stdout and its stderr is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub time: Duration,
    pub stdout: usize,
    pub stderr: usize,
}

impl Default for Limits {
    /// A minute, 8 MiB of stdout (ffprobe's JSON of a file with many streams is far less), 64 KiB
    /// of stderr.
    fn default() -> Limits {
        Limits {
            time: Duration::from_secs(60),
            stdout: 8 << 20,
            stderr: 64 << 10,
        }
    }
}

/// A run that ended by itself: its exit status and what it wrote, each output cut at its limit.
#[derive(Debug, Clone)]
pub struct Output {
    /// `None`: a signal ended it.
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// An output was longer than its limit. The rest was read and dropped.
    pub cut: bool,
}

impl Output {
    /// The last line of stderr: where ffmpeg and ffprobe say what went wrong.
    pub fn last_error_line(&self) -> String {
        String::from_utf8_lossy(&self.stderr)
            .lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("")
            .trim()
            .to_string()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum MediaError {
    #[error("{0} does not exist")]
    Missing(String),
    #[error("{program} could not start: {error}")]
    Start {
        program: String,
        error: std::io::Error,
    },
    #[error("{program} reached its limit of {secs} s and was stopped")]
    TimedOut {
        program: String,
        secs: u64,
        /// The stopped process.
        pid: Option<u32>,
    },
    #[error("{program} ended with {status}: {message}")]
    Failed {
        program: String,
        status: String,
        message: String,
    },
    #[error("ffprobe's answer is unreadable: {0}")]
    Unreadable(String),
    #[error("{0} is not an absolute path")]
    Relative(String),
    #[error("{0} climbs out of its folder (..)")]
    Upward(String),
}

/// Runs `program` with `args`: no shell, stdin closed, an empty environment, `dir` as the
/// working directory when one is given. Stdout and stderr are read as they come, each kept up to
/// its limit. When the time limit passes, the process is killed.
pub async fn run(
    program: &Path,
    args: &[OsString],
    dir: Option<&Path>,
    limits: Limits,
) -> Result<Output, MediaError> {
    run_with_stdin(program, args, dir, limits, Stdio::null()).await
}

async fn run_with_stdin(
    program: &Path,
    args: &[OsString],
    dir: Option<&Path>,
    limits: Limits,
    stdin: Stdio,
) -> Result<Output, MediaError> {
    let (code, (stdout, cut_out), stderr, cut_err) =
        run_reading(program, args, dir, limits, stdin, |stdout| {
            capped(Some(stdout), limits.stdout)
        })
        .await?;
    Ok(Output {
        code,
        stdout,
        stderr,
        cut: cut_out || cut_err,
    })
}

async fn run_reading<T, F: std::future::Future<Output = T>>(
    program: &Path,
    args: &[OsString],
    dir: Option<&Path>,
    limits: Limits,
    stdin: Stdio,
    read_stdout: impl FnOnce(tokio::process::ChildStdout) -> F,
) -> Result<(Option<i32>, T, Vec<u8>, bool), MediaError> {
    let name = program.display().to_string();
    if !program.is_file() {
        return Err(MediaError::Missing(name));
    }
    let mut command = Command::new(program);
    command
        .args(args)
        .env_clear()
        .stdin(stdin)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(dir) = dir {
        command.current_dir(dir);
    }
    let mut child = command.spawn().map_err(|error| MediaError::Start {
        program: name.clone(),
        error,
    })?;
    let pid = child.id();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let finished = tokio::time::timeout(limits.time, async {
        tokio::join!(
            read_stdout(stdout.expect("piped stdout")),
            capped(stderr, limits.stderr),
            child.wait()
        )
    })
    .await;
    let Ok((stdout, (stderr, cut_err), status)) = finished else {
        // The kill is sent. The wait for it is bounded: a process stuck in the kernel (on a hung
        // network mount, say) may not end at once. kill_on_drop sends it again when `child` goes.
        let _ = child.start_kill();
        let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
        return Err(MediaError::TimedOut {
            program: name,
            secs: limits.time.as_secs(),
            pid,
        });
    };
    let status = status.map_err(|error| MediaError::Start {
        program: name,
        error,
    })?;
    Ok((status.code(), stdout, stderr, cut_err))
}

/// Reads a stream to its end, keeping at most `limit` bytes.
async fn capped<R: AsyncRead + Unpin>(stream: Option<R>, limit: usize) -> (Vec<u8>, bool) {
    let Some(mut stream) = stream else {
        return (Vec::new(), false);
    };
    let mut kept = Vec::new();
    let mut cut = false;
    let mut chunk = [0u8; 8192];
    while let Ok(n) = stream.read(&mut chunk).await {
        if n == 0 {
            break;
        }
        let room = limit.saturating_sub(kept.len());
        kept.extend_from_slice(&chunk[..n.min(room)]);
        cut |= n > room;
    }
    (kept, cut)
}

/// Arguments from words.
pub fn words(list: &[&str]) -> Vec<OsString> {
    list.iter().map(|word| OsString::from(*word)).collect()
}

/// The folder for scratch files: `scratch` in the data folder (`SINGULARR_DATA_DIR`), made when
/// it is missing.
pub fn scratch_dir(data_dir: &Path) -> std::io::Result<PathBuf> {
    let dir = data_dir.join("scratch");
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// A tool's version: the third word of `<tool> -version`, such as `n9.0.2-39-g7adfbe40dc-20261031`.
pub async fn version(program: &Path) -> Result<String, MediaError> {
    let limits = Limits {
        time: Duration::from_secs(10),
        stdout: 64 << 10,
        stderr: 16 << 10,
    };
    let out = run(program, &words(&["-hide_banner", "-version"]), None, limits).await?;
    let text = String::from_utf8_lossy(&out.stdout);
    let first = text.lines().next().unwrap_or("");
    match (out.code, first.split_whitespace().nth(2)) {
        (Some(0), Some(version)) if first.contains(" version ") => Ok(version.to_string()),
        _ => Err(MediaError::Failed {
            program: program.display().to_string(),
            status: status_text(out.code),
            message: first_or(&out, first),
        }),
    }
}

fn status_text(code: Option<i32>) -> String {
    match code {
        Some(code) => format!("status {code}"),
        None => "a signal".to_string(),
    }
}

fn first_or(out: &Output, first: &str) -> String {
    let error = out.last_error_line();
    if error.is_empty() {
        first.to_string()
    } else {
        error
    }
}

/// What ffprobe reads of a file: its container and every stream
/// (`ffprobe -print_format json -show_format -show_streams`).
#[derive(Debug, Clone, Deserialize)]
pub struct Probe {
    pub format: Format,
    #[serde(default)]
    pub streams: Vec<Stream>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Format {
    /// Comma-separated short names: `matroska,webm`, `mov,mp4,m4a,3gp,3g2,mj2`.
    pub format_name: String,
    #[serde(default)]
    pub format_long_name: Option<String>,
    /// Seconds, as ffprobe writes them: `1.000000`.
    #[serde(default)]
    pub duration: Option<String>,
    #[serde(default)]
    pub size: Option<String>,
    #[serde(default)]
    pub bit_rate: Option<String>,
    #[serde(default)]
    pub nb_streams: u32,
    #[serde(default)]
    pub tags: BTreeMap<String, String>,
}

impl Format {
    pub fn seconds(&self) -> Option<f64> {
        self.duration.as_deref()?.parse().ok()
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Stream {
    pub index: u32,
    /// `video`, `audio`, `subtitle`, `data` or `attachment`.
    #[serde(default)]
    pub codec_type: Option<String>,
    #[serde(default)]
    pub codec_name: Option<String>,
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    pub pix_fmt: Option<String>,
    #[serde(default)]
    pub sample_rate: Option<String>,
    #[serde(default)]
    pub channels: Option<u32>,
    #[serde(default)]
    pub channel_layout: Option<String>,
    #[serde(default)]
    pub duration: Option<String>,
    #[serde(default)]
    pub avg_frame_rate: Option<String>,
    #[serde(default)]
    pub bit_rate: Option<String>,
    /// Flags such as `default` and `forced`, 0 or 1 each.
    #[serde(default)]
    pub disposition: BTreeMap<String, i64>,
    /// Such as `language` and `title`.
    #[serde(default)]
    pub tags: BTreeMap<String, String>,
    /// What the stream carries beside its frames, as ffprobe writes it: the Dolby Vision
    /// configuration record (`side_data_type`, `dv_profile`), mastering display data.
    #[serde(default)]
    pub side_data_list: Vec<serde_json::Value>,
}

impl Probe {
    /// Prefer the default playable picture track, preserving file order for ties.
    pub fn primary_video(&self) -> Option<&Stream> {
        let mut video = self.streams.iter().filter(|s| {
            s.codec_type.as_deref() == Some("video")
                && ["attached_pic", "timed_thumbnails", "still_image"]
                    .iter()
                    .all(|flag| s.disposition.get(*flag).copied().unwrap_or(0) == 0)
        });
        video
            .clone()
            .find(|s| s.disposition.get("default") == Some(&1))
            .or_else(|| video.next())
    }
}

/// Coalesce picture intervals in presentation order even when B-frames arrive out of order.
/// Matroska commonly rounds timestamps to milliseconds. Bridge only that rounding error.
#[derive(Default)]
struct VideoCoverage {
    ranges: BTreeMap<i64, i64>,
    packets: usize,
}

impl VideoCoverage {
    fn record(&mut self, pts: f64, duration: f64) -> std::io::Result<()> {
        if !duration.is_finite() || duration <= 0.0 {
            return Err(std::io::Error::other("no video packet duration"));
        }
        let mut start = (pts * 1e6).round() as i64;
        let mut end = ((pts + duration) * 1e6).round() as i64;
        if let Some((&lo, &hi)) = self.ranges.range(..=start).next_back()
            && hi.saturating_add(1000) >= start
        {
            start = lo;
            end = end.max(hi);
            self.ranges.remove(&lo);
        }
        while let Some((&lo, &hi)) = self.ranges.range(start..).next() {
            if lo > end.saturating_add(1000) {
                break;
            }
            self.ranges.remove(&lo);
            end = end.max(hi);
        }
        self.ranges.insert(start, end);
        if self.ranges.len() > 4096 {
            return Err(std::io::Error::other(
                "video timing is too fragmented to verify",
            ));
        }
        self.packets += 1;
        Ok(())
    }

    fn seconds(&self) -> Option<f64> {
        let micros: f64 = self
            .ranges
            .iter()
            .map(|(start, end)| end.saturating_sub(*start) as f64)
            .sum();
        (self.packets > 1 && micros > 0.0).then_some(micros / 1e6)
    }
}

/// Measure the packet timeline of the chosen video track without decoding or retaining packets.
/// ffprobe reads the already opened inode on Linux. Audio, attachments and copied duration tags
/// cannot extend the measured picture. Overlapping presentation intervals count once.
pub async fn primary_video_seconds(file: &std::fs::File, path: &Path) -> Result<f64, MediaError> {
    let before = file
        .metadata()
        .map_err(|e| MediaError::Unreadable(e.to_string()))?;
    #[cfg(target_os = "linux")]
    let probed = probe_open(
        file.try_clone()
            .map_err(|e| MediaError::Unreadable(e.to_string()))?,
    )
    .await?;
    #[cfg(not(target_os = "linux"))]
    let probed = probe(path).await?;
    let video = probed
        .primary_video()
        .ok_or_else(|| MediaError::Unreadable("no playable video stream".into()))?;
    let index = video.index;
    let nominal_seconds = video.avg_frame_rate.as_deref().and_then(|rate| {
        let (n, d) = rate.split_once('/')?;
        let seconds = d.parse::<f64>().ok()? / n.parse::<f64>().ok()?;
        (seconds.is_finite() && seconds > 0.0).then_some(seconds)
    });
    #[cfg(target_os = "linux")]
    let (input, stdin) = {
        let _ = path;
        (
            Path::new("/proc/self/fd/0"),
            Stdio::from(
                file.try_clone()
                    .map_err(|e| MediaError::Unreadable(e.to_string()))?,
            ),
        )
    };
    #[cfg(not(target_os = "linux"))]
    let (input, stdin) = {
        let _ = file;
        (path, Stdio::null())
    };
    let mut args = words(&[
        "-v",
        "error",
        "-select_streams",
        &index.to_string(),
        "-show_packets",
        "-show_entries",
        "packet=pts_time,duration_time:packet_side_data=",
        "-of",
        "compact=p=0:nk=0",
    ]);
    args.extend(input_args(input)?);
    let limits = Limits {
        time: Duration::from_secs(3600),
        ..Limits::default()
    };
    let (status, span, errors, _) = run_reading(
        Path::new(FFPROBE),
        &args,
        None,
        limits,
        stdin,
        |out| async move {
            let mut lines = BufReader::new(out).lines();
            let mut coverage = VideoCoverage::default();
            while let Some(line) = lines.next_line().await? {
                if line.trim_matches('|').trim().is_empty() {
                    continue;
                }
                let mut pts = None;
                let mut duration = None;
                for field in line.split('|') {
                    if let Some(time) = field.strip_prefix("pts_time=") {
                        pts = time.parse::<f64>().ok().filter(|n| n.is_finite());
                    } else if let Some(time) = field.strip_prefix("duration_time=") {
                        duration = time
                            .parse::<f64>()
                            .ok()
                            .filter(|n| n.is_finite() && *n > 0.0);
                    }
                }
                let pts =
                    pts.ok_or_else(|| std::io::Error::other("missing video packet timestamp"))?;
                coverage.record(pts, duration.or(nominal_seconds).unwrap_or(0.0))?;
            }
            Ok::<_, std::io::Error>(coverage.seconds())
        },
    )
    .await?;
    if status != Some(0) || !errors.is_empty() {
        return Err(MediaError::Unreadable(
            "could not read the video packet timeline".into(),
        ));
    }
    let stable = file
        .metadata()
        .and_then(|after| crate::placement::same_version(&before, &after))
        .map_err(|e| MediaError::Unreadable(e.to_string()))?;
    if !stable {
        return Err(MediaError::Unreadable(
            "file changed during video measurement".into(),
        ));
    }
    span.map_err(|e| MediaError::Unreadable(e.to_string()))?
        .ok_or_else(|| MediaError::Unreadable("no timed video sequence".into()))
}

/// Probes a file with ffprobe at [`FFPROBE`].
pub async fn probe(path: &Path) -> Result<Probe, MediaError> {
    probe_with(Path::new(FFPROBE), path, Limits::default()).await
}

/// Probes a file, an absolute path without `..` ([`input_args`]).
pub async fn probe_with(ffprobe: &Path, path: &Path, limits: Limits) -> Result<Probe, MediaError> {
    probe_input(ffprobe, path, limits, Stdio::null()).await
}

/// Probe an already opened regular file. The child reopens its own descriptor as a seekable file.
#[cfg(target_os = "linux")]
pub async fn probe_open(file: std::fs::File) -> Result<Probe, MediaError> {
    probe_input(
        Path::new(FFPROBE),
        Path::new("/proc/self/fd/0"),
        Limits::default(),
        Stdio::from(file),
    )
    .await
}

async fn probe_input(
    ffprobe: &Path,
    path: &Path,
    limits: Limits,
    stdin: Stdio,
) -> Result<Probe, MediaError> {
    let mut args = words(&[
        "-hide_banner",
        "-v",
        "error",
        "-print_format",
        "json",
        "-show_format",
        "-show_streams",
    ]);
    args.extend(input_args(path)?);
    let out = run_with_stdin(ffprobe, &args, None, limits, stdin).await?;
    if out.code != Some(0) {
        return Err(MediaError::Failed {
            program: ffprobe.display().to_string(),
            status: status_text(out.code),
            message: out.last_error_line(),
        });
    }
    if out.cut {
        return Err(MediaError::Unreadable(format!(
            "longer than {} bytes",
            limits.stdout
        )));
    }
    serde_json::from_slice(&out.stdout).map_err(|e| MediaError::Unreadable(e.to_string()))
}

/// A file as an argument: `file:` and its absolute path. The `file:` protocol keeps a name such
/// as `http:...` or `concat:...` from being read as an address. A path that is relative or holds
/// `..` is refused.
pub fn file_arg(path: &Path) -> Result<OsString, MediaError> {
    if !path.is_absolute() {
        return Err(MediaError::Relative(path.display().to_string()));
    }
    if path.components().any(|c| c == Component::ParentDir) {
        return Err(MediaError::Upward(path.display().to_string()));
    }
    let mut arg = OsString::from("file:");
    arg.push(path.as_os_str());
    Ok(arg)
}

/// An input file: `-protocol_whitelist file -i file:<path>`. The file, and any file it names (a
/// playlist, say), is read through the `file:` protocol alone. No address is opened.
pub fn input_args(path: &Path) -> Result<Vec<OsString>, MediaError> {
    let mut args = words(&["-protocol_whitelist", "file", "-i"]);
    args.push(file_arg(path)?);
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[tokio::test]
    async fn no_tool_runs_for_a_relative_path_or_a_missing_program() {
        let e = probe(Path::new("movie.mkv")).await.unwrap_err();
        assert!(matches!(e, MediaError::Relative(_)), "{e}");
        let e = probe(Path::new("/media/movies/../../etc/passwd"))
            .await
            .unwrap_err();
        assert!(matches!(e, MediaError::Upward(_)), "{e}");
        assert_eq!(
            file_arg(Path::new("/media/http:x/a.mkv")).unwrap(),
            OsString::from("file:/media/http:x/a.mkv")
        );
        assert!(file_arg(Path::new("a.mkv")).is_err());
        assert_eq!(
            input_args(Path::new("/media/a.mkv")).unwrap(),
            words(&["-protocol_whitelist", "file", "-i", "file:/media/a.mkv"])
        );
        let e = run(
            Path::new("/no/such/ffmpeg"),
            &words(&["-version"]),
            None,
            Limits::default(),
        )
        .await
        .unwrap_err();
        assert!(matches!(e, MediaError::Missing(_)), "{e}");
    }

    #[test]
    fn video_coverage_counts_gaps_duplicates_and_reordered_frames_once() {
        let mut coverage = VideoCoverage::default();
        for pts in [0.08, 0.0, 0.04, 0.08, 0.96, 0.92] {
            coverage.record(pts, 0.04).unwrap();
        }
        assert_eq!(coverage.seconds(), Some(0.2));
        assert!(coverage.record(1.0, 0.0).is_err());
    }

    #[test]
    fn cover_art_is_never_primary_video() {
        let mut probe: Probe = serde_json::from_value(serde_json::json!({
            "format":{"format_name":"mov"},
            "streams":[{"index":0,"codec_type":"video","disposition":{"default":1,"attached_pic":1}},
                       {"index":1,"codec_type":"audio"}]
        })).unwrap();
        assert!(probe.primary_video().is_none());
        for (index, default) in [(2, 0), (3, 1)] {
            probe.streams.push(
                serde_json::from_value(serde_json::json!({
                    "index":index,"codec_type":"video","disposition":{"default":default}
                }))
                .unwrap(),
            );
        }
        assert_eq!(probe.primary_video().unwrap().index, 3);
    }

    #[test]
    fn ffprobe_s_answer_reads_with_its_numbers_as_text() {
        let probe: Probe = serde_json::from_str(
            r#"{"streams": [{"index": 0, "codec_name": "hevc", "codec_type": "video", "width": 3840,
                 "height": 2160, "disposition": {"default": 1, "forced": 0}},
                {"index": 1, "codec_name": "eac3", "codec_type": "audio", "sample_rate": "48000",
                 "channels": 6, "channel_layout": "5.1(side)", "tags": {"language": "eng"}}],
                "format": {"filename": "/media/movie.mkv", "nb_streams": 2, "format_name": "matroska,webm",
                 "duration": "7342.123000", "size": "41234567890", "bit_rate": "44930000"}}"#,
        )
        .unwrap();
        assert_eq!(probe.format.seconds(), Some(7342.123));
        assert_eq!(probe.streams[0].disposition.get("default"), Some(&1));
        assert_eq!(probe.streams[1].channels, Some(6));
        assert_eq!(
            probe.streams[1].tags.get("language").map(String::as_str),
            Some("eng")
        );
    }
}
