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
    /// Filename only, without the library root.
    pub file: String,
    /// Opaque identity of the checked index entry and opened file.
    pub revision: String,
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
    /// Present only after the owner checked one current, permitted output.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confirmation: Option<String>,
}

/// The two folder mounts are all a processing worker needs to check the
/// source again without retaining the rest of the application configuration.
#[derive(Clone, Default)]
pub(crate) struct Mounts {
    home: PathBuf,
    video: PathBuf,
}

impl From<&Config> for Mounts {
    fn from(config: &Config) -> Self {
        Self {
            home: PathBuf::from(&config.home_movies.root),
            video: PathBuf::from(&config.videos.root),
        }
    }
}

#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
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

async fn source(pool: &PgPool, mounts: &Mounts, id: i64) -> AppResult<Source> {
    let row = store::get(pool, id).await?;
    indexed_source(pool, mounts, row).await
}

async fn indexed_source<'e>(
    pool: impl sqlx::PgExecutor<'e>,
    mounts: &Mounts,
    row: Option<store::TapeRow>,
) -> AppResult<Source> {
    let row = row
        .filter(|r| r.missing_since.is_none() && r.size_bytes > 0)
        .ok_or_else(unavailable)?;
    let library = folders::active(pool, &KINDS)
        .await?
        .into_iter()
        .find(|l| l.id == row.library_id && l.overlap.is_none() && l.folders.contains(&row.root))
        .ok_or_else(unavailable)?;
    let mount = Path::new(match library.kind.as_str() {
        "homevideo" => &mounts.home,
        "video" => &mounts.video,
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
    version: (u64, u64, i64, i64),
}

/// Kept in the run, never accepted from the caller or sent to the worker.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Recording {
    pub id: i64,
    version: (u64, u64, i64, i64),
    indexed: Source,
}

impl Recording {
    pub fn size(&self) -> i64 {
        self.indexed.size as i64
    }

    pub async fn current(&self, pool: &PgPool, mounts: &Mounts, path: &str) -> bool {
        if self.indexed.mount.join(&self.indexed.relative) != Path::new(path) {
            return false;
        }
        matches!(source(pool,mounts,self.id).await,Ok(active) if active==self.indexed)
            && self.entry_current().await
    }

    /// Recheck after waiting on the action, flow and grant. Keep the library
    /// and index entry stable until the writer has accepted this placement.
    pub async fn locked_current(&self, conn: &mut sqlx::PgConnection, mounts: &Mounts) -> bool {
        if !matches!(
            sqlx::query_scalar::<_, String>(
                "SELECT id FROM defined_libraries WHERE id=$1 AND NOT archived FOR SHARE"
            )
            .bind(&self.indexed.library)
            .fetch_optional(&mut *conn)
            .await,
            Ok(Some(_))
        ) {
            return false;
        }
        let Ok(row) = store::get_in(conn, self.id).await else {
            return false;
        };
        matches!(indexed_source(conn,mounts,row).await,Ok(active) if active==self.indexed)
            && self.entry_current().await
    }

    async fn entry_current(&self) -> bool {
        self.indexed
            .open()
            .await
            .is_ok_and(|file| CheckedSource::version(&file).ok() == Some(self.version))
    }
}

impl CheckedSource {
    pub(crate) fn recording(&self, id: i64) -> Recording {
        Recording {
            id,
            version: self.version,
            indexed: self.indexed.clone(),
        }
    }

    /// Bind the explicit check to the opened file. Replacing an entry and
    /// restoring its timestamp must not reuse a confirmation for an old file.
    fn version(file: &File) -> AppResult<(u64, u64, i64, i64)> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let m = file.metadata().map_err(|_| unavailable())?;
            Ok((m.dev(), m.ino(), m.ctime(), m.ctime_nsec()))
        }
        #[cfg(not(unix))]
        {
            Err(unavailable())
        }
    }

    /// Both reads use the checked descriptor under the library mount.
    pub(crate) async fn contents(
        &self,
    ) -> AppResult<(String, singularr_platform::placement::Content)> {
        use singularr_platform::placement::{Content, same_version};
        use std::io::Seek;
        let mut file = self.file.try_clone().map_err(|_| unavailable())?;
        let size = self.indexed.size;
        tokio::task::spawn_blocking(move || -> std::io::Result<_> {
            let before = file.metadata()?;
            let sample = crate::processing::runs::fingerprint_file(&file, size)?;
            file.rewind()?;
            let content = Content::read(&file)?;
            if !same_version(&before, &file.metadata()?)? {
                return Err(std::io::Error::other("Recording changed"));
            }
            Ok((sample, content))
        })
        .await
        .map_err(|_| unavailable())?
        .map_err(|_| unavailable())
    }

    pub(crate) fn path(&self) -> PathBuf {
        self.indexed.mount.join(&self.indexed.relative)
    }

    pub(crate) async fn recheck(&self, pool: &PgPool, config: &Config, id: i64) -> AppResult<()> {
        if self.indexed != source(pool, &Mounts::from(config), id).await? {
            return Err(unavailable());
        }
        let current = self.indexed.open().await?;
        if Self::version(&current)? != self.version || Self::version(&self.file)? != self.version {
            return Err(unavailable());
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
    let indexed = source(pool, &Mounts::from(config), id).await?;
    let file = indexed.open().await?;
    let version = CheckedSource::version(&file)?;
    let probe = crate::import::examine::probe(&file, &indexed.mount.join(&indexed.relative)).await;
    let checked = CheckedSource {
        indexed,
        version,
        file,
    };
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
    use sha2::{Digest, Sha256};
    let identity = serde_json::to_vec(&checked.recording(id)).map_err(|_| unavailable())?;
    let details = VideoFacts {
        revision: hex::encode(Sha256::digest(identity)),
        file: name.to_owned(),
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
