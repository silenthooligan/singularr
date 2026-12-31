//! Cached edition evidence from the container title of a mounted movie.
use super::ingest::{Assess, TitleContext};
use super::store;
use crate::core::media;
use crate::policy::{ActivePolicy, load_editions};
use crate::releases::assess::Assessor;
use sqlx::PgPool;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};
use tokio::sync::Semaphore;

static PROBES: Semaphore = Semaphore::const_new(2);

#[derive(sqlx::FromRow)]
struct Candidate {
    id: i64,
    folder: String,
    relative_path: String,
    size_bytes: i64,
    edition_probe_path: Option<String>,
    edition_probe_mtime: Option<i64>,
}

async fn mounted_path(folder: &str, name: &str, roots: &[String]) -> Option<PathBuf> {
    let rel = Path::new(name);
    if rel.components().any(|c| !matches!(c, Component::Normal(_))) {
        return None;
    }
    let root = super::scan::under_root(folder, roots)?;
    let root = tokio::fs::canonicalize(root).await.ok()?;
    let file = tokio::fs::canonicalize(Path::new(folder).join(rel))
        .await
        .ok()?;
    file.starts_with(root).then_some(file)
}

async fn fingerprint(path: &Path) -> Option<(i64, i64)> {
    let stat = tokio::fs::metadata(path).await.ok()?;
    if !stat.is_file() {
        return None;
    }
    let ns = stat
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_nanos();
    Some((i64::try_from(stat.len()).ok()?, i64::try_from(ns).ok()?))
}

/// Some(None) means a successful inspection of a file without a usable title.
async fn tag(path: &Path) -> Option<Option<String>> {
    let demuxer = match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "mkv" | "webm" => "matroska",
        "mp4" | "m4v" | "mov" => "mov",
        _ => return None,
    };
    let mut args = media::words(&[
        "-v",
        "error",
        "-f",
        demuxer,
        "-show_entries",
        "format_tags=title",
        "-of",
        "json",
    ]);
    args.extend(media::input_args(path).ok()?);
    let out = media::run(
        Path::new(media::FFPROBE),
        &args,
        None,
        media::Limits {
            time: Duration::from_secs(2),
            stdout: 8192,
            stderr: 4096,
        },
    )
    .await
    .ok()?;
    if out.code != Some(0) || out.cut {
        return None;
    }
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    let format = v.get("format")?.as_object()?;
    Some(
        format
            .get("tags")
            .and_then(|tags| tags.get("title"))
            .and_then(|t| t.as_str())
            .filter(|s| !s.trim().is_empty() && s.len() <= 1024)
            .map(str::to_owned),
    )
}

pub async fn refresh(
    pool: &PgPool,
    title_id: i64,
    roots: &[String],
    policy: &Arc<ActivePolicy>,
    editions_path: &str,
) -> Result<(), sqlx::Error> {
    refresh_with(pool, title_id, roots, || {
        let (editions, _) = load_editions(editions_path).ok()?;
        Some(Arc::new(Assessor::with_editions(
            policy.clone(),
            Arc::new(editions),
            env!("SINGULARR_BUILD_ID"),
        )) as Arc<dyn Assess>)
    })
    .await
}

async fn refresh_with(
    pool: &PgPool,
    title_id: i64,
    roots: &[String],
    assessor: impl Fn() -> Option<Arc<dyn Assess>>,
) -> Result<(), sqlx::Error> {
    if roots.is_empty() {
        return Ok(());
    }
    let files = sqlx::query_as::<_, Candidate>(
        "SELECT c.id, te.path AS folder, c.relative_path, c.size_bytes, c.edition_probe_path, c.edition_probe_mtime
         FROM copies c JOIN title_engines te ON te.title_id=c.title_id AND te.engine=c.engine
         AND te.engine_title_id=c.engine_title_id WHERE c.title_id=$1 AND te.path IS NOT NULL")
        .bind(title_id).fetch_all(pool).await?;
    for f in files {
        let Some(path) = mounted_path(&f.folder, &f.relative_path, roots).await else {
            continue;
        };
        let Some((size, mtime)) = fingerprint(&path).await else {
            continue;
        };
        let name = path.to_string_lossy();
        if size != f.size_bytes
            || (f.edition_probe_path.as_deref() == Some(name.as_ref())
                && f.edition_probe_mtime == Some(mtime))
        {
            continue;
        }
        let Ok(_permit) = PROBES.try_acquire() else {
            continue;
        };
        let Some(row) = store::copy(pool, f.id).await? else {
            continue;
        };
        let Some(title_tag) = tag(&path).await else {
            continue;
        };
        if fingerprint(&path).await != Some((size, mtime)) {
            continue;
        }
        let engines = store::title_engines(pool, title_id).await?;
        let Some(engine) = engines.iter().find(|e| {
            e.engine == row.engine
                && e.engine_title_id == row.engine_title_id
                && e.path.as_deref() == Some(&f.folder)
        }) else {
            continue;
        };
        let Some(assessor) = assessor() else { continue };
        let context = TitleContext {
            engine: &row.engine,
            lane: row.lane.as_deref(),
            tags: &engine.tags,
            original_language: row.original_language.as_deref(),
            movie: row.movie(),
        };
        let result = assessor.assess_with_tag(&row.file_facts(), &context, title_tag.as_deref());
        let mut tx = pool.begin().await?;
        let saved = sqlx::query(
            "UPDATE copies SET edition_tag=$1,edition_probe_path=$2,edition_probe_mtime=$3
            WHERE id=$4 AND title_id=$5 AND relative_path=$6 AND size_bytes=$7 AND updated_at=$8",
        )
        .bind(&title_tag)
        .bind(name.as_ref())
        .bind(mtime)
        .bind(row.id)
        .bind(title_id)
        .bind(f.relative_path)
        .bind(size)
        .bind(row.updated_at)
        .execute(&mut *tx)
        .await?;
        if saved.rows_affected() == 1
            && (row.edition_tag != title_tag || row.edition_key != result.edition.key)
        {
            store::update_assessment(&mut tx, row.id, &result, &assessor.stamp()).await?;
            store::refresh_editions(&mut tx, title_id, &assessor.default_edition()).await?;
        }
        tx.commit().await?;
    }
    Ok(())
}

/// Reuse the folder scan to enrich a bounded batch before anyone opens the title. The files of a
/// library Singularr reads itself have their title from that reading.
pub async fn warm(
    pool: &PgPool,
    roots: &[String],
    assessor: &Arc<dyn Assess>,
    cursor: &std::sync::atomic::AtomicI64,
) -> Result<(), sqlx::Error> {
    use std::sync::atomic::Ordering;
    let ids: Vec<i64> = sqlx::query_scalar(
        "SELECT DISTINCT c.title_id FROM copies c JOIN titles t ON t.id=c.title_id
         WHERE t.kind='movie' AND c.edition_probe_path IS NULL AND c.engine<>'singularr'
           AND c.title_id>$1
         ORDER BY c.title_id LIMIT 24",
    )
    .bind(cursor.load(Ordering::Relaxed))
    .fetch_all(pool)
    .await?;
    if ids.is_empty() {
        cursor.store(0, Ordering::Relaxed);
        return Ok(());
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    for id in ids {
        cursor.store(id, Ordering::Relaxed);
        let read = refresh_with(pool, id, roots, || Some(assessor.clone()));
        match tokio::time::timeout_at(deadline, read).await {
            Ok(result) => result?,
            Err(_) => break,
        }
    }
    Ok(())
}
