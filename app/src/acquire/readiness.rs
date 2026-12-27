//! Project library configuration and observations for one caller. No connector calls,
//! file probes or admission decisions. Every command checks its own scope again.
use super::{eligibility, grabs};
use crate::{
    catalog::{
        configuration::{Binding, Mode, Section},
        defined::{self, DefinedLibrary, Inventory, Observation},
        folders,
        model::TitleKind,
    },
    core::{
        auth::Caller,
        config::Config,
        model::{Area, Need},
    },
    engines::service::EngineSet,
};
use chrono::{DateTime, Utc};
use serde::Serialize;
use singularr_core::policy::Policy;
use std::collections::{BTreeMap, BTreeSet};
use utoipa::ToSchema;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum ReadinessState {
    Ready,
    Blocked,
    Restricted,
    Unknown,
    Stale,
    Disabled,
    Delegated,
}

use ReadinessState::*;

/// Ready means that this step's library-level prerequisites are met. No step
/// proves availability of a particular release, device, file or title.
#[derive(Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReadinessStep {
    pub state: ReadinessState,
    pub reason: &'static str,
    pub evidence: &'static str,
    /// Time of the underlying observation. Absent for configuration and grants.
    pub observed_at: Option<DateTime<Utc>>,
    pub next: &'static str,
}

fn step(
    state: ReadinessState,
    reason: &'static str,
    evidence: &'static str,
    next: &'static str,
) -> ReadinessStep {
    ReadinessStep {
        state,
        reason,
        evidence,
        observed_at: None,
        next,
    }
}

fn restricted() -> ReadinessStep {
    step(
        Restricted,
        "permissionRequired",
        "caller",
        "Ask the owner to review access.",
    )
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum LibraryIdentity {
    Active,
    Archived,
    SectionOnly,
    Missing,
    Changed,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum SectionLink {
    Unbound,
    Unverified,
    Matched,
    Ambiguous,
    Missing,
}

#[derive(Serialize, ToSchema)]
pub struct SubmissionRoutes {
    pub torrent: ReadinessStep,
    pub usenet: ReadinessStep,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LibraryReadiness {
    /// A discovered section does not have a definition ID or revision.
    pub definition_id: Option<String>,
    pub revision: Option<i64>,
    pub identity: LibraryIdentity,
    pub kind: Option<String>,
    pub mode: Option<Mode>,
    pub link: SectionLink,
    /// The observed row. Definitions receive this ID only for a unique match.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_library: Option<String>,
    /// Server identity and section are visible only with settings access.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observed: Option<Binding>,
    /// The selected manager of a Connected library. Never inferred from its name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub manager: Option<String>,
    pub monitoring: ReadinessStep,
    pub search: ReadinessStep,
    pub submission: SubmissionRoutes,
    pub import: ReadinessStep,
    pub discovery: ReadinessStep,
    pub playback: ReadinessStep,
    pub processing: ReadinessStep,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LibraryReadinessReport {
    /// Evaluation time, never substituted for an observation time.
    pub evaluated_at: DateTime<Utc>,
    pub records: Vec<LibraryReadiness>,
}

pub(crate) struct Context<'a> {
    pub config: &'a Config,
    pub engines: &'a EngineSet,
    pub caller: &'a Caller,
    pub policy: &'a Policy,
}

type LinkKey<'a> = (&'a str, &'a str, &'a str, &'a str);

fn key(b: &Binding) -> LinkKey<'_> {
    (&b.source, &b.machine, &b.section, &b.kind)
}

fn section_key(s: &Section) -> LinkKey<'_> {
    (&s.source, &s.machine, &s.section, &s.kind)
}

struct Input<'a> {
    definition: Option<&'a DefinedLibrary>,
    section: Option<&'a defined::ObservedSection>,
    link: SectionLink,
    identity: LibraryIdentity,
    lookup: Option<&'a str>,
}

impl Context<'_> {
    /// Each collection is read once. A collision leaves both observations
    /// separate and prevents either from being selected by iteration order.
    pub(crate) fn report(
        &self,
        data: &Inventory,
        lookup: Option<&str>,
        revision: Option<i64>,
    ) -> LibraryReadinessReport {
        let now = Utc::now();
        let mut sections = BTreeMap::<LinkKey<'_>, Vec<&defined::ObservedSection>>::new();
        let mut used = BTreeSet::new();
        for row in &data.sections {
            let s = &row.section;
            sections.entry(section_key(s)).or_default().push(row);
        }
        let observations: BTreeMap<_, _> = data
            .observations
            .iter()
            .map(|o| (o.integration.as_str(), o))
            .collect();
        let mut records = Vec::new();
        let mut push = |input: Input<'_>| {
            let pass = input
                .section
                .and_then(|s| observations.get(s.section.source.as_str()).copied());
            records.push(self.project(input, pass, data.held, now));
        };
        let mut found = false;
        for d in &data.definitions {
            if lookup.is_some_and(|id| id != d.id) {
                continue;
            }
            found = true;
            let identity = if d.archived {
                LibraryIdentity::Archived
            } else if revision.is_some_and(|r| r != d.revision) {
                LibraryIdentity::Changed
            } else {
                LibraryIdentity::Active
            };
            let (link, section) = match &d.definition.plex_source {
                None => (SectionLink::Unbound, None),
                Some(b) if b.kind != defined::section_kind(&d.definition.kind) => {
                    (SectionLink::Missing, None)
                }
                Some(b) => match sections.get(&key(b)).map(Vec::as_slice) {
                    None | Some([]) => (SectionLink::Missing, None),
                    Some([row]) if !row.linkable => (SectionLink::Missing, None),
                    Some([row]) => {
                        let s = &row.section;
                        if !d.archived {
                            used.insert(s.library.as_str());
                        }
                        (SectionLink::Matched, Some(*row))
                    }
                    Some(_) => (SectionLink::Ambiguous, None),
                },
            };
            push(Input {
                definition: Some(d),
                section,
                link,
                identity,
                lookup,
            });
        }
        if lookup.is_some() && !found {
            push(Input {
                definition: None,
                section: None,
                link: SectionLink::Unbound,
                identity: LibraryIdentity::Missing,
                lookup,
            });
        } else if lookup.is_none() {
            for row in &data.sections {
                let s = &row.section;
                if used.contains(s.library.as_str()) {
                    continue;
                }
                let duplicate = sections[&section_key(s)].len() > 1;
                let link = if s.machine.is_empty() || s.source.is_empty() || s.section.is_empty() {
                    SectionLink::Unverified
                } else if duplicate {
                    SectionLink::Ambiguous
                } else {
                    SectionLink::Matched
                };
                push(Input {
                    definition: None,
                    section: Some(row),
                    link,
                    identity: LibraryIdentity::SectionOnly,
                    lookup: None,
                });
            }
        }
        LibraryReadinessReport {
            evaluated_at: now,
            records,
        }
    }

    fn project(
        &self,
        input: Input<'_>,
        pass: Option<&Observation>,
        held: bool,
        now: DateTime<Utc>,
    ) -> LibraryReadiness {
        let Input {
            definition,
            section,
            link,
            identity,
            lookup,
        } = input;
        let observation = section;
        let section = observation.map(|row| &row.section);
        let settings = self.caller.allows(Need::read(Area::Settings));
        let controls = self
            .caller
            .allows(Need::change(Area::Library, "configuration"));
        let setup = if controls {
            "Review library settings."
        } else {
            "Ask the owner to review the library."
        };
        let mode = definition
            .map(|d| d.definition.choices.mode)
            .or_else(|| section.map(|s| s.mode));
        let kind = definition
            .map(|d| d.definition.kind.as_str())
            .or_else(|| section.map(|s| s.kind.as_str()));
        let manager = if let Some(d) = definition {
            d.definition.choices.manager.as_deref()
        } else {
            section.and_then(|s| s.manager.as_deref())
        };
        let manager = manager.filter(|_| mode == Some(Mode::Connected));
        let base = match identity {
            LibraryIdentity::Archived => Some(step(
                Disabled,
                "libraryArchived",
                "definition",
                "Choose an active library.",
            )),
            LibraryIdentity::Changed => Some(step(
                Stale,
                "revisionChanged",
                "definition",
                "Reopen the library.",
            )),
            LibraryIdentity::Missing => {
                Some(step(Blocked, "definitionMissing", "definition", setup))
            }
            _ if link == SectionLink::Ambiguous => {
                Some(step(Blocked, "ambiguousSection", "section", setup))
            }
            _ => match mode {
                Some(Mode::Connected) => Some(
                    match manager
                        .and_then(|m| self.engines.arr(m))
                        .filter(|arr| Some(arr.engine().kind.as_str()) == kind)
                    {
                        Some(_) => step(
                            Delegated,
                            "managedExternally",
                            "manager",
                            "Review the selected manager.",
                        ),
                        None => step(Blocked, "managerMissing", "manager", setup),
                    },
                ),
                Some(Mode::Catalog) => Some(step(
                    Disabled,
                    "catalogOnly",
                    "configuration",
                    "Browse the catalog.",
                )),
                Some(Mode::Discovery) => {
                    Some(step(Disabled, "discoveryOnly", "configuration", setup))
                }
                _ if definition.is_none() => {
                    Some(step(Blocked, "definitionRequired", "configuration", setup))
                }
                _ if !matches!(kind, Some("movie" | "show")) => {
                    Some(step(Disabled, "unsupportedKind", "definition", setup))
                }
                _ => None,
            },
        };
        let mut monitoring = base.clone().unwrap_or_else(|| {
            if self
                .caller
                .allows(Need::change(Area::Acquire, "monitoring"))
            {
                step(
                    Ready,
                    "monitoringAllowed",
                    "definition",
                    "Choose titles to monitor.",
                )
            } else {
                restricted()
            }
        });
        let mut search = base.clone().unwrap_or_else(|| {
            if !self.caller.allows(Need::read(Area::Acquire)) {
                return restricted();
            }
            if !self.config.sync.enabled {
                return step(Disabled, "syncDisabled", "configuration", setup);
            }
            let kind = if kind == Some("movie") {
                TitleKind::Movie
            } else {
                TitleKind::Show
            };
            if definition.is_none_or(|d| {
                eligibility::profile(d, Some(d.revision), kind, self.policy).is_err()
            }) {
                return step(Blocked, "profileUnavailable", "policy", setup);
            }
            step(
                Ready,
                "searchEligible",
                "policy",
                "Review releases for a title.",
            )
        });
        let route = |protocol| {
            if let Some(b) = &base {
                return b.clone();
            }
            if search.state != Ready {
                return search.clone();
            }
            if held {
                return step(
                    Blocked,
                    "restoreHold",
                    "workspace",
                    "Ask the owner to review the restore.",
                );
            }
            self.submission(
                protocol,
                definition.and_then(|d| d.definition.download_category.as_deref()),
                setup,
            )
        };
        let mut submission = SubmissionRoutes {
            torrent: route("torrent"),
            usenet: route("usenet"),
        };
        let mut import = match (base, definition) {
            (Some(b), _) => b,
            (_, Some(d)) => self.import(d, link, held, setup),
            _ => step(Blocked, "definitionMissing", "definition", setup),
        };
        if !self.caller.allows(Need::read(Area::Acquire)) && mode == Some(Mode::Connected) {
            monitoring = restricted();
            search = restricted();
            submission = SubmissionRoutes {
                torrent: restricted(),
                usenet: restricted(),
            };
            import = restricted();
        }
        let discovery = self.discovery(link, observation, pass, now, setup);
        let playback = if !self.caller.allows(Need::read(Area::Stats)) {
            restricted()
        } else {
            step(
                Unknown,
                "playbackUnverified",
                "playback",
                "Check playback for a specific title.",
            )
        };
        let processing = if !self.caller.allows(Need::read(Area::Processing)) {
            restricted()
        } else if self.engines.processors.is_empty() {
            step(
                Disabled,
                "processingOptional",
                "configuration",
                "No action needed.",
            )
        } else {
            step(
                Unknown,
                "processingUnverified",
                "configuration",
                "Review processing workers and output.",
            )
        };
        LibraryReadiness {
            definition_id: definition
                .map(|d| d.id.clone())
                .or_else(|| lookup.map(str::to_owned)),
            revision: definition.map(|d| d.revision),
            identity,
            kind: kind.map(str::to_owned),
            mode,
            link,
            source_library: section.filter(|_| settings).map(|s| s.library.clone()),
            observed: if settings && link == SectionLink::Matched {
                section.map(Section::binding)
            } else {
                None
            },
            manager: manager.filter(|_| settings).map(str::to_owned),
            monitoring,
            search,
            submission,
            import,
            discovery,
            playback,
            processing,
        }
    }

    fn submission(
        &self,
        protocol: &str,
        category: Option<&str>,
        setup: &'static str,
    ) -> ReadinessStep {
        let selected = match grabs::client_for(self.engines, protocol) {
            Ok(client) => client,
            Err(None) => return step(Blocked, "clientMissing", "client", setup),
            Err(Some(_)) => return step(Blocked, "queueOnly", "client", setup),
        };
        let id = selected.id();
        if !self
            .caller
            .allows(Need::act(Area::Acquire, id, grabs::GRAB))
        {
            return restricted();
        }
        if !self.engines.access.allows(id, grabs::GRAB) {
            return step(Blocked, "clientReadOnly", "client", setup);
        }
        if protocol == "usenet" && category.is_none() {
            return step(Blocked, "categoryRequired", "definition", setup);
        }
        step(
            Ready,
            "submissionAllowed",
            "client",
            "Review the selected release.",
        )
    }

    fn import(
        &self,
        d: &DefinedLibrary,
        link: SectionLink,
        held: bool,
        setup: &'static str,
    ) -> ReadinessStep {
        use crate::engines::access::{PLACE, PLACEMENT};
        if !self
            .caller
            .allows(Need::act(Area::Acquire, PLACEMENT, PLACE))
        {
            return restricted();
        }
        if held {
            return step(
                Blocked,
                "restoreHold",
                "workspace",
                "Ask the owner to review the restore.",
            );
        }
        if !self.config.sync.enabled {
            return step(Disabled, "syncDisabled", "configuration", setup);
        }
        if d.definition.destinations.is_empty() {
            return step(Blocked, "destinationRequired", "definition", setup);
        }
        match link {
            SectionLink::Unbound | SectionLink::Unverified => {
                return step(Blocked, "sectionRequired", "definition", setup);
            }
            SectionLink::Missing => return step(Stale, "sectionMissing", "section", setup),
            SectionLink::Ambiguous => return step(Blocked, "ambiguousSection", "section", setup),
            SectionLink::Matched => {}
        }
        let roots = &self.config.native_storage;
        let mount = if d.definition.kind == "movie" {
            &roots.movies
        } else {
            &roots.shows
        };
        if d.definition.destinations.iter().any(|dest| {
            mount.as_deref().map(folders::trimmed) != Some(folders::trimmed(&dest.root))
        }) {
            return step(Stale, "mountChanged", "configuration", setup);
        }
        if roots.downloads.is_none() {
            return step(Blocked, "downloadRootMissing", "configuration", setup);
        }
        if self.engines.placement_socket.is_none() {
            return step(Blocked, "workerMissing", "configuration", setup);
        }
        if !self.engines.access.allows(PLACEMENT, PLACE) {
            return step(Blocked, "placementReadOnly", "configuration", setup);
        }
        step(
            Unknown,
            "placementUnverified",
            "configuration",
            "Check the download and destination with the placement worker.",
        )
    }

    fn discovery(
        &self,
        link: SectionLink,
        section: Option<&defined::ObservedSection>,
        pass: Option<&Observation>,
        now: DateTime<Utc>,
        setup: &'static str,
    ) -> ReadinessStep {
        match link {
            SectionLink::Ambiguous => return step(Blocked, "ambiguousSection", "section", setup),
            SectionLink::Missing => return step(Stale, "sectionMissing", "section", setup),
            SectionLink::Unverified => return step(Unknown, "sectionUnverified", "section", setup),
            SectionLink::Unbound => return step(Unknown, "noSection", "definition", setup),
            SectionLink::Matched => {}
        }
        let mut result =
            if section.is_none_or(|s| self.engines.media_server_of(&s.section.source).is_none()) {
                step(Stale, "serverUnavailable", "section", setup)
            } else if !self.config.sync.enabled {
                step(Disabled, "syncDisabled", "configuration", setup)
            } else if section.is_some_and(|row| !row.latest) {
                step(
                    Stale,
                    "sectionNotListed",
                    "section",
                    "Review the latest server listing.",
                )
            } else if let Some(o) = pass {
                let freshness = self
                    .config
                    .sync
                    .server
                    .saturating_mul(2)
                    .saturating_add(self.config.sync.jitter);
                if !o.ok {
                    step(
                        Stale,
                        "serverReadFailed",
                        "serverPass",
                        "Check the last media server sync.",
                    )
                } else if section.is_none_or(|row| {
                    (now - row.observed_at)
                        .to_std()
                        .ok()
                        .is_none_or(|age| age > freshness)
                }) || o
                    .last_ok_at
                    .is_none_or(|t| (now - t).to_std().ok().is_none_or(|age| age > freshness))
                {
                    step(
                        Stale,
                        "serverReadExpired",
                        "serverPass",
                        "Wait for a fresh media server sync.",
                    )
                } else {
                    step(
                        Ready,
                        "sectionObserved",
                        "section",
                        "Check the title in the media server.",
                    )
                }
            } else {
                step(
                    Unknown,
                    "serverReadUnknown",
                    "section",
                    "Wait for the next server sync.",
                )
            };
        result.observed_at = if result.evidence == "serverPass" {
            pass.map(|o| o.last_run_at)
        } else {
            section.map(|row| row.observed_at)
        };
        result
    }
}
