//! What a file is, one name per fact: the media info a manager reports of a file it holds (the
//! `mediaInfo` of Radarr and Sonarr, from their probe of the file) read into normalized facts.
//!
//! The managers name one codec several ways. A probe's codec takes the word of the release name
//! when the name has one, so `x265`, `h265` and `HEVC` are one codec, and `x264`, `h264` and
//! `AVC` another. [`read`] gives each fact one value and each value one name: the name every page
//! shows, filters by and searches with. A word the reading does not know is kept as the manager
//! wrote it ([`Video::Other`], [`AudioCodec::Other`], [`Range::Other`]). [`words`] lists the other
//! words a search finds a name by: `x264` finds H.264.
//!
//! The managers' media info names no Dolby Vision profile. A [`Range::DolbyVision`] carries one
//! only where a caller knows it (a probe of the file), and its name says it then (`DV P8 HDR10`).

use serde::Serialize;
use serde_json::Value;

/// The codec of a file's main video stream.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Video {
    H264,
    Hevc,
    Av1,
    Vc1,
    Mpeg2,
    /// MPEG-4 Part 2: XviD and DivX.
    Mpeg4Part2,
    Vp9,
    /// A word the reading does not know, as the manager wrote it.
    Other(String),
}

impl Video {
    /// A manager's word for a video codec. An empty word is no codec.
    pub fn read(word: &str) -> Option<Video> {
        let word = word.trim();
        if word.is_empty() {
            return None;
        }
        Some(match compact(word).as_str() {
            "h264" | "x264" | "avc" | "avc1" | "mpeg4avc" => Video::H264,
            "h265" | "x265" | "hevc" | "hvc1" | "hev1" => Video::Hevc,
            "av1" | "av01" => Video::Av1,
            "vc1" | "wvc1" => Video::Vc1,
            "mpeg2" | "mpeg2video" => Video::Mpeg2,
            "xvid" | "divx" | "dx50" | "div3" | "mpeg4" | "mpeg4visual" | "mpeg4part2" | "mp4v" => {
                Video::Mpeg4Part2
            }
            "vp9" | "vp09" => Video::Vp9,
            _ => Video::Other(word.to_string()),
        })
    }

    pub fn name(&self) -> &str {
        match self {
            Video::H264 => "H.264",
            Video::Hevc => "HEVC",
            Video::Av1 => "AV1",
            Video::Vc1 => "VC-1",
            Video::Mpeg2 => "MPEG-2",
            Video::Mpeg4Part2 => "MPEG-4 Part 2",
            Video::Vp9 => "VP9",
            Video::Other(word) => word,
        }
    }

    /// The other words a search finds this codec by.
    pub fn words(&self) -> &'static [&'static str] {
        match self {
            Video::H264 => &["h264", "x264", "avc"],
            Video::Hevc => &["h265", "x265"],
            Video::Vc1 => &["vc1"],
            Video::Mpeg2 => &["mpeg2"],
            Video::Mpeg4Part2 => &["mpeg4", "xvid", "divx"],
            Video::Av1 | Video::Vp9 | Video::Other(_) => &[],
        }
    }
}

/// The layer a Dolby Vision stream plays as where Dolby Vision is not shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Base {
    Hdr10,
    Hdr10Plus,
    Hlg,
    Sdr,
}

impl Base {
    fn name(self) -> &'static str {
        match self {
            Base::Hdr10 => "HDR10",
            Base::Hdr10Plus => "HDR10+",
            Base::Hlg => "HLG",
            Base::Sdr => "SDR",
        }
    }
}

/// The dynamic range of the main video stream.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Range {
    Sdr,
    Hdr10,
    Hdr10Plus,
    Hlg,
    /// The PQ transfer without HDR10's metadata.
    Pq,
    /// High dynamic range of no named format.
    Hdr,
    /// Dolby Vision: its profile where it is known, and the layer it plays as without it (none
    /// for a profile that has no other layer, or where it is not known).
    DolbyVision {
        profile: Option<u8>,
        base: Option<Base>,
    },
    /// Words the reading does not know, as the manager wrote them.
    Other(String),
}

impl Range {
    /// A manager's dynamic range: `HDR` or empty, and its type (`DV HDR10`, `HDR10Plus`, empty
    /// for SDR). `video` says whether the file has a video stream the probe read: an empty range
    /// of such a file is SDR, of any other file unknown.
    pub fn read(range: &str, kind: &str, video: bool) -> Option<Range> {
        let mut dv = false;
        let mut profile: Option<u8> = None;
        let mut other: Option<Range> = None;
        let mut unknown: Vec<&str> = Vec::new();
        for word in kind.split_whitespace() {
            let key = compact(word);
            let read = match key.as_str() {
                "dv" | "dovi" | "dolbyvision" => {
                    dv = true;
                    continue;
                }
                // A profile as a name writes it: `P8`.
                k if dv && k.len() > 1 && k.starts_with('p') && k[1..].parse::<u8>().is_ok() => {
                    profile = k[1..].parse().ok();
                    continue;
                }
                "hdr10" => Range::Hdr10,
                "hdr10plus" | "hdr10+" => Range::Hdr10Plus,
                "hlg" => Range::Hlg,
                "pq" | "pq10" => Range::Pq,
                "sdr" => Range::Sdr,
                "hdr" => Range::Hdr,
                _ => {
                    unknown.push(word);
                    continue;
                }
            };
            other.get_or_insert(read);
        }
        if !unknown.is_empty() {
            return Some(Range::Other(kind.trim().to_string()));
        }
        if dv {
            let base = match other {
                Some(Range::Hdr10) => Some(Base::Hdr10),
                Some(Range::Hdr10Plus) => Some(Base::Hdr10Plus),
                Some(Range::Hlg) => Some(Base::Hlg),
                Some(Range::Sdr) => Some(Base::Sdr),
                _ => None,
            };
            return Some(Range::DolbyVision { profile, base });
        }
        if other.is_some() {
            return other;
        }
        if compact(range) == "hdr" {
            Some(Range::Hdr)
        } else if video {
            Some(Range::Sdr)
        } else {
            None
        }
    }

    pub fn name(&self) -> String {
        match self {
            Range::Sdr => "SDR".to_string(),
            Range::Hdr10 => "HDR10".to_string(),
            Range::Hdr10Plus => "HDR10+".to_string(),
            Range::Hlg => "HLG".to_string(),
            Range::Pq => "PQ".to_string(),
            Range::Hdr => "HDR".to_string(),
            Range::DolbyVision { profile, base } => {
                let mut name = "DV".to_string();
                if let Some(p) = profile {
                    name.push_str(&format!(" P{p}"));
                }
                if let Some(b) = base {
                    name.push(' ');
                    name.push_str(b.name());
                }
                name
            }
            Range::Other(words) => words.clone(),
        }
    }

    /// High dynamic range of any kind: every range but SDR. Dolby Vision is, on any layer.
    pub fn is_hdr(&self) -> bool {
        !matches!(self, Range::Sdr)
    }

    /// The other words a search finds this range by.
    pub fn words(&self) -> &'static [&'static str] {
        match self {
            Range::Hdr10 | Range::Hlg | Range::Pq => &["hdr"],
            Range::Hdr10Plus => &["hdr", "hdr10plus"],
            Range::DolbyVision { base: None, .. }
            | Range::DolbyVision {
                base: Some(Base::Sdr),
                ..
            } => &["dolby vision", "dovi"],
            Range::DolbyVision {
                base: Some(Base::Hdr10Plus),
                ..
            } => &["dolby vision", "dovi", "hdr", "hdr10plus"],
            Range::DolbyVision { .. } => &["dolby vision", "dovi", "hdr"],
            Range::Sdr | Range::Hdr | Range::Other(_) => &[],
        }
    }
}

/// The codec of the main audio track.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AudioCodec {
    TrueHd,
    Eac3,
    Ac3,
    DtsHdMa,
    DtsHdHra,
    DtsEs,
    DtsExpress,
    Dts,
    Aac,
    HeAac,
    Opus,
    Flac,
    Pcm,
    Alac,
    Mp3,
    Mp2,
    Vorbis,
    Wma,
    /// A word the reading does not know, as the manager wrote it.
    Other(String),
}

/// The object format a track carries over its channels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Object {
    Atmos,
    DtsX,
}

/// The main audio track's codec with its object format: TrueHD Atmos, EAC3 Atmos, DTS:X.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Audio {
    pub codec: AudioCodec,
    pub object: Option<Object>,
}

impl Audio {
    /// A manager's word for an audio codec (`EAC3 Atmos`, `DTS-HD MA`). An empty word is none.
    pub fn read(word: &str) -> Option<Audio> {
        let word = word.trim();
        if word.is_empty() {
            return None;
        }
        let plain = |codec| Audio {
            codec,
            object: None,
        };
        let atmos = |codec| Audio {
            codec,
            object: Some(Object::Atmos),
        };
        let key = compact(word);
        Some(match key.as_str() {
            "truehdatmos" => atmos(AudioCodec::TrueHd),
            "truehd" | "mlp" => plain(AudioCodec::TrueHd),
            "eac3atmos" | "ddpatmos" | "dd+atmos" | "eac3joc" => atmos(AudioCodec::Eac3),
            "eac3" | "ec3" | "ddp" | "dd+" => plain(AudioCodec::Eac3),
            "ac3" | "dd" => plain(AudioCodec::Ac3),
            "dtsx" | "dtshdmadtsx" => Audio {
                codec: AudioCodec::DtsHdMa,
                object: Some(Object::DtsX),
            },
            "dtshdma" | "dtsma" => plain(AudioCodec::DtsHdMa),
            "dtshdhra" | "dtshd" => plain(AudioCodec::DtsHdHra),
            "dtses" => plain(AudioCodec::DtsEs),
            "dtsexpress" => plain(AudioCodec::DtsExpress),
            "dts" | "dts9624" => plain(AudioCodec::Dts),
            "aac" | "aaclc" => plain(AudioCodec::Aac),
            "heaac" | "heaacv2" => plain(AudioCodec::HeAac),
            "opus" => plain(AudioCodec::Opus),
            "flac" => plain(AudioCodec::Flac),
            "pcm" | "lpcm" => plain(AudioCodec::Pcm),
            k if k.starts_with("pcm") => plain(AudioCodec::Pcm),
            "alac" => plain(AudioCodec::Alac),
            "mp3" => plain(AudioCodec::Mp3),
            "mp2" => plain(AudioCodec::Mp2),
            "vorbis" => plain(AudioCodec::Vorbis),
            "wma" | "wmapro" | "wmav2" => plain(AudioCodec::Wma),
            _ => plain(AudioCodec::Other(word.to_string())),
        })
    }

    pub fn name(&self) -> String {
        let codec = match &self.codec {
            AudioCodec::TrueHd => "TrueHD",
            AudioCodec::Eac3 => "EAC3",
            AudioCodec::Ac3 => "AC3",
            AudioCodec::DtsHdMa => "DTS-HD MA",
            AudioCodec::DtsHdHra => "DTS-HD HRA",
            AudioCodec::DtsEs => "DTS-ES",
            AudioCodec::DtsExpress => "DTS Express",
            AudioCodec::Dts => "DTS",
            AudioCodec::Aac => "AAC",
            AudioCodec::HeAac => "HE-AAC",
            AudioCodec::Opus => "Opus",
            AudioCodec::Flac => "FLAC",
            AudioCodec::Pcm => "PCM",
            AudioCodec::Alac => "ALAC",
            AudioCodec::Mp3 => "MP3",
            AudioCodec::Mp2 => "MP2",
            AudioCodec::Vorbis => "Vorbis",
            AudioCodec::Wma => "WMA",
            AudioCodec::Other(word) => word,
        };
        match self.object {
            // DTS:X is named for its object format alone, as everywhere.
            Some(Object::DtsX) => "DTS:X".to_string(),
            Some(Object::Atmos) => format!("{codec} Atmos"),
            None => codec.to_string(),
        }
    }

    /// The other words a search finds this track by.
    pub fn words(&self) -> &'static [&'static str] {
        match (&self.codec, self.object) {
            (_, Some(Object::DtsX)) => &["dtsx", "dts-x"],
            (AudioCodec::Eac3, _) => &["e-ac-3", "ddp", "dd+"],
            (AudioCodec::Ac3, _) => &["ac-3", "dd"],
            (AudioCodec::DtsHdMa, _) => &["dts-ma"],
            (AudioCodec::Pcm, _) => &["lpcm"],
            _ => &[],
        }
    }
}

/// The channels of the main audio track: a layout (`5.1`, `2.0`), or a count the probe gave
/// without a layout (`8 ch`): which of its channels is the low one is not known, so no layout is
/// made up for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Channels {
    Layout { main: u8, low: u8 },
    Count(u16),
}

impl Channels {
    /// The managers' number: a layout written with its point (`5.1`, `5.0`, `2.0`), or a count
    /// (`2`, `8`). One or two channels are mono and stereo either way. Zero is no audio.
    pub fn read(text: &str) -> Option<Channels> {
        let t = text.trim();
        if let Some((main, low)) = t.split_once('.') {
            let main: u8 = main.parse().ok()?;
            let low: u8 = low.parse().ok()?;
            return (main > 0 && low < 10).then_some(Channels::Layout { main, low });
        }
        match t.parse::<u16>().ok()? {
            0 => None,
            1 => Some(Channels::Layout { main: 1, low: 0 }),
            2 => Some(Channels::Layout { main: 2, low: 0 }),
            n => Some(Channels::Count(n)),
        }
    }

    pub fn name(&self) -> String {
        match self {
            Channels::Layout { main, low } => format!("{main}.{low}"),
            Channels::Count(n) => format!("{n} ch"),
        }
    }
}

/// What a file is, each fact normalized. A fact the media info does not give is absent.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct Facts {
    pub video: Option<Video>,
    pub bit_depth: Option<u8>,
    pub range: Option<Range>,
    pub audio: Option<Audio>,
    pub channels: Option<Channels>,
    /// The audio tracks' languages as the manager names them, each once, in its order.
    pub languages: Vec<String>,
}

/// The names of a file's facts, as every page shows them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Names {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bit_depth: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub range: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channels: Option<String>,
}

impl Facts {
    /// The facts' names, the languages aside.
    pub fn names(&self) -> Names {
        Names {
            video: self.video.as_ref().map(|v| v.name().to_string()),
            bit_depth: self.bit_depth,
            range: self.range.as_ref().map(Range::name),
            audio: self.audio.as_ref().map(Audio::name),
            channels: self.channels.as_ref().map(Channels::name),
        }
    }

    /// No fact at all: a file the manager did not probe.
    pub fn is_empty(&self) -> bool {
        *self == Facts::default()
    }

    /// A Dolby Vision profile a probe of the file found. A file of no Dolby Vision is left as
    /// it is.
    pub fn with_dolby_vision_profile(mut self, p: u8) -> Facts {
        if let Some(Range::DolbyVision { profile, .. }) = self.range.as_mut() {
            *profile = Some(p);
        }
        self
    }
}

/// A manager's media info (`mediaInfo`: `videoCodec`, `videoBitDepth`, `videoDynamicRange`,
/// `videoDynamicRangeType`, `audioCodec`, `audioChannels`, `audioLanguages`), each field a
/// string or a number as the manager or a copy of its answer wrote it. Anything else is no fact.
pub fn read(info: &Value) -> Facts {
    let Some(m) = info.as_object() else {
        return Facts::default();
    };
    let text = |key: &str| -> String {
        match m.get(key) {
            Some(Value::String(s)) => s.trim().to_string(),
            // A number as written: 5.0 keeps its point, so it reads as a layout.
            Some(Value::Number(n)) => n.to_string(),
            _ => String::new(),
        }
    };
    let video = Video::read(&text("videoCodec"));
    // A manager writes an empty text for SDR. Without either field nobody read the range.
    let told = |key: &str| m.get(key).is_some_and(Value::is_string);
    let range = (told("videoDynamicRange") || told("videoDynamicRangeType"))
        .then(|| {
            Range::read(
                &text("videoDynamicRange"),
                &text("videoDynamicRangeType"),
                video.is_some(),
            )
        })
        .flatten();
    let mut languages: Vec<String> = Vec::new();
    for lang in text("audioLanguages").split(['/', ',']) {
        let lang = lang.trim().to_ascii_lowercase();
        if !lang.is_empty() && !languages.contains(&lang) {
            languages.push(lang);
        }
    }
    Facts {
        video,
        bit_depth: text("videoBitDepth").parse::<u8>().ok().filter(|d| *d > 0),
        range,
        audio: Audio::read(&text("audioCodec")),
        channels: Channels::read(&text("audioChannels")),
        languages,
    }
}

/// Every name a search finds by other words, with those words: `H.264` by `h264`, `x264` and
/// `avc`. A search matches a name's own words too; a name with no other words is left out.
pub fn words() -> Vec<(String, &'static [&'static str])> {
    let video = [
        Video::H264,
        Video::Hevc,
        Video::Av1,
        Video::Vc1,
        Video::Mpeg2,
        Video::Mpeg4Part2,
        Video::Vp9,
    ]
    .map(|v| (v.name().to_string(), v.words()));
    let dv = |base| Range::DolbyVision {
        profile: None,
        base,
    };
    let range = [
        Range::Sdr,
        Range::Hdr10,
        Range::Hdr10Plus,
        Range::Hlg,
        Range::Pq,
        Range::Hdr,
        dv(None),
        dv(Some(Base::Hdr10)),
        dv(Some(Base::Hdr10Plus)),
        dv(Some(Base::Hlg)),
        dv(Some(Base::Sdr)),
    ]
    .map(|r| (r.name(), r.words()));
    let plain = |codec| Audio {
        codec,
        object: None,
    };
    let audio = [
        Audio {
            codec: AudioCodec::TrueHd,
            object: Some(Object::Atmos),
        },
        plain(AudioCodec::TrueHd),
        Audio {
            codec: AudioCodec::Eac3,
            object: Some(Object::Atmos),
        },
        plain(AudioCodec::Eac3),
        plain(AudioCodec::Ac3),
        Audio {
            codec: AudioCodec::DtsHdMa,
            object: Some(Object::DtsX),
        },
        plain(AudioCodec::DtsHdMa),
        plain(AudioCodec::DtsHdHra),
        plain(AudioCodec::DtsEs),
        plain(AudioCodec::DtsExpress),
        plain(AudioCodec::Dts),
        plain(AudioCodec::Aac),
        plain(AudioCodec::HeAac),
        plain(AudioCodec::Opus),
        plain(AudioCodec::Flac),
        plain(AudioCodec::Pcm),
        plain(AudioCodec::Alac),
        plain(AudioCodec::Mp3),
        plain(AudioCodec::Mp2),
        plain(AudioCodec::Vorbis),
        plain(AudioCodec::Wma),
    ]
    .map(|a| (a.name(), a.words()));
    video
        .into_iter()
        .chain(range)
        .chain(audio)
        .filter(|(_, w)| !w.is_empty())
        .collect()
}

/// A word without case, spaces, points, dashes, colons or underscores: `DTS-HD MA` is `dtshdma`.
fn compact(word: &str) -> String {
    word.chars()
        .filter(|c| !matches!(c, ' ' | '.' | '-' | ':' | '_' | '/'))
        .flat_map(char::to_lowercase)
        .collect()
}

#[cfg(test)]
mod tests;
