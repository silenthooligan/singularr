//! The sound of a video, for its subtitles (#665): how loud its dialogue is from moment to moment, and
//! the speech itself for a service that writes it down.
//!
//! ffmpeg decodes one track of the opened file, with the limits of [`probe_untrusted`]
//! (super::probe_untrusted). Gaps in the track are filled, so a moment keeps its time. The loudness
//! is worked out as the samples arrive and no sound is kept.
use super::{
    FFMPEG, Limits, MediaError, Probe, Stream, capped, run_reading, untrusted_args, words,
};
use std::ffi::OsString;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};

/// The time of one level, in seconds.
pub const LEVEL_SECONDS: f64 = 0.02;
/// The samples of [`speech`] a second: 16 bits each, one channel.
pub const SPEECH_RATE: u32 = 16_000;
const LEVEL_RATE: u32 = 8_000;
/// The samples of a loudness: 10 ms. A level is the mean of two.
const SAMPLES: u32 = LEVEL_RATE / 100;
/// The quietest loudness, in decibels.
const SILENT: f32 = -70.0;
/// The longest a whole track is decoded.
const DECODING: Duration = Duration::from_secs(1800);

fn tag<'a>(stream: &'a Stream, key: &str) -> Option<&'a str> {
    stream
        .tags
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v.as_str())
}

/// The language a track names.
pub fn language(stream: &Stream) -> Option<&str> {
    tag(stream, "language").filter(|l| !l.is_empty())
}

/// The track with the video's own dialogue: not a commentary and not a description for the blind. The
/// default one, else the first.
pub fn dialogue(probe: &Probe) -> Option<&Stream> {
    let set = |s: &Stream, flag: &str| s.disposition.get(flag) == Some(&1);
    let mut tracks = probe.streams.iter().filter(|s| {
        let title = tag(s, "title").unwrap_or_default().to_lowercase();
        s.codec_type.as_deref() == Some("audio")
            && ["comment", "visual_impaired"].iter().all(|f| !set(s, f))
            && ["commentary", "descriptive", "description", "isolated"]
                .iter()
                .all(|w| !title.contains(w))
    });
    tracks
        .clone()
        .find(|s| set(s, "default"))
        .or_else(|| tracks.next())
}

/// Where the dialogue of a track is: the center channel, where its layout has one, else all of it.
fn mixed(track: &Stream) -> &'static str {
    let layout = track.channel_layout.as_deref().unwrap_or_default();
    if ["5.", "6.", "7."].iter().any(|l| layout.starts_with(l)) {
        "pan=mono|c0=FC"
    } else {
        "aformat=channel_layouts=mono"
    }
}

fn arguments(track: &Stream, seek: Option<(f64, f64)>, rate: u32, filter: &str) -> Vec<OsString> {
    let mut args = words(&["-nostdin", "-v", "error", "-threads", "1"]);
    args.extend(untrusted_args());
    if let Some((from, _)) = seek {
        args.extend(words(&["-ss", &format!("{from:.3}")]));
    }
    args.extend(words(&[
        "-protocol_whitelist",
        "file",
        "-i",
        "/proc/self/fd/0",
        "-map",
        &format!("0:{}", track.index),
    ]));
    if let Some((_, seconds)) = seek {
        args.extend(words(&["-t", &format!("{seconds:.3}")]));
    }
    let mix = mixed(track);
    args.extend(words(&[
        "-af",
        &format!("{mix},aresample={rate}:async=1:first_pts=0{filter}"),
        "-ac",
        "1",
        "-ar",
        &rate.to_string(),
        "-f",
        "s16le",
        "pipe:1",
    ]));
    args
}

/// Loudness out of samples as they arrive.
#[derive(Default)]
struct Meter {
    odd: Option<u8>,
    sum: f64,
    samples: u32,
    half: Option<f32>,
    levels: Vec<f32>,
}

impl Meter {
    fn take(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            let Some(low) = self.odd.take() else {
                self.odd = Some(byte);
                continue;
            };
            let sample = f64::from(i16::from_le_bytes([low, byte])) / 32_768.0;
            self.sum += sample * sample;
            self.samples += 1;
            if self.samples == SAMPLES {
                let mean = self.sum / f64::from(SAMPLES);
                let loud = (10.0 * mean.max(1e-10).log10()) as f32;
                let loud = loud.clamp(SILENT, 0.0);
                (self.sum, self.samples) = (0.0, 0);
                match self.half.take() {
                    None => self.half = Some(loud),
                    Some(first) => self.levels.push((first + loud) / 2.0),
                }
            }
        }
    }
}

async fn metered(mut stream: impl AsyncRead + Unpin) -> Vec<f32> {
    let mut meter = Meter::default();
    let mut chunk = vec![0; 64 << 10];
    while let Ok(n) = stream.read(&mut chunk).await {
        if n == 0 {
            break;
        }
        meter.take(&chunk[..n]);
    }
    meter.levels
}

/// A run that ended well, or why not.
pub(super) fn ended(code: Option<i32>, stderr: &[u8]) -> Result<(), MediaError> {
    if code == Some(0) {
        return Ok(());
    }
    let said = String::from_utf8_lossy(stderr);
    Err(MediaError::Failed {
        program: FFMPEG.to_string(),
        status: code.map_or("a signal".to_string(), |c| c.to_string()),
        message: said.lines().last().unwrap_or_default().trim().to_string(),
    })
}

/// How loud the voices of a track are, in decibels: one level for every [`LEVEL_SECONDS`].
pub async fn loudness(file: std::fs::File, track: &Stream) -> Result<Vec<f32>, MediaError> {
    let voices = ",highpass=f=250,lowpass=f=3400";
    let limits = Limits {
        time: DECODING,
        ..Limits::default()
    };
    let (code, levels, stderr, _) = run_reading(
        Path::new(FFMPEG),
        &arguments(track, None, LEVEL_RATE, voices),
        None,
        limits,
        Stdio::from(file),
        metered,
    )
    .await?;
    // A damaged spot late in a file does not take away what was read of it.
    if levels.is_empty() {
        ended(code, &stderr)?;
    }
    Ok(levels)
}

/// The speech of a track from a moment on, for so many seconds: [`SPEECH_RATE`] samples a second.
pub async fn speech(
    file: std::fs::File,
    track: &Stream,
    from: f64,
    seconds: f64,
) -> Result<Vec<u8>, MediaError> {
    let most = ((seconds + 1.0) * f64::from(SPEECH_RATE)) as usize * 2;
    let limits = Limits {
        time: Duration::from_secs(600),
        ..Limits::default()
    };
    let (code, (audio, _), stderr, _) = run_reading(
        Path::new(FFMPEG),
        &arguments(track, Some((from, seconds)), SPEECH_RATE, ""),
        None,
        limits,
        Stdio::from(file),
        |stdout| capped(Some(stdout), most),
    )
    .await?;
    if audio.is_empty() {
        ended(code, &stderr)?;
    }
    Ok(audio)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn probe(streams: serde_json::Value) -> Probe {
        serde_json::from_value(json!({
            "format": { "format_name": "matroska,webm" }, "streams": streams
        }))
        .unwrap()
    }

    #[test]
    fn the_dialogue_is_not_a_commentary() {
        let audio = |index: u32, title: &str, flags: serde_json::Value| {
            json!({"index":index,"codec_type":"audio","disposition":flags,
                   "channel_layout":"5.1(side)","tags":{"language":"eng","title":title}})
        };
        let video = json!({"index":0,"codec_type":"video"});
        let read = probe(json!([
            video,
            audio(1, "Audio commentary by the crew", json!({})),
            audio(2, "", json!({"visual_impaired":1})),
            audio(3, "Surround", json!({})),
            audio(4, "", json!({"default":1})),
        ]));
        let track = dialogue(&read).unwrap();
        assert_eq!((track.index, language(track)), (4, Some("eng")));
        assert_eq!(mixed(track), "pan=mono|c0=FC");
        let read = probe(json!([video, audio(3, "Surround", json!({}))]));
        assert_eq!(dialogue(&read).unwrap().index, 3);
        assert!(dialogue(&probe(json!([video]))).is_none());
        let plain = probe(json!([{"index":1,"codec_type":"audio","channels":2}]));
        assert_eq!(
            mixed(&plain.streams[0]),
            "aformat=channel_layouts=mono",
            "no layout named"
        );
    }

    #[test]
    fn a_level_is_twenty_milliseconds_however_the_bytes_arrive() {
        let loud = 3_277_i16.to_le_bytes();
        let mut bytes: Vec<u8> = loud.iter().copied().cycle().take(320).collect();
        bytes.extend([0; 320]);
        bytes.extend([1; 7]);
        let mut whole = Meter::default();
        whole.take(&bytes);
        assert_eq!(whole.levels.len(), 2);
        assert!((whole.levels[0] + 20.0).abs() < 0.01, "{:?}", whole.levels);
        assert_eq!(whole.levels[1], SILENT);
        let mut pieces = Meter::default();
        for piece in bytes.chunks(3) {
            pieces.take(piece);
        }
        assert_eq!(pieces.levels, whole.levels);
    }
}
