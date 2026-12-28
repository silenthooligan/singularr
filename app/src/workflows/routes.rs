//! Read-only route rehearsal. Configuration, external observations and evidence
//! for a single delivery are different records. No connection or worker probes.
use super::Runtime;
use crate::{
    acquire::{
        grabs, inbox,
        readiness::{Context, LibraryIdentity, LibraryReadiness, SectionLink},
    },
    catalog::{configuration::Mode, defined, folders},
    core::{
        auth::Caller,
        error::{AppError, AppResult},
        model::{Area, Need},
    },
    engines::{
        access::{PLACE, PLACEMENT},
        store::{self as engines, EngineStateRow},
    },
    import::{
        evidence::{self, ImportEvidence, ListingRead},
        store as imports,
    },
    processing::store as processing,
};
use chrono::{DateTime, Utc};
use serde::Serialize;
use std::time::Duration;
use utoipa::ToSchema;

pub(crate) struct Request {
    pub id: String,
    pub revision: i64,
    pub import: Option<i64>,
    pub processing: bool,
    pub required_bytes: Option<u64>,
}

pub(crate) enum Checked {
    Report(Box<RouteEvidence>),
    Changed,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RouteEvidence {
    pub evaluated_at: DateTime<Utc>,
    pub library: LibraryReadiness,
    /// A Connected, catalog or ambiguous definition has no Native sender.
    pub native: Option<NativeRouteEvidence>,
    pub delivery: Option<ImportEvidence>,
    /// Optional external services. A missing worker never changes Native placement.
    pub processing: Option<Vec<ProcessingEvidence>>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NativeRouteEvidence {
    pub sources: Vec<inbox::SourceRoute>,
    pub clients: Vec<ClientEvidence>,
    /// Only the owner sees the category. It is mandatory for Usenet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    pub category_set: bool,
    pub download_root_configured: bool,
    pub workspace_downloads: Option<RootObservation>,
    pub worker_configured: bool,
    pub placement_granted: bool,
    pub destinations: Vec<DestinationEvidence>,
}

/// A configured mount cannot establish whether a worker can write.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DestinationEvidence {
    pub position: usize,
    pub mount_matches: bool,
    pub workspace_mount: Option<RootObservation>,
    pub overlaps_downloads: bool,
    pub competing_library: bool,
    pub storage_block: Option<&'static str>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum PassState {
    Unknown,
    Stale,
    Unavailable,
    Observed,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ServiceObservation {
    pub service: String,
    pub state: PassState,
    pub observed_at: Option<DateTime<Utc>>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ClientEvidence {
    pub client: ServiceObservation,
    pub completed_root: Option<RootObservation>,
    pub protocol: String,
    pub adds: bool,
    /// Selection precedes permission checks. Another instance never inherits this send.
    pub selected: bool,
    pub caller_granted: bool,
    pub service_granted: bool,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProcessingEvidence {
    pub processor: ServiceObservation,
    /// Last reported count. Absence is unknown, zero is a reported lack of nodes.
    pub nodes: Option<i64>,
    pub nodes_at: Option<DateTime<Utc>>,
    pub queue_count: Option<i64>,
    pub queue_read_at: Option<DateTime<Utc>>,
    /// Most recent recorded output of this service, unrelated to Plex availability.
    pub output_observed_at: Option<DateTime<Utc>>,
}

fn observation(
    id: &str,
    latest: Option<&EngineStateRow>,
    now: DateTime<Utc>,
    max_age: Duration,
) -> ServiceObservation {
    let at = latest.and_then(|s| s.last_sync_at);
    let state = match latest {
        Some(row) if at.is_some() && !row.ok => PassState::Unavailable,
        Some(row)
            if row
                .last_ok_at
                .is_some_and(|t| (now - t).to_std().ok().is_some_and(|age| age <= max_age)) =>
        {
            PassState::Observed
        }
        Some(_) if at.is_some() => PassState::Stale,
        _ => PassState::Unknown,
    };
    ServiceObservation {
        service: id.into(),
        state,
        observed_at: at,
    }
}

/// Observed by the named process during the last owner storage check. Folder
/// visibility is not evidence of another process's access or a placement receipt.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RootObservation {
    pub observer: String,
    pub observed_at: DateTime<Utc>,
    pub stale: bool,
    pub path_reported: bool,
    pub visible: Option<bool>,
    pub available_bytes: Option<u64>,
}

struct Samples<'a> {
    preflight: Option<&'a crate::engines::storage::Preflight>,
    now: DateTime<Utc>,
}

impl Samples<'_> {
    fn root(
        &self,
        id: &str,
        mount: Option<&str>,
        purpose: crate::core::storage::StoragePurpose,
    ) -> Option<RootObservation> {
        let check = self.preflight?;
        let mut rows = check.folders.iter().filter(|row| {
            row.service == id
                && row.purpose == purpose
                && (id != crate::core::storage::WORKSPACE
                    || (mount.is_some()
                        && row.path.as_deref().map(folders::trimmed)
                            == mount.map(folders::trimmed)))
        });
        let row = rows.next()?;
        // Movies and shows can share one root and have disjoint destinations.
        // Collapse matching observations only. Conflicting reports are not proof.
        if rows.any(|other| {
            other.path_reported != row.path_reported
                || other.visible != row.visible
                || other.available_bytes != row.available_bytes
                || id != crate::core::storage::WORKSPACE
        }) {
            return None;
        }
        Some(RootObservation {
            observer: id.into(),
            observed_at: check.at,
            stale: !(0..=300).contains(&(self.now - check.at).num_seconds()),
            path_reported: row.path_reported,
            visible: row.visible,
            available_bytes: row.available_bytes,
        })
    }
}

/// A clear path means only that the recorded evidence has no conflict.
/// A real placement still requires the worker's check and a verified receipt.
fn destination_block(
    mount: bool,
    competing: bool,
    overlap: bool,
    root: Option<&RootObservation>,
    required: Option<u64>,
) -> Option<&'static str> {
    if !mount {
        return Some("mountChanged");
    }
    if competing {
        return Some("competingLibrary");
    }
    if overlap {
        return Some("downloadOverlap");
    }
    let Some(root) = root else {
        return Some("rootUnverified");
    };
    if root.stale {
        return Some("rootStale");
    }
    if root.visible != Some(true) {
        return Some("rootUnverified");
    }
    match (root.available_bytes, required) {
        (Some(0), _) => Some("noRoom"),
        (Some(free), Some(size)) if free < crate::import::name::new_title_bytes(size) => {
            Some("noRoom")
        }
        (None, Some(_)) => Some("spaceUnknown"),
        _ => None,
    }
}

fn destinations(
    required: Option<u64>,
    samples: &Samples<'_>,
    s: &impl Runtime,
    d: &defined::DefinedLibrary,
    inventory: &defined::Inventory,
) -> Vec<DestinationEvidence> {
    let storage = &s.config().native_storage;
    let mount = if d.definition.kind == "movie" {
        &storage.movies
    } else {
        &storage.shows
    };
    d.definition
        .destinations
        .iter()
        .enumerate()
        .map(|(index, dest)| {
            let path = folders::folder_path(&dest.root, &dest.relative);
            let competing_library = inventory
                .definitions
                .iter()
                .filter(|l| l.id != d.id && !l.archived)
                .flat_map(|l| &l.definition.destinations)
                .any(|other| {
                    folders::overlaps(&path, &folders::folder_path(&other.root, &other.relative))
                });
            let mount_matches =
                mount.as_deref().map(folders::trimmed) == Some(folders::trimmed(&dest.root));
            let overlaps_downloads = storage
                .downloads
                .as_deref()
                .is_some_and(|root| folders::overlaps(&path, root));
            let workspace_mount = samples.root(
                crate::core::storage::WORKSPACE,
                Some(&dest.root),
                crate::core::storage::StoragePurpose::Library,
            );
            let storage_block = destination_block(
                mount_matches,
                competing_library,
                overlaps_downloads,
                workspace_mount.as_ref(),
                required,
            );
            DestinationEvidence {
                position: index + 1,
                mount_matches,
                workspace_mount,
                overlaps_downloads,
                competing_library,
                storage_block,
            }
        })
        .collect()
}

fn clients(
    samples: &Samples<'_>,
    s: &impl Runtime,
    caller: &Caller,
    rows: &[EngineStateRow],
    now: DateTime<Utc>,
) -> Vec<ClientEvidence> {
    let sync = &s.config().sync;
    let age = sync.downloads.saturating_mul(2).saturating_add(sync.jitter);
    let selected =
        ["torrent", "usenet"].map(|p| grabs::client_for(s.engines(), p).ok().map(|c| c.id()));
    s.engines()
        .download_clients
        .iter()
        .map(|c| {
            let id = c.id();
            ClientEvidence {
                completed_root: samples.root(
                    id,
                    None,
                    crate::core::storage::StoragePurpose::Downloads,
                ),
                client: observation(id, rows.iter().find(|r| r.engine == id), now, age),
                protocol: c.protocol().as_str().into(),
                adds: c.adds(),
                selected: selected.contains(&Some(id)),
                caller_granted: caller.allows(Need::act(Area::Acquire, id, grabs::GRAB)),
                service_granted: s.engines().access.allows(id, grabs::GRAB),
            }
        })
        .collect()
}

async fn workers(
    s: &impl Runtime,
    rows: &[EngineStateRow],
    now: DateTime<Utc>,
) -> AppResult<Vec<ProcessingEvidence>> {
    let sync = &s.config().sync;
    let age = sync
        .processing
        .saturating_mul(2)
        .saturating_add(sync.jitter);
    let outputs = processing::last_outputs(s.pool()).await?;
    Ok(s.engines()
        .processors
        .iter()
        .map(|worker| {
            let id = worker.id();
            let latest = rows.iter().find(|r| r.engine == id);
            let queue = worker.queue();
            let nodes = latest.and_then(|row| row.counts.get("nodes")?.as_i64());
            let nodes_at =
                latest.and_then(|row| row.counts.get("nodes_observed_at")?.as_str()?.parse().ok());
            ProcessingEvidence {
                processor: observation(id, latest, now, age),
                nodes,
                nodes_at,
                queue_count: queue.as_ref().map(|q| q.total),
                queue_read_at: queue.map(|q| q.read_at),
                output_observed_at: outputs
                    .iter()
                    .find(|(service, _)| service == id)
                    .map(|(_, at)| *at),
            }
        })
        .collect())
}

fn listing_read(
    client: &str,
    configured: bool,
    rows: &[EngineStateRow],
    proof: Option<(DateTime<Utc>, bool, bool)>,
    now: DateTime<Utc>,
    age: Duration,
) -> ListingRead {
    let last = rows.iter().find(|r| r.engine == client);
    let pass = observation(client, last, now, age);
    let mut read = ListingRead {
        last_pass_at: pass.observed_at,
        observed_at: proof.map(|p| p.0),
        listed: None,
        ownership_settled: None,
        block: None,
    };
    read.block = match (configured, pass.state, proof) {
        (false, _, _) => Some("client_missing"),
        (_, PassState::Unavailable, _) => Some("client_unavailable"),
        (_, PassState::Stale, _) => Some("listing_stale"),
        (_, PassState::Observed, Some((at, listed, settled))) => {
            if (now - at).to_std().ok().is_none_or(|a| a > age) {
                Some("listing_stale")
            } else {
                read.listed = Some(listed);
                let settled = settled
                    && last.and_then(|r| r.counts.get("ownership_settled")?.as_bool())
                        == Some(true);
                read.ownership_settled = Some(settled);
                if !listed {
                    Some("download_unlisted")
                } else if !settled {
                    Some("ownership_unsettled")
                } else {
                    None
                }
            }
        }
        _ => Some("listing_unknown"),
    };
    read
}

pub(crate) async fn check(
    s: &impl Runtime,
    caller: &Caller,
    request: Request,
) -> AppResult<Checked> {
    check_with(s, caller, request, None).await
}

pub(crate) async fn check_with(
    s: &impl Runtime,
    caller: &Caller,
    request: Request,
    observed: Option<std::sync::Arc<crate::engines::storage::Preflight>>,
) -> AppResult<Checked> {
    caller.may(Need::read(Area::Library))?;
    caller.may(Need::read(Area::Settings))?;
    caller.may(Need::read(Area::Acquire))?;
    if request.processing {
        caller.may(Need::read(Area::Processing))?;
    }
    let owner = matches!(caller, Caller::Owner { .. });
    if request.import.is_some() && !owner {
        return Err(AppError::Forbidden(
            "Only the owner can inspect a delivery.".into(),
        ));
    }
    let data = defined::inventory(s.pool()).await?;
    let policy = s.policy().current();
    let ctx = Context {
        config: s.config(),
        engines: s.engines(),
        caller,
        policy: &policy.policy,
    };
    let d = data
        .definitions
        .iter()
        .find(|d| d.id == request.id)
        .ok_or_else(|| AppError::not_found("This library does not exist."))?;
    let report = ctx.report(&data, Some(&request.id), Some(request.revision));
    let library = report
        .records
        .into_iter()
        .next()
        .ok_or_else(|| AppError::not_found("This library does not exist."))?;
    if library.identity != LibraryIdentity::Active {
        return Ok(Checked::Changed);
    }
    let now = report.evaluated_at;
    let rows = engines::list(s.pool()).await?;
    let saved = observed
        .or_else(|| s.engines().preflight.snapshot())
        .filter(|_| owner);
    let samples = Samples {
        preflight: saved.as_deref(),
        now,
    };
    let native = if library.mode == Some(Mode::Native)
        && library.link != SectionLink::Ambiguous
        && matches!(d.definition.kind.as_str(), "movie" | "show")
    {
        let category = &d.definition.download_category;
        Some(NativeRouteEvidence {
            sources: inbox::source_routes(s.pool(), s.config(), d.definition.kind == "movie")
                .await?,
            clients: clients(&samples, s, caller, &rows, now),
            workspace_downloads: samples.root(
                crate::core::storage::WORKSPACE,
                s.config().native_storage.downloads.as_deref(),
                crate::core::storage::StoragePurpose::Downloads,
            ),
            category: category.clone().filter(|_| owner),
            category_set: category.is_some(),
            download_root_configured: s.config().native_storage.downloads.is_some(),
            worker_configured: s.engines().placement_socket.is_some(),
            placement_granted: !data.held
                && s.config().sync.enabled
                && s.engines().access.allows(PLACEMENT, PLACE)
                && caller.allows(Need::act(Area::Acquire, PLACEMENT, PLACE)),
            destinations: destinations(request.required_bytes, &samples, s, d, &data),
        })
    } else {
        None
    };
    let delivery = if let Some(id) = request.import {
        let row = imports::one(s.pool(), id)
            .await?
            .filter(|row| row.library_id == request.id)
            .ok_or_else(|| AppError::not_found("No such delivery in this library."))?;
        if row.library_revision != d.revision {
            return Ok(Checked::Changed);
        }
        let proof = || s.engines().listings.observed(&row.client, &row.download_id);
        let before = proof();
        let sync = &s.config().sync;
        let seen = listing_read(
            &row.client,
            s.engines().download_client(&row.client).is_some(),
            &rows,
            before,
            now,
            sync.downloads.saturating_mul(2).saturating_add(sync.jitter),
        );
        let Some(result) = evidence::inspect(
            s.pool(),
            s.config().native_storage.downloads.as_deref(),
            &row,
            seen,
        )
        .await?
        else {
            return Ok(Checked::Changed);
        };
        if before != proof() {
            return Ok(Checked::Changed);
        }
        Some(result)
    } else {
        None
    };
    let processing = if request.processing {
        Some(workers(s, &rows, now).await?)
    } else {
        None
    };
    let mut conn = s.pool().acquire().await?;
    if defined::read(&mut conn, &request.id)
        .await?
        .is_none_or(|latest| latest.archived || latest.revision != d.revision)
        || s.policy().current().hash != policy.hash
    {
        return Ok(Checked::Changed);
    }
    Ok(Checked::Report(Box::new(RouteEvidence {
        evaluated_at: now,
        library,
        native,
        delivery,
        processing,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::storage::{StorageObservation, StoragePurpose, WORKSPACE};
    use crate::engines::storage::LastPreflight;
    #[test]
    fn a_passing_client_is_not_evidence_for_an_omitted_download_or_unsettled_ownership() {
        let now = Utc::now();
        let rows = [EngineStateRow {
            engine: "q".into(),
            kind: "qbittorrent".into(),
            library_id: None,
            version: None,
            ok: true,
            last_sync_at: Some(now),
            last_ok_at: Some(now),
            last_error: None,
            latency_ms: None,
            latency_history: vec![],
            counts: serde_json::json!({"torrents":1,"ownership_settled":false}),
            failures: 0,
        }];
        let read = |proof| listing_read("q", true, &rows, proof, now, Duration::from_secs(60));
        assert!(read(None).listed.is_none());
        assert_eq!(
            read(Some((now, false, false))).block,
            Some("download_unlisted")
        );
        assert_eq!(
            read(Some((now, true, false))).block,
            Some("ownership_unsettled")
        );
        assert_eq!(read(Some((now, true, true))).ownership_settled, Some(false));
    }
    #[test]
    fn storage_evidence_is_scoped_by_mount_and_time_and_never_proves_a_write() {
        let readings = LastPreflight::default();
        let row = StorageObservation {
            library: "Movies".into(),
            purpose: StoragePurpose::Library,
            observer: WORKSPACE.into(),
            path: Some("/library".into()),
            visible: Some(true),
            writable: None,
            available_bytes: Some((1 << 30) + 10),
            detail: "private".into(),
            download_evidence: None,
        };
        let now = Utc::now();
        readings.record(now, &[row.clone(), row], &[]);
        readings.record(now - chrono::Duration::minutes(1), &[], &[]);
        let saved = readings.snapshot();
        let mut samples = Samples {
            preflight: saved.as_deref(),
            now,
        };
        let purpose = StoragePurpose::Library;
        assert!(samples.root(WORKSPACE, Some("/moved"), purpose).is_none());
        assert!(samples.root("other", Some("/library"), purpose).is_none());
        let mut seen = samples.root(WORKSPACE, Some("/library"), purpose).unwrap();
        assert_eq!(crate::import::name::new_title_bytes(10), (1 << 30) + 10);
        assert_eq!(
            destination_block(true, false, false, Some(&seen), Some(11)),
            Some("noRoom")
        );
        assert_eq!(
            destination_block(true, false, false, Some(&seen), Some(10)),
            None
        );
        assert_eq!(
            destination_block(true, false, false, Some(&seen), Some(9)),
            None
        );
        seen.available_bytes = Some(3 << 29);
        assert_eq!(
            destination_block(true, false, false, Some(&seen), Some(1 << 30)),
            Some("noRoom")
        );
        seen.available_bytes = None;
        assert_eq!(
            destination_block(true, false, false, Some(&seen), Some(1)),
            Some("spaceUnknown")
        );
        assert_eq!(
            destination_block(true, true, false, Some(&seen), None),
            Some("competingLibrary")
        );
        assert_eq!(
            destination_block(true, false, true, Some(&seen), None),
            Some("downloadOverlap")
        );
        assert_eq!(
            destination_block(false, false, false, Some(&seen), None),
            Some("mountChanged")
        );
        samples.now = now + chrono::Duration::minutes(6);
        let old = samples.root(WORKSPACE, Some("/library"), purpose).unwrap();
        assert_eq!(
            destination_block(true, false, false, Some(&old), Some(1)),
            Some("rootStale")
        );
        let bytes = serde_json::to_string(&old).unwrap();
        assert!(!bytes.contains("/library") && !bytes.contains("private"));
    }
}
