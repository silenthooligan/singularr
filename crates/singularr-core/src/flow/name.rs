//! The output's name and its release group (`.agent/topics/processing-controller.md`, sections 5 and 8,
//! part P5). No IO here: the caller asks the manager to parse each name this module hands it and
//! hands back what the manager said.
//!
//! - **The facts a name is made of** ([`facts`]): the title as the library file names it, the
//!   year, the editions, the quality as the managers write it (the streaming service of a WEB
//!   source, the source, the resolution of the output, a repack or a proper), the HDR formats,
//!   the audio and the video of the output as the flow's steps make them from the source.
//! - **A template rendered** ([`render`]): each token replaced, a bracket left empty removed
//!   with the separator before it, no character a file name cannot hold.
//! - **The release group** ([`candidates`], [`decide`]): each entry of the flow's `group` list
//!   in order, `source` being the source's own group. An entry is kept when the manager scores
//!   the name it gives at least as high as it scores the source; the last entry is the last
//!   resort. A name the manager could not score keeps the first entry, as the finalizers did.
//!   Each name is parsed once.
//! - **At the hand back** ([`from_streams`], [`remake`]): the parts of the name that describe the
//!   streams (`{audio}`, `{video}`, `{hdr}`) as result.json's streams of the output give them,
//!   not as the plan predicted them; when that changes the name, the entries are made again and
//!   the group chosen again over the manager's parse of each.

use super::run::{Plan, PlannedStep};
use super::{FileFacts, Group, Kind, StepKind};
use crate::naming::parse_library_name;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// The streaming services the managers' service formats name, with the words release names use
/// for them: a WEB source's name keeps its service, which the managers score.
pub const SERVICES: &[(&str, &[&str])] = &[
    ("AMZN", &["amzn", "amazon", "amazonhd"]),
    ("ATVP", &["atvp", "aptv"]),
    ("iT", &["it", "itunes"]),
    ("MA", &["ma"]),
    ("VUDU", &["vudu", "fdng", "fandango"]),
    ("AMCP", &["amcp"]),
    ("BCORE", &["bcore", "core"]),
    ("PCOK", &["pcok", "peacock"]),
    ("DSNP", &["dsnp", "dsny", "disney"]),
    ("HMAX", &["hmax", "hbom", "max", "hbo"]),
    ("STZ", &["stz", "starz"]),
    ("MGMP", &["mgmp", "epix"]),
    ("SKST", &["skst", "skyshowtime"]),
    ("NOW", &["now"]),
    ("NF", &["nf", "netflix"]),
    ("HULU", &["hulu"]),
    ("PMTP", &["pmtp"]),
    ("ROKU", &["roku"]),
    ("STAN", &["stan"]),
    ("CRAV", &["crav", "crave"]),
    ("iP", &["ip", "iplayer"]),
    ("CR", &["cr", "crunchyroll"]),
];

/// The overall bitrate of a real remux, in kbps: a copied remux video below it is named as an
/// encode. The same floors the finalizers use.
pub const REMUX_KBPS: u32 = 15_000;
pub const REMUX_KBPS_2160: u32 = 40_000;

/// What a name is made of.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NameFacts {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<Kind>,
    /// The title as the library file names it: a movie's before its year, an episode's series
    /// before its `SxxEyy`.
    pub title: String,
    pub year: Option<i32>,
    pub editions: Vec<String>,
    /// As the managers write it: `MA WEB-DL-1080p`, `BluRay-2160p`, `Remux-1080p REPACK`.
    pub quality: String,
    /// `DV HDR10Plus`, `HDR10`, `HLG`; `None` for SDR.
    pub hdr: Option<String>,
    /// The output's first audio track: `Opus 5.1`.
    pub audio: Option<String>,
    /// The output's video: `HEVC`, `HEVC 10bit`.
    pub video: Option<String>,
    pub season: Option<i32>,
    pub episodes: Vec<i32>,
    pub episode_title: Option<String>,
    /// The source's own file name, without its extension.
    pub name: String,
}

/// What is known of the source a name is planned for.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NameInputs<'a> {
    /// The library file's name, without its folder.
    pub file: &'a str,
    /// The catalog's title and year, for a file whose name does not say them.
    pub title: &'a str,
    pub year: Option<i32>,
    pub kind: Option<Kind>,
    /// The manager's quality of the source: `WEBDL-1080p`, `Remux-2160p`.
    pub quality: Option<&'a str>,
    /// The custom formats the manager matched on the source.
    pub formats: &'a [String],
    /// The source's other names: its scene name, the path it was imported from.
    pub names: &'a [&'a str],
    pub editions: &'a [String],
    pub season: Option<i32>,
    pub episodes: &'a [i32],
    pub episode_title: Option<&'a str>,
    /// The source's main video, from the probe.
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// ffprobe's codec name: `h264`, `hevc`.
    pub video_codec: Option<&'a str>,
    pub bit_depth: Option<u8>,
    /// The manager's words for the source's dynamic range: `DV HDR10Plus`, `HDR10`.
    pub dynamic_range: Option<&'a str>,
    /// The source's track in the title's original language (else its first): ffprobe's codec
    /// name and its channels.
    pub audio_codec: Option<&'a str>,
    pub audio_channels: Option<u32>,
    /// The source's overall bitrate.
    pub bitrate_kbps: Option<u32>,
}

/// The settings of the step that makes the video: a video step's, or a choose by probe's clean
/// settings (both of its paths encode alike but for their quality). `None`: the video is the
/// source's.
fn video_settings(steps: &[PlannedStep]) -> Option<&Value> {
    steps.iter().rev().find_map(|s| match s.kind {
        StepKind::Video => Some(&s.settings),
        StepKind::ChooseByProbe => s.settings.get("clean"),
        _ => None,
    })
}

fn audio_settings(steps: &[PlannedStep]) -> Option<&Value> {
    steps
        .iter()
        .rev()
        .find(|s| s.kind == StepKind::Audio)
        .map(|s| &s.settings)
}

/// A codec as the finalizers named it from the output's probe.
fn video_word(codec: &str) -> String {
    match codec.to_ascii_lowercase().as_str() {
        "hevc" | "h265" | "x265" => "HEVC".to_string(),
        "av1" => "AV1".to_string(),
        "h264" | "avc" | "x264" => "AVC".to_string(),
        "vp9" => "VP9".to_string(),
        other => other.to_ascii_uppercase(),
    }
}

/// An audio codec as the managers name it.
fn audio_word(codec: &str) -> String {
    match codec.to_ascii_lowercase().as_str() {
        "truehd" => "TrueHD".to_string(),
        "dts" => "DTS".to_string(),
        "eac3" => "EAC3".to_string(),
        "ac3" => "AC3".to_string(),
        "aac" => "AAC".to_string(),
        "opus" => "Opus".to_string(),
        "flac" => "FLAC".to_string(),
        "vorbis" => "Vorbis".to_string(),
        "mp3" => "MP3".to_string(),
        c if c.starts_with("pcm") => "PCM".to_string(),
        other => other.to_ascii_uppercase(),
    }
}

/// A channel count as a layout: `5.1`.
fn layout(channels: u32) -> String {
    match channels {
        8 => "7.1".to_string(),
        6 => "5.1".to_string(),
        2 => "2.0".to_string(),
        1 => "1.0".to_string(),
        n => format!("{n}ch"),
    }
}

/// The bit depth a pixel format names: `yuv420p10le` 10, `yuv420p` 8.
fn depth_of(pix_fmt: &str) -> u8 {
    if pix_fmt.contains("12le") || pix_fmt.contains("12be") {
        12
    } else if pix_fmt.contains("10le") || pix_fmt.contains("10be") {
        10
    } else {
        8
    }
}

/// The resolution word of a frame, as the finalizers read it from the output.
fn resolution(width: u32, height: u32) -> &'static str {
    if width > 3000 || height > 1500 {
        "2160p"
    } else if width > 1800 || height > 900 {
        "1080p"
    } else if width > 1100 || height > 600 {
        "720p"
    } else {
        "480p"
    }
}

/// The source half of the quality word: a WEB source is `WEB-DL`, an encode of a Bluray or a
/// remux is `BluRay`, a TV recording `HDTV`.
fn source_word(quality: &str, file: &str) -> &'static str {
    let q = quality.to_ascii_lowercase();
    let f = file.to_ascii_lowercase();
    let has = |w: &str| q.contains(w) || (q.is_empty() && f.contains(w));
    if has("web") {
        "WEB-DL"
    } else if has("hdtv") || has("sdtv") {
        "HDTV"
    } else if has("dvd") {
        "DVD"
    } else {
        "BluRay"
    }
}

/// The streaming service of a WEB source: the service format the manager matched on it, else a
/// service word right before `WEB` in one of its names.
pub fn service(formats: &[String], names: &[&str]) -> Option<&'static str> {
    if let Some(s) = SERVICES
        .iter()
        .find(|(token, _)| formats.iter().any(|f| f == token))
    {
        return Some(s.0);
    }
    for name in names {
        let words: Vec<String> = name
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(name)
            .split([' ', '.', '_', '-', '[', ']'])
            .filter(|w| !w.is_empty())
            .map(str::to_ascii_lowercase)
            .collect();
        for pair in words.windows(2) {
            if pair[1].starts_with("web")
                && let Some(s) = SERVICES
                    .iter()
                    .find(|(_, aliases)| aliases.contains(&pair[0].as_str()))
            {
                return Some(s.0);
            }
        }
    }
    None
}

/// ` REPACK` or ` PROPER` when the library name's quality bracket says so.
fn revision(file: &str) -> &'static str {
    let lib = parse_library_name(file);
    let first = lib.tokens.first().map(|t| t.to_ascii_lowercase());
    match first {
        Some(t) if lib.proper && t.contains("repack") => " REPACK",
        Some(_) if lib.proper => " PROPER",
        _ => "",
    }
}

/// The part of an episode file's name before its `SxxEyy`, and the episode title after it.
fn episode_parts(file: &str) -> (Option<String>, Option<String>) {
    let stem = file
        .rsplit_once('.')
        .filter(|(_, ext)| ext.len() <= 4 && !ext.contains(' '))
        .map_or(file, |(s, _)| s);
    let mut parts = stem.splitn(3, " - ");
    let (Some(series), Some(code)) = (parts.next(), parts.next()) else {
        return (None, None);
    };
    let is_code = code
        .trim()
        .to_ascii_lowercase()
        .strip_prefix('s')
        .is_some_and(|rest| rest.contains('e'));
    if !is_code {
        return (None, None);
    }
    let title = parts
        .next()
        .and_then(|rest| rest.split('[').next())
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_string);
    (
        Some(series.trim().to_string()).filter(|s| !s.is_empty()),
        title,
    )
}

/// The characters a file name cannot hold, left out of a value.
fn file_safe(text: &str) -> String {
    text.chars()
        .filter(|c| {
            !c.is_control() && !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// The facts of the planned name, from the source and the plan's steps.
pub fn facts(i: &NameInputs<'_>, plan: &Plan) -> NameFacts {
    let lib = parse_library_name(i.file);
    let kind = i.kind.or(plan.kind);
    let (series, from_name) = episode_parts(i.file);
    let title = match kind {
        Some(Kind::Episode) => series.unwrap_or_else(|| file_safe(i.title)),
        _ => lib.title.clone().unwrap_or_else(|| file_safe(i.title)),
    };
    let video = video_settings(&plan.steps);
    let codec = video.and_then(|v| v.get("codec")).and_then(Value::as_str);
    let encoded = codec.is_some_and(|c| c != "copy");
    // The output's frame: the source's, scaled to 1920 wide when the step scales a wider one.
    let (mut w, mut h) = (i.width.unwrap_or(0), i.height.unwrap_or(0));
    if encoded
        && video.and_then(|v| v.get("scale")).and_then(Value::as_str) == Some("1080p")
        && w > 1920
    {
        h = (u64::from(h) * 1920 / u64::from(w.max(1))) as u32;
        w = 1920;
    }
    let res = if w > 0 || h > 0 {
        resolution(w, h).to_string()
    } else {
        i.quality
            .and_then(|q| q.rsplit('-').next())
            .filter(|r| r.ends_with('p'))
            .unwrap_or("1080p")
            .to_string()
    };
    let quality = i.quality.unwrap_or_default();
    let remux = quality.to_ascii_lowercase().contains("remux")
        || i.file.to_ascii_lowercase().contains("remux");
    let floor = if res == "2160p" {
        REMUX_KBPS_2160
    } else {
        REMUX_KBPS
    };
    // A remux whose video is kept is named a remux: the video is the remux's.
    let premium = !encoded && remux && i.bitrate_kbps.is_some_and(|k| k >= floor);
    let source = if premium {
        "Remux"
    } else {
        source_word(quality, i.file)
    };
    let mut names: Vec<&str> = i.names.to_vec();
    names.push(i.file);
    let service = (source == "WEB-DL")
        .then(|| service(i.formats, &names))
        .flatten();
    let quality = format!(
        "{}{source}-{res}{}",
        service.map(|s| format!("{s} ")).unwrap_or_default(),
        revision(i.file)
    );
    // Dolby Vision goes when the step drops its RPU; the rest of the dynamic range stays.
    let drops_dv = encoded
        && video
            .and_then(|v| v.get("dolby_vision"))
            .and_then(Value::as_str)
            == Some("drop_rpu");
    let hdr = i
        .dynamic_range
        .map(|d| {
            d.split_whitespace()
                .filter(|w| !(drops_dv && w.eq_ignore_ascii_case("DV")))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .filter(|d| !d.is_empty());
    let depth = match video.and_then(|v| v.get("bit_depth")) {
        Some(Value::String(s)) if s == "10" => Some(10),
        Some(Value::Number(n)) if n.as_u64() == Some(10) => Some(10),
        _ => i.bit_depth,
    };
    let video_word = match codec.filter(|c| *c != "copy") {
        Some(c) => Some(video_word(c)),
        None => i.video_codec.map(video_word),
    }
    .map(|v| match depth {
        Some(d) if d >= 10 => format!("{v} {d}bit"),
        _ => v,
    });
    let audio = audio_settings(&plan.steps);
    let audio_codec = match audio.and_then(|a| a.get("codec")).and_then(Value::as_str) {
        Some("opus") => Some("opus"),
        _ => i.audio_codec,
    };
    let audio = audio_codec.map(|c| match i.audio_channels {
        Some(n) => format!("{} {}", audio_word(c), layout(n)),
        None => audio_word(c),
    });
    let episode_title = i
        .episode_title
        .map(file_safe)
        .filter(|t| !t.is_empty())
        .or(from_name);
    NameFacts {
        kind,
        title,
        year: lib.year.map(i32::from).or(i.year),
        editions: if kind == Some(Kind::Movie) && i.editions.is_empty() {
            lib.edition.clone().into_iter().collect()
        } else {
            i.editions.iter().map(|e| file_safe(e)).collect()
        },
        quality,
        hdr,
        audio,
        video: video_word,
        season: i.season.or(lib.season.map(i32::from)),
        episodes: if i.episodes.is_empty() {
            lib.episodes.iter().map(|e| i32::from(*e)).collect()
        } else {
            i.episodes.to_vec()
        },
        episode_title,
        name: i
            .file
            .rsplit_once('.')
            .filter(|(_, ext)| ext.len() <= 4 && !ext.contains(' '))
            .map_or(i.file, |(s, _)| s)
            .to_string(),
    }
}

/// The HDR words of the PQ family: what an output with a PQ transfer is named, by what its streams
/// cannot tell when HDR10+ is not known.
const PQ_WORDS: [&str; 3] = ["HDR10", "HDR10Plus", "PQ"];

/// `{hdr}` as the main video stream's facts in result.json give it (the toolkit's `color_transfer`,
/// `color_primaries`, `bit_depth`, `dolby_vision` and `hdr10_plus`), as the finalizers named it from
/// the output and the managers read it: below 10 bits, none; a PQ transfer with BT.2020 primaries
/// is `HDR10Plus` with HDR10+ metadata on its first frame and `HDR10` without (HDR10+ not known:
/// the plan's word of that family, else `HDR10`); HLG with BT.2020 is `HLG`; any other is SDR,
/// with no word; `DV` goes before it with a Dolby Vision configuration record (alone on an SDR
/// base). `None` for a stream that does not carry the transfer and the Dolby Vision flag (a
/// toolkit before them): the caller keeps its own rule.
fn hdr_of(video: &Value, depth: Option<u8>, planned: Option<&str>) -> Option<Option<String>> {
    let dv = video.get("dolby_vision").and_then(Value::as_bool)?;
    let transfer = video.get("color_transfer")?;
    if depth.is_some_and(|d| d < 10) {
        return Some(None);
    }
    let word = |v: &Value| v.as_str().map(str::to_ascii_lowercase).unwrap_or_default();
    let (transfer, primaries) = (word(transfer), word(&video["color_primaries"]));
    let base = match (transfer.as_str(), primaries.as_str()) {
        ("smpte2084", "bt2020") => Some(match video.get("hdr10_plus").and_then(Value::as_bool) {
            Some(true) => "HDR10Plus".to_string(),
            Some(false) => "HDR10".to_string(),
            None => planned
                .into_iter()
                .flat_map(str::split_whitespace)
                .find(|w| PQ_WORDS.iter().any(|p| p.eq_ignore_ascii_case(w)))
                .unwrap_or("HDR10")
                .to_string(),
        }),
        ("arib-std-b67" | "hlg", "bt2020") => Some("HLG".to_string()),
        _ => None,
    };
    Some(match (dv, base) {
        (true, Some(b)) => Some(format!("DV {b}")),
        (true, None) => Some("DV".to_string()),
        (false, base) => base,
    })
}

/// The parts of a name the output's streams describe, as result.json gives them
/// (`output.streams`: each with its `type` and `codec`, a video's `pix_fmt`, an audio track's
/// `channels`): the main video's codec and bit depth, the first audio track's codec and layout,
/// and `{hdr}` from the main video's HDR facts when the streams carry them ([`hdr_of`]). Streams
/// without those facts tell no HDR beyond its bit depth: an 8-bit video carries none, and
/// otherwise the HDR part stays as planned, as does any part the streams do not tell.
pub fn from_streams(planned: &NameFacts, streams: &[Value]) -> NameFacts {
    let mut f = planned.clone();
    let text = |s: &Value, key: &str| s.get(key).and_then(Value::as_str).map(str::to_string);
    let of_type = |t: &'static str| {
        streams
            .iter()
            .filter(move |s| s.get("type").and_then(Value::as_str) == Some(t))
    };
    // The main video: a picture, not a cover.
    let video = of_type("video").find(|s| {
        !matches!(
            s.get("codec").and_then(Value::as_str),
            Some("mjpeg" | "png" | "bmp" | "gif" | "webp")
        )
    });
    if let Some(v) = video
        && let Some(codec) = text(v, "codec")
    {
        // The toolkit's bit depth, else the pixel format's.
        let depth = v
            .get("bit_depth")
            .and_then(Value::as_u64)
            .and_then(|d| u8::try_from(d).ok())
            .or_else(|| text(v, "pix_fmt").map(|p| depth_of(&p)));
        let word = video_word(&codec);
        f.video = Some(match depth {
            Some(d) if d >= 10 => format!("{word} {d}bit"),
            _ => word,
        });
        match hdr_of(v, depth, planned.hdr.as_deref()) {
            Some(hdr) => f.hdr = hdr,
            None if depth.is_some_and(|d| d < 10) => f.hdr = None,
            None => {}
        }
    }
    if let Some(a) = of_type("audio").next()
        && let Some(codec) = text(a, "codec")
    {
        let channels = a
            .get("channels")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok());
        f.audio = Some(match channels {
            Some(n) => format!("{} {}", audio_word(&codec), layout(n)),
            None => audio_word(&codec),
        });
    }
    f
}

impl NameFacts {
    fn movie_edition(&self) -> Option<String> {
        // Older approved plans did not store kind. Their show files carry episode coordinates.
        let movie = self
            .kind
            .map_or(self.season.is_none() && self.episodes.is_empty(), |k| {
                k == Kind::Movie
            });
        if !movie {
            return None;
        }
        match self.editions.as_slice() {
            [] => None,
            [label] => Some(label.clone()),
            many => crate::EditionList::shipped()
                .read_text(&many.join(" "))
                .map(|e| e.label),
        }
    }

    /// A plan and its final or recovered filename must agree before a writer can take it.
    pub fn accepts_filename(&self, file: &str) -> bool {
        self.movie_edition()
            .is_none_or(|label| crate::naming::LibraryNaming::Plex.file_has_edition(file, &label))
    }
}

/// A template with its tokens replaced. A token with no value leaves its bracket empty: the
/// bracket goes, with a ` - ` or `-` right before it; then a ` - ` that leads to nothing, and
/// what a file name cannot hold.
pub fn render(template: &str, f: &NameFacts, group: Option<&str>) -> String {
    let label = f.movie_edition();
    let editions: String = if label.is_some() {
        String::new()
    } else {
        f.editions.iter().map(|e| format!("[{e}]")).collect()
    };
    let episodes = match f.episodes.as_slice() {
        [] => String::new(),
        [one] => format!("{one:02}"),
        [first, .., last] => format!("{first:02}-E{last:02}"),
    };
    let value = |token: &str| -> String {
        match token {
            "title" => f.title.clone(),
            "year" => f.year.map(|y| y.to_string()).unwrap_or_default(),
            "edition" => editions.clone(),
            "quality" => f.quality.clone(),
            "hdr" => f.hdr.clone().unwrap_or_default(),
            "audio" => f.audio.clone().unwrap_or_default(),
            "video" => f.video.clone().unwrap_or_default(),
            "group" => group.unwrap_or_default().to_string(),
            "season" => f.season.map(|s| format!("{s:02}")).unwrap_or_default(),
            "episode" => episodes.clone(),
            "episode_title" => f.episode_title.clone().unwrap_or_default(),
            "name" => f.name.clone(),
            _ => String::new(),
        }
    };
    let mut out = String::new();
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        match after.find('}') {
            Some(close) => {
                out.push_str(&file_safe(&value(&after[..close])));
                rest = &after[close + 1..];
            }
            None => {
                out.push_str(&rest[open..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    let stem = tidy(&out);
    if let Some(label) = label {
        return crate::naming::LibraryNaming::Plex.mark_movie_stem(&stem, &label);
    }
    stem
}

/// Empty brackets and the separator before each, a separator that leads to nothing, doubled
/// spaces, a dot a name cannot start with (the file would be hidden).
fn tidy(text: &str) -> String {
    let mut s = text.to_string();
    loop {
        let before = s.clone();
        for empty in ["[ ]", "[]", "( )", "()", "{ }", "{}"] {
            for sep in [" - ", "-", ""] {
                s = s.replace(&format!("{sep}{empty}"), "");
            }
        }
        s = s.replace(" - [", " [").replace(" -  [", " [");
        while s.contains("  ") {
            s = s.replace("  ", " ");
        }
        if s == before {
            break;
        }
    }
    let s = s.trim().trim_end_matches(" -").trim_end_matches('-').trim();
    s.trim_end_matches('.')
        .trim()
        .trim_start_matches('.')
        .trim_start()
        .to_string()
}

/// One entry of the group list as it stands for this file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Candidate {
    /// As the flow writes it: `SHH`, `source`, `SHR` (for a `when` entry).
    pub entry: String,
    /// The release group it gives. `None` only for a list that holds no group.
    pub group: Option<String>,
    /// The planned name with it.
    pub name: String,
}

/// The entries of a flow's group list that stand for this file, in order, each with its name: a
/// `when` entry only when its condition holds; `source` as the source's own group, unless it has
/// none or it is a group a flow of the installation writes (`own`: an output's label, not a
/// release); an entry that gives a group already listed is left out. An empty list gives the one
/// name without a group.
pub fn candidates(
    template: &str,
    facts: &NameFacts,
    groups: &[Group],
    file: &FileFacts<'_>,
    source_group: Option<&str>,
    own: &[String],
) -> Vec<Candidate> {
    let mut out: Vec<Candidate> = Vec::new();
    for g in groups {
        let (entry, group) = match g {
            Group::Fixed(g) => (g.clone(), Some(g.clone())),
            Group::When { group, when } if when.matches(file).is_some() => {
                (group.clone(), Some(group.clone()))
            }
            Group::When { .. } => continue,
            Group::Source => {
                let Some(own_group) = source_group
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .filter(|s| !own.iter().any(|o| o.eq_ignore_ascii_case(s)))
                else {
                    continue;
                };
                (super::SOURCE_GROUP.to_string(), Some(own_group.to_string()))
            }
        };
        let taken = out.iter().any(|c| {
            c.group
                .as_deref()
                .zip(group.as_deref())
                .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
        });
        if !taken {
            out.push(Candidate {
                entry,
                name: render(template, facts, group.as_deref()),
                group,
            });
        }
    }
    if out.is_empty() {
        out.push(Candidate {
            entry: String::new(),
            group: None,
            name: render(template, facts, None),
        });
    }
    out
}

/// What the manager said of one name.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Parsed {
    /// The manager matched the name to the title the run is for: its score is the title's
    /// profile's.
    pub matched: bool,
    /// The custom format score. `None` for a name it did not match to the title.
    pub score: Option<i64>,
    /// The custom formats it matched, by name.
    pub formats: Vec<String>,
    /// The quality and the languages it read, as it writes them: what the import names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub languages: Option<Value>,
}

/// One name the plan compared.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tried {
    pub entry: String,
    pub group: Option<String>,
    pub name: String,
    pub score: Option<i64>,
    pub formats: Vec<String>,
    /// `chosen`, `below` (scored lower than the source), `not_scored` (the manager did not match
    /// it to the title), `last_resort`, `only` (the list's one entry).
    pub verdict: String,
}

/// The source as the manager scores it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SourceScore {
    pub group: Option<String>,
    pub score: Option<i64>,
    pub formats: Vec<String>,
}

/// The plan's name and group, with what it compared.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Naming {
    pub name: String,
    pub group: Option<String>,
    pub source: SourceScore,
    pub tried: Vec<Tried>,
    /// How the group stands, as a label: `Only release group`, `Last resort`, `Not scored`;
    /// empty for a group that scores as high as the source (its score says so).
    pub why: String,
    /// What the manager read of the chosen name: the quality and the languages the import
    /// names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub languages: Option<Value>,
    pub facts: NameFacts,
    /// The template and the group list's entries as they stood for the file: the hand back makes
    /// the names again from the output's streams ([`remake`]).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub template: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidates: Vec<Candidate>,
}

/// The labels of [`Naming::why`].
pub const ONLY: &str = "Only release group";
pub const LAST_RESORT: &str = "Last resort";
pub const NOT_SCORED: &str = "Not scored";

/// The entries of a naming with other facts: the same groups, each name made again from the
/// naming's template. Empty for a naming that kept no template.
pub fn remake(naming: &Naming, facts: &NameFacts) -> Vec<Candidate> {
    if naming.template.is_empty() {
        return Vec::new();
    }
    naming
        .candidates
        .iter()
        .map(|c| Candidate {
            entry: c.entry.clone(),
            group: c.group.clone(),
            name: render(&naming.template, facts, c.group.as_deref()),
        })
        .collect()
}

/// Where a choice stands: a name to parse first, or the choice.
#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    Parse(String),
    Done(Box<Naming>),
}

/// The choice of the group over the candidates, from the parses made so far (`parsed`, by name):
/// the next name to parse, or the group with every name compared and the candidates kept. Each
/// name is asked once: a name in `parsed` is never asked again.
pub fn decide(
    candidates: &[Candidate],
    source: &SourceScore,
    parsed: &BTreeMap<String, Parsed>,
    facts: &NameFacts,
) -> Decision {
    let mut tried = Vec::new();
    let last = candidates.len().saturating_sub(1);
    for (i, c) in candidates.iter().enumerate() {
        let Some(p) = parsed.get(&c.name) else {
            return Decision::Parse(c.name.clone());
        };
        let mut t = Tried {
            entry: c.entry.clone(),
            group: c.group.clone(),
            name: c.name.clone(),
            score: p.score.filter(|_| p.matched),
            formats: p.formats.clone(),
            verdict: String::new(),
        };
        let scored = t.score.zip(source.score);
        let (verdict, why) = if i == last {
            if candidates.len() == 1 {
                ("only", ONLY)
            } else {
                ("last_resort", LAST_RESORT)
            }
        } else {
            match scored {
                Some((mine, theirs)) if mine >= theirs => ("chosen", ""),
                Some(_) => {
                    t.verdict = "below".to_string();
                    tried.push(t);
                    continue;
                }
                // Nothing to compare: the first entry is kept, a later one passed over.
                None if i == 0 => ("chosen", NOT_SCORED),
                None => {
                    t.verdict = "not_scored".to_string();
                    tried.push(t);
                    continue;
                }
            }
        };
        t.verdict = verdict.to_string();
        tried.push(t);
        return Decision::Done(Box::new(Naming {
            name: c.name.clone(),
            group: c.group.clone(),
            source: source.clone(),
            tried,
            why: why.to_string(),
            quality: p.quality.clone(),
            languages: p.languages.clone(),
            facts: facts.clone(),
            template: String::new(),
            candidates: candidates.to_vec(),
        }));
    }
    Decision::Done(Box::new(Naming {
        name: String::new(),
        group: None,
        source: source.clone(),
        tried,
        why: String::new(),
        quality: None,
        languages: None,
        facts: facts.clone(),
        template: String::new(),
        candidates: candidates.to_vec(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow::{Condition, Flow, run};
    use crate::policy::EvalContext;
    use crate::release::parse;

    const HEVC: &str = r#"
[flow]
key = "convert-hevc"
name = "Convert to HEVC"

[[step]]
kind = "video"
codec = "hevc"
quality = { cq = 23 }
bit_depth = "source"
dolby_vision = "drop_rpu"

[[step]]
kind = "audio"
codec = "opus"

[[step]]
kind = "verify"
health = "quick"

[output]
name = { movie = "{title} ({year}) {edition}[{quality}][{hdr}][{audio}][{video} HUSH]-[{group}]", episode = "{title} - S{season}E{episode} - {episode_title} {edition}[{quality}][{hdr}][{audio}][{video} HUSH]-[{group}]" }
group = ["SHH", "source", "SHT"]
to = "manager"
import_mode = "copy"
"#;

    const MOVIE: &str =
        "The Day After Tomorrow (2004) {imdb-tt0319262} [WEBDL-1080p][EAC3 5.1][x264]-FLUX.mkv";

    fn plan_of(flow: &Flow, file: &str, kind: Kind) -> Plan {
        let facts = run::Facts {
            name: file.to_string(),
            release: parse(file),
            ctx: EvalContext::default(),
            width: Some(1920),
            height: Some(1080),
            kind: Some(kind),
            ..run::Facts::default()
        };
        run::plan(flow, &facts, &run::Chosen::new()).unwrap()
    }

    fn movie_inputs<'a>(formats: &'a [String]) -> NameInputs<'a> {
        NameInputs {
            file: MOVIE,
            title: "The Day After Tomorrow",
            year: Some(2004),
            kind: Some(Kind::Movie),
            quality: Some("WEBDL-1080p"),
            formats,
            width: Some(1920),
            height: Some(1080),
            video_codec: Some("h264"),
            bit_depth: Some(8),
            audio_codec: Some("eac3"),
            audio_channels: Some(6),
            ..NameInputs::default()
        }
    }

    #[test]
    fn a_name_is_made_of_the_source_and_the_steps_the_flow_runs() {
        let flow = Flow::from_toml(HEVC).unwrap();
        let plan = plan_of(&flow, MOVIE, Kind::Movie);
        let formats = vec!["MA".to_string(), "WEB Tier 01".to_string()];
        let f = facts(&movie_inputs(&formats), &plan);
        assert_eq!(f.title, "The Day After Tomorrow");
        assert_eq!(f.quality, "MA WEB-DL-1080p");
        assert_eq!(f.audio.as_deref(), Some("Opus 5.1"));
        assert_eq!(f.video.as_deref(), Some("HEVC"));
        let template = flow
            .output
            .name
            .as_ref()
            .unwrap()
            .for_kind(Some(Kind::Movie))
            .unwrap();
        // An SDR source leaves `[{hdr}]` empty: the bracket goes.
        assert_eq!(
            render(template, &f, Some("SHH")),
            "The Day After Tomorrow (2004) [MA WEB-DL-1080p][Opus 5.1][HEVC HUSH]-[SHH]"
        );
        // No group: the bracket and the dash before it go.
        assert_eq!(
            render(template, &f, None),
            "The Day After Tomorrow (2004) [MA WEB-DL-1080p][Opus 5.1][HEVC HUSH]"
        );
        // A 10-bit Dolby Vision source of 2160p: the RPU dropped, HDR10 kept, the depth named.
        let mut uhd = movie_inputs(&[]);
        uhd.file = "Dune (2021) {imdb-tt1160419} [Remux-2160p][DV HDR10][TrueHD Atmos 7.1][HEVC]-FraMeSToR.mkv";
        uhd.quality = Some("Remux-2160p");
        uhd.width = Some(3840);
        uhd.height = Some(2160);
        uhd.bit_depth = Some(10);
        uhd.dynamic_range = Some("DV HDR10");
        uhd.audio_channels = Some(8);
        uhd.editions = &[];
        let f = facts(&uhd, &plan);
        assert_eq!(
            render(template, &f, Some("SHH")),
            "Dune (2021) [BluRay-2160p][HDR10][Opus 7.1][HEVC 10bit HUSH]-[SHH]"
        );
    }

    #[test]
    fn movie_editions_survive_templates_and_repeated_rendering() {
        for cut in ["40th Anniversary", "Unrated Extended", "Archive Print"] {
            let source = "Signal (2010) {tmdb-9} {edition-Unrated} [1080p]-Group";
            let f = NameFacts {
                kind: Some(Kind::Movie),
                title: "Signal".into(),
                year: Some(2010),
                name: source.into(),
                editions: vec![cut.into()],
                quality: "1080p".into(),
                ..Default::default()
            };
            for template in [
                "{name}",
                "{title} ({year}) [{quality}]",
                "{name} {edition}",
                "{title} ({year}) {edition}[{quality}]",
            ] {
                let n = render(template, &f, None);
                assert!(f.accepts_filename(&n));
                assert!(!f.accepts_filename("cache-output.mkv"));
                assert!(!f.accepts_filename("Signal {edition-Theatrical}.mkv"));
                assert_eq!(n.matches("{edition-").count(), 1, "{n}");
                assert_eq!(parse_library_name(&n).edition.as_deref(), Some(cut), "{n}");
                assert_eq!(
                    crate::naming::LibraryNaming::Plex.mark_movie_stem(&n, cut),
                    n
                );
            }
        }
    }

    #[test]
    fn an_episode_name_keeps_the_series_as_its_file_names_it() {
        let flow = Flow::from_toml(HEVC).unwrap();
        let file = "Shoresy (2022) - S02E01 - Get 'Em Focused [HDTV-1080p][AC3 5.1][x265].mkv";
        let plan = plan_of(&flow, file, Kind::Episode);
        let i = NameInputs {
            file,
            title: "Shoresy",
            kind: Some(Kind::Episode),
            quality: Some("HDTV-1080p"),
            season: Some(2),
            episodes: &[1],
            width: Some(1920),
            height: Some(1080),
            video_codec: Some("hevc"),
            bit_depth: Some(10),
            audio_codec: Some("ac3"),
            audio_channels: Some(6),
            ..NameInputs::default()
        };
        let f = facts(&i, &plan);
        let template = flow
            .output
            .name
            .as_ref()
            .unwrap()
            .for_kind(Some(Kind::Episode))
            .unwrap();
        assert_eq!(
            render(template, &f, Some("SHH")),
            "Shoresy (2022) - S02E01 - Get 'Em Focused [HDTV-1080p][Opus 5.1][HEVC 10bit HUSH]-[SHH]"
        );
        // Two episodes in one file, and no episode title: the separator before it goes.
        let two = NameFacts {
            episodes: vec![1, 2],
            episode_title: None,
            ..f
        };
        assert_eq!(
            render(template, &two, Some("SHH")),
            "Shoresy (2022) - S02E01-E02 [HDTV-1080p][Opus 5.1][HEVC 10bit HUSH]-[SHH]"
        );
    }

    fn file_facts() -> (crate::release::ParsedRelease, EvalContext) {
        (parse(MOVIE), EvalContext::default())
    }

    #[test]
    fn the_source_keeps_its_group_when_it_scores_as_high_else_the_last_resort() {
        let flow = Flow::from_toml(HEVC).unwrap();
        let plan = plan_of(&flow, MOVIE, Kind::Movie);
        let f = facts(&movie_inputs(&["MA".to_string()]), &plan);
        let template = flow
            .output
            .name
            .as_ref()
            .unwrap()
            .for_kind(Some(Kind::Movie))
            .unwrap();
        let (release, ctx) = file_facts();
        let ff = FileFacts {
            release: &release,
            ctx: &ctx,
            library: None,
            manager: None,
            height: Some(1080),
            dolby_vision_profile: None,
            video_kbps: None,
            bitrate_kbps: None,
            container: None,
            audio_languages: &[],
            default_audio_language: None,
        };
        let own = vec!["SHH".to_string(), "SHT".to_string(), "SHR".to_string()];
        let c = candidates(template, &f, &flow.output.group, &ff, Some("FLUX"), &own);
        let groups: Vec<_> = c.iter().map(|c| c.group.clone().unwrap()).collect();
        assert_eq!(groups, ["SHH", "FLUX", "SHT"]);
        let source = SourceScore {
            group: Some("FLUX".to_string()),
            score: Some(1200),
            formats: Vec::new(),
        };
        let scored = |score: i64| Parsed {
            matched: true,
            score: Some(score),
            ..Parsed::default()
        };
        // One name at a time, each once.
        let mut parsed = BTreeMap::new();
        assert_eq!(
            decide(&c, &source, &parsed, &f),
            Decision::Parse(c[0].name.clone())
        );
        parsed.insert(c[0].name.clone(), scored(700));
        assert_eq!(
            decide(&c, &source, &parsed, &f),
            Decision::Parse(c[1].name.clone())
        );
        parsed.insert(c[1].name.clone(), scored(1200));
        let Decision::Done(n) = decide(&c, &source, &parsed, &f) else {
            panic!("decided");
        };
        assert_eq!(n.group.as_deref(), Some("FLUX"));
        assert!(n.name.ends_with("-[FLUX]"));
        let verdicts: Vec<_> = n.tried.iter().map(|t| t.verdict.as_str()).collect();
        assert_eq!(verdicts, ["below", "chosen"]);
        // The source's own group scored lower too: the last resort.
        parsed.insert(c[1].name.clone(), scored(1100));
        assert_eq!(
            decide(&c, &source, &parsed, &f),
            Decision::Parse(c[2].name.clone())
        );
        parsed.insert(c[2].name.clone(), scored(2200));
        let Decision::Done(n) = decide(&c, &source, &parsed, &f) else {
            panic!("decided");
        };
        assert_eq!(n.group.as_deref(), Some("SHT"));
        assert_eq!(n.tried.last().unwrap().verdict, "last_resort");
        // A source of an output's own label has no group of its own to keep.
        let c = candidates(template, &f, &flow.output.group, &ff, Some("shr"), &own);
        assert_eq!(c.len(), 2);
        // A name the manager does not match to the title keeps the first entry.
        let c = candidates(template, &f, &flow.output.group, &ff, Some("FLUX"), &own);
        let mut parsed = BTreeMap::new();
        parsed.insert(c[0].name.clone(), Parsed::default());
        let Decision::Done(n) = decide(&c, &source, &parsed, &f) else {
            panic!("decided");
        };
        assert_eq!(n.group.as_deref(), Some("SHH"));
        // A `when` entry only for the files its condition matches.
        let when = vec![
            Group::When {
                group: "SHR".to_string(),
                when: Box::new(Condition {
                    height: Some(crate::flow::Range {
                        min: Some(2000),
                        max: None,
                    }),
                    ..Condition::default()
                }),
            },
            Group::Fixed("SHT".to_string()),
        ];
        let c = candidates(template, &f, &when, &ff, None, &own);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].group.as_deref(), Some("SHT"));
    }

    #[test]
    fn a_service_is_read_from_the_formats_then_from_the_names() {
        assert_eq!(service(&["AMZN".to_string()], &[]), Some("AMZN"));
        assert_eq!(
            service(&[], &["Film.2004.1080p.AMZN.WEB-DL.DDP5.1.H.264-GRP"]),
            Some("AMZN")
        );
        assert_eq!(
            service(&[], &["Film 2004 1080p MA WEB-DL DDP5 1-FLUX"]),
            Some("MA")
        );
        assert_eq!(service(&[], &["Film.2004.1080p.BluRay.x264-GRP"]), None);
        assert_eq!(tidy("A (2004)  [] [x]- -[]"), "A (2004) [x]");
        assert_eq!(tidy(".hack Sign (2002) [x]"), "hack Sign (2002) [x]");
    }

    #[test]
    fn the_output_s_streams_restate_the_name_s_stream_parts_and_the_entries_are_made_again() {
        let flow = Flow::from_toml(HEVC).unwrap();
        let plan = plan_of(&flow, MOVIE, Kind::Movie);
        let mut uhd = movie_inputs(&[]);
        uhd.dynamic_range = Some("HDR10");
        let planned = facts(&uhd, &plan);
        assert_eq!(
            (
                planned.audio.as_deref(),
                planned.video.as_deref(),
                planned.hdr.as_deref()
            ),
            (Some("Opus 5.1"), Some("HEVC"), Some("HDR10"))
        );
        // The encode made a 10-bit video and a stereo lead track, as result.json says.
        let streams = vec![
            serde_json::json!({"index": 0, "type": "video", "codec": "hevc", "pix_fmt": "yuv420p10le",
                               "width": 1920, "height": 1080}),
            serde_json::json!({"index": 1, "type": "audio", "codec": "opus", "channels": 2, "language": "eng"}),
            serde_json::json!({"index": 2, "type": "audio", "codec": "opus", "channels": 6}),
            serde_json::json!({"index": 3, "type": "video", "codec": "mjpeg"}),
        ];
        let out = from_streams(&planned, &streams);
        assert_eq!(
            (
                out.audio.as_deref(),
                out.video.as_deref(),
                out.hdr.as_deref()
            ),
            (Some("Opus 2.0"), Some("HEVC 10bit"), Some("HDR10"))
        );
        assert_eq!(out.quality, planned.quality, "the quality stays the plan's");
        // An 8-bit video carries no HDR.
        let sdr = from_streams(
            &planned,
            &[serde_json::json!({"type": "video", "codec": "h264", "pix_fmt": "yuv420p"})],
        );
        assert_eq!((sdr.video.as_deref(), sdr.hdr), (Some("AVC"), None));
        assert_eq!(sdr.audio, planned.audio, "no audio stream: as planned");
        assert_eq!(from_streams(&planned, &[]), planned);
        // The entries made again with the output's facts: the same groups, new names.
        let template = flow
            .output
            .name
            .as_ref()
            .unwrap()
            .for_kind(Some(Kind::Movie))
            .unwrap();
        let (release, ctx) = file_facts();
        let ff = FileFacts {
            release: &release,
            ctx: &ctx,
            library: None,
            manager: None,
            height: Some(1080),
            dolby_vision_profile: None,
            video_kbps: None,
            bitrate_kbps: None,
            container: None,
            audio_languages: &[],
            default_audio_language: None,
        };
        let c = candidates(
            template,
            &planned,
            &flow.output.group,
            &ff,
            Some("FLUX"),
            &[],
        );
        let mut parsed = BTreeMap::new();
        parsed.insert(c[0].name.clone(), Parsed::default());
        let Decision::Done(mut n) = decide(&c, &SourceScore::default(), &parsed, &planned) else {
            panic!("decided");
        };
        assert_eq!(
            (n.group.as_deref(), n.why.as_str()),
            (Some("SHH"), NOT_SCORED)
        );
        assert_eq!(n.candidates, c, "the entries kept");
        assert!(
            remake(&n, &out).is_empty(),
            "no template kept: nothing made"
        );
        n.template = template.to_string();
        let again = remake(&n, &out);
        let groups: Vec<_> = again.iter().map(|c| c.group.clone()).collect();
        let before: Vec<_> = c.iter().map(|c| c.group.clone()).collect();
        assert_eq!(groups, before);
        assert_eq!(
            again[0].name,
            "The Day After Tomorrow (2004) [WEB-DL-1080p][HDR10][Opus 2.0][HEVC 10bit HUSH]-[SHH]"
        );
        assert_ne!(again[0].name, n.name);
    }

    #[test]
    fn the_output_s_hdr_facts_name_its_hdr_and_streams_without_them_keep_the_plan_s() {
        use serde_json::json;
        let planned = NameFacts {
            hdr: Some("DV HDR10Plus".to_string()),
            video: Some("HEVC 10bit".to_string()),
            ..NameFacts::default()
        };
        // The main video as the toolkit writes it, with its transfer, primaries, bit depth,
        // Dolby Vision record and HDR10+ on its first frame.
        let video = |transfer: Value, primaries: &str, depth: u64, dv: bool, plus: Value| {
            json!([{"type": "video", "codec": "hevc", "pix_fmt": "yuv420p10le",
                    "color_transfer": transfer, "color_primaries": primaries, "bit_depth": depth,
                    "dolby_vision": dv, "hdr10_plus": plus}])
        };
        let hdr = |streams: Value, planned: &NameFacts| {
            from_streams(planned, streams.as_array().unwrap()).hdr
        };
        let pq = json!("smpte2084");
        // PQ with BT.2020: HDR10, or HDR10Plus from the first frame; DV before it with the record.
        for (dv, plus, want) in [
            (false, false, "HDR10"),
            (false, true, "HDR10Plus"),
            (true, true, "DV HDR10Plus"),
            (true, false, "DV HDR10"),
        ] {
            assert_eq!(
                hdr(video(pq.clone(), "bt2020", 10, dv, json!(plus)), &planned).as_deref(),
                Some(want)
            );
        }
        // HDR10+ not known: the plan's word of the PQ family, else HDR10.
        assert_eq!(
            hdr(
                video(pq.clone(), "bt2020", 10, false, Value::Null),
                &planned
            )
            .as_deref(),
            Some("HDR10Plus")
        );
        let sdr_plan = NameFacts {
            hdr: None,
            ..planned.clone()
        };
        assert_eq!(
            hdr(
                video(pq.clone(), "bt2020", 10, false, Value::Null),
                &sdr_plan
            )
            .as_deref(),
            Some("HDR10"),
            "a PQ output the plan called SDR"
        );
        // HLG with BT.2020; PQ without BT.2020 and BT.709 are SDR; DV alone on such a base.
        let hlg = json!("arib-std-b67");
        assert_eq!(
            hdr(
                video(hlg.clone(), "bt2020", 10, false, json!(false)),
                &planned
            )
            .as_deref(),
            Some("HLG")
        );
        assert_eq!(
            hdr(video(hlg, "bt2020", 10, true, json!(false)), &planned).as_deref(),
            Some("DV HLG")
        );
        assert_eq!(
            hdr(
                video(pq.clone(), "bt709", 10, false, json!(false)),
                &planned
            ),
            None
        );
        assert_eq!(
            hdr(
                video(json!("bt709"), "bt709", 10, false, json!(false)),
                &planned
            ),
            None
        );
        assert_eq!(
            hdr(video(Value::Null, "", 10, true, json!(false)), &planned).as_deref(),
            Some("DV")
        );
        // Below 10 bits there is no HDR, whatever else the stream says.
        assert_eq!(
            hdr(video(pq.clone(), "bt2020", 8, true, json!(true)), &planned),
            None
        );
        // A `DV SDR` source whose step dropped the RPU leaves the plan the word SDR: an SDR output
        // names none.
        let dropped = NameFacts {
            hdr: Some("SDR".to_string()),
            ..planned.clone()
        };
        assert_eq!(
            hdr(
                video(json!("bt709"), "bt709", 10, false, json!(false)),
                &dropped
            ),
            None
        );
        // Streams without the facts (a toolkit before them): the plan's HDR, an 8-bit video none.
        let old = json!([{"type": "video", "codec": "hevc", "pix_fmt": "yuv420p10le"}]);
        assert_eq!(hdr(old, &planned).as_deref(), Some("DV HDR10Plus"));
        let old8 = json!([{"type": "video", "codec": "hevc", "pix_fmt": "yuv420p"}]);
        assert_eq!(hdr(old8, &planned), None);
        // The toolkit's bit depth names the video before the pixel format does.
        let twelve = video(pq, "bt2020", 12, false, json!(false));
        assert_eq!(
            from_streams(&planned, twelve.as_array().unwrap())
                .video
                .as_deref(),
            Some("HEVC 12bit")
        );
    }
}
