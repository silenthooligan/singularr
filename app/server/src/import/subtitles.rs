//! Text subtitles Singularr writes beside a Native library's videos (#660).
//!
//! - **The record** (`library_subtitles`): each subtitle with its video, its language, where it came
//!   from and the hash of its content. Only a file with that content is ever replaced or removed.
//! - **From a download** ([`collect`]): once an import placed a file, the subtitles of its download
//!   are read, each given to its video and named after it. What cannot be told is left out, with
//!   why. Nothing here holds or fails the import.
//! - **The writes** ([`queue`]): one act `write-subtitles` per video, for the placement worker, while
//!   the owner allows it. Every step is safe to repeat.
//! - **With the video**: a renamed video's subtitles take its new name and a deleted one's go aside
//!   with it ([`moved`]). A replaced one's are taken away, and those the new file's download does
//!   not bring go beside the new file ([`follow`]); the original's return with it.
pub(crate) mod names;

use self::names::{Named, UNCLEAR, Video, beside, named, video_of};
use super::model::{FileRow, ImportRow, kept};
use super::place::{self, call, wire};
use super::{ImportDeps, NO_WORKER, READ_ONLY, mapped, store};
use crate::catalog::defined::{self, DefinedLibrary};
use crate::core::error::{AppError, AppResult};
use crate::core::model::Area;
use crate::core::outbox::{
    ACCESS, Act, Confirmation, Deliver, Delivered, EnqueueError, Enqueued, Held, NewAct, Outbox,
    Plan, REFUSED, UNAVAILABLE,
};
use crate::core::units::counted;
use crate::engines::access::{AccessBook, PLACEMENT, WRITE_SUBTITLES};
use crate::processing::sends::{NO_SYNC, SYNC_IS_OFF};
use crate::subtitles::schedule::VideoRow;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use singularr_platform::placement::{
    Content, FileChange, SUBTITLE_BYTES, SubtitleFile, is_text_subtitle, subtitle_format,
};
use singularr_platform::storage::tree;
use sqlx::{PgConnection, PgPool};
use std::collections::{HashMap, HashSet};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use utoipa::ToSchema;
use uuid::Uuid;

/// Where a subtitle came from: its video's download, or the provider.
const FROM_DOWNLOAD: &str = "download";
pub use singularr_sdk::ai::AI as FROM_AI;
pub use singularr_sdk::subtitles::OPENSUBTITLES as FROM_PROVIDER;
pub use singularr_sdk::whisper::WHISPER as FROM_WHISPER;

const WAITING: &str = "waiting";
const WRITTEN: &str = "written";
const LEFT_OUT: &str = "left_out";
const REMOVING: &str = "removing";
const REMOVED: &str = "removed";
/// The states whose name is theirs.
const ACTIVE: [&str; 3] = [WAITING, WRITTEN, REMOVING];

/// Subtitles one video takes at most.
const PER_VIDEO: usize = 40;

const OFF: &str = "Writing subtitles is off";
const NOT_IMPORTED: &str = "Its video was not imported";
const NOT_TEXT: &str = "Not a text subtitle";
const TOO_BIG: &str = "Larger than 5 MB";
const TOO_MANY: &str = "The video has 40 already";
const TWICE: &str = "Same content as another one";
const GONE: &str = "No longer in the download";
const UNREADABLE: &str = "Could not be read";
const STAYS: &str = "Changed since Singularr wrote it, so it stays";
const NO_VIDEO: &str = "The video changed or is gone";

#[derive(Debug, Clone, sqlx::FromRow)]
struct Row {
    id: i64,
    library_id: String,
    kind: String,
    tmdb_id: i64,
    title: String,
    season: Option<i32>,
    episodes: Vec<i32>,
    edition: Option<String>,
    video: Option<String>,
    video_bytes: Option<i64>,
    path: Option<String>,
    language: Option<String>,
    forced: bool,
    sdh: bool,
    source: String,
    origin: String,
    release: String,
    carried: bool,
    import_id: Option<i64>,
    file_id: Option<i64>,
    score: Option<i32>,
    bytes: Option<i64>,
    sha256: Option<String>,
    content: Option<Vec<u8>>,
    replaces: Option<Value>,
    state: String,
    problem: Option<String>,
    created_at: DateTime<Utc>,
}

const ROW: &str =
    "s.id,s.library_id,s.kind,s.tmdb_id,s.title,s.season,s.episodes,s.edition,s.video,
    s.video_bytes,s.path,s.language,s.forced,s.sdh,s.source,s.origin,s.release,s.carried,s.import_id,
    s.file_id,s.score,s.bytes,s.sha256,s.content,s.replaces,s.state,s.problem,s.created_at";

impl Row {
    /// The content it was recorded with.
    fn is(&self) -> Option<Content> {
        Some(Content {
            bytes: u64::try_from(self.bytes?).ok()?,
            sha256: self.sha256.clone()?,
        })
    }

    fn named(&self) -> Named {
        Named {
            language: self.language.clone(),
            forced: self.forced,
            sdh: self.sdh,
        }
    }
}

async fn rows(
    conn: &mut PgConnection,
    filter: &str,
    key: impl for<'q> sqlx::Encode<'q, sqlx::Postgres> + sqlx::Type<sqlx::Postgres> + Send + 'static,
) -> Result<Vec<Row>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {ROW} FROM library_subtitles s WHERE {filter} ORDER BY s.id FOR UPDATE OF s"
    )))
    .bind(key)
    .fetch_all(conn)
    .await
}

/// Everything the pass does for subtitles, in turn.
pub(super) async fn pass(deps: &ImportDeps) -> Result<(), sqlx::Error> {
    collect(deps).await?;
    follow(deps).await?;
    // A removed original does not come back: what was kept for it goes.
    sqlx::query(
        "UPDATE library_subtitles s SET content=NULL,replacement=NULL FROM native_replacements r
         WHERE s.replacement=r.act_id AND r.released_at IS NOT NULL AND r.undone_at IS NULL",
    )
    .execute(&deps.pool)
    .await?;
    queue(deps).await
}

fn allowed(deps: &ImportDeps) -> bool {
    deps.socket.is_some() && deps.access.allows(PLACEMENT, WRITE_SUBTITLES)
}

// From a download ----------------------------------------------------------------------------------

/// A subtitle to record.
struct New {
    row: Row,
    content: Option<Vec<u8>>,
}

/// The imports with a file placed since their subtitles were last looked at.
async fn collect(deps: &ImportDeps) -> Result<(), sqlx::Error> {
    let due: Vec<(i64, Option<DateTime<Utc>>)> = sqlx::query_as(
        "SELECT i.id,i.subtitles_at FROM native_imports i
         WHERE (i.state='placed' OR i.closed_at IS NOT NULL) AND EXISTS (
            SELECT FROM native_import_files f WHERE f.import_id=i.id AND f.placed_at IS NOT NULL
              AND (i.subtitles_at IS NULL OR f.placed_at>i.subtitles_at))
         ORDER BY i.id LIMIT 20",
    )
    .fetch_all(&deps.pool)
    .await?;
    for (id, since) in due {
        let Some(row) = store::one(&deps.pool, id).await? else {
            continue;
        };
        let files = store::files(&deps.pool, id).await?;
        let Some(until) = files.iter().filter_map(|f| f.placed_at).max() else {
            continue;
        };
        let Some(found) = found(deps, &row, &files, since).await else {
            // The download cannot be read at the moment: it is asked again for an hour.
            continue;
        };
        let library = library(deps, &row.library_id).await?;
        let mut tx = deps.pool.begin().await?;
        let now: Option<DateTime<Utc>> =
            sqlx::query_scalar("SELECT subtitles_at FROM native_imports WHERE id=$1 FOR UPDATE")
                .bind(id)
                .fetch_one(&mut *tx)
                .await?;
        if now != since {
            continue;
        }
        for new in found {
            put(&mut tx, library.as_ref(), new).await?;
        }
        sqlx::query("UPDATE native_imports SET subtitles_at=$2 WHERE id=$1")
            .bind(id)
            .bind(until)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
    }
    Ok(())
}

async fn library(deps: &ImportDeps, id: &str) -> Result<Option<DefinedLibrary>, sqlx::Error> {
    let mut conn = deps.pool.acquire().await?;
    defined::read(&mut conn, id).await
}

/// The subtitle files of a download, each as it goes into the library or with why it does not.
/// `None`: one could not be read, and may be later.
async fn found(
    deps: &ImportDeps,
    row: &ImportRow,
    files: &[FileRow],
    since: Option<DateTime<Utc>>,
) -> Option<Vec<New>> {
    let videos: Vec<&FileRow> = files.iter().filter(|f| f.kind == "video").collect();
    let listed: Vec<Video<'_>> = videos
        .iter()
        .map(|f| Video {
            relative: &f.relative,
            season: f.season,
            episodes: &f.episodes,
        })
        .collect();
    let fresh = |f: &FileRow| f.placed_at.is_some_and(|at| since.is_none_or(|s| at > s));
    let root = mapped(deps, row.content_path.as_deref()).map(|(root, _)| root);
    let mut subtitles: Vec<&FileRow> = files.iter().filter(|f| f.kind == "subtitle").collect();
    subtitles.sort_unstable_by(|a, b| a.relative.cmp(&b.relative));
    let mut out: Vec<New> = Vec::new();
    // By video: how many it has, and how many of each name.
    let mut taken: HashMap<usize, usize> = HashMap::new();
    let mut numbers: HashMap<(usize, String), usize> = HashMap::new();
    let mut contents: HashSet<(usize, String)> = HashSet::new();
    'files: for f in subtitles {
        let of = video_of(&f.relative, &listed);
        let named = named(&f.relative, of.and_then(|(_, adds)| adds));
        let video = of.map(|(i, _)| videos[i]);
        if video.is_none() && since.is_some() || video.is_some_and(|v| kept(&v.state) && !fresh(v))
        {
            // Looked at before.
            continue;
        }
        let mut new = New {
            row: Row {
                id: 0,
                library_id: row.library_id.clone(),
                kind: row.kind.clone(),
                tmdb_id: row.tmdb_id,
                title: row.title.clone(),
                season: video.and_then(|v| v.season).or(row.season),
                episodes: video.map(|v| v.episodes.clone()).unwrap_or_default(),
                edition: video.and_then(|v| v.cut_label.clone()),
                video: video.and_then(|v| v.destination.clone()),
                video_bytes: video.and_then(|v| v.size_bytes),
                path: None,
                language: named.language.clone(),
                forced: named.forced,
                sdh: named.sdh,
                source: FROM_DOWNLOAD.to_string(),
                origin: f.name().to_string(),
                release: row.release.clone(),
                carried: false,
                import_id: Some(row.id),
                file_id: None,
                score: None,
                bytes: None,
                sha256: None,
                content: None,
                replaces: None,
                state: LEFT_OUT.to_string(),
                problem: None,
                created_at: Utc::now(),
            },
            content: None,
        };
        let why = 'read: {
            let Some((at, _)) = of else {
                break 'read UNCLEAR;
            };
            let Some(destination) = videos[at]
                .destination
                .as_deref()
                .filter(|_| fresh(videos[at]))
            else {
                break 'read NOT_IMPORTED;
            };
            let Some(format) = subtitle_format(Path::new(&f.relative)) else {
                break 'read NOT_TEXT;
            };
            if !allowed(deps) {
                break 'read OFF;
            }
            if f.size_bytes.is_some_and(|n| n as u64 > SUBTITLE_BYTES) {
                break 'read TOO_BIG;
            }
            let below = root
                .as_deref()
                .and_then(|root| f.source.strip_prefix(&format!("{root}/")));
            let (Some(root), Some(below)) = (root.as_deref(), below) else {
                break 'read UNREADABLE;
            };
            let content = match read(root, below).await {
                Ok(content) => content,
                Err(e) if e.kind() == ErrorKind::NotFound => break 'read GONE,
                Err(e) => {
                    let placed = videos[at].placed_at.unwrap_or_else(Utc::now);
                    if Utc::now() - placed < chrono::Duration::hours(1) {
                        tracing::warn!(import = row.id, error = %e, "a download's subtitle was not read");
                        return None;
                    }
                    break 'read UNREADABLE;
                }
            };
            let content = utf8(content);
            if !is_text_subtitle(Path::new(&f.relative), &content) {
                break 'read NOT_TEXT;
            }
            let is = Content::of(&content);
            if !contents.insert((at, is.sha256.clone())) {
                break 'read TWICE;
            }
            let count = taken.entry(at).or_default();
            if *count >= PER_VIDEO {
                break 'read TOO_MANY;
            }
            *count += 1;
            let number = numbers
                .entry((at, beside(destination, &named, 1, format)))
                .or_default();
            *number += 1;
            let folder = destination
                .rsplit_once('/')
                .map_or("", |(folder, _)| folder);
            let name = beside(destination, &named, *number, format);
            new.row.path = Some(format!("{folder}/{name}"));
            new.row.bytes = i64::try_from(is.bytes).ok();
            new.row.sha256 = Some(is.sha256);
            new.row.state = WAITING.to_string();
            new.content = Some(content);
            out.push(new);
            continue 'files;
        };
        new.row.problem = Some(why.to_string());
        out.push(new);
    }
    Some(out)
}

/// A file below a root, whole, up to what a subtitle may hold.
pub(crate) async fn read(root: &str, below: &str) -> std::io::Result<Vec<u8>> {
    let (root, below) = (root.to_string(), below.to_string());
    tokio::task::spawn_blocking(move || {
        let file = tree::held::open(Path::new(&root), &below)?;
        let mut content = Vec::new();
        file.take(SUBTITLE_BYTES + 1).read_to_end(&mut content)?;
        Ok(content)
    })
    .await
    .map_err(std::io::Error::other)?
}

/// A subtitle in UTF-16 as UTF-8, which every player reads. Any other one is left as it is.
pub(crate) fn utf8(content: Vec<u8>) -> Vec<u8> {
    let units = |of: fn([u8; 2]) -> u16| -> Vec<u16> {
        content[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| of(*pair))
            .collect()
    };
    let units = match content.get(..2) {
        Some([0xff, 0xfe]) => units(u16::from_le_bytes),
        Some([0xfe, 0xff]) => units(u16::from_be_bytes),
        _ => return content,
    };
    String::from_utf16(&units).map_or(content, String::into_bytes)
}

/// The content of a subtitle in the library, read through the read-only mount.
async fn on_disk(library: Option<&DefinedLibrary>, path: &str) -> Option<Vec<u8>> {
    let roots = library?.definition.destinations.iter();
    let (root, below) = roots
        .filter_map(|d| {
            let root = d.root.trim_end_matches('/');
            Some((root, path.strip_prefix(root)?.strip_prefix('/')?))
        })
        .max_by_key(|(root, _)| root.len())?;
    read(root, below).await.ok()
}

/// Record a subtitle. One that holds its name already gives it up: its content is kept, and is what
/// the new one may replace.
async fn put(
    conn: &mut PgConnection,
    library: Option<&DefinedLibrary>,
    new: New,
) -> Result<i64, sqlx::Error> {
    let New { mut row, content } = new;
    let mut before = None;
    if row.state == WAITING
        && let Some(path) = &row.path
    {
        let held = rows(
            conn,
            "s.path=$1 AND s.state IN ('waiting','written','removing')",
            path.clone(),
        )
        .await?;
        if let Some(old) = held.into_iter().next() {
            row.replaces = give_up(conn, library, &old).await?;
            before = Some(old.id);
        }
    }
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO library_subtitles(library_id,kind,tmdb_id,title,season,episodes,edition,video,
            video_bytes,path,language,forced,sdh,origin,release,carried,import_id,bytes,sha256,
            content,replaces,state,problem,settled_at,source,file_id,score)
         VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21,
            $22,$23,CASE WHEN $22='left_out' THEN now() END,$24,$25,$26) RETURNING id",
    )
    .bind(&row.library_id)
    .bind(&row.kind)
    .bind(row.tmdb_id)
    .bind(&row.title)
    .bind(row.season)
    .bind(&row.episodes)
    .bind(&row.edition)
    .bind(&row.video)
    .bind(row.video_bytes)
    .bind(&row.path)
    .bind(&row.language)
    .bind(row.forced)
    .bind(row.sdh)
    .bind(&row.origin)
    .bind(&row.release)
    .bind(row.carried)
    .bind(row.import_id)
    .bind(row.bytes)
    .bind(&row.sha256)
    .bind(content)
    .bind(&row.replaces)
    .bind(&row.state)
    .bind(&row.problem)
    .bind(&row.source)
    .bind(row.file_id)
    .bind(row.score)
    .fetch_one(&mut *conn)
    .await?;
    if let Some(old) = before {
        sqlx::query("UPDATE library_subtitles SET superseded_by=$2 WHERE id=$1")
            .bind(old)
            .bind(id)
            .execute(conn)
            .await?;
    }
    Ok(id)
}

/// Another subtitle takes this one's name. Answers the content of Singularr's own under that name
/// now: what the other may replace.
async fn give_up(
    conn: &mut PgConnection,
    library: Option<&DefinedLibrary>,
    old: &Row,
) -> Result<Option<Value>, sqlx::Error> {
    let disk = match &old.path {
        Some(path) => on_disk(library, path).await,
        None => None,
    };
    let now = disk.as_deref().map(Content::of);
    let ours = now
        .filter(|now| Some(now) == old.is().as_ref() || Some(json!(now)) == old.replaces.clone());
    let written = ours.is_some() && ours == old.is();
    sqlx::query(
        "UPDATE library_subtitles SET state='removed',problem=NULL,act_id=NULL,settled_at=now(),
            content=coalesce(content,$2) WHERE id=$1",
    )
    .bind(old.id)
    .bind(disk.filter(|_| written))
    .execute(conn)
    .await?;
    Ok(ours.map(|c| json!(c)))
}

// With the video -----------------------------------------------------------------------------------

#[derive(sqlx::FromRow)]
struct Replaced {
    act_id: i64,
    import_id: i64,
    library_id: String,
    original: String,
    original_bytes: i64,
    installed: String,
    bytes: i64,
}

/// The replacements, and their ways back, the subtitles have not followed yet.
async fn follow(deps: &ImportDeps) -> Result<(), sqlx::Error> {
    for (back, due) in [
        (
            false,
            "r.subtitles_at IS NULL AND EXISTS (SELECT FROM native_imports i
                JOIN native_import_files f ON f.import_id=i.id AND f.ordinal=r.ordinal
                WHERE i.id=r.import_id AND f.placed_at<=i.subtitles_at)",
        ),
        (
            true,
            "r.undone_at IS NOT NULL AND r.subtitles_at IS NOT NULL AND r.subtitles_back_at IS NULL",
        ),
    ] {
        let sql = format!(
            "SELECT r.act_id,r.import_id,r.library_id,r.original,r.original_bytes,r.installed,r.bytes
             FROM native_replacements r WHERE {due}"
        );
        let found: Vec<Replaced> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "{sql} ORDER BY r.act_id LIMIT 20"
        )))
        .fetch_all(&deps.pool)
        .await?;
        for r in found {
            let library = library(deps, &r.library_id).await?;
            let mut tx = deps.pool.begin().await?;
            // Still due, now that it is this pass's.
            let mine: Option<i64> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT r.act_id FROM native_replacements r WHERE r.act_id=$1 AND {due} FOR UPDATE"
            )))
            .bind(r.act_id)
            .fetch_optional(&mut *tx)
            .await?;
            if mine.is_none() {
                continue;
            }
            if back {
                returned(&mut tx, library.as_ref(), &r).await?;
            } else {
                replaced(&mut tx, library.as_ref(), &r).await?;
            }
            sqlx::query(if back {
                "UPDATE native_replacements SET subtitles_back_at=now() WHERE act_id=$1"
            } else {
                "UPDATE native_replacements SET subtitles_at=now() WHERE act_id=$1"
            })
            .bind(r.act_id)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
        }
    }
    Ok(())
}

/// A better file took a video's place. The subtitles of the one before go, those the new one's
/// download did not bring go on beside it.
async fn replaced(
    tx: &mut PgConnection,
    library: Option<&DefinedLibrary>,
    r: &Replaced,
) -> Result<(), sqlx::Error> {
    let news = rows(
        tx,
        "s.video=$1 AND s.state IN ('waiting','written','removing')",
        r.installed.clone(),
    )
    .await?;
    let (news, others): (Vec<Row>, Vec<Row>) = news
        .into_iter()
        .partition(|s| s.import_id == Some(r.import_id));
    let has: HashSet<Named> = news.iter().map(Row::named).collect();
    let mut names: HashSet<String> = news.iter().filter_map(|s| s.path.clone()).collect();
    let same = r.original == r.installed;
    let olds = if same {
        others
    } else {
        rows(
            tx,
            "s.video=$1 AND s.state IN ('waiting','written')",
            r.original.clone(),
        )
        .await?
    };
    for old in olds.into_iter().filter(|s| s.state != REMOVING) {
        let covered = has.contains(&old.named());
        if same && !covered {
            sqlx::query("UPDATE library_subtitles SET video_bytes=$2 WHERE id=$1")
                .bind(old.id)
                .bind(r.bytes)
                .execute(&mut *tx)
                .await?;
            continue;
        }
        let content = match (&old.content, &old.path) {
            (Some(content), _) => Some(content.clone()),
            (None, Some(path)) => on_disk(library, path)
                .await
                .filter(|c| Some(Content::of(c)) == old.is()),
            _ => None,
        };
        let format = old
            .path
            .as_deref()
            .and_then(|p| subtitle_format(Path::new(p)));
        if !covered && let (Some(content), Some(format)) = (&content, format) {
            let folder = r
                .installed
                .rsplit_once('/')
                .map_or("", |(folder, _)| folder);
            let path = (1..=PER_VIDEO)
                .map(|n| format!("{folder}/{}", beside(&r.installed, &old.named(), n, format)))
                .find(|path| !names.contains(path));
            if let Some(path) = path {
                names.insert(path.clone());
                let new = New {
                    row: Row {
                        video: Some(r.installed.clone()),
                        video_bytes: Some(r.bytes),
                        path: Some(path),
                        carried: true,
                        import_id: Some(r.import_id),
                        replaces: None,
                        state: WAITING.to_string(),
                        problem: None,
                        ..old.clone()
                    },
                    content: Some(content.clone()),
                };
                put(tx, library, new).await?;
            }
        }
        sqlx::query(
            "UPDATE library_subtitles SET state=CASE WHEN state='written' THEN 'removing'
                ELSE 'removed' END,content=$2,replacement=$3,act_id=NULL,problem=NULL WHERE id=$1",
        )
        .bind(old.id)
        .bind(content)
        .bind(r.act_id)
        .execute(&mut *tx)
        .await?;
    }
    // Those that gave their name to one of the new file's.
    sqlx::query(
        "UPDATE library_subtitles o SET replacement=$1 FROM library_subtitles n
         WHERE o.superseded_by=n.id AND n.import_id=$2 AND n.video=$3 AND o.replacement IS NULL
           AND o.import_id IS DISTINCT FROM $2",
    )
    .bind(r.act_id)
    .bind(r.import_id)
    .bind(&r.installed)
    .execute(tx)
    .await?;
    Ok(())
}

/// The original is back in its place: its subtitles return and the replacement's go.
async fn returned(
    tx: &mut PgConnection,
    library: Option<&DefinedLibrary>,
    r: &Replaced,
) -> Result<(), sqlx::Error> {
    let olds = rows(
        tx,
        "s.replacement=$1 AND s.state IN ('removing','removed')",
        r.act_id,
    )
    .await?;
    let news = rows(
        tx,
        "s.video=$1 AND s.state IN ('waiting','written','removing')",
        r.installed.clone(),
    )
    .await?;
    let mut freed: HashMap<String, Option<Value>> = HashMap::new();
    for new in news {
        if new.import_id != Some(r.import_id) {
            // It stayed beside a new file of the same name.
            sqlx::query("UPDATE library_subtitles SET video_bytes=$2 WHERE id=$1")
                .bind(new.id)
                .bind(r.original_bytes)
                .execute(&mut *tx)
                .await?;
            continue;
        }
        let path = new.path.clone().unwrap_or_default();
        if olds
            .iter()
            .any(|o| o.path.as_deref() == Some(path.as_str()) && o.content.is_some())
        {
            let ours = give_up(tx, library, &new).await?;
            freed.insert(path, ours);
        } else {
            sqlx::query(
                "UPDATE library_subtitles SET state=CASE WHEN state='waiting' THEN 'removed'
                    ELSE 'removing' END,act_id=NULL,problem=NULL WHERE id=$1",
            )
            .bind(new.id)
            .execute(&mut *tx)
            .await?;
        }
    }
    for old in olds.into_iter().filter(|o| o.content.is_some()) {
        let replaces = old
            .path
            .as_ref()
            .and_then(|path| freed.get(path).cloned().flatten());
        sqlx::query(
            "UPDATE library_subtitles SET state='waiting',video_bytes=$2,replaces=$3,
                replacement=NULL,superseded_by=NULL,act_id=NULL,problem=NULL,settled_at=NULL,
                created_at=now() WHERE id=$1",
        )
        .bind(old.id)
        .bind(r.original_bytes)
        .bind(replaces)
        .execute(&mut *tx)
        .await?;
    }
    Ok(())
}

/// A processed file took a video's place, or the original came back: the subtitles beside it stay
/// where they are and belong to the file that is there now.
pub(super) async fn taken_on(
    conn: &mut PgConnection,
    library: &str,
    (from, to, bytes): (&str, &str, i64),
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE library_subtitles SET video=$3,video_bytes=$4
         WHERE library_id=$1 AND video=$2 AND state IN ('waiting','written','removing')",
    )
    .bind(library)
    .bind(from)
    .bind(to)
    .bind(bytes)
    .execute(conn)
    .await?;
    Ok(())
}

/// The placement worker renamed files or set them aside, or took that back: the subtitles among
/// them, and those not written yet, go with their video.
pub(super) async fn moved(
    conn: &mut PgConnection,
    id: &str,
    change: &FileChange,
    undo: bool,
) -> Result<(), sqlx::Error> {
    if undo {
        sqlx::query(
            "UPDATE library_subtitles SET state='written',change_id=NULL
             WHERE change_id=$1 AND state='aside'",
        )
        .bind(id)
        .execute(&mut *conn)
        .await?;
    }
    if let Some(folder) = &change.folder {
        let (from, to) = (folder.from.display(), folder.to.display());
        let (from, to) = (format!("{from}/"), format!("{to}/"));
        let (from, to) = if undo { (to, from) } else { (from, to) };
        // Whatever it holds went along: what was written, and what waits to be.
        sqlx::query(
            "UPDATE library_subtitles SET
                video=$2||substr(video,length($1)+1),
                path=CASE WHEN starts_with(path,$1) THEN $2||substr(path,length($1)+1) ELSE path END
             WHERE starts_with(video,$1) AND state IN ('waiting','written','removing','left_out')",
        )
        .bind(from)
        .bind(to)
        .execute(&mut *conn)
        .await?;
    }
    for file in &change.files {
        let from = file.from.display().to_string();
        let Some(to) = &file.to else {
            if !undo {
                sqlx::query(
                    "UPDATE library_subtitles SET state='aside',change_id=$2,act_id=NULL
                     WHERE path=$1 AND state IN ('written','removing')",
                )
                .bind(&from)
                .bind(id)
                .execute(&mut *conn)
                .await?;
                sqlx::query(
                    "UPDATE library_subtitles SET state='left_out',problem=$2,content=NULL,
                        act_id=NULL,settled_at=now() WHERE video=$1 AND state='waiting'",
                )
                .bind(&from)
                .bind(NO_VIDEO)
                .execute(&mut *conn)
                .await?;
            }
            continue;
        };
        let to = to.display().to_string();
        let (from, to) = if undo { (to, from) } else { (from, to) };
        let stem = |path: &str| path.rsplit_once('.').map_or(path, |(s, _)| s).to_string();
        sqlx::query(
            "UPDATE library_subtitles SET video=$2,path=CASE WHEN starts_with(path,$3)
                THEN $4||substr(path,length($3)+1) ELSE path END
             WHERE video=$1 AND state IN ('waiting','written','removing','left_out')",
        )
        .bind(&from)
        .bind(&to)
        .bind(stem(&from))
        .bind(stem(&to))
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

// From the provider --------------------------------------------------------------------------------

/// A subtitle found or made for a video, and checked.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FoundSubtitle {
    /// [`FROM_PROVIDER`], [`FROM_WHISPER`] or [`FROM_AI`].
    pub source: String,
    pub library_id: String,
    pub kind: String,
    pub tmdb_id: i64,
    pub title: String,
    pub season: Option<i32>,
    pub episodes: Vec<i32>,
    pub edition: Option<String>,
    pub video: String,
    pub video_bytes: i64,
    pub language: String,
    pub forced: bool,
    pub sdh: bool,
    /// The release it was made for. Of a translation: the language it was made from.
    pub release: String,
    /// What the provider calls it.
    pub file_id: Option<i64>,
    pub score: Option<i32>,
    #[serde(skip)]
    pub content: Vec<u8>,
    /// `srt`, `vtt`, `ass` or `ssa`.
    pub format: String,
    pub timing: Option<Timed>,
}

impl FoundSubtitle {
    /// One that a service of the owner made of a video: its whole dialogue as SubRip, to be filled in.
    pub fn made(source: &str, video: &VideoRow, language: &str) -> FoundSubtitle {
        FoundSubtitle {
            source: source.to_string(),
            library_id: video.library_id.clone(),
            kind: video.kind.clone(),
            tmdb_id: video.tmdb_id,
            title: video.title.clone(),
            season: video.season,
            episodes: video.episodes.clone(),
            edition: video.edition.clone(),
            video: video.path.clone(),
            video_bytes: video.bytes,
            language: language.to_string(),
            forced: false,
            sdh: false,
            release: String::new(),
            file_id: None,
            score: None,
            content: Vec::new(),
            format: "srt".to_string(),
            timing: None,
        }
    }
}

/// What the sound of its video said of a subtitle's timing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Timed {
    /// `right`, `moved`, `unsure` or `other_cut`.
    pub is: String,
    /// By how much it was moved, or why it is not known.
    pub note: Option<String>,
}

/// Record a found or made subtitle for its video, to be written by the next pass. It takes the place
/// of the one of the same language and use that Singularr put there, whatever its format.
pub(crate) async fn add_found(
    conn: &mut PgConnection,
    library: Option<&DefinedLibrary>,
    f: FoundSubtitle,
) -> Result<i64, sqlx::Error> {
    let named = Named {
        language: Some(f.language.clone()),
        forced: f.forced,
        sdh: f.sdh,
    };
    let folder = f.video.rsplit_once('/').map_or("", |(folder, _)| folder);
    let path = format!("{folder}/{}", beside(&f.video, &named, 1, &f.format));
    let is = Content::of(&f.content);
    sqlx::query(
        "UPDATE library_subtitles SET act_id=NULL,problem=NULL,
            state=CASE WHEN state='written' THEN 'removing' ELSE 'removed' END,
            content=CASE WHEN replacement IS NULL THEN NULL ELSE content END
         WHERE video=$1 AND state IN ('waiting','written') AND source<>$2 AND path<>$3
           AND lower(language)=lower($4) AND forced=$5 AND sdh=$6",
    )
    .bind(&f.video)
    .bind(FROM_DOWNLOAD)
    .bind(&path)
    .bind(&f.language)
    .bind(f.forced)
    .bind(f.sdh)
    .execute(&mut *conn)
    .await?;
    let new = New {
        row: Row {
            id: 0,
            library_id: f.library_id,
            kind: f.kind,
            tmdb_id: f.tmdb_id,
            title: f.title,
            season: f.season,
            episodes: f.episodes,
            edition: f.edition,
            video: Some(f.video),
            video_bytes: Some(f.video_bytes),
            path: Some(path),
            language: Some(f.language),
            forced: f.forced,
            sdh: f.sdh,
            source: f.source,
            origin: f.release.clone(),
            release: f.release,
            carried: false,
            import_id: None,
            file_id: f.file_id,
            score: f.score,
            bytes: i64::try_from(is.bytes).ok(),
            sha256: Some(is.sha256),
            content: None,
            replaces: None,
            state: WAITING.to_string(),
            problem: None,
            created_at: Utc::now(),
        },
        content: Some(f.content),
    };
    let id = put(&mut *conn, library, new).await?;
    if let Some(timed) = f.timing {
        sqlx::query("UPDATE library_subtitles SET timing=$2,timing_note=$3 WHERE id=$1")
            .bind(id)
            .bind(timed.is)
            .bind(timed.note)
            .execute(conn)
            .await?;
    }
    Ok(id)
}

// The owner ----------------------------------------------------------------------------------------

/// A subtitle Singularr wrote or left out.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct LibrarySubtitle {
    #[serde(serialize_with = "as_text")]
    #[schema(value_type = String)]
    pub id: i64,
    /// Its name in the library, else the one it has in the download.
    pub name: String,
    /// `download`: it came with its video; `opensubtitles`: Singularr found it there; `whisper`:
    /// made from the video's sound.
    pub source: String,
    /// Its name in the download, or the release it is for at the provider.
    pub origin: String,
    /// How well it fits its video, out of 100. None: not known.
    pub score: Option<i32>,
    /// Its timing against the sound of the video: `right`; `moved`: corrected; `unsure`: the sound
    /// does not settle it; `other_cut`: for another cut, and chosen by hand. None: not checked.
    pub timing: Option<String>,
    /// By how much it was moved, or why it is not settled.
    pub timing_note: Option<String>,
    /// The language's code. None: its name says none.
    pub language: Option<String>,
    pub forced: bool,
    pub sdh: bool,
    /// `waiting`, `written`, `left_out`, `removing`, `removed`, `aside` (deleted with its video).
    pub state: String,
    /// Why it was left out, or why it still waits.
    pub reason: Option<String>,
    /// It came with the file this video replaced.
    pub carried: bool,
    #[serde(skip)]
    #[schema(ignore)]
    pub import_id: Option<i64>,
    #[serde(skip)]
    #[schema(ignore)]
    pub video: Option<String>,
}

fn as_text<S: serde::Serializer>(id: &i64, s: S) -> Result<S::Ok, S::Error> {
    s.collect_str(id)
}

const SHOWN: &str =
    "SELECT s.id,regexp_replace(coalesce(s.path,s.origin),'^.*/','') AS name,s.source,s.origin,s.score,
        s.timing,s.timing_note,s.language,s.forced,s.sdh,s.state,s.carried,s.import_id,s.video,
        CASE WHEN s.problem IS NOT NULL THEN s.problem
             WHEN s.state IN ('waiting','removing') AND a.state='failed' THEN a.error END AS reason
    FROM library_subtitles s LEFT JOIN acts a ON a.id=s.act_id";

/// The subtitles that came with these imports' files.
pub async fn of_imports(
    pool: &PgPool,
    imports: &[i64],
) -> Result<HashMap<i64, Vec<LibrarySubtitle>>, sqlx::Error> {
    let found: Vec<LibrarySubtitle> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{SHOWN} WHERE s.import_id=ANY($1) ORDER BY s.video,s.state='left_out',s.path,s.id"
    )))
    .bind(imports)
    .fetch_all(pool)
    .await?;
    let mut out: HashMap<i64, Vec<LibrarySubtitle>> = HashMap::new();
    for s in found {
        out.entry(s.import_id.unwrap_or_default())
            .or_default()
            .push(s);
    }
    Ok(out)
}

/// The subtitles Singularr wrote beside these videos, or is about to.
pub async fn beside_videos(
    pool: &PgPool,
    videos: &[String],
) -> Result<HashMap<String, Vec<LibrarySubtitle>>, sqlx::Error> {
    let found: Vec<LibrarySubtitle> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{SHOWN} WHERE s.video=ANY($1) AND s.state=ANY($2) ORDER BY s.path"
    )))
    .bind(videos)
    .bind(ACTIVE.as_slice())
    .fetch_all(pool)
    .await?;
    let mut out: HashMap<String, Vec<LibrarySubtitle>> = HashMap::new();
    for s in found {
        out.entry(s.video.clone().unwrap_or_default())
            .or_default()
            .push(s);
    }
    Ok(out)
}

/// The owner takes away a subtitle Singularr wrote. The worker removes it only while it is the one
/// that was written. Asked again, it changes nothing.
pub async fn remove(deps: &ImportDeps, id: i64) -> AppResult<()> {
    deps.access.refresh_actions(&deps.pool, PLACEMENT).await?;
    let mut tx = deps.pool.begin().await?;
    let row = rows(&mut tx, "s.id=$1", id)
        .await?
        .pop()
        .ok_or_else(|| AppError::not_found("This subtitle does not exist."))?;
    if !allowed(deps) {
        return Err(AppError::Forbidden(
            "In Settings, open Integrations and allow the placement worker to write subtitles."
                .into(),
        ));
    }
    match row.state.as_str() {
        WRITTEN | WAITING => {
            sqlx::query("UPDATE library_subtitles SET state='removing',act_id=NULL WHERE id=$1")
                .bind(id)
                .execute(&mut *tx)
                .await?;
            if let (Some(file), Some(video)) = (row.file_id, &row.video) {
                let episode = match row.episodes.as_slice() {
                    [episode] => row.season.map(|season| (season, *episode)),
                    _ => None,
                };
                crate::subtitles::schedule::removed(
                    &mut tx,
                    &row.kind,
                    row.tmdb_id,
                    episode,
                    file,
                    video,
                )
                .await?;
            }
        }
        REMOVING | REMOVED => return Ok(()),
        _ => {
            return Err(AppError::bad_request(
                "Singularr has no such file in the library.",
            ));
        }
    }
    tx.commit().await?;
    queue(deps).await?;
    Ok(())
}

// The acts -----------------------------------------------------------------------------------------

#[derive(sqlx::FromRow)]
struct Due {
    library_id: String,
    kind: String,
    tmdb_id: i64,
    title: String,
    video: String,
    ids: Vec<i64>,
}

/// One subtitle of an act: its record, the worker's name for the request, and which way it goes.
#[derive(Serialize, Deserialize)]
struct Item {
    id: i64,
    request: Uuid,
}

/// An act for each video with a subtitle to write or to take away. One that did not go is tried
/// again after ten minutes, and none while the video's files are being renamed or deleted.
async fn queue(deps: &ImportDeps) -> Result<(), sqlx::Error> {
    if !allowed(deps) || crate::core::hold::held(&deps.pool).await?.is_some() {
        return Ok(());
    }
    let due: Vec<Due> = sqlx::query_as(
        "SELECT s.library_id,s.kind,s.tmdb_id,min(s.title) AS title,s.video,
            (array_agg(s.id ORDER BY s.state='waiting',s.id))[1:40] AS ids
         FROM library_subtitles s LEFT JOIN acts a ON a.id=s.act_id
         WHERE s.state IN ('waiting','removing') AND (a.id IS NULL
            OR (a.state IN ('confirmed','failed','cancelled') AND a.updated_at<now()-interval '10 minutes'))
           AND NOT EXISTS (SELECT FROM native_file_changes c JOIN acts x ON x.id=coalesce(c.undo_act_id,c.act_id)
            WHERE c.library_id=s.library_id AND c.kind=s.kind AND c.tmdb_id=s.tmdb_id
              AND x.state NOT IN ('failed','cancelled')
              AND (CASE WHEN c.undo_act_id IS NULL THEN c.done_at ELSE c.undone_at END) IS NULL)
         GROUP BY s.library_id,s.kind,s.tmdb_id,s.video ORDER BY min(s.id) LIMIT 20",
    )
    .fetch_all(&deps.pool)
    .await?;
    if due.is_empty()
        || place::ping(deps.socket.as_deref().and_then(Path::to_str))
            .await
            .is_err()
    {
        return Ok(());
    }
    for d in due {
        let mut tx = deps.journal.begin(&deps.pool).await?;
        let found = rows(
            tx.conn(),
            "s.id=ANY($1) AND s.state IN ('waiting','removing')",
            d.ids,
        )
        .await?;
        let items: Vec<Item> = found
            .iter()
            .map(|s| Item {
                id: s.id,
                request: Uuid::new_v4(),
            })
            .collect();
        let Some(first) = items.first() else {
            continue;
        };
        let name = |path: &Option<String>| {
            let path = path.as_deref().unwrap_or_default();
            path.rsplit('/').next().unwrap_or_default().to_string()
        };
        let act = NewAct {
            integration: PLACEMENT.into(),
            kind: PLACEMENT.into(),
            action: WRITE_SUBTITLES.into(),
            key: format!("subtitles:{}", first.request),
            ask: None,
            open_key: Some(format!("subtitles:{}:{}", d.library_id, d.video)),
            request: json!({
                "library": d.library_id, "kind": d.kind, "tmdb_id": d.tmdb_id, "title": d.title,
                "video": name(&Some(d.video)), "subtitles": items,
                "files": found.iter().map(|s| name(&s.path)).collect::<Vec<_>>(),
            }),
            subject: Some((
                "native_files".to_string(),
                format!("subtitles-{}", first.id),
            )),
            actor: super::ACTOR.into(),
            caused_by: None,
        };
        let act = match deps.outbox.enqueue(&mut tx, act).await {
            Ok(Enqueued::New(a) | Enqueued::Same(a)) => a.id,
            // The worker is at this video's subtitles: the next pass asks.
            Ok(Enqueued::Open(_)) | Err(EnqueueError::Mismatch(_)) => continue,
            Err(EnqueueError::Db(e)) => return Err(e),
        };
        sqlx::query("UPDATE library_subtitles SET act_id=$2 WHERE id=ANY($1)")
            .bind(items.iter().map(|i| i.id).collect::<Vec<_>>())
            .bind(act)
            .execute(tx.conn())
            .await?;
        tx.commit().await?;
    }
    Ok(())
}

/// The delivery of the act `write-subtitles`, to the placement worker on its socket.
struct Writing {
    pool: PgPool,
    access: Arc<AccessBook>,
    socket: Option<PathBuf>,
    sync: bool,
}

pub(super) fn with(acts: Outbox, deps: &ImportDeps, sync: bool) -> Outbox {
    let delivery = Writing {
        pool: deps.pool.clone(),
        access: deps.access.clone(),
        socket: deps.socket.clone(),
        sync,
    };
    acts.deliver(PLACEMENT, WRITE_SUBTITLES, Arc::new(delivery))
}

/// What became of an act's subtitles.
enum Outcome {
    Done(Value),
    /// The worker is at one, or did not answer for it.
    Open(String),
    Offline,
    ReadOnly,
}

impl Writing {
    /// Each subtitle of the act that is still to go, one after another. What went is recorded, also
    /// when a later one does not.
    async fn carry_out(&self, act: &Act) -> Result<Outcome, sqlx::Error> {
        let items: Vec<Item> =
            serde_json::from_value(act.request["subtitles"].clone()).unwrap_or_default();
        let mut tx = self.pool.begin().await?;
        // The owner's switch as it is now, held through the calls.
        self.access.refresh_locked(&mut tx, PLACEMENT).await?;
        if !self.access.allows(PLACEMENT, WRITE_SUBTITLES) {
            return Ok(Outcome::ReadOnly);
        }
        let ids: Vec<i64> = items.iter().map(|i| i.id).collect();
        let found = rows(
            &mut tx,
            "s.id=ANY($1) AND s.state IN ('waiting','removing')",
            ids,
        )
        .await?;
        let mut open = None;
        for s in found {
            let mine: Option<i64> =
                sqlx::query_scalar("SELECT act_id FROM library_subtitles WHERE id=$1")
                    .bind(s.id)
                    .fetch_one(&mut *tx)
                    .await?;
            let Some(item) = items.iter().find(|i| i.id == s.id && mine == Some(act.id)) else {
                continue;
            };
            let removes = s.state == REMOVING;
            let (state, why) = match self.one(&s, item.request).await {
                Ok(true) if removes => (REMOVED, None),
                Ok(true) => (WRITTEN, None),
                Ok(false) => {
                    open = Some(place::RECEIPT_PENDING.to_string());
                    continue;
                }
                Err(e) if e.kind() == ErrorKind::InvalidData && removes => {
                    (REMOVED, Some(STAYS.to_string()))
                }
                Err(e) if e.kind() == ErrorKind::InvalidData => {
                    let why = e.to_string();
                    // Its video may be on its way to another name: it is asked again for an hour.
                    if why == NO_VIDEO && Utc::now() - s.created_at < chrono::Duration::hours(1) {
                        continue;
                    }
                    (LEFT_OUT, Some(why))
                }
                Err(e)
                    if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) =>
                {
                    tx.commit().await?;
                    return Ok(Outcome::Offline);
                }
                Err(e) => {
                    open = Some(e.to_string());
                    break;
                }
            };
            // The content is in the library now. One kept for a video that can come back stays.
            sqlx::query(
                "UPDATE library_subtitles SET state=$2,problem=$3,settled_at=now(),
                    content=CASE WHEN replacement IS NULL THEN NULL ELSE content END WHERE id=$1",
            )
            .bind(s.id)
            .bind(state)
            .bind(why)
            .execute(&mut *tx)
            .await?;
        }
        let ids: Vec<i64> = items.iter().map(|i| i.id).collect();
        let states: Vec<String> =
            sqlx::query_scalar("SELECT state FROM library_subtitles WHERE id=ANY($1)")
                .bind(ids)
                .fetch_all(&mut *tx)
                .await?;
        tx.commit().await?;
        let count = |state: &str| states.iter().filter(|s| *s == state).count();
        Ok(match open {
            Some(why) => Outcome::Open(why),
            None => Outcome::Done(json!({
                "written": count(WRITTEN), "removed": count(REMOVED), "left_out": count(LEFT_OUT),
            })),
        })
    }

    async fn one(&self, s: &Row, request: Uuid) -> std::io::Result<bool> {
        let gone = || std::io::Error::new(ErrorKind::InvalidData, UNREADABLE);
        let removes = s.state == REMOVING;
        let content = match (&s.content, removes) {
            (_, true) => Vec::new(),
            (Some(content), false) => content.clone(),
            (None, false) => return Err(gone()),
        };
        let is = s.is().ok_or_else(gone)?;
        let replaces = s
            .replaces
            .as_ref()
            .and_then(|r| serde_json::from_value(r.clone()).ok());
        let file = SubtitleFile {
            id: request,
            video: s.video.as_ref().map(PathBuf::from).ok_or_else(gone)?,
            video_bytes: s
                .video_bytes
                .and_then(|n| u64::try_from(n).ok())
                .unwrap_or_default(),
            path: s.path.as_ref().map(PathBuf::from).ok_or_else(gone)?,
            content: (!removes).then(|| is.clone()),
            replaces: if removes { Some(is) } else { replaces },
        };
        call(self.socket.as_deref(), move |socket| {
            wire::subtitle(socket, &file, &content)
        })
        .await
    }
}

#[async_trait]
impl Deliver for Writing {
    fn plan(&self, _act: &Act) -> Plan {
        place::PLAN
    }

    fn held(&self, _act: &Act) -> Option<Held> {
        if !self.sync {
            return Some(Held::new(SYNC_IS_OFF, NO_SYNC));
        }
        self.socket
            .is_none()
            .then(|| Held::new(NO_WORKER, UNAVAILABLE))
    }

    fn area(&self, _act: &Act) -> Area {
        Area::Acquire
    }

    // Only the worker's word settles it: no person does.
    fn accepts_manual_confirmation(&self, _act: &Act) -> bool {
        false
    }

    fn accepts_manual_failure(&self, _act: &Act) -> bool {
        false
    }

    fn settles_by_hand_while_checking(&self, _act: &Act) -> bool {
        false
    }

    async fn send(&self, act: &Act) -> Delivered {
        let no = |error: &str, class: &str| Delivered::No {
            error: error.to_string(),
            class: class.to_string(),
            result: None,
        };
        match self.carry_out(act).await {
            Ok(Outcome::Done(result)) => Delivered::Answered(result),
            Ok(Outcome::ReadOnly) => no(READ_ONLY, ACCESS),
            Ok(Outcome::Offline) => no(place::OFFLINE, place::UNREACHABLE),
            Ok(Outcome::Open(error)) => Delivered::Unknown {
                error,
                result: None,
            },
            Err(_) => no("Cannot verify the placement settings", REFUSED),
        }
    }

    /// Writing the same content under the same name again changes nothing, so a read asks again.
    async fn confirm(&self, act: &Act) -> Result<Confirmation, String> {
        match self.carry_out(act).await {
            Ok(Outcome::Done(result)) => Ok(Confirmation::Done(result)),
            Ok(Outcome::Open(_)) => Ok(Confirmation::NotYet),
            Ok(Outcome::ReadOnly) => Ok(Confirmation::Failed(READ_ONLY.to_string())),
            Ok(Outcome::Offline) => Err(place::OFFLINE.to_string()),
            Err(e) => Err(e.to_string()),
        }
    }

    fn words(&self, act: &Act) -> Map<String, Value> {
        let mut words: Map<String, Value> = ["kind", "tmdb_id", "title", "library", "files"]
            .into_iter()
            .filter_map(|key| Some((key.to_string(), act.request.get(key)?.clone())))
            .collect();
        let files = act.request["files"].as_array().map_or(0, Vec::len);
        words.insert(
            "label".to_string(),
            json!(counted(files as i64, "subtitle", "subtitles")),
        );
        words
    }

    fn not_done(&self, _act: &Act) -> String {
        "Subtitles not written".to_string()
    }
}
