//! Read-only directory observations and assessment across process namespaces.
//! No probe creates, renames, or removes a file.
use serde::Serialize;
use std::path::Path;
use utoipa::ToSchema;
pub mod folders;
mod mappings;
pub mod tree;
pub use mappings::download_host;

/// Unknown fields remain unknown when the operating system cannot supply an observation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DirectoryFacts {
    pub visible: Option<bool>,
    pub writable: Option<bool>,
    pub available_bytes: Option<u64>,
}

#[cfg(target_os = "linux")]
pub fn inspect_directory(path: &Path) -> DirectoryFacts {
    use rustix::fs::{Access, AtFlags, Mode, OFlags, StatVfsMountFlags, accessat, fstatvfs, open};
    use rustix::io::Errno;

    // Anchor both permission and capacity checks to this directory, including bind mounts.
    let directory = match open(
        path,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(Errno::NOENT | Errno::NOTDIR | Errno::ACCESS | Errno::PERM) => {
            return DirectoryFacts {
                visible: Some(false),
                ..DirectoryFacts::default()
            };
        }
        Err(_) => return DirectoryFacts::default(),
    };
    let access = |mode| match accessat(&directory, ".", mode | Access::EXEC_OK, AtFlags::EACCESS) {
        Ok(()) => Some(true),
        Err(Errno::ACCESS | Errno::ROFS | Errno::PERM) => Some(false),
        Err(_) => None,
    };
    let mount = fstatvfs(&directory).ok();
    let writable = if mount
        .as_ref()
        .is_some_and(|m| m.f_flag.contains(StatVfsMountFlags::RDONLY))
    {
        Some(false)
    } else {
        access(Access::WRITE_OK)
    };
    DirectoryFacts {
        visible: access(Access::READ_OK),
        writable,
        available_bytes: mount.and_then(|m| m.f_bavail.checked_mul(m.f_frsize)),
    }
}

#[cfg(not(target_os = "linux"))]
pub fn inspect_directory(path: &Path) -> DirectoryFacts {
    let visible = match std::fs::read_dir(path) {
        Ok(_) => Some(true),
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::NotFound
                    | std::io::ErrorKind::NotADirectory
                    | std::io::ErrorKind::PermissionDenied
            ) =>
        {
            Some(false)
        }
        Err(_) => None,
    };
    DirectoryFacts {
        visible,
        ..DirectoryFacts::default()
    }
}

#[cfg(all(test, target_os = "linux"))]
mod directory_tests {
    use super::*;
    #[test]
    fn observations_leave_a_directory_empty_and_distinguish_a_missing_child() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir(&root).unwrap();
        let facts = inspect_directory(&root);
        assert_eq!(facts.visible, Some(true));
        assert_eq!(facts.writable, Some(true));
        assert!(facts.available_bytes.is_some());
        assert_eq!(inspect_directory(&root.join("absent")).visible, Some(false));
        assert_eq!(root.read_dir().unwrap().count(), 0);
        std::fs::remove_dir(root).unwrap();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum StoragePurpose {
    Library,
    Downloads,
    Optional,
}

/// Association evidence collected from the download client configuration or a manager's rule.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum DownloadEvidence {
    Client { host: String },
    Mapping { host: String, remote_prefix: String },
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct StorageObservation {
    pub library: String,
    pub purpose: StoragePurpose,
    /// The workspace process or the configured integration reporting this folder.
    pub observer: String,
    pub path: Option<String>,
    pub visible: Option<bool>,
    pub writable: Option<bool>,
    pub available_bytes: Option<u64>,
    pub detail: String,
    #[serde(skip)]
    pub download_evidence: Option<DownloadEvidence>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum StorageStatus {
    Ready,
    Blocked,
    Unknown,
    Optional,
}

/// Comparison between a manager's remote prefix and a download client's default folder.
/// `coversDefault` includes an exact match or ancestor. `subfolder` covers only a child.
/// `disjoint` identifies different branches. `unresolvedClient` and `ambiguousClient`
/// mean zero or multiple clients were linked. `uncomparablePath` requires more path evidence.
/// The comparison does not establish filesystem access.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum MappingAssessment {
    CoversDefault,
    Subfolder,
    Disjoint,
    UnresolvedClient,
    AmbiguousClient,
    UncomparablePath,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct StorageRow {
    #[serde(flatten)]
    pub observation: StorageObservation,
    pub status: StorageStatus,
    /// Present for a configured manager path mapping. Other observations serialize this field as null.
    #[schema(required = true)]
    pub mapping_assessment: Option<MappingAssessment>,
    pub next_action: Option<String>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct StorageReport {
    pub management_path: String,
    pub required_bytes: Option<u64>,
    pub rows: Vec<StorageRow>,
}

pub const WORKSPACE: &str = "Singularr";

fn verdict(
    row: &StorageObservation,
    required: Option<u64>,
    different_paths: bool,
) -> (StorageStatus, Option<String>) {
    use StorageStatus::{Blocked, Optional, Ready, Unknown};
    let (status, action) = if row.purpose == StoragePurpose::Optional && row.path.is_none() {
        (
            Unknown,
            Some("Check the optional source's connection and run the storage check again."),
        )
    } else if row.purpose == StoragePurpose::Optional {
        (Optional, None)
    } else if row.visible == Some(false) {
        (
            Blocked,
            Some("Check that this service can traverse and read the configured directory."),
        )
    } else if row.purpose == StoragePurpose::Library && row.writable == Some(false) {
        (
            Blocked,
            Some(
                "Give the importing service write access to this library or choose another destination.",
            ),
        )
    } else if row.purpose == StoragePurpose::Library
        && row
            .available_bytes
            .is_some_and(|free| free < required.unwrap_or(1))
    {
        (
            Blocked,
            Some("Free space on this destination or choose a library with enough space."),
        )
    } else if row.path.is_none() {
        (
            Unknown,
            Some("Check the folder assignment and connection for this service."),
        )
    } else if different_paths {
        (
            Unknown,
            Some(
                "The services report different paths. Verify their volume mounts or remote path mapping before import.",
            ),
        )
    } else if row.purpose == StoragePurpose::Downloads && row.visible.is_none() {
        (
            Unknown,
            Some(
                "Compare the downloader's completed folder with the importing service's volume mounts and remote path mappings.",
            ),
        )
    } else if row.visible != Some(true) {
        (
            Unknown,
            Some("Check this directory from the process that will read it."),
        )
    } else if row.purpose == StoragePurpose::Library && row.writable.is_none() {
        (
            Unknown,
            Some("Verify the importing service can write to the destination folder."),
        )
    } else if row.purpose == StoragePurpose::Library && row.available_bytes.is_none() {
        (
            Unknown,
            Some("Check the destination's available space before importing."),
        )
    } else {
        (Ready, None)
    };
    (status, action.map(str::to_owned))
}

/// Compare assigned roots within a role and manager rules against their associated clients.
pub fn assess(
    management_path: String,
    required_bytes: Option<u64>,
    mut workspace: Vec<StorageObservation>,
    services: Vec<StorageObservation>,
) -> StorageReport {
    if management_path == "connected" {
        for (purpose, name, note) in [
            (
                StoragePurpose::Library,
                "Library",
                "No connected manager reported a library destination.",
            ),
            (
                StoragePurpose::Downloads,
                "Downloads",
                "No connected service reported its completed-download folder.",
            ),
        ] {
            if !services.iter().any(|r| r.purpose == purpose) {
                workspace.push(StorageObservation {
                    library: name.into(),
                    purpose,
                    observer: WORKSPACE.into(),
                    path: None,
                    visible: None,
                    writable: None,
                    available_bytes: None,
                    detail: note.into(),
                    download_evidence: None,
                });
            }
        }
    }
    workspace.sort_unstable();
    workspace.dedup();
    let mut services = services;
    services.sort_unstable();
    services.dedup();
    let mapping_checks = mappings::check(&services);
    let row = |observation, different| {
        let (status, next_action) = verdict(&observation, required_bytes, different);
        StorageRow {
            observation,
            status,
            mapping_assessment: None,
            next_action,
        }
    };
    let mut rows: Vec<_> = services
        .into_iter()
        .zip(mapping_checks)
        .map(|(observation, mapping)| {
            let different = observation.purpose != StoragePurpose::Optional
                && observation.path.as_ref().is_some_and(|path| {
                    workspace.iter().any(|r| {
                        r.purpose == observation.purpose
                            && r.library == observation.library
                            && r.path.as_ref().is_some_and(|root| {
                                path.trim_end_matches('/') != root.trim_end_matches('/')
                            })
                    })
                });
            let mut result = row(observation, different);
            if let Some((assessment, detail, action)) = mapping {
                result.mapping_assessment = Some(assessment);
                result.observation.detail.push(' ');
                result.observation.detail.push_str(&detail);
                if result.status != StorageStatus::Blocked {
                    result.status = StorageStatus::Unknown;
                    result.next_action = Some(action.into());
                }
            }
            result
        })
        .collect();
    rows.extend(workspace.into_iter().map(|o| row(o, false)));
    rows.sort_by(|a, b| a.observation.cmp(&b.observation));
    StorageReport {
        management_path,
        required_bytes,
        rows,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn observed(
        library: &str,
        observer: &str,
        purpose: StoragePurpose,
        path: &str,
    ) -> StorageObservation {
        StorageObservation {
            library: library.into(),
            observer: observer.into(),
            purpose,
            path: Some(path.into()),
            visible: Some(true),
            writable: Some(true),
            available_bytes: Some(80),
            detail: "Directory observation".into(),
            download_evidence: None,
        }
    }
    fn download_client(id: &str, host: &str, path: &str) -> StorageObservation {
        let mut row = observed("Downloads", id, StoragePurpose::Downloads, path);
        row.download_evidence = Some(DownloadEvidence::Client { host: host.into() });
        row
    }

    fn mapped(host: &str, prefix: &str) -> StorageObservation {
        let mut row = observed("Downloads", "manager", StoragePurpose::Downloads, "/import");
        row.download_evidence = Some(DownloadEvidence::Mapping {
            host: host.into(),
            remote_prefix: prefix.into(),
        });
        row
    }

    fn checked_mapping(services: Vec<StorageObservation>) -> StorageRow {
        let report = assess("connected".into(), None, Vec::new(), services);
        report
            .rows
            .into_iter()
            .find(|r| r.observation.observer == "manager")
            .unwrap()
    }

    #[test]
    fn mapping_compares_the_remote_prefix_with_the_associated_client_only() {
        let client = download_client("sab", "downloads", "/downloads/finished/tv");
        let unrelated = download_client("torrent", "other", "/downloads/finish");
        for (prefix, code, message, action) in [
            (
                "/downloads/finished/",
                "coversDefault",
                "covers the default",
                "read a completed file",
            ),
            (
                "/downloads/finish",
                "disjoint",
                "does not cover the default",
                "other path mappings",
            ),
            (
                "/Downloads/finished",
                "disjoint",
                "does not cover the default",
                "other path mappings",
            ),
            (
                "/downloads/finished/tv/movies",
                "subfolder",
                "covers a subfolder",
                "job uses that subfolder",
            ),
            (
                "/downloads/finished/../finished",
                "uncomparablePath",
                "could not be compared",
                "remote prefix",
            ),
        ] {
            let row = checked_mapping(vec![
                mapped("Downloads.", prefix),
                unrelated.clone(),
                client.clone(),
            ]);
            assert_eq!(row.status, StorageStatus::Unknown, "{prefix}");
            assert_eq!(
                serde_json::to_value(&row).unwrap()["mappingAssessment"],
                code
            );
            assert!(
                row.observation.detail.contains(message),
                "{}",
                row.observation.detail
            );
            assert!(
                row.observation.detail.contains("sab")
                    && !row.observation.detail.contains("torrent")
            );
            assert!(row.next_action.as_deref().unwrap().contains(action));
        }
    }

    #[test]
    fn mapping_preserves_ambiguity_and_unreported_paths() {
        let client = download_client("active", "nas", "/data");
        let mut offline = download_client("offline", "NAS", "/downloads");
        offline.path = None;
        let ambiguous = checked_mapping(vec![offline.clone(), client, mapped("nas", "/data")]);
        assert_eq!(
            serde_json::to_value(&ambiguous).unwrap()["mappingAssessment"],
            "ambiguousClient"
        );
        assert!(ambiguous.observation.detail.contains("multiple possible"));
        assert!(!ambiguous.observation.detail.contains("active"));
        let unresolved = checked_mapping(vec![offline, mapped("nas", "/data")]);
        assert!(
            unresolved
                .observation
                .detail
                .contains("could not be compared")
        );
        let other_host = checked_mapping(vec![
            download_client("unrelated", "other", "/data"),
            mapped("nas", "/data"),
        ]);
        assert_eq!(
            serde_json::to_value(&other_host).unwrap()["mappingAssessment"],
            "unresolvedClient"
        );
        assert!(
            other_host
                .observation
                .detail
                .contains("could not be linked")
        );
        for host in [
            "localhost",
            "127.0.0.1",
            "[::]",
            "https://user:credential@nas",
        ] {
            let untrusted = checked_mapping(vec![
                download_client("download", host, "/data"),
                mapped(host, "/data"),
            ]);
            let json = serde_json::to_string(&untrusted).unwrap();
            assert!(json.contains("could not be linked"));
            assert!(!json.contains("credential") && !json.contains("downloadEvidence"));
        }
    }

    #[test]
    fn windows_mapping_uses_remote_components_on_any_server_os() {
        for (prefix, path, message) in [
            (r"D:\COMPLETE\", "d:/complete/shows", "covers the default"),
            (r"D:\Complete", "d:/completed", "does not cover the default"),
            (
                r"\\NAS\Downloads",
                "//nas/downloads/final",
                "covers the default",
            ),
            (
                r"\\NAS\Downloads",
                r"\\nas\DownloadsArchive",
                "does not cover the default",
            ),
            (r"\\NAS\Downloads", r"D:\Downloads", "could not be compared"),
            ("/completed", r"D:\completed", "could not be compared"),
            (r"\\?\Volume", r"\\?\Volume\secret", "could not be compared"),
        ] {
            let row = checked_mapping(vec![
                mapped("[2001:db8::1]", prefix),
                download_client("client", "2001:db8::1", path),
            ]);
            assert!(
                row.observation.detail.contains(message),
                "{prefix} {path}: {}",
                row.observation.detail
            );
            assert_eq!(row.status, StorageStatus::Unknown);
        }
    }
    #[test]
    fn mismatched_names_require_confirmation_and_individual_evidence_controls_verdicts() {
        use StoragePurpose::*;
        use StorageStatus as S;
        let workspace = observed("Movies", WORKSPACE, Library, "/library");
        let manager = observed("Movies", "radarr", Library, "/movies");
        let mut offline = observed("Shows", "sonarr", Library, "/shows");
        offline.visible = None;
        offline.available_bytes = None;
        let mut scan = observed("Music", WORKSPACE, Optional, "/music");
        scan.writable = Some(false);
        let mut download = observed("Downloads", WORKSPACE, Downloads, "/ready");
        download.writable = Some(false);
        let check = assess(
            "native".into(),
            Some(80),
            vec![scan, download.clone(), workspace.clone(), workspace.clone()],
            vec![manager, offline],
        );
        assert_eq!(check.rows.len(), 5);
        for row in &check.rows {
            assert_eq!(
                serde_json::to_value(row).unwrap().get("mappingAssessment"),
                Some(&serde_json::Value::Null)
            );
        }
        let status = |name: &str, observer: &str| {
            check
                .rows
                .iter()
                .find(|r| r.observation.library == name && r.observation.observer == observer)
                .unwrap()
                .status
        };
        assert_eq!(status("Movies", WORKSPACE), S::Ready);
        assert_eq!(status("Movies", "radarr"), S::Unknown);
        assert_eq!(status("Shows", "sonarr"), S::Unknown);
        assert_eq!(status("Music", WORKSPACE), S::Optional);
        assert_eq!(status("Downloads", WORKSPACE), S::Ready);
        assert_eq!(verdict(&workspace, Some(81), false).0, S::Blocked);
        assert_eq!(verdict(&download, Some(81), false).0, S::Ready);
        let mut full = workspace.clone();
        full.available_bytes = Some(0);
        assert_eq!(verdict(&full, None, false).0, S::Blocked);
        full.purpose = Optional;
        assert_eq!(verdict(&full, None, false).0, S::Optional);
        full.purpose = Downloads;
        full.writable = Some(false);
        assert_eq!(verdict(&full, Some(81), false).0, S::Ready);
        let mut ro = workspace;
        ro.writable = Some(false);
        assert_eq!(verdict(&ro, None, false).0, S::Blocked);
    }
}
