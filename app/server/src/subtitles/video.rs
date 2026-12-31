//! What a video is and which subtitles it has: read from the file itself, and from the files
//! beside it.
use super::schedule::{EMBEDDED_ANY, EMBEDDED_TEXT, FULL, SDH, Want};
use crate::api::metadata::subtitles::{self as beside, Video as Listed};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use singularr_core::flow::languages::shortest;
use singularr_platform::media::{Probe, Stream, sound, text};
use singularr_platform::storage::tree;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

pub const CHANGED: &str = "The video changed or is gone";
pub const UNREADABLE: &str = "The video could not be read";
pub const NO_FOLDER: &str = "Its folder could not be read";
pub const NO_SOUND: &str = "Its sound could not be read";
pub const NO_TEXT: &str = "Its subtitles could not be read";

/// A subtitle a video has: inside it, or a file beside it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Track {
    /// `en`, or `pt-BR`. None: it names none.
    pub language: Option<String>,
    pub forced: bool,
    pub sdh: bool,
    /// Text, not pictures.
    pub text: bool,
    /// A file of its own.
    pub file: bool,
}

/// A subtitle of a video whose text can be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Text {
    /// `en`, or `pt-BR`.
    pub language: String,
    pub sdh: bool,
    pub at: At,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum At {
    /// The track with this number in the video.
    Inside(u32),
    /// The file at this path.
    Beside(String),
}

/// A video as it was read.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Known {
    pub seconds: Option<f64>,
    pub fps: Option<f64>,
    /// OpenSubtitles' hash of the file. None: it is too small for one.
    pub hash: Option<String>,
    /// The language of its dialogue, as its track names it.
    pub spoken: Option<String>,
    pub tracks: Vec<Track>,
}

/// The library's videos, read by their paths.
#[async_trait]
pub trait Videos: Send + Sync {
    /// The video at this path while it has this size, or why it cannot be read.
    async fn read(&self, path: &str, bytes: i64) -> Result<Known, &'static str>;
    /// Whether it is still there with this size.
    async fn stands(&self, path: &str, bytes: i64) -> bool;
    /// The sound of its dialogue.
    async fn heard(&self, path: &str, bytes: i64) -> Result<Heard, &'static str>;
    /// The speech of a stretch of its dialogue, in seconds: 16 bits, one channel,
    /// [`SPEECH_RATE`](singularr_platform::media::sound::SPEECH_RATE) samples a second.
    async fn speech(
        &self,
        path: &str,
        bytes: i64,
        from: f64,
        seconds: f64,
    ) -> Result<Vec<u8>, &'static str>;
    /// The text subtitles with its whole dialogue, inside it and beside it, that name a language.
    async fn texts(&self, path: &str, bytes: i64) -> Result<Vec<Text>, &'static str>;
    /// One of them, as SubRip or WebVTT.
    async fn text(&self, path: &str, bytes: i64, at: &At) -> Result<String, &'static str>;
}

/// The sound of a video's dialogue.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Heard {
    /// How loud its voices are, in decibels: one level for every
    /// [`STEP`](singularr_core::timing::STEP).
    pub levels: Vec<f32>,
    /// The language its track names.
    pub language: Option<String>,
}

/// The libraries' folders on this host.
#[derive(Debug, Clone, Default)]
pub struct Disk {
    pub roots: Vec<String>,
}

impl Disk {
    pub fn of(config: &crate::core::config::Config) -> Disk {
        let storage = &config.native_storage;
        let roots = [&storage.movies, &storage.shows];
        Disk {
            roots: roots.into_iter().flatten().cloned().collect(),
        }
    }

    fn below<'a>(&'a self, path: &'a str) -> Option<(&'a str, &'a str)> {
        self.roots
            .iter()
            .map(|r| r.trim_end_matches('/'))
            .filter_map(|r| Some((r, path.strip_prefix(r)?.strip_prefix('/')?)))
            .max_by_key(|(root, _)| root.len())
    }

    async fn open(&self, path: &str, bytes: i64) -> Option<File> {
        let (root, below) = self.below(path)?;
        let (root, below) = (root.to_string(), below.to_string());
        tokio::task::spawn_blocking(move || {
            let file = tree::held::open(Path::new(&root), &below).ok()?;
            let meta = file.metadata().ok()?;
            (meta.is_file() && i64::try_from(meta.len()) == Ok(bytes)).then_some(file)
        })
        .await
        .ok()?
    }
}

#[async_trait]
impl Videos for Disk {
    async fn read(&self, path: &str, bytes: i64) -> Result<Known, &'static str> {
        let file = self.open(path, bytes).await.ok_or(CHANGED)?;
        let mut copy = file.try_clone().map_err(|_| UNREADABLE)?;
        let hash = tokio::task::spawn_blocking(move || hash(&mut copy, bytes.unsigned_abs()))
            .await
            .map_err(|_| UNREADABLE)?
            .map_err(|_| UNREADABLE)?;
        let probe = probe(file).await.ok_or(UNREADABLE)?;
        let (root, _) = self.below(path).ok_or(CHANGED)?;
        let listed = Listed {
            path: path.to_string(),
            size: bytes,
            print: None,
        };
        let files = beside::inspect(&[root.to_string()], vec![listed])
            .await
            .remove(path)
            .and_then(|scan| scan.tracks)
            .ok_or(NO_FOLDER)?;
        let mut known = facts(&probe);
        known.hash = hash;
        known.tracks.extend(files.into_iter().map(|f| Track {
            language: f.language.as_deref().and_then(tag),
            forced: f.forced,
            sdh: f.sdh,
            text: !matches!(f.codec.as_str(), "sub" | "sup"),
            file: true,
        }));
        Ok(known)
    }

    async fn stands(&self, path: &str, bytes: i64) -> bool {
        self.open(path, bytes).await.is_some()
    }

    async fn heard(&self, path: &str, bytes: i64) -> Result<Heard, &'static str> {
        let (file, track) = self.dialogue(path, bytes).await?;
        let levels = sound::loudness(file, &track).await.map_err(|e| {
            tracing::warn!(error = %e, "the sound of a video was not read");
            NO_SOUND
        })?;
        Ok(Heard {
            levels,
            language: sound::language(&track).and_then(tag),
        })
    }

    async fn speech(
        &self,
        path: &str,
        bytes: i64,
        from: f64,
        seconds: f64,
    ) -> Result<Vec<u8>, &'static str> {
        let (file, track) = self.dialogue(path, bytes).await?;
        sound::speech(file, &track, from, seconds)
            .await
            .map_err(|e| {
                tracing::warn!(error = %e, "the speech of a video was not read");
                NO_SOUND
            })
    }

    async fn texts(&self, path: &str, bytes: i64) -> Result<Vec<Text>, &'static str> {
        let file = self.open(path, bytes).await.ok_or(CHANGED)?;
        let probe = probe(file).await.ok_or(UNREADABLE)?;
        let (root, below) = self.below(path).ok_or(CHANGED)?;
        let (at, below) = (root.to_string(), below.to_string());
        let files = tokio::task::spawn_blocking(move || beside::files(Path::new(&at), &below));
        let files = files.await.ok().flatten().ok_or(NO_FOLDER)?;
        let inside = probe.streams.iter().filter_map(|s| {
            let t = inside(s).filter(|t| t.text && !t.forced)?;
            Some(Text {
                language: t.language?,
                sdh: t.sdh,
                at: At::Inside(s.index),
            })
        });
        let files = files.into_iter().filter_map(|(file, t)| {
            (!t.forced && matches!(t.codec.as_str(), "srt" | "vtt")).then_some(())?;
            Some(Text {
                language: t.language.as_deref().and_then(tag)?,
                sdh: t.sdh,
                at: At::Beside(format!("{root}/{file}")),
            })
        });
        Ok(files.chain(inside).collect())
    }

    async fn text(&self, path: &str, bytes: i64, at: &At) -> Result<String, &'static str> {
        let content = match at {
            At::Inside(index) => {
                let file = self.open(path, bytes).await.ok_or(CHANGED)?;
                text::text(file, *index).await.map_err(|e| {
                    tracing::warn!(error = %e, "a subtitle inside a video was not read");
                    NO_TEXT
                })?
            }
            At::Beside(file) => {
                let (root, below) = self.below(file).ok_or(NO_TEXT)?;
                let content = crate::import::subtitles::read(root, below).await;
                crate::import::subtitles::utf8(content.map_err(|_| NO_TEXT)?)
            }
        };
        // Another encoding is not guessed at: the wrong one would be translated as it reads.
        String::from_utf8(content).map_err(|_| NO_TEXT)
    }
}

impl Disk {
    /// A video and the track of its dialogue.
    async fn dialogue(&self, path: &str, bytes: i64) -> Result<(File, Stream), &'static str> {
        let file = self.open(path, bytes).await.ok_or(CHANGED)?;
        let copy = file.try_clone().map_err(|_| UNREADABLE)?;
        let probe = probe(copy).await.ok_or(UNREADABLE)?;
        let track = sound::dialogue(&probe).cloned().ok_or(NO_SOUND)?;
        Ok((file, track))
    }
}

#[cfg(target_os = "linux")]
pub(crate) async fn probe(file: File) -> Option<Probe> {
    singularr_platform::media::probe_untrusted(file).await.ok()
}

#[cfg(not(target_os = "linux"))]
pub(crate) async fn probe(_: File) -> Option<Probe> {
    None
}

/// A language's code as this program writes it: `en`, `pt-BR`. None where it names no one language:
/// undetermined, uncoded or several.
fn tag(code: &str) -> Option<String> {
    let (own, region) = code.split_once(['-', '_']).unwrap_or((code, ""));
    let own = shortest(&own.to_ascii_lowercase())
        .filter(|own| !matches!(own.as_str(), "und" | "mis" | "mul"))?;
    Some(if region.len() == 2 {
        format!("{own}-{}", region.to_ascii_uppercase())
    } else {
        own
    })
}

/// The length, the frame rate and the subtitles inside a video. A commentary's do not count.
pub fn facts(probe: &Probe) -> Known {
    let fps = probe.primary_video().and_then(|v| {
        let (n, d) = v.avg_frame_rate.as_deref()?.split_once('/')?;
        let rate = n.parse::<f64>().ok()? / d.parse::<f64>().ok()?;
        (10.0..=120.0).contains(&rate).then_some(rate)
    });
    Known {
        seconds: probe.format.seconds().filter(|s| *s > 0.0),
        fps,
        hash: None,
        spoken: sound::dialogue(probe)
            .and_then(sound::language)
            .and_then(tag),
        tracks: probe.streams.iter().filter_map(inside).collect(),
    }
}

/// None: the stream is no subtitle, or a commentary's.
fn inside(s: &Stream) -> Option<Track> {
    if s.codec_type.as_deref() != Some("subtitle") {
        return None;
    }
    let of = |key: &str| {
        s.tags
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.to_lowercase())
    };
    let title = of("title").unwrap_or_default();
    let word = |w: &str| title.split(|c: char| !c.is_alphanumeric()).any(|t| t == w);
    let set = |flag: &str| s.disposition.get(flag).is_some_and(|v| *v == 1);
    if set("comment") || word("commentary") {
        return None;
    }
    let mut language = of("language").as_deref().and_then(tag);
    if language.as_deref() == Some("pt") && (word("brazil") || word("brazilian") || word("brasil"))
    {
        language = Some("pt-BR".to_string());
    }
    Some(Track {
        language,
        forced: set("forced") || word("forced") || word("foreign"),
        sdh: set("hearing_impaired") || word("sdh") || word("cc") || word("hearing"),
        text: !matches!(
            s.codec_name.as_deref(),
            Some("hdmv_pgs_subtitle" | "dvd_subtitle" | "dvb_subtitle" | "xsub")
        ),
        file: false,
    })
}

const BLOCK: u64 = 64 * 1024;

/// OpenSubtitles' hash: the size and the 64-bit words of the first and the last 64 KiB, added up.
fn hash(file: &mut File, bytes: u64) -> std::io::Result<Option<String>> {
    if bytes < BLOCK * 2 {
        return Ok(None);
    }
    let mut total = bytes;
    for at in [0, bytes - BLOCK] {
        file.seek(SeekFrom::Start(at))?;
        let mut block = vec![0; BLOCK as usize];
        file.read_exact(&mut block)?;
        for word in block.as_chunks::<8>().0 {
            total = total.wrapping_add(u64::from_le_bytes(*word));
        }
    }
    file.seek(SeekFrom::Start(0))?;
    Ok(Some(format!("{total:016x}")))
}

/// Whether a language is the wanted one: `en` takes every region's, `pt-BR` its own. None: the track
/// does not say which region's it is.
pub fn speaks(track: &str, wanted: &str) -> Option<bool> {
    if track.eq_ignore_ascii_case(wanted) {
        return Some(true);
    }
    let own = |l: &str| l.split('-').next().unwrap_or_default().to_ascii_lowercase();
    if own(track) != own(wanted) {
        return Some(false);
    }
    match (track.contains('-'), wanted.contains('-')) {
        (_, false) => Some(true),
        (true, true) => Some(false),
        (false, true) => None,
    }
}

/// Whether the tracks hold a wanted subtitle. None: one of them may be it.
pub fn holds(tracks: &[Track], want: &Want, embedded: &str) -> Option<bool> {
    let mut unclear = false;
    let counted = tracks
        .iter()
        .filter(|t| t.file || embedded == EMBEDDED_ANY || embedded == EMBEDDED_TEXT && t.text);
    for t in counted {
        let fits = match want.form.as_str() {
            FULL => !t.forced,
            SDH => !t.forced && t.sdh,
            _ => t.forced,
        };
        if !fits {
            continue;
        }
        match t.language.as_deref().map(|l| speaks(l, &want.language)) {
            Some(Some(true)) => return Some(true),
            Some(Some(false)) => {}
            Some(None) | None => unclear = true,
        }
    }
    (!unclear).then_some(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::subtitles::schedule::{EMBEDDED_NONE, FORCED};
    use serde_json::json;
    use std::io::Write;

    fn want(language: &str, form: &str) -> Want {
        Want {
            language: language.into(),
            form: form.into(),
        }
    }

    fn track(language: Option<&str>) -> Track {
        Track {
            language: language.map(str::to_string),
            text: true,
            ..Track::default()
        }
    }

    #[test]
    fn the_tracks_inside_a_video_are_read_with_their_use() {
        let sub = |codec: &str, language: &str, title: &str, flags: serde_json::Value| {
            json!({"index":2,"codec_type":"subtitle","codec_name":codec,"disposition":flags,
                   "tags":{"language":language,"title":title}})
        };
        let probe: Probe = serde_json::from_value(json!({
            "format":{"format_name":"matroska,webm","duration":"7200.5"},
            "streams":[
                {"index":0,"codec_type":"video","avg_frame_rate":"24000/1001"},
                {"index":1,"codec_type":"audio","tags":{"language":"eng"}},
                sub("subrip", "eng", "SDH", json!({})),
                sub("hdmv_pgs_subtitle", "por", "Brazilian Portuguese", json!({})),
                sub("ass", "ger", "", json!({"forced":1})),
                sub("subrip", "und", "", json!({})),
                sub("subrip", "eng", "Director's Commentary", json!({})),
            ]
        }))
        .unwrap();
        let known = facts(&probe);
        assert_eq!(known.seconds, Some(7200.5));
        assert!((known.fps.unwrap() - 23.976).abs() < 0.001);
        assert_eq!(known.spoken.as_deref(), Some("en"));
        let read: Vec<_> = known
            .tracks
            .iter()
            .map(|t| (t.language.as_deref(), t.forced, t.sdh, t.text))
            .collect();
        assert_eq!(
            read,
            [
                (Some("en"), false, true, true),
                (Some("pt-BR"), false, false, false),
                (Some("de"), true, false, true),
                (None, false, false, true),
            ]
        );
    }

    #[test]
    fn a_want_is_held_missing_or_not_known() {
        let en = track(Some("en"));
        let sdh = Track {
            sdh: true,
            ..en.clone()
        };
        let forced = Track {
            forced: true,
            ..en.clone()
        };
        let any = |t: &[Track], w: &Want| holds(t, w, EMBEDDED_ANY);
        assert_eq!(any(&[], &want("en", FULL)), Some(false));
        assert_eq!(
            any(std::slice::from_ref(&en), &want("en", FULL)),
            Some(true)
        );
        assert_eq!(
            any(std::slice::from_ref(&sdh), &want("en", FULL)),
            Some(true)
        );
        assert_eq!(
            any(std::slice::from_ref(&en), &want("en", SDH)),
            Some(false)
        );
        assert_eq!(
            any(std::slice::from_ref(&forced), &want("en", FULL)),
            Some(false)
        );
        assert_eq!(any(&[en.clone(), forced], &want("en", FORCED)), Some(true));
        assert_eq!(any(&[track(Some("fr"))], &want("en", FULL)), Some(false));
        // One without a language may be it, unless another one is.
        assert_eq!(any(&[track(None)], &want("en", FULL)), None);
        assert_eq!(
            any(&[track(None), en.clone()], &want("en", FULL)),
            Some(true)
        );
        // Regions.
        assert_eq!(any(&[track(Some("pt-BR"))], &want("pt", FULL)), Some(true));
        assert_eq!(
            any(&[track(Some("pt-PT"))], &want("pt-BR", FULL)),
            Some(false)
        );
        assert_eq!(any(&[track(Some("pt"))], &want("pt-BR", FULL)), None);
        // What is inside counts as the owner says. A file beside it always does.
        let picture = Track {
            text: false,
            ..en.clone()
        };
        assert_eq!(
            holds(
                std::slice::from_ref(&picture),
                &want("en", FULL),
                EMBEDDED_TEXT
            ),
            Some(false)
        );
        assert_eq!(
            holds(std::slice::from_ref(&en), &want("en", FULL), EMBEDDED_TEXT),
            Some(true)
        );
        assert_eq!(
            holds(std::slice::from_ref(&en), &want("en", FULL), EMBEDDED_NONE),
            Some(false)
        );
        let file = Track { file: true, ..en };
        assert_eq!(holds(&[file], &want("en", FULL), EMBEDDED_NONE), Some(true));
    }

    fn folder(name: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("{name}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&path).unwrap();
        path
    }

    #[test]
    fn the_hash_adds_up_the_size_and_both_ends() {
        let folder = folder("subtitle-hash");
        let path = folder.join("a.mkv");
        let size = BLOCK * 3;
        let mut content = vec![0u8; size as usize];
        content[0] = 1;
        content[BLOCK as usize + 5] = 9;
        content[size as usize - 8] = 2;
        File::create(&path).unwrap().write_all(&content).unwrap();
        let mut file = File::open(&path).unwrap();
        assert_eq!(
            hash(&mut file, size).unwrap().unwrap(),
            format!("{:016x}", size + 3)
        );
        assert_eq!(hash(&mut file, BLOCK).unwrap(), None);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[tokio::test]
    async fn a_path_outside_the_folders_or_of_another_size_is_not_opened() {
        let folder = folder("subtitle-roots");
        std::fs::write(folder.join("a.mkv"), b"12345").unwrap();
        let root = folder.to_str().unwrap().to_string();
        let disk = Disk {
            roots: vec![format!("{root}/")],
        };
        #[cfg(target_os = "linux")]
        assert!(disk.stands(&format!("{root}/a.mkv"), 5).await);
        for path in ["a.mkv", "../a.mkv", "b.mkv"] {
            assert!(!disk.stands(&format!("{root}/{path}"), 6).await, "{path}");
        }
        assert!(!disk.stands("/etc/passwd", 5).await);
        std::fs::remove_dir_all(folder).unwrap();
    }
}
