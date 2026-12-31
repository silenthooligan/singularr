//! A text subtitle inside a video, as SubRip (#673).
//!
//! ffmpeg reads the opened file with the limits of [`probe_untrusted`](super::probe_untrusted).
use super::{FFMPEG, Limits, MediaError, capped, run_reading, untrusted_args, words};
use std::ffi::OsString;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

/// The longest a file is read for its text: all of it is.
const READING: Duration = Duration::from_secs(1800);
/// The largest text taken.
const TEXT_MAX: usize = 8 << 20;

fn arguments(index: u32) -> Vec<OsString> {
    let mut args = words(&["-nostdin", "-v", "error", "-threads", "1"]);
    args.extend(untrusted_args());
    args.extend(words(&[
        "-protocol_whitelist",
        "file",
        "-i",
        "/proc/self/fd/0",
        "-map",
        &format!("0:{index}"),
        "-c:s",
        "srt",
        "-f",
        "srt",
        "pipe:1",
    ]));
    args
}

/// The text of a track, by its number in the file. The styles of its lines may be in it as tags.
pub async fn text(file: std::fs::File, index: u32) -> Result<Vec<u8>, MediaError> {
    let limits = Limits {
        time: READING,
        ..Limits::default()
    };
    let (code, (text, cut), stderr, _) = run_reading(
        Path::new(FFMPEG),
        &arguments(index),
        None,
        limits,
        Stdio::from(file),
        |stdout| capped(Some(stdout), TEXT_MAX),
    )
    .await?;
    // Half a subtitle is none.
    super::sound::ended(code, &stderr)?;
    if cut {
        return Err(MediaError::Unreadable("the text is too large".into()));
    }
    Ok(text)
}
