//! Contract shared by the controller and its separately mounted library writer.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[cfg(target_os = "linux")]
mod filesystem;
#[cfg(target_os = "linux")]
mod folders;
#[cfg(target_os = "linux")]
mod links;
#[cfg(target_os = "linux")]
mod moves;
#[cfg(target_os = "linux")]
mod subtitles;
#[cfg(target_os = "linux")]
pub use filesystem::{place, stage_input};

#[cfg(target_os = "linux")]
pub mod socket;

/// Owner action for an import whose slot and recovery journal cannot share a link.
pub const MOUNT_MISMATCH: &str =
    "Library folder is on another mount. Add that mount as a separate library root.";
/// A hard link needs the download and the library on one file system, under one mount.
pub const LINK_MOUNT: &str = "Hard link not possible. Mount downloads and library as one folder, or set the library to Copy.";
/// Linux lets nobody link a file they neither own nor may write.
pub const LINK_OWNER: &str =
    "Hard link not allowed. Give the worker the download's owner, or set the library to Copy.";
/// A link's path is read by the media server and by every tool that lists the library.
pub const SYMLINK_PATH: &str =
    "Symbolic link not possible. The download's path holds a control character.";
/// A file system without symbolic links, such as an exFAT disk or some network shares.
pub const SYMLINK_SUPPORT: &str =
    "Symbolic link not possible in this library folder. Choose another import method.";
/// A move takes the file out of its folder.
pub const MOVE_SOURCE: &str = "Move not possible. Give the worker write access to the source folder, or choose another import method.";
/// The library was reopened on a different mount while a journal was still held.
pub const JOURNAL_MISMATCH: &str = "Placement mount changed. Check the library and recovery folder mounts, then restart the worker.";

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Content {
    pub bytes: u64,
    pub sha256: String,
}

pub fn same_version(a: &std::fs::Metadata, b: &std::fs::Metadata) -> io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (a.dev(), a.ino(), a.ctime(), a.ctime_nsec())
            != (b.dev(), b.ino(), b.ctime(), b.ctime_nsec())
        {
            return Ok(false);
        }
    }
    Ok(a.len() == b.len() && a.modified()? == b.modified()?)
}

impl Content {
    pub fn of(bytes: &[u8]) -> Self {
        Self {
            bytes: bytes.len() as u64,
            sha256: hex::encode(Sha256::digest(bytes)),
        }
    }

    pub fn read(mut file: &File) -> io::Result<Self> {
        let before = file.metadata()?;
        if !before.is_file() || before.len() == 0 {
            return Err(io::Error::other("a nonempty regular file is required"));
        }
        let mut hash = Sha256::new();
        let mut bytes = 0;
        let mut block = vec![0u8; 256 * 1024];
        loop {
            let n = file.read(&mut block)?;
            if n == 0 {
                break;
            }
            hash.update(&block[..n]);
            bytes += n as u64;
        }
        let after = file.metadata()?;
        if bytes != before.len() || !same_version(&before, &after)? {
            return Err(io::Error::other("the file changed during verification"));
        }
        Ok(Self {
            bytes,
            sha256: hex::encode(hash.finalize()),
        })
    }
}

/// The sampled print the controller records for a file: `sha256:` and the SHA-256 of its size in
/// decimal, then sixteen blocks of 1 MiB spread evenly over it (a file of 16 MiB or less whole).
/// The same print as the app's `runs::fingerprint`. The file's length and inode must not change
/// while it is read; its times may.
pub fn sampled_print(mut file: &File) -> io::Result<String> {
    use std::io::{Seek, SeekFrom};
    const BLOCKS: u64 = 16;
    const BLOCK: u64 = 1 << 20;
    let before = file.metadata()?;
    if !before.is_file() {
        return Err(io::Error::other("a regular file is required"));
    }
    let size = before.len();
    let mut hash = Sha256::new();
    hash.update(size.to_string().as_bytes());
    let blocks: Vec<(u64, u64)> = if size <= BLOCKS * BLOCK {
        vec![(0, size)]
    } else {
        (0..BLOCKS)
            .map(|i| ((size - BLOCK) * i / (BLOCKS - 1), BLOCK))
            .collect()
    };
    let mut buf = vec![0u8; BLOCK as usize];
    for (at, len) in blocks {
        file.seek(SeekFrom::Start(at))?;
        let mut left = len;
        while left > 0 {
            let want = left.min(buf.len() as u64) as usize;
            let got = file.read(&mut buf[..want])?;
            if got == 0 {
                return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
            }
            hash.update(&buf[..got]);
            left -= got as u64;
        }
    }
    if file.metadata()?.len() != size {
        return Err(io::Error::other("the file changed during its print"));
    }
    Ok(format!("sha256:{}", hex::encode(hash.finalize())))
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Destination {
    #[default]
    Replace,
    CopyToFolder,
    MoveToFolder,
}

/// How a library gets a download's file.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Method {
    /// A file of its own. Instant and without space where the file system can clone one.
    #[default]
    Copy,
    /// One more name of the download's file.
    Hardlink,
    /// A link to the download's file by its full path: that file stays where it is.
    Symlink,
    /// The download's file itself: it leaves its folder once the library has it.
    Move,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Placement {
    #[serde(default)]
    pub mode: Destination,
    pub id: Uuid,
    pub original: PathBuf,
    pub destination: PathBuf,
    pub staged: PathBuf,
    /// None is an authorized recovery into an empty library slot.
    pub expected: Option<Content>,
    pub output: Content,
    /// How many missing folders above an empty slot the worker makes, [`FOLDERS`] at most: an
    /// import's title folder and season folder. Left out at 0, so the intent of every placement
    /// before imports keeps its bytes.
    #[serde(default, skip_serializing_if = "no_folders")]
    pub folders: u8,
    /// The library's file is one more name of the staged one, whose owner and mode it keeps,
    /// and takes no space of its own. Refused where that is not possible: never a copy instead.
    /// Left out when false, as `folders` at 0.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub link: bool,
    /// A symbolic link or a move. Left out for a copy and a hard link (`link`), so the intent of
    /// every placement before them keeps its bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<Method>,
}

impl Placement {
    pub fn arrives(&self) -> Method {
        self.method.unwrap_or(if self.link {
            Method::Hardlink
        } else {
            Method::Copy
        })
    }

    /// The same placement by another method.
    pub fn arriving(mut self, method: Method) -> Placement {
        self.link = method == Method::Hardlink;
        self.method = matches!(method, Method::Symlink | Method::Move).then_some(method);
        self
    }
}

/// The most folders a placement makes: the title's and a season folder.
pub const FOLDERS: u8 = 2;

fn no_folders(folders: &u8) -> bool {
    *folders == 0
}

/// A library file to move, as the review saw it.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Moved {
    pub from: PathBuf,
    /// Its new name, in the same folder. None: aside, into the recovery folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<PathBuf>,
    pub bytes: u64,
    /// Its [`sampled_print`].
    pub print: String,
}

/// A title's folder on its way to another folder, under its own name and with all it holds.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FolderMove {
    pub from: PathBuf,
    pub to: PathBuf,
}

/// Files of one library that move together: all of them, or none.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FileChange {
    pub id: Uuid,
    pub files: Vec<Moved>,
    /// A title's folder that moves instead, and then no single file. Left out without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<FolderMove>,
    /// How many folders above a file set aside are removed once nothing is in them: the season's
    /// and the title's. [`FOLDERS`] at most.
    #[serde(default, skip_serializing_if = "no_folders")]
    pub folders: u8,
}

/// The library's file that holds a title's place now, as it was just read: another tool may have
/// re-encoded or renamed what was placed there.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Standing {
    pub path: PathBuf,
    pub bytes: u64,
    /// Its [`sampled_print`].
    pub print: String,
}

/// The most files one change moves, and the most bytes its request takes on the worker's socket.
pub const CHANGE_FILES: usize = 40;
pub const CHANGE_BYTES: usize = 24 * 1024;

impl FileChange {
    /// Whether the worker's protocol can carry it.
    pub fn fits(&self) -> bool {
        self.files.len() <= CHANGE_FILES
            && serde_json::to_vec(self).is_ok_and(|b| b.len() <= CHANGE_BYTES)
    }
}

/// A text subtitle to write beside its video, or to take away.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SubtitleFile {
    pub id: Uuid,
    pub video: PathBuf,
    pub video_bytes: u64,
    /// Its name starts with the video's, in the same folder.
    pub path: PathBuf,
    /// What is written; the bytes follow the request. None: the file is taken away.
    pub content: Option<Content>,
    /// What Singularr wrote there before: the only content that is replaced or taken away.
    pub replaces: Option<Content>,
}

/// The most bytes a subtitle has.
pub const SUBTITLE_BYTES: u64 = 5 * 1024 * 1024;
/// The text formats, by their extension.
pub const SUBTITLE_FORMATS: [&str; 4] = ["srt", "ass", "ssa", "vtt"];

/// The text format a file's name says.
pub fn subtitle_format(path: &Path) -> Option<&'static str> {
    let extension = path.extension()?.to_str()?;
    SUBTITLE_FORMATS
        .into_iter()
        .find(|f| f.eq_ignore_ascii_case(extension))
}

/// Whether the bytes are a text subtitle of the format the name says: its own first line, or a line
/// with two times. Anything with a NUL byte (a program, an archive, UTF-16) is none.
pub fn is_text_subtitle(path: &Path, bytes: &[u8]) -> bool {
    let Some(format) = subtitle_format(path) else {
        return false;
    };
    if bytes.is_empty() || bytes.len() as u64 > SUBTITLE_BYTES || bytes.contains(&0) {
        return false;
    }
    let text = String::from_utf8_lossy(bytes);
    let text = text.trim_start_matches('\u{feff}').trim_start();
    let time = |s: &str| {
        let s = s.trim();
        let digits = s.bytes().take_while(|b| b"0123456789:,.".contains(b));
        digits.filter(|b| *b == b':').count() >= 1 && s.starts_with(|c: char| c.is_ascii_digit())
    };
    let timed = || {
        text.lines()
            .filter_map(|l| l.split_once("-->"))
            .any(|(from, to)| time(from) && time(to))
    };
    match format {
        "srt" => timed(),
        "vtt" => text.starts_with("WEBVTT") && timed(),
        _ => text
            .get(..13)
            .is_some_and(|t| t.eq_ignore_ascii_case("[Script Info]")),
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WriterRoots {
    pub libraries: Vec<PathBuf>,
    pub staging: Vec<PathBuf>,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Receipt {
    pub id: Uuid,
    pub path: PathBuf,
    pub output: Content,
    /// A move whose source is still in its folder: it changed meanwhile, or could not be removed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub left: bool,
}

/// Which methods a folder of files and a library folder allow, as the worker sees both.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Methods {
    /// The library folder can be written: without it none is possible.
    pub writable: bool,
    /// Both are on one mount.
    pub hardlink: bool,
    /// A file can be taken out of its folder.
    pub movable: bool,
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
