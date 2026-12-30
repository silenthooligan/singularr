//! The subtitles: which tracks stay, and which of them carries only the lines spoken in another
//! language.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value, json};
use singularr_core::flow::{Subtitles, TextTracks};

use crate::media::{Media, Stream, language};
use crate::step::{Go, Keep, Step, Tool, from, span, words};

/// Subtitles that are pictures.
const PICTURES: [&str; 7] = [
    "hdmv_pgs_subtitle",
    "dvd_subtitle",
    "dvdsub",
    "pgssub",
    "dvb_subtitle",
    "dvbsub",
    "xsub",
];
/// Captions Matroska has no track for.
pub(crate) const NOT_CARRIED: [&str; 2] = ["eia_608", "eia_708"];
/// Text a check for a forced track reads.
const READABLE: [&str; 5] = ["subrip", "srt", "mov_text", "webvtt", "text"];

/// A forced track has at most this share of the full one's cues,
const MOST_CUES: f64 = 0.92;
/// at least this share of its cues stand in the full one too,
const LEAST_SHARED: f64 = 0.95;
/// at least this share of what only the full one has is speech (else the full one is the track for
/// the hard of hearing, and the other one is full),
const LEAST_SPEECH: f64 = 0.70;
/// and it has this many cues.
const LEAST_CUES: usize = 5;

struct Kept<'m> {
    source: &'m Stream,
    /// The language the step sets. `None`: the source's own.
    language: Option<String>,
    /// Written as SubRip: Matroska has no track for its form.
    convert: bool,
    forced: bool,
}

impl Kept<'_> {
    fn spoken(&self) -> String {
        self.language
            .clone()
            .unwrap_or_else(|| self.source.language())
    }
}

/// The text tracks the settings name, and the image tracks unless they are dropped.
fn choose<'m>(media: &'m Media, s: &Subtitles) -> (Vec<Kept<'m>>, Vec<(&'m Stream, String)>) {
    let wanted: Option<Vec<String>> = match &s.keep_text {
        Some(TextTracks::Languages(list)) => Some(list.iter().map(|l| language(l)).collect()),
        _ => None,
    };
    let (mut kept, mut dropped) = (Vec::new(), Vec::new());
    for t in media.of("subtitle") {
        let codec = t.codec();
        let as_it_is = |language: Option<String>| Kept {
            source: t,
            language,
            convert: codec == "mov_text",
            forced: false,
        };
        if PICTURES.contains(&codec.as_str()) {
            if s.drop_bitmap == Some(true) {
                dropped.push((t, "image subtitles".to_string()));
            } else {
                kept.push(as_it_is(None));
            }
        } else if NOT_CARRIED.contains(&codec.as_str()) {
            dropped.push((
                t,
                format!("{codec} closed captions are not carried in Matroska"),
            ));
        } else if s.keep_text == Some(TextTracks::None) {
            dropped.push((t, "text subtitles are not kept".to_string()));
        } else if let Some(wanted) = &wanted {
            let tag = t.language();
            // A track whose title says English is English, whatever its tag.
            let english =
                wanted.iter().any(|w| w == "eng") && t.title().to_lowercase().contains("english");
            if wanted.contains(&tag) {
                kept.push(as_it_is(Some(tag)));
            } else if english {
                kept.push(as_it_is(Some("eng".to_string())));
            } else {
                dropped.push((t, format!("language {tag}")));
            }
        } else {
            kept.push(as_it_is(None));
        }
    }
    (kept, dropped)
}

/// A name has one of these as a word of its own.
fn says(name: &str, list: &[&str]) -> bool {
    name.split(|c: char| !c.is_alphanumeric() && c != '_')
        .any(|w| list.iter().any(|l| w.eq_ignore_ascii_case(l)))
}

/// The text with everything from `open` to the next `close` taken out.
fn without(text: &str, open: char, close: char) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(open) {
        let Some(end) = rest[at..].find(close) else {
            break;
        };
        out.push_str(&rest[..at]);
        rest = &rest[at + end + close.len_utf8()..];
    }
    out.push_str(rest);
    out
}

/// The cues of a SubRip text: each as it is compared, and as it is written.
fn cues(text: &str) -> Vec<(String, String)> {
    let text = text.replace('\r', "");
    text.split("\n\n")
        .filter_map(|block| {
            let lines: Vec<&str> = block.trim().lines().collect();
            if lines.len() < 3 || !lines[1].contains("-->") {
                return None;
            }
            let raw = lines[2..].join(" ").trim().to_string();
            let bare = without(&without(&raw, '<', '>'), '{', '}').replace("- ", " ");
            let bare = bare
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .to_lowercase();
            (!bare.is_empty()).then_some((bare, raw))
        })
        .collect()
}

/// A cue describes a sound or names its speaker, as a track for the hard of hearing does.
fn describes(raw: &str) -> bool {
    if raw.contains(['[', '(', '♪']) {
        return true;
    }
    let Some((name, _)) = raw.split_once(':') else {
        return false;
    };
    name.chars().count() > 1
        && name.starts_with(|c: char| c.is_ascii_uppercase())
        && name
            .chars()
            .all(|c| c.is_ascii_uppercase() || [' ', '.', '\'', '-'].contains(&c))
}

struct Track<'t> {
    id: i64,
    name: &'t str,
    forced: bool,
    sdh: bool,
}

/// The unflagged forced track among the tracks of one language, and why it is that one, or why
/// none is.
fn forced(
    tracks: &[Track<'_>],
    texts: &BTreeMap<i64, Vec<(String, String)>>,
) -> (Option<i64>, String) {
    if tracks.iter().any(|t| t.forced) {
        return (None, "one is flagged".to_string());
    }
    if let Some(t) = tracks.iter().find(|t| says(t.name, &["forced"])) {
        return (Some(t.id), format!("its name is {}", t.name));
    }
    let none: Vec<(String, String)> = Vec::new();
    let of = |t: &Track<'_>| texts.get(&t.id).unwrap_or(&none);
    let plain: Vec<&Track<'_>> = tracks.iter().filter(|t| !t.sdh).collect();
    if plain.len() < 2 {
        return (None, "one full track".to_string());
    }
    let (mut full, mut least) = (plain[0], plain[0]);
    for t in &plain[1..] {
        if of(t).len() > of(full).len() {
            full = t;
        }
        if of(t).len() < of(least).len() {
            least = t;
        }
    }
    let (a, b) = (of(least), of(full));
    if a.len() < LEAST_CUES {
        return (None, format!("too few cues: {}", a.len()));
    }
    if a.len() as f64 > MOST_CUES * b.len() as f64 {
        return (None, format!("{} cues beside {}", a.len(), b.len()));
    }
    let in_full: BTreeSet<&str> = b.iter().map(|(n, _)| n.as_str()).collect();
    let shared = a
        .iter()
        .filter(|(n, _)| in_full.contains(n.as_str()))
        .count() as f64
        / a.len() as f64;
    if shared < LEAST_SHARED {
        return (
            None,
            format!("{:.0}% of its cues are shared", shared * 100.0),
        );
    }
    let in_least: BTreeSet<&str> = a.iter().map(|(n, _)| n.as_str()).collect();
    let only: Vec<&str> = b
        .iter()
        .filter(|(n, _)| !in_least.contains(n.as_str()))
        .map(|(_, raw)| raw.as_str())
        .collect();
    let speech =
        only.iter().filter(|raw| !describes(raw)).count() as f64 / only.len().max(1) as f64;
    if speech < LEAST_SPEECH {
        return (
            None,
            "the other track describes sounds, so this one is full".to_string(),
        );
    }
    (
        Some(least.id),
        format!("{} cues beside {} of the full track", a.len(), b.len()),
    )
}

/// The cues of these tracks, in one read of the source. A track that does not convert has none.
fn read(step: &mut Step<'_>, ids: &[i64]) -> Go<BTreeMap<i64, Vec<(String, String)>>> {
    let mut out = BTreeMap::new();
    if ids.is_empty() {
        return Ok(out);
    }
    let media = step.source()?;
    let mut args = from(&step.source_path(), &[]);
    let parts: Vec<(i64, String)> = ids.iter().map(|id| (*id, step.part())).collect();
    for (id, part) in &parts {
        args.extend(words(&[
            "-map",
            &format!("0:{id}"),
            "-c:s",
            "srt",
            "-f",
            "srt",
        ]));
        args.push(step.work(part));
    }
    step.run_for(Tool::Ffmpeg, args, Keep::Tail, None, span(&media))?;
    for (id, part) in &parts {
        let text = step.text(part)?;
        out.insert(*id, cues(text));
        step.drop_part(part)?;
    }
    Ok(out)
}

/// Mark the unflagged forced track among the kept text tracks of each language.
fn flag(step: &mut Step<'_>, kept: &mut [Kept<'_>]) -> Go<()> {
    let mut groups: BTreeMap<String, Vec<Track<'_>>> = BTreeMap::new();
    for k in kept.iter() {
        let t = k.source;
        if READABLE.contains(&t.codec().as_str()) {
            let name = t.title();
            groups.entry(k.spoken()).or_default().push(Track {
                id: t.index,
                name,
                forced: t.flag("forced"),
                sdh: t.flag("hearing_impaired") || says(name, &["sdh", "cc", "hi", "hearing"]),
            });
        }
    }
    groups.retain(|_, g| g.len() > 1 || g.iter().any(|t| says(t.name, &["forced"])));
    let ids: Vec<i64> = groups
        .values()
        .filter(|g| !g.iter().any(|t| t.forced || says(t.name, &["forced"])))
        .flatten()
        .map(|t| t.id)
        .collect();
    let texts = read(step, &ids)?;
    let mut found = Vec::new();
    for (language, tracks) in &groups {
        match forced(tracks, &texts) {
            (Some(id), why) => {
                step.note(format!("{language}: stream {id} flagged forced ({why})"));
                found.push(id);
            }
            (None, why) => step.note(format!("{language}: no track flagged ({why})")),
        }
    }
    for k in kept.iter_mut() {
        k.forced = found.contains(&k.source.index);
    }
    Ok(())
}

fn arguments(kept: &[Kept<'_>]) -> Vec<String> {
    let mut args = Vec::new();
    for (n, k) in kept.iter().enumerate() {
        args.extend(words(&[
            "-map",
            &format!("0:{}", k.source.index),
            &format!("-c:s:{n}"),
            if k.convert { "srt" } else { "copy" },
        ]));
        if let Some(l) = &k.language {
            args.extend(words(&[
                &format!("-metadata:s:s:{n}"),
                &format!("language={l}"),
            ]));
        }
        let flags: Vec<&str> = [
            ("default", k.source.flag("default")),
            ("forced", k.source.flag("forced") || k.forced),
            ("hearing_impaired", k.source.flag("hearing_impaired")),
        ]
        .into_iter()
        .filter_map(|(f, on)| on.then_some(f))
        .collect();
        let flags = if flags.is_empty() {
            "0".to_string()
        } else {
            flags.join("+")
        };
        args.extend(words(&[&format!("-disposition:s:{n}"), &flags]));
    }
    args
}

pub(crate) fn subtitles(step: &mut Step<'_>) -> Go<()> {
    let s: Subtitles = step.typed()?;
    let media = step.source()?;
    let (mut kept, dropped) = choose(&media, &s);
    if s.flag_forced == Some(true) && !kept.is_empty() {
        flag(step, &mut kept)?;
    }
    let tracks: Vec<Value> = kept
        .iter()
        .map(|k| {
            json!({
                "index": k.source.index,
                "codec": k.source.codec_name,
                "language": k.spoken(),
                "convert": k.convert.then_some("srt"),
                "forced": k.forced,
            })
        })
        .collect();
    let left: Vec<Value> = dropped
        .iter()
        .map(|(t, why)| json!({"index": t.index, "codec": t.codec_name, "why": why}))
        .collect();
    let flagged: Vec<i64> = kept
        .iter()
        .filter(|k| k.forced)
        .map(|k| k.source.index)
        .collect();
    step.measure("kept", json!(tracks));
    step.measure("dropped", json!(left));
    step.measure("flagged", json!(flagged));
    step.measure("retry_without", s.retry_without == Some(true));
    if kept.is_empty() {
        step.measure("product", json!({"kind": "subtitles"}));
        step.note("no subtitle track kept");
        return Ok(());
    }
    let counted = format!("kept {}, dropped {}", kept.len(), dropped.len());
    // No track needs another form: the join takes them from the source, with no read of it here.
    if !kept.iter().any(|k| k.convert) && crate::join::identify(step)?.is_some() {
        let mut props = Map::new();
        for k in &kept {
            let mut p = json!({
                "default": k.source.flag("default"),
                "forced": k.source.flag("forced") || k.forced,
            });
            if let Some(l) = &k.language {
                p["language"] = json!(l);
            }
            props.insert(k.source.index.to_string(), p);
        }
        let indexes: Vec<i64> = kept.iter().map(|k| k.source.index).collect();
        step.measure(
            "product",
            json!({"kind": "subtitles", "source": indexes, "props": props}),
        );
        step.note(format!("{counted}: the join takes them from the source"));
        return Ok(());
    }
    let part = step.part();
    let mut args = from(&step.source_path(), &[]);
    args.extend(arguments(&kept));
    args.extend(words(&[
        "-map_metadata:g",
        "-1",
        "-vn",
        "-an",
        "-dn",
        "-map_chapters",
        "-1",
        "-f",
        "matroska",
    ]));
    args.push(step.work(&part));
    step.run_or(
        "The copy of the subtitles",
        Tool::Ffmpeg,
        args.clone(),
        Keep::Tail,
        span(&media),
    )?;
    step.take(&part, "subtitles.mks")?;
    step.measure("arguments", json!(args));
    step.measure(
        "product",
        json!({"kind": "subtitles", "file": "work/subtitles.mks", "tracks": kept.len()}),
    );
    step.note(counted);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn srt(lines: &[&str]) -> Vec<(String, String)> {
        let text: String = lines
            .iter()
            .enumerate()
            .map(|(n, l)| {
                format!(
                    "{}\r\n00:00:0{n},000 --> 00:00:0{n},900\r\n{l}\r\n\r\n",
                    n + 1
                )
            })
            .collect();
        cues(&text)
    }

    fn track(id: i64, name: &str) -> Track<'_> {
        Track {
            id,
            name,
            forced: false,
            sdh: false,
        }
    }

    #[test]
    fn a_cue_is_compared_without_its_markup() {
        assert_eq!(
            srt(&["<i>- Hello,</i>  there"]),
            [(
                "hello, there".to_string(),
                "<i>- Hello,</i>  there".to_string()
            )]
        );
        assert!(cues("1\nno times\ntext").is_empty());
        assert_eq!(without("a < b", '<', '>'), "a < b");
    }

    #[test]
    fn the_track_with_only_the_foreign_lines_is_the_forced_one() {
        let foreign = ["uno", "dos", "tres", "cuatro", "cinco"];
        let mut all = foreign.to_vec();
        all.extend(["one", "two", "three", "four"]);
        let texts = BTreeMap::from([(2, srt(&foreign)), (3, srt(&all))]);
        let tracks = [track(3, ""), track(2, "")];
        assert_eq!(forced(&tracks, &texts).0, Some(2));
        // What only the longer one has describes sounds: it is the track for the hard of hearing,
        // and the shorter one is full.
        let mut sounds = foreign.to_vec();
        sounds.extend(["[door closes]", "MAN: Hello", "(music)", "♪"]);
        let texts = BTreeMap::from([(2, srt(&foreign)), (3, srt(&sounds))]);
        assert_eq!(forced(&tracks, &texts).0, None);
        // Two full tracks of one length.
        let texts = BTreeMap::from([(2, srt(&all)), (3, srt(&all))]);
        assert_eq!(forced(&tracks, &texts).0, None);
        // A name says it, with no cue read.
        let named = [track(3, "English"), track(2, "English (Forced)")];
        assert_eq!(forced(&named, &BTreeMap::new()).0, Some(2));
        assert_eq!(forced(&[track(1, "unforced")], &BTreeMap::new()).0, None);
    }
}
