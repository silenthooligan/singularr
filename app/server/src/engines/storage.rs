//! Read-only storage evidence in the reporting service's own filesystem namespace.
mod plex_guard;
use super::service::EngineSet;
use super::{DownloadClient, DownloadPathMapping, LibraryEngine, MediaServer, ReportedFolder};
use crate::core::config::DownloadClientConfig;
use crate::core::storage::{DownloadEvidence, StorageObservation, StoragePurpose};
use futures::{FutureExt, StreamExt, future::BoxFuture, stream};
use singularr_platform::storage::download_host as hostname;
use singularr_sdk::model::TitleKind;
use std::collections::HashMap;
use std::future::Future;
use std::time::Duration;

const MAX_ROWS: usize = 128;
const DEADLINE: Duration = Duration::from_secs(4);
const TOTAL_DEADLINE: Duration = Duration::from_secs(12);

/// Connector paths are displayed to the owner. Never open them locally or accept URLs.
fn folder(path: &str) -> Option<&str> {
    let b = path.as_bytes();
    let absolute = path.starts_with('/')
        || path.starts_with(r"\\")
        || (b.len() >= 3
            && b[0].is_ascii_alphabetic()
            && b[1] == b':'
            && matches!(b[2], b'/' | b'\\'));
    let authority = path
        .strip_prefix("//")
        .or_else(|| path.strip_prefix(r"\\"))
        .and_then(|p| p.split(['/', '\\']).next());
    (absolute
        && !path.contains("://")
        && !path.chars().any(char::is_control)
        && path.len() <= 4096
        && !authority.is_some_and(|a| a.contains('@')))
    .then_some(path)
}

fn row(
    owner: &str,
    library: &str,
    purpose: StoragePurpose,
    facts: ReportedFolder,
    detail: &str,
) -> StorageObservation {
    StorageObservation {
        observer: owner.into(),
        library: library.into(),
        purpose,
        path: facts.path.filter(|p| folder(p).is_some()),
        visible: facts.accessible,
        writable: None,
        download_evidence: None,
        available_bytes: facts.available_bytes,
        detail: detail.into(),
    }
}

async fn read<T, E>(request: impl Future<Output = Result<T, E>>) -> Option<T> {
    tokio::time::timeout(DEADLINE, request).await.ok()?.ok()
}

fn configured_host(address: &str) -> Option<String> {
    let url = reqwest::Url::parse(address).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    hostname(url.host_str()?)
}

fn mapping(owner: &str, mapping: DownloadPathMapping) -> StorageObservation {
    let remote_prefix = folder(&mapping.remote_path);
    let detail = match remote_prefix {
        Some(remote) => format!("This manager maps the remote prefix {remote} to this folder."),
        None => {
            "This manager has a download path mapping. Review both paths in the manager.".into()
        }
    };
    let mut observation = row(
        owner,
        "Downloads",
        StoragePurpose::Downloads,
        ReportedFolder {
            path: Some(mapping.local_path),
            ..Default::default()
        },
        &detail,
    );
    // Keep credentials and malformed inputs out of evidence, but preserve that this was a rule.
    observation.download_evidence = Some(DownloadEvidence::Mapping {
        host: hostname(&mapping.host).unwrap_or_default(),
        remote_prefix: remote_prefix.unwrap_or_default().to_owned(),
    });
    observation
}

async fn manager_roots(manager: &dyn LibraryEngine) -> Vec<StorageObservation> {
    let engine = manager.engine();
    let library = library_name(engine.kind);
    let report = |facts, detail| row(&engine.id, library, StoragePurpose::Library, facts, detail);
    match read(manager.storage_roots()).await {
        Some(roots) if !roots.is_empty() => {
            let truncated = roots.len() > MAX_ROWS;
            let mut rows: Vec<_> = roots
                .into_iter()
                .take(MAX_ROWS)
                .map(|r| report(r, "Library root reported by this manager."))
                .collect();
            if truncated {
                rows.push(report(
                    Default::default(),
                    "Additional roots are listed in the manager.",
                ));
            }
            rows
        }
        Some(_) => vec![report(
            Default::default(),
            "This manager reported no library roots. Check its root folder settings.",
        )],
        None => vec![report(
            Default::default(),
            "The manager's root folders could not be read. Check its connection.",
        )],
    }
}

async fn manager_mappings(manager: &dyn LibraryEngine) -> Vec<StorageObservation> {
    mapped_folders(
        &manager.engine().id,
        read(manager.download_path_mappings()).await,
    )
}

fn mapped_folders(id: &str, mappings: Option<Vec<DownloadPathMapping>>) -> Vec<StorageObservation> {
    let note = |text| {
        row(
            id,
            "Downloads",
            StoragePurpose::Downloads,
            Default::default(),
            text,
        )
    };
    let Some(mappings) = mappings else {
        return vec![note(
            "The manager's download path mappings could not be read. Check its connection.",
        )];
    };
    if mappings.is_empty() {
        return vec![note(
            "This manager has no configured download path mappings. Confirm the client and manager can see the completed files through their mounts.",
        )];
    }
    let truncated = mappings.len() > MAX_ROWS;
    let mut rows: Vec<_> = mappings
        .into_iter()
        .take(MAX_ROWS)
        .map(|m| mapping(id, m))
        .collect();
    if truncated {
        rows.push(note(
            "Additional download path mappings are listed in the manager.",
        ));
    }
    rows
}

pub(crate) async fn client(
    client: &dyn DownloadClient,
    evidence: Option<DownloadEvidence>,
) -> Vec<StorageObservation> {
    let (facts, detail) = match read(client.download_folder()).await {
        Some(facts) if facts.path.as_deref().and_then(folder).is_some() => (
            facts,
            "Default download destination reported by this client. Jobs can override it.",
        ),
        Some(facts) if facts.available_bytes.is_some() => (
            facts,
            "This client reported space for its download destination without a folder path.",
        ),
        Some(facts) if facts.path.is_some() => (
            facts,
            "The configured destination is not an absolute filesystem path. Check its location in the download client.",
        ),
        Some(facts) => (
            facts,
            "This client did not report its download destination.",
        ),
        None => (
            Default::default(),
            "The download destination could not be read. Check the client connection.",
        ),
    };
    let mut result = row(
        client.id(),
        "Downloads",
        StoragePurpose::Downloads,
        facts,
        detail,
    );
    result.download_evidence = evidence;
    vec![result]
}

async fn plex(server: &dyn MediaServer) -> Vec<StorageObservation> {
    let report = |library, facts, detail| {
        row(
            server.id(),
            library,
            StoragePurpose::Optional,
            facts,
            detail,
        )
    };
    let Some(sections) = read(server.sections()).await else {
        return vec![report(
            "Plex libraries",
            Default::default(),
            "Plex library locations could not be read. Check its connection.",
        )];
    };
    let mut rows = Vec::new();
    for section in sections {
        let library = match section.kind.as_str() {
            "movie" => "Movies",
            "show" => "Shows",
            "artist" | "music" => "Music",
            "photo" => "Photos",
            _ => "Plex libraries",
        };
        for path in section.locations {
            if rows.len() == MAX_ROWS {
                rows.push(report(
                    "Plex libraries",
                    Default::default(),
                    "Additional library locations are listed in Plex.",
                ));
                return rows;
            }
            rows.push(report(
                library,
                ReportedFolder {
                    path: Some(path),
                    ..Default::default()
                },
                "Library location configured in Plex.",
            ));
        }
    }
    if rows.is_empty() {
        rows.push(report(
            "Plex libraries",
            Default::default(),
            "Plex reported no library locations.",
        ));
    }
    rows
}

fn library_name(kind: TitleKind) -> &'static str {
    match kind {
        TitleKind::Movie => "Movies",
        TitleKind::Show => "Shows",
    }
}

type Job<'a> = (StorageObservation, BoxFuture<'a, Vec<StorageObservation>>);

/// Keep a placeholder per source so even services queued past the deadline remain visible.
/// Unordered polling lets a fast reply through while earlier services are still offline.
async fn gather(
    jobs: Vec<Job<'_>>,
    concurrency: usize,
    budget: Duration,
) -> Vec<StorageObservation> {
    let (pending, futures): (Vec<_>, Vec<_>) = jobs.into_iter().unzip();
    let mut results: Vec<_> = pending.into_iter().map(|r| vec![r]).collect();
    let mut indexed = Vec::with_capacity(futures.len());
    for (index, job) in futures.into_iter().enumerate() {
        indexed.push(async move { (index, job.await) }.boxed());
    }
    let mut running = stream::iter(indexed).buffer_unordered(concurrency);
    let end = tokio::time::Instant::now() + budget;
    while let Ok(Some((index, rows))) = tokio::time::timeout_at(end, running.next()).await {
        results[index] = rows;
    }
    results.into_iter().flatten().collect()
}

/// Read registered adapters in parallel. Queue secondary mapping lookups after primary roots.
pub async fn observations<F>(
    engines: &EngineSet,
    downloads: &[DownloadClientConfig],
    plex_current: impl Fn() -> F + Sync,
) -> Vec<StorageObservation>
where
    F: Future<Output = bool> + Send,
{
    let mut jobs: Vec<Job<'_>> = Vec::new();
    let pending = |id, library, purpose| {
        row(
            id,
            library,
            purpose,
            Default::default(),
            "The check reached its time limit before this source replied. Try again.",
        )
    };
    for manager in &engines.arrs {
        let info = manager.engine();
        jobs.push((
            pending(&info.id, library_name(info.kind), StoragePurpose::Library),
            manager_roots(manager.as_ref()).boxed(),
        ));
    }
    let hosts: HashMap<_, _> = downloads
        .iter()
        .filter_map(|d| Some((d.id.as_str(), configured_host(d.url.as_deref()?)?)))
        .collect();
    for adapter in &engines.download_clients {
        let evidence = hosts
            .get(adapter.id())
            .map(|host| DownloadEvidence::Client { host: host.clone() });
        let mut waiting = pending(adapter.id(), "Downloads", StoragePurpose::Downloads);
        waiting.download_evidence = evidence.clone();
        jobs.push((waiting, client(adapter.as_ref(), evidence).boxed()));
    }
    for server in &engines.media_servers {
        if server.kind() == "plex" {
            jobs.push((
                pending(server.id(), "Plex libraries", StoragePurpose::Optional),
                plex_guard::read(server.id(), &plex_current, plex(server.as_ref())).boxed(),
            ));
        }
    }
    for manager in &engines.arrs {
        jobs.push((
            pending(&manager.engine().id, "Downloads", StoragePurpose::Downloads),
            manager_mappings(manager.as_ref()).boxed(),
        ));
    }
    let mut rows = gather(jobs, 4, TOTAL_DEADLINE).await;
    if !plex_current().await {
        plex_guard::discard(
            &mut rows,
            engines
                .media_servers
                .iter()
                .filter(|s| s.kind() == "plex")
                .map(|s| s.id()),
        );
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn correlation_preserves_only_deployment_hostname_and_requires_an_explicit_mapping() {
        assert_eq!(
            configured_host("https://reader:pass@Proxy.Example.Org.:8443/sab?token=sample")
                .as_deref(),
            Some("proxy.example.org")
        );
        for host in [
            "localhost",
            "127.0.0.1",
            "[::1]",
            "0.0.0.0",
            "169.254.2.3",
            "user@host",
            "host:9999",
        ] {
            assert_eq!(hostname(host), None);
        }
        let empty = mapped_folders("sonarr-a", Some(Vec::new()));
        assert_eq!(empty.len(), 1);
        assert_eq!(empty[0].observer, "sonarr-a");
        assert!(empty[0].path.is_none() && empty[0].detail.contains("no configured"));
        assert!(empty[0].download_evidence.is_none());
    }
    #[tokio::test]
    async fn a_global_deadline_keeps_each_source_and_its_timely_replies() {
        let pending = |id| {
            row(
                id,
                "Downloads",
                StoragePurpose::Downloads,
                Default::default(),
                "deadline",
            )
        };
        let ready = row(
            "fast",
            "Downloads",
            StoragePurpose::Downloads,
            ReportedFolder {
                path: Some("/done".into()),
                ..Default::default()
            },
            "answered",
        );
        let jobs: Vec<Job<'_>> = vec![
            (pending("slow"), futures::future::pending().boxed()),
            (pending("fast"), futures::future::ready(vec![ready]).boxed()),
            (pending("slow2"), futures::future::pending().boxed()),
            (pending("queued"), futures::future::pending().boxed()),
        ];
        let results = gather(jobs, 2, Duration::from_millis(60)).await;
        assert_eq!(results.len(), 4);
        assert_eq!(results[1].path.as_deref(), Some("/done"));
        assert_eq!(results[0].detail, "deadline");
        assert_eq!(results[2].detail, "deadline");
        assert_eq!(results[3].detail, "deadline");
    }
    #[test]
    fn preserves_absolute_folders_in_their_own_namespace() {
        for path in ["/data", r"Z:\Downloads", r"\\nas\movies", "D:/tv"] {
            assert_eq!(folder(path), Some(path));
        }
        for path in [
            "relative",
            "https://username:secret@private/",
            "//user@nas/films",
            r"\\user@nas\films",
            "/data\nextra",
        ] {
            assert_eq!(folder(path), None);
        }
    }
    #[test]
    fn a_rule_with_unusable_fields_still_gets_an_assessment_without_exposing_inputs() {
        let rule = mapping(
            "manager",
            DownloadPathMapping {
                host: "https://user:secret@host".into(),
                remote_path: "https://user:secret@host/folder".into(),
                local_path: "/incoming".into(),
            },
        );
        assert!(
            matches!(&rule.download_evidence, Some(DownloadEvidence::Mapping {host, remote_prefix}) if host.is_empty() && remote_prefix.is_empty())
        );
        let report = crate::core::storage::assess("connected".into(), None, Vec::new(), vec![rule]);
        let result = report
            .rows
            .iter()
            .find(|r| r.observation.observer == "manager")
            .unwrap();
        let json = serde_json::to_value(result).unwrap();
        assert_eq!(json["mappingAssessment"], "unresolvedClient");
        assert!(!json.to_string().contains("secret"));
    }

    #[test]
    fn mappings_are_configuration_without_filesystem_evidence() {
        let item = mapping(
            "sonarr",
            DownloadPathMapping {
                host: "client-a".into(),
                remote_path: "/done".into(),
                local_path: "/incoming".into(),
            },
        );
        assert_eq!(item.path.as_deref(), Some("/incoming"));
        assert!(item.detail.contains("/done") && !item.detail.contains("client-a"));
        assert!(
            matches!(&item.download_evidence, Some(DownloadEvidence::Mapping { host, remote_prefix }) if host == "client-a" && remote_prefix == "/done")
        );
        assert_eq!(
            (item.visible, item.writable, item.available_bytes),
            (None, None, None)
        );
    }
}

/// Last owner preflight for this process. Retain no addresses, account names,
/// provider messages or credentials. Paths are for matching only. A restart
/// intentionally discards all evidence. A slower old read cannot replace a newer one.
#[derive(Default)]
pub(crate) struct LastPreflight(std::sync::RwLock<Option<std::sync::Arc<Preflight>>>);

pub(crate) struct Preflight {
    pub at: chrono::DateTime<chrono::Utc>,
    pub folders: Vec<FolderSample>,
}

pub(crate) struct FolderSample {
    pub path_reported: bool,
    pub service: String,
    pub purpose: StoragePurpose,
    pub path: Option<String>,
    pub visible: Option<bool>,
    pub available_bytes: Option<u64>,
}

impl LastPreflight {
    pub fn record(
        &self,
        at: chrono::DateTime<chrono::Utc>,
        workspace: &[StorageObservation],
        connected: &[StorageObservation],
    ) {
        let folders = workspace
            .iter()
            .chain(connected)
            .filter(|row| {
                row.purpose == StoragePurpose::Downloads
                    || (row.observer == crate::core::storage::WORKSPACE
                        && row.purpose == StoragePurpose::Library)
            })
            .filter(|row| {
                !matches!(
                    row.download_evidence,
                    Some(DownloadEvidence::Mapping { .. })
                )
            })
            .map(|row| FolderSample {
                service: row.observer.clone(),
                purpose: row.purpose,
                path_reported: row.path.is_some(),
                path: if row.observer == crate::core::storage::WORKSPACE {
                    row.path.clone()
                } else {
                    None
                },
                visible: row.visible,
                available_bytes: row.available_bytes,
            })
            .collect();
        let mut last = self
            .0
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if last.as_ref().is_none_or(|p| p.at <= at) {
            *last = Some(std::sync::Arc::new(Preflight { at, folders }));
        }
    }

    pub fn snapshot(&self) -> Option<std::sync::Arc<Preflight>> {
        self.0
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

/// A reconciled row can survive omission from a short or paged listing. Only
/// the committed client read proves membership. Drop proof on restart, on
/// the next poll or if an inventory would exceed the per-client bound.
#[derive(Default)]
pub(crate) struct ListingProofs(std::sync::Mutex<std::collections::HashMap<String, Listing>>);
struct Listing {
    at: chrono::DateTime<chrono::Utc>,
    members: Option<std::collections::HashSet<String>>,
    settled: bool,
}

impl ListingProofs {
    pub(crate) fn begin(&self, client: &str, at: chrono::DateTime<chrono::Utc>) {
        let mut rows = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if rows.get(client).is_none_or(|r| r.at < at) {
            rows.insert(
                client.into(),
                Listing {
                    at,
                    members: None,
                    settled: false,
                },
            );
        }
    }
    pub(crate) fn committed(
        &self,
        client: &str,
        at: chrono::DateTime<chrono::Utc>,
        ids: Vec<String>,
        settled: bool,
    ) {
        if ids.len() > 4096 || ids.iter().any(|id| id.len() > 256) {
            return;
        }
        let members = ids.into_iter().collect();
        let mut rows = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(row) = rows.get_mut(client).filter(|row| row.at == at) {
            row.members = Some(members);
            row.settled = settled;
        }
    }
    pub(crate) fn observed(
        &self,
        client: &str,
        id: &str,
    ) -> Option<(chrono::DateTime<chrono::Utc>, bool, bool)> {
        let rows = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let row = rows.get(client)?;
        Some((row.at, row.members.as_ref()?.contains(id), row.settled))
    }
}

#[cfg(test)]
mod membership_tests {
    use super::*;
    #[test]
    fn short_unsettled_and_superseded_reads_cannot_prove_membership() {
        let readings = ListingProofs::default();
        let first = chrono::Utc::now();
        let later = first + chrono::Duration::seconds(1);
        readings.begin("client", first);
        readings.committed("client", first, vec!["wanted".into()], true);
        assert_eq!(
            readings.observed("client", "wanted"),
            Some((first, true, true))
        );
        readings.begin("client", later);
        assert_eq!(readings.observed("client", "wanted"), None);
        readings.committed("client", later, vec!["unrelated".into()], false);
        readings.committed("client", first, vec!["wanted".into()], true);
        assert_eq!(
            readings.observed("client", "wanted"),
            Some((later, false, false))
        );
        assert_eq!(
            readings.observed("client", "unrelated"),
            Some((later, true, false))
        );
    }
}
