//! Read the streams of one current folder recording on demand. A path from the
//! browser is never used. Open below the configured mount and check the scan
//! again after the bounded probe, without retaining any media tags.
use super::{service::KINDS, store};
use crate::catalog::folders;
use crate::core::config::Config;
use crate::core::error::{AppError, AppResult};
use chrono::{DateTime, SubsecRound, Utc};
use singularr_platform::storage::tree;
use sqlx::PgPool;
use std::fs::File;
use std::path::{Path, PathBuf};

#[derive(serde::Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct VideoFacts {
    pub codec: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub duration_seconds: Option<f64>,
    pub audio_tracks: usize,
    pub subtitle_tracks: usize,
    /// Matching file conditions, before worker and destination checks.
    pub flows: Option<Vec<RecordingFlow>>,
}

#[derive(serde::Serialize, utoipa::ToSchema)]
pub struct RecordingFlow {
    pub key: String,
    pub name: String,
    pub output: &'static str,
    pub recycles: bool,
    pub outcome: &'static str,
    /// Version of the flow evaluated for this preview.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<i32>,
    /// Only for an explicitly selected matching flow. No run is started.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placement: Option<&'static str>,
}

#[derive(Clone, PartialEq)]
struct Source {
    library: String,
    mount: PathBuf,
    relative: String,
    size: u64,
    modified: DateTime<Utc>,
}

fn unavailable() -> AppError {
    AppError::not_found("Recording unavailable or changed. Scan the library again.")
}

async fn source(pool: &PgPool, config: &Config, id: i64) -> AppResult<Source> {
    let row = store::get(pool, id)
        .await?
        .filter(|r| r.missing_since.is_none() && r.size_bytes > 0)
        .ok_or_else(unavailable)?;
    let library = folders::active(pool, &KINDS)
        .await?
        .into_iter()
        .find(|l| l.id == row.library_id && l.overlap.is_none() && l.folders.contains(&row.root))
        .ok_or_else(unavailable)?;
    let mount = Path::new(match library.kind.as_str() {
        "homevideo" => &config.home_movies.root,
        "video" => &config.videos.root,
        _ => return Err(unavailable()),
    });
    let folder = Path::new(&row.root)
        .strip_prefix(mount)
        .map_err(|_| unavailable())?;
    let relative = folder.join(&row.path);
    if !mount.is_absolute() || relative.is_absolute() {
        return Err(unavailable());
    }
    Ok(Source {
        library: row.library_id,
        mount: mount.to_owned(),
        relative: relative.to_str().ok_or_else(unavailable)?.to_owned(),
        size: u64::try_from(row.size_bytes).map_err(|_| unavailable())?,
        modified: row.modified_at.ok_or_else(unavailable)?,
    })
}

pub(crate) struct CheckedSource {
    indexed: Source,
    file: File,
}

impl CheckedSource {
    pub(crate) fn path(&self) -> PathBuf {
        self.indexed.mount.join(&self.indexed.relative)
    }

    pub(crate) async fn recheck(&self, pool: &PgPool, config: &Config, id: i64) -> AppResult<()> {
        if self.indexed != source(pool, config, id).await? {
            return Err(unavailable());
        }
        let current = self.indexed.open().await?;
        #[cfg(not(unix))]
        let _ = &self.file;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let identity = |f: &File| {
                f.metadata()
                    .map(|m| (m.dev(), m.ino()))
                    .map_err(|_| unavailable())
            };
            if identity(&self.file)? != identity(&current)? {
                return Err(unavailable());
            }
        }
        drop(current);
        Ok(())
    }
}

impl Source {
    async fn open(&self) -> AppResult<File> {
        let source = self.clone();
        tokio::task::spawn_blocking(move || {
            let file = tree::open(&source.mount, &source.relative).map_err(|_| unavailable())?;
            let meta = file.metadata().map_err(|_| unavailable())?;
            let time = meta.modified().map_err(|_| unavailable())?;
            if !meta.is_file()
                || meta.len() != source.size
                || DateTime::<Utc>::from(time).trunc_subsecs(6) != source.modified
            {
                return Err(unavailable());
            }
            Ok(file)
        })
        .await
        .map_err(|_| unavailable())?
    }
}

pub(crate) async fn facts(
    pool: &PgPool,
    config: &Config,
    id: i64,
) -> AppResult<(VideoFacts, singularr_core::flow::run::Facts, CheckedSource)> {
    static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
    let _slot = SLOTS.acquire().await.map_err(|_| unavailable())?;
    let indexed = source(pool, config, id).await?;
    let file = indexed.open().await?;
    let probe = crate::import::examine::probe(&file, &indexed.mount.join(&indexed.relative)).await;
    let checked = CheckedSource { indexed, file };
    checked.recheck(pool, config, id).await?;
    let indexed = &checked.indexed;
    let unreadable = || AppError::bad_request("No readable video track was found.");
    let probe = probe.map_err(|_| unreadable())?;
    let video = probe.primary_video().ok_or_else(unreadable)?;
    let tracks = |kind: &str| {
        probe
            .streams
            .iter()
            .filter(|s| s.codec_type.as_deref() == Some(kind))
            .count()
    };
    // Use the same checked file and bounded probe for the desktop and flow
    // conditions. A plain recording has no manager, movie or episode kind.
    let path = Path::new(&indexed.relative);
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(unavailable)?;
    let mut input = singularr_core::flow::run::Facts {
        name: name.to_owned(),
        release: singularr_core::release::parse(name),
        library: Some(indexed.library.clone()),
        container: path
            .extension()
            .and_then(|s| s.to_str())
            .map(str::to_ascii_lowercase),
        ..Default::default()
    };
    // File predicates use the release kind separately from the step kind.
    // Years and episode markers are common in personal recording names.
    input.release.kind = singularr_core::release::MediaKind::Unknown;
    input.ctx.size_bytes = Some(indexed.size);
    if let Some(streams) = crate::import::examine::stream_facts(&probe) {
        input.ctx.media = Some(streams.media());
        input.ctx.languages = streams.languages;
    }
    crate::processing::runs::probe_facts(&probe, &mut input);
    let details = VideoFacts {
        codec: video.codec_name.clone(),
        width: video.width,
        height: video.height,
        duration_seconds: probe.format.seconds().filter(|s| s.is_finite() && *s > 0.0),
        audio_tracks: tracks("audio"),
        subtitle_tracks: tracks("subtitle"),
        flows: None,
    };
    Ok((details, input, checked))
}
