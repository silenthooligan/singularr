//! A flow's settings and conditions in words: one value per key, as a flow's page lists them
//! and as the parity compares a flow with the worker flows it replaces. Both sides of a
//! comparison say their settings with these functions, so equal settings read alike.
//!
//! Keys are `<where>.<setting>`: `video.quality`, `clean.cap`, `audio.compat`, `output.group`.
//! A check is keyed by what it holds on: `check.size`, `check.dolby_vision_profile`,
//! `check.name`, else `check.<step number>`.

use super::{
    Audio, Cap, Check, ChooseByProbe, Codec, Condition, Container, Flow, Format, Group, Height,
    Kind, Languages, Output, Quality, QualitySearch, Range, Step, Subtitles, TextTracks, Then, To,
    Tolerance, Verify, Video,
};
use crate::policy;
use crate::release::{self, HdrFormat, MediaKind, Resolution, VideoCodec};
use serde::Serialize;
use std::collections::BTreeMap;

/// One setting: where it sits, and its value in words.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Setting {
    pub key: String,
    pub value: String,
}

impl Setting {
    pub fn new(key: impl Into<String>, value: impl Into<String>) -> Setting {
        Setting {
            key: key.into(),
            value: value.into(),
        }
    }
}

/// A size given in GiB: `50 MiB` below 1 GiB, else `1.5 GiB`, with up to six decimals.
pub fn size(gib: f64) -> String {
    let (n, unit) = if gib < 1.0 {
        (gib * 1024.0, "MiB")
    } else {
        (gib, "GiB")
    };
    format!("{} {unit}", number(n))
}

pub fn kbps(n: u32) -> String {
    format!("{n} kbps")
}

/// A share with two decimals at least and six at most: `0.90`, `0.904`.
pub fn share(v: f64) -> String {
    let short = number(v);
    match short.split_once('.') {
        Some((_, decimals)) if decimals.len() >= 2 => short,
        Some((whole, decimals)) => format!("{whole}.{decimals:0<2}"),
        None => format!("{short}.00"),
    }
}

/// A number as short as it reads, with up to six decimals: `0.5`, `2`, `0.904`. Words keep a
/// number's every decimal a setting has, so two settings read alike only when they are alike.
pub fn number(v: f64) -> String {
    let text = format!("{v:.6}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" {
        "0".to_string()
    } else {
        text.to_string()
    }
}

/// How far two tracks may differ: `0.5 s`, `2% of the longest track`.
pub fn tolerance(t: &Tolerance) -> String {
    match t {
        Tolerance::Seconds(s) => format!("{} s", number(*s)),
        Tolerance::Share(v) => format!("{}% of the longest track", number(v * 100.0)),
    }
}

/// Terms a name holds, as a case-sensitive pattern of them: `(?-i)SHR|\-SHK`. Tdarr's check of a
/// file name holds when the name holds one of its terms, letter for letter.
pub fn literal_pattern(terms: &str) -> String {
    let alternatives: Vec<String> = terms
        .split(',')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(regex::escape)
        .collect();
    format!("(?-i){}", alternatives.join("|"))
}

/// Two values in words are the same: their words agree, and so do their numbers, to a
/// millionth of the larger. Both sides of a comparison write their numbers with [`number`] and
/// its kin, so this spares only a difference in how a number was written.
pub fn same(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    let (words_a, numbers_a) = split_numbers(a);
    let (words_b, numbers_b) = split_numbers(b);
    words_a == words_b
        && numbers_a.len() == numbers_b.len()
        && numbers_a
            .iter()
            .zip(&numbers_b)
            .all(|(x, y)| (x - y).abs() <= 1e-6 * x.abs().max(y.abs()).max(1.0))
}

/// The words with each number in them replaced by `#`, and the numbers.
fn split_numbers(text: &str) -> (String, Vec<f64>) {
    fn flush(digits: &mut String, words: &mut String, numbers: &mut Vec<f64>) {
        if digits.is_empty() {
            return;
        }
        let text = std::mem::take(digits);
        let trimmed = text.trim_end_matches('.');
        match trimmed.parse::<f64>() {
            Ok(n) => {
                numbers.push(n);
                words.push('#');
                words.push_str(&text[trimmed.len()..]);
            }
            Err(_) => words.push_str(&text),
        }
    }
    let mut words = String::new();
    let mut numbers = Vec::new();
    let mut digits = String::new();
    for c in text.chars() {
        if c.is_ascii_digit() || (c == '.' && !digits.is_empty()) {
            digits.push(c);
        } else {
            flush(&mut digits, &mut words, &mut numbers);
            words.push(c);
        }
    }
    flush(&mut digits, &mut words, &mut numbers);
    (words, numbers)
}

pub fn yes(b: bool) -> &'static str {
    if b { "yes" } else { "no" }
}

pub fn quality(q: &Quality) -> String {
    match (q.cq, q.qp, q.vbr_kbps, q.peak_kbps) {
        (Some(cq), _, _, _) => format!("cq {cq}"),
        (_, Some(qp), _, _) => format!("qp {qp}"),
        (_, _, Some(vbr), Some(peak)) => format!("vbr {}, peak {}", kbps(vbr), kbps(peak)),
        (_, _, Some(vbr), None) => format!("vbr {}", kbps(vbr)),
        _ => "none".to_string(),
    }
}

/// A cap in words; `None` for an empty cap, which is no cap.
pub fn cap(c: &Cap) -> Option<String> {
    match (c.of_source, c.max_kbps) {
        (Some(s), Some(m)) => Some(format!("{} of source, {}", share(s), kbps(m))),
        (Some(s), None) => Some(format!("{} of source", share(s))),
        (None, Some(m)) => Some(kbps(m)),
        (None, None) => None,
    }
}

fn push(out: &mut Vec<Setting>, prefix: &str, field: &str, value: impl Into<String>) {
    out.push(Setting::new(format!("{prefix}.{field}"), value));
}

/// Video settings under a prefix: `video`, `clean`, `grainy`.
pub fn video_settings(prefix: &str, v: &Video, out: &mut Vec<Setting>) {
    if let Some(c) = v.codec {
        push(out, prefix, "codec", c.id());
    }
    if let Some(q) = &v.quality {
        push(out, prefix, "quality", quality(q));
    }
    if let Some(c) = v.cap.as_ref().and_then(cap) {
        push(out, prefix, "cap", c);
    }
    if let Some(b) = v.bit_depth {
        push(out, prefix, "bit_depth", b.id());
    }
    if let Some(p) = &v.preset {
        push(out, prefix, "preset", p.as_str());
    }
    if v.scale.is_some() {
        push(out, prefix, "scale", "1080p");
    }
    if v.hdr.is_some() {
        push(out, prefix, "hdr", "keep");
    }
    if let Some(d) = v.dolby_vision {
        push(out, prefix, "dolby_vision", d.id());
    }
}

/// A probe's encode and threshold, and the files that take the grainy settings without it.
pub fn probe_settings(p: &ChooseByProbe, out: &mut Vec<Setting>) {
    if let Some(c) = p.probe.codec {
        push(out, "probe", "codec", c.id());
    }
    if let Some(q) = &p.probe.quality {
        push(out, "probe", "quality", quality(q));
    }
    push(out, "probe", "threshold_kbps", kbps(p.threshold_kbps));
    if let Some(when) = &p.grainy_when {
        push(out, "probe", "grainy_when", condition(when));
    }
}

pub fn languages(l: &Languages) -> String {
    match l {
        Languages::Original => "original".to_string(),
        Languages::OriginalAnd(list) => format!("original and {}", list.join(", ")),
    }
}

pub fn bitrates(map: &BTreeMap<String, u32>) -> String {
    map.iter()
        .map(|(layout, n)| format!("{layout} {}", kbps(*n)))
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn audio_settings(a: &Audio, out: &mut Vec<Setting>) {
    let p = "audio";
    if let Some(d) = a.default {
        push(
            out,
            p,
            "default",
            match d {
                super::AudioDefault::Original => "original",
                super::AudioDefault::Keep => "keep",
            },
        );
    }
    if let Some(l) = &a.languages {
        push(out, p, "languages", languages(l));
    }
    if let Some(c) = a.codec {
        push(out, p, "codec", c.id());
    }
    if !a.bitrates.is_empty() {
        push(out, p, "bitrates", bitrates(&a.bitrates));
    }
    if let Some(c) = &a.compat {
        push(
            out,
            p,
            "compat",
            format!("{} {} {}", c.codec.id(), c.channels, kbps(c.kbps)),
        );
    }
    for (field, v) in [
        ("pass_target", a.pass_target),
        ("never_above_source", a.never_above_source),
    ] {
        if let Some(v) = v {
            push(out, p, field, yes(v));
        }
    }
    for (field, v) in [
        ("commentary", a.commentary),
        ("dubs", a.dubs),
        ("lossless", a.lossless),
    ] {
        if let Some(v) = v {
            push(out, p, field, v.id());
        }
    }
    if let Some(v) = a.asr {
        push(out, p, "asr", yes(v));
    }
}

pub fn text_tracks(t: &TextTracks) -> String {
    match t {
        TextTracks::All => "all".to_string(),
        TextTracks::None => "none".to_string(),
        TextTracks::Languages(list) => list.join(", "),
    }
}

pub fn subtitles_settings(s: &Subtitles, out: &mut Vec<Setting>) {
    let p = "subtitles";
    if let Some(t) = &s.keep_text {
        push(out, p, "keep_text", text_tracks(t));
    }
    for (field, v) in [
        ("drop_bitmap", s.drop_bitmap),
        ("flag_forced", s.flag_forced),
        ("retry_without", s.retry_without),
    ] {
        if let Some(v) = v {
            push(out, p, field, yes(v));
        }
    }
}

/// The output's container: Matroska unless it names another.
pub fn container_settings(c: &Container, out: &mut Vec<Setting>) {
    push(
        out,
        "container",
        "format",
        c.format.unwrap_or(Format::Mkv).id(),
    );
}

pub fn verify_settings(v: &Verify, out: &mut Vec<Setting>) {
    let p = "verify";
    if let Some(h) = v.health {
        push(out, p, "health", h.id());
    }
    if let Some(t) = &v.tracks_agree {
        push(out, p, "tracks_agree", tolerance(t));
    }
    if let Some(s) = v.video_coverage {
        push(out, p, "video_coverage", share(s));
    }
    if let Some(s) = v.size {
        let words = match (s.min_share, s.max_share) {
            (Some(min), Some(max)) => format!("{} to {} of source", share(min), share(max)),
            (Some(min), None) => format!("at least {} of source", share(min)),
            (None, Some(max)) => format!("at most {} of source", share(max)),
            (None, None) => "any".to_string(),
        };
        push(out, p, "size", words);
    }
}

pub fn quality_search_settings(q: &QualitySearch, out: &mut Vec<Setting>) {
    let p = "quality_search";
    if let Some(v) = q.vmaf_pooled {
        push(out, p, "vmaf_pooled", number(v));
    }
    if let Some(v) = q.vmaf_sample {
        push(out, p, "vmaf_sample", number(v));
    }
    if let Some(v) = q.cambi_rise {
        push(out, p, "cambi_rise", number(v));
    }
    if let Some(l) = q.ladder {
        push(
            out,
            p,
            "ladder",
            format!("{} to {}, from {}", l.from, l.to, l.start),
        );
    }
}

/// An output's group list: `GRP, source, ALT`.
pub fn group_list(groups: &[Group]) -> String {
    if groups.is_empty() {
        return "none".to_string();
    }
    groups
        .iter()
        .map(|g| match g {
            Group::Source => super::SOURCE_GROUP.to_string(),
            Group::Fixed(g) => g.clone(),
            Group::When { group, when } => format!("{group} ({})", condition(when)),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn output_settings(o: &Output, out: &mut Vec<Setting>) {
    let p = "output";
    push(out, p, "group", group_list(&o.group));
    let to = match o.to {
        To::CheckOnly => "health check only".to_string(),
        To::Manager => "manager".to_string(),
        To::InPlace => "in place".to_string(),
        To::Folder => {
            let folder = o.folder.as_deref().unwrap_or_default();
            if o.remove_source == Some(true) {
                format!("folder {folder}, source removed")
            } else {
                format!("folder {folder}")
            }
        }
    };
    push(out, p, "to", to);
    if o.to == To::Manager {
        push(
            out,
            p,
            "import_mode",
            o.import_mode.unwrap_or(super::ImportMode::Move).id(),
        );
    }
    if !o.after.is_empty() {
        let after = o
            .after
            .iter()
            .map(|a| format!("profile {}", a.profile))
            .collect::<Vec<_>>()
            .join("; ");
        push(out, p, "after", after);
    }
}

/// What a check holds on, when it is one of the three a page and a worker flow share.
enum Subject {
    /// The file is at most this many GiB, at these resolutions (empty: any).
    Size(f64, Vec<Resolution>),
    DolbyVision(Vec<u8>),
    Name(String),
    Other,
}

fn subject(c: &Check) -> Subject {
    let w = &c.when;
    let only_file = Condition {
        file: policy::Condition::default(),
        ..w.clone()
    }
    .is_empty();
    if only_file {
        let f = &w.file;
        let without = |c: policy::Condition| c == policy::Condition::default();
        if let Some(max) = f.max_size_gb
            && without(policy::Condition {
                max_size_gb: None,
                resolution: Vec::new(),
                ..f.clone()
            })
        {
            return Subject::Size(max, f.resolution.clone());
        }
        if let Some(n) = &f.name
            && without(policy::Condition {
                name: None,
                ..f.clone()
            })
        {
            return Subject::Name(n.clone());
        }
    }
    let only_profile = Condition {
        dolby_vision_profile: Vec::new(),
        ..w.clone()
    }
    .is_empty();
    if only_profile && !w.dolby_vision_profile.is_empty() {
        return Subject::DolbyVision(w.dolby_vision_profile.clone());
    }
    Subject::Other
}

/// Whether a condition on these resolutions holds for files of this height. With no height,
/// only a condition on every resolution does.
fn at_height(resolutions: &[Resolution], height: Option<Height>) -> bool {
    resolutions.is_empty()
        || height.is_some_and(|h| resolutions.iter().any(|r| Height::of_resolution(*r) == h))
}

/// A size check in words: `skip, at most 50 MiB`.
pub fn check_size(max_gib: f64, then: Then) -> String {
    format!("{}, at most {}", then.id(), size(max_gib))
}

pub fn check_name(pattern: &str, then: Then) -> String {
    format!("{}, name has {pattern}", then.id())
}

pub fn check_dolby_vision(profiles: &[u8], then: Then) -> String {
    let list = profiles
        .iter()
        .map(u8::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    format!("{}, profile {list}", then.id())
}

/// Whether a flow that applies to these files takes one already in this codec: then its video
/// step encodes such a file again (`video.same_codec`).
fn takes_codec(applies: &Condition, codec: Codec) -> bool {
    let wanted = match codec {
        Codec::Hevc => VideoCodec::H265,
        Codec::Av1 => VideoCodec::Av1,
        Codec::H264 => VideoCodec::H264,
        Codec::Copy => return false,
    };
    let f = &applies.file;
    if f.not
        .as_ref()
        .is_some_and(|n| n.video_codec.contains(&wanted))
    {
        return false;
    }
    f.video_codec.is_empty() || f.video_codec.contains(&wanted)
}

/// A flow's settings for a file of this height and kind: its checks, each step's settings
/// resolved, and its output. The size checks that hold at this height read as one, the
/// largest: a file at or below it is skipped.
pub fn settings(flow: &Flow, height: Option<Height>, kind: Option<Kind>) -> Vec<Setting> {
    let mut out = Vec::new();
    let mut largest: Option<(f64, Then)> = None;
    let mut checks = Vec::new();
    for (i, step) in flow.steps.iter().enumerate() {
        let Step::Check(c) = step else {
            continue;
        };
        match subject(c) {
            Subject::Size(max, resolutions) => {
                if at_height(&resolutions, height) && largest.is_none_or(|(m, _)| max > m) {
                    largest = Some((max, c.then));
                }
            }
            Subject::DolbyVision(profiles) => checks.push(Setting::new(
                "check.dolby_vision_profile",
                check_dolby_vision(&profiles, c.then),
            )),
            Subject::Name(pattern) => {
                checks.push(Setting::new("check.name", check_name(&pattern, c.then)));
            }
            Subject::Other => checks.push(Setting::new(
                format!("check.{}", i + 1),
                format!("{}, {}", c.then.id(), condition(&c.when)),
            )),
        }
    }
    if let Some((max, then)) = largest {
        out.push(Setting::new("check.size", check_size(max, then)));
    }
    out.extend(checks);
    for step in flow.resolve(height, kind) {
        match &step {
            Step::Check(_) => {}
            Step::Video(v) => {
                video_settings("video", v, &mut out);
                if let Some(codec) = v.codec
                    && takes_codec(&flow.applies, codec)
                {
                    out.push(Setting::new("video.same_codec", "encode"));
                }
            }
            Step::ChooseByProbe(p) => {
                probe_settings(p, &mut out);
                video_settings("clean", &p.clean, &mut out);
                video_settings("grainy", &p.grainy, &mut out);
            }
            Step::QualitySearch(q) => quality_search_settings(q, &mut out),
            Step::Audio(a) => audio_settings(a, &mut out),
            Step::Subtitles(s) => subtitles_settings(s, &mut out),
            Step::Container(c) => container_settings(c, &mut out),
            Step::Verify(v) => verify_settings(v, &mut out),
        }
    }
    output_settings(&flow.output, &mut out);
    out
}

fn range(r: &Range) -> String {
    match (r.min, r.max) {
        (Some(min), Some(max)) => format!("{min} to {max}"),
        (Some(min), None) => format!("at least {min}"),
        (None, Some(max)) => format!("at most {max}"),
        (None, None) => "any".to_string(),
    }
}

fn video_codec(c: VideoCodec) -> &'static str {
    match c {
        VideoCodec::H264 => "h264",
        VideoCodec::H265 => "hevc",
        VideoCodec::Av1 => "av1",
        VideoCodec::Vc1 => "vc1",
        VideoCodec::Mpeg2 => "mpeg2",
        VideoCodec::Xvid => "xvid",
        VideoCodec::Vp9 => "vp9",
    }
}

fn hdr_format(h: HdrFormat) -> &'static str {
    match h {
        HdrFormat::DolbyVision => "Dolby Vision",
        HdrFormat::Hdr10 => "HDR10",
        HdrFormat::Hdr10Plus => "HDR10+",
        HdrFormat::Hlg => "HLG",
        HdrFormat::Pq => "PQ",
        HdrFormat::Hdr => "HDR",
    }
}

/// An audio codec as the page names it.
pub fn audio_codec(a: release::AudioCodec) -> &'static str {
    use release::AudioCodec as A;
    match a {
        A::TrueHd => "TrueHD",
        A::DtsX => "DTS:X",
        A::DtsHdMa => "DTS-HD MA",
        A::DtsHdHra => "DTS-HD HRA",
        A::Dts => "DTS",
        A::Flac => "FLAC",
        A::Pcm => "PCM",
        A::Eac3 => "EAC3",
        A::Ac3 => "AC3",
        A::Aac => "AAC",
        A::Opus => "Opus",
        A::Mp3 => "MP3",
    }
}

fn media_kind(k: MediaKind) -> &'static str {
    match k {
        MediaKind::Movie => "movie",
        MediaKind::Episode => "episode",
        MediaKind::SeasonPack => "season pack",
        MediaKind::Unknown => "unknown",
    }
}

fn list<T>(items: &[T], word: impl Fn(&T) -> String) -> String {
    items.iter().map(word).collect::<Vec<_>>().join(", ")
}

fn flag(on: bool, what: &str) -> String {
    if on {
        what.to_string()
    } else {
        format!("not {what}")
    }
}

/// The policy's condition in words.
fn policy_words(c: &policy::Condition) -> Vec<String> {
    let mut out = Vec::new();
    if !c.any.is_empty() {
        let parts: Vec<String> = c.any.iter().map(|a| policy_words(a).join(", ")).collect();
        out.push(format!("any of ({})", parts.join("; ")));
    }
    if let Some(n) = &c.not {
        out.push(format!("not ({})", policy_words(n).join(", ")));
    }
    if !c.group.is_empty() {
        out.push(format!("group {}", c.group.join(", ")));
    }
    if !c.collective.is_empty() {
        out.push(format!("collective {}", c.collective.join(", ")));
    }
    if let Some(n) = &c.name {
        out.push(format!("name has {n}"));
    }
    if !c.kind.is_empty() {
        out.push(list(&c.kind, |k| media_kind(*k).to_string()));
    }
    if !c.source.is_empty() {
        out.push(format!(
            "source {}",
            list(&c.source, |s| s.label().to_string())
        ));
    }
    if !c.resolution.is_empty() {
        out.push(list(&c.resolution, |r| r.label().to_string()));
    }
    if !c.video_codec.is_empty() {
        out.push(format!(
            "video {}",
            list(&c.video_codec, |v| video_codec(*v).to_string())
        ));
    }
    if !c.hdr.is_empty() {
        out.push(list(&c.hdr, |h| hdr_format(*h).to_string()));
    }
    if let Some(sdr) = c.sdr {
        out.push(flag(sdr, "SDR"));
    }
    if !c.audio_codec.is_empty() {
        out.push(format!(
            "audio {}",
            list(&c.audio_codec, |a| audio_codec(*a).to_string())
        ));
    }
    if let Some(a) = c.atmos {
        out.push(flag(a, "Atmos"));
    }
    if !c.channels.is_empty() {
        out.push(format!("{} audio", c.channels.join(", ")));
    }
    if !c.service.is_empty() {
        out.push(format!("service {}", c.service.join(", ")));
    }
    if !c.edition.is_empty() {
        out.push(format!("edition {}", c.edition.join(", ")));
    }
    if !c.language.is_empty() {
        out.push(format!("language {}", c.language.join(", ")));
    }
    if let Some(o) = c.original_language {
        out.push(flag(o, "in the original language"));
    }
    if !c.title_tag.is_empty() {
        out.push(format!("tag {}", c.title_tag.join(", ")));
    }
    if let Some(fps) = c.min_fps {
        out.push(format!("at least {fps} fps"));
    }
    if let Some(a) = c.ai_upscaled {
        out.push(flag(a, "AI upscaled"));
    }
    if let Some(s) = c.sign_language {
        out.push(flag(s, "sign language version"));
    }
    if let Some(p) = c.prerelease {
        out.push(flag(p, "prerelease"));
    }
    if let Some(p) = c.proper_or_repack {
        out.push(flag(p, "proper or repack"));
    }
    match (c.min_size_gb, c.max_size_gb) {
        (Some(min), Some(max)) => out.push(format!("{} to {}", size(min), size(max))),
        (Some(min), None) => out.push(format!("at least {}", size(min))),
        (None, Some(max)) => out.push(format!("at most {}", size(max))),
        (None, None) => {}
    }
    out
}

/// A condition in words: `video h264, height at most 2160`. An empty one is `every file`.
pub fn condition(c: &Condition) -> String {
    let mut out = policy_words(&c.file);
    if !c.libraries.is_empty() {
        out.push(format!("library {}", c.libraries.join(", ")));
    }
    if !c.managers.is_empty() {
        out.push(format!("manager {}", c.managers.join(", ")));
    }
    if let Some(r) = &c.height {
        out.push(format!("height {}", range(r)));
    }
    if !c.dolby_vision_profile.is_empty() {
        out.push(format!(
            "Dolby Vision profile {}",
            list(&c.dolby_vision_profile, u8::to_string)
        ));
    }
    if let Some(r) = &c.video_kbps {
        out.push(format!("video {} kbps", range(r)));
    }
    if let Some(r) = &c.bitrate_kbps {
        out.push(format!("bitrate {} kbps", range(r)));
    }
    if !c.container.is_empty() {
        out.push(format!("container {}", c.container.join(", ")));
    }
    if !c.audio_languages.is_empty() {
        out.push(format!("audio {}", c.audio_languages.join(", ")));
    }
    if !c.default_audio_language.is_empty() {
        out.push(format!(
            "default audio {}",
            c.default_audio_language.join(", ")
        ));
    }
    if out.is_empty() {
        "every file".to_string()
    } else {
        out.join(", ")
    }
}
