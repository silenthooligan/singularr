//! What the node says of the output: that it decodes, and what is in it. Singularr makes the other
//! checks at the hand-back, on its own reading of the file.

use std::collections::BTreeMap;

use serde_json::{Value, json};
use singularr_core::flow::{Health, Verify};

use crate::media::{Media, side_type};
use crate::step::{Go, Keep, Step, Tool, failed, file_name, last_words, span, words};

/// The seconds a quick check decodes at the start, the middle and the end.
const WINDOW: f64 = 5.0;

/// Decode a file's video and audio, all of it or a stretch. `None`: it decodes clean, else what went
/// wrong: an error exit, or an error line of a demuxer or a decoder. The lines of ffmpeg's null
/// output are not the file's: it complains there about times that are sound in Matroska.
fn decode(
    step: &mut Step<'_>,
    path: &str,
    at: Option<f64>,
    whole: Option<u64>,
) -> Go<Option<String>> {
    let mut args = words(&["-nostdin", "-hide_banner", "-v", "error"]);
    if whole.is_some() {
        args.extend(words(&["-progress", "pipe:1", "-stats_period", "5"]));
    }
    args.extend(words(&["-protocol_whitelist", "file"]));
    if let Some(at) = at {
        args.extend(words(&[
            "-ss",
            &format!("{at:.3}"),
            "-t",
            &format!("{WINDOW:.3}"),
        ]));
    }
    args.extend(words(&[
        "-i", path, "-map", "0:v?", "-map", "0:a?", "-f", "null", "-",
    ]));
    let limit = at.map(|_| 1800);
    let got = step.run_for(Tool::Ffmpeg, args, Keep::Count, limit, whole)?;
    let lines: Vec<&str> = got
        .said
        .lines()
        .filter(|l| {
            !l.trim().is_empty()
                && !l.starts_with("[null @")
                && !l.contains("Last message repeated")
        })
        .collect();
    if got.code == Some(0) && lines.is_empty() {
        return Ok(None);
    }
    Ok(Some(last_words(&lines.join("\n"), got)))
}

/// Whether the output is sound, and in what words.
fn health(step: &mut Step<'_>, path: &str, mode: Health) -> Go<(bool, String)> {
    let args = words(&[
        "-v",
        "error",
        "-protocol_whitelist",
        "file",
        "-print_format",
        "json",
        "-show_streams",
        "-show_format",
        path,
    ]);
    let got = step.run_for(Tool::Ffprobe, args, Keep::All, Some(600), None)?;
    if got.code != Some(0) || !got.said.trim().is_empty() {
        return Ok((false, format!("ffprobe: {}", last_words(&got.said, got))));
    }
    let Ok(media) = serde_json::from_str::<Media>(&got.text) else {
        return Ok((false, "ffprobe gave no answer".to_string()));
    };
    if !media.matroska() {
        return Ok((false, "it is not Matroska".to_string()));
    }
    if media.streams.is_empty() {
        return Ok((false, "it has no streams".to_string()));
    }
    let read = format!("{} streams read", media.streams.len());
    if mode == Health::Thorough {
        return Ok(match decode(step, path, None, span(&media).or(Some(0)))? {
            Some(wrong) => (false, format!("{read}; decoding errors: {wrong}")),
            None => (true, format!("{read}; decoded to the end")),
        });
    }
    let length = media.seconds();
    let mut places = vec![0.0];
    if length > 2.0 * WINDOW {
        places.push(length / 2.0 - WINDOW / 2.0);
        places.push((length - WINDOW - 0.5).max(0.0));
    }
    for at in &places {
        if let Some(wrong) = decode(step, path, Some(*at), None)? {
            return Ok((
                false,
                format!("{read}; decoding errors at {at:.1} s: {wrong}"),
            ));
        }
    }
    let places: Vec<String> = places.iter().map(|at| format!("{at:.1}")).collect();
    Ok((
        true,
        format!("{read}; {WINDOW} s decoded at {} s", places.join(", ")),
    ))
}

pub(crate) fn verify(step: &mut Step<'_>) -> Go<()> {
    let s: Verify = step.typed()?;
    let out = step.joined()?;
    step.reads(out)?;
    let Some(mode) = s.health else {
        step.measure("checks", json!([]));
        step.note("Singularr makes the checks when the run is handed back");
        return Ok(());
    };
    let path = format!("{}/{out}", step.ask.dir);
    let (ok, detail) = health(step, &path, mode)?;
    step.measure(
        "checks",
        json!([{"check": "health", "mode": mode.id(), "ok": ok, "detail": detail}]),
    );
    step.note(format!(
        "health: {}, {detail}",
        if ok { "ok" } else { "failed" }
    ));
    if ok {
        Ok(())
    } else {
        failed(format!("The output's health check failed: {detail}"))
    }
}

/// Whether a video carries HDR10+: it rides on the frames, so the first one is read. `None`: it
/// cannot be read.
fn plus(step: &mut Step<'_>, path: &str, index: i64) -> Go<Option<bool>> {
    let args = words(&[
        "-v",
        "error",
        "-protocol_whitelist",
        "file",
        "-print_format",
        "json",
        "-select_streams",
        &index.to_string(),
        "-read_intervals",
        "%+#1",
        "-show_frames",
        "-show_entries",
        "frame=side_data_list",
        path,
    ]);
    let got = step.run_for(Tool::Ffprobe, args, Keep::All, Some(120), None)?;
    let read = serde_json::from_str::<Value>(&got.text).ok();
    Ok(read.filter(|_| got.code == Some(0)).map(|v| {
        v["frames"][0]["side_data_list"]
            .as_array()
            .into_iter()
            .flatten()
            .map(side_type)
            .any(|t| t.contains("2094-40") || t.contains("hdr10+"))
    }))
}

/// The run's end: the output stays in the run's folder, and `result.json` names it with what is in
/// it.
pub(crate) fn result(step: &mut Step<'_>) -> Go<()> {
    let out = step.joined()?;
    let size = step.reads(out)?;
    let path = format!("{}/{out}", step.ask.dir);
    let media = step.probe(&path)?;
    let mut seen = BTreeMap::new();
    for s in media.of("video").filter(|s| !s.cover()) {
        let answer = plus(step, &path, s.index)?;
        seen.insert(s.index, answer);
    }
    let output = json!({"path": path, "size": size, "streams": media.summary(&seen)});
    step.measure("output", output.clone());
    step.note(format!("{}, {size} bytes", file_name(&path)));
    step.output = Some(output);
    Ok(())
}
