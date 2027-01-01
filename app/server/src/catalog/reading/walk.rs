//! What lies in a library's folders: every video, the folder that names its title, and the
//! subtitle files beside it. A video may be a link an import made ([`tree::held`]); no other link is
//! followed, and nothing is opened.
use super::names;
use crate::import::examine::kind_of;
use crate::import::subtitles::names as subtitles;
use chrono::{DateTime, SubsecRound, Utc};
use singularr_platform::storage::tree::{self, Entry, EntryKind, Link, Walked};
use singularr_sdk::kinds::SubtitleTrack;
use std::collections::BTreeSet;
use std::path::Path;
use std::time::{Duration, SystemTime};

/// The entries read at the top of a library folder, and below each folder in it.
const TOP: usize = 50_000;
const BELOW: usize = 20_000;
/// The levels below a folder at the top.
const DEPTH: usize = 6;
/// A file written to this lately is not taken yet: it may still be copied.
const SETTLED: Duration = Duration::from_secs(60);

/// Plex's, Jellyfin's and Emby's folders of what belongs to a title and is not the title.
const EXTRAS: [&str; 16] = [
    "featurettes",
    "featurette",
    "extras",
    "extra",
    "trailers",
    "trailer",
    "behind the scenes",
    "behindthescenes",
    "deleted scenes",
    "interviews",
    "scenes",
    "shorts",
    "clips",
    "samples",
    "sample",
    "backdrops",
];
/// The folders of a disc copied file by file: their streams are no files of a title.
const DISC: [&str; 4] = ["bdmv", "video_ts", "audio_ts", "certificate"];
const SUBTITLES: [&str; 7] = ["srt", "ass", "ssa", "vtt", "sub", "sup", "idx"];

/// A video as its folder lists it.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    /// As Singularr sees it.
    pub path: String,
    /// The folder that names its title, or the file itself at the library's top.
    pub folder: String,
    pub size: i64,
    pub modified: DateTime<Utc>,
    pub inode: Option<String>,
    pub episode: names::Episode,
    pub edition: Option<String>,
    pub subtitles: Vec<SubtitleTrack>,
    /// Written to within the last minute.
    pub fresh: bool,
    /// The file it links to. One whose file is gone, or lies where Singularr may not look, is
    /// known by the link: of no size, and why it cannot be read is said when it is opened.
    pub link: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Walk {
    pub files: Vec<Found>,
    /// The folders and files at the top that could not be read: what is known in them stays.
    pub unread: Vec<String>,
}

/// Whether an entry at the top is asked for: by its name, or as a file beside a video that is,
/// its subtitles.
fn asked(only: &BTreeSet<String>, entry: &Entry) -> bool {
    only.contains(&entry.relative)
        || (entry.kind != EntryKind::Folder
            && only.iter().filter(|name| video(name)).any(|name| {
                name.rsplit_once('.')
                    .is_some_and(|(stem, _)| entry.relative.starts_with(stem))
            }))
}

/// Read one of a library's folders, `base`, which is `real` on this host. `only`: just these
/// folders and files at its top.
pub fn read(
    real: &Path,
    base: &str,
    movies: bool,
    only: Option<&BTreeSet<String>>,
) -> Result<Walk, String> {
    let now = SystemTime::now();
    let top = tree::held::list(real, "", TOP)
        .map_err(|e| format!("{base} cannot be read: {e}"))?
        .ok_or_else(|| format!("{base} is gone"))?;
    let mut out = Walk::default();
    let mut loose = Vec::new();
    for entry in top {
        if hidden(&entry.relative) || only.is_some_and(|o| !asked(o, &entry)) {
            continue;
        }
        match entry.kind {
            EntryKind::Link if away(&entry) => out.unread.push(under(base, &entry.relative)),
            EntryKind::File | EntryKind::Link => loose.push(entry),
            EntryKind::Folder => match tree::held::walk(real, &entry.relative, DEPTH, BELOW) {
                Ok(Walked::Folder { entries, .. }) => {
                    if entries.iter().any(away) {
                        out.unread.push(under(base, &entry.relative));
                    }
                    out.files
                        .extend(videos(base, &entry.relative, &entries, movies, now));
                }
                // Gone since its folder was listed.
                Ok(Walked::Missing | Walked::File(_)) => {}
                Ok(Walked::TooMany | Walked::Other(_)) | Err(_) => {
                    out.unread.push(under(base, &entry.relative));
                }
            },
            EntryKind::Special => {}
        }
    }
    out.files.extend(videos(base, "", &loose, movies, now));
    Ok(out)
}

/// A path below a folder; either may be empty.
pub fn under(folder: &str, below: &str) -> String {
    match (folder.trim_end_matches('/'), below) {
        ("", below) => below.to_string(),
        (folder, "") => folder.to_string(),
        (folder, below) => format!("{folder}/{below}"),
    }
}

/// `.singularr-recovery`, and what systems and servers keep in a share.
pub fn hidden(name: &str) -> bool {
    name.starts_with(['.', '@', '#', '$'])
        || name.eq_ignore_ascii_case("lost+found")
        || name.eq_ignore_ascii_case("System Volume Information")
}

/// A video whose link leads into a folder that may not be mounted: what is known of it stays.
fn away(e: &Entry) -> bool {
    e.link == Some(Link::Away) && video(&e.relative)
}

fn video(name: &str) -> bool {
    match kind_of(name) {
        "video" => true,
        "disc" => name.to_ascii_lowercase().ends_with(".iso"),
        _ => false,
    }
}

/// The videos among the entries of the folder `top`; `""`: of the files beside the folders.
fn videos(base: &str, top: &str, entries: &[Entry], movies: bool, now: SystemTime) -> Vec<Found> {
    let kept = |e: &&Entry| {
        e.relative
            .split('/')
            .rev()
            .enumerate()
            .all(|(up, part)| !hidden(part) && (up == 0 || !skipped(part)))
            && !DISC.contains(&top.to_ascii_lowercase().as_str())
    };
    let beside: Vec<&str> = entries
        .iter()
        .filter(|e| e.kind == EntryKind::File)
        .filter(kept)
        .filter(|e| {
            e.relative
                .rsplit_once('.')
                .is_some_and(|(_, ext)| SUBTITLES.contains(&ext.to_ascii_lowercase().as_str()))
        })
        .map(|e| e.relative.as_str())
        .collect();
    entries
        .iter()
        .filter(|e| e.kind == EntryKind::File || matches!(e.link, Some(Link::Gone | Link::Outside)))
        .filter(kept)
        .filter(|e| video(&e.relative))
        .map(|e| {
            let relative = under(top, &e.relative);
            let modified = e.modified.unwrap_or(SystemTime::UNIX_EPOCH);
            Found {
                folder: under(base, &names::unit(&relative, movies)),
                size: i64::try_from(e.size).unwrap_or(i64::MAX),
                modified: DateTime::<Utc>::from(modified).trunc_subsecs(6),
                inode: e.inode.map(|(_, inode)| inode.to_string()),
                episode: if movies {
                    names::Episode::default()
                } else {
                    names::episode(&relative)
                },
                edition: names::edition(&relative),
                subtitles: tracks(&e.relative, &beside),
                fresh: now.duration_since(modified).is_ok_and(|age| age < SETTLED),
                link: e.target.clone(),
                path: under(base, &relative),
            }
        })
        .collect()
}

/// A folder of what belongs to a title and is not the title, or of a disc's parts.
pub fn skipped(folder: &str) -> bool {
    let folder = folder.to_ascii_lowercase();
    EXTRAS.contains(&folder.as_str()) || DISC.contains(&folder.as_str())
}

/// The subtitle files beside a video whose names begin with its own.
fn tracks(video: &str, beside: &[&str]) -> Vec<SubtitleTrack> {
    let stem = video.rsplit_once('.').map_or(video, |(stem, _)| stem);
    beside
        .iter()
        .filter_map(|file| {
            let (name, format) = file.rsplit_once('.')?;
            let adds = name.strip_prefix(stem)?;
            if !(adds.is_empty() || adds.starts_with(['.', ' ', '-', '_', '(', '['])) {
                return None;
            }
            let named = subtitles::named(file, Some(adds));
            Some(SubtitleTrack {
                language: named.language,
                codec: Some(format.to_ascii_lowercase()),
                external: Some(true),
                forced: Some(named.forced),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(relative: &str) -> Entry {
        Entry {
            relative: relative.into(),
            kind: EntryKind::File,
            size: 7,
            modified: Some(SystemTime::UNIX_EPOCH),
            inode: Some((1, 42)),
            link: None,
            target: None,
        }
    }

    fn read(top: &str, entries: &[&str], movies: bool) -> Vec<Found> {
        let entries: Vec<Entry> = entries.iter().map(|e| entry(e)).collect();
        videos("/library", top, &entries, movies, SystemTime::now())
    }

    #[test]
    fn a_folder_gives_its_videos_and_nothing_that_belongs_to_them() {
        let found = read(
            "Orbit (2019)",
            &[
                "Orbit (2019) {edition-Extended}.mkv",
                "Orbit (2019) {edition-Extended}.en.forced.srt",
                "Orbit (2019) {edition-Extended}.de.srt",
                "Another.en.srt",
                "orbit-trailer.mkv",
                "Extras/Making of.mkv",
                "Sample/sample.mkv",
                "BDMV/STREAM/00001.m2ts",
                ".hidden/Orbit.mkv",
                "poster.jpg",
                "Orbit (2019).mkv.part",
            ],
            true,
        );
        assert_eq!(found.len(), 1, "{found:?}");
        let f = &found[0];
        assert_eq!(
            f.path,
            "/library/Orbit (2019)/Orbit (2019) {edition-Extended}.mkv"
        );
        assert_eq!(f.folder, "/library/Orbit (2019)");
        assert_eq!((f.size, f.inode.as_deref()), (7, Some("42")));
        assert_eq!(f.edition.as_deref(), Some("Extended"));
        assert!(!f.fresh);
        let said: Vec<_> = f
            .subtitles
            .iter()
            .map(|t| (t.language.as_deref(), t.forced))
            .collect();
        assert_eq!(said, [(Some("en"), Some(true)), (Some("de"), Some(false))]);
    }

    #[test]
    fn a_show_may_have_the_name_of_an_extras_folder() {
        let found = read("Extras", &["Season 01/Extras - S01E02 - Two.mkv"], false);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].folder, "/library/Extras");
        assert_eq!(
            (found[0].episode.season, found[0].episode.numbers.as_slice()),
            (Some(1), [2].as_slice())
        );
    }

    #[test]
    fn a_file_at_the_top_names_itself() {
        let found = read("", &["Orbit (2019).mkv", "readme.txt"], true);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path, "/library/Orbit (2019).mkv");
        assert_eq!(found[0].folder, found[0].path);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_library_folder_is_read_once_through() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir_all(root.join("Orbit (2019)")).unwrap();
        std::fs::create_dir_all(root.join(".singularr-recovery/x")).unwrap();
        std::fs::write(root.join("Orbit (2019)/Orbit (2019).mkv"), b"film").unwrap();
        std::fs::write(root.join(".singularr-recovery/x/Old.mkv"), b"old").unwrap();
        std::os::unix::fs::symlink(root.join("Orbit (2019)"), root.join("Again")).unwrap();
        let all = super::read(&root, "/library", true, None).unwrap();
        assert_eq!(all.files.len(), 1);
        assert!(all.unread.is_empty());
        // Just written.
        assert!(all.files[0].fresh);
        let other = BTreeSet::from(["Another".to_string()]);
        assert!(
            super::read(&root, "/library", true, Some(&other))
                .unwrap()
                .files
                .is_empty()
        );
        std::fs::remove_dir_all(&root).unwrap();
        assert!(super::read(&root, "/library", true, None).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_video_an_import_linked_is_read_as_its_file_and_one_that_leads_nowhere_says_so() {
        use std::os::unix::fs::symlink;
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let (library, given, empty) = (root.join("l"), root.join("d"), root.join("e"));
        for d in [&library, &given, &empty] {
            std::fs::create_dir_all(d).unwrap();
        }
        tree::held::given([given.clone(), empty.clone()]);
        std::fs::write(given.join("a.mkv"), b"film").unwrap();
        for (name, target) in [
            ("One (2019)", given.join("a.mkv")),
            ("Two (2019)", given.join("b.mkv")),
            ("Three (2019)", empty.join("c.mkv")),
            ("Four (2019)", root.join("elsewhere.mkv")),
        ] {
            std::fs::create_dir_all(library.join(name)).unwrap();
            symlink(target, library.join(name).join(format!("{name}.mkv"))).unwrap();
            symlink("/nowhere", library.join(name).join("poster.jpg")).unwrap();
        }
        symlink(empty.join("c.mkv"), library.join("Five (2019).mkv")).unwrap();
        let mut all = super::read(&library, "/m", true, None).unwrap();
        all.files.sort_by(|a, b| a.path.cmp(&b.path));
        let said: Vec<(&str, i64, bool)> = all
            .files
            .iter()
            .map(|f| (f.folder.as_str(), f.size, f.link.is_some()))
            .collect();
        assert_eq!(
            said,
            [
                ("/m/Four (2019)", 0, true),
                ("/m/One (2019)", 4, true),
                ("/m/Two (2019)", 0, true),
            ]
        );
        assert_eq!(all.files[1].link.as_deref(), given.join("a.mkv").to_str());
        // Their folder holds nothing at all: what is known of them stays.
        all.unread.sort();
        assert_eq!(all.unread, ["/m/Five (2019).mkv", "/m/Three (2019)"]);
        std::fs::remove_dir_all(root).unwrap();
    }
}
