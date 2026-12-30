//! A file as ffprobe reads it, and what the rules ask of its streams.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{Value, json};
use singularr_core::flow::languages;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Media {
    pub streams: Vec<Stream>,
    pub format: Format,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Format {
    pub format_name: Option<String>,
    pub duration: Option<String>,
    pub start_time: Option<String>,
    pub tags: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Stream {
    pub index: i64,
    pub codec_type: Option<String>,
    pub codec_name: Option<String>,
    pub profile: Option<String>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub pix_fmt: Option<String>,
    pub channels: Option<i64>,
    pub bit_rate: Option<String>,
    pub duration: Option<String>,
    pub bits_per_raw_sample: Option<String>,
    pub color_range: Option<String>,
    pub color_space: Option<String>,
    pub color_transfer: Option<String>,
    pub color_primaries: Option<String>,
    pub chroma_location: Option<String>,
    pub tags: BTreeMap<String, String>,
    pub disposition: BTreeMap<String, i64>,
    pub side_data_list: Vec<Value>,
}

/// Pictures a container carries as video: a cover is no film.
const PICTURES: [&str; 7] = ["mjpeg", "png", "bmp", "gif", "tiff", "webp", "jpegxl"];
/// The transfers of HDR.
const HDR: [&str; 2] = ["smpte2084", "arib-std-b67"];
/// What a title says of a track that is not the film's own sound.
const ASIDE: [&str; 6] = [
    "commentary",
    "director",
    "descriptive",
    "description",
    "narration",
    "sdh",
];

fn number(text: &Option<String>) -> Option<f64> {
    text.as_deref()?
        .trim()
        .parse()
        .ok()
        .filter(|n: &f64| n.is_finite() && *n > 0.0)
}

/// Seconds of a Matroska DURATION tag (`HH:MM:SS.nnnnnnnnn`).
fn tag_seconds(tag: &str) -> Option<f64> {
    let mut parts = tag.trim().split(':');
    let (h, m, s) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    let (h, m): (f64, f64) = (h.parse().ok()?, m.parse().ok()?);
    let s: f64 = s.parse().ok()?;
    Some(h * 3600.0 + m * 60.0 + s).filter(|n| n.is_finite() && *n > 0.0)
}

/// Seconds with three decimals, as the evidence writes them.
pub(crate) fn round3(n: f64) -> f64 {
    (n * 1000.0).round() / 1000.0
}

impl Media {
    pub fn seconds(&self) -> f64 {
        number(&self.format.duration).unwrap_or(0.0)
    }

    /// Where its timeline begins, in milliseconds.
    pub fn start_ms(&self) -> i64 {
        self.format
            .start_time
            .as_deref()
            .and_then(|t| t.trim().parse::<f64>().ok())
            .filter(|n| n.is_finite())
            .map_or(0, |n| (n * 1000.0).round() as i64)
    }

    pub fn title(&self) -> Option<&str> {
        self.format
            .tags
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("title"))
            .map(|(_, v)| v.trim())
            .filter(|t| !t.is_empty())
    }

    pub fn matroska(&self) -> bool {
        self.format
            .format_name
            .as_deref()
            .is_some_and(|n| n.contains("matroska"))
    }

    pub fn of<'a>(&'a self, kind: &'a str) -> impl Iterator<Item = &'a Stream> {
        self.streams.iter().filter(move |s| s.is(kind))
    }

    /// The film's video: the largest picture that is no cover, then the higher bitrate.
    pub fn main_video(&self) -> Option<&Stream> {
        let film = self
            .of("video")
            .filter(|s| !s.cover() && !PICTURES.contains(&s.codec().as_str()));
        film.reduce(|best, s| {
            let rank = |s: &Stream| (s.width.unwrap_or(0) * s.height.unwrap_or(0), s.bps());
            if rank(s) > rank(best) { s } else { best }
        })
        .or_else(|| self.of("video").next())
    }

    /// The bitrate of the video in bit/s: its own figure, else the file's less what the other
    /// streams say of theirs. 0: not known.
    pub fn video_bps(&self, video: &Stream, size: u64) -> i64 {
        if video.bps() > 0 {
            return video.bps();
        }
        let seconds = self.seconds();
        if seconds <= 0.0 {
            return 0;
        }
        let whole = (size as f64 * 8.0 / seconds) as i64;
        let others: i64 = self
            .streams
            .iter()
            .filter(|s| s.is("audio") || s.is("subtitle"))
            .map(Stream::bps)
            .sum();
        if others > 0 && whole > others {
            whole - others
        } else {
            whole
        }
    }

    /// The video and audio tracks that say how long they are: index, type and seconds.
    pub fn lengths(&self) -> Vec<(i64, &'static str, f64)> {
        self.streams
            .iter()
            .filter(|s| !s.cover())
            .filter_map(|s| {
                let kind = ["video", "audio"].into_iter().find(|k| s.is(k))?;
                Some((s.index, kind, s.seconds()?))
            })
            .collect()
    }

    /// What the evidence says of the streams. `plus` answers, by index, whether a video's first
    /// frame carries HDR10+.
    pub fn summary(&self, plus: &BTreeMap<i64, Option<bool>>) -> Value {
        self.streams
            .iter()
            .map(|s| s.summary(plus.get(&s.index).copied().flatten()))
            .collect()
    }
}

impl Stream {
    pub fn is(&self, kind: &str) -> bool {
        self.codec_type.as_deref() == Some(kind)
    }

    pub fn codec(&self) -> String {
        self.codec_name
            .as_deref()
            .unwrap_or_default()
            .to_ascii_lowercase()
    }

    pub fn flag(&self, name: &str) -> bool {
        self.disposition.get(name).is_some_and(|n| *n != 0)
    }

    pub fn cover(&self) -> bool {
        self.flag("attached_pic")
    }

    pub fn tag(&self, name: &str) -> Option<&str> {
        self.tags
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.trim())
            .filter(|v| !v.is_empty())
    }

    /// Its bitrate in bit/s: ffprobe's, or the statistics tag Matroska carries. 0: not known.
    pub fn bps(&self) -> i64 {
        [
            self.bit_rate.as_deref(),
            self.tag("BPS"),
            self.tag("BPS-eng"),
        ]
        .into_iter()
        .flatten()
        .filter_map(|t| t.trim().parse::<i64>().ok())
        .find(|n| *n > 0)
        .unwrap_or(0)
    }

    /// Its length: the tag the muxer wrote from the packets, else what the container says.
    pub fn seconds(&self) -> Option<f64> {
        self.tag("DURATION")
            .and_then(tag_seconds)
            .or_else(|| number(&self.duration))
    }

    pub fn language(&self) -> String {
        self.tag("language")
            .map_or_else(|| "und".to_string(), language)
    }

    pub fn title(&self) -> &str {
        self.tag("title").unwrap_or_default()
    }

    /// Sound beside the film's: a commentary or a description, by its flags or its title.
    pub fn aside(&self) -> bool {
        let said = format!(
            "{} {}",
            self.title(),
            self.tag("handler_name").unwrap_or_default()
        )
        .to_lowercase();
        self.flag("comment")
            || self.flag("visual_impaired")
            || self.flag("descriptions")
            || ASIDE.iter().any(|w| said.contains(w))
    }

    /// It carries Dolby Vision, and its profile where that is said.
    pub fn dolby_vision(&self) -> Option<Option<i64>> {
        self.side("dovi").map(|d| d["dv_profile"].as_i64())
    }

    fn side(&self, word: &str) -> Option<&Value> {
        self.side_data_list
            .iter()
            .find(|d| side_type(d).contains(word))
    }

    /// A colour tag ffprobe names, and not as unknown.
    pub fn colour(tag: &Option<String>) -> Option<&str> {
        tag.as_deref().filter(|v| {
            !["", "unknown", "und", "n/a", "unspecified"].contains(&v.to_ascii_lowercase().as_str())
        })
    }

    pub fn hdr_transfer(&self) -> bool {
        Stream::colour(&self.color_transfer).is_some_and(|t| HDR.contains(&t))
    }

    pub fn hdr(&self) -> bool {
        self.hdr_transfer()
            || ["dovi", "hdr", "mastering display"]
                .iter()
                .any(|w| self.side(w).is_some())
    }

    /// Bits per sample: the pixel format's (`yuv420p10le`, `p010le`), else what ffprobe says.
    pub fn depth(&self) -> Option<i64> {
        let format = self.pix_fmt.as_deref().unwrap_or_default().to_lowercase();
        let digits: String = format
            .strip_suffix("le")
            .or_else(|| format.strip_suffix("be"))
            .unwrap_or_default()
            .chars()
            .rev()
            .take_while(char::is_ascii_digit)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        digits
            .parse()
            .ok()
            .filter(|n| (8..=16).contains(n))
            .or_else(|| {
                self.bits_per_raw_sample
                    .as_deref()
                    .and_then(|b| b.trim().parse().ok())
                    .filter(|n| *n > 0)
            })
            .or_else(|| (!format.is_empty()).then_some(8))
    }

    fn summary(&self, plus: Option<bool>) -> Value {
        let mut out = json!({
            "index": self.index,
            "type": self.codec_type,
            "codec": self.codec_name,
            "language": self.tag("language"),
            "title": self.tag("title"),
            "default": self.flag("default"),
            "forced": self.flag("forced"),
        });
        if self.is("video") {
            out["width"] = json!(self.width);
            out["height"] = json!(self.height);
            out["pix_fmt"] = json!(self.pix_fmt);
            out["color_transfer"] = json!(Stream::colour(&self.color_transfer));
            out["color_primaries"] = json!(Stream::colour(&self.color_primaries));
            out["bit_depth"] = json!(self.depth());
            out["dolby_vision"] = json!(self.dolby_vision().is_some());
            out["hdr10_plus"] = if self.cover() {
                json!(false)
            } else {
                json!(plus)
            };
        } else if self.is("audio") {
            out["channels"] = json!(self.channels);
            out["bitrate"] = json!(Some(self.bps()).filter(|n| *n > 0));
        }
        if let Some(seconds) = self.seconds() {
            out["duration"] = json!(round3(seconds));
        }
        out
    }
}

pub(crate) fn side_type(d: &Value) -> String {
    d["side_data_type"]
        .as_str()
        .unwrap_or_default()
        .to_lowercase()
}

/// A language tag as one three-letter code, in the terminology form (`deu`, not `ger`). `und`: not
/// known.
pub(crate) fn language(tag: &str) -> String {
    let tag = tag.trim().to_ascii_lowercase();
    let code = tag.split(['-', '_']).next().unwrap_or_default();
    let code = match code {
        "english" => "eng",
        "alb" => "sqi",
        "arm" => "hye",
        "baq" => "eus",
        "bur" => "mya",
        "chi" => "zho",
        "cze" => "ces",
        "dut" => "nld",
        "fre" => "fra",
        "geo" => "kat",
        "ger" => "deu",
        "gre" => "ell",
        "ice" => "isl",
        "mac" => "mkd",
        "mao" => "mri",
        "may" => "msa",
        "per" => "fas",
        "rum" => "ron",
        "slo" => "slk",
        "tib" => "bod",
        "wel" => "cym",
        c if c.len() == 2 => languages::terminology(c).unwrap_or("und"),
        c => c,
    };
    if code.len() == 3 && code.bytes().all(|b| b.is_ascii_lowercase()) {
        code.to_string()
    } else {
        "und".to_string()
    }
}
