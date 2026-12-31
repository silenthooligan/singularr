//! Measure a single movie import from its Journal identity on the owner's
//! read-only movie mount. No path or integration id comes from the caller.
pub(super) mod history;

#[derive(serde::Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) enum MovieRecycleBin {
    Configured,
    NotConfigured,
}

pub(super) async fn recycle_bin(state: &AppState, id: i64) -> AppResult<MovieRecycleBin> {
    let item = source(state, id).await?;
    let manager = state
        .engines
        .arr(&item.engine)
        .filter(|arr| {
            let info = arr.engine();
            info.id == item.engine
                && info.library == item.library
                && info.kind == crate::catalog::model::TitleKind::Movie
        })
        .ok_or_else(unavailable)?;
    let configured = manager.movie_recycle_bin().await.ok().flatten();
    if source(state, id).await? != item {
        return Err(unavailable());
    }
    match configured {
        Some(true) => Ok(MovieRecycleBin::Configured),
        Some(false) => Ok(MovieRecycleBin::NotConfigured),
        None => Err(AppError::Upstream(
            "Could not check the movie manager's recycle bin.".to_owned(),
        )),
    }
}

use super::AppState;
use crate::catalog::{movie_imports, scan};
use crate::core::error::{AppError, AppResult};
use chrono::{DateTime, Utc};
use singularr_platform::storage::tree;
use std::fs::File;
use std::path::{Path, PathBuf};

#[derive(serde::Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct MovieDuration {
    pub measured_ms: u64,
}

fn unavailable() -> AppError {
    AppError::not_found("The recorded movie file is unavailable or changed.")
}

#[derive(sqlx::FromRow, PartialEq)]
struct Source {
    at: DateTime<Utc>,
    added: Option<DateTime<Utc>>,
    engine: String,
    library: String,
    folder: String,
    relative_path: String,
    size_bytes: i64,
    engine_title_id: i64,
    engine_file_id: i64,
    marker: String,
}

async fn source(state: &AppState, id: i64) -> AppResult<Source> {
    let item = sqlx::query_as::<_, Source>(
        "SELECT e.at, c.date_added AS added, c.engine, c.library_id AS library,
                te.path AS folder, c.relative_path, c.size_bytes, c.engine_title_id, c.engine_file_id,
                e.body #>> '{movieImport,runtime,sourceId}' AS marker
         FROM events e
         JOIN copies c ON c.id = CASE WHEN e.subject_id ~ '^[0-9]{1,18}$' THEN e.subject_id::bigint END
          AND c.engine = e.body->>'engine' AND c.library_id = e.body->>'library'
          AND c.title_id::text = e.body->>'title_id'
         JOIN titles t ON t.id=c.title_id AND t.kind='movie'
         JOIN title_engines te ON te.title_id=c.title_id AND te.engine=c.engine
          AND te.engine_title_id=c.engine_title_id AND te.library_id=c.library_id
         WHERE e.id=$1 AND e.subject_type='copy' AND e.kind IN ('copy_added','copy_replaced')
          AND e.body #>> '{movieImport,mode}'='shadow'
          AND e.body #>> '{movieImport,runtime,sourceId}' IS NOT NULL
          AND c.size_bytes > 0 AND te.path IS NOT NULL"
    )
    .bind(id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(unavailable)?;
    if item.marker
        != movie_imports::source_id(
            &item.folder,
            &item.relative_path,
            item.size_bytes,
            item.engine_title_id,
            item.engine_file_id,
        )
    {
        return Err(unavailable());
    }
    Ok(item)
}

impl Source {
    fn mounted(&self, roots: &[String]) -> AppResult<(PathBuf, String)> {
        let root = scan::under_root(&self.folder, roots).ok_or_else(unavailable)?;
        let folder = Path::new(&self.folder)
            .strip_prefix(root)
            .map_err(|_| unavailable())?;
        let file = Path::new(&self.relative_path);
        if !file
            .components()
            .all(|p| matches!(p, std::path::Component::Normal(_)))
            || !file
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(scan::is_movie_file)
        {
            return Err(unavailable());
        }
        let relative = folder.join(file);
        Ok((
            PathBuf::from(root),
            relative.to_str().ok_or_else(unavailable)?.to_owned(),
        ))
    }
}

#[test]
fn movie_measurement_stays_under_the_configured_root() {
    let roots = ["/cinema".to_owned()];
    let mut item = Source {
        at: Utc::now(),
        added: None,
        engine: String::new(),
        library: String::new(),
        folder: "/cinema/Pier".to_owned(),
        relative_path: "Selected.mkv".to_owned(),
        size_bytes: 20,
        marker: String::new(),
        engine_title_id: 10,
        engine_file_id: 11,
    };
    let (root, relative) = item.mounted(&roots).unwrap();
    assert_eq!(root, Path::new("/cinema"));
    assert_eq!(Path::new(&relative), Path::new("Pier/Selected.mkv"));
    for name in [
        "../Elsewhere.mkv",
        "/other/file.mkv",
        "a/../b.mkv",
        "notes.txt",
        "",
    ] {
        item.relative_path = name.to_owned();
        assert!(item.mounted(&roots).is_err());
    }
    item.relative_path = "Selected.mkv".to_owned();
    for path in ["/cinemas/Pier", "/cinema/Pier/../Other", "/cinema", "Pier"] {
        item.folder = path.to_owned();
        assert!(item.mounted(&roots).is_err());
    }
}

async fn open(root: &Path, relative: &str) -> AppResult<File> {
    let root = root.to_owned();
    let relative = relative.to_owned();
    tokio::task::spawn_blocking(move || tree::held::open(&root, &relative))
        .await
        .map_err(|_| unavailable())?
        .map_err(|_| unavailable())
}

#[cfg(unix)]
fn identity(file: &File, item: &Source) -> AppResult<(u64, u64, std::time::SystemTime)> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata().map_err(|_| unavailable())?;
    let modified = meta.modified().map_err(|_| unavailable())?;
    if !meta.is_file()
        || i64::try_from(meta.len()).ok() != Some(item.size_bytes)
        || DateTime::<Utc>::from(modified) > item.at
    {
        return Err(unavailable());
    }
    Ok((meta.dev(), meta.ino(), modified))
}

#[cfg(not(unix))]
fn identity(_file: &File, _item: &Source) -> AppResult<(u64, u64, std::time::SystemTime)> {
    Err(unavailable())
}

pub(super) async fn measure(state: &AppState, id: i64) -> AppResult<MovieDuration> {
    static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
    let _permit = SLOTS.acquire().await.map_err(|_| unavailable())?;
    let item = source(state, id).await?;
    let (root, relative) = item.mounted(&state.config.movie_folders.roots)?;
    let file = open(&root, &relative).await?;
    let before = identity(&file, &item)?;
    #[cfg(target_os = "linux")]
    let seconds = singularr_platform::media::untrusted_video_seconds(&file)
        .await
        .ok();
    #[cfg(not(target_os = "linux"))]
    let seconds: Option<f64> = None;
    let current = open(&root, &relative).await?;
    if before != identity(&current, &item)? || source(state, id).await? != item {
        return Err(unavailable());
    }
    let measured_ms = seconds
        .map(|s| (s * 1000.0).round())
        .filter(|ms| (1.0..=9_007_199_254_740_991.0).contains(ms))
        .ok_or_else(|| AppError::bad_request("No readable video duration."))?
        as u64;
    Ok(MovieDuration { measured_ms })
}
