//! A request target is an installation library, not the first library of a media kind.
//! Read the same recorded evidence as the owner's library route rehearsal. No probing,
//! reservation, grant or submission takes place during explanation.

use super::{
    Runtime,
    routes::{self, Checked, PassState, RootObservation, RouteEvidence},
};
use crate::{
    acquire::readiness::{ReadinessState, SectionLink},
    catalog::{
        configuration::Mode,
        defined::{self, DefinedLibrary},
    },
    core::{auth::Caller, error::AppResult},
    requests::policy::RequestQuality,
};
use serde::Serialize;
use utoipa::ToSchema;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum TargetBlock {
    LibraryChanged,
    LibraryUnavailable,
    ProfileMissing,
    MixedResolutions,
    PlexSection,
    Monitoring,
    Search,
    Indexer,
    DownloadClient,
    DownloadsFolder,
    Placement,
    Destination,
}

impl TargetBlock {
    fn help(self) -> &'static str {
        match self {
            Self::LibraryChanged => "Refresh the library and check the new settings.",
            Self::LibraryUnavailable => {
                "Choose an active movie or series library managed by Singularr."
            }
            Self::ProfileMissing => "Choose a quality profile with recognized video qualities.",
            Self::MixedResolutions => "Use separate profiles for 4K and standard requests.",
            Self::PlexSection => "Sync Plex and link this library to one matching section.",
            Self::Monitoring => "Check the permissions for monitoring this library.",
            Self::Search => "Review search availability and the library profile.",
            Self::Indexer => "Enable an indexer that can search for this media type.",
            Self::DownloadClient => {
                "Check the selected external client, its latest sync, category and submission permission for the indexer's protocol."
            }
            Self::DownloadsFolder => {
                "Run the storage check. Confirm the downloader reports a folder and Singularr can see its downloads mount."
            }
            Self::Placement => "Check the placement worker, its permission and any restore hold.",
            Self::Destination => {
                "Verify a mounted destination with free space that does not overlap downloads or another library."
            }
        }
    }
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TargetProblem {
    pub code: TargetBlock,
    pub next: &'static str,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RequestTarget {
    pub library: String,
    pub revision: i64,
    pub name: String,
    pub kind: String,
    pub profile: Option<String>,
    pub profile_hash: String,
    pub quality: Option<RequestQuality>,
    /// All recorded prerequisites passed. The worker repeats the checks before acting.
    pub ready: bool,
    pub problems: Vec<TargetProblem>,
}

// A label such as "HD" is not evidence. Inspect every allowed quality in every tier.
// The existing hd option is the non-4K path, including allowed SD fallback qualities.
fn resolution(ladder: &[Vec<String>]) -> Result<RequestQuality, TargetBlock> {
    use crate::requests::targets::{self, LadderIssue};
    targets::resolution(ladder).map_err(|e| match e {
        LadderIssue::ProfileMissing => TargetBlock::ProfileMissing,
        LadderIssue::MixedResolutions => TargetBlock::MixedResolutions,
    })
}

fn visible(root: Option<&RootObservation>) -> bool {
    root.is_some_and(|r| !r.stale && r.visible == Some(true) && r.available_bytes != Some(0))
}

fn check_route(evidence: &RouteEvidence, problems: &mut Vec<TargetBlock>) {
    use TargetBlock::*;
    let library = &evidence.library;
    if !matches!(library.link, SectionLink::Matched | SectionLink::Unbound) {
        problems.push(PlexSection);
    }
    if library.monitoring.state != ReadinessState::Ready {
        problems.push(Monitoring);
    }
    if library.search.state != ReadinessState::Ready {
        problems.push(Search);
    }
    let Some(route) = &evidence.native else {
        if problems.is_empty() {
            problems.push(LibraryUnavailable);
        }
        return;
    };
    let can_search = |protocol: &str| {
        route.sources.iter().any(|s| {
            matches!(
                (s.protocol.as_str(), protocol),
                ("torznab", "torrent") | ("newznab", "usenet")
            ) && s.enabled
                && s.accepts_kind
                && s.configured_for_search
        })
    };
    if !can_search("usenet") && !can_search("torrent") {
        problems.push(Indexer);
    } else {
        let mut candidates = route
            .clients
            .iter()
            .filter(|c| {
                let submission = match c.protocol.as_str() {
                    "torrent" => &library.submission.torrent,
                    "usenet" => &library.submission.usenet,
                    _ => return false,
                };
                c.selected
                    && c.adds
                    && c.service_granted
                    && c.caller_granted
                    && submission.state == ReadinessState::Ready
                    && can_search(&c.protocol)
                    && matches!(c.client.state, PassState::Observed)
            })
            .peekable();
        if candidates.peek().is_none() {
            problems.push(DownloadClient);
        } else if !candidates.any(|c| {
            c.completed_root.as_ref().is_some_and(|root| {
                !root.stale
                    && root.path_reported
                    && root.visible != Some(false)
                    && root.available_bytes != Some(0)
            })
        }) {
            problems.push(DownloadsFolder);
        }
    }
    if (!route.download_root_configured || !visible(route.workspace_downloads.as_ref()))
        && !problems.contains(&DownloadsFolder)
    {
        problems.push(DownloadsFolder);
    }
    if !route.worker_configured || !route.placement_granted {
        problems.push(Placement);
    }
    if route.destinations.is_empty()
        || route.destinations.iter().any(|d| {
            d.storage_block.is_some()
                || !d.mount_matches
                || d.competing_library
                || d.overlaps_downloads
                || !visible(d.workspace_mount.as_ref())
        })
    {
        problems.push(Destination);
    }
}

// Manual setup uses the owner storage check. A verified route must continue to
// work after that page closes and its five minute observations expire. Refresh
// only local roots and selected download clients already granted submission.
// Keep worker reads separate from the owner's broader storage report.
async fn storage(s: &impl Runtime) -> Option<std::sync::Arc<crate::engines::storage::Preflight>> {
    use crate::acquire::grabs;
    let engines = s.engines();
    let at = chrono::Utc::now();
    if let Some(saved) = [
        engines.preflight.snapshot(),
        engines.request_preflight.snapshot(),
    ]
    .into_iter()
    .flatten()
    .max_by_key(|p| p.at)
        && (0..=240).contains(&(at - saved.at).num_seconds())
    {
        return Some(saved);
    }
    if !s.config().sync.enabled {
        return None;
    }
    let observe = async {
        let mut rows = Vec::new();
        for protocol in ["torrent", "usenet"] {
            if let Ok(c) = grabs::client_for(engines, protocol)
                && c.adds()
                && engines.access.allows(c.id(), grabs::GRAB)
            {
                rows.extend(crate::engines::storage::client(c.as_ref(), None).await);
            }
        }
        rows
    };
    let (roots, clients) = tokio::join!(
        crate::core::storage::local_observations(s.config(), true, &[]),
        observe
    );
    engines.request_preflight.record(at, &roots, &clients);
    engines.request_preflight.snapshot()
}

pub(crate) async fn inspect(
    s: &impl Runtime,
    caller: &Caller,
    library: &DefinedLibrary,
    bound: bool,
) -> AppResult<RequestTarget> {
    let policy = s.policy().current();
    let definition = &library.definition;
    let choices = &definition.choices;
    let mut blocks = Vec::new();
    let quality = match choices
        .profile
        .as_deref()
        .and_then(|id| policy.policy.lane(id))
        .ok_or(TargetBlock::ProfileMissing)
        .and_then(|lane| resolution(&lane.ladder))
    {
        Ok(quality) => Some(quality),
        Err(reason) => {
            blocks.push(reason);
            None
        }
    };
    if library.archived
        || choices.mode != Mode::Native
        || !matches!(definition.kind.as_str(), "movie" | "show")
    {
        blocks.push(TargetBlock::LibraryUnavailable);
    } else {
        let request = routes::Request {
            id: library.id.clone(),
            revision: library.revision,
            import: None,
            processing: false,
            required_bytes: None,
        };
        let readings = if bound { storage(s).await } else { None };
        match routes::check_with(s, caller, request, readings).await? {
            Checked::Report(report) if s.policy().current().hash == policy.hash => {
                check_route(&report, &mut blocks)
            }
            _ => blocks.push(TargetBlock::LibraryChanged),
        }
    }
    Ok(RequestTarget {
        library: library.id.clone(),
        revision: library.revision,
        name: choices
            .display_name
            .clone()
            .unwrap_or_else(|| library.id.clone()),
        kind: definition.kind.clone(),
        profile: choices.profile.clone(),
        profile_hash: policy.hash.clone(),
        quality,
        ready: blocks.is_empty(),
        problems: blocks
            .into_iter()
            .map(|code| TargetProblem {
                code,
                next: code.help(),
            })
            .collect(),
    })
}

pub(crate) async fn list(s: &impl Runtime, caller: &Caller) -> AppResult<Vec<RequestTarget>> {
    let data = defined::inventory(s.pool()).await?;
    let mut rows = Vec::new();
    for library in data.definitions.iter().filter(|d| {
        !d.archived
            && matches!(d.definition.kind.as_str(), "movie" | "show")
            && d.definition.choices.mode == Mode::Native
    }) {
        rows.push(inspect(s, caller, library, false).await?);
    }
    rows.sort_by(|a, b| (&a.kind, &a.name, &a.library).cmp(&(&b.kind, &b.name, &b.library)));
    Ok(rows)
}

/// Return a checked choice for an owner selection or the immutable receipt. The
/// caller holds the same policy snapshot through commit. A stale pin is a refusal.
pub(crate) async fn approval(
    s: &impl Runtime,
    caller: &Caller,
    intent: &crate::requests::model::RequestIntent,
    selection: Option<(String, i64)>,
) -> AppResult<Result<Option<crate::requests::native::LibraryChoice>, &'static str>> {
    use crate::requests::{native::LibraryChoice, targets};
    let refresh = "Check the request destination again. Its library or profile has changed.";
    let pin = targets::pin(s.pool(), intent.id).await?;
    let household = intent
        .outcome
        .as_ref()
        .is_some_and(|o| o.get("policy_revision").is_some());
    let bound = pin.is_some() || household;
    let (id, revision) = if let Some(pin) = pin {
        if !pin.current
            || pin.profile_hash != s.policy().current().hash
            || selection
                .as_ref()
                .is_some_and(|(id, revision)| id != &pin.id || *revision != pin.revision)
        {
            return Ok(Err(refresh));
        }
        (pin.id, pin.revision)
    } else if intent.is_4k {
        return Ok(Err(refresh));
    } else if let Some(selected) = selection {
        selected
    } else {
        // An older workspace with one HD library can keep its existing route.
        // A 4K or mixed profile is never an implicit destination for an HD request.
        let data = defined::inventory(s.pool()).await?;
        let mut possible = data.definitions.iter().filter(|d| {
            !d.archived
                && d.definition.kind == intent.kind
                && d.definition.choices.mode == Mode::Native
        });
        let Some(single) = possible.next() else {
            return Ok(Err("Choose an active Singularr library before approving."));
        };
        if possible.next().is_some() {
            return Ok(Err("Select one checked library for this request."));
        }
        let policy = s.policy().current();
        let quality = single
            .definition
            .choices
            .profile
            .as_deref()
            .and_then(|id| policy.policy.lane(id))
            .and_then(|lane| resolution(&lane.ladder).ok());
        if quality != Some(RequestQuality::Hd) {
            return Ok(Err("Select a library with an HD quality profile."));
        }
        if !household {
            return Ok(Ok(Some(LibraryChoice {
                id: single.id.clone(),
                revision: single.revision,
                hash: policy.hash.clone(),
                checked: false,
            })));
        }
        (single.id.clone(), single.revision)
    };
    let quality = if intent.is_4k {
        RequestQuality::FourK
    } else {
        RequestQuality::Hd
    };
    let data = defined::inventory(s.pool()).await?;
    let Some(library) = data
        .definitions
        .iter()
        .find(|d| d.id == id && d.revision == revision && d.definition.kind == intent.kind)
    else {
        return Ok(Err(refresh));
    };
    let target = inspect(s, caller, library, bound).await?;
    if target.quality != Some(quality) {
        return Ok(Err(refresh));
    }
    if let Some(problem) = target.problems.first() {
        return Ok(Err(problem.next));
    }
    Ok(Ok(Some(LibraryChoice {
        id,
        revision,
        hash: target.profile_hash,
        checked: true,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn request_quality_uses_the_entire_ladder() {
        let ladder = |names: &[&str]| resolution(&[names.iter().map(|q| q.to_string()).collect()]);
        assert_eq!(
            ladder(&["Remux-2160p", "WEBDL-2160p"]),
            Ok(RequestQuality::FourK)
        );
        assert_eq!(
            ladder(&["WEBDL-1080p", "HDTV-720p", "DVD"]),
            Ok(RequestQuality::Hd)
        );
        assert_eq!(
            ladder(&["WEBDL-1080p", "Remux-2160p"]),
            Err(TargetBlock::MixedResolutions)
        );
        assert_eq!(ladder(&[]), Err(TargetBlock::ProfileMissing));
        assert_eq!(ladder(&["HD"]), Err(TargetBlock::ProfileMissing));
    }
}
