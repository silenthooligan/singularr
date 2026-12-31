//! Read separate subtitle files only for a known video in a configured library.
//! The client supplies neither a path nor a search prefix.
use crate::catalog::defined;
use crate::metadata::record::{FileMedia, Sidecar, SidecarScan};
use singularr_platform::storage::tree::{self, Entry, EntryKind};
use std::collections::HashMap;
use std::path::Path;

const FOLDER_LIMIT: usize = 4096;
const TRACK_LIMIT: usize = 64;
const VIDEO_LIMIT: usize = 256;

#[derive(Clone)]
pub(crate) struct Video {
    pub path: String,
    pub size: i64,
    // Native placements before discovery also carry their sampled content print.
    pub print: Option<String>,
}

fn track(stem: &str, name: &str) -> Option<Sidecar> {
    let suffix = name.strip_prefix(stem)?.strip_prefix('.')?;
    let mut fields = suffix.split('.');
    let codec = fields.next_back()?.to_ascii_lowercase();
    if !matches!(
        codec.as_str(),
        "srt" | "vtt" | "ass" | "ssa" | "smi" | "sub" | "sup" | "ttml"
    ) {
        return None;
    }
    let mut language = None;
    let mut forced = false;
    let mut sdh = false;
    // Another one of the same language has a number first: `Film.2.en.srt`.
    let mut fields = fields.peekable();
    fields.next_if(|n| matches!(n.as_bytes(), [b'2'..=b'9'] | [b'1'..=b'9', b'0'..=b'9']));
    for field in fields {
        let token = field.to_ascii_lowercase();
        match token.as_str() {
            "forced" if !forced => forced = true,
            "sdh" | "cc" if !sdh => sdh = true,
            _ if language.is_none() => {
                let mut codes = token.split('-');
                let primary = codes.next()?;
                if (primary.len() == 2
                    && singularr_core::flow::languages::terminology(primary).is_none())
                    || (primary.len() == 3 && !singularr_core::flow::languages::is_code(primary))
                    || !matches!(primary.len(), 2 | 3)
                    || !primary.bytes().all(|c| c.is_ascii_alphabetic())
                    || codes.next().is_some_and(|region| {
                        region.len() != 2 || !region.bytes().all(|c| c.is_ascii_alphabetic())
                    })
                    || codes.next().is_some()
                {
                    return None;
                }
                language = Some(token);
            }
            _ => return None,
        }
    }
    Some(Sidecar {
        language,
        codec,
        forced,
        sdh,
    })
}

fn video_stem(path: &str) -> Option<&str> {
    let (stem, extension) = path.rsplit_once('.')?;
    (!stem.is_empty()
        && matches!(
            extension.to_ascii_lowercase().as_str(),
            "mkv"
                | "mp4"
                | "m4v"
                | "avi"
                | "mov"
                | "webm"
                | "ts"
                | "m2ts"
                | "mpg"
                | "mpeg"
                | "wmv"
                | "ogm"
                | "vob"
        ))
    .then_some(stem)
}

fn matching_tracks<'a>(entries: &'a [Entry], file: &str) -> Option<Vec<(&'a str, Sidecar)>> {
    let stem = video_stem(file)?;
    let mut tracks = Vec::new();
    let mut video_seen = false;
    for entry in entries {
        let name = entry.relative.as_str();
        if video_stem(name) == Some(stem) {
            if name != file || entry.kind != EntryKind::File {
                return None;
            }
            video_seen = true;
        }
        let Some(t) = track(stem, name) else {
            continue;
        };
        // A suffix that is itself another video's stem belongs to neither
        // file with certainty. Do not use a folder or a shared prefix as proof.
        if entry.kind != EntryKind::File
            || entry.size == 0
            || tracks.len() >= TRACK_LIMIT
            || entries.iter().any(|other| {
                video_stem(&other.relative)
                    .is_some_and(|other| other != stem && track(other, name).is_some())
            })
        {
            return None;
        }
        tracks.push((name, t));
    }
    tracks.sort_unstable_by_key(|(name, _)| *name);
    video_seen.then_some(tracks)
}

/// The subtitle files beside a video: their paths below the root, and what their names say.
pub(crate) fn files(root: &Path, relative: &str) -> Option<Vec<(String, Sidecar)>> {
    let (folder, name) = relative.rsplit_once('/').unwrap_or(("", relative));
    let entries = tree::held::list(root, folder, FOLDER_LIMIT).ok()??;
    let below = |file: &str| match folder {
        "" => file.to_string(),
        folder => format!("{folder}/{file}"),
    };
    let tracks = matching_tracks(&entries, name)?;
    Some(tracks.into_iter().map(|(f, t)| (below(f), t)).collect())
}

struct Listing {
    version: String,
    entries: Vec<Entry>,
}

fn scan(root: &Path, v: &Video, folders: &mut HashMap<String, Listing>) -> Option<Vec<Sidecar>> {
    let relative = Path::new(&v.path).strip_prefix(root).ok()?.to_str()?;
    if relative
        .split('/')
        .any(|s| s.is_empty() || matches!(s, "." | ".."))
        || relative.contains('\\')
    {
        return None;
    }
    let (folder, name) = relative.rsplit_once('/').unwrap_or(("", relative));
    let file = tree::held::open(root, relative).ok()?;
    let meta = file.metadata().ok()?;
    if v.size <= 0 || meta.len() != v.size as u64 || !meta.is_file() {
        return None;
    }
    if let Some(expected) = &v.print
        && singularr_platform::placement::sampled_print(&file)
            .ok()?
            .as_str()
            != expected
    {
        return None;
    }
    let directory = || {
        tree::folder_metadata(root, folder)
            .ok()
            .map(|m| crate::import::examine::version(&m))
    };
    let version = directory()?;
    // A filesystem can report equal modification times for two directory
    // changes. Recheck the matching entries before reusing a cached listing.
    let stem = video_stem(name)?;
    let fresh = folders.get(folder).is_some_and(|old| {
        old.version == version
            && old.entries.iter().all(|entry| {
                if track(stem, &entry.relative).is_none() {
                    return true;
                }
                let path = if folder.is_empty() {
                    entry.relative.clone()
                } else {
                    format!("{folder}/{}", entry.relative)
                };
                // A linked file changes without its folder: its size is read again.
                match entry.link {
                    Some(_) => tree::held::open(root, &path)
                        .and_then(|f| f.metadata())
                        .is_ok_and(|m| m.len() == entry.size),
                    None => {
                        tree::stat(root, &path).ok().flatten() == Some((entry.kind, entry.size))
                    }
                }
            })
    });
    if !fresh {
        let entries = tree::held::list(root, folder, FOLDER_LIMIT).ok()??;
        folders.insert(
            folder.to_owned(),
            Listing {
                version: version.clone(),
                entries,
            },
        );
    }
    let entries = &folders.get(folder)?.entries;
    let tracks = matching_tracks(entries, name)?;
    let tracks = tracks.into_iter().map(|(_, t)| t).collect();
    if directory()? != version {
        return None;
    }
    let after = tree::held::open(root, relative).ok()?.metadata().ok()?;
    if crate::import::examine::version(&meta) != crate::import::examine::version(&after) {
        return None;
    }
    Some(tracks)
}

pub(crate) async fn inspect(roots: &[String], videos: Vec<Video>) -> HashMap<String, SidecarScan> {
    let roots = roots.to_vec();
    if videos.is_empty() {
        return HashMap::new();
    }
    tokio::task::spawn_blocking(move || {
        let mut folders = HashMap::new();
        let mut scans = HashMap::new();
        // A manager and a server can report the same path. When their sizes
        // differ, neither may inherit a successful scan from the other.
        let mut inputs = std::collections::BTreeMap::new();
        for video in videos {
            inputs
                .entry(video.path.clone())
                .and_modify(|old: &mut Option<Video>| {
                    if old
                        .as_ref()
                        .is_some_and(|v| v.size != video.size || v.print != video.print)
                    {
                        *old = None;
                    }
                })
                .or_insert(Some(video));
        }
        for (path, input) in inputs.into_iter().take(VIDEO_LIMIT) {
            let Some(video) = input else {
                scans.insert(path, SidecarScan { tracks: None });
                continue;
            };
            let path = Path::new(&video.path);
            let Some(root) = roots.iter().find(|r| path.starts_with(r)) else {
                continue;
            };
            if folders.len() >= 32 {
                folders.clear();
            }
            let tracks = scan(Path::new(root), &video, &mut folders);
            scans.insert(video.path, SidecarScan { tracks });
        }
        scans
    })
    .await
    .unwrap_or_default()
}

/// Name the subtitle files beside each file: its copy, its path as shown, its size and its facts. One
/// that a media server lists is looked for where this host has its folder.
pub(crate) async fn beside(
    pool: &sqlx::PgPool,
    roots: &[String],
    files: Vec<(Option<i64>, Option<String>, i64, &mut FileMedia)>,
) -> Result<(), sqlx::Error> {
    let copies: Vec<i64> = files.iter().filter_map(|f| f.0).collect();
    let here = defined::here(pool, &copies).await?;
    let files: Vec<(Video, &mut FileMedia)> = files
        .into_iter()
        .filter_map(|(copy, shown, size, media)| {
            let path = copy.and_then(|c| here.get(&c).cloned()).or(shown)?;
            let print = None;
            Some((Video { path, size, print }, media))
        })
        .collect();
    let scans = inspect(roots, files.iter().map(|(v, _)| v.clone()).collect()).await;
    for (video, media) in files {
        media.sidecars = scans.get(&video.path).cloned();
    }
    Ok(())
}

// A placement receipt is local evidence only. It neither changes the catalog nor
// marks the request available while a media server has yet to confirm the file.
#[derive(sqlx::FromRow)]
struct Pending {
    delivery_act: Option<i64>,
    destination: String,
    size_bytes: i64,
    print: String,
    library: String,
    season: Option<i32>,
    episodes: Vec<i32>,
    edition: Option<String>,
}

pub(crate) async fn placed(
    pool: &sqlx::PgPool,
    roots: &[String],
    tmdb: i64,
    kind: &str,
    can_read_delivery: bool,
) -> Result<Vec<crate::metadata::record::PlacedVideo>, sqlx::Error> {
    let rows=sqlx::query_as::<_,Pending>(
        "SELECT DISTINCT ON (f.destination) f.destination,f.size_bytes,f.print,g.act_id AS delivery_act,
             d.definition->'choices'->>'displayName' AS library,f.season,f.episodes,coalesce(f.cut_label,i.edition) AS edition
         FROM native_import_files f JOIN native_imports i ON i.id=f.import_id
         JOIN defined_libraries d ON d.id=i.library_id AND NOT d.archived AND d.revision=i.library_revision
         LEFT JOIN native_grabs g ON $4 AND g.act_id=i.grab_act_id
            AND g.client=i.client AND g.download_id=i.download_id AND g.protocol=i.protocol
            AND g.library_id=i.library_id AND g.library_revision=i.library_revision
            AND g.kind=i.kind AND g.tmdb_id=i.tmdb_id AND g.release=i.release
            AND g.intent_id IS NOT DISTINCT FROM i.intent_id AND g.edition IS NOT DISTINCT FROM i.edition
            AND g.season IS NOT DISTINCT FROM i.season AND g.episodes=i.episodes
         WHERE i.tmdb_id=$1 AND (i.title_id IS NULL OR EXISTS(
              SELECT FROM titles t WHERE t.id=i.title_id AND t.kind=i.kind AND t.tmdb_id=i.tmdb_id))
           AND (SELECT count(*) FROM titles t WHERE t.kind=i.kind AND t.tmdb_id=i.tmdb_id)<=1
           AND i.kind=$2 AND d.definition->>'kind'=$2
           AND d.definition->'choices'->>'mode'='native' AND d.definition->'choices'->>'displayName' IS NOT NULL
           AND f.state='placed' AND f.kind='video' AND f.placed_at IS NOT NULL
           AND f.size_bytes>0 AND f.print IS NOT NULL AND f.in_server_at IS NULL
           AND f.destination=f.receipt->>'path' AND f.destination=f.placement->>'destination'
           AND f.receipt->'output'->>'sha256'=f.placement->'output'->>'sha256'
           AND f.receipt->'output'->>'bytes'=f.size_bytes::text
           AND EXISTS (SELECT FROM jsonb_array_elements(d.definition->'destinations') dst
               WHERE dst->>'root'=ANY($3) AND starts_with(f.destination, rtrim(dst->>'root','/')||'/'||
                 CASE WHEN coalesce(dst->>'relative','')='' THEN '' ELSE (dst->>'relative')||'/' END))
         ORDER BY f.destination,f.placed_at DESC LIMIT 12")
        .bind(tmdb).bind(kind).bind(roots).bind(can_read_delivery).fetch_all(pool).await?;
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let videos = rows
        .iter()
        .map(|row| Video {
            path: row.destination.clone(),
            size: row.size_bytes,
            print: Some(row.print.clone()),
        })
        .collect();
    let mut results = inspect(roots, videos).await;
    Ok(rows
        .into_iter()
        .filter_map(|r| {
            let scan = results.remove(&r.destination)?;
            // Never display a stale receipt as a video that is still present.
            scan.tracks.as_ref()?;
            Some(crate::metadata::record::PlacedVideo {
                delivery_act: r.delivery_act,
                file_name: Path::new(&r.destination).file_name()?.to_str()?.to_owned(),
                library: r.library,
                edition: r.edition,
                season: r.season,
                episodes: r.episodes,
                sidecars: scan,
            })
        })
        .collect())
}
#[cfg(test)]
mod tests {
    use super::*;
    fn entry(name: &str) -> Entry {
        Entry {
            relative: name.into(),
            kind: EntryKind::File,
            size: 12,
            modified: None,
            inode: None,
            link: None,
            target: None,
        }
    }

    #[test]
    fn a_sidecar_belongs_to_an_exact_video_and_edition() {
        let video = "Film (2020) {edition-Extended}.mkv";
        let entries = [
            entry(video),
            entry("Film (2020).en.srt"),
            entry("Film (2020) {edition-Theatrical}.en.vtt"),
            entry("Film (2020) {edition-Extended}.en.forced.SRT"),
            entry("Film (2020) {edition-Extended}.fr.SDH.ass"),
            entry("Film (2020) {edition-Extended}.pt-BR.vtt"),
            entry("Film (2020) {edition-Extended}.2.en.sdh.srt"),
            entry("Film (2020) {edition-Extended}.1.en.srt"),
            entry("Film (2020) {edition-Extended}.director.srt"),
        ];
        assert!(track("Film", "Film.DC.srt").is_none());
        let overlap = [
            entry("Film.mkv"),
            entry("Film.en.mkv"),
            entry("Film.en.srt"),
        ];
        for file in ["Film.mkv", "Film.en.mkv"] {
            assert!(matching_tracks(&overlap, file).is_none());
        }
        let (names, tracks): (Vec<_>, Vec<_>) = matching_tracks(&entries, video)
            .unwrap()
            .into_iter()
            .unzip();
        assert_eq!(tracks.len(), 4);
        assert_eq!(names[0], "Film (2020) {edition-Extended}.2.en.sdh.srt");
        // The second English one, by its number.
        assert_eq!(tracks[0].language.as_deref(), Some("en"));
        assert!(tracks[0].sdh && !tracks[0].forced);
        assert!(tracks[1].forced && !tracks[1].sdh);
        assert_eq!(tracks[1].codec, "srt");
        assert_eq!(tracks[2].language.as_deref(), Some("fr"));
        assert!(tracks[2].sdh);
        assert_eq!(tracks[3].language.as_deref(), Some("pt-br"));
        assert!(matching_tracks(&entries, "Film (2020).mkv").is_none());
        let mut ambiguous = entries.to_vec();
        ambiguous.push(entry("Film (2020) {edition-Extended}.mp4"));
        assert!(matching_tracks(&ambiguous, video).is_none());
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn exact_episode_identity_is_rechecked_with_each_listing() {
        use std::fs;
        use std::os::unix::fs::symlink;
        let temp = crate::music::scan::tests::TempDir::new("subtitles");
        let parent = &temp.0;
        let root = parent.join("library");
        let folder = root.join("Series");
        fs::create_dir_all(&folder).unwrap();
        let video = folder.join("Show.S01E01E02.mkv");
        fs::write(&video, b"media").unwrap();
        fs::write(folder.join("Show.S01E01.en.srt"), b"other").unwrap();
        let side = folder.join("Show.S01E01E02.en.srt");
        fs::write(&side, b"track").unwrap();
        let v = Video {
            path: video.to_str().unwrap().to_string(),
            size: 5,
            print: Some(
                singularr_platform::placement::sampled_print(&fs::File::open(&video).unwrap())
                    .unwrap(),
            ),
        };
        let check = |video: Video| {
            let root = root.clone();
            async move {
                inspect(&[root.to_str().unwrap().into()], vec![video.clone()])
                    .await
                    .remove(&video.path)
            }
        };
        let stale = Video {
            size: 4,
            ..v.clone()
        };
        for pair in [vec![v.clone(), stale.clone()], vec![stale, v.clone()]] {
            assert!(
                inspect(&[root.to_str().unwrap().into()], pair).await[&v.path]
                    .tracks
                    .is_none()
            );
        }
        let mut listings = HashMap::new();
        assert_eq!(scan(&root, &v, &mut listings).unwrap().len(), 1);
        let tracks = check(v.clone()).await.unwrap().tracks.unwrap();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].language.as_deref(), Some("en"));
        fs::remove_file(&side).unwrap();
        assert_eq!(scan(&root, &v, &mut listings), Some(vec![]));
        assert_eq!(check(v.clone()).await.unwrap().tracks, Some(vec![]));
        let outside = parent.join("private.srt");
        fs::write(&outside, b"outside").unwrap();
        symlink(&outside, &side).unwrap();
        assert!(check(v.clone()).await.unwrap().tracks.is_none());
        fs::remove_file(&side).unwrap();
        fs::write(&video, b"other").unwrap();
        assert!(check(v.clone()).await.unwrap().tracks.is_none());
        fs::rename(&video, folder.join("renamed.mkv")).unwrap();
        assert!(check(v.clone()).await.unwrap().tracks.is_none());
        symlink(&outside, &video).unwrap();
        assert!(check(v.clone()).await.unwrap().tracks.is_none());
        let changed = Video {
            path: outside.to_str().unwrap().to_string(),
            ..v.clone()
        };
        assert!(check(changed).await.is_none());
        fs::rename(&folder, parent.join("elsewhere")).unwrap();
        symlink(parent.join("elsewhere"), &folder).unwrap();
        assert!(check(v).await.unwrap().tracks.is_none());
        assert_eq!(fs::read(outside).unwrap(), b"outside");
    }
}
