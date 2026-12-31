//! What is in a video, as Singularr reads it from the file itself.
use crate::core::media::{self, MediaError, Probe, Stream};
use crate::import::examine;
use serde::{Deserialize, Serialize};
use singularr_core::tracks::{self, Text};
use singularr_platform::storage::tree;
use singularr_sdk::kinds::{ServerFile, SubtitleTrack, audio_layout};
use std::io::ErrorKind;
use std::path::Path;

/// The version of this reader: a file an older one read is read again.
pub const READER: i32 = 3;

/// Subtitles of text a step can read for a forced track, as ffprobe names them.
const READABLE: [&str; 5] = ["subrip", "srt", "mov_text", "webvtt", "text"];

/// A file's facts, in the words a media server's listing has them in ([`ServerFile`]).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Facts {
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub video_codec: Option<String>,
    pub bit_depth: Option<i64>,
    pub range: Option<String>,
    pub audio_codec: Option<String>,
    pub audio_profile: Option<String>,
    pub audio_channels: Option<i32>,
    pub audio_layout: Option<String>,
    pub audio_languages: Vec<String>,
    /// The languages of the tracks that are no commentary or description.
    pub main_audio_languages: Option<Vec<String>>,
    pub main_audio: Option<Vec<(String, Option<String>)>>,
    /// A language may have a forced track that is not marked as one.
    pub unmarked_forced: Option<bool>,
    /// The language of the audio track that plays by default: the one flagged so, else the first.
    pub default_audio_language: Option<String>,
    pub subtitles: Vec<SubtitleTrack>,
    /// kbit/s.
    pub bitrate: Option<i64>,
    pub duration_ms: Option<i64>,
    pub frame_rate: Option<String>,
    /// The title written inside the file. It may name an edition the file's name leaves out.
    pub title: Option<String>,
}

/// Why a file gave no facts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unread {
    /// The file itself: it stays so until it changes.
    File(String),
    /// The machine: another try may read it.
    Later(String),
}

/// Read a file below a library's folder. A link is followed as [`tree::held`] says.
pub async fn read(root: &Path, relative: &str) -> Result<Facts, Unread> {
    let (at, below) = (root.to_path_buf(), relative.to_string());
    let opened = tokio::task::spawn_blocking(move || tree::held::open(&at, &below))
        .await
        .map_err(|e| Unread::Later(e.to_string()))?;
    let file = opened.map_err(|e| match e.kind() {
        // A link that leads to no file stays so until it leads to one.
        ErrorKind::InvalidData => Unread::File(e.to_string()),
        _ => Unread::Later(format!("It cannot be opened: {e}")),
    })?;
    let path = root.join(relative);
    let probe = examine::probe(&file, &path).await.map_err(why)?;
    let video = probe
        .primary_video()
        .ok_or_else(|| Unread::File("It has no picture".into()))?;
    // HDR10+ is said in the frames alone.
    let plus = video.color_transfer.as_deref() == Some("smpte2084")
        && media::first_frame_says(&file, "SMPTE2094-40")
            .await
            .unwrap_or(false);
    of(&probe, plus).ok_or_else(|| Unread::File("It has no picture".into()))
}

fn why(e: MediaError) -> Unread {
    match e {
        MediaError::Failed { message, .. } => Unread::File(said(&message)),
        MediaError::Container(_) | MediaError::Unreadable(_) => Unread::File(e.to_string()),
        MediaError::TimedOut { .. } => Unread::Later("It took too long to read".into()),
        other => Unread::Later(other.to_string()),
    }
}

/// What ffprobe said of a file, without the descriptor it read from, and in plain words where it
/// means that the file is no whole video.
fn said(message: &str) -> String {
    let last = message.trim().lines().last().unwrap_or("").trim();
    let words = match last.split_once("/proc/self/fd/") {
        Some((_, rest)) => rest.split_once(": ").map_or(last, |(_, words)| words),
        None => last,
    };
    match words {
        "Invalid data found when processing input" => "Damaged, or not a video".into(),
        "End of file" => "The file ends too early".into(),
        "" => "It cannot be read".into(),
        other => other.into(),
    }
}

/// The facts of a probe; none without a picture. `plus`: its frames carry HDR10+.
pub fn of(probe: &Probe, plus: bool) -> Option<Facts> {
    let video = probe.primary_video()?;
    let of_kind = |kind: &'static str| {
        probe
            .streams
            .iter()
            .filter(move |s| s.codec_type.as_deref() == Some(kind))
    };
    let audio = of_kind("audio")
        .find(|s| flag(s, "default"))
        .or_else(|| of_kind("audio").next());
    let (mut audio_languages, mut main_audio_languages) = (Vec::new(), Vec::new());
    for s in of_kind("audio") {
        let Some(language) = language(s) else {
            continue;
        };
        if !aside(s) && !main_audio_languages.contains(&language) {
            main_audio_languages.push(language.clone());
        }
        if !audio_languages.contains(&language) {
            audio_languages.push(language);
        }
    }
    let mut main_audio = Vec::new();
    for s in of_kind("audio").filter(|s| !aside(s)) {
        if let Some(codec) = &s.codec_name {
            let one = (codec.clone(), s.profile.clone());
            if !main_audio.contains(&one) {
                main_audio.push(one);
            }
        }
    }
    let spoken: Vec<String> = of_kind("subtitle")
        .map(|s| language(s).unwrap_or_default())
        .collect();
    let texts: Vec<Text<'_>> = of_kind("subtitle")
        .zip(&spoken)
        .filter(|(s, _)| {
            s.codec_name
                .as_deref()
                .is_some_and(|c| READABLE.contains(&c))
        })
        .map(|(s, language)| Text {
            language,
            name: named(s, "title"),
            forced: flag(s, "forced"),
            hearing: flag(s, "hearing_impaired"),
            cues: ["NUMBER_OF_FRAMES", "NUMBER_OF_FRAMES-eng"]
                .iter()
                .find_map(|key| named(s, key).trim().parse().ok()),
        })
        .collect();
    let seconds = probe
        .format
        .seconds()
        .or_else(|| video.duration.as_deref()?.parse().ok())
        .filter(|s: &f64| s.is_finite() && *s > 0.0);
    Some(Facts {
        width: video.width.map(i64::from),
        height: video.height.map(i64::from),
        video_codec: video.codec_name.clone(),
        bit_depth: video.pix_fmt.as_deref().map(depth),
        range: Some(range(video, plus)),
        audio_codec: audio.and_then(|a| a.codec_name.clone()),
        audio_profile: audio.and_then(|a| a.profile.clone()),
        audio_channels: audio
            .and_then(|a| a.channels)
            .filter(|n| *n > 0)
            .and_then(|n| i32::try_from(n).ok()),
        audio_layout: audio
            .and_then(|a| a.channel_layout.as_deref())
            .and_then(audio_layout),
        audio_languages,
        main_audio_languages: Some(main_audio_languages),
        main_audio: Some(main_audio),
        unmarked_forced: Some(tracks::unmarked_forced(&texts)),
        default_audio_language: audio.and_then(language),
        subtitles: of_kind("subtitle")
            .map(|s| SubtitleTrack {
                language: language(s),
                codec: s.codec_name.clone().map(subtitle_codec),
                external: Some(false),
                forced: Some(flag(s, "forced")),
            })
            .collect(),
        bitrate: probe
            .format
            .bit_rate
            .as_deref()
            .and_then(|b| b.parse::<i64>().ok())
            .map(|b| b / 1000)
            .filter(|b| *b > 0),
        duration_ms: seconds.map(|s| (s * 1000.0) as i64),
        frame_rate: video.avg_frame_rate.clone().filter(|r| r != "0/0"),
        title: ["title", "TITLE"]
            .iter()
            .find_map(|key| probe.format.tags.get(*key))
            .map(|t| t.trim())
            .filter(|t| !t.is_empty() && t.len() <= 1024)
            .map(str::to_owned),
    })
}

fn flag(s: &Stream, name: &str) -> bool {
    s.disposition.get(name) == Some(&1)
}

/// What a tag of a stream says, whatever case its key is in. Empty: nothing.
fn named<'s>(s: &'s Stream, key: &str) -> &'s str {
    s.tags
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map_or("", |(_, v)| v.as_str())
}

/// Sound beside the film's own: a commentary or a description.
fn aside(s: &Stream) -> bool {
    tracks::ASIDE_FLAGS.iter().any(|f| flag(s, f))
        || tracks::aside(&format!(
            "{} {}",
            named(s, "title"),
            named(s, "handler_name")
        ))
}

/// A stream's language as the file writes it: a code of two or three letters, or one with a region.
fn language(s: &Stream) -> Option<String> {
    let tag = s.tags.get("language").or_else(|| s.tags.get("LANGUAGE"))?;
    let tag = tag.trim().to_ascii_lowercase();
    ((2..=12).contains(&tag.len())
        && tag != "und"
        && tag.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
    .then_some(tag)
}

/// The words the media servers and the managers use.
fn subtitle_codec(codec: String) -> String {
    match codec.as_str() {
        "subrip" => "srt".into(),
        "hdmv_pgs_subtitle" => "pgs".into(),
        "dvd_subtitle" => "vobsub".into(),
        "webvtt" => "vtt".into(),
        _ => codec,
    }
}

/// `yuv420p10le` has ten bits.
fn depth(pix_fmt: &str) -> i64 {
    let digits = |after: &str| {
        pix_fmt
            .rsplit_once(after)
            .map(|(_, rest)| {
                rest.chars()
                    .take_while(char::is_ascii_digit)
                    .collect::<String>()
            })
            .and_then(|n| n.parse::<i64>().ok())
            .filter(|n| (9..=16).contains(n))
    };
    // `p010le` is the packed form of ten bits.
    digits("p0").or_else(|| digits("p")).unwrap_or(8)
}

/// The dynamic range in the managers' words: `DV HDR10`, `HDR10Plus`, `HLG`, and empty for SDR.
fn range(video: &Stream, plus: bool) -> String {
    let base = match video.color_transfer.as_deref() {
        Some("smpte2084") if plus => "HDR10Plus",
        Some("smpte2084") => "HDR10",
        Some("arib-std-b67") => "HLG",
        _ => "",
    };
    let Some(vision) = video
        .side_data_list
        .iter()
        .find(|d| d["side_data_type"].as_str() == Some("DOVI configuration record"))
    else {
        return base.to_string();
    };
    // What a player without Dolby Vision shows of it.
    let base = match vision["dv_bl_signal_compatibility_id"].as_i64() {
        Some(1 | 6) if base.is_empty() => "HDR10",
        Some(2) => "SDR",
        Some(4) => "HLG",
        Some(0) => "",
        _ => base,
    };
    format!("DV {base}").trim_end().to_string()
}

impl Facts {
    /// Add them to the file, with the subtitle files beside it.
    pub fn onto(self, f: &mut ServerFile, beside: Vec<SubtitleTrack>) {
        f.width = self.width;
        f.height = self.height;
        f.video_codec = self.video_codec;
        f.bit_depth = self.bit_depth;
        f.range = self.range;
        f.audio_codec = self.audio_codec;
        f.audio_profile = self.audio_profile;
        f.audio_channels = self.audio_channels;
        f.audio_layout = self.audio_layout;
        f.audio_languages = self.audio_languages;
        f.main_audio_languages = self.main_audio_languages;
        f.main_audio = self.main_audio;
        f.unmarked_forced = self.unmarked_forced;
        f.default_audio_language = self.default_audio_language;
        f.bitrate = self.bitrate;
        f.duration_ms = self.duration_ms;
        f.frame_rate = self.frame_rate;
        f.title_tag = self.title;
        let mut tracks = self.subtitles;
        tracks.extend(beside);
        f.subtitle_languages = Vec::new();
        for language in tracks.iter().filter_map(|t| t.language.clone()) {
            if !f.subtitle_languages.contains(&language) {
                f.subtitle_languages.push(language);
            }
        }
        f.subtitle_tracks = Some(tracks);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn probe(video: serde_json::Value) -> Probe {
        serde_json::from_value(json!({
            "format": {"format_name": "matroska,webm", "duration": "7265.5", "bit_rate": "9500400"},
            "streams": [
                video,
                {"index": 1, "codec_type": "audio", "codec_name": "ac3", "channels": 2,
                 "channel_layout": "stereo", "tags": {"language": "ger"}},
                {"index": 2, "codec_type": "audio", "codec_name": "truehd", "channels": 8,
                 "profile": "Dolby TrueHD + Dolby Atmos", "channel_layout": "7.1",
                 "disposition": {"default": 1}, "tags": {"language": "eng"}},
                {"index": 3, "codec_type": "subtitle", "codec_name": "subrip",
                 "disposition": {"forced": 1}, "tags": {"language": "eng"}},
                {"index": 4, "codec_type": "subtitle", "codec_name": "hdmv_pgs_subtitle"}
            ]
        }))
        .unwrap()
    }

    fn video(change: serde_json::Value) -> serde_json::Value {
        let mut v = json!({"index": 0, "codec_type": "video", "codec_name": "hevc", "width": 3840,
            "height": 1600, "pix_fmt": "yuv420p10le", "color_transfer": "smpte2084",
            "avg_frame_rate": "24000/1001"});
        v.as_object_mut()
            .unwrap()
            .extend(change.as_object().unwrap().clone());
        v
    }

    #[test]
    fn a_probe_reads_in_the_words_of_a_listing() {
        let facts = of(&probe(video(json!({}))), false).unwrap();
        assert_eq!((facts.width, facts.height), (Some(3840), Some(1600)));
        assert_eq!(facts.bit_depth, Some(10));
        assert_eq!(facts.range.as_deref(), Some("HDR10"));
        // The default track is the main one.
        assert_eq!(facts.audio_codec.as_deref(), Some("truehd"));
        assert_eq!(facts.audio_layout.as_deref(), Some("7.1"));
        assert_eq!(facts.audio_languages, ["ger", "eng"]);
        assert_eq!(
            (facts.bitrate, facts.duration_ms),
            (Some(9500), Some(7_265_500))
        );
        let kept: Facts = serde_json::from_value(serde_json::to_value(&facts).unwrap()).unwrap();
        assert_eq!(kept, facts);
        let mut f = ServerFile {
            path: "/library/Orbit (2019)/Orbit (2019).mkv".into(),
            container: Some("mkv".into()),
            ..ServerFile::default()
        };
        facts.onto(
            &mut f,
            vec![SubtitleTrack {
                language: Some("de".into()),
                codec: Some("srt".into()),
                external: Some(true),
                forced: Some(false),
            }],
        );
        let info = crate::catalog::server_files::media_info(&f).unwrap();
        assert_eq!(info["audioCodec"], "truehd Atmos");
        assert_eq!(info["audioChannels"], 7.1);
        assert_eq!(info["audioLanguages"], "German/English");
        assert_eq!(info["defaultAudioLanguage"], "English");
        assert_eq!(info["subtitles"], "English/German");
        assert_eq!(info["videoDynamicRangeType"], "HDR10");
        let tracks = info["subtitleTracks"].as_array().unwrap();
        assert_eq!(tracks.len(), 3);
        assert_eq!(tracks[0]["forced"], true);
        assert_eq!(tracks[1]["codec"], "pgs");
        assert_eq!(tracks[2]["language"], "German");
    }

    #[test]
    fn a_commentary_is_no_dub_and_a_small_track_may_be_a_forced_one() {
        let read = |streams: serde_json::Value| {
            let mut all = vec![video(json!({}))];
            all.extend(streams.as_array().unwrap().iter().cloned());
            of(
                &serde_json::from_value(
                    json!({"format": {"format_name": "matroska"}, "streams": all}),
                )
                .unwrap(),
                false,
            )
            .unwrap()
        };
        let sound = |language: &str, title: &str| {
            json!({"index": 1, "codec_type": "audio", "codec_name": "aac",
                   "tags": {"language": language, "title": title}})
        };
        let facts = read(json!([
            sound("eng", ""),
            sound("fre", "VFF"),
            sound("ger", "Kommentar (Director)")
        ]));
        assert_eq!(facts.audio_languages, ["eng", "fre", "ger"]);
        assert_eq!(facts.main_audio_languages.unwrap(), ["eng", "fre"]);
        assert_eq!(facts.unmarked_forced, Some(false));
        let text = |codec: &str, cues: &str| {
            json!({"index": 2, "codec_type": "subtitle", "codec_name": codec,
                   "tags": {"language": "eng", "NUMBER_OF_FRAMES-eng": cues}})
        };
        let small = read(json!([text("subrip", "900"), text("subrip", "31")]));
        assert_eq!(small.unmarked_forced, Some(true));
        // Pictures are not read for it.
        let images = read(json!([
            text("subrip", "900"),
            text("hdmv_pgs_subtitle", "31")
        ]));
        assert_eq!(images.unmarked_forced, Some(false));
        let mut f = ServerFile::default();
        small.onto(&mut f, Vec::new());
        let info = crate::catalog::server_files::media_info(&f).unwrap();
        assert_eq!(info["unmarkedForced"], true);
        assert_eq!(info["mainAudioLanguages"], "");
    }

    #[test]
    fn what_ffprobe_says_of_a_file_is_said_in_plain_words() {
        for (message, says) in [
            (
                "file:/proc/self/fd/0: Invalid data found when processing input",
                "Damaged, or not a video",
            ),
            (
                "[matroska @ 0x5] EBML header parsing failed\nfile:/proc/self/fd/12: End of file\n",
                "The file ends too early",
            ),
            (
                "file:/proc/self/fd/0: Input/output error",
                "Input/output error",
            ),
            ("moov atom not found", "moov atom not found"),
            ("", "It cannot be read"),
        ] {
            assert_eq!(said(message), says, "{message}");
        }
    }

    #[test]
    fn a_range_says_what_a_player_shows() {
        let vision = |compatible: i64| {
            json!({"side_data_list": [{"side_data_type": "DOVI configuration record",
                "dv_profile": 8, "dv_bl_signal_compatibility_id": compatible}]})
        };
        let mut sdr_base = vision(2);
        sdr_base["color_transfer"] = json!("bt709");
        for (change, plus, says) in [
            (
                json!({"color_transfer": "bt709", "pix_fmt": "yuv420p"}),
                false,
                "",
            ),
            (json!({"color_transfer": null}), false, ""),
            (json!({}), true, "HDR10Plus"),
            (json!({"color_transfer": "arib-std-b67"}), false, "HLG"),
            (vision(1), false, "DV HDR10"),
            (vision(1), true, "DV HDR10Plus"),
            (vision(0), false, "DV"),
            (sdr_base, false, "DV SDR"),
        ] {
            let facts = of(&probe(video(change.clone())), plus).unwrap();
            assert_eq!(facts.range.as_deref(), Some(says), "{change}");
        }
    }

    #[test]
    fn a_picture_format_says_its_depth() {
        for (format, bits) in [
            ("yuv420p", 8),
            ("yuv420p10le", 10),
            ("yuv422p12le", 12),
            ("p010le", 10),
            ("nv12", 8),
            ("yuvj420p", 8),
        ] {
            assert_eq!(depth(format), bits, "{format}");
        }
    }

    #[test]
    fn a_file_without_a_picture_gives_nothing() {
        let sound = json!({"index": 0, "codec_type": "audio", "codec_name": "aac"});
        assert!(of(&probe(sound), false).is_none());
    }
}
