//! What the API asks about the music libraries, the scan that keeps them, and the cover files.

use super::model::{
    AlbumDetail, AlbumPage, AlbumProblem, AlbumQuery, AlbumSummary, ArtistDetail, ArtistQuery,
    ArtistSummary, Track,
};
use super::scan::{self, AUDIO, CoverError, MusicTree, ScannedAlbum};
use super::store::{self, AlbumFilter, ArtistFilter};
use crate::catalog::folders::{self, FolderLibrary, ScanRefusal};
use crate::core::error::{AppError, AppResult};
use crate::core::journal::{Journal, event};
use crate::core::model::{Page, Paging, ScanReport};
use crate::core::observe;
use crate::core::runtime::{self, Cx, Done, Failed, Handler};
use crate::core::units;
use async_trait::async_trait;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

pub const FOLDER: &str = "music";

/// The mount music libraries take their folders from, and the lock that keeps two scans of the
/// music libraries from running at once.
#[derive(Debug, Default)]
pub struct MusicLibrary {
    lock: tokio::sync::Mutex<()>,
    mount: String,
}

impl MusicLibrary {
    /// `mount`: the folder music libraries choose their folders under (`SINGULARR_MUSIC_ROOT`).
    /// Each scan and each cover read checks a library's folder against it.
    pub fn new(mount: &str) -> Self {
        Self {
            lock: tokio::sync::Mutex::default(),
            mount: mount.to_string(),
        }
    }
}

fn words(q: Option<&str>) -> Vec<String> {
    q.unwrap_or("")
        .split_whitespace()
        .map(str::to_string)
        .collect()
}

fn format_filter(format: Option<&str>, mixed: bool) -> AppResult<Option<String>> {
    let Some(format) = format
        .map(|f| f.trim().to_ascii_lowercase())
        .filter(|f| !f.is_empty())
    else {
        return Ok(None);
    };
    if AUDIO.contains(&format.as_str()) || (mixed && format == "mixed") {
        Ok(Some(format))
    } else {
        Err(AppError::bad_request(format!(
            "format is one of {}{}, not `{format}`",
            AUDIO.join(", "),
            if mixed { ", mixed" } else { "" }
        )))
    }
}

pub async fn artists(pool: &PgPool, q: &ArtistQuery) -> AppResult<Page<ArtistSummary>> {
    let f = ArtistFilter {
        words: words(q.q.as_deref()),
        format: format_filter(q.format.as_deref(), false)?,
    };
    let paging = Paging::new(q.page, q.per_page);
    let (items, total) = store::artists(pool, &f, paging).await?;
    Ok(Page::new(items, paging, total))
}

/// What wants attention in an album folder.
pub fn problems(a: &AlbumSummary) -> Vec<AlbumProblem> {
    let mut out = Vec::new();
    let mut add = |kind: &str, text: String| {
        out.push(AlbumProblem {
            album_id: a.id,
            album: a.name.clone(),
            kind: kind.to_string(),
            text,
        })
    };
    if a.track_count == 0 {
        add("empty", "No audio files".to_string());
    }
    if !a.has_cover {
        add("missing_cover", "No cover image".to_string());
    }
    if a.year.is_none() {
        let text = if a.folder.trim_end().ends_with("(0000)") {
            "Year 0000 in folder name"
        } else {
            "No year in folder name"
        };
        add("no_year", text.to_string());
    }
    if a.duplicate {
        add("duplicate", "Duplicate album name".to_string());
    }
    if a.formats.len() > 1 {
        add(
            "mixed_formats",
            format!("Mixed formats: {}", a.formats.join(", ")),
        );
    }
    out
}

async fn details(pool: &PgPool, albums: Vec<AlbumSummary>) -> AppResult<Vec<AlbumDetail>> {
    let ids: Vec<i64> = albums.iter().map(|a| a.id).collect();
    let mut tracks: HashMap<i64, Vec<Track>> = HashMap::new();
    for row in store::tracks(pool, &ids).await? {
        tracks.entry(row.album_id).or_default().push(row.track);
    }
    let mut out = Vec::with_capacity(albums.len());
    for album in albums {
        let album = album.finish();
        let duplicates = if album.duplicate {
            store::duplicates_of(pool, album.id).await?
        } else {
            Vec::new()
        };
        out.push(AlbumDetail {
            tracks: tracks.remove(&album.id).unwrap_or_default(),
            problems: problems(&album),
            duplicates,
            album,
        });
    }
    Ok(out)
}

pub async fn artist(pool: &PgPool, id: i64) -> AppResult<ArtistDetail> {
    let artist = store::artist(pool, id)
        .await?
        .ok_or_else(|| AppError::not_found(format!("There is no artist {id}.")))?;
    let albums = details(pool, store::artist_albums(pool, id).await?).await?;
    let problems = albums
        .iter()
        .flat_map(|a| a.problems.iter().cloned())
        .collect();
    Ok(ArtistDetail {
        artist,
        albums,
        problems,
    })
}

pub async fn albums(pool: &PgPool, q: &AlbumQuery) -> AppResult<AlbumPage> {
    let f = AlbumFilter {
        format: format_filter(q.format.as_deref(), true)?,
        missing_cover: q.missing_cover,
        no_year: q.no_year,
        duplicates: q.duplicates,
        artist: q.artist,
        words: words(q.q.as_deref()),
    };
    let sort = q
        .sort
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("artist");
    let (name, reversed) = match sort.strip_prefix('-') {
        Some(rest) => (rest, true),
        None => (sort, false),
    };
    // Names and the artist read A to Z; the numbers and the date read largest first.
    let natural_desc = matches!(name, "year" | "size" | "tracks" | "added");
    let order = store::album_order(name, natural_desc != reversed).ok_or_else(|| {
        AppError::bad_request(format!(
            "sort is one of artist, name, year, size, tracks, added, not `{sort}`"
        ))
    })?;
    let paging = Paging::new(q.page, q.per_page);
    let (items, total) = store::albums(pool, &f, order, paging).await?;
    Ok(AlbumPage {
        items: items.into_iter().map(AlbumSummary::finish).collect(),
        page: paging.page,
        per_page: paging.per_page,
        total,
        counts: store::counts(pool).await?,
    })
}

pub async fn album(pool: &PgPool, id: i64) -> AppResult<AlbumDetail> {
    let album = store::album(pool, id)
        .await?
        .ok_or_else(|| AppError::not_found(format!("There is no album {id}.")))?;
    details(pool, vec![album])
        .await?
        .pop()
        .ok_or_else(|| AppError::Internal("the album view was not built".to_string()))
}

/// An album's cover from disk, under the library folder the album was found in, while that folder
/// lies under the music mount and is no link: its bytes and content type.
pub async fn cover(
    pool: &PgPool,
    lib: &MusicLibrary,
    id: i64,
) -> AppResult<(Vec<u8>, &'static str)> {
    let (root, rel) = store::cover_path(pool, id)
        .await?
        .ok_or_else(|| AppError::not_found(format!("There is no album {id}.")))?;
    let rel =
        rel.ok_or_else(|| AppError::not_found(format!("Album {id} has no cover in its folder.")))?;
    let mount = lib.mount.clone();
    let read = tokio::task::spawn_blocking(move || {
        let folder = folders::resolve(&mount, &root).map_err(CoverError::NotFound)?;
        scan::read_cover(&folder, &rel)
    })
    .await
    .map_err(|e| AppError::Internal(e.to_string()))?;
    match read {
        Ok(found) => Ok(found),
        Err(CoverError::TooLarge(bytes)) => Err(AppError::NotFound(format!(
            "The cover of album {id} is {bytes} bytes, more than the {} served.",
            scan::MAX_COVER_BYTES
        ))),
        Err(CoverError::NotFound(why)) => Err(AppError::NotFound(format!(
            "The cover of album {id} cannot be served: {why}."
        ))),
    }
}

/// A scan that finds nothing where albums are known, or far fewer than are known, is refused:
/// a folder that is not mounted must not read as every album removed. It counts per folder of
/// the library: a folder the owner took out of the library is no short listing.
fn implausible(known: usize, found: usize) -> bool {
    (found == 0 && known > 0) || (known >= 20 && found * 2 < known)
}

fn facts_hash(album: &ScannedAlbum) -> String {
    let text = serde_json::to_string(album).unwrap_or_default();
    hex::encode(Sha256::digest(text.as_bytes()))
}

#[derive(Debug, thiserror::Error)]
pub enum ApplyError {
    #[error(transparent)]
    Db(#[from] sqlx::Error),
    #[error("{root} lists {found} albums where {known} are known. The scan was not applied.")]
    Implausible {
        root: String,
        known: usize,
        found: usize,
        /// The albums known there that the scan did not find.
        gone: usize,
    },
}

impl ApplyError {
    /// The short listing refused, for the library's scan state.
    pub fn refusal(&self) -> Option<ScanRefusal> {
        match self {
            ApplyError::Implausible {
                root,
                known,
                found,
                gone,
            } => Some(ScanRefusal {
                folder: root.clone(),
                known: i64::try_from(*known).unwrap_or(i64::MAX),
                found: i64::try_from(*found).unwrap_or(i64::MAX),
                gone: i64::try_from(*gone).unwrap_or(i64::MAX),
            }),
            ApplyError::Db(_) => None,
        }
    }
}

/// Write what a scan of one library found in its folders (each folder with its tree): new
/// albums, albums whose files changed, and albums that are gone, with an `album_added` or
/// `album_removed` event for each new or gone one. The albums of a folder the library no longer
/// has are gone. `apply`: the folder whose short listing the owner applies in this run, and the
/// albums the owner confirmed gone there; a folder that would lose more is refused again.
pub async fn apply(
    pool: &PgPool,
    journal: &Journal,
    library_id: &str,
    trees: &[(String, MusicTree)],
    actor: &str,
    apply: Option<(&str, usize)>,
) -> Result<ScanReport, ApplyError> {
    let mut tx = journal.begin(pool).await?;
    let stored = store::stored_albums(tx.conn(), library_id).await?;
    for (root, tree) in trees {
        let known = stored.iter().filter(|s| s.root == *root).count();
        let found = tree.albums.len();
        if implausible(known, found) {
            let here: HashSet<(&str, &str)> = tree
                .albums
                .iter()
                .map(|a| (a.artist_folder.as_str(), a.folder.as_str()))
                .collect();
            let gone = stored
                .iter()
                .filter(|s| {
                    s.root == *root
                        && !here.contains(&(s.artist_folder.as_str(), s.folder.as_str()))
                })
                .count();
            if apply.is_some_and(|(folder, confirmed)| folder == root.as_str() && gone <= confirmed)
            {
                continue;
            }
            return Err(ApplyError::Implausible {
                root: root.clone(),
                known,
                found,
                gone,
            });
        }
    }
    let mut artist_ids: HashMap<(&str, &str), i64> = HashMap::new();
    for (root, tree) in trees {
        for folder in &tree.artists {
            let id = store::upsert_artist(
                tx.conn(),
                library_id,
                root,
                folder,
                &scan::sort_name(folder),
            )
            .await?;
            artist_ids.insert((root.as_str(), folder.as_str()), id);
        }
    }
    let by_key: HashMap<(&str, &str, &str), &store::StoredAlbum> = stored
        .iter()
        .map(|s| {
            (
                (s.root.as_str(), s.artist_folder.as_str(), s.folder.as_str()),
                s,
            )
        })
        .collect();
    let mut seen: HashSet<(&str, &str, &str)> = HashSet::new();
    let mut report = ScanReport {
        folder: FOLDER.to_string(),
        found: trees.iter().map(|(_, t)| t.albums.len() as i64).sum(),
        ..ScanReport::default()
    };
    let mut events = Vec::new();
    for (root, tree) in trees {
        for album in &tree.albums {
            let key = (
                root.as_str(),
                album.artist_folder.as_str(),
                album.folder.as_str(),
            );
            seen.insert(key);
            let Some(&artist_id) = artist_ids.get(&(root.as_str(), album.artist_folder.as_str()))
            else {
                continue;
            };
            let hash = facts_hash(album);
            match by_key.get(&key) {
                None => {
                    let id = store::insert_album(tx.conn(), artist_id, album, &hash).await?;
                    store::replace_tracks(tx.conn(), id, &album.tracks).await?;
                    report.added += 1;
                    events.push(event(
                        "album_added",
                        "album",
                        id,
                        actor,
                        json!({
                            "artist": album.artist_folder,
                            "album": album.name,
                            "folder": album.folder,
                            "year": album.year,
                            "tracks": album.tracks.len(),
                            "formats": album.formats(),
                            "cover": album.cover_path.is_some(),
                            "library": library_id,
                        }),
                    ));
                }
                Some(s) if s.facts_hash != hash => {
                    store::update_album(tx.conn(), s.id, album, &hash).await?;
                    store::replace_tracks(tx.conn(), s.id, &album.tracks).await?;
                    report.changed += 1;
                }
                Some(_) => {}
            }
        }
    }
    for s in &stored {
        if seen.contains(&(s.root.as_str(), s.artist_folder.as_str(), s.folder.as_str())) {
            continue;
        }
        store::delete_album(tx.conn(), s.id).await?;
        report.removed += 1;
        events.push(event(
            "album_removed",
            "album",
            s.id,
            actor,
            json!({ "artist": s.artist_folder, "album": s.name, "folder": s.folder, "library": library_id }),
        ));
    }
    store::delete_empty_artists(tx.conn()).await?;
    report.events = events.len() as i64;
    tx.append(events).await?;
    tx.commit().await?;
    Ok(report)
}

/// Read every folder of a library, each as it stands under the mount (outside it, or a link,
/// it cannot be read). Fails when one of them cannot be read: the library's scan then changes
/// nothing. Each tree is kept under the folder as the library holds it.
fn walk(mount: &str, list: &[String]) -> Result<Vec<(String, MusicTree)>, String> {
    list.iter()
        .map(|f| {
            let path = folders::resolve(mount, f)?;
            scan::scan(&path).map(|tree| (f.clone(), tree))
        })
        .collect()
}

/// Scan one music library's folders under `mount` now and apply what they hold; its scan is
/// recorded, with the short listing it refused. A library whose folders overlap another folder
/// the scan reads fails and changes nothing. `apply_folder`: the folder whose short listing the
/// owner applies in this run, with the albums confirmed gone.
pub async fn scan_library(
    pool: &PgPool,
    journal: &Journal,
    library: &FolderLibrary,
    mount: &str,
    actor: &str,
    apply_folder: Option<(&str, usize)>,
) -> AppResult<ScanReport> {
    let started = Instant::now();
    let list = library.folders.clone();
    let mount = mount.to_string();
    let walked = match &library.overlap {
        Some(why) => Err(why.clone()),
        None => tokio::task::spawn_blocking(move || walk(&mount, &list))
            .await
            .map_err(|e| AppError::Internal(e.to_string()))?,
    };
    let mut refused = None;
    let outcome = match walked {
        Ok(trees) => match apply(pool, journal, &library.id, &trees, actor, apply_folder).await {
            Ok(r) => Ok((r, trees)),
            Err(ApplyError::Db(e)) => Err(AppError::Db(e)),
            Err(other) => {
                refused = other.refusal();
                Err(AppError::Upstream(other.to_string()))
            }
        },
        Err(e) => Err(AppError::Upstream(e)),
    };
    let took = started.elapsed();
    let took_ms = i64::try_from(took.as_millis()).unwrap_or(i64::MAX);
    observe::sync_pass(FOLDER, "scan", took, outcome.is_ok());
    match outcome {
        Ok((mut report, trees)) => {
            report.took_ms = took_ms;
            let counts = json!({
                "artists": trees.iter().map(|(_, t)| t.artists.len()).sum::<usize>(),
                "albums": trees.iter().map(|(_, t)| t.albums.len()).sum::<usize>(),
                "tracks": trees.iter().flat_map(|(_, t)| t.albums.iter()).map(|a| a.tracks.len()).sum::<usize>(),
                "skipped": trees.iter().map(|(_, t)| t.skipped).sum::<usize>(),
            });
            folders::record_scan(pool, library, true, took_ms, None, &counts, None).await?;
            Ok(report)
        }
        // A scan whose lease was lost commits nothing: its scan state stays the last run's.
        Err(AppError::Db(e)) if crate::core::runtime::lost(&e) => Err(AppError::Db(e)),
        Err(e) => {
            let message = e.to_string();
            if let Err(db) = folders::record_scan(
                pool,
                library,
                false,
                took_ms,
                Some(&message),
                &json!({}),
                refused.as_ref(),
            )
            .await
            {
                tracing::warn!(error = %db, "the music scan state could not be recorded");
            }
            Err(e)
        }
    }
}

/// Scan every music library now. One scan at a time; a second caller waits for the first and
/// then scans again. A library whose folders cannot be read keeps its rows and its failure; the
/// others are scanned, and the first failure is the answer.
pub async fn scan(
    pool: &PgPool,
    journal: &Journal,
    lib: &MusicLibrary,
    actor: &str,
) -> AppResult<ScanReport> {
    scan_with(pool, journal, lib, actor, None).await
}

/// [`scan`], with one library's refused short listing applied in this run, as far as the albums
/// the owner confirmed gone. The albums of archived libraries go first, each journaled.
pub async fn scan_with(
    pool: &PgPool,
    journal: &Journal,
    lib: &MusicLibrary,
    actor: &str,
    apply: Option<folders::Applied<'_>>,
) -> AppResult<ScanReport> {
    let _one_at_a_time = lib.lock.lock().await;
    {
        let mut tx = journal.begin(pool).await?;
        let gone = store::forget_archived(tx.conn()).await?;
        let events = gone
            .into_iter()
            .map(|g| {
                event(
                    "album_removed",
                    "album",
                    g.id,
                    actor,
                    json!({ "artist": g.artist_folder, "album": g.name, "folder": g.folder, "library": g.library }),
                )
            })
            .collect();
        tx.append(events).await?;
        tx.commit().await?;
    }
    let mut total = ScanReport {
        folder: FOLDER.to_string(),
        ..ScanReport::default()
    };
    let mut failed = None;
    for library in folders::active(pool, &["music"]).await? {
        let applied = apply
            .filter(|a| a.library == library.id)
            .map(|a| (a.folder, a.gone));
        match scan_library(pool, journal, &library, &lib.mount, actor, applied).await {
            Ok(r) => {
                total.found += r.found;
                total.added += r.added;
                total.removed += r.removed;
                total.changed += r.changed;
                total.events += r.events;
                total.took_ms += r.took_ms;
            }
            Err(AppError::Db(e)) if crate::core::runtime::lost(&e) => return Err(AppError::Db(e)),
            Err(e) => {
                tracing::warn!(library = %library.id, error = %e, "a music library could not be scanned");
                failed.get_or_insert(e);
            }
        }
    }
    match failed {
        Some(e) => Err(e),
        None => Ok(total),
    }
}

/// The key of the music libraries' scan in the job runtime.
pub const JOB: &str = "folder:music";

/// The music libraries' job: the scan, its writes through a journal fenced by the run's lease. The
/// events name the payload's actor when a person asked for the run (`{"actor": ...}`). They name
/// `scan:music` otherwise. The run's value is the scan's report.
pub struct ScanJob {
    pub pool: PgPool,
    pub journal: Journal,
    pub lib: Arc<MusicLibrary>,
}

#[async_trait]
impl Handler for ScanJob {
    async fn run(&self, cx: Cx) -> Result<Done, Failed> {
        let actor = cx
            .job
            .payload
            .get("actor")
            .and_then(Value::as_str)
            .unwrap_or("scan:music")
            .to_string();
        // A short listing the owner applies, as far as the albums confirmed gone: this run only.
        let applied = cx.job.payload.get("apply").and_then(|a| {
            Some((
                a.get("library")?.as_str()?.to_string(),
                a.get("folder")?.as_str()?.to_string(),
                usize::try_from(a.get("gone")?.as_u64()?).ok()?,
            ))
        });
        let journal = self.journal.fenced(Arc::new(cx.lease));
        let apply = applied
            .as_ref()
            .map(|(library, folder, gone)| folders::Applied {
                library,
                folder,
                gone: *gone,
            });
        match scan_with(&self.pool, &journal, &self.lib, &actor, apply).await {
            Ok(r) => {
                if r.added + r.removed + r.changed > 0 {
                    tracing::info!(
                        added = r.added,
                        removed = r.removed,
                        changed = r.changed,
                        albums = r.found,
                        "music library updated"
                    );
                }
                Ok(Done {
                    detail: format!(
                        "{}, {} added, {} removed, {} changed",
                        units::counted(r.found, "album", "albums"),
                        units::count(r.added),
                        units::count(r.removed),
                        units::count(r.changed)
                    ),
                    value: serde_json::to_value(&r).ok(),
                    again: None,
                })
            }
            Err(e) => {
                tracing::warn!(error = %e, "music scan failed");
                Err(Failed {
                    error: e.to_string(),
                    class: Some(e.code().to_string()),
                    again: None,
                })
            }
        }
    }
}

/// Scan the folder now through its job and answer with what the run found. A run that is going
/// when asked is let end. The folder is then scanned again. The events name `actor`.
pub async fn scan_now(pool: &PgPool, actor: &str) -> AppResult<ScanReport> {
    let ended = runtime::run_and_wait(pool, JOB, json!({ "actor": actor }))
        .await?
        .ok_or_else(|| AppError::Internal("the music libraries have no scan job".to_string()))?;
    report_of(ended)
}

/// Scan the music libraries once through their job with one library's refused short listing
/// applied, as far as the albums confirmed gone: a run of its own, the flag in its payload only.
/// The events name `actor`.
pub async fn apply_now(
    pool: &PgPool,
    actor: &str,
    applied: folders::Applied<'_>,
) -> AppResult<ScanReport> {
    let payload = json!({ "actor": actor, "apply": {
        "library": applied.library, "folder": applied.folder, "gone": applied.gone } });
    let ended = folders::run_own(pool, JOB, payload)
        .await?
        .ok_or_else(|| AppError::Internal("the music libraries have no scan job".to_string()))?;
    report_of(ended)
}

fn report_of(ended: runtime::Ended) -> AppResult<ScanReport> {
    if ended.ok() {
        return serde_json::from_value(ended.value.unwrap_or_default())
            .map_err(|e| AppError::Internal(format!("the music scan's report: {e}")));
    }
    let error = ended.error.unwrap_or_else(|| ended.state.clone());
    Err(match ended.class.as_deref() {
        Some("singularr.upstream") => AppError::Upstream(error),
        Some("singularr.database") => AppError::Db(sqlx::Error::Protocol(error)),
        _ => AppError::Internal(error),
    })
}
