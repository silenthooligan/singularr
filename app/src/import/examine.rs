//! The examination: every file of a download listed with its kind; each video opened once,
//! read-only, for its size, its version and its sampled print, and probed from that handle.
//! Every path is resolved below the download root folder by folder, following no link: a link or
//! a special file is listed and never opened. Nothing is written and the client is asked nothing.

use super::model::{FileRow, Probed};
use crate::core::media::{self, Probe};
use singularr_core::policy::MediaInfo;
use singularr_platform::placement::sampled_print;
use singularr_platform::storage::folders;
use singularr_platform::storage::tree::{self, EntryKind, Walked};
use std::fs::{File, Metadata};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Levels below a download's folder the examination reads at most.
pub const DEPTH: usize = 4;
/// Entries the examination reads at most.
pub const ENTRIES: usize = 2000;

pub const TOO_MANY: &str = "Too many files";
pub const EXECUTABLE: &str = "Executable in download";
pub const DISC: &str = "Disc image";
pub const ARCHIVE: &str = "Archive in download";
pub const NO_VIDEO: &str = "No video file";
pub const UNREADABLE: &str = "Unreadable video";
/// A video in a container off the probe's list (`media::VIDEO_FORMATS`), named after it.
pub const CONTAINER: &str = "Container not accepted";

/// How long a video beside its archives was not written to before it is taken as unpacked.
const SETTLED: Duration = Duration::from_secs(60);

/// Past what its client lists, the bytes a download's folder may hold before another download's
/// files are taken to share it: a torrent's partly kept pieces of files left out, a usenet job's
/// repair files.
fn margin(listed: i64) -> i64 {
    (listed / 50).max(64 << 20)
}

/// Why a video in a container off the list is refused: the container, when ffprobe named it.
pub fn off_list(name: Option<&str>) -> String {
    match name {
        Some(name) => format!("{CONTAINER}: {name}"),
        None => CONTAINER.to_string(),
    }
}

const SUBTITLES: &[&str] = &["srt", "ass", "ssa", "vtt", "sub", "idx", "sup"];
const EXECUTABLES: &[&str] = &[
    "exe", "com", "bat", "cmd", "scr", "msi", "lnk", "ps1", "vbs", "js", "jar", "apk", "sh", "dll",
    "pif", "hta", "cpl", "msc", "wsf", "vbe", "jse", "reg", "desktop", "appimage",
];
/// What a client gives a file it still writes: qBittorrent's `.!qB`, others' `.part`.
const PARTIAL: &[&str] = &["!qb", "part", "!ut", "crdownload"];
/// What may follow a video's extension and is no program.
const AFTER_VIDEO: &[&str] = &[
    "srt", "ass", "ssa", "vtt", "sub", "idx", "sup", "nfo", "txt", "jpg", "jpeg", "png", "sfv",
    "md5",
];
/// Plex's local extras suffixes: files that are not the title itself.
const EXTRAS: &[&str] = &[
    "-trailer",
    "-featurette",
    "-behindthescenes",
    "-deleted",
    "-interview",
    "-scene",
    "-short",
    "-other",
];

/// A video's extension: the movie folder scan's, but a disc image.
fn video_ext(ext: &str) -> bool {
    ext != "iso" && crate::catalog::scan::VIDEO.contains(&ext)
}

/// A sample by its name or its folder.
fn sample(relative: &str, stem: &str) -> bool {
    stem == "sample"
        || stem.starts_with("sample-")
        || ["-sample", ".sample", " sample", "_sample"]
            .iter()
            .any(|s| stem.ends_with(s))
        || relative
            .split('/')
            .rev()
            .skip(1)
            .any(|p| p.eq_ignore_ascii_case("sample") || p.eq_ignore_ascii_case("samples"))
}

/// What a file is, by its name and where it lies: `video`, `sample`, `extra`, `subtitle`,
/// `archive`, `disc`, `executable`, `incomplete` or `other`. A hidden file is read by its
/// extension for a program or a file its client still writes, and is `other` else.
pub fn kind_of(relative: &str) -> &'static str {
    let name = relative.rsplit('/').next().unwrap_or(relative);
    let lower = name.to_ascii_lowercase();
    let (stem, ext) = match lower.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem, ext),
        _ => (lower.as_str(), ""),
    };
    if PARTIAL.contains(&ext) {
        return "incomplete";
    }
    if EXECUTABLES.contains(&ext) {
        return "executable";
    }
    if name.starts_with('.') {
        return "other";
    }
    // A second extension after a video one: `film.mkv.xyz`.
    if let Some((_, inner)) = stem.rsplit_once('.')
        && video_ext(inner)
        && !AFTER_VIDEO.contains(&ext)
    {
        return "executable";
    }
    if ext == "iso" || ext == "img" {
        return "disc";
    }
    if video_ext(ext) {
        if sample(relative, stem) {
            return "sample";
        }
        // A local extra is named for what it is, not as a release: `-SCENE` ending a release
        // name is its group.
        if EXTRAS.iter().any(|x| stem.ends_with(x))
            && singularr_core::release::parse(name).quality().is_none()
        {
            return "extra";
        }
        return "video";
    }
    if SUBTITLES.contains(&ext) {
        return "subtitle";
    }
    let numbered = |e: &str, len: usize| e.len() == len && e.chars().all(|c| c.is_ascii_digit());
    if matches!(ext, "rar" | "zip" | "7z")
        || (ext.len() == 3 && ext.starts_with('r') && numbered(&ext[1..], 2))
        || numbered(ext, 3)
    {
        return "archive";
    }
    "other"
}

/// Why a file that is no file to import is set aside, in words.
pub fn skipped_why(kind: &str) -> &'static str {
    match kind {
        "sample" => "Sample",
        "extra" => "Extra",
        "subtitle" => "Subtitle",
        "archive" => "Archive",
        "link" => "Link",
        "special" => "Special file",
        _ => "Not a video",
    }
}

/// What the examination found.
#[derive(Debug)]
pub enum Exam {
    /// Every file with its kind; each video read, or refused (unreadable, or in a container off
    /// the list).
    Files(Vec<FileRow>),
    /// Nothing of the download is placed: why, and its files as listed.
    Refused(String, Vec<FileRow>),
    /// The client is not done with it: a file it still writes, one shorter than it lists, one
    /// that changed while it was read.
    Incomplete,
    /// Nothing is at its path.
    Missing,
    /// Its folder holds more than its client lists: another download's files too.
    Shared,
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> io::Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(io::Error::other)
}

/// A file's version: its device, inode, length and modification time. Another name for the file
/// (a hard link) changes none of them.
pub fn version(meta: &Metadata) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        format!(
            "{}:{}:{}:{}.{:09}",
            meta.dev(),
            meta.ino(),
            meta.len(),
            meta.mtime(),
            meta.mtime_nsec()
        )
    }
    #[cfg(not(unix))]
    {
        format!("{}:{:?}", meta.len(), meta.modified().ok())
    }
}

/// How many names a file has (its link count): a file a seeding tool or a library links shares
/// its data with another name. Kept apart from its version.
pub fn links(meta: &Metadata) -> Option<i32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        i32::try_from(meta.nlink()).ok()
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        None
    }
}

/// The path below `root` of a file of a download: the content itself for a download of one
/// file, else the content's folder and the file's place in it.
pub fn below(content: &str, relative: &str, one_file: bool) -> String {
    if one_file {
        content.to_string()
    } else {
        format!("{content}/{relative}")
    }
}

/// Examine the download at `content` below `root`. `listed` is the size its client lists: a
/// torrent whose files hold less is not done, and a folder that holds clearly more is shared with
/// another download. Archives may stay beside what they held: a usenet job may hold twice what
/// its client lists, a torrent as much again as its archives.
pub async fn examine(
    root: &str,
    content: &str,
    listed: Option<i64>,
    torrent: bool,
) -> io::Result<Exam> {
    let walked = {
        let (root, content) = (PathBuf::from(root), content.to_string());
        blocking(move || tree::walk(&root, &content, DEPTH, ENTRIES)).await??
    };
    let name = content.rsplit('/').next().unwrap_or(content).to_string();
    let (entries, one_file): (Vec<(String, EntryKind, u64)>, bool) = match walked {
        Walked::Missing => return Ok(Exam::Missing),
        Walked::TooMany | Walked::Folder { deeper: true, .. } => {
            return Ok(Exam::Refused(TOO_MANY.to_string(), Vec::new()));
        }
        Walked::Folder { entries, .. } => (
            entries
                .into_iter()
                .map(|e| (e.relative, e.kind, e.size))
                .collect(),
            false,
        ),
        Walked::File(size) => (vec![(name, EntryKind::File, size)], true),
        Walked::Other(kind) => (vec![(name, kind, 0)], true),
    };
    let disc_folder = entries.iter().any(|(rel, kind, _)| {
        *kind == EntryKind::Folder
            && rel
                .split('/')
                .any(|p| p.eq_ignore_ascii_case("video_ts") || p.eq_ignore_ascii_case("bdmv"))
    });
    let mut files: Vec<FileRow> = Vec::new();
    let mut on_disk: i64 = 0;
    for (rel, kind, size) in entries {
        let kind = match kind {
            EntryKind::Folder => continue,
            EntryKind::Link => "link",
            EntryKind::Special => "special",
            // A name no path below the root can hold (a control character in it): listed, never
            // opened. A program or a part file under such a name still counts as one.
            EntryKind::File if !one_file && !folders::valid_relative(&rel) => match kind_of(&rel) {
                k @ ("executable" | "incomplete") => k,
                _ => "special",
            },
            EntryKind::File => kind_of(&rel),
        };
        let size = i64::try_from(size).unwrap_or(i64::MAX);
        on_disk = on_disk.saturating_add(size);
        let source = format!("{root}/{}", below(content, &rel, one_file));
        let ordinal = i32::try_from(files.len()).unwrap_or(i32::MAX);
        files.push(FileRow::listed(ordinal, &rel, &source, kind, size));
    }
    // More on disk than the client lists, past the margin: the folder is not the download's
    // alone, and nothing of it is judged.
    let archives = files
        .iter()
        .filter(|f| f.kind == "archive")
        .filter_map(|f| f.size_bytes)
        .fold(0_i64, i64::saturating_add);
    let bound = |n: i64| {
        let beside = if torrent { archives.min(n) } else { n };
        n.saturating_add(beside).saturating_add(margin(n))
    };
    if listed.is_some_and(|n| on_disk > bound(n)) {
        return Ok(Exam::Shared);
    }
    // A download refused whole: the files of the kind that refused it are refused, every other
    // one set aside for the same reason, unread.
    let set_aside = |files: &mut Vec<FileRow>, refused: &str, why: &'static str| {
        for f in files.iter_mut() {
            if f.kind == refused {
                f.refuse(why);
            } else {
                f.skip(why);
            }
        }
    };
    if files.iter().any(|f| f.kind == "executable") {
        set_aside(&mut files, "executable", EXECUTABLE);
        return Ok(Exam::Refused(EXECUTABLE.to_string(), files));
    }
    if disc_folder || files.iter().any(|f| f.kind == "disc") {
        set_aside(&mut files, "disc", DISC);
        return Ok(Exam::Refused(DISC.to_string(), files));
    }
    if files.iter().any(|f| f.kind == "incomplete")
        || (torrent && listed.is_some_and(|n| on_disk < n))
    {
        return Ok(Exam::Incomplete);
    }
    let unpacking = torrent && archives > 0;
    if !read_videos(root, &mut files, unpacking).await? {
        return Ok(Exam::Incomplete);
    }
    // A video under a fifth of the longest one's running time is a sample.
    let longest = files
        .iter()
        .filter(|f| f.state == "examined")
        .filter_map(|f| f.probed().and_then(|p| p.seconds))
        .fold(0.0_f64, f64::max);
    for f in files.iter_mut().filter(|f| f.state == "examined") {
        if f.probed()
            .and_then(|p| p.seconds)
            .is_some_and(|s| s < longest / 5.0)
        {
            f.kind = "sample".to_string();
        }
    }
    Ok(judged(files))
}

/// Read each video listed. `false`: one is not done, for it changed while it was read or, with
/// `settled_only`, was written to within the last minute.
async fn read_videos(root: &str, files: &mut [FileRow], settled_only: bool) -> io::Result<bool> {
    let prefix = format!("{root}/");
    let root_path = PathBuf::from(root);
    for f in files
        .iter_mut()
        .filter(|f| f.kind == "video" && f.state == "listed")
    {
        let path = f.source.strip_prefix(&prefix).unwrap_or(&f.source);
        match read_video(&root_path, path).await? {
            Read::Video {
                size,
                version,
                links,
                print,
                probed,
                settled,
            } => {
                // It is still unpacked or copied: a cut-off video reads well up to where it ends.
                if settled_only && !settled {
                    return Ok(false);
                }
                f.size_bytes = Some(size);
                f.version = Some(version);
                f.links = links;
                f.print = Some(print);
                f.probe = serde_json::to_value(&probed).ok();
                f.state = "examined".to_string();
            }
            Read::Unreadable => f.refuse(UNREADABLE),
            Read::Container(name) => f.refuse(&off_list(name.as_deref())),
            Read::Changed => return Ok(false),
        }
    }
    Ok(true)
}

/// What the files read come to: every other one set aside, and refused whole when no video is
/// left.
fn judged(mut files: Vec<FileRow>) -> Exam {
    for f in files.iter_mut() {
        if f.kind != "video" && f.state != "refused" {
            let why = skipped_why(&f.kind);
            f.skip(why);
        }
    }
    if !files.iter().any(|f| f.state == "examined") {
        let off = files.iter().find_map(|f| {
            f.reason
                .as_deref()
                .filter(|r| r.starts_with(CONTAINER))
                .map(str::to_string)
        });
        let why = if let Some(off) = off {
            off
        } else if files
            .iter()
            .any(|f| f.reason.as_deref() == Some(UNREADABLE))
        {
            UNREADABLE.to_string()
        } else if files.iter().any(|f| f.kind == "archive") {
            ARCHIVE.to_string()
        } else {
            NO_VIDEO.to_string()
        };
        return Exam::Refused(why, files);
    }
    Exam::Files(files)
}

/// The entries of one folder read for the files picked in it.
const BESIDE: usize = 50_000;
/// A picked file that is gone.
pub const FILE_GONE: &str = "File removed";

/// Examine the videos the owner picked in the folder `content` below `root`, by their paths in it,
/// with the subtitles beside them. Nothing else of the folder is looked at: it may hold anything.
pub async fn picked(root: &str, content: &str, picks: &[String]) -> io::Result<Exam> {
    let listed = {
        let (root, content, picks) = (root.to_string(), content.to_string(), picks.to_vec());
        blocking(move || beside(&root, &content, &picks)).await??
    };
    let Some(mut files) = listed else {
        return Ok(Exam::Missing);
    };
    if !read_videos(root, &mut files, true).await? {
        return Ok(Exam::Incomplete);
    }
    Ok(judged(files))
}

fn joined(folder: &str, below: &str) -> String {
    match (folder, below) {
        ("", below) => below.to_string(),
        (folder, "") => folder.to_string(),
        (folder, below) => format!("{folder}/{below}"),
    }
}

/// The picked videos and their subtitles as their folders list them. `None`: none is there.
fn beside(root: &str, content: &str, picks: &[String]) -> io::Result<Option<Vec<FileRow>>> {
    let at = Path::new(root);
    let folder_of = |pick: &str| {
        pick.rsplit_once('/')
            .map_or("", |(folder, _)| folder)
            .to_string()
    };
    let mut folders: Vec<String> = picks.iter().map(|p| folder_of(p)).collect();
    folders.sort();
    folders.dedup();
    let mut found: Vec<(String, &'static str, u64)> = Vec::new();
    let mut gone: Vec<&String> = picks.iter().collect();
    for folder in &folders {
        let Some(entries) = tree::list(at, &joined(content, folder), BESIDE)? else {
            continue;
        };
        let file = |e: &tree::Entry| e.kind == EntryKind::File;
        let videos = entries
            .iter()
            .filter(|e| file(e) && kind_of(&e.relative) == "video")
            .count();
        let mine: Vec<String> = picks
            .iter()
            .filter(|p| folder_of(p) == *folder)
            .cloned()
            .collect();
        for pick in &mine {
            let name = pick.rsplit('/').next().unwrap_or(pick);
            if let Some(e) = entries.iter().find(|e| file(e) && e.relative == name) {
                found.push((pick.clone(), "video", e.size));
                gone.retain(|g| *g != pick);
            }
        }
        let stems: Vec<String> = mine
            .iter()
            .map(|p| super::subtitles::names::stem(p).to_lowercase())
            .collect();
        // Beside other videos too, only what is named after one that was picked is its own.
        let theirs = |relative: &str| {
            videos <= 1
                || stems.iter().any(|stem| {
                    relative.split('/').any(|part| {
                        part.to_lowercase()
                            .strip_prefix(stem.as_str())
                            .is_some_and(|rest| !rest.starts_with(char::is_alphanumeric))
                    })
                })
        };
        let mut subtitles: Vec<(String, u64)> = entries
            .iter()
            .filter(|e| file(e))
            .map(|e| (e.relative.clone(), e.size))
            .collect();
        for sub in entries.iter().filter(|e| {
            e.kind == EntryKind::Folder
                && ["subs", "sub", "subtitles"].contains(&e.relative.to_ascii_lowercase().as_str())
        }) {
            let below = joined(&joined(content, folder), &sub.relative);
            if let Walked::Folder { entries, .. } = tree::walk(at, &below, 2, ENTRIES)? {
                subtitles.extend(
                    entries
                        .into_iter()
                        .filter(|e| e.kind == EntryKind::File)
                        .map(|e| (format!("{}/{}", sub.relative, e.relative), e.size)),
                );
            }
        }
        for (relative, size) in subtitles {
            if kind_of(&relative) == "subtitle"
                && theirs(&relative)
                && folders::valid_relative(&relative)
            {
                found.push((joined(folder, &relative), "subtitle", size));
            }
        }
    }
    if found.iter().all(|(_, kind, _)| *kind != "video") {
        return Ok(None);
    }
    let row = |ordinal: usize, relative: &str, kind: &str, size: u64| {
        FileRow::listed(
            i32::try_from(ordinal).unwrap_or(i32::MAX),
            relative,
            &joined(root, &joined(content, relative)),
            kind,
            i64::try_from(size).unwrap_or(i64::MAX),
        )
    };
    found.sort();
    let mut files: Vec<FileRow> = found
        .iter()
        .enumerate()
        .map(|(i, (relative, kind, size))| row(i, relative, kind, *size))
        .collect();
    for pick in gone {
        let mut f = row(files.len(), pick, "video", 0);
        f.refuse(FILE_GONE);
        files.push(f);
    }
    Ok(Some(files))
}

/// What reading one video found.
enum Read {
    Video {
        size: i64,
        version: String,
        links: Option<i32>,
        print: String,
        probed: Probed,
        /// Not written to for a minute.
        settled: bool,
    },
    /// No video stream or running time, or no probe at all.
    Unreadable,
    /// A container off the probe's list, named when ffprobe said which.
    Container(Option<String>),
    /// It changed while it was read.
    Changed,
}

/// Read one video from one handle: its version, its sampled print and its probe, and its version
/// again after them.
async fn read_video(root: &Path, relative: &str) -> io::Result<Read> {
    let file = {
        let (root, relative) = (root.to_path_buf(), relative.to_string());
        blocking(move || tree::open(&root, &relative)).await??
    };
    let before = file.metadata()?;
    let (file, print) = blocking(move || {
        let print = sampled_print(&file);
        (file, print)
    })
    .await?;
    let print = print?;
    let probed = probe(&file, &root.join(relative)).await;
    let after = file.metadata()?;
    if version(&before) != version(&after) {
        return Ok(Read::Changed);
    }
    match &probed {
        Err(media::MediaError::Container(name)) => return Ok(Read::Container(name.clone())),
        // The tool did not run or ran out of time: that says nothing about the video, and it is
        // read again later.
        Err(e @ (media::MediaError::Start { .. } | media::MediaError::TimedOut { .. })) => {
            return Err(io::Error::other(e.to_string()));
        }
        _ => {}
    }
    Ok(match probed.ok().as_ref().and_then(summarize) {
        Some(probed) => Read::Video {
            size: i64::try_from(after.len()).unwrap_or(i64::MAX),
            version: version(&after),
            links: links(&after),
            print,
            probed,
            settled: after.modified().map_or(true, |at| {
                at.elapsed().map_or(true, |since| since >= SETTLED)
            }),
        },
        None => Read::Unreadable,
    })
}

/// Probe an open file: on Linux from its handle, as a file of another's making (the containers
/// of video files alone, its allocations capped), elsewhere by its path.
pub async fn probe(file: &File, path: &Path) -> Result<Probe, media::MediaError> {
    #[cfg(target_os = "linux")]
    {
        let _ = path;
        let handle = file
            .try_clone()
            .map_err(|e| media::MediaError::Unreadable(e.to_string()))?;
        media::probe_untrusted(handle).await
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = file;
        media::probe(path).await
    }
}

/// The video codec as the managers write it.
fn codec_word(name: &str) -> String {
    match name {
        "hevc" | "h265" => "HEVC".to_string(),
        "h264" => "AVC".to_string(),
        "av1" => "AV1".to_string(),
        "vc1" => "VC1".to_string(),
        "mpeg2video" => "MPEG2".to_string(),
        "vp9" => "VP9".to_string(),
        other => other.to_ascii_uppercase(),
    }
}

/// The audio codec as the managers write it, Atmos named where the profile says so.
fn audio_word(name: &str, profile: &str) -> String {
    let atmos = profile.contains("Atmos") || profile.contains("JOC");
    match name {
        "truehd" if atmos => "TrueHD Atmos".to_string(),
        "truehd" => "TrueHD".to_string(),
        "eac3" if atmos => "EAC3 Atmos".to_string(),
        "eac3" => "EAC3".to_string(),
        "ac3" => "AC3".to_string(),
        "dts" if profile.contains("DTS:X") => "DTS-X".to_string(),
        "dts" if profile.contains("DTS-HD MA") => "DTS-HD MA".to_string(),
        "dts" if profile.contains("DTS-HD") => "DTS-HD".to_string(),
        "dts" => "DTS".to_string(),
        "aac" => "AAC".to_string(),
        "flac" => "FLAC".to_string(),
        "opus" => "Opus".to_string(),
        "mp3" => "MP3".to_string(),
        "vorbis" => "Vorbis".to_string(),
        other if other.starts_with("pcm") => "PCM".to_string(),
        other => other.to_ascii_uppercase(),
    }
}

/// The channels as a release names them: 5.1 from a layout of `5.1(side)` or from six.
fn channels(layout: Option<&str>, count: Option<u32>) -> Option<f64> {
    let layout = layout.unwrap_or("");
    if let Some(n) = layout
        .split('(')
        .next()
        .and_then(|l| l.trim().parse::<f64>().ok())
    {
        return Some(n);
    }
    match layout {
        "stereo" => return Some(2.0),
        "mono" => return Some(1.0),
        _ => {}
    }
    Some(match count? {
        8 => 7.1,
        7 => 6.1,
        6 => 5.1,
        3 => 2.1,
        n => f64::from(n),
    })
}

/// A stream's language tag as a language code, two or three letters in lower case; anything else
/// a file says is not kept.
fn language(tag: &str) -> Option<String> {
    let tag = tag.trim();
    ((2..=3).contains(&tag.len()) && tag.chars().all(|c| c.is_ascii_alphabetic()))
        .then(|| tag.to_ascii_lowercase())
}

/// What a probe says of a video: none without a video stream or a running time.
pub fn summarize(p: &Probe) -> Option<Probed> {
    stream_facts(p).filter(|summary| summary.seconds.is_some())
}

/// A recording can supply stream conditions even when its running time
/// is missing. Import decisions still require a duration through summarize.
pub(crate) fn stream_facts(p: &Probe) -> Option<Probed> {
    let video = p.primary_video()?;
    let seconds = p
        .format
        .seconds()
        .or_else(|| video.duration.as_deref().and_then(|d| d.parse().ok()))
        .filter(|s: &f64| s.is_finite() && *s > 0.0);
    let mut range: Vec<&str> = Vec::new();
    if video
        .side_data_list
        .iter()
        .any(|d| d["side_data_type"].as_str() == Some("DOVI configuration record"))
    {
        range.push("DV");
    }
    match video.color_transfer.as_deref() {
        Some("smpte2084") => range.push("HDR10"),
        Some("arib-std-b67") => range.push("HLG"),
        _ => {}
    }
    let audio: Vec<&media::Stream> = p
        .streams
        .iter()
        .filter(|s| s.codec_type.as_deref() == Some("audio"))
        .collect();
    let main = audio
        .iter()
        .find(|s| s.disposition.get("default") == Some(&1))
        .or(audio.first())
        .copied();
    let mut languages: Vec<String> = Vec::new();
    for lang in audio
        .iter()
        .filter_map(|s| s.tags.get("language").and_then(|l| language(l)))
    {
        if !languages.contains(&lang) {
            languages.push(lang);
        }
    }
    let codec = video.codec_name.as_deref().map(codec_word);
    Some(Probed {
        seconds,
        width: video.width,
        height: video.height,
        dynamic_range: codec.as_ref().map(|_| range.join(" ")),
        video_codec: codec,
        audio_codec: main.and_then(|a| {
            a.codec_name
                .as_deref()
                .map(|n| audio_word(n, a.profile.as_deref().unwrap_or("")))
        }),
        audio_channels: main.and_then(|a| channels(a.channel_layout.as_deref(), a.channels)),
        languages,
    })
}

impl Probed {
    /// The picture and sound as the policy reads a file's media.
    pub fn media(&self) -> MediaInfo {
        let frame = match (self.width, self.height) {
            (Some(w), Some(h)) => format!("{w}x{h}"),
            _ => String::new(),
        };
        MediaInfo::from_arr(
            self.video_codec.as_deref().unwrap_or(""),
            self.dynamic_range.as_deref().unwrap_or(""),
            self.audio_codec.as_deref().unwrap_or(""),
            self.audio_channels,
            &frame,
        )
    }

    /// The same as a manager's media info (`videoCodec`, `videoDynamicRangeType`, `audioCodec`,
    /// `audioChannels`), which a name is written from.
    pub fn manager_info(&self) -> serde_json::Value {
        serde_json::json!({
            "videoCodec": self.video_codec,
            "videoDynamicRangeType": self.dynamic_range,
            "audioCodec": self.audio_codec,
            "audioChannels": self.audio_channels,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recording_without_duration_has_stream_facts_but_cannot_pass_import() {
        use singularr_core::release::{AudioCodec, HdrFormat, Resolution};
        let probe: Probe = serde_json::from_value(serde_json::json!({
            "format": {"format_name":"matroska"},
            "streams": [
                {"index":0,"codec_type":"video","codec_name":"h264","width":1920,"height":1080,
                 "color_transfer":"smpte2084"},
                {"index":1,"codec_type":"audio","codec_name":"aac","channels":6}
            ]
        }))
        .unwrap();
        assert!(summarize(&probe).is_none());
        let info = stream_facts(&probe).unwrap().media();
        assert_eq!(info.resolution, Some(Resolution::R1080));
        assert_eq!(info.hdr, Some(vec![HdrFormat::Hdr10]));
        assert_eq!(info.audio_codec, Some(AudioCodec::Aac));
        assert_eq!(info.audio_channels.as_deref(), Some("5.1"));
    }

    #[test]
    fn each_file_of_a_download_has_its_kind() {
        for (name, kind) in [
            ("Film.2020.1080p.WEB-DL-GRP.mkv", "video"),
            ("Sample/Film.2020.1080p.WEB-DL-GRP.mkv", "sample"),
            ("film-sample.mkv", "sample"),
            ("sample.mkv", "sample"),
            ("Film-trailer.mkv", "extra"),
            ("Film.2020.1080p.WEB-DL.x264-SCENE.mkv", "video"),
            ("Film.2020.srt", "subtitle"),
            ("Film.2020.rar", "archive"),
            ("Film.2020.r01", "archive"),
            ("Film.2020.7z.001", "archive"),
            ("Film.2020.iso", "disc"),
            ("Film.2020.exe", "executable"),
            ("Film.2020.mkv.exe", "executable"),
            ("Film.2020.mkv.xyz", "executable"),
            ("Film.2020.mkv.srt", "subtitle"),
            ("Film.2020.mkv.!qB", "incomplete"),
            ("Film.2020.mkv.part", "incomplete"),
            ("Film.2020.nfo", "other"),
            (".hidden.mkv", "other"),
            // A hidden program or partial file is read by its extension all the same.
            (".Codec.Setup.exe", "executable"),
            (".install.sh", "executable"),
            (".Film.2020.mkv.part", "incomplete"),
            ("Setup.hta", "executable"),
            ("Film.2020.pif", "executable"),
            ("run.desktop", "executable"),
            ("Film.AppImage", "executable"),
            ("cover.jpg", "other"),
        ] {
            assert_eq!(kind_of(name), kind, "{name}");
        }
    }

    #[test]
    fn a_language_tag_is_kept_as_a_code_alone() {
        assert_eq!(language("eng").as_deref(), Some("eng"));
        assert_eq!(language(" FR ").as_deref(), Some("fr"));
        for tag in ["", "e", "english", "en-US", "<b>x</b>", "e\u{1b}g"] {
            assert_eq!(language(tag), None, "{tag}");
        }
    }

    #[test]
    fn a_new_name_for_a_file_leaves_its_version() {
        let dir = std::env::temp_dir().join(format!("mq-version-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.mkv"), b"a").unwrap();
        let one = version(&std::fs::metadata(dir.join("a.mkv")).unwrap());
        std::fs::hard_link(dir.join("a.mkv"), dir.join("b.mkv")).unwrap();
        let two = version(&std::fs::metadata(dir.join("a.mkv")).unwrap());
        std::fs::remove_dir_all(dir).unwrap();
        assert_eq!(one, two, "a hard link is no change of the file");
    }

    /// A short sample of each container of the probe's list that the test image's ffmpeg can
    /// make, read through the import's probe: a video stream, and a running time where the
    /// container keeps one. WebM and Ogg only with an encoder of theirs.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn each_container_of_the_list_is_read() {
        use crate::core::media::FFMPEG;
        if !Path::new(FFMPEG).is_file() {
            assert!(
                std::env::var("SINGULARR_TEST_MEDIA").as_deref() != Ok("required"),
                "{FFMPEG} must be there (SINGULARR_TEST_MEDIA=required)"
            );
            return;
        }
        let listed = std::process::Command::new(FFMPEG)
            .args(["-hide_banner", "-encoders"])
            .output()
            .unwrap();
        let encoders = String::from_utf8_lossy(&listed.stdout).to_string();
        let has = |name: &str| encoders.split_whitespace().any(|w| w == name);
        // The container, the sample's extension, ffmpeg's options, and whether it keeps a running
        // time (a raw MPEG video stream does not).
        let mut cases = vec![
            ("matroska", "mkv", "-c:v mpeg4 -c:a flac -f matroska", true),
            ("mp4", "mp4", "-c:v mpeg4 -c:a aac -f mp4", true),
            ("mov", "mov", "-c:v mpeg4 -c:a aac -f mov", true),
            ("avi", "avi", "-c:v mpeg4 -c:a ac3 -f avi", true),
            ("mpegts", "ts", "-c:v mpeg2video -c:a mp2 -f mpegts", true),
            (
                "m2ts",
                "m2ts",
                "-c:v mpeg2video -c:a mp2 -f mpegts -mpegts_m2ts_mode 1",
                true,
            ),
            ("mpeg", "vob", "-c:v mpeg2video -c:a mp2 -f vob", true),
            (
                "mpegvideo",
                "mpg",
                "-c:v mpeg2video -an -f mpeg2video",
                false,
            ),
            ("asf", "wmv", "-c:v wmv2 -c:a wmav2 -f asf", true),
            ("flv", "flv", "-c:v flv -c:a aac -f flv", true),
        ];
        if has("libvpx") {
            cases.push(("webm", "webm", "-c:v libvpx -an -f webm", true));
        }
        if has("libtheora") {
            cases.push(("ogg", "ogv", "-c:v libtheora -an -f ogg", true));
        } else if has("libvpx") {
            cases.push(("ogg", "ogv", "-c:v libvpx -an -f ogg", true));
        }
        let dir = std::env::temp_dir().join(format!("mq-containers-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut read = Vec::new();
        for (name, ext, options, timed) in cases {
            let path = dir.join(format!("sample.{ext}"));
            let codec: Vec<&str> = options.split_whitespace().collect();
            let sound: &[&str] = if codec.contains(&"-an") {
                &[]
            } else {
                &[
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=1000:sample_rate=48000:duration=1",
                ]
            };
            let made = std::process::Command::new(FFMPEG)
                .args([
                    "-hide_banner",
                    "-v",
                    "error",
                    "-nostdin",
                    "-y",
                    "-f",
                    "lavfi",
                ])
                .args(["-i", "testsrc2=size=320x240:rate=25:duration=1"])
                .args(sound)
                .args(&codec)
                .arg(&path)
                .status()
                .unwrap();
            assert!(made.success(), "{name}: ffmpeg made the sample");
            let file = File::open(&path).unwrap();
            let probed = probe(&file, &path)
                .await
                .unwrap_or_else(|e| panic!("{name}: {e}"));
            assert!(probed.primary_video().is_some(), "{name}: a video stream");
            if timed {
                assert!(summarize(&probed).is_some(), "{name}: a running time");
            }
            read.push(name);
        }
        std::fs::remove_dir_all(dir).unwrap();
        eprintln!("read through the import's probe: {}", read.join(", "));
    }

    #[test]
    fn channels_read_as_a_release_names_them() {
        assert_eq!(channels(Some("5.1(side)"), Some(6)), Some(5.1));
        assert_eq!(channels(Some("stereo"), Some(2)), Some(2.0));
        assert_eq!(channels(None, Some(8)), Some(7.1));
        assert_eq!(channels(None, None), None);
        assert_eq!(
            audio_word("eac3", "Dolby Digital Plus + Dolby Atmos"),
            "EAC3 Atmos"
        );
        assert_eq!(audio_word("dts", "DTS-HD MA"), "DTS-HD MA");
        assert_eq!(codec_word("hevc"), "HEVC");
    }
}
