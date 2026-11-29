//! Gather the installation's configured native and optional scanner folders.
use super::config::Config;
pub use singularr_platform::storage::{
    DownloadEvidence, MappingAssessment, StorageObservation, StoragePurpose, StorageReport,
    StorageRow, StorageStatus, WORKSPACE, assess,
};
use std::path::Path;
use std::time::Duration;
use tokio::sync::Semaphore;

static LOCAL_PROBES: Semaphore = Semaphore::const_new(4);

async fn local(
    library: &str,
    purpose: StoragePurpose,
    path: Option<&str>,
    hint: &str,
) -> StorageObservation {
    let mut row = StorageObservation {
        library: library.to_owned(),
        purpose,
        observer: WORKSPACE.to_owned(),
        path: path.map(str::to_owned),
        visible: None,
        writable: None,
        available_bytes: None,
        detail: hint.to_owned(),
        download_evidence: None,
    };
    if path.is_some_and(|path| !super::config::storage_path(path)) {
        row.path = None;
        row.detail = "Use an absolute mounted folder in the workspace container.".into();
        return row;
    }
    let Some(path) = path.map(str::to_owned) else {
        return row;
    };
    let probe = async move {
        let permit = LOCAL_PROBES.acquire().await.ok()?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            singularr_platform::storage::inspect_directory(Path::new(&path))
        })
        .await
        .ok()
    };
    if let Ok(Some(facts)) = tokio::time::timeout(Duration::from_secs(3), probe).await {
        row.visible = facts.visible;
        row.writable = facts.writable;
        row.available_bytes = facts.available_bytes;
    } else {
        row.detail = "The workspace could not finish reading this folder in time.".into();
    }
    row
}

pub async fn local_observations(config: &Config, native: bool) -> Vec<StorageObservation> {
    use StoragePurpose::{Downloads, Library, Optional};
    let roots = &config.native_storage;
    let mut jobs = Vec::new();
    for (name, purpose, path, setting) in [
        (
            "Movies",
            Library,
            roots.movies.as_deref(),
            "SINGULARR_NATIVE_MOVIE_ROOT",
        ),
        (
            "Shows",
            Library,
            roots.shows.as_deref(),
            "SINGULARR_NATIVE_SHOW_ROOT",
        ),
        (
            "Downloads",
            Downloads,
            roots.downloads.as_deref(),
            "SINGULARR_NATIVE_DOWNLOAD_ROOT",
        ),
    ] {
        if native || path.is_some() {
            jobs.push((
                name,
                purpose,
                path,
                if path.is_some() {
                    "Assigned folder in the workspace container.".to_string()
                } else {
                    format!("No workspace folder is assigned. Set {setting} to its container path.")
                },
            ));
        }
    }
    jobs.push((
        "Music",
        Optional,
        Some(config.music.root.as_str()),
        "Music scan folder.".into(),
    ));
    jobs.push((
        "Home movies",
        Optional,
        Some(config.home_movies.root.as_str()),
        "Home video scan folder.".into(),
    ));
    for root in &config.movie_folders.roots {
        jobs.push((
            "Movies",
            Optional,
            Some(root.as_str()),
            "Movie edition scan folder.".into(),
        ));
    }
    let mut probes = Vec::with_capacity(jobs.len());
    for (name, purpose, path, hint) in &jobs {
        probes.push(local(name, *purpose, *path, hint));
    }
    futures::future::join_all(probes).await
}
