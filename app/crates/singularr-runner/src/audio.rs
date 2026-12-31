//! The audio: which tracks stay, and what each of them becomes.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{Value, json};
use singularr_core::flow::{Audio, AudioCodec, AudioDefault, CompatCodec, Languages, Tracks};
use singularr_core::tracks::{dub, spoken};

use crate::media::{Media, Stream, language};
use crate::step::{Go, Keep, Step, Tool, failed, from, span, words};

/// The channel layouts a setting names, and their channels.
const LAYOUTS: [(&str, i64); 3] = [("2.0", 2), ("5.1", 6), ("7.1", 8)];
/// Opus by layout in bit/s where the settings name no bitrate, and the least a track gets.
const OPUS: [i64; 3] = [192_000, 640_000, 896_000];
const OPUS_FLOOR: [i64; 3] = [96_000, 192_000, 256_000];
/// The flags a copied track keeps beside the default one, which the step sets.
const KEPT_FLAGS: [&str; 3] = ["comment", "hearing_impaired", "visual_impaired"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    Original,
    Extra,
    /// Copied with everything the file has.
    Kept,
    /// The best track, whatever its language.
    Best,
    Commentary,
}

struct Chosen<'m> {
    stream: &'m Stream,
    language: String,
    role: Role,
}

#[derive(Default)]
struct Choice<'m> {
    chosen: Vec<Chosen<'m>>,
    dropped: Vec<(i64, String)>,
    notes: Vec<String>,
    /// Each track whose speech had a say: its tag, and what was heard in it.
    speech: Vec<Value>,
    /// The first track whose speech decides here, and that nobody listened to.
    unheard: Option<i64>,
}

/// Languages a speech service takes for one another: what is heard as one may be the other.
const ALIKE: [&[&str]; 5] = [
    &["zho", "cmn", "yue"],
    &["nor", "nob", "nno"],
    &["hrv", "srp", "bos", "hbs"],
    &["hin", "urd"],
    &["msa", "zsm", "ind"],
];

fn alike(a: &str, b: &str) -> bool {
    a == b || ALIKE.iter().any(|of| of.contains(&a) && of.contains(&b))
}

/// The language heard in a track, by its stream. `und`: nothing that could be named. A track nobody
/// listened to is not there.
pub(crate) type Heard = BTreeMap<i64, String>;

/// What Singularr wrote into `run.json` of the speech it had named.
fn heard_in(run: &Value) -> Heard {
    run["heard"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(i, l)| Some((i.parse().ok()?, l.as_str()?.to_string())))
        .collect()
}

/// The next track to listen to for this audio step, of those not heard so far: the choice of the
/// tracks is walked with what is known, up to the first one whose speech it wants. `None`: it has all
/// it needs, the settings ask for no speech, or the source does not read.
pub fn unheard(
    source: &Value,
    settings: &Value,
    original: Option<&str>,
    heard: &Heard,
) -> Option<i64> {
    let media = Media::deserialize(source).ok()?;
    let s = Audio::deserialize(settings).ok()?;
    let original = original.map(language).filter(|l| l != "und");
    choose(&media, &s, original.as_deref(), heard).ok()?.unheard
}

/// One track of the output.
struct Out<'m> {
    source: &'m Stream,
    action: &'static str,
    codec: String,
    channels: i64,
    bps: Option<i64>,
    language: Option<String>,
    title: Option<String>,
    default: bool,
}

impl Out<'_> {
    /// Its sound is taken as it is.
    fn taken(&self) -> bool {
        matches!(self.action, "copy" | "pass" | "lossless")
    }
}

fn codec_rank(s: &Stream) -> i64 {
    match s.codec().as_str() {
        "truehd" => 100,
        "mlp" => 95,
        "opus" => 90,
        "dts_hd" | "dtshd" => 85,
        "dts" => 80,
        "flac" => 75,
        "eac3" => 70,
        "ac3" => 60,
        "aac" => 40,
        "mp3" => 20,
        _ => 0,
    }
}

/// The order of tracks: channels, then codec, then bitrate.
fn score(s: &Stream) -> f64 {
    (s.channels.unwrap_or(0) * 1000 + codec_rank(s)) as f64 + s.bps() as f64 / 100_000.0
}

fn lossless(s: &Stream) -> bool {
    let codec = s.codec();
    let master = s
        .profile
        .as_deref()
        .is_some_and(|p| p.to_lowercase().split_whitespace().any(|w| w == "ma"));
    matches!(codec.as_str(), "truehd" | "mlp" | "flac" | "alac")
        || codec.starts_with("pcm_")
        || (codec == "dts" && master)
}

/// The tracks a step keeps, in the order of the output. A commentary goes with
/// `commentary = drop`. With `languages`, the best track of the original language and of each
/// language named beside it, by channels, codec and bitrate; a track tagged with another language is
/// never taken. Without: `codec = copy` keeps every track, `default = keep` the one best track
/// whatever its language, and anything else is `languages = original`. With `asr`, what was heard in
/// a track goes before its tag.
fn choose<'m>(
    media: &'m Media,
    s: &Audio,
    original: Option<&str>,
    heard: &Heard,
) -> Go<Choice<'m>> {
    let mut out = Choice::default();
    let (aside, main): (Vec<&Stream>, Vec<&Stream>) = media.of("audio").partition(|t| t.aside());
    let aside: Vec<Chosen<'m>> = if s.commentary == Some(Tracks::Drop) {
        out.dropped
            .extend(aside.iter().map(|t| (t.index, "commentary".to_string())));
        Vec::new()
    } else {
        aside
            .into_iter()
            .map(|t| Chosen {
                stream: t,
                language: t.language(),
                role: Role::Commentary,
            })
            .collect()
    };
    if main.is_empty() {
        out.notes.push(
            if aside.is_empty() {
                "the source has no audio"
            } else {
                "the source has no audio track but commentary"
            }
            .to_string(),
        );
        out.chosen = aside;
        return Ok(out);
    }
    if s.languages.is_none() && s.codec == Some(AudioCodec::Copy) {
        let main = if s.dubs == Some(Tracks::Drop) {
            without_dubs(&mut out, main, original)
        } else {
            main
        };
        out.chosen = main
            .into_iter()
            .map(|t| Chosen {
                stream: t,
                language: t.language(),
                role: Role::Kept,
            })
            .chain(aside)
            .collect();
        return Ok(out);
    }
    if s.languages.is_none() && s.default == Some(AudioDefault::Keep) {
        let rank = |t: &Stream| (t.channels.unwrap_or(0), codec_rank(t), t.bps());
        let mut best = main[0];
        for t in &main[1..] {
            if rank(t) > rank(best) {
                best = t;
            }
        }
        out.dropped.extend(
            main.iter()
                .filter(|t| t.index != best.index)
                .map(|t| (t.index, "not the best track".to_string())),
        );
        out.notes.push(format!(
            "the best track: stream {}, {} channels, its own language {}",
            best.index,
            best.channels.unwrap_or(0),
            best.language()
        ));
        out.chosen.push(Chosen {
            stream: best,
            language: best.language(),
            role: Role::Best,
        });
        out.chosen.extend(aside);
        return Ok(out);
    }
    let Some(original) = original else {
        return failed("The title's original language is not known, and the step keeps its audio");
    };
    by_language(&mut out, &main, s, original, heard);
    out.chosen.extend(aside);
    Ok(out)
}

/// The tracks less those in other languages than the original's. All of them where the original is not
/// known, or no track is tagged with it: a file is not left without sound for a tag.
fn without_dubs<'m>(
    out: &mut Choice<'m>,
    main: Vec<&'m Stream>,
    original: Option<&str>,
) -> Vec<&'m Stream> {
    let Some(original) = original else {
        out.notes
            .push("the original language is not known: every track stays".to_string());
        return main;
    };
    let name = spoken(original);
    if name.is_none() || !main.iter().any(|t| spoken(&t.language()) == name) {
        out.notes
            .push(format!("no track is tagged {original}: every track stays"));
        return main;
    }
    let (dubs, kept): (Vec<&Stream>, Vec<&Stream>) =
        main.into_iter().partition(|t| dub(&t.language(), original));
    out.dropped.extend(
        dubs.iter()
            .map(|t| (t.index, format!("a dub in {}", t.language()))),
    );
    kept
}

/// The best track of the original language, and of each language named beside it. Speech that names no
/// language, or none that was listened to, leaves the tag to decide.
fn by_language<'m>(
    out: &mut Choice<'m>,
    main: &[&'m Stream],
    s: &Audio,
    original: &str,
    heard: &Heard,
) {
    let mut wanted: Vec<String> = Vec::new();
    if let Some(Languages::OriginalAnd(more)) = &s.languages {
        for l in more.iter().map(|l| language(l)) {
            if l != "und" && l != original && !wanted.contains(&l) {
                wanted.push(l);
            }
        }
    }
    let allowed = |l: &str| l == "und" || l == original || wanted.iter().any(|w| w == l);
    let mut candidates: Vec<(&Stream, String)> = main
        .iter()
        .map(|t| (*t, t.language()))
        .filter(|(_, l)| allowed(l))
        .collect();
    if candidates.is_empty() {
        // The tags rule out every track: then they say nothing, and every track is a candidate.
        let names: Vec<&str> = std::iter::once(original)
            .chain(wanted.iter().map(String::as_str))
            .collect();
        out.notes.push(format!(
            "no track is tagged {} or untagged: every track is a candidate",
            names.join(", ")
        ));
        candidates = main.iter().map(|t| (*t, "und".to_string())).collect();
    } else {
        out.dropped.extend(
            main.iter()
                .filter(|t| !allowed(&t.language()))
                .map(|t| (t.index, format!("language {}", t.language()))),
        );
    }
    candidates.sort_by(|a, b| score(b.0).total_cmp(&score(a.0)));
    // One track tagged as the original, and nothing else wanted: it stays, whatever is said in it.
    let settled = wanted.is_empty() && matches!(candidates.as_slice(), [(_, l)] if l == original);
    let listens = s.asr == Some(true) && !settled;
    let mut found = false;
    for (t, tag) in &candidates {
        if found && wanted.is_empty() {
            out.dropped.push((
                t.index,
                "its language was found in another track".to_string(),
            ));
            continue;
        }
        let said = heard.get(&t.index).filter(|_| listens).map(|l| language(l));
        if listens {
            if said.is_none() && out.unheard.is_none() {
                out.unheard = Some(t.index);
            }
            let tagged = t.language();
            out.speech
                .push(json!({"index": t.index, "tagged": tagged, "heard": said}));
            out.notes.push(format!(
                "stream {}: tagged {tagged}, {}",
                t.index,
                match said.as_deref() {
                    None => "not listened to".to_string(),
                    Some("und") => "no language heard".to_string(),
                    Some(l) => format!("speech {l}"),
                }
            ));
        }
        let said = said.filter(|l| l != "und");
        let is_original = match &said {
            Some(l) => alike(l, original),
            None => tag == original || tag == "und",
        };
        if !found && is_original {
            found = true;
            out.chosen.push(Chosen {
                stream: t,
                language: original.to_string(),
                role: Role::Original,
            });
        } else if let Some(at) = wanted
            .iter()
            .position(|w| w == tag || said.as_ref().is_some_and(|l| alike(l, w)))
        {
            out.chosen.push(Chosen {
                stream: t,
                language: wanted.remove(at),
                role: Role::Extra,
            });
        } else {
            let why = said.map_or_else(|| format!("language {tag}"), |l| format!("speech {l}"));
            out.dropped.push((t.index, why));
        }
    }
    if out.chosen.is_empty() {
        // Every track speaks another language than the title's. A film is not left without sound.
        let (best, tag) = &candidates[0];
        out.notes.push(format!(
            "no track was confirmed as {original}: the best one is kept with its own tag"
        ));
        out.dropped.retain(|(i, _)| *i != best.index);
        out.chosen.push(Chosen {
            stream: best,
            language: tag.clone(),
            role: Role::Original,
        });
    } else if !found {
        out.notes.push(format!(
            "no track of the original language {original} was found"
        ));
    }
    out.chosen.sort_by_key(|c| c.role != Role::Original);
}

/// The place of a track's channels in a table by layout.
fn place(channels: i64, seven: bool) -> usize {
    match channels {
        ..=2 => 0,
        3..=6 => 1,
        _ if seven => 2,
        _ => 1,
    }
}

/// A bitrate: the target, and with `never_above` no more than the source's own, but never under the
/// floor. Encoding at more than the source has adds size and no quality.
fn bitrate(target: i64, floor: i64, source: i64, never_above: bool) -> i64 {
    if never_above && source > 0 {
        floor.max(target.min(source))
    } else {
        target
    }
}

fn layout(channels: i64) -> String {
    match channels {
        1 => "1.0".to_string(),
        n => LAYOUTS
            .iter()
            .find(|(_, c)| *c == n)
            .map_or_else(|| format!("{n} channels"), |(w, _)| w.to_string()),
    }
}

/// The track that gets a compatibility track beside it, where the tracks are copied: each language
/// the settings name has one, and of tracks kept only because the file has them the one that plays
/// first. None where the file has such a track already.
fn compat_beside(c: &Chosen<'_>, chosen: &[Chosen<'_>], codec: &str, most: i64) -> bool {
    let kept = |x: &&Chosen<'_>| x.role == Role::Kept;
    let lead = chosen
        .iter()
        .filter(kept)
        .find(|x| x.stream.flag("default"))
        .or_else(|| chosen.iter().find(kept));
    let there = chosen.iter().any(|x| {
        x.role != Role::Commentary
            && x.language == c.language
            && x.stream.codec() == codec
            && x.stream.channels.unwrap_or(0) <= most
    });
    !there && (c.role != Role::Kept || lead.is_some_and(|l| l.stream.index == c.stream.index))
}

/// The tracks of the output, in their order. `original`: the title's original language.
fn outputs<'m>(chosen: &[Chosen<'m>], s: &Audio, original: Option<&str>) -> Vec<Out<'m>> {
    let copies = s.codec == Some(AudioCodec::Copy);
    // A 7.1 source stays 7.1, unless the settings give bitrates and none for it.
    let seven = s.bitrates.is_empty() || s.bitrates.contains_key("7.1");
    let never_above = s.never_above_source == Some(true);
    let mut outs: Vec<Out<'m>> = Vec::new();
    for c in chosen {
        let t = c.stream;
        let channels = t.channels.filter(|n| *n > 0).unwrap_or(2);
        let source = t.bps();
        let as_it_is = |action: &'static str| Out {
            source: t,
            action,
            codec: t.codec(),
            channels,
            bps: None,
            language: Some(c.language.clone()),
            title: None,
            default: false,
        };
        if c.role == Role::Commentary {
            outs.push(as_it_is("copy"));
            continue;
        }
        let want = match channels {
            ..=2 => channels,
            7.. if seven => 8,
            _ => 6,
        };
        if copies {
            outs.push(as_it_is("copy"));
        } else if s.pass_target == Some(true) && t.codec() == "opus" && channels == want {
            outs.push(as_it_is("pass"));
        } else {
            let at = place(channels, seven);
            let target = s
                .bitrates
                .get(LAYOUTS[at].0)
                .map_or(OPUS[at], |kbps| i64::from(*kbps) * 1000);
            outs.push(Out {
                source: t,
                action: "encode",
                codec: "opus".to_string(),
                channels: want,
                bps: Some(bitrate(target, OPUS_FLOOR[at], source, never_above)),
                language: Some(c.language.clone()),
                title: Some(format!("Opus {}", layout(want))),
                default: false,
            });
        }
        if let Some(compat) = s.compat.as_ref().filter(|_| channels > 2) {
            let most = LAYOUTS
                .iter()
                .find(|(w, _)| *w == compat.channels)
                .map_or(6, |(_, n)| *n);
            if copies && !compat_beside(c, chosen, compat.codec.id(), most) {
                continue;
            }
            let channels = channels.min(most);
            let floor = match compat.codec {
                CompatCodec::Aac => [96_000, 192_000],
                CompatCodec::Eac3 | CompatCodec::Ac3 => [128_000, 256_000],
            }[place(channels, false)];
            outs.push(Out {
                source: t,
                action: "compat",
                codec: compat.codec.id().to_string(),
                channels,
                bps: Some(bitrate(
                    i64::from(compat.kbps) * 1000,
                    floor,
                    source,
                    never_above,
                )),
                language: Some(c.language.clone()),
                title: Some(format!(
                    "{} {}",
                    compat.codec.id().to_uppercase(),
                    layout(channels)
                )),
                default: false,
            });
        }
        if !copies && s.lossless == Some(Tracks::Keep) && lossless(t) {
            outs.push(as_it_is("lossless"));
        }
    }
    // The default: the original's track, or with `default = keep` what the source's own became.
    // Tracks copied with no word on it keep the source's own.
    let own = || outs.iter().position(|o| o.source.flag("default"));
    let pick = match s.default {
        Some(AudioDefault::Keep) => own(),
        None if copies => own(),
        _ if copies => outs
            .iter()
            .position(|o| o.language.as_deref() == original && !o.source.aside())
            .or_else(own),
        _ => None,
    }
    .unwrap_or(0);
    if let Some(o) = outs.get_mut(pick) {
        o.default = true;
    }
    outs
}

/// ffmpeg's arguments for these tracks. An encode gets its own tags; a track taken as it is keeps
/// the source's, and its flags for a commentary and for impaired hearing or sight.
fn arguments(outs: &[Out<'_>]) -> Vec<String> {
    let mut args = Vec::new();
    for (n, o) in outs.iter().enumerate() {
        let from = o.source.index;
        args.extend(words(&["-map", &format!("0:{from}")]));
        let kbps = format!("{}k", o.bps.unwrap_or(0) / 1000);
        if o.taken() {
            // Once one stream has a mapping (the encodes below), ffmpeg copies no stream's tags by
            // itself.
            args.extend(words(&[
                &format!("-c:a:{n}"),
                "copy",
                &format!("-map_metadata:s:a:{n}"),
                &format!("0:s:{from}"),
            ]));
        } else {
            let opus = o.action == "encode";
            args.extend(words(&[
                &format!("-c:a:{n}"),
                if opus { "libopus" } else { &o.codec },
                &format!("-b:a:{n}"),
                &kbps,
                &format!("-ac:a:{n}"),
                &o.channels.to_string(),
            ]));
            if opus {
                args.extend(words(&["-vbr", "on", "-compression_level", "10"]));
            }
            args.extend(words(&[&format!("-map_metadata:s:a:{n}"), "-1"]));
        }
        if let Some(l) = &o.language {
            args.extend(words(&[
                &format!("-metadata:s:a:{n}"),
                &format!("language={l}"),
            ]));
        }
        if let Some(t) = &o.title {
            args.extend(words(&[
                &format!("-metadata:s:a:{n}"),
                &format!("title={t}"),
            ]));
        }
        let mut flags: Vec<&str> = Vec::new();
        if o.default {
            flags.push("default");
        }
        if o.taken() {
            flags.extend(KEPT_FLAGS.iter().filter(|f| o.source.flag(f)));
        }
        let flags = if flags.is_empty() {
            "0".to_string()
        } else {
            flags.join("+")
        };
        args.extend(words(&[&format!("-disposition:a:{n}"), &flags]));
    }
    args
}

/// The film's tracks copied as they are: the join takes them from the source.
fn copied(step: &mut Step<'_>, chosen: &[Chosen<'_>], s: &Audio, original: Option<&str>) -> Go<()> {
    let indexes: Vec<i64> = chosen.iter().map(|c| c.stream.index).collect();
    // The original's track is the one that plays first, where the setting asks for that and the
    // file has one. Else each track keeps its flag.
    let first = if s.default == Some(AudioDefault::Original) {
        chosen
            .iter()
            .find(|c| c.role == Role::Original)
            .or_else(|| {
                let of_original =
                    |c: &&Chosen<'_>| c.role == Role::Kept && Some(c.language.as_str()) == original;
                chosen
                    .iter()
                    .filter(of_original)
                    .find(|c| c.stream.flag("default"))
                    .or_else(|| chosen.iter().find(of_original))
            })
            .map(|c| c.stream.index)
    } else {
        None
    };
    let mut props = serde_json::Map::new();
    if let Some(first) = first {
        for i in &indexes {
            props.insert(i.to_string(), json!({"default": *i == first}));
        }
        step.note(format!("stream {first} plays first"));
    }
    let out: Vec<Value> = indexes
        .iter()
        .map(|i| json!({"from": i, "action": "copy", "default": first.map(|f| f == *i)}))
        .collect();
    step.measure("tracks_out", json!(out));
    if crate::join::identify(step)?.is_some() {
        step.measure(
            "product",
            json!({"kind": "audio", "source": indexes, "props": props}),
        );
        step.note(format!(
            "tracks {indexes:?} copied: the join takes them from the source"
        ));
        return Ok(());
    }
    // mkvmerge cannot read the source: ffmpeg copies the tracks out of it.
    let part = step.part();
    let media = step.source()?;
    let mut args = from(&step.source_path(), &[]);
    for (n, i) in indexes.iter().enumerate() {
        args.extend(words(&["-map", &format!("0:{i}")]));
        if let Some(first) = first {
            let flag = if *i == first { "+default" } else { "-default" };
            args.extend(words(&[&format!("-disposition:a:{n}"), flag]));
        }
    }
    args.extend(words(&[
        "-c",
        "copy",
        "-map_chapters",
        "-1",
        "-f",
        "matroska",
    ]));
    args.push(step.work(&part));
    step.run_or(
        "The copy of the audio",
        Tool::Ffmpeg,
        args,
        Keep::Tail,
        span(&media),
    )?;
    step.take(&part, "audio.mka")?;
    step.measure(
        "product",
        json!({"kind": "audio", "file": "work/audio.mka", "tracks": indexes.len()}),
    );
    Ok(())
}

pub(crate) fn audio(step: &mut Step<'_>) -> Go<()> {
    let s: Audio = step.typed()?;
    let media = step.source()?;
    let copies = s.codec == Some(AudioCodec::Copy);
    let original = step.ask.run["title"]["original_language"]
        .as_str()
        .map(language)
        .filter(|l| l != "und");
    if s.languages.is_some() || (!copies && s.default != Some(AudioDefault::Keep)) {
        match &original {
            Some(l) => step.note(format!("original language {l}")),
            None => return failed("The title's original language is not known"),
        }
    }
    let Choice {
        chosen,
        dropped,
        notes,
        speech,
        unheard: _,
    } = choose(&media, &s, original.as_deref(), &heard_in(&step.ask.run))?;
    for n in notes {
        step.note(n);
    }
    let of_audio = |m: &Media| -> Vec<Value> {
        let all = m.summary(&BTreeMap::new());
        all.as_array()
            .into_iter()
            .flatten()
            .filter(|t| t["type"] == "audio")
            .cloned()
            .collect()
    };
    step.measure("tracks_in", json!(of_audio(&media)));
    if !speech.is_empty() {
        step.measure("speech", json!(speech));
    }
    let dropped: Vec<Value> = dropped
        .iter()
        .map(|(i, why)| json!({"index": i, "why": why}))
        .collect();
    step.measure("dropped", json!(dropped));
    if chosen.is_empty() {
        step.measure("product", json!({"kind": "audio"}));
        step.measure("tracks_out", json!([]));
        return Ok(());
    }
    let outs = outputs(&chosen, &s, original.as_deref());
    if copies && outs.iter().all(Out::taken) {
        return copied(step, &chosen, &s, original.as_deref());
    }
    let part = step.part();
    let mut args = from(&step.source_path(), &[]);
    args.extend(arguments(&outs));
    args.extend(words(&[
        "-map_metadata:g",
        "-1",
        "-vn",
        "-sn",
        "-dn",
        "-map_chapters",
        "-1",
        "-f",
        "matroska",
    ]));
    args.push(step.work(&part));
    step.run_or(
        "The audio encode",
        Tool::Ffmpeg,
        args.clone(),
        Keep::Tail,
        span(&media),
    )?;
    step.take(&part, "audio.mka")?;
    let path = step.work("audio.mka");
    let made = of_audio(&step.probe(&path)?);
    step.measure("arguments", json!(args));
    let tracks: Vec<Value> = outs
        .iter()
        .enumerate()
        .map(|(n, o)| {
            json!({
                "from": o.source.index,
                "action": o.action,
                "codec": o.codec,
                "channels": o.channels,
                "kbps": o.bps.map(|b| b / 1000),
                "language": o.language,
                "title": o.title,
                "default": o.default,
                "duration": made.get(n).map(|m| m["duration"].clone()),
            })
        })
        .collect();
    step.measure("tracks_out", json!(tracks));
    step.measure(
        "product",
        json!({"kind": "audio", "file": "work/audio.mka", "tracks": outs.len()}),
    );
    let said: Vec<String> = outs
        .iter()
        .map(|o| {
            format!(
                "{} {} {} {}",
                o.action,
                o.codec,
                layout(o.channels),
                o.language.as_deref().unwrap_or("und")
            )
        })
        .collect();
    step.note(said.join(", "));
    Ok(())
}
