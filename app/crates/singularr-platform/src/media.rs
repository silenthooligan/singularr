//! The media tools: ffmpeg and ffprobe at /usr/local/bin. The image carries both (the Dockerfile's
//! `FFMPEG` stages). A run passes an argument list to the program. No shell is involved. Its
//! stdin is closed and its environment is empty. Its stdout and stderr are capped. A time limit
//! ends it with a kill.
//! Scratch files go to the data folder (`scratch_dir`): `/tmp` is a small tmpfs in the compose
//! files. The sound of a video is in [`sound`].
pub mod sound;
pub mod text;

use serde::{Deserialize, Serialize};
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
    /// A file of another's making in a container off [`VIDEO_FORMATS`]: its first name, when
    /// ffprobe said which.
    #[error("the container {} is not one of a video file's", container_label(.0))]
    Container(Option<String>),
}

fn container_label(name: &Option<String>) -> &str {
    name.as_deref().unwrap_or("read")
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
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Probe {
    pub format: Format,
    #[serde(default)]
    pub streams: Vec<Stream>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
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

#[derive(Debug, Clone, Serialize, Deserialize)]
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
    /// The picture's transfer: `smpte2084` (PQ, HDR10), `arib-std-b67` (HLG), `bt709`.
    #[serde(default)]
    pub color_transfer: Option<String>,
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

/// Coalesce packet intervals in presentation order even when B-frames arrive out of order.
/// Matroska commonly rounds timestamps to milliseconds. Bridge only that rounding error.
#[derive(Default)]
struct PacketCoverage {
    ranges: BTreeMap<i64, i64>,
    packets: usize,
}

impl PacketCoverage {
    fn record(&mut self, pts: f64, duration: f64) -> std::io::Result<()> {
        if !pts.is_finite() || !duration.is_finite() || duration <= 0.0 {
            return Err(std::io::Error::other("invalid packet timing"));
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
                "packet timing is too fragmented to verify",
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

/// The main picture and the time covered by packets on each audio stream. Missing audio
/// entries have no reliable packet timing, even if the container declares a duration.
pub struct MeasuredTracks {
    pub probe: Probe,
    pub video_seconds: f64,
    pub audio_seconds: BTreeMap<u32, f64>,
}

/// The longest a sound packet without a stated duration can last. The packets of every audio
/// codec are shorter, so a longer wait for the next one is a hole.
const LONGEST_SOUND_PACKET: f64 = 0.1;
/// What a packet before a hole counts for: the smallest step of a Matroska clock.
const LAST_BEFORE_HOLE: f64 = 0.001;

/// The time covered by one audio track. Its packets state how long they last, or none does, as in
/// TrueHD: each then lasts until the next. A track that mixes the two is not reliable.
#[derive(Default)]
struct SoundCoverage {
    covered: PacketCoverage,
    /// In a track without durations, when the packet began that the next one ends.
    open_since: Option<f64>,
}

impl SoundCoverage {
    /// Adds a packet. `None` when the track's timing cannot be relied on.
    fn record(&mut self, time: Option<f64>, duration: Option<f64>) -> Option<()> {
        match (time, duration, self.open_since) {
            (Some(time), Some(duration), None) => self.covered.record(time, duration).ok(),
            (Some(time), None, None) if self.covered.packets == 0 => {
                self.open_since = Some(time);
                Some(())
            }
            (Some(time), None, Some(since)) => {
                let lasts = time - since;
                if lasts < 0.0 {
                    return None;
                }
                if lasts > LONGEST_SOUND_PACKET {
                    self.covered.record(since, LAST_BEFORE_HOLE).ok()?;
                } else if lasts > 0.0 {
                    self.covered.record(since, lasts).ok()?;
                }
                self.open_since = Some(time);
                Some(())
            }
            // Without a time of its own it belongs to the stretch the packet before it opened.
            (None, None, Some(_)) => Some(()),
            _ => None,
        }
    }
}

/// Accumulate each stream separately. Never use a video frame rate to fill an audio gap.
/// An audio packet that cannot be placed invalidates its stream without losing the picture
/// measurement.
struct Timelines {
    video: u32,
    nominal_seconds: Option<f64>,
    picture: PacketCoverage,
    audio: BTreeMap<u32, Option<SoundCoverage>>,
}

impl Timelines {
    fn record(&mut self, line: &str) -> std::io::Result<()> {
        if line.trim_matches('|').trim().is_empty() {
            return Ok(());
        }
        let mut stream = None;
        let mut pts = None;
        let mut dts = None;
        let mut duration = None;
        for field in line.split('|') {
            if let Some(index) = field.strip_prefix("stream_index=") {
                stream = index.parse::<u32>().ok();
            } else if let Some(time) = field.strip_prefix("pts_time=") {
                pts = time.parse::<f64>().ok().filter(|n| n.is_finite());
            } else if let Some(time) = field.strip_prefix("dts_time=") {
                dts = time.parse::<f64>().ok().filter(|n| n.is_finite());
            } else if let Some(time) = field.strip_prefix("duration_time=") {
                duration = time
                    .parse::<f64>()
                    .ok()
                    .filter(|n| n.is_finite() && *n > 0.0);
            }
        }
        let index = stream.ok_or_else(|| std::io::Error::other("missing packet stream"))?;
        // VC-1 in Matroska states when a frame is decoded and, for many, not when it is shown.
        let time = pts.or(dts);
        if index == self.video {
            let time =
                time.ok_or_else(|| std::io::Error::other("missing video packet timestamp"))?;
            self.picture
                .record(time, duration.or(self.nominal_seconds).unwrap_or(0.0))?;
        } else if let Some(slot) = self.audio.get_mut(&index)
            && let Some(sound) = slot
            && sound.record(time, duration).is_none()
        {
            *slot = None;
        }
        Ok(())
    }

    fn audio_seconds(&self) -> BTreeMap<u32, f64> {
        self.audio
            .iter()
            .filter_map(|(&index, timeline)| {
                let seconds = timeline.as_ref()?.covered.seconds()?;
                Some((index, seconds))
            })
            .collect()
    }
}

/// Measure the packet timeline of the chosen video track without decoding or retaining packets.
/// ffprobe reads the already opened inode on Linux. Audio, attachments and copied duration tags
/// cannot extend the measured picture. Overlapping presentation intervals count once.
pub async fn primary_video_seconds(file: &std::fs::File, path: &Path) -> Result<f64, MediaError> {
    measure_video(file, path).await.map(|(_, seconds)| seconds)
}

/// [`primary_video_seconds`] with the probe it read the file's streams from: the tracks the
/// hand-back's checks compare come from the same read of the same file.
pub async fn measure_video(file: &std::fs::File, path: &Path) -> Result<(Probe, f64), MediaError> {
    let measured = measure_streams(file, path, false, false).await?;
    Ok((measured.probe, measured.video_seconds))
}

/// Measure audio alongside the main picture in a single packet scan of the opened file.
pub async fn measure_tracks(
    file: &std::fs::File,
    path: &Path,
) -> Result<MeasuredTracks, MediaError> {
    measure_streams(file, path, true, false).await
}

/// Interactive measurement of the primary picture in an imported file. Both
/// reads use the open descriptor and the same restrictions as probe_untrusted.
#[cfg(target_os = "linux")]
pub async fn untrusted_video_seconds(file: &std::fs::File) -> Result<f64, MediaError> {
    let measured = measure_streams(file, Path::new("/proc/self/fd/0"), false, true).await?;
    Ok(measured.video_seconds)
}

async fn measure_streams(
    file: &std::fs::File,
    path: &Path,
    include_audio: bool,
    untrusted: bool,
) -> Result<MeasuredTracks, MediaError> {
    let before = file
        .metadata()
        .map_err(|e| MediaError::Unreadable(e.to_string()))?;
    #[cfg(target_os = "linux")]
    let probed = {
        let input = file
            .try_clone()
            .map_err(|e| MediaError::Unreadable(e.to_string()))?;
        if untrusted {
            probe_untrusted(input).await?
        } else {
            probe_open(input).await?
        }
    };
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
    let mut timelines = Timelines {
        video: index,
        nominal_seconds,
        picture: PacketCoverage::default(),
        audio: BTreeMap::new(),
    };
    if include_audio {
        for audio in probed
            .streams
            .iter()
            .filter(|s| s.codec_type.as_deref() == Some("audio"))
        {
            timelines
                .audio
                .insert(audio.index, Some(SoundCoverage::default()));
        }
    }
    let mut args = words(&["-v", "error"]);
    if untrusted {
        args.extend(untrusted_args());
    }
    if timelines.audio.is_empty() {
        args.extend(words(&["-select_streams", &index.to_string()]));
    }
    args.extend(words(&[
        "-show_packets",
        "-show_entries",
        "packet=stream_index,pts_time,dts_time,duration_time:packet_side_data=",
        "-of",
        "compact=p=0:nk=0",
    ]));
    args.extend(input_args(input)?);
    let limits = Limits {
        time: Duration::from_secs(if untrusted { 120 } else { 3600 }),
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
            while let Some(line) = lines.next_line().await? {
                timelines.record(&line)?;
            }
            Ok::<_, std::io::Error>(timelines)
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
    let timelines = span.map_err(|e| MediaError::Unreadable(e.to_string()))?;
    let video_seconds = timelines
        .picture
        .seconds()
        .ok_or_else(|| MediaError::Unreadable("no timed video sequence".into()))?;
    Ok(MeasuredTracks {
        probe: probed,
        video_seconds,
        audio_seconds: timelines.audio_seconds(),
    })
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

/// The containers a video file of another's making is read as: no playlist (HLS, concat) that
/// would name other files, no image sequence.
pub const VIDEO_FORMATS: &str = "matroska,mov,avi,mpegts,mpeg,mpegvideo,asf,flv,ogg";
/// The largest block ffprobe allocates at once for such a file: 256 MiB.
const UNTRUSTED_ALLOC: &str = "268435456";

/// The options of a probe of a file of another's making (a download): its container one of
/// [`VIDEO_FORMATS`], no single allocation past 256 MiB.
pub fn untrusted_args() -> Vec<OsString> {
    words(&[
        "-max_alloc",
        UNTRUSTED_ALLOC,
        "-format_whitelist",
        VIDEO_FORMATS,
    ])
}

/// [`probe_open`] for a file of another's making, with [`untrusted_args`]. A container off the
/// list is [`MediaError::Container`]: a second read, which stops where the first did, names it.
#[cfg(target_os = "linux")]
pub async fn probe_untrusted(file: std::fs::File) -> Result<Probe, MediaError> {
    let again = file.try_clone();
    let probed = probe_input_with(
        Path::new(FFPROBE),
        Path::new("/proc/self/fd/0"),
        Limits::default(),
        Stdio::from(file),
        untrusted_args(),
        "error",
    )
    .await;
    match (probed, again) {
        (Err(MediaError::Container(None)), Ok(again)) => {
            let named = probe_input_with(
                Path::new(FFPROBE),
                Path::new("/proc/self/fd/0"),
                Limits::default(),
                Stdio::from(again),
                untrusted_args(),
                "debug",
            )
            .await;
            Err(MediaError::Container(match named {
                Err(MediaError::Container(name)) => name,
                _ => None,
            }))
        }
        (probed, _) => probed,
    }
}

/// Whether what the first frame of the picture carries beside it names `what`, such as the HDR10+
/// data (`SMPTE2094-40`), which no stream announces. For a file of another's making.
#[cfg(target_os = "linux")]
pub async fn first_frame_says(file: &std::fs::File, what: &str) -> Result<bool, MediaError> {
    let handle = file
        .try_clone()
        .map_err(|e| MediaError::Unreadable(e.to_string()))?;
    // The frame's side data is a section of its own: as a field of `frame` it prints as `{}`.
    let mut args = words(&[
        "-hide_banner",
        "-v",
        "error",
        "-print_format",
        "json",
        "-select_streams",
        "v:0",
        "-read_intervals",
        "%+#1",
        "-show_entries",
        "frame=pts:frame_side_data_list",
    ]);
    args.extend(untrusted_args());
    args.extend(input_args(Path::new("/proc/self/fd/0"))?);
    let out = run_with_stdin(
        Path::new(FFPROBE),
        &args,
        None,
        Limits::default(),
        Stdio::from(handle),
    )
    .await?;
    if out.code != Some(0) {
        return Err(MediaError::Failed {
            program: FFPROBE.to_string(),
            status: status_text(out.code),
            message: out.last_error_line(),
        });
    }
    Ok(String::from_utf8_lossy(&out.stdout).contains(what))
}

#[cfg(not(target_os = "linux"))]
pub async fn first_frame_says(_: &std::fs::File, _: &str) -> Result<bool, MediaError> {
    Ok(false)
}

/// The container ffprobe detected, from what it says at the level `debug`: "Format
/// matroska,webm probed with size=2048 and score=100" names `matroska`.
fn container_named(said: &str) -> Option<String> {
    said.lines().find_map(|line| {
        let (_, rest) = line.split_once("Format ")?;
        let (names, _) = rest
            .split_once(" probed with ")
            .or_else(|| rest.split_once(" detected only with low score"))?;
        let name = names.split(',').next()?.trim();
        (!name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
            .then(|| name.to_string())
    })
}

async fn probe_input(
    ffprobe: &Path,
    path: &Path,
    limits: Limits,
    stdin: Stdio,
) -> Result<Probe, MediaError> {
    probe_input_with(ffprobe, path, limits, stdin, Vec::new(), "error").await
}

/// A probe at the log `level`: `error`, or `debug` to read which container ffprobe detected.
async fn probe_input_with(
    ffprobe: &Path,
    path: &Path,
    limits: Limits,
    stdin: Stdio,
    options: Vec<OsString>,
    level: &str,
) -> Result<Probe, MediaError> {
    let mut args = words(&[
        "-hide_banner",
        "-v",
        level,
        "-print_format",
        "json",
        "-show_format",
        "-show_streams",
    ]);
    args.extend(options);
    args.extend(input_args(path)?);
    let out = run_with_stdin(ffprobe, &args, None, limits, stdin).await?;
    if out.code != Some(0) {
        // FFmpeg's words when the container it detected is off `-format_whitelist`.
        let said = String::from_utf8_lossy(&out.stderr);
        if said.contains("Format not on whitelist") {
            return Err(MediaError::Container(container_named(&said)));
        }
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
        // A download's file: its container one of a video file's, no playlist.
        let untrusted = untrusted_args();
        assert!(untrusted.windows(2).any(|w| w[0] == "-format_whitelist"
            && w[1] == VIDEO_FORMATS
            && !VIDEO_FORMATS.contains("hls")
            && !VIDEO_FORMATS.contains("concat")));
        assert!(untrusted.windows(2).any(|w| w[0] == "-max_alloc"));
        // The container ffprobe detected, in its words at the level debug.
        let said = "[AVFormatContext @ 0x1] Opening 'file:/proc/self/fd/0' for reading\n\
            [in#0 @ 0x2] Format concat probed with size=2048 and score=100\n\
            [in#0 @ 0x2] Format not on whitelist 'matroska,mov'\n";
        assert_eq!(container_named(said).as_deref(), Some("concat"));
        let low = "Format mp3 detected only with low score of 25, misdetection possible!";
        assert_eq!(container_named(low).as_deref(), Some("mp3"));
        let many = "Format mov,mp4,m4a,3gp,3g2,mj2 probed with size=2048 and score=100";
        assert_eq!(container_named(many).as_deref(), Some("mov"));
        assert_eq!(container_named("Format not on whitelist 'matroska'"), None);
        assert_eq!(
            MediaError::Container(Some("concat".into())).to_string(),
            "the container concat is not one of a video file's"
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
        let mut coverage = PacketCoverage::default();
        for pts in [0.08, 0.0, 0.04, 0.08, 0.96, 0.92] {
            coverage.record(pts, 0.04).unwrap();
        }
        assert_eq!(coverage.seconds(), Some(0.2));
        assert!(coverage.record(1.0, 0.0).is_err());
    }

    #[test]
    fn packet_timing_is_separate_per_stream_and_requires_audio_timestamps_and_durations() {
        let mut t = Timelines {
            video: 1,
            nominal_seconds: Some(0.5),
            picture: PacketCoverage::default(),
            audio: (2..=6)
                .map(|i| (i, Some(SoundCoverage::default())))
                .collect(),
        };
        for pts in ["0.5", "0.0"] {
            t.record(&format!("stream_index=1|pts_time={pts}|duration_time=N/A"))
                .unwrap();
            // The first sound track covers the full picture, the next has a gap.
            for (index, duration) in [(2, 0.5), (3, 0.25), (4, 0.5), (5, 0.5)] {
                let row = format!("stream_index={index}|pts_time={pts}|duration_time={duration}|");
                t.record(&row).unwrap();
                t.record(&row).unwrap();
            }
            t.record("stream_index=0|pts_time=N/A|duration_time=N/A")
                .unwrap();
        }
        t.record("stream_index=4|pts_time=N/A|duration_time=0.5")
            .unwrap();
        t.record("stream_index=5|pts_time=1.0|duration_time=N/A")
            .unwrap();
        t.record("stream_index=5|pts_time=1.5|duration_time=0.5")
            .unwrap();
        assert_eq!(t.picture.seconds(), Some(1.0));
        assert_eq!(t.audio_seconds(), BTreeMap::from([(2, 1.0), (3, 0.5)]));
        assert!(
            t.record("stream_index=1|pts_time=N/A|duration_time=0.5")
                .is_err()
        );
        assert!(t.record("pts_time=0.5|duration_time=0.5").is_err());
    }

    /// The lines ffprobe prints for the picture (stream 0) and one sound track (stream 1).
    fn measured(lines: impl IntoIterator<Item = String>) -> (Option<f64>, Option<f64>) {
        let mut t = Timelines {
            video: 0,
            nominal_seconds: Some(1001.0 / 24000.0),
            picture: PacketCoverage::default(),
            audio: BTreeMap::from([(1, Some(SoundCoverage::default()))]),
        };
        for line in lines {
            t.record(&line).unwrap();
        }
        (t.picture.seconds(), t.audio_seconds().get(&1).copied())
    }

    /// TrueHD as Matroska holds it: a packet every 1/1200 s, its time cut to a millisecond, and
    /// no duration.
    fn truehd(from: f64, to: f64) -> impl Iterator<Item = String> {
        let (first, last) = ((from * 1200.0) as u32, (to * 1200.0) as u32);
        (first..last).map(|n| {
            let time = (f64::from(n) / 1.2).floor() / 1000.0;
            format!("stream_index=1|pts_time={time:.6}|dts_time={time:.6}|duration_time=N/A")
        })
    }

    fn close(seconds: Option<f64>, to: f64) -> bool {
        seconds.is_some_and(|s| (s - to).abs() < 0.01)
    }

    #[test]
    fn frames_without_a_display_time_are_placed_by_their_decode_time() {
        // Two of three frames of a VC-1 file state when they are shown.
        let frames = (0..720).map(|n| {
            let time = f64::from(n) * 1001.0 / 24000.0;
            let shown = if n % 3 == 0 {
                "N/A".into()
            } else {
                format!("{time:.3}")
            };
            format!("stream_index=0|pts_time={shown}|dts_time={time:.3}|duration_time=0.041000")
        });
        let (picture, _) = measured(frames);
        assert!(close(picture, 30.03), "{picture:?}");
    }

    #[test]
    fn sound_packets_without_a_duration_last_until_the_next() {
        let (_, whole) = measured(truehd(0.0, 60.0));
        assert!(close(whole, 60.0), "{whole:?}");

        // One packet without any time, as the second of a real file, changes nothing.
        let untimed = "stream_index=1|pts_time=N/A|dts_time=N/A|duration_time=N/A".to_string();
        let mut lines: Vec<String> = truehd(0.0, 60.0).collect();
        lines[1] = untimed.clone();
        assert!(close(measured(lines).1, 60.0));

        // A hole is not sound, and neither is the end a cut-off track lacks.
        let (_, holed) = measured(truehd(0.0, 20.0).chain(truehd(50.0, 60.0)));
        assert!(close(holed, 30.0), "{holed:?}");
        let (_, cut) = measured(truehd(0.0, 20.0));
        assert!(close(cut, 20.0), "{cut:?}");

        // Without a time on any packet, and going back in time, a track has no length.
        assert_eq!(measured(vec![untimed; 50]).1, None);
        assert_eq!(measured(truehd(5.0, 9.0).chain(truehd(0.0, 4.0))).1, None);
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
