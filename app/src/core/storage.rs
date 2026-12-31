//! Gather the installation's Native folders, the folders of the libraries Singularr reads, and
//! the movie scan's folders.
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

/// What the workspace sees of each folder: the Native mounts and the completed downloads folder,
/// each folder of a library Singularr reads (`folders`: its name and its folders), and each
/// folder of the movie scan.
pub async fn local_observations(
    config: &Config,
    native: bool,
    folders: &[(String, Vec<String>)],
) -> Vec<StorageObservation> {
    use StoragePurpose::{Downloads, Library, Optional};
    let roots = &config.native_storage;
    let mut jobs = Vec::new();
    let downloads: Vec<String> = roots.downloads.iter().cloned().collect();
    let mut assigned = vec![
        (
            "Movies",
            Library,
            &roots.movies,
            "SINGULARR_NATIVE_MOVIE_ROOT",
        ),
        ("Shows", Library, &roots.shows, "SINGULARR_NATIVE_SHOW_ROOT"),
        (
            "Downloads",
            Downloads,
            &downloads,
            "SINGULARR_NATIVE_DOWNLOAD_ROOT",
        ),
    ];
    // Further folders are a choice: none of them says nothing.
    if !roots.imports.is_empty() {
        let setting = "SINGULARR_NATIVE_IMPORT_ROOT";
        assigned.push(("Import folders", Optional, &roots.imports, setting));
    }
    // Each mount, or one line that says none is assigned.
    let lines = assigned.iter().flat_map(|(name, purpose, paths, setting)| {
        let none = paths.is_empty().then_some(None);
        let each = paths.iter().map(|p| Some(p.as_str()));
        each.chain(none)
            .map(move |path| (*name, *purpose, path, *setting))
    });
    for (name, purpose, path, setting) in lines {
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
    for (name, paths) in folders {
        for path in paths {
            jobs.push((
                name.as_str(),
                Optional,
                Some(path.as_str()),
                "Library folder.".into(),
            ));
        }
    }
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
