//! The video: which stream it is, whether it is copied or encoded, and with which arguments; and
//! the probe that chooses between two settings.

use serde_json::{Value, json};
use singularr_core::flow::{
    BitDepth, Cap, ChooseByProbe, Codec, DolbyVision, PRESETS, Quality, Scale, Video,
};

use crate::media::{Media, Stream};
use crate::step::{Go, Keep, Step, Tool, failed, from, span, words};

/// The encoders of a node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Family {
    Nvenc,
    Software,
}

/// The seconds a probe encodes at each of its places.
const SAMPLE: f64 = 5.0;
/// Where a probe looks: shares of the running time.
const PLACES: [f64; 3] = [0.25, 0.5, 0.75];

impl Family {
    fn word(self) -> &'static str {
        match self {
            Family::Nvenc => "nvenc",
            Family::Software => "software",
        }
    }

    fn encoder(self, codec: Codec) -> &'static str {
        match (self, codec) {
            (Family::Nvenc, Codec::Av1) => "av1_nvenc",
            (Family::Nvenc, Codec::H264) => "h264_nvenc",
            (Family::Nvenc, _) => "hevc_nvenc",
            (Family::Software, Codec::Av1) => "libsvtav1",
            (Family::Software, Codec::H264) => "libx264",
            (Family::Software, _) => "libx265",
        }
    }

    fn pixels(self, ten: bool) -> &'static str {
        match (self, ten) {
            (_, false) => "yuv420p",
            (Family::Nvenc, true) => "p010le",
            (Family::Software, true) => "yuv420p10le",
        }
    }

    /// The preset in the family's own words. A flow may name NVENC's (`p1` fastest to `p7`) or
    /// x265's: each family reads the other's as its nearest.
    fn preset(self, codec: Codec, asked: &str) -> String {
        const X26X: [&str; 7] = [
            "ultrafast",
            "superfast",
            "veryfast",
            "faster",
            "fast",
            "medium",
            "slow",
        ];
        let own = asked
            .strip_prefix('p')
            .and_then(|n| n.parse::<usize>().ok())
            .filter(|n| (1..=7).contains(n));
        let level =
            own.unwrap_or_else(|| X26X.iter().position(|w| *w == asked).map_or(7, |i| i + 1));
        match (self, codec) {
            (Family::Nvenc, _) => format!("p{level}"),
            // SVT-AV1 counts from 12, the fastest it takes a film with, down to 6.
            (Family::Software, Codec::Av1) => (13 - level).to_string(),
            (Family::Software, _) if own.is_some() => X26X[level - 1].to_string(),
            (Family::Software, _) => asked.to_string(),
        }
    }
}

/// What a video step does to the film's video.
pub(crate) struct Plan {
    /// Why it is copied. `None`: it is encoded.
    pub copy: Option<String>,
    pub encoder: &'static str,
    pub args: Vec<String>,
    pub facts: Value,
    /// Its Dolby Vision metadata is dropped.
    pub drops_vision: bool,
}

/// The ceiling on the video's bitrate in bit/s: a share of the source's, a bitrate, or the lower.
fn ceiling(cap: Option<Cap>, media: &Media, video: &Stream, size: u64) -> Option<i64> {
    let cap = cap?;
    let share = cap.of_source.and_then(|share| {
        let source = media.video_bps(video, size);
        (source > 0).then_some((source as f64 * share) as i64)
    });
    let most = cap.max_kbps.map(|k| i64::from(k) * 1000);
    share.into_iter().chain(most).min()
}

/// The colour tags of the output: the source's own, so that HDR is still told as HDR. One exception:
/// a source that is not HDR and names the BT.2020 constant-luminance matrix. ffmpeg cannot convert
/// from that matrix, so the encode would fail before its first frame, and no real film uses it: such
/// a source is read as BT.709.
fn colours(video: &Stream) -> (Option<&'static str>, Vec<String>) {
    let read = Stream::colour(&video.color_space) == Some("bt2020c") && !video.hdr_transfer();
    let mut args = Vec::new();
    for (flag, tag, bt709) in [
        ("-color_primaries:v:0", &video.color_primaries, true),
        ("-color_trc:v:0", &video.color_transfer, true),
        ("-colorspace:v:0", &video.color_space, true),
        ("-color_range:v:0", &video.color_range, false),
    ] {
        let value = if read && bt709 {
            Some("bt709")
        } else {
            Stream::colour(tag)
        };
        if let Some(value) = value {
            args.extend(words(&[flag, value]));
        }
    }
    let filter = read.then_some("setparams=colorspace=bt709:color_primaries=bt709:color_trc=bt709");
    (filter, args)
}

/// The arguments that say how good, or how large, the video becomes, and which of the three it is.
fn rate(family: Family, quality: Quality, cap: Option<i64>) -> (Option<&'static str>, Vec<String>) {
    let mut args = Vec::new();
    let mut most = cap;
    let mode = if let Some(cq) = quality.cq {
        args = match family {
            Family::Nvenc => words(&["-rc", "vbr", "-cq", &cq.to_string(), "-b:v", "0"]),
            Family::Software => words(&["-crf", &cq.to_string()]),
        };
        Some("cq")
    } else if let Some(qp) = quality.qp {
        args = match family {
            Family::Nvenc => words(&["-rc", "constqp", "-qp", &qp.to_string()]),
            Family::Software => words(&["-qp", &qp.to_string()]),
        };
        Some("qp")
    } else if let Some(kbps) = quality.vbr_kbps {
        let peak = i64::from(quality.peak_kbps.unwrap_or(kbps)) * 1000;
        most = Some(cap.map_or(peak, |c| c.min(peak)));
        if family == Family::Nvenc {
            args.extend(words(&["-rc", "vbr"]));
        }
        args.extend(words(&["-b:v", &format!("{kbps}k")]));
        Some("vbr")
    } else {
        None
    };
    // A fixed quantizer takes no ceiling.
    if let Some(most) = most.filter(|_| mode != Some("qp")) {
        args.extend(words(&[
            "-maxrate",
            &most.to_string(),
            "-bufsize",
            &(most * 2).to_string(),
        ]));
    }
    (mode, args)
}

/// Whether the settings ask for ten bits, or keep a source that has them.
fn ten_bits(settings: &Video, video: &Stream) -> bool {
    match settings.bit_depth {
        Some(BitDepth::Ten) => true,
        _ => video.depth().is_some_and(|d| d >= 10),
    }
}

/// The encoders of this node: what its environment says, else NVENC when it encodes one frame.
fn family(step: &mut Step<'_>, codec: Codec, ten: bool) -> Go<Family> {
    match step.ask.node.encoder.as_deref() {
        Some("nvenc") => return Ok(Family::Nvenc),
        Some("software") => return Ok(Family::Software),
        Some(other) => {
            return failed(format!(
                "SINGULARR_ENCODER is `{other}` on this node: nvenc or software"
            ));
        }
        None => {}
    }
    let args = words(&[
        "-nostdin",
        "-hide_banner",
        "-v",
        "error",
        "-f",
        "lavfi",
        "-i",
        "color=c=black:s=640x360:r=25:d=1",
        "-frames:v",
        "1",
        "-c:v",
        Family::Nvenc.encoder(codec),
        "-pix_fmt",
        Family::Nvenc.pixels(ten),
        "-f",
        "null",
        "-",
    ]);
    let got = step.run_for(Tool::Ffmpeg, args, Keep::Count, Some(60), None)?;
    if got.code == Some(0) {
        return Ok(Family::Nvenc);
    }
    step.note("no NVIDIA encoder answers on this node: the processor encodes");
    Ok(Family::Software)
}

/// The node's ffmpeg has a filter that takes Dolby Vision metadata out of a stream.
fn strips_vision(step: &mut Step<'_>) -> Go<bool> {
    let args = words(&["-hide_banner", "-bsfs"]);
    let got = step.run_for(Tool::Ffmpeg, args, Keep::All, Some(60), None)?;
    Ok(got.text.split_whitespace().any(|w| w == "dovi_rpu"))
}

fn plan(step: &mut Step<'_>, settings: &Video, media: &Media, video: &Stream) -> Go<Plan> {
    let vision = video.dolby_vision();
    let profile = vision.flatten();
    let named = profile.map_or_else(String::new, |p| format!(" (profile {p})"));
    let mut facts = json!({
        "source_codec": video.codec_name,
        "width": video.width,
        "height": video.height,
        "pix_fmt": video.pix_fmt,
        "dolby_vision_profile": profile,
    });
    let Some(codec) = settings.codec else {
        return failed("The step names no video codec");
    };
    let copied = |why: String, facts: Value| Plan {
        copy: Some(why),
        encoder: "copy",
        args: Vec::new(),
        facts,
        drops_vision: false,
    };
    if codec == Codec::Copy {
        return Ok(copied("the flow copies it".to_string(), facts));
    }
    if vision.is_some() {
        match settings.dolby_vision {
            Some(DolbyVision::Copy) => {
                return Ok(copied(format!("it has Dolby Vision{named}"), facts));
            }
            Some(DolbyVision::DropRpu) if profile == Some(5) => {
                return failed(
                    "Dolby Vision profile 5 has no HDR10 picture below it: without its metadata the colors are wrong",
                );
            }
            Some(DolbyVision::DropRpu) => {}
            Some(DolbyVision::Stop) | None => {
                return failed(format!(
                    "The file has Dolby Vision{named}, and the video setting stops it"
                ));
            }
        }
    }
    let preset = step
        .ask
        .node
        .preset
        .clone()
        .or_else(|| settings.preset.clone());
    if let Some(p) = preset.as_deref().filter(|p| !PRESETS.contains(p)) {
        return failed(format!("`{p}` is no preset"));
    }
    let ten = ten_bits(settings, video);
    let family = family(step, codec, ten)?;
    let encoder = family.encoder(codec);
    let mut args = words(&["-c:v", encoder]);
    if let Some(p) = preset {
        args.extend(words(&["-preset", &family.preset(codec, &p)]));
    }
    let size = step.source_size()?;
    let cap = ceiling(settings.cap, media, video, size);
    let (mode, rate) = rate(family, settings.quality.unwrap_or_default(), cap);
    args.extend(rate);
    args.extend(words(&["-pix_fmt", family.pixels(ten)]));
    if family == Family::Nvenc {
        args.extend(words(&[
            "-multipass",
            "2",
            "-spatial-aq",
            "1",
            "-temporal-aq",
            "1",
            "-rc-lookahead",
            "32",
        ]));
    } else if codec == Codec::Hevc {
        args.extend(words(&["-x265-params", "log-level=error"]));
    }
    if codec == Codec::Hevc {
        args.extend(words(&["-tag:v", "hvc1"]));
    }
    let (reads, colours) = colours(video);
    let mut filters: Vec<&str> = reads.into_iter().collect();
    let scaled = settings.scale == Some(Scale::P1080) && video.width.is_some_and(|w| w > 1920);
    if scaled {
        filters.push("scale=1920:-2:flags=lanczos");
    }
    if !filters.is_empty() {
        args.extend(words(&["-filter:v:0", &filters.join(",")]));
    }
    args.extend(colours);
    if let Some(place) = Stream::colour(&video.chroma_location) {
        args.extend(words(&["-chroma_sample_location:v:0", place]));
    }
    if video.hdr() {
        args.extend(words(&["-strict", "unofficial"]));
    }
    let drops_vision = vision.is_some();
    if drops_vision && strips_vision(step)? {
        args.extend(words(&["-bsf:v", "dovi_rpu=strip=1"]));
    }
    facts["encoder"] = json!(encoder);
    facts["family"] = json!(family.word());
    facts["rate"] = json!(mode);
    facts["cap_bps"] = json!(cap);
    facts["pix_fmt_out"] = json!(family.pixels(ten));
    facts["scaled_to"] = json!(scaled.then_some(1920));
    facts["rpu"] = json!(drops_vision.then_some("dropped"));
    Ok(Plan {
        copy: None,
        encoder,
        args,
        facts,
        drops_vision,
    })
}

pub(crate) fn video(step: &mut Step<'_>) -> Go<()> {
    let settings: Video = step.typed()?;
    make(step, &settings)
}

/// The film's video by these settings: encoded into a work file, or left for the join to take from
/// the source, so that no whole copy is written first.
fn make(step: &mut Step<'_>, settings: &Video) -> Go<()> {
    let media = step.source()?;
    let Some(video) = media.main_video() else {
        return failed("The file has no video");
    };
    let plan = plan(step, settings, &media, video)?;
    let mut facts = plan.facts;
    facts["index"] = json!(video.index);
    step.measure("video_in", facts);
    if let Some(why) = plan.copy {
        step.note(format!("video copied: {why}"));
        step.measure("product", json!({"kind": "video", "source": [video.index]}));
        return Ok(());
    }
    let part = step.part();
    // A damaged packet is dropped, and a decoding error does not end the encode: what is lost shows
    // in the checks after.
    let mut args = from(
        &step.source_path(),
        &["-fflags", "+discardcorrupt", "-err_detect", "ignore_err"],
    );
    args.extend(words(&["-map", &format!("0:{}", video.index)]));
    args.extend(plan.args);
    args.extend(words(&[
        "-map_metadata",
        "-1",
        "-map_metadata:s:v:0",
        "-1",
        "-an",
        "-sn",
        "-dn",
        "-map_chapters",
        "-1",
        "-f",
        "matroska",
    ]));
    args.push(step.work(&part));
    let got = step.run_or(
        "The video encode",
        Tool::Ffmpeg,
        args.clone(),
        Keep::Tail,
        span(&media),
    )?;
    let frames = got
        .text
        .lines()
        .filter_map(|l| l.strip_prefix("frame="))
        .filter_map(|n| n.trim().parse::<u64>().ok())
        .next_back();
    let took = got.took;
    let size = step.take(&part, "video.mkv")?;
    let made = step.probe(&step.work("video.mkv"))?;
    let seconds = made
        .lengths()
        .iter()
        .filter(|(_, k, _)| *k == "video")
        .map(|(.., s)| *s)
        .fold(0.0, f64::max);
    let seconds = if seconds > 0.0 {
        seconds
    } else {
        made.seconds()
    };
    let kbps = (seconds > 0.0).then(|| (size as f64 * 8.0 / seconds / 1000.0).round() as i64);
    step.measure("encoder", plan.encoder);
    step.measure("arguments", json!(args));
    step.measure("frames", json!(frames));
    step.measure("duration", crate::media::round3(seconds));
    step.measure("bitrate_kbps", json!(kbps));
    step.measure("size", size);
    step.measure("seconds", took.round());
    if plan.drops_vision && made.streams.iter().any(|s| s.dolby_vision().is_some()) {
        return failed("The encode still carries Dolby Vision metadata, which the setting drops");
    }
    step.measure(
        "product",
        json!({"kind": "video", "file": "work/video.mkv", "tracks": 1}),
    );
    step.note(format!(
        "{}: {} frames, {} kbps",
        plan.encoder,
        frames.map_or_else(|| "unknown".to_string(), |n| n.to_string()),
        kbps.map_or_else(|| "unknown".to_string(), |n| n.to_string()),
    ));
    Ok(())
}

/// Choose one of two video settings, then make the video with it: the `over` settings where the
/// plan says so, else by short sample encodes, the `under` settings when the highest bitrate of the
/// samples is at or under the threshold.
pub(crate) fn choose_by_probe(step: &mut Step<'_>) -> Go<()> {
    let s: ChooseByProbe = step.typed()?;
    let mut record = json!({"threshold_kbps": s.threshold_kbps, "samples": null});
    let mut over: Option<String> = None;
    if s.grainy_when.is_some() {
        let verdict = &step.ask.run["steps"][step.index()]["verdict"];
        match verdict["outcome"].as_str() {
            Some("grainy") => {
                over = Some(format!(
                    "its condition holds ({})",
                    shown(&verdict["value"])
                ));
            }
            Some("probe") => {}
            _ => return failed("The plan wrote no verdict for this step's condition"),
        }
        record["grainy_when"] = json!({"outcome": verdict["outcome"], "value": verdict["value"]});
    }
    if over.is_none() && s.clean == s.grainy {
        over = Some("both settings are the same for this file".to_string());
    }
    let (takes_over, why) = match over {
        Some(why) => (true, format!("{why}; no probe")),
        None => {
            let peak = probe(step, &s, &mut record)?;
            let takes = peak > i64::from(s.threshold_kbps);
            let word = if takes { "over" } else { "at or under" };
            (
                takes,
                format!(
                    "the samples peak at {peak} kbps, {word} {} kbps",
                    s.threshold_kbps
                ),
            )
        }
    };
    // `clean` and `grainy` are the run file's words for `under` and `over` (schema 2).
    let word = if takes_over { "grainy" } else { "clean" };
    record["verdict"] = json!(word);
    record["why"] = json!(why);
    step.measure("probe", record);
    step.measure("chosen", word);
    step.note(format!(
        "{} the threshold: {why}",
        if takes_over { "over" } else { "under" }
    ));
    make(step, if takes_over { &s.grainy } else { &s.clean })
}

fn shown(v: &Value) -> String {
    v.as_str().map_or_else(|| v.to_string(), str::to_string)
}

/// The highest bitrate in kbps of three short sample encodes. A sample is the `under` settings'
/// encode at the probe's quality, with no ceiling.
fn probe(step: &mut Step<'_>, s: &ChooseByProbe, record: &mut Value) -> Go<i64> {
    if s.threshold_kbps == 0 || s.probe.codec.is_none() || s.probe.quality.is_none() {
        return failed("The probe needs a codec, a quality and a threshold");
    }
    let media = step.source()?;
    let Some(video) = media.main_video() else {
        return failed("The file has no video");
    };
    let settings = Video {
        codec: s.probe.codec,
        quality: s.probe.quality,
        cap: None,
        dolby_vision: Some(DolbyVision::DropRpu),
        ..s.clean.clone()
    };
    let mut args = plan(step, &settings, &media, video)?.args;
    // One pass is enough for a sample.
    if let Some(at) = args.iter().position(|a| a == "-multipass") {
        args.drain(at..at + 2);
    }
    let whole = media.seconds();
    let mut samples = Vec::new();
    let mut peak = 0;
    for share in PLACES {
        let at = whole * share;
        let seconds = SAMPLE.min((whole - at).max(0.0));
        let mut line = words(&[
            "-nostdin",
            "-hide_banner",
            "-v",
            "error",
            "-protocol_whitelist",
            "file",
            "-ss",
            &format!("{at:.3}"),
            "-t",
            &format!("{seconds:.3}"),
            "-i",
        ]);
        line.push(step.source_path());
        line.extend(words(&["-map", &format!("0:{}", video.index)]));
        line.extend(args.iter().cloned());
        line.extend(words(&["-an", "-sn", "-dn", "-f", "matroska", "pipe:1"]));
        let got = step.run_for(Tool::Ffmpeg, line, Keep::Count, Some(1800), None)?;
        let bytes = got.bytes.filter(|_| got.code == Some(0)).unwrap_or(0);
        let kbps = if seconds > 0.0 {
            (bytes as f64 * 8.0 / seconds / 1000.0).round() as i64
        } else {
            0
        };
        peak = peak.max(kbps);
        samples.push(json!({
            "at": crate::media::round3(at),
            "seconds": crate::media::round3(seconds),
            "kbps": kbps,
        }));
    }
    record["samples"] = json!(samples);
    record["arguments"] = json!(args);
    record["peak_kbps"] = json!(peak);
    if peak == 0 {
        return failed("The sample encodes failed at every place");
    }
    Ok(peak)
}
