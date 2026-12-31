//! The join: one Matroska file of what the steps made, with the source's chapters and attachments.
//! A kind of track no step makes is copied from the source.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{Map, Value, json};
use singularr_core::flow::verify::{INHERITED_COVER, INHERITED_FLOOR};
use singularr_core::flow::{Container, Format, StepKind, Subtitles};

use crate::media::{Media, Stream, round3};
use crate::step::{Go, Keep, Step, Tool, bare, failed, span, words};
use crate::subtitles::NOT_CARRIED;

/// A track this much shorter than the longest means the join lost something.
const TOLERANCE: f64 = 0.02;
/// The steps that make a part of the output.
const MAKES: [StepKind; 4] = [
    StepKind::Video,
    StepKind::ChooseByProbe,
    StepKind::Audio,
    StepKind::Subtitles,
];
/// The kinds of track in the order of the output, as mkvmerge names them, and as ffprobe does.
const KINDS: [(&str, &str); 3] = [
    ("video", "video"),
    ("audio", "audio"),
    ("subtitles", "subtitle"),
];

/// mkvmerge's view of a file.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Identified {
    container: Kind,
    tracks: Vec<Track>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Kind {
    recognized: bool,
    supported: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Track {
    id: i64,
    #[serde(rename = "type")]
    kind: String,
}

/// mkvmerge's view of the source. `None`: it cannot read it.
pub(crate) fn identify(step: &mut Step<'_>) -> Go<Option<Identified>> {
    let args = words(&["-J", &step.source_path()]);
    let got = step.run_for(Tool::Mkvmerge, args, Keep::All, Some(600), None)?;
    if got.code != Some(0) {
        return Ok(None);
    }
    Ok(serde_json::from_str::<Identified>(&got.text)
        .ok()
        .filter(|i| i.container.recognized && i.container.supported))
}

/// mkvmerge's track of each stream ffprobe counts: the n-th of a kind is the n-th of that kind to
/// both. A cover is an attachment to mkvmerge, and captions Matroska has no track for are nothing.
fn numbers(identified: &Identified, media: &Media) -> BTreeMap<i64, i64> {
    let mut out = BTreeMap::new();
    for (theirs, ours) in KINDS {
        let ids = identified.tracks.iter().filter(|t| t.kind == theirs);
        let streams = media
            .of(ours)
            .filter(|s| !s.cover() && !NOT_CARRIED.contains(&s.codec().as_str()));
        out.extend(streams.map(|s| s.index).zip(ids.map(|t| t.id)));
    }
    out
}

/// A part of the output.
enum Part {
    /// A file of `work`, by its path below the run's folder, and its tracks.
    Made { file: String, tracks: usize },
    /// Tracks of the source: ffprobe's index, and what the step set on it.
    Source(Vec<(i64, Value)>),
}

/// What goes into one join.
#[derive(Default)]
struct Parts {
    made: Vec<(&'static str, String, usize)>,
    source: Vec<(&'static str, Vec<(i64, Value)>)>,
}

/// The parts the steps before made, by kind. A kind a step made nothing of is there with no track; a
/// kind no step makes is not there.
fn made(step: &mut Step<'_>) -> Go<(BTreeMap<&'static str, Option<Part>>, bool)> {
    let mut parts = BTreeMap::new();
    let mut again = false;
    for (i, kind, entry) in step.earlier(&MAKES) {
        let evidence = step.evidence_of(i);
        if evidence["ok"] != true {
            return failed(format!("Step {i} ({}) has not run", kind.label()));
        }
        let what = match kind {
            StepKind::Audio => "audio",
            StepKind::Subtitles => "subtitles",
            _ => "video",
        };
        if kind == StepKind::Subtitles {
            again = Subtitles::deserialize(&entry["settings"])
                .is_ok_and(|s| s.retry_without == Some(true));
        }
        let product = &evidence["measured"]["product"];
        let part = if let Some(file) = product["file"].as_str() {
            Some(Part::Made {
                file: file.to_string(),
                tracks: product["tracks"].as_u64().unwrap_or(1) as usize,
            })
        } else {
            product["source"].as_array().map(|list| {
                Part::Source(
                    list.iter()
                        .filter_map(Value::as_i64)
                        .map(|i| (i, product["props"][i.to_string()].clone()))
                        .collect(),
                )
            })
        };
        parts.insert(what, part);
    }
    Ok((parts, again))
}

/// The source indexes of the audio the output carries. `None`: all of it.
fn kept_audio(step: &Step<'_>) -> Option<Vec<i64>> {
    let (i, ..) = step.earlier(&[StepKind::Audio]).pop()?;
    let tracks = step.evidence_of(i)["measured"]["tracks_out"].as_array()?;
    Some(tracks.iter().filter_map(|t| t["from"].as_i64()).collect())
}

/// The source's longest track of each kind, of those the output carries: a dropped dub counts for
/// nothing.
fn reference(media: &Media, kept: Option<&[i64]>) -> BTreeMap<&'static str, f64> {
    let mut out: BTreeMap<&'static str, f64> = BTreeMap::new();
    for (i, kind, seconds) in media.lengths() {
        if kind == "audio" && kept.is_some_and(|k| !k.contains(&i)) {
            continue;
        }
        let longest = out.entry(kind).or_default();
        *longest = longest.max(seconds);
    }
    out
}

/// The video and audio tracks shorter than the longest past the tolerance, less those the source had
/// as short already, in words. `None`: they agree.
fn short(made: &Media, source: &BTreeMap<&'static str, f64>) -> Option<String> {
    let lengths = made.lengths();
    let longest = lengths.iter().map(|(.., s)| *s).fold(0.0, f64::max);
    let whole = source.values().copied().fold(0.0, f64::max);
    let list: Vec<String> = lengths
        .iter()
        .filter(|(_, kind, s)| {
            let inherited = source
                .get(kind)
                .is_some_and(|r| *s >= r * INHERITED_COVER && *r >= whole * INHERITED_FLOOR);
            *s < longest * (1.0 - TOLERANCE) && !inherited
        })
        .map(|(i, kind, s)| format!("stream {i} ({kind}) {s:.1} s"))
        .collect();
    (!list.is_empty()).then(|| format!("{} against {longest:.1} s", list.join(", ")))
}

/// A year as a title is followed by.
fn year(word: &str) -> bool {
    let word = word.trim_matches(['(', ')', '[', ']', '{', '}']);
    word.len() == 4
        && word.bytes().all(|b| b.is_ascii_digit())
        && (word.starts_with("19") || word.starts_with("20"))
}

/// The output's title: the source's own, else what its name says before the year.
fn title(media: &Media, file: &str) -> Option<String> {
    if let Some(t) = media.title() {
        return Some(t.to_string());
    }
    let stem = file.rsplit_once('.').map_or(file, |(s, _)| s);
    let spaced = if stem.contains(' ') {
        stem.to_string()
    } else {
        stem.replace(['.', '_'], " ")
    };
    let words: Vec<&str> = spaced.split_whitespace().collect();
    // The title may be a year itself, so the first word is none.
    let end = words
        .iter()
        .skip(1)
        .position(|w| year(w) || w.starts_with(['[', '{']))
        .map_or(words.len(), |at| at + 1);
    let name = words[..end].join(" ");
    let name = name.trim_matches([' ', '-', '.']);
    (!name.is_empty()).then(|| name.to_string())
}

/// The output's name: the one the plan gives, else the source's own, ending in `.mkv`.
fn name(step: &Step<'_>) -> Go<String> {
    let planned = &step.ask.run["output"]["name"];
    let file = &step.ask.file;
    let stem = file.rsplit_once('.').map_or(file.as_str(), |(s, _)| s);
    let name = match planned {
        Value::Null => stem,
        v => v.as_str().unwrap_or_default(),
    };
    if !bare(name) || name.trim().is_empty() || name.starts_with('.') {
        return failed(format!("The output's name {name:?} is no file name"));
    }
    let name = if name.to_ascii_lowercase().ends_with(".mkv") {
        name.to_string()
    } else {
        format!("{name}.mkv")
    };
    if name.len() > 255 {
        return failed("The output's name is longer than a file name may be");
    }
    Ok(name)
}

/// The milliseconds the source's tracks move, and the work files'. ffmpeg writes its files from zero
/// whatever the source starts at; mkvmerge keeps the source's own times.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Sync {
    source: i64,
    work: i64,
}

/// mkvmerge's arguments: the work files in the order of the kinds, then the source with its chosen
/// tracks, its chapters and its attachments. Every input's tags are left out: mkvmerge writes each
/// track's length and statistics from what it muxed, and the checks read those.
fn arguments(
    to: &str,
    title: Option<&str>,
    parts: &Parts,
    source: Option<&str>,
    ids: &BTreeMap<i64, i64>,
    sync: Sync,
    folder: &str,
) -> Vec<String> {
    let mut order: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    let mut inputs: Vec<String> = Vec::new();
    for (file, (kind, path, tracks)) in parts.made.iter().enumerate() {
        for track in 0..*tracks {
            if sync.work != 0 {
                inputs.extend(words(&["--sync", &format!("{track}:{}", sync.work)]));
            }
            order
                .entry(kind)
                .or_default()
                .push(format!("{file}:{track}"));
        }
        inputs.extend(words(&[
            "--no-global-tags",
            "--no-track-tags",
            "--no-chapters",
            "--no-attachments",
            &format!("{folder}/{path}"),
        ]));
    }
    if let Some(source) = source {
        let file = parts.made.len();
        inputs.extend(words(&[
            "--no-global-tags",
            "--no-track-tags",
            "--no-buttons",
        ]));
        for (kind, choose, none) in [
            ("video", "--video-tracks", "--no-video"),
            ("audio", "--audio-tracks", "--no-audio"),
            ("subtitles", "--subtitle-tracks", "--no-subtitles"),
        ] {
            let tracks: Vec<(i64, &Value)> = parts
                .source
                .iter()
                .filter(|(k, _)| *k == kind)
                .flat_map(|(_, list)| list)
                .filter_map(|(i, set)| Some((*ids.get(i)?, set)))
                .collect();
            if tracks.is_empty() {
                inputs.push(none.to_string());
                continue;
            }
            let list: Vec<String> = tracks.iter().map(|(id, _)| id.to_string()).collect();
            inputs.extend(words(&[choose, &list.join(",")]));
            for (id, set) in tracks {
                if sync.source != 0 {
                    inputs.extend(words(&["--sync", &format!("{id}:{}", sync.source)]));
                }
                if let Some(l) = set["language"].as_str() {
                    inputs.extend(words(&["--language", &format!("{id}:{l}")]));
                }
                for (key, flag) in [
                    ("default", "--default-track-flag"),
                    ("forced", "--forced-display-flag"),
                ] {
                    if let Some(on) = set[key].as_bool() {
                        inputs.extend(words(&[flag, &format!("{id}:{}", u8::from(on))]));
                    }
                }
                order.entry(kind).or_default().push(format!("{file}:{id}"));
            }
        }
        inputs.push(source.to_string());
    }
    let mut args = words(&["--output", to]);
    let order: Vec<String> = KINDS
        .iter()
        .filter_map(|(k, _)| order.remove(k))
        .flatten()
        .collect();
    if !order.is_empty() {
        args.extend(words(&["--track-order", &order.join(",")]));
    }
    if let Some(title) = title {
        args.extend(words(&["--title", title]));
    }
    args.extend(inputs);
    args
}

/// The parts of the output: from the steps, and from the source what no step makes.
fn gather(
    step: &mut Step<'_>,
    media: &Media,
    ids: Option<&BTreeMap<i64, i64>>,
) -> Go<(Parts, bool)> {
    let (mut products, again) = made(step)?;
    let mut parts = Parts::default();
    for (kind, ours) in KINDS {
        match products.remove(kind) {
            Some(Some(Part::Made { file, tracks })) => {
                step.reads(&file)?;
                parts.made.push((kind, file, tracks));
            }
            Some(Some(Part::Source(list))) => parts.source.push((kind, list)),
            Some(None) => {}
            None => {
                let mut list = Vec::new();
                for s in media.of(ours).filter(|s| !s.cover()) {
                    if ids.is_none_or(|ids| ids.contains_key(&s.index)) {
                        list.push((s.index, Value::Null));
                    } else if kind == "subtitles" {
                        step.note(left(s));
                    } else {
                        return failed(left(s));
                    }
                }
                if !list.is_empty() {
                    parts.source.push((kind, list));
                }
            }
        }
    }
    let known = |i: &i64| ids.is_some_and(|ids| ids.contains_key(i));
    match parts
        .source
        .iter()
        .flat_map(|(_, list)| list)
        .find(|(i, _)| !known(i))
    {
        Some(_) if ids.is_none() => {
            failed("mkvmerge cannot read the source, and tracks of it go into the output")
        }
        Some((i, _)) => failed(format!("mkvmerge does not see stream {i} of the source")),
        None if parts.made.is_empty() && parts.source.is_empty() => {
            failed("Nothing is left to join")
        }
        None => Ok((parts, again)),
    }
}

fn left(s: &Stream) -> String {
    format!(
        "stream {} ({}) stays behind: mkvmerge cannot carry it",
        s.index,
        s.codec()
    )
}

/// Whether the output would be the source again: a step was asked to leave out or to mark tracks, and
/// it found none to. A flow that asks for nothing of the kind wants the file written anew.
fn same(step: &Step<'_>, media: &Media, parts: &Parts, name: &str) -> bool {
    let asked = step
        .earlier(&[StepKind::Audio, StepKind::Subtitles])
        .iter()
        .any(|(_, _, entry)| {
            entry["settings"]
                .as_object()
                .is_some_and(|s| s.keys().any(|k| k != "codec"))
        });
    let there: Vec<i64> = media
        .streams
        .iter()
        .filter(|s| !s.cover() && KINDS.iter().any(|(_, ours)| s.is(ours)))
        .map(|s| s.index)
        .collect();
    let taken: Vec<&(i64, Value)> = parts.source.iter().flat_map(|(_, list)| list).collect();
    let as_it_is = |(i, set): &(i64, Value)| {
        media
            .streams
            .iter()
            .find(|s| s.index == *i)
            .is_some_and(|s| {
                ["default", "forced"]
                    .iter()
                    .all(|f| set[*f].as_bool().is_none_or(|on| on == s.flag(f)))
                    && set["language"].as_str().is_none_or(|l| l == s.language())
            })
    };
    asked
        && name == step.ask.file
        && media.matroska()
        && parts.made.is_empty()
        && taken.len() == there.len()
        && there.iter().all(|i| taken.iter().any(|(t, _)| t == i))
        && taken.into_iter().all(as_it_is)
}

pub(crate) fn join(step: &mut Step<'_>) -> Go<()> {
    let media = step.source()?;
    let ids = identify(step)?.map(|i| numbers(&i, &media));
    let (mut parts, again) = gather(step, &media, ids.as_ref())?;
    let name = name(step)?;
    if same(step, &media, &parts, &name) {
        step.note("the file has every track as the flow wants it");
        step.not_needed = Some("Nothing to change".to_string());
        return Ok(());
    }
    if ids.is_none() {
        step.note(
            "mkvmerge cannot read the source: the output has no chapters or attachments of it",
        );
    }
    let title = title(&media, &step.ask.file);
    let kept = kept_audio(step);
    let reference = reference(&media, kept.as_deref());
    let source = step.source_path();
    let folder = step.ask.dir.clone();
    let start = media.start_ms();
    let ids = ids.map(|ids| (source, ids));
    let mut retried = false;
    let (part, args, sync, made) = loop {
        let mixed = !parts.made.is_empty() && !parts.source.is_empty();
        let sync = match start {
            _ if !mixed => Sync::default(),
            ..0 => Sync {
                source: -start,
                work: 0,
            },
            _ => Sync {
                source: 0,
                work: start,
            },
        };
        let part = step.part();
        let nothing = BTreeMap::new();
        let args = arguments(
            &step.work(&part),
            title.as_deref(),
            &parts,
            ids.as_ref().map(|(s, _)| s.as_str()),
            ids.as_ref().map_or(&nothing, |(_, ids)| ids),
            sync,
            &folder,
        );
        step.run_or(
            "The join",
            Tool::Mkvmerge,
            args.clone(),
            Keep::Tail,
            span(&media),
        )?;
        let made = step.probe(&step.work(&part))?;
        let subtitles = parts.made.iter().any(|(k, ..)| *k == "subtitles")
            || parts.source.iter().any(|(k, _)| *k == "subtitles");
        match short(&made, &reference).filter(|_| again && subtitles && !retried) {
            Some(why) => {
                step.note(format!(
                    "the tracks disagree ({why}): joined again without the subtitles"
                ));
                step.drop_part(&part)?;
                parts.made.retain(|(k, ..)| *k != "subtitles");
                parts.source.retain(|(k, _)| *k != "subtitles");
                step.forget_input("work/subtitles.mks");
                step.measure("retried_without_subtitles", true);
                retried = true;
            }
            None => break (part, args, sync, made),
        }
    };
    let size = step.take(&part, &name)?;
    let from_source: Map<String, Value> = parts
        .source
        .iter()
        .map(|(kind, list)| {
            let list: Vec<i64> = list.iter().map(|(i, _)| *i).collect();
            (kind.to_string(), json!(list))
        })
        .collect();
    step.measure("arguments", json!(args));
    step.measure("sync_ms", json!({"source": sync.source, "work": sync.work}));
    step.measure("source_tracks", from_source);
    step.measure("streams", made.summary(&BTreeMap::new()));
    step.measure("duration", round3(made.seconds()));
    step.measure(
        "product",
        json!({"kind": "output", "file": format!("work/{name}")}),
    );
    step.note(format!(
        "{name}: {} streams, {size} bytes",
        made.streams.len()
    ));
    Ok(())
}

/// The output's container: the join writes Matroska.
pub(crate) fn container(step: &mut Step<'_>) -> Go<()> {
    let s: Container = step.typed()?;
    if s.format == Some(Format::Mp4) {
        return failed("The step runner writes Matroska, not MP4");
    }
    step.note("the join writes Matroska");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn media(v: Value) -> Media {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn a_title_is_the_files_own_or_what_its_name_says_before_the_year() {
        let none = Media::default();
        let named = |f: &str| title(&none, f).unwrap();
        assert_eq!(
            named("Night Harbor (2019) [Bluray-1080p].mkv"),
            "Night Harbor"
        );
        assert_eq!(named("Night.Harbor.2019.1080p.WEB.mkv"), "Night Harbor");
        assert_eq!(named("2012 (2009).mkv"), "2012");
        assert_eq!(
            named("Harbor - S01E02 - Tides [WEBDL-1080p].mkv"),
            "Harbor - S01E02 - Tides"
        );
        let own = media(json!({"format": {"tags": {"title": " Harbor "}}}));
        assert_eq!(title(&own, "x.mkv").as_deref(), Some("Harbor"));
    }

    #[test]
    fn a_track_the_source_had_as_short_is_not_missing() {
        let made = media(json!({"streams": [
            {"index": 0, "codec_type": "video", "duration": "100"},
            {"index": 1, "codec_type": "audio", "duration": "95"},
        ]}));
        let short_of =
            |audio: f64| short(&made, &BTreeMap::from([("video", 100.0), ("audio", audio)]));
        assert_eq!(short_of(95.0), None);
        assert!(short_of(100.0).unwrap().contains("stream 1 (audio) 95.0 s"));
    }

    #[test]
    fn mkvmerge_counts_the_tracks_of_a_kind_and_not_covers_or_captions() {
        let source = media(json!({"streams": [
            {"index": 0, "codec_type": "video", "codec_name": "mjpeg", "disposition": {"attached_pic": 1}},
            {"index": 1, "codec_type": "video", "codec_name": "h264"},
            {"index": 2, "codec_type": "subtitle", "codec_name": "eia_608"},
            {"index": 3, "codec_type": "audio", "codec_name": "aac"},
            {"index": 4, "codec_type": "subtitle", "codec_name": "subrip"},
        ]}));
        let seen: Identified = serde_json::from_value(json!({"tracks": [
            {"id": 0, "type": "video"}, {"id": 1, "type": "audio"}, {"id": 2, "type": "subtitles"},
        ]}))
        .unwrap();
        assert_eq!(
            numbers(&seen, &source),
            BTreeMap::from([(1, 0), (3, 1), (4, 2)])
        );
    }
}
