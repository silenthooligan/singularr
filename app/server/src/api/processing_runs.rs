//! The `/api/v1` routes of the processing controller's runs (`.agent/topics/processing-controller.md`,
//! sections 8, 15 and 16, part P4).
//!
//! - `POST /processing/plans`: what a run of one file of a title through one flow would do, from
//!   the file's probe (the image's ffprobe over the read-only mount), the title and the settings
//!   chosen. Nothing is written.
//! - `GET /processing/options` with the controller's worker as `service` ([`options`]): every flow
//!   in force with the plan's verdict for the file and whether a run of it would start now, for
//!   the Send to processing dialog (part P6, Process through the controller).
//! - `POST /processing/runs` with the controller's worker as `service` starts a run of a flow
//!   applied to it: the owner's, or a key's whose `processing` grant covers Singularr's `runs`.
//!   The plan is made again there, and a file it does not run
//!   (the flow does not apply, a check skips or stops it, the file is not readable) starts none.
//! - `GET /processing/queue` shows the queue by class with its limits and pauses; `PATCH` changes
//!   them (settings of the installation: the owner's, or a key's whose `processing` grant covers
//!   Singularr's `queue`).
//! - `POST /processing/runs/{id}/remove-files` (the owner's) removes the files of a closed trial or a
//!   failed run.
//! - `POST /processing/runs/{id}/retry` and `/cancel` (the owner's) retry a failed run and cancel
//!   an open one before its hand-back.
//! - A run's detail (`GET /processing/runs/{id}`) carries its plan, its steps with their evidence
//!   and its result ([`detail`]).

use super::processing::{
    FlowOption, OptionAudio, OptionFile, OptionService, SendOptions, SendRequest, not_allowed,
    problem, title_file,
};
use super::processing_flows::needs_access;
use super::routes::{ApiJson, ApiPath};
use super::state::AppState;
use crate::catalog::{own, store as catalog_store};
use crate::core::auth::Caller;
use crate::core::error::{AppError, AppResult};
use crate::core::model::{Area, Need, SINGULARR};
use crate::core::schema::ProblemDoc;
use crate::engines::Processor;
use crate::processing::controller::{Documents, WORKER};
use crate::processing::flows;
use crate::processing::handback::{Follow, LIBRARY, LibraryFile, folder_at, named_profile};
use crate::processing::model::{Run, file_name};
use crate::processing::rules::RuleFile;
use crate::processing::runs::{self, Ask, QueueSettings, Refused, RetryError, RunsDeps, Started};
use crate::processing::triggers::{self, Prepared, Ready, Starter};
use crate::processing::{protections, store};
use async_trait::async_trait;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use singularr_core::flow::compile::{Controller, Root};
use singularr_core::flow::run::{self as flow_run, Chosen, Facts, Plan};
use singularr_core::flow::{Flow, Kind, Refusal, StepKind};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use utoipa::{OpenApi, ToSchema};

type ApiResult<T> = Result<Json<T>, AppError>;

/// `POST /api/v1/processing/plans`: one file of a title, a flow, the settings chosen.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PlanRequest {
    /// Optional catalog copy selected on this title. A stale selection is refused.
    #[serde(rename = "copyId")]
    pub copy_id: Option<i64>,
    /// The title's id: `movie-603`.
    pub title: String,
    /// The name of one of the title's files. Never a path.
    pub file: String,
    /// The flow's key.
    pub flow: String,
    /// The settings chosen for this run, by step kind: `{"audio": {"languages": {"original_and":
    /// ["eng"]}}}` for dual audio. Only the audio step's.
    #[serde(default)]
    #[schema(value_type = Option<Object>)]
    pub settings: Option<BTreeMap<String, Map<String, Value>>>,
    /// The worker's integration id. Left out: the worker the controller writes to.
    #[serde(default)]
    pub service: Option<String>,
}

/// The file a plan is for.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct PlanFile {
    pub name: String,
    pub path: String,
    pub size: i64,
}

/// The flow version a plan is made with.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlanFlow {
    pub key: String,
    pub name: String,
    /// The version in force. Null while the pinned file changed since a start recorded it.
    pub version: Option<i32>,
    pub steps_hash: String,
    /// The version last applied to the worker, when one went through.
    pub applied: Option<i32>,
}

/// What the probe found of the file.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlanFacts {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub dolby_vision_profile: Option<u8>,
    pub video_kbps: Option<u32>,
    pub bitrate_kbps: Option<u32>,
    pub container: Option<String>,
    pub audio_languages: Vec<String>,
    pub default_audio_language: Option<String>,
}

/// The title a plan is for: its manager's ids, its original language, its running time and its
/// protections.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlanTitle {
    pub id: String,
    pub name: String,
    pub year: Option<i32>,
    /// The manager's ids of the title and the file, as `run.json`'s `manager` holds them.
    #[schema(value_type = Option<Object>)]
    pub manager: Option<Value>,
    /// As the manager names it (`English`), and its ISO 639-2 code for the toolkit.
    pub original_language: Option<String>,
    pub language_code: Option<String>,
    /// Seconds, when the manager's probe says.
    pub runtime: Option<i64>,
    pub protections: Vec<String>,
}

/// `POST /api/v1/processing/plans`: what a run would do. Nothing is written.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlanView {
    /// This caller can choose a retained trial for this plan.
    pub can_trial: bool,
    pub service: String,
    pub file: PlanFile,
    pub flow: PlanFlow,
    pub title: PlanTitle,
    /// The queue root it would be staged under, and the Tdarr library it would be handed to.
    pub root: Option<String>,
    pub library: Option<String>,
    /// The probe read the file. False: it is not readable here.
    pub probed: bool,
    pub facts: PlanFacts,
    /// Every check with the file's value and its verdict, `grainy_when` likewise, the settings
    /// resolved for this file, the output and its import mode (`singularr_core::flow::run::Plan`).
    #[schema(value_type = Object)]
    pub plan: Value,
    /// A run would start: the flow is applied and applies to the file, no check skips or stops
    /// it, the file is readable.
    pub can_run: bool,
    /// Why it would not, in a few words.
    pub why: Option<String>,
    /// Tdarr's `enqueue` has write access. False: a run stops at staged.
    pub enqueue: bool,
}

/// What a start needs beside the view.
struct Planned {
    trial_source: Option<catalog_store::TrialSource>,
    view: PlanView,
    plan: Option<Plan>,
    flow: Option<Flow>,
    version: Option<i32>,
    root: Option<Root>,
    source_path: String,
    source_size: i64,
    planned_print: Option<String>,
    title_id: i64,
    season: Option<i32>,
    episode: Option<i32>,
    manager: Option<Value>,
    language_code: Option<&'static str>,
    /// The code of the problem a start answers with when the plan does not run.
    refusal: Option<(StatusCode, &'static str)>,
    /// The open run that holds the file, wherever it is ([`held_source`]).
    held: Option<Holder>,
}

/// The worker the controller writes to: the one asked for, else the first Tdarr.
pub(super) fn controller_worker(
    state: &AppState,
    asked: Option<&str>,
) -> AppResult<Arc<dyn Processor>> {
    let found = match asked.map(str::trim).filter(|s| !s.is_empty()) {
        Some(id) => state.engines.processor(id).cloned(),
        None => state
            .engines
            .processors
            .iter()
            .find(|p| p.kind() == WORKER)
            .cloned(),
    };
    found
        .filter(|p| p.kind() == WORKER)
        .ok_or_else(|| AppError::not_found("No worker the processing controller writes to."))
}

/// What the plans of one file read once, whatever the flow: the title and the file, the catalog's
/// copy of it, the file's facts for the conditions and its probe.
struct FileRead {
    title_ref: catalog_store::TitleRef,
    path: String,
    copy: catalog_store::CopyRow,
    /// The library that holds it, when Singularr manages that library: no manager then.
    own: Option<LibraryFile>,
    name: String,
    facts: Facts,
    planned_print: Option<String>,
    probe: Option<crate::core::media::Probe>,
    kind: Kind,
    /// The title's original language as the manager names it, and the manager's media info.
    original: Option<String>,
    media_info: Option<Value>,
}

impl FileRead {
    /// What a flow names the file's manager by: Singularr, or the manager's id.
    fn manager(&self) -> &str {
        match self.own {
            Some(_) => SINGULARR,
            None => &self.copy.engine,
        }
    }
}

/// One file of a title, read for its plans: the probe is the image's ffprobe over the read-only
/// mount.
async fn read_file(
    state: &AppState,
    title: &str,
    file: &str,
    selected: Option<i64>,
    capture: bool,
) -> AppResult<FileRead> {
    let (title_ref, held, path) = title_file(state, title.trim(), file, selected).await?;
    let copy_id = held.copy_id.ok_or_else(|| {
        AppError::bad_request("The file is no manager's: folder libraries come later.")
    })?;
    read_copy(state, title_ref, copy_id, path, capture).await
}

/// One copy of a title at its whole path, read for its plans ([`read_file`]).
async fn read_copy(
    state: &AppState,
    title_ref: catalog_store::TitleRef,
    copy_id: i64,
    path: String,
    capture: bool,
) -> AppResult<FileRead> {
    if title_ref.kind == "movie" {
        crate::catalog::edition_tags::refresh(
            &state.pool,
            title_ref.id,
            &state.config.movie_folders.roots,
            &state.policy.current(),
            &state.config.editions_path,
        )
        .await?;
    }
    let copy = catalog_store::copy(&state.pool, copy_id)
        .await?
        .ok_or_else(|| AppError::not_found("The file is no longer in the library."))?;
    let rule = catalog_store::rule_files(&state.pool, Some(&[copy_id]))
        .await?
        .into_iter()
        .next();
    // The file as the plan reads it: its name, the manager's parse and probe, then ffprobe's.
    let name = file_name(&path).to_string();
    let release = serde_json::from_value(copy.held.clone())
        .unwrap_or_else(|_| singularr_core::release::parse(&name));
    let (tags, original, languages, media_info) = match &rule {
        Some(r) => (
            r.tags.clone(),
            r.original_language.clone(),
            r.languages.clone(),
            r.media_info.clone(),
        ),
        None => (
            Vec::new(),
            None,
            copy.languages.clone(),
            copy.media_info.clone(),
        ),
    };
    let ctx = crate::policy::held_context(
        &path,
        copy.size_bytes,
        &tags,
        original.as_deref(),
        &languages,
        media_info.as_ref(),
        copy.indexer_flags.as_deref(),
    );
    let kind = if title_ref.kind == "show" {
        Kind::Episode
    } else {
        Kind::Movie
    };
    let holder = {
        let mut conn = state.pool.acquire().await?;
        crate::catalog::defined::holder(&mut conn, copy_id).await?
    };
    let own = holder
        .zip(title_ref.tmdb_id)
        .map(|((library, name), tmdb)| LibraryFile {
            integration: crate::engines::access::PLACEMENT.into(),
            kind: LIBRARY.into(),
            name,
            library,
            title_kind: title_ref.kind.clone(),
            tmdb,
            title: title_ref.title.clone(),
            season: copy.season_number,
            episodes: copy.episode_numbers.clone(),
            edition: copy.edition_marked.then(|| copy.edition_label.clone()),
            after: None,
        });
    let mut facts = Facts {
        name: name.clone(),
        release,
        ctx,
        library: Some(copy.library_id.clone()),
        manager: Some(if own.is_some() {
            SINGULARR.to_string()
        } else {
            copy.engine.clone()
        }),
        container: Path::new(&name)
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase),
        kind: Some(kind),
        ..Facts::default()
    };
    let planned_print = if capture {
        runs::source_print(&path, copy.size_bytes).await.ok()
    } else {
        None
    };
    let probe = match crate::core::media::probe(Path::new(&path)).await {
        Ok(p) => {
            runs::probe_facts(&p, &mut facts);
            Some(p)
        }
        Err(e) => {
            tracing::warn!(path = %path, error = %e, "a file to plan could not be probed");
            None
        }
    };
    Ok(FileRead {
        title_ref,
        path,
        own,
        copy,
        name,
        facts,
        planned_print,
        probe,
        kind,
        original,
        media_info,
    })
}

/// The profile a flow's `after` names, for a movie of a library Singularr manages, with the folder
/// the library keeps for that profile, or else the one the controller's `profile_roots` gives it
/// when the library has that folder. None: the library's kind has no such profile.
async fn follow_of(
    state: &AppState,
    installed: &Installed,
    file: &LibraryFile,
    path: &str,
    asked: &str,
) -> AppResult<Option<Follow>> {
    let active = state.policy.current();
    let kind_of = crate::policy::saved::kind_of(&state.config);
    let lanes: Vec<_> = active
        .policy
        .lanes
        .iter()
        .filter(|l| kind_of(l) == singularr_core::profile::TitleKind::Movie)
        .collect();
    let Some(lane) = named_profile(&lanes, asked) else {
        return Ok(None);
    };
    let root = installed.controller.as_ref().and_then(|c| {
        c.profile_roots
            .get(asked)
            .or_else(|| c.profile_roots.get(&lane.label))
    });
    let library = {
        let mut conn = state.pool.acquire().await?;
        crate::catalog::defined::read(&mut conn, &file.library).await?
    };
    let folder = library.and_then(|library| {
        let destinations = &library.definition.destinations;
        if own::by_profile(destinations) {
            return own::belongs(destinations, Some(&lane.id), path)
                .map(|d| (d.root.clone(), d.relative.clone()));
        }
        root.and_then(|root| folder_at(&library, root))
    });
    Ok(Some(Follow {
        profile: lane.id.clone(),
        label: lane.label.clone(),
        folder,
    }))
}

/// The flows in force and the installation's queue roots, read once for the plans of a file.
struct Installed {
    source_unread: bool,
    controller: Option<Controller>,
    flows: Vec<flows::InForce>,
    /// The groups the flows write: a source of one of them has no group of its own to keep.
    own: Vec<String>,
    root_ids: Vec<String>,
}

async fn installed(state: &AppState) -> AppResult<Installed> {
    let folder =
        Some(flows::setup(state.config.flows_path.as_deref(), &state.settings, false).await);
    let origin = flows::origin(&state.settings);
    let source_unread =
        origin == flows::Origin::File && folder.as_ref().is_some_and(|f| f.pins.unread.is_some());
    let all = flows::in_force(&state.pool, origin, folder.as_deref()).await?;
    let own = crate::processing::handback::own_groups(all.iter().map(|f| &f.flow));
    let controller = folder.as_ref().and_then(|f| f.controller.clone());
    let root_ids = flows::installation(controller.as_ref(), false, false)
        .roots
        .iter()
        .map(|r| r.id.clone())
        .collect();
    Ok(Installed {
        source_unread,
        controller,
        flows: all,
        own,
        root_ids,
    })
}

pub(super) mod recording;

/// Test a current recording against the selected applied worker without
/// creating a run. Return only a public reason, never a mount or worker path.
async fn recording_placement(
    state: &AppState,
    current: &Installed,
    saved: &flows::InForce,
    facts: &Facts,
    path: &str,
) -> AppResult<Result<recording::ReadyRecording, &'static str>> {
    let flow = &saved.flow;
    // A manager resolves name templates. A recording may only use its own name.
    if flow.output.name.is_some() {
        return Ok(Err("naming_unsupported"));
    }
    let Ok(mut plan) = flow_run::plan(flow, facts, &Chosen::default()) else {
        return Ok(Err("flow_refused"));
    };
    if runs::placement_plan_issue(&plan).is_some() {
        return Ok(Err("flow_needs_update"));
    }
    if saved.version.is_none() {
        return Ok(Err("not_recorded"));
    }
    let Some(applied) = store::last_apply(&state.pool, &flow.key).await? else {
        return Ok(Err("not_applied"));
    };
    let service = &applied.integration;
    if state.engines.processor(service).is_none() {
        return Ok(Err("no_worker"));
    }
    let at = standing(state, service, flow, path, current).await?;
    if at
        .apply
        .as_ref()
        .is_some_and(|a| Documents::of_apply(a).native())
    {
        flow_run::hold_native(&mut plan, facts);
    }
    plan.runner = at.in_runner();
    if plan.outcome != flow_run::RUN {
        return Ok(Err("flow_refused"));
    }
    if let Some((code, _)) = unready(&plan, saved.version, &at, true) {
        return Ok(Err(code));
    }
    let Some(root) = at.root else {
        return Ok(Err("no_root"));
    };
    // A destination preview must not ask unrelated bridges about a recording.
    if !store::open_of_any_source(&state.pool, path)
        .await?
        .is_empty()
    {
        return Ok(Err("already_staged"));
    }
    if state.engines.placement_socket.is_none() {
        return Ok(Err("placement_worker"));
    }
    let folder = plan.output.folder.as_deref();
    if let Some(folder) = folder
        && (Path::new(path).parent() == Some(Path::new(folder))
            || folder.split('/').any(|part| matches!(part, "." | "..")))
    {
        return Ok(Err("destination_conflict"));
    }
    #[cfg(target_os = "linux")]
    match check_placement_paths(state, path, &root, folder).await {
        Ok(()) => {
            // The flow, worker or queue may have changed during the path check.
            let latest = installed(state).await?;
            let Some(now) = latest.flows.iter().find(|entry| entry.flow.key == flow.key) else {
                return Ok(Err("flow_changed"));
            };
            if latest.source_unread || now.version != saved.version {
                return Ok(Err("flow_changed"));
            }
            let after = standing(state, service, &now.flow, path, &latest).await?;
            if after.apply.as_ref().map(|a| a.id) != Some(applied.id)
                || after.root.as_ref() != Some(&root)
                || unready(&plan, now.version, &after, true).is_some()
            {
                return Ok(Err("flow_changed"));
            }
            if !store::open_of_any_source(&state.pool, path)
                .await?
                .is_empty()
            {
                return Ok(Err("already_staged"));
            }
            Ok(Ok(recording::ReadyRecording {
                plan,
                root,
                worker: service.clone(),
                apply: applied.id,
            }))
        }
        Err((_, StatusCode::SERVICE_UNAVAILABLE, _)) => Ok(Err("placement_worker")),
        Err(_) => Ok(Err("paths_unavailable")),
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = root;
        Ok(Err("placement_worker"))
    }
}

/// Preview default choices. Check paths only on explicit owner request.
/// Never stage a run or expose queue and destination paths.
pub(super) async fn recording_flows(
    state: &AppState,
    facts: &Facts,
    check: Option<(&str, &str, i64, &crate::homemovies::facts::CheckedSource)>,
) -> Option<Vec<crate::homemovies::facts::RecordingFlow>> {
    let current = installed(state).await.ok()?;
    if current.source_unread {
        return None;
    }
    let mut previews = Vec::new();
    for saved in &current.flows {
        let flow = &saved.flow;
        if flow.managers.as_ref().is_some_and(|ids| !ids.is_empty())
            || (!flow.applies.is_empty() && flow.applies.matches(&facts.file_facts()).is_none())
        {
            continue;
        }
        let output = flow.output.to;
        let recycles = output == singularr_core::flow::To::InPlace
            || (output == singularr_core::flow::To::Folder
                && flow.output.remove_source == Some(true));
        let outcome = if output == singularr_core::flow::To::Manager {
            "manager_required"
        } else {
            match flow_run::plan(flow, facts, &Chosen::default()) {
                Ok(plan) if plan.outcome == flow_run::RUN => "match",
                Ok(plan) if plan.outcome == flow_run::SKIP => "skip",
                Ok(_) => "stop",
                Err(_) => "invalid",
            }
        };
        let mut confirmation = None;
        let placement = match check {
            Some((key, path, id, source))
                if key == flow.key
                    && outcome == "match"
                    && matches!(
                        output,
                        singularr_core::flow::To::InPlace | singularr_core::flow::To::Folder
                    ) =>
            {
                Some(
                    match recording_placement(state, &current, saved, facts, path).await {
                        Ok(Ok(ready)) => {
                            confirmation = ready.confirmation(state, saved, source, id).await;
                            "paths_checked"
                        }
                        Ok(Err(code)) => code,
                        Err(_) => "unavailable",
                    },
                )
            }
            _ => None,
        };
        previews.push(crate::homemovies::facts::RecordingFlow {
            key: flow.key.clone(),
            name: flow.name.clone(),
            version: saved.version,
            confirmation,
            placement,
            output: output.id(),
            recycles,
            outcome,
        });
    }
    Some(previews)
}

/// A flow's standing on a worker for one file: its last apply there, whether that apply holds the
/// flow's steps, and the queue root the file would be staged under.
struct Standing {
    toolkit: bool,
    /// The language of a track can be confirmed by its speech.
    hears: bool,
    draft: Option<Refusal>,
    apply: Option<store::FlowApply>,
    /// The last apply wrote the flow's steps as they are.
    applied: bool,
    /// A root the flow serves on the file's own dataset: the hand-back is a rename.
    root: Option<Root>,
    /// The last apply wrote that root's library.
    root_applied: bool,
}

impl Standing {
    /// The last apply wrote the flow for the step runner.
    fn in_runner(&self) -> bool {
        self.apply
            .as_ref()
            .is_some_and(|a| Documents::of_apply(a).runner())
    }
}

async fn standing(
    state: &AppState,
    service: &str,
    flow: &Flow,
    path: &str,
    installed: &Installed,
) -> AppResult<Standing> {
    let apply = store::last_apply(&state.pool, &flow.key)
        .await?
        .filter(|a| a.integration == service);
    let expected = singularr_core::flow::compile::description(&flow.key, &flow.steps_hash());
    // A flow applied in the native form holds its settings as plugin inputs: it is applied while
    // every variant it makes now is written with the same plugins and inputs (S3 of #254). The
    // description holds only the steps' kinds, so a quality saved since reads the same there.
    let controller = installed.controller.as_ref();
    // A flow written for the step runner has it, unless the worker was seen without it since.
    let runner = apply
        .as_ref()
        .is_some_and(|a| Documents::of_apply(a).runner())
        && flows::runner_fits(&state.engines, service) != Some(false);
    let speech = flows::speech(&state.engines);
    let at = flows::installation(controller, runner, speech);
    let launcher = controller.and_then(|c| c.launcher.as_deref());
    let applied = apply.as_ref().is_some_and(|a| {
        let documents = Documents::of_apply(a);
        a.flow["description"].as_str() == Some(expected.as_str())
            && documents.launcher_matches(launcher)
            && (flow.output.to == singularr_core::flow::To::CheckOnly
                || !documents.native()
                || singularr_core::flow::compile::native_written_now(
                    flow,
                    &documents.flows().collect::<Vec<_>>(),
                ))
    });
    let served: Vec<String> = flow
        .served_roots(&installed.root_ids)
        .into_iter()
        .cloned()
        .collect();
    let root = runs::root_for(path, at.roots, &served, |r| {
        runs::same_dataset(Path::new(path), Path::new(&r.path))
    })
    .cloned();
    // A root keeps its id when its queue or cache moves. Every variant
    // at that root must still name the paths written by the compiler.
    let mut root_applied = false;
    let mut paths_match = true;
    if let (Some(root), Some(saved)) = (&root, &apply) {
        let folder = format!("{}/{}", root.path.trim_end_matches('/'), flow.key);
        for (id, document) in Documents::of_apply(saved).libraries {
            if id == root.id {
                root_applied = true;
                paths_match &= document["folder"] == folder && document["cache"] == root.cache;
            }
        }
    }
    let applied = applied && paths_match;
    Ok(Standing {
        toolkit: at.toolkit,
        hears: at.runner.speech() || at.speech,
        draft: flow.draft(&at),
        apply,
        applied,
        root,
        root_applied,
    })
}

/// Whether the title is Protected from processing: Singularr's mark, or a manager tag of a
/// processing service that the tag read has not taken yet (`crate::processing::protections`).
async fn protected_of(state: &AppState, title: i64) -> AppResult<bool> {
    let unread = protections::unread(&state.pool, &state.engines).await?;
    Ok(protections::protected(&state.pool, title, &unread).await?)
}

/// The open run a file is held by: its run id, when one is known, and its service.
type Holder = (Option<String>, String);

/// The open run that holds a file wherever it is: one the table stores (Singularr's own or a
/// service's), else a bridge's job its `GET /stage` names now. A file runs once at a time. A
/// bridge that does not answer leaves what the table stores, and with the sync off no bridge is
/// asked.
async fn held_source(state: &AppState, path: &str) -> AppResult<Option<Holder>> {
    if let Some(open) = store::open_of_any_source(&state.pool, path)
        .await?
        .into_iter()
        .next()
    {
        return Ok(Some((Some(open.id), open.integration)));
    }
    if !state.config.sync.enabled {
        return Ok(None);
    }
    for bridge in state
        .engines
        .processors
        .iter()
        .filter(|b| b.role() == "bridge")
    {
        match bridge.options(path).await {
            Ok(Some(found)) => {
                if let Some(job) = found
                    .flows
                    .iter()
                    .filter(|f| f.reason.as_deref() == Some("already_staged"))
                    .find_map(|f| f.job.clone())
                {
                    return Ok(Some((
                        Some(crate::processing::model::run_id(bridge.id(), &job)),
                        bridge.id().to_string(),
                    )));
                }
            }
            Ok(None) => {}
            Err(e) => {
                tracing::warn!(service = %bridge.id(), error = %e, "a bridge was not asked about a file to plan");
            }
        }
    }
    Ok(None)
}

/// The words of a plan that does not run, the same in a plan, a start, the options and a rule's
/// log.
const OPEN_RUN: &str = crate::processing::rules::OPEN_RUN;
const NOT_RECORDED: &str = triggers::NOT_RECORDED;
const NEEDS_APPLY: &str = triggers::NEEDS_APPLY;
const NO_ROOT: &str = "No queue root for this file";
/// Why a run of a flow applied in the native form takes no settings chosen for it.
const NATIVE_CHOSEN: &str = "This flow runs on Tdarr's own plugins with the settings it was applied with: a run takes no chosen settings. Edit the flow and apply it to change them.";
const NOT_READABLE: &str = "File not readable";

/// A file's value as a plan says it, in the pages' words: a video codec by its name (`HEVC`, not
/// `H265`).
fn value_words(value: &str) -> String {
    let word = |part: &str| match serde_json::from_value(json!(part)) {
        Ok(codec) => super::pages::labels::codec(codec).to_string(),
        Err(_) => part.to_string(),
    };
    value.split(", ").map(word).collect::<Vec<_>>().join(", ")
}

/// Why a flow that replaces or moves a file does not start on an installation without the library
/// placement worker (`SINGULARR_PLACEMENT_SOCKET` unset): nothing else writes into a library.
pub const CONNECT_WRITER: &str = "Needs the library placement worker to replace files";
const CROSS_SEASON_FILE: &str =
    "This file spans multiple seasons. Review its episode mapping in Sonarr.";

fn episode_name_issue(
    to: singularr_core::flow::To,
    spans_seasons: bool,
    numbers: &[i32],
) -> Option<&'static str> {
    if to == singularr_core::flow::To::CheckOnly {
        None
    } else if spans_seasons {
        Some(CROSS_SEASON_FILE)
    } else if !crate::processing::handback::consecutive_episodes(numbers) {
        Some(
            "This file contains nonconsecutive episodes. Its range filename would include other episodes.",
        )
    } else {
        None
    }
}

type Misfit = (String, StatusCode, &'static str);

/// A misfit a start refuses with 422.
fn unprocessable(words: String) -> Option<Misfit> {
    Some((words, StatusCode::UNPROCESSABLE_ENTITY, "singularr.refused"))
}

/// Why a flow does not take a file, from its plan: the file's manager is not one of the flow's
/// (`manager`, its name), the flow's `applies` does not hold, or a check skips or stops it.
/// `None`: the flow takes the file.
fn misfit(plan: &Plan, manager: Option<&str>) -> Option<Misfit> {
    if let Some(manager) = manager {
        return unprocessable(format!("Does not apply: {manager}"));
    }
    if !plan.fits {
        let value = plan
            .applies
            .as_ref()
            .and_then(|a| a.value.as_str())
            .map(value_words)
            .filter(|v| !v.is_empty());
        return unprocessable(match value {
            Some(v) => format!("Does not apply: {v}"),
            None => "Does not apply".to_string(),
        });
    }
    let reason = plan.reason.clone().unwrap_or_default();
    match plan.outcome.as_str() {
        flow_run::SKIP => Some((
            format!("Not needed: {reason}"),
            StatusCode::CONFLICT,
            "singularr.not_needed",
        )),
        flow_run::STOP => unprocessable(format!("Refused: {reason}")),
        _ => None,
    }
}

/// A previous Apply can outlive its worker. Check the resolved settings as well as the
/// stored steps so choosing audio settings for one run cannot add unsupported speech.
fn worker_refusal(
    plan: &Plan,
    hears: bool,
    toolkit: bool,
    draft: Option<&Refusal>,
) -> Option<(&'static str, &'static str)> {
    if toolkit
        && (matches!(draft, Some(Refusal::CopyWithCompat { .. }))
            || runs::launcher_audio_issue(plan, false).is_some())
    {
        return Some((
            "flow_refused",
            "Copied audio with a compatibility track needs native Tdarr plugins or the step runner.",
        ));
    }
    if matches!(draft, Some(Refusal::NeedsSpeech { .. }))
        || !hears
            && plan
                .steps
                .iter()
                .any(|s| s.kind == StepKind::Audio && s.settings["asr"] == true)
    {
        return Some((
            "flow_refused",
            "Confirming a language by speech needs a connected Whisper service.",
        ));
    }
    if draft.is_some() {
        return Some(("flow_refused", singularr_core::flow::NEEDS_RUNNER));
    }
    None
}

/// What keeps a flow that takes a file from running it now, by its code in the options and its
/// words: its version not recorded, the worker not holding its steps, no queue root for the file
/// that the worker holds, the file not readable here.
fn unready(
    plan: &Plan,
    version: Option<i32>,
    standing: &Standing,
    probed: bool,
) -> Option<(&'static str, &'static str)> {
    if let Some(reason) = runs::placement_plan_issue(plan) {
        Some(("flow_needs_update", reason))
    } else if version.is_none() {
        Some(("not_recorded", NOT_RECORDED))
    } else if !standing.applied {
        Some(("not_applied", NEEDS_APPLY))
    } else if let Some(reason) = worker_refusal(
        plan,
        standing.hears,
        standing.toolkit,
        standing.draft.as_ref(),
    ) {
        Some(reason)
    } else if !standing.root_applied {
        Some(("no_root", NO_ROOT))
    } else if !probed {
        Some(("not_readable", NOT_READABLE))
    } else {
        None
    }
}

#[cfg(target_os = "linux")]
async fn check_placement_paths(
    state: &AppState,
    source: &str,
    root: &Root,
    folder: Option<&str>,
) -> Result<(), (String, StatusCode, &'static str)> {
    let Some(socket) = state.engines.placement_socket.clone() else {
        return Err((
            CONNECT_WRITER.into(),
            StatusCode::CONFLICT,
            "singularr.conflict",
        ));
    };
    let source = std::path::PathBuf::from(source);
    let queue = std::path::PathBuf::from(&root.path);
    let folder = folder.map(std::path::PathBuf::from);
    match tokio::task::spawn_blocking(move || {
        singularr_platform::placement::socket::check_paths(&socket, source, queue, folder)
    })
    .await
    {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::InvalidInput => {
            Err((e.to_string(), StatusCode::CONFLICT, "singularr.conflict"))
        }
        _ => Err((
            "Start the placement worker from the same Singularr image and check its shared socket."
                .into(),
            StatusCode::SERVICE_UNAVAILABLE,
            "singularr.unavailable",
        )),
    }
}

/// The plan of one file through one flow, with what a start needs.
async fn planned(
    state: &AppState,
    service: &str,
    title: &str,
    file: &str,
    selected: Option<i64>,
    key: &str,
    chosen: &Chosen,
) -> AppResult<Planned> {
    let read = read_file(state, title, file, selected, true).await?;
    let p = plan_read(state, service, title, &read, key, chosen).await?;
    // The catalog can change while the manager and the media probe are being read.
    // Repeat the same unique lookup for every manual run, including trials.
    let (current, held, path) = title_file(state, title.trim(), file, selected).await?;
    if current.id != read.title_ref.id
        || current.id != p.title_id
        || held.copy_id != Some(read.copy.id)
        || path != read.path
    {
        return Err(AppError::bad_request(
            "The library file changed. Review a new plan.",
        ));
    }
    Ok(p)
}

/// The plan of a file read once ([`read_file`], [`read_copy`]) through one flow.
async fn plan_read(
    state: &AppState,
    service: &str,
    title: &str,
    read: &FileRead,
    key: &str,
    chosen: &Chosen,
) -> AppResult<Planned> {
    let installed = installed(state).await?;
    let in_force = installed
        .flows
        .iter()
        .find(|f| f.flow.key == key.trim())
        .ok_or_else(|| AppError::not_found(format!("There is no flow `{}`.", key.trim())))?;
    let flow = in_force.flow.clone();
    let standing = standing(state, service, &flow, &read.path, &installed).await?;
    // The flow as applied is of the native form: the run takes its plan's variant (S3 of #254).
    let native = flow.output.to != singularr_core::flow::To::CheckOnly
        && standing
            .apply
            .as_ref()
            .is_some_and(|a| Documents::of_apply(a).native());
    let (path, copy, facts) = (&read.path, &read.copy, &read.facts);
    let probed = read.probe.is_some();
    // A flow Tdarr's own plugins run takes its settings from the graph's fixed inputs: a setting
    // chosen for one run would never reach it.
    if let Some(why) = chosen_refused(native, chosen) {
        return Err(AppError::bad_request(why));
    }
    let mut plan =
        flow_run::plan(&flow, facts, chosen).map_err(|e| AppError::bad_request(e.to_string()))?;
    if native {
        flow_run::hold_native(&mut plan, facts);
    }
    plan.runner = standing.in_runner();

    let integration = state.config.integration(&copy.engine);
    let mut file_of = read.own.clone();
    let mut no_profile = None;
    if let Some(file) = &mut file_of
        && read.kind == Kind::Movie
        && let Some(next) = plan.output.after.first()
    {
        match follow_of(state, &installed, file, path, &next.profile).await? {
            Some(found) => file.after = Some(found),
            None => no_profile = Some(format!("No quality profile {}", next.profile)),
        }
    }
    let own = file_of.as_ref();
    let manager_type = integration
        .filter(|_| own.is_none())
        .map(|i| i.kind.as_str().to_string());
    let manager_name = own
        .map(|o| o.name.clone())
        .or_else(|| integration.map(|i| i.name.clone()));
    let manager_engine = state.engines.arr(&copy.engine).cloned();
    // An episode file's episodes as Sonarr maps the source file to them (its own ids), not as the
    // file's name lists them: the import names them (part P5). A file Sonarr maps to no episode
    // is not handed to it.
    let mut episode_map: Option<Result<Vec<crate::engines::ManagerEpisode>, String>> = None;
    if manager_type.as_deref() == Some("sonarr")
        && let Some(engine) = &manager_engine
    {
        episode_map = Some(match engine.episodes(copy.engine_title_id, None).await {
            Ok(all) => {
                let mut held: Vec<_> = all
                    .into_iter()
                    .filter(|e| e.file_id == Some(copy.engine_file_id))
                    .collect();
                held.sort_by_key(|e| (e.season, e.number));
                Ok(held)
            }
            Err(e) => {
                tracing::warn!(path = %path, error = %e, "a file's episodes were not read from Sonarr");
                Err(e.to_string())
            }
        });
    }
    let mapped: &[crate::engines::ManagerEpisode] = match &episode_map {
        Some(Ok(held)) => held,
        _ => &[],
    };
    let season = mapped.first().map(|e| e.season).or(copy.season_number);
    let episode_numbers: Vec<i32> = if mapped.is_empty() {
        copy.episode_numbers.clone()
    } else {
        mapped.iter().map(|e| e.number).collect()
    };
    let episode_ids: Vec<i64> = mapped.iter().map(|e| e.id).collect();
    let episodes_unread = matches!(episode_map, Some(Err(_)));
    let no_episodes = matches!(&episode_map, Some(Ok(held)) if held.is_empty());
    let manager = match manager_type.as_deref() {
        Some("radarr") => Some(json!({"integration": copy.engine, "type": "radarr",
                                     "name": manager_name,
                                     "movie": copy.engine_title_id, "file": copy.engine_file_id})),
        Some("sonarr") => Some(json!({"integration": copy.engine, "type": "sonarr",
                                     "name": manager_name,
                                     "series": copy.engine_title_id, "episode": null,
                                     "file": copy.engine_file_id, "season": season,
                                     "episodes": episode_numbers, "episode_ids": episode_ids})),
        // The output takes the place of a file of a library Singularr manages, by its own name.
        _ => own.map(|o| json!(o)),
    };
    let language_code = read.original.as_deref().and_then(flow_run::language_code);
    // The output's name and group: the manager's parse of each name tried against the source's
    // own score (part P5). A manager that does not answer leaves an output it imports unnamed.
    let editions = if read.kind == Kind::Movie {
        copy.edition_marked
            .then(|| copy.edition_label.clone())
            .into_iter()
            .collect()
    } else {
        facts.release.editions.clone()
    };
    let dynamic_range = read
        .media_info
        .as_ref()
        .and_then(|m| m.get("videoDynamicRangeType"))
        .and_then(Value::as_str)
        .filter(|d| !d.trim().is_empty())
        .map(str::to_string);
    let names: Vec<&str> = [copy.scene_name.as_deref(), copy.original_path.as_deref()]
        .into_iter()
        .flatten()
        .collect();
    let source = crate::processing::handback::SourceOf {
        kind: read.kind,
        title_id: Some(copy.engine_title_id),
        file_id: Some(copy.engine_file_id),
        file: &read.name,
        title: &copy.title,
        year: copy.year,
        season,
        episodes: &episode_numbers,
        quality: copy.arr_quality.as_deref(),
        formats: &copy.arr_custom_formats,
        group: copy.arr_group.as_deref(),
        score: copy.arr_score.map(i64::from),
        names,
        editions: &editions,
        dynamic_range: dynamic_range.as_deref(),
        facts,
        probe: read.probe.as_ref(),
        language: language_code,
        own: &installed.own,
    };
    // A name the plan refuses (no selected edition kept, no planned quality given to the
    // manager): the run would encode for nothing.
    let mut name_refused: Option<crate::processing::handback::NameError> = None;
    let naming = if own.is_some() {
        Ok(None)
    } else {
        crate::processing::handback::name_output(manager_engine.as_ref(), &flow, &plan, &source)
            .await
    };
    let naming_failed = match naming {
        Ok(naming) => {
            plan.output.name = naming
                .as_ref()
                .map(|n| n.name.clone())
                .filter(|n| !n.is_empty());
            plan.output.group = naming.as_ref().and_then(|n| n.group.clone());
            plan.output.naming = naming;
            false
        }
        Err(e @ crate::processing::handback::NameError::Unreachable(_)) => {
            tracing::warn!(path = %path, error = %e, "a file's output could not be named");
            plan.output.to == singularr_core::flow::To::Manager
                || (read.kind == Kind::Movie && copy.edition_marked)
        }
        Err(refused) => {
            name_refused = Some(refused);
            false
        }
    };
    let runtime = read
        .media_info
        .as_ref()
        .and_then(|m| m.get("runTime"))
        .and_then(Value::as_str)
        .and_then(|t| {
            let parts: Option<Vec<i64>> = t.split(':').map(|p| p.trim().parse().ok()).collect();
            parts
                .filter(|p| p.len() >= 2)
                .map(|p| p.iter().fold(0, |s, v| s * 60 + v))
        });

    // Why a run would not start, the first reason that holds. A title Protected from processing
    // is never started, by a person or a rule.
    let protected = protected_of(state, copy.title_id).await?;
    // A source an open run holds, here or in a bridge: a file runs once at a time.
    let held_by = held_source(state, path).await?;
    let manager_word = manager_name.as_deref().unwrap_or(&copy.engine);
    // What the hand-back of a library Singularr manages would refuse, before any work.
    let own_refused = own
        .filter(|_| plan.output.to != singularr_core::flow::To::CheckOnly)
        .and_then(|_| {
            if plan.output.to == singularr_core::flow::To::Folder {
                Some(crate::processing::handback::LIBRARY_FOLDER)
            } else {
                crate::processing::handback::not_allowed(&state.engines)
            }
        })
        .map(str::to_string)
        .or(no_profile);
    // A flow for some managers alone; an empty list takes folder libraries only.
    let manager_refused = flow
        .managers
        .as_ref()
        .is_some_and(|m| !m.iter().any(|id| id == read.manager()));
    let manager_misfit = if manager_refused {
        misfit(&plan, Some(manager_word))
    } else {
        None
    };
    let conflict = (StatusCode::CONFLICT, "singularr.conflict");
    let (why, refusal): (Option<String>, Option<(StatusCode, &'static str)>) = if protected {
        (
            Some(protections::PROTECTED.to_string()),
            Some((StatusCode::FORBIDDEN, "singularr.not_allowed")),
        )
    } else if held_by.is_some() {
        (
            Some(OPEN_RUN.to_string()),
            Some((StatusCode::CONFLICT, "singularr.already_staged")),
        )
    } else if let Some((words, status, code)) = manager_misfit {
        (Some(words), Some((status, code)))
    } else if let Some((_, words)) = unready(&plan, in_force.version, &standing, probed) {
        (Some(words.to_string()), Some(conflict))
    } else if let Some(refused) = &name_refused {
        (
            Some(refused.words(manager_word)),
            Some((StatusCode::UNPROCESSABLE_ENTITY, "singularr.refused")),
        )
    } else if naming_failed || episodes_unread {
        (
            Some(format!("Couldn't reach {manager_word}")),
            Some(conflict),
        )
    } else if no_episodes {
        (
            Some(format!("No episodes in {manager_word}")),
            Some(conflict),
        )
    } else if !mapped.is_empty()
        && let Some(reason) = episode_name_issue(
            plan.output.to,
            mapped.iter().any(|e| Some(e.season) != season),
            &episode_numbers,
        )
    {
        (Some(reason.into()), Some(conflict))
    } else if let Some((words, status, code)) = misfit(&plan, None) {
        (Some(words), Some((status, code)))
    } else if let Some(reason) = own_refused {
        (Some(reason), Some(conflict))
    } else if let Err(reason) =
        super::processing_flows::check_stock_worker(state, &flow, state.engines.processor(service))
            .await
    {
        (Some(reason), Some(conflict))
    } else {
        (None, None)
    };
    let (why, refusal) = if why.is_none()
        && flow.output.to == singularr_core::flow::To::CheckOnly
        && let (Some(worker), Some(applied), Some(root)) = (
            state.engines.processor(service),
            &standing.apply,
            &standing.root,
        )
        && let Err(reason) = crate::processing::controller::check_stock_documents(
            worker,
            &flow.key,
            &root.id,
            &flow.steps_hash(),
            applied,
        )
        .await
    {
        (Some(reason), Some(conflict))
    } else {
        (why, refusal)
    };
    #[cfg(target_os = "linux")]
    let (why, refusal) = if why.is_none()
        && plan.output.to != singularr_core::flow::To::CheckOnly
        && let Some(root) = &standing.root
        && let Err((words, status, code)) =
            check_placement_paths(state, path, root, plan.output.folder.as_deref()).await
    {
        (Some(words), Some((status, code)))
    } else {
        (why, refusal)
    };
    let view = PlanView {
        can_trial: false,
        service: service.to_string(),
        file: PlanFile {
            name: read.name.clone(),
            path: path.clone(),
            size: copy.size_bytes,
        },
        flow: PlanFlow {
            key: flow.key.clone(),
            name: flow.name.clone(),
            version: in_force.version,
            steps_hash: flow.steps_hash(),
            applied: standing.apply.as_ref().map(|a| a.version),
        },
        title: PlanTitle {
            id: title.trim().to_string(),
            name: read.title_ref.title.clone(),
            year: read.title_ref.year,
            manager: manager.clone(),
            original_language: read.original.clone(),
            language_code: language_code.map(str::to_string),
            runtime,
            protections: copy.protections.clone(),
        },
        root: standing.root.as_ref().map(|r| r.id.clone()),
        library: standing.root.as_ref().map(|r| {
            singularr_core::flow::compile::variant_library_id(
                &flow.key,
                plan.variant.as_deref().filter(|_| native),
                &r.id,
            )
        }),
        probed,
        facts: PlanFacts {
            width: facts.width,
            height: facts.height,
            dolby_vision_profile: facts.dolby_vision_profile,
            video_kbps: facts.video_kbps,
            bitrate_kbps: facts.bitrate_kbps,
            container: facts.container.clone(),
            audio_languages: facts.audio_languages.clone(),
            default_audio_language: facts.default_audio_language.clone(),
        },
        plan: serde_json::to_value(&plan).unwrap_or(Value::Null),
        can_run: why.is_none(),
        why,
        enqueue: state
            .engines
            .access
            .allows(service, crate::processing::controller_acts::ENQUEUE),
    };
    Ok(Planned {
        trial_source: if read.kind == Kind::Episode
            && own.is_none()
            && (mapped.is_empty() || mapped.iter().any(|e| Some(e.season) != season))
        {
            None
        } else {
            catalog_store::TrialSource::of(copy, season, &episode_numbers)
        },
        view,
        plan: Some(plan),
        flow: Some(flow),
        version: in_force.version,
        root: standing.root,
        source_path: path.clone(),
        source_size: copy.size_bytes,
        planned_print: read.planned_print.clone(),
        title_id: copy.title_id,
        season,
        episode: episode_numbers.first().copied(),
        manager,
        language_code,
        refusal,
        held: held_by,
    })
}

/// `GET /api/v1/processing/options` with the controller's worker as `service`: every flow in force
/// with the plan's verdict for the file (the flow's managers, its `applies`, a check that skips or
/// stops it) and whether a run of it would start now (an open run of the source anywhere, the
/// flow applied, a queue root, the file readable, Tdarr's `enqueue` with write access). One probe
/// for every flow, and no manager is asked: the output's name is the plan's, once a flow is
/// picked. Nothing is written.
pub(super) async fn options(
    state: &AppState,
    title: &str,
    file: &str,
    selected: Option<i64>,
    worker: &Arc<dyn Processor>,
) -> AppResult<SendOptions> {
    let service = worker.id().to_string();
    let name_of = |id: &str| {
        state
            .config
            .integration(id)
            .map(|i| i.name.clone())
            .unwrap_or_else(|| id.to_string())
    };
    let name = name_of(&service);
    let read = read_file(state, title, file, selected, false).await?;
    let installed = installed(state).await?;
    if installed.flows.is_empty() {
        return Err(AppError::not_found(format!("{name} has no flows.")));
    }
    let copy = &read.copy;
    let manager = match &read.own {
        Some(own) => own.name.clone(),
        None => name_of(&copy.engine),
    };
    let held = held_source(state, &read.path).await?;
    let enqueue = state
        .engines
        .access
        .allows(&service, crate::processing::controller_acts::ENQUEUE);
    let stats = store::flow_stats(&state.pool, &[], &[], &[]).await?;
    let probed = read.probe.is_some();
    let mut options = Vec::new();
    for f in &installed.flows {
        let flow = &f.flow;
        // A flow whose stored version fails its checks cannot run: it is listed with why, and
        // the other flows are planned as ever.
        let mut plan = match planned_or_refused(f, &read.facts) {
            Ok(plan) => plan,
            Err(refused) => {
                options.push(*refused);
                continue;
            }
        };
        let off_manager = flow
            .managers
            .as_ref()
            .is_some_and(|m| !m.iter().any(|id| id == read.manager()));
        let at = standing(state, &service, flow, &read.path, &installed).await?;
        let native = flow.output.to != singularr_core::flow::To::CheckOnly
            && at
                .apply
                .as_ref()
                .is_some_and(|a| Documents::of_apply(a).native());
        if native {
            flow_run::hold_native(&mut plan, &read.facts);
        }
        plan.runner = at.in_runner();
        let unfit = misfit(&plan, off_manager.then_some(manager.as_str()));
        // Why a run of a flow that takes the file would not start now, by code and in words. A
        // run that would stop at staged is none: Tdarr's `enqueue` is the act that starts it.
        let blocked: Option<(&str, String)> = if held.is_some() {
            Some(("already_staged", OPEN_RUN.to_string()))
        } else if let Some((code, words)) = unready(&plan, f.version, &at, probed) {
            Some((code, words.to_string()))
        } else if !enqueue {
            Some(("read_only", needs_access(&name)))
        } else if plan.output.to != singularr_core::flow::To::CheckOnly
            && state.engines.placement_socket.is_none()
        {
            Some(("placement_worker", CONNECT_WRITER.into()))
        } else if read.own.is_some() && plan.output.to == singularr_core::flow::To::Folder {
            Some((
                "flow_refused",
                crate::processing::handback::LIBRARY_FOLDER.into(),
            ))
        } else if read.own.is_some()
            && plan.output.to != singularr_core::flow::To::CheckOnly
            && let Some(why) = crate::processing::handback::not_allowed(&state.engines)
        {
            Some(("placement_worker", why.into()))
        } else {
            None
        };
        let worker_flow = singularr_core::flow::compile::flow_id(&flow.key);
        let stat = stats
            .iter()
            .find(|s| s.integration == service && s.flow == worker_flow);
        let audio = audio_choice(&plan, native);
        options.push(FlowOption {
            flow: flow.key.clone(),
            label: flow.name.clone(),
            about: None,
            fits: unfit.is_none(),
            would_send: Some(unfit.is_none() && blocked.is_none()),
            unfit: unfit.map(|m| m.0),
            mode: None,
            reason: blocked.as_ref().map(|b| b.0.to_string()),
            why: blocked.map(|b| b.1),
            open_run: held.as_ref().and_then(|h| h.0.clone()),
            queue: None,
            worker: None,
            runs: stat.map(|s| s.runs).unwrap_or(0),
            saved_percent: stat.and_then(|s| s.saved_percent()),
            median_seconds: stat
                .and_then(|s| s.median_seconds)
                .map(|m| m.round() as i64),
            last_run: stat.and_then(|s| s.last_run),
            version: f.version,
            steps: flow
                .steps
                .iter()
                .map(|s| s.kind().label().to_string())
                .collect(),
            audio,
        });
    }
    // What would start first, the most used at the top; then what fits; then what does not.
    let rank = |o: &FlowOption| (!o.fits, o.would_send == Some(false), o.runs == 0);
    options.sort_by_key(|o| (rank(o), std::cmp::Reverse(o.runs)));
    let why = if protected_of(state, read.title_ref.id).await? {
        Some(protections::PROTECTED.to_string())
    } else if !state.config.sync.enabled {
        Some(super::processing::SYNC_OFF.to_string())
    } else {
        None
    };
    let language = state.settings.locale().language();
    Ok(SendOptions {
        title: super::pages::labels::title_id(&read.title_ref.kind, read.title_ref.tmdb_id)
            .unwrap_or_else(|| title.trim().to_string()),
        file: OptionFile {
            name: read.name.clone(),
            path: read.path.clone(),
            size: copy.size_bytes,
        },
        service: OptionService {
            id: service,
            name,
            access: if enqueue { "act" } else { "read" }.to_string(),
            offers: state.config.sync.enabled,
        },
        can_send: why.is_none(),
        why,
        options,
        dual_audio: flow_run::language_code_of_tag(&language).map(|c| vec![c.to_string()]),
    })
}

/// Why a run of a flow applied in the native form refuses settings chosen for it: they would never
/// reach the graph's fixed inputs (finding 6 of review 1). `None`: the run takes them.
fn chosen_refused(native: bool, chosen: &Chosen) -> Option<&'static str> {
    (native && chosen.values().any(|m| !m.is_empty())).then_some(NATIVE_CHOSEN)
}

/// The audio choice the options offer for a flow's plan: its audio step's languages. None for a
/// flow applied in the native form, which takes no chosen settings.
fn audio_choice(plan: &flow_run::Plan, native: bool) -> Option<OptionAudio> {
    if native {
        return None;
    }
    plan.steps
        .iter()
        .find(|s| s.kind == singularr_core::flow::StepKind::Audio)
        .map(|s| OptionAudio {
            languages: s.settings.get("languages").cloned(),
        })
}

/// A flow's plan for the options with nothing chosen, or, where its stored version fails the
/// checks a save holds it to, its option as not runnable with why (finding 5 of review 1).
fn planned_or_refused(
    f: &flows::InForce,
    facts: &flow_run::Facts,
) -> Result<flow_run::Plan, Box<FlowOption>> {
    flow_run::plan(&f.flow, facts, &Chosen::new())
        .map_err(|e| Box::new(refused_option(f, e.to_string())))
}

/// The option of a flow that cannot be planned: its stored version fails the checks a save holds
/// it to. It never runs, and says why.
fn refused_option(f: &flows::InForce, why: String) -> FlowOption {
    FlowOption {
        flow: f.flow.key.clone(),
        label: f.flow.name.clone(),
        about: None,
        fits: false,
        would_send: Some(false),
        unfit: Some(why.clone()),
        mode: None,
        reason: Some("flow_refused".to_string()),
        why: Some(why),
        open_run: None,
        queue: None,
        worker: None,
        runs: 0,
        saved_percent: None,
        median_seconds: None,
        last_run: None,
        version: f.version,
        steps: f
            .flow
            .steps
            .iter()
            .map(|s| s.kind().label().to_string())
            .collect(),
        audio: None,
    }
}

fn chosen_of(settings: &Option<BTreeMap<String, Map<String, Value>>>) -> Chosen {
    settings.clone().unwrap_or_default()
}

/// What a run looks like in these routes' answers.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ControllerRunView {
    /// The output is retained in the run folder and never handed back.
    pub trial: bool,
    pub id: String,
    pub service: String,
    pub flow: Option<String>,
    pub version: Option<i32>,
    /// `hand`, `rule` or `batch`.
    pub class: Option<String>,
    /// `queued`, `staged`, `waiting`, `working`, `handing_back`; closed `imported`, `placed`,
    /// `not_needed`, `refused`, `failed`, `cancelled`.
    pub state: String,
    pub detail: Option<String>,
    /// The class of a failure: `step`, `tdarr`, `lost`, `stage`, `enqueue`.
    pub failure: Option<String>,
    pub failed_step: Option<i32>,
    pub file: Option<String>,
    pub run_folder: Option<String>,
    pub queue_path: Option<String>,
    pub root: Option<String>,
    pub library: Option<String>,
    pub at: DateTime<Utc>,
    pub handed_at: Option<DateTime<Utc>>,
    pub finished: Option<DateTime<Utc>>,
    /// The act on its way for it.
    pub act: Option<i64>,
    /// A cancel was asked.
    pub cancelling: bool,
    /// Its run folder is gone.
    pub folder_removed: bool,
}

impl ControllerRunView {
    pub fn of(r: &Run) -> ControllerRunView {
        ControllerRunView {
            trial: r.trial,
            id: r.id.clone(),
            service: r.integration.clone(),
            flow: r.flow_key.clone(),
            version: r.flow_version,
            class: r.class.clone(),
            state: r.state.clone(),
            detail: r.detail.clone(),
            failure: r.failure.clone(),
            failed_step: r.failed_step,
            file: r.source_path.as_deref().map(|p| file_name(p).to_string()),
            run_folder: r.run_folder.clone(),
            queue_path: r.queue_path.clone(),
            root: r.root.clone(),
            library: r.library.clone(),
            at: r.created_at,
            handed_at: r.handed_at,
            finished: r.finished_at,
            act: r.act_id,
            cancelling: r.cancel_asked_at.is_some(),
            folder_removed: r.folder_removed_at.is_some(),
        }
    }
}

/// One step of a run, with its evidence.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunStepView {
    pub index: i32,
    pub kind: String,
    /// `waiting`, `working`, `done`, `skipped` or `failed`.
    pub state: String,
    pub started: Option<DateTime<Utc>>,
    pub ended: Option<DateTime<Utc>>,
    /// The step's evidence file as the toolkit wrote it.
    #[schema(value_type = Option<Object>)]
    pub evidence: Option<Value>,
    /// The Tdarr job it ran in.
    pub tdarr_job: Option<String>,
}

/// A controller run's part of its detail: its facts, its plan, its steps with their evidence,
/// result.json and the run.json it was staged with.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ControllerDetail {
    pub comparison: Option<trials::TrialComparison>,
    pub run: ControllerRunView,
    #[schema(value_type = Option<Object>)]
    pub plan: Option<Value>,
    pub steps: Vec<RunStepView>,
    #[schema(value_type = Option<Object>)]
    pub result: Option<Value>,
    #[schema(value_type = Option<Object>)]
    pub run_json: Option<Value>,
    /// The hand-back: the identity check's verdict, the name made again from the output's
    /// streams, the output as it was renamed, the import act and the file that confirmed it, the
    /// profile change after it, a place confirmed, the run folder a refused run keeps.
    #[schema(value_type = Option<Object>)]
    pub handback: Option<Value>,
    /// What the run can be asked now.
    pub can_retry: bool,
    /// A closed trial whose files are still kept.
    pub can_remove_files: bool,
    /// Why a retry is unavailable after a protection change.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_blocked: Option<String>,
    pub can_cancel: bool,
}

// A key can retry only if it can send the same work and complete its saved hand-back.
fn retry_worker_grants(caller: &Caller, run: &Run) -> AppResult<()> {
    if !run
        .failure
        .as_deref()
        .is_some_and(|f| crate::processing::handback::RETRIED.contains(&f))
    {
        for action in [
            crate::processing::controller_acts::RECORD_REMOVE,
            crate::processing::controller_acts::ENQUEUE,
        ] {
            caller.may(Need::act(Area::Processing, &run.integration, action))?;
        }
    }
    Ok(())
}

fn retry_plan_grants(caller: &Caller, saved: Option<&Value>) -> AppResult<()> {
    let stored = saved.ok_or_else(|| AppError::bad_request("The run has no saved plan."))?;
    let plan: Plan = serde_json::from_value(stored.clone())
        .map_err(|_| AppError::bad_request("The saved run plan cannot be read."))?;
    handback_grants(caller, &plan, stored[runs::FRAME].get("manager"))?;
    Ok(())
}

/// A controller run's detail. `None` for a service's run.
pub(super) async fn detail(
    state: &AppState,
    caller: &Caller,
    run: &Run,
) -> AppResult<Option<ControllerDetail>> {
    if !run.controller {
        return Ok(None);
    }
    let papers = store::papers(&state.pool, &run.id).await?;
    let steps = store::steps_of(&state.pool, &run.id).await?;
    let mut plan = papers.as_ref().and_then(|p| p.plan.clone());
    if let Some(Value::Object(map)) = plan.as_mut() {
        map.remove(runs::FRAME);
    }
    let comparison = if run.trial {
        Some(trials::compare(&state.pool, run, papers.as_ref()).await?)
    } else {
        None
    };
    let eligible = run.state == crate::processing::model::FAILED
        && run.files_unwanted_at.is_none()
        && (!run.trial
            || (run.failure.as_deref() == Some(crate::processing::handback::VERIFY)
                && run.cancel_asked_at.is_none()
                && run.act_id.is_none()));
    let blocked = eligible
        && protections::retry_protected(&mut *state.pool.acquire().await?, &state.engines, run)
            .await?;
    let changes = caller.allows(Need::change(Area::Processing, "runs"));
    let worker_read_only = !run.trial
        && !run
            .failure
            .as_deref()
            .is_some_and(|f| crate::processing::handback::RETRIED.contains(&f))
        && !state.engines.access.allows(
            &run.integration,
            crate::processing::controller_acts::RECORD_REMOVE,
        );
    let retry_access = changes
        && (caller.full()
            || !eligible
            || blocked
            || (retry_worker_grants(caller, run).is_ok()
                && retry_plan_grants(caller, papers.as_ref().and_then(|p| p.plan.as_ref()))
                    .is_ok()));
    let cancel_access = changes
        && caller.allows(Need::act(
            Area::Processing,
            &run.integration,
            crate::processing::worker_acts::CANCEL,
        ));
    Ok(Some(ControllerDetail {
        comparison,
        run: ControllerRunView::of(run),
        plan,
        steps: steps
            .into_iter()
            .map(|s| RunStepView {
                index: s.index,
                kind: s.kind,
                state: s.state,
                started: s.started,
                ended: s.ended,
                evidence: s.evidence,
                tdarr_job: s.tdarr_job,
            })
            .collect(),
        result: papers.as_ref().and_then(|p| p.result.clone()),
        run_json: papers
            .as_ref()
            .and_then(|p| p.run_json.clone())
            .filter(|j| j.get("schema").is_some()),
        handback: papers.as_ref().and_then(|p| p.handback.clone()),
        can_retry: eligible && !blocked && retry_access && !worker_read_only,
        can_remove_files: run.files_can_go() && files_access(caller, run).is_ok(),
        retry_blocked: if blocked {
            Some(protections::PROTECTED.to_string())
        } else if eligible && worker_read_only {
            Some("The worker needs permission to remove the previous job record".to_string())
        } else if eligible && !retry_access {
            Some(
                "Retry requires Processing runs access and the actions in the saved plan"
                    .to_string(),
            )
        } else {
            None
        },
        // A run handing back can be canceled too: a hand-back that cannot go on.
        can_cancel: cancel_access && run.is_open() && (!run.trial || run.cancel_asked_at.is_none()),
    }))
}

mod trials;

pub(super) fn trial_access(caller: &Caller) -> AppResult<()> {
    caller.owner_only("Processing trials").map_err(|_| {
        AppError::Forbidden("Only an owner can start or review a processing trial.".into())
    })
}

/// Removing a closed run's files is the owner's.
fn files_access(caller: &Caller, run: &Run) -> AppResult<()> {
    if run.trial {
        return trial_access(caller);
    }
    caller.owner_only("Removing a run's files")
}

fn trial_for(p: &Planned) -> Option<&catalog_store::TrialSource> {
    let plan = p.plan.as_ref()?;
    p.trial_source.as_ref().filter(|_| {
        p.view.can_run
            && p.view.enqueue
            && (plan.native || plan.runner)
            && plan.output.to != singularr_core::flow::To::CheckOnly
            && runs::placement_plan_issue(plan).is_none()
    })
}

/// A problem document with members of its own beside the usual ones.
fn problem_with(
    status: StatusCode,
    code: &str,
    title: &str,
    detail: &str,
    extra: &[(&str, Value)],
) -> Response {
    let p = super::processing::titled(status, code, title, detail);
    let mut body = serde_json::to_value(&p).unwrap_or(Value::Null);
    for (k, v) in extra {
        body[*k] = v.clone();
    }
    (
        status,
        [(axum::http::header::CONTENT_TYPE, "application/problem+json")],
        Json(body),
    )
        .into_response()
}

fn deps(state: &AppState) -> RunsDeps {
    RunsDeps {
        pool: state.pool.clone(),
        journal: state.journal.clone(),
        engines: state.engines.clone(),
        settings: state.settings.clone(),
        flows: state.config.flows_path.clone(),
        sync: state.config.sync.enabled,
    }
}

/// Before creating work, check the external changes implied by the resolved output
/// ([`runs::handback_acts`]; a rule's run in a key's name asks the same, `triggers::key_held`).
fn handback_grants(caller: &Caller, plan: &Plan, manager: Option<&Value>) -> AppResult<()> {
    for need in runs::handback_acts(plan, manager).map_err(AppError::bad_request)? {
        caller.may(need)?;
    }
    Ok(())
}

/// `POST /api/v1/processing/runs` for the controller's worker: a run of an applied flow, queued
/// in the `hand` class. The owner's, or a key's whose `processing` grant covers Singularr's
/// `runs`: the acts the run makes (the hand-off to Tdarr, the hand-back to the manager) are the
/// run's, each held to its integration's access.
pub(super) async fn start(
    state: &AppState,
    caller: &Caller,
    body: &SendRequest,
    processor: Arc<dyn Processor>,
) -> AppResult<Response> {
    caller.may(Need::change(Area::Processing, "runs"))?;
    if !state.config.sync.enabled {
        return Ok(problem(
            StatusCode::CONFLICT,
            "singularr.conflict",
            "Not started",
            format!("{}.", crate::processing::sends::SYNC_IS_OFF),
        ));
    }
    let chosen = chosen_of(&body.settings);
    let p = planned(
        state,
        processor.id(),
        &body.title,
        &body.file,
        body.copy_id,
        &body.flow,
        &chosen,
    )
    .await?;
    if let (Some((status, code)), Some(why)) = (p.refusal, p.view.why.clone()) {
        let mut extra = vec![("plan", serde_json::to_value(&p.view).unwrap_or(Value::Null))];
        if let Some((run, service)) = &p.held {
            extra.push(("run", json!(run)));
            extra.push(("service", json!(service)));
        }
        return Ok(problem_with(status, code, "Not started", &why, &extra));
    }
    let (Some(plan), Some(flow), Some(version), Some(root)) =
        (&p.plan, &p.flow, p.version, &p.root)
    else {
        return Err(AppError::Internal(
            "a plan that runs lacks its parts".to_string(),
        ));
    };
    caller.may(Need::act(
        Area::Processing,
        processor.id(),
        crate::processing::controller_acts::ENQUEUE,
    ))?;
    let trial = if body.trial {
        Some(trial_for(&p).ok_or_else(|| AppError::bad_request(
            "Choose one unambiguous file and an applied native conversion with verification and permission to enqueue.",
        ))?)
    } else {
        handback_grants(caller, plan, p.manager.as_ref())?;
        None
    };
    let actor = caller.actor();
    let chosen_value = serde_json::to_value(&chosen).unwrap_or(Value::Null);
    let started = runs::start(
        &state.pool,
        &state.journal,
        &Ask {
            service: processor.id(),
            flow_key: &flow.key,
            flow_name: &flow.name,
            flow_version: version,
            steps_hash: &flow.steps_hash(),
            class: runs::HAND,
            trial,
            plan,
            chosen: &chosen_value,
            source_path: &p.source_path,
            source_size: p.source_size,
            planned_print: p.planned_print.as_deref(),
            root,
            title_id: Some(p.title_id),
            season: p.season,
            episode: p.episode,
            manager: p.manager.clone(),
            original_language: p.language_code,
            actor: &actor,
        },
    )
    .await?;
    match started {
        Started::SourceChanged => Ok(problem(
            StatusCode::CONFLICT,
            "singularr.conflict",
            "Source changed or unreadable",
            "Refresh the library file and review a new plan.",
        )),
        Started::GraphChanged => Ok(problem(
            StatusCode::CONFLICT,
            "singularr.conflict",
            "Not started",
            "The applied health flow changed. Review its Tdarr tab.",
        )),
        Started::Queued(run) => Ok((
            StatusCode::CREATED,
            Json(super::processing::StartAnswer::Controller(Box::new(
                super::processing::ControllerStart {
                    run: ControllerRunView::of(&run),
                    plan: p.view,
                },
            ))),
        )
            .into_response()),
        Started::Held { run, by } => Ok(problem_with(
            StatusCode::CONFLICT,
            "singularr.already_staged",
            "Not started",
            "The file has an open run",
            &[("run", json!(run)), ("service", json!(by))],
        )),
    }
}

/// What starts the runs of the processing rules that name Singularr's flows: the flow's standing,
/// and each file's plan made as Process makes it ([`plan_read`]), of the copy the rule matched
/// ([`read_copy`]), on the worker the flow was last applied to, with no settings chosen.
pub struct RuleStarter(pub AppState);

impl RuleStarter {
    /// The run of a file read once through one flow that is ready.
    async fn plan(&self, title: &str, read: &FileRead, flow: &Ready) -> Result<Prepared, String> {
        let state = &self.0;
        if state.engines.processor(&flow.worker).is_none() {
            return Err(format!("No worker {}", flow.worker));
        }
        let p = plan_read(state, &flow.worker, title, read, &flow.key, &Chosen::new())
            .await
            .map_err(|e| e.to_string())?;
        if let Some(why) = p.view.why.clone() {
            return Err(why);
        }
        let (Some(plan), Some(found), Some(version), Some(root)) =
            (p.plan, p.flow, p.version, p.root)
        else {
            return Err(triggers::NOT_STARTED.to_string());
        };
        // The flow as it is in force now: a version other than the one ready is a change since.
        if version != flow.version {
            return Err(NOT_RECORDED.to_string());
        }
        Ok(Prepared {
            worker: flow.worker.clone(),
            flow_key: found.key.clone(),
            flow_name: found.name.clone(),
            flow_version: version,
            steps_hash: found.steps_hash(),
            plan,
            source_path: p.source_path,
            source_size: p.source_size,
            planned_print: p.planned_print,
            root,
            title_id: Some(p.title_id),
            season: p.season,
            episode: p.episode,
            manager: p.manager,
            original_language: p.language_code,
        })
    }
}

#[async_trait]
impl Starter for RuleStarter {
    async fn ready(&self, key: &str) -> Result<Ready, String> {
        let state = &self.0;
        // The processing setup in force, as Process reads it ([`installed`]).
        let folder = crate::processing::flows::setup(
            state.config.flows_path.as_deref(),
            &state.settings,
            false,
        )
        .await;
        let origin = crate::processing::flows::origin(&state.settings);
        triggers::ready(&state.pool, origin, Some(&*folder), &state.engines, key)
            .await
            .unwrap_or_else(|e| Err(e.to_string()))
    }

    async fn prepare(&self, file: &RuleFile, flows: &[&Ready]) -> Vec<Result<Prepared, String>> {
        let every = |why: String| -> Vec<Result<Prepared, String>> {
            flows.iter().map(|_| Err(why.clone())).collect()
        };
        let Some(title) = file
            .title
            .tmdb_id
            .and_then(|tmdb| super::pages::labels::title_id(&file.title.kind, Some(tmdb)))
        else {
            return every("No TMDB id".to_string());
        };
        let Some(path) = file.path.clone() else {
            return every("No file path".to_string());
        };
        // The copy the rule matched, at its own path: never another copy of the same name.
        let read = match read_copy(&self.0, file.title.clone(), file.copy, path, true).await {
            Ok(read) => read,
            Err(e) => return every(e.to_string()),
        };
        let mut out = Vec::with_capacity(flows.len());
        for flow in flows {
            out.push(self.plan(&title, &read, flow).await);
        }
        out
    }
}

/// Plan a manual run. The title and file name must identify a single library file.
/// If several files match or the file changes during planning, review the copies and try again.
#[utoipa::path(post, path = "/api/v1/processing/plans", tag = "processing", request_body = PlanRequest,
    responses((status = 200, body = PlanView), (status = 400, body = ProblemDoc),
        (status = 404, description = "No such title, file, flow or worker", body = ProblemDoc),
        (status = 401, body = ProblemDoc)))]
async fn processing_plan(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiJson(body): ApiJson<PlanRequest>,
) -> ApiResult<PlanView> {
    let processor = controller_worker(&state, body.service.as_deref())?;
    let mut p = planned(
        &state,
        processor.id(),
        &body.title,
        &body.file,
        body.copy_id,
        &body.flow,
        &chosen_of(&body.settings),
    )
    .await?;
    p.view.can_trial =
        state.config.sync.enabled && trial_access(&caller).is_ok() && trial_for(&p).is_some();
    Ok(Json(p.view))
}

/// One class of the queue.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct QueueClass {
    /// `hand`, `rule` or `batch`.
    pub class: String,
    pub limit: u64,
    pub paused: bool,
    /// Its runs Tdarr holds now: staged, waiting, working.
    pub in_tdarr: usize,
    /// Its runs that wait in Singularr's queue, the first to go first.
    pub queued: Vec<ControllerRunView>,
    /// Its runs in Tdarr, the oldest first.
    pub running: Vec<ControllerRunView>,
}

/// `GET /api/v1/processing/queue`.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct QueueView {
    pub settings: QueueSettings,
    /// The limit in all in force: the setting, else the node's workers plus one.
    pub in_all: u64,
    /// The node's transcode workers, as Tdarr last said. Null when it did not answer.
    pub workers: Option<u64>,
    pub classes: Vec<QueueClass>,
    /// Runs whose output is handed back.
    pub handing_back: Vec<ControllerRunView>,
    /// A flow is applied to the worker: the queue can take runs.
    pub applied: bool,
    /// The originals the placement worker keeps for replaced files.
    pub retained: RetainedView,
    /// The outputs failed, refused and canceled runs keep in their run folders.
    pub kept: KeptView,
}

/// The outputs failed, refused and canceled runs keep: how many runs and their bytes. None of
/// them is released by a timer.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct KeptView {
    pub runs: i64,
    pub bytes: i64,
}

/// The originals the placement worker keeps: how many, their bytes, and how long each is kept
/// once the manager confirmed its replacement (`jobs.processing.keepOriginals`, seconds; 0: until
/// a time is set).
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RetainedView {
    pub files: i64,
    pub bytes: i64,
    pub keep: u64,
}

async fn queue(state: &AppState, caller: &Caller) -> AppResult<QueueView> {
    let q = QueueSettings::of(&state.settings);
    let mut open = store::controller_open(&state.pool).await?;
    if !caller.full() {
        open.retain(|r| !r.recording);
    }
    let workers = match controller_worker(state, None) {
        Ok(p) if state.config.sync.enabled => p.status().await.ok().map(|s| {
            s.nodes
                .unwrap_or_default()
                .iter()
                .map(|n| (n.limits.transcode_gpu + n.limits.transcode_cpu).max(0) as u64)
                .sum::<u64>()
        }),
        _ => None,
    };
    let classes = runs::CLASSES
        .iter()
        .map(|class| {
            let of: Vec<&Run> = open
                .iter()
                .filter(|r| r.class.as_deref() == Some(*class))
                .collect();
            let running: Vec<ControllerRunView> = of
                .iter()
                .filter(|r| {
                    crate::processing::model::IN_TDARR.contains(&r.state.as_str())
                        && !runs::held_for_flow(r)
                })
                .map(|r| ControllerRunView::of(r))
                .collect();
            QueueClass {
                class: class.to_string(),
                limit: q.limit(class),
                paused: q.paused(class),
                in_tdarr: running.len(),
                queued: of
                    .iter()
                    .filter(|r| {
                        r.state == crate::processing::model::QUEUED || runs::held_for_flow(r)
                    })
                    .map(|r| ControllerRunView::of(r))
                    .collect(),
                running,
            }
        })
        .collect();
    let worker = controller_worker(state, None)
        .ok()
        .map(|p| p.id().to_string());
    let applied = store::last_applies(&state.pool)
        .await?
        .iter()
        .any(|a| Some(&a.integration) == worker.as_ref());
    let (files, bytes) = store::retained_space(&state.pool).await?;
    let (kept_runs, kept_bytes) = store::kept_outputs(&state.pool).await?;
    let keep = state
        .settings
        .value(crate::processing::handback::KEEP_ORIGINALS)
        .as_u64()
        .unwrap_or(0);
    Ok(QueueView {
        applied,
        retained: RetainedView { files, bytes, keep },
        kept: KeptView {
            runs: kept_runs,
            bytes: kept_bytes,
        },
        in_all: q.in_all(workers.unwrap_or(1)),
        settings: q,
        workers,
        classes,
        handing_back: open
            .iter()
            .filter(|r| r.state == crate::processing::model::HANDING_BACK)
            .map(ControllerRunView::of)
            .collect(),
    })
}

/// The queue by class: each class's limit and pause, its runs in Tdarr and the ones that wait.
#[utoipa::path(get, path = "/api/v1/processing/queue", tag = "processing",
    responses((status = 200, body = QueueView), (status = 401, body = ProblemDoc)))]
async fn processing_queue(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> ApiResult<QueueView> {
    Ok(Json(queue(&state, &caller).await?))
}

/// `PATCH /api/v1/processing/queue`: the limits and the pauses to change.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct QueuePatch {
    #[serde(default)]
    pub limits: Option<QueueLimits>,
    #[serde(default)]
    pub paused: Option<QueuePaused>,
}

#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct QueueLimits {
    pub hand: Option<u64>,
    pub rule: Option<u64>,
    pub batch: Option<u64>,
    /// 0: the node's workers plus one.
    pub all: Option<u64>,
}

#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct QueuePaused {
    pub all: Option<bool>,
    pub hand: Option<bool>,
    pub rule: Option<bool>,
    pub batch: Option<bool>,
}

/// Change the queue's limits and pauses: settings of the installation, each a `setting_changed`
/// event.
#[utoipa::path(patch, path = "/api/v1/processing/queue", tag = "processing", request_body = QueuePatch,
    responses((status = 200, body = QueueView), (status = 400, body = ProblemDoc),
        (status = 403, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn processing_queue_patch(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiJson(body): ApiJson<QueuePatch>,
) -> Result<Response, AppError> {
    let mut values = BTreeMap::new();
    if let Some(l) = &body.limits {
        for (key, v) in [
            (runs::LIMIT_HAND, l.hand),
            (runs::LIMIT_RULE, l.rule),
            (runs::LIMIT_BATCH, l.batch),
            (runs::LIMIT_ALL, l.all),
        ] {
            if let Some(v) = v {
                values.insert(key.to_string(), json!(v));
            }
        }
    }
    if let Some(p) = &body.paused {
        for (key, v) in [
            (runs::PAUSED, p.all),
            (runs::PAUSED_HAND, p.hand),
            (runs::PAUSED_RULE, p.rule),
            (runs::PAUSED_BATCH, p.batch),
        ] {
            if let Some(v) = v {
                values.insert(key.to_string(), json!(v));
            }
        }
    }
    if values.is_empty() {
        return Err(AppError::bad_request(
            "Nothing to change: `limits` or `paused`.",
        ));
    }
    let patch = crate::settings::model::SettingsPatch {
        values,
        scope: Some(crate::settings::INSTANCE.to_string()),
    };
    match state
        .settings
        .patch(&state.pool, &state.journal, &caller, &patch)
        .await
    {
        Ok(_) => Ok(Json(queue(&state, &caller).await?).into_response()),
        Err(crate::settings::PatchError::Forbidden(why)) => Err(AppError::Forbidden(why)),
        Err(crate::settings::PatchError::Refused(errors)) => Err(AppError::bad_request(
            errors
                .into_iter()
                .map(|(k, v)| format!("{k}: {v}"))
                .collect::<Vec<_>>()
                .join("; "),
        )),
        Err(crate::settings::PatchError::Db(e)) => Err(e.into()),
    }
}

fn refused(e: RetryError) -> Result<Response, AppError> {
    match e {
        RetryError::Refused(Refused::NotFound(id)) => Err(AppError::not_found(format!(
            "There is no run `{id}` of the controller."
        ))),
        RetryError::Refused(Refused::ReadOnly(why)) => Ok(not_allowed(why)),
        RetryError::Refused(Refused::NotNow(why)) => Ok(problem(
            StatusCode::CONFLICT,
            "singularr.conflict",
            "Not now",
            why,
        )),
        RetryError::Db(e) => Err(e.into()),
        // The error names a host, a status or a path: it goes to the log, the answer says it
        // short.
        RetryError::Engine(e) => {
            tracing::warn!(error = %e, "the worker could not be read for a run's change");
            Err(AppError::Upstream(
                "Could not reach the worker.".to_string(),
            ))
        }
    }
}

/// A retry checks the title's current protection even when the earlier run predates it.
/// A trial can only retry a failed verification, using the retained output.
/// For a normal worker failure the run is queued again in its class, and once the queue admits it Tdarr's
/// record of its file is removed and the run handed over again (the toolkit skips the steps done).
#[utoipa::path(post, path = "/api/v1/processing/runs/{id}/retry", tag = "processing",
    params(("id" = String, Path, description = "The run's id")),
    responses((status = 200, body = ControllerRunView),
        (status = 403, description = "The title is protected, the key lacks a required grant or record removal is read-only", body = ProblemDoc),
        (status = 404, body = ProblemDoc), (status = 409, description = "The run did not fail, or its file has an open run", body = ProblemDoc),
        (status = 401, body = ProblemDoc)))]
async fn processing_retry(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
) -> Result<Response, AppError> {
    let run = store::one(&state.pool, &id)
        .await?
        .filter(|run| run.controller)
        .ok_or_else(|| AppError::not_found(format!("There is no run `{id}`.")))?;
    if run.trial {
        trial_access(&caller)?;
    }
    if run.recording {
        caller.owner_only("Managing a recording run")?;
    }
    if !caller.full() {
        retry_worker_grants(&caller, &run)?;
        let stored = store::papers(&state.pool, &id).await?.and_then(|p| p.plan);
        retry_plan_grants(&caller, stored.as_ref())?;
    }
    // A hand-back's retry reads the manager alone: a worker that is not configured stops only a
    // retry in Tdarr.
    let processor = controller_worker(&state, Some(&run.integration)).ok();
    match runs::retry(&deps(&state), processor.as_ref(), &id, &caller.actor()).await {
        Ok(run) => Ok(Json(ControllerRunView::of(&run)).into_response()),
        Err(e) => refused(e),
    }
}

/// Cancel an open run, a run handing back included. An act of the run on its way settles first,
/// and the run closes canceled then. A worker on it: Tdarr's `cancel` act, and the run closes
/// canceled once the worker left it. Else canceled and closed now.
#[utoipa::path(post, path = "/api/v1/processing/runs/{id}/cancel", tag = "processing",
    params(("id" = String, Path, description = "The run's id")),
    responses((status = 200, body = ControllerRunView),
        (status = 403, description = "A key without the grant, or `singularr.not_allowed`: Tdarr's cancel is read-only", body = ProblemDoc),
        (status = 404, body = ProblemDoc), (status = 409, description = "The run is closed", body = ProblemDoc),
        (status = 502, description = "The worker did not answer", body = ProblemDoc),
        (status = 401, body = ProblemDoc)))]
async fn processing_cancel(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
) -> Result<Response, AppError> {
    let run = store::one(&state.pool, &id)
        .await?
        .ok_or_else(|| AppError::not_found(format!("There is no run `{id}`.")))?;
    if run.trial {
        trial_access(&caller)?;
    }
    if run.recording {
        caller.owner_only("Managing a recording run")?;
    }
    caller.may(Need::act(
        Area::Processing,
        &run.integration,
        crate::processing::worker_acts::CANCEL,
    ))?;
    let processor = controller_worker(&state, Some(&run.integration))?;
    match runs::cancel(&deps(&state), &processor, &id, &caller.actor()).await {
        Ok(run) => Ok(Json(ControllerRunView::of(&run)).into_response()),
        Err(e) => refused(e),
    }
}

/// Remove the files of a closed trial, or of a run that failed, was refused or was canceled: its run
/// folder with the output, and the worker's record of the queued file. The run stays, with what was
/// measured, and cannot be retried. The library's file is never touched.
#[utoipa::path(post, path = "/api/v1/processing/runs/{id}/remove-files", tag = "processing",
    params(("id" = String, Path, description = "The run's id")),
    responses((status = 200, body = ControllerRunView),
        (status = 403, description = "Not the owner", body = ProblemDoc),
        (status = 404, body = ProblemDoc), (status = 409, description = "Still running or placing, or removed before", body = ProblemDoc),
        (status = 401, body = ProblemDoc)))]
async fn processing_remove_files(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
) -> Result<Response, AppError> {
    let run = store::one(&state.pool, &id)
        .await?
        .ok_or_else(|| AppError::not_found(format!("There is no run `{id}`.")))?;
    files_access(&caller, &run)?;
    match runs::remove_files(&deps(&state), &id, &caller.actor()).await {
        Ok(run) => Ok(Json(ControllerRunView::of(&run)).into_response()),
        Err(e) => refused(e),
    }
}

/// The controller's run routes, relative to `/api/v1`. `POST /processing/runs` is the processing
/// routes' own, and hands a run of the controller's worker to [`start`].
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/processing/plans", post(processing_plan))
        .route(
            "/processing/queue",
            get(processing_queue).patch(processing_queue_patch),
        )
        .route("/processing/runs/{id}/retry", post(processing_retry))
        .route("/processing/runs/{id}/cancel", post(processing_cancel))
        .route(
            "/processing/runs/{id}/remove-files",
            post(processing_remove_files),
        )
}

#[derive(OpenApi)]
#[openapi(paths(
    processing_plan,
    processing_queue,
    processing_queue_patch,
    processing_retry,
    processing_cancel,
    processing_remove_files
))]
struct RunsDoc;

/// These routes' part of the OpenAPI document.
pub fn openapi() -> utoipa::openapi::OpenApi {
    RunsDoc::openapi()
}

#[cfg(test)]
mod grants_tests {
    use super::*;
    use crate::core::model::Grant;

    #[test]
    fn stock_health_checks_accept_episode_files_that_a_range_cannot_name() {
        use singularr_core::flow::To;
        for (spans_seasons, numbers) in [(false, [1, 3]), (true, [1, 1])] {
            assert!(super::episode_name_issue(To::CheckOnly, spans_seasons, &numbers).is_none());
            assert!(super::episode_name_issue(To::Manager, spans_seasons, &numbers).is_some());
        }
    }

    #[test]
    fn a_manager_output_checks_the_import_and_optional_profile_change() {
        let plan: Plan =
            serde_json::from_value(json!({"fits":true,"outcome":"run","checks":[],"steps":[],
            "output":{"to":"manager","after":[{"profile":"Archive"}]}}))
            .unwrap();
        let caller = |actions: &[&str]| Caller::Key {
            id: 1,
            name: "Worker".into(),
            grants: vec![Grant::only(Area::Processing, &[("movies", actions)])],
        };
        let manager = json!({"integration":"movies","type":"radarr"});
        assert!(handback_grants(&caller(&["enqueue"]), &plan, Some(&manager)).is_err());
        assert!(handback_grants(&caller(&["import-file"]), &plan, Some(&manager)).is_err());
        assert!(handback_grants(&caller(&["import-file", "edit"]), &plan, Some(&manager)).is_ok());
        assert_eq!(runs::requester(Some("hand"), Some("key:1:private")), "key");
        assert_eq!(runs::requester(Some("hand"), Some("user:private")), "owner");
    }

    /// An output placed in place or into a folder replaces or moves the manager's file: the key
    /// needs the manager's `import-file` as an import does (r4 finding 11).
    #[test]
    fn an_in_place_or_folder_output_needs_the_manager_s_import_grant() {
        let caller = |actions: &[&str]| Caller::Key {
            id: 1,
            name: "Worker".into(),
            grants: vec![Grant::only(Area::Processing, &[("movies", actions)])],
        };
        let manager = json!({"integration":"movies","type":"radarr"});
        for output in [
            json!({"to":"in_place"}),
            json!({"to":"folder","folder":"/media/export"}),
        ] {
            let plan: Plan = serde_json::from_value(
                json!({"fits":true,"outcome":"run","checks":[],"steps":[],"output":output}),
            )
            .unwrap();
            assert!(handback_grants(&caller(&["enqueue"]), &plan, Some(&manager)).is_err());
            assert!(handback_grants(&caller(&["import-file"]), &plan, Some(&manager)).is_ok());
            assert!(handback_grants(&caller(&["import-file"]), &plan, None).is_err());
        }
    }
}

#[cfg(test)]
mod native_tests {
    use super::*;

    fn in_force(flow: Value) -> flows::InForce {
        flows::InForce {
            flow: Flow::from_json(flow).expect("reads"),
            version: Some(3),
            stored: None,
            file: None,
        }
    }

    /// Finding 5 of review 1: a flow whose stored version fails the checks a save holds it to is
    /// one option, not runnable, with words that name it; a flow that passes plans as ever.
    #[test]
    fn a_stored_flow_that_fails_its_checks_is_an_option_that_cannot_run() {
        let old = in_force(
            json!({"key": "old", "name": "Old", "output": {"to": "manager"},
            "steps": [{"kind": "audio", "codec": "copy", "languages": {"original_and": ["english"]}}]}),
        );
        let refused = *planned_or_refused(&old, &Facts::default()).unwrap_err();
        assert_eq!(refused.flow, "old");
        assert_eq!(refused.reason.as_deref(), Some("flow_refused"));
        assert_eq!(refused.would_send, Some(false));
        assert!(!refused.fits);
        let why = refused.why.clone().unwrap_or_default();
        assert!(
            why.starts_with("The flow Old's setting `languages`"),
            "{why}"
        );
        assert_eq!(refused.version, Some(3));
        let fine = in_force(
            json!({"key": "fine", "name": "Fine", "output": {"to": "manager"},
            "steps": [{"kind": "video", "codec": "hevc", "quality": {"cq": 22}}]}),
        );
        assert!(planned_or_refused(&fine, &Facts::default()).is_ok());
    }

    #[test]
    fn a_previous_apply_does_not_cover_lost_or_newly_chosen_capabilities() {
        let flow = in_force(
            json!({"key": "audio", "name": "Audio", "output": {"to":"manager"},
            "steps": [{"kind":"audio", "codec":"opus"}]}),
        )
        .flow;
        let at = singularr_core::flow::Installation {
            runner: singularr_core::flow::StepRunner::Steps,
            ..Default::default()
        };
        let worker = at.runner.speech();
        let absent = singularr_core::flow::Installation::default();
        let plan = flow_run::plan(&flow, &Facts::default(), &Chosen::new()).unwrap();
        assert!(worker_refusal(&plan, worker, at.toolkit, flow.draft(&at).as_ref()).is_none());
        let lost = worker_refusal(
            &plan,
            absent.runner.speech(),
            absent.toolkit,
            flow.draft(&absent).as_ref(),
        )
        .unwrap();
        assert_eq!(lost.1, singularr_core::flow::NEEDS_RUNNER);
        let chosen = Chosen::from([(
            "audio".to_string(),
            json!({"asr":true}).as_object().unwrap().clone(),
        )]);
        let spoken = flow_run::plan(&flow, &Facts::default(), &chosen).unwrap();
        let problem = worker_refusal(&spoken, worker, false, None).unwrap();
        assert!(problem.1.contains("Whisper"));
        assert!(worker_refusal(&spoken, true, true, None).is_none());
        let mut copy = plan.clone();
        copy.steps
            .iter_mut()
            .find(|s| s.kind == StepKind::Audio)
            .unwrap()
            .settings =
            json!({"codec":"copy","compat":{"codec":"aac","channels":"2.0","kbps":192}});
        assert!(
            worker_refusal(&copy, true, true, None)
                .unwrap()
                .1
                .contains("compatibility")
        );
        assert!(worker_refusal(&copy, false, false, None).is_none());
    }

    /// Finding 6 of review 1: a run of a flow applied in the native form takes no chosen
    /// settings, and its options offer no audio choice; any other flow keeps both.
    #[test]
    fn a_native_run_takes_no_chosen_settings_and_offers_no_audio_choice() {
        let chosen = Chosen::from([(
            "audio".to_string(),
            json!({"commentary": "keep"}).as_object().unwrap().clone(),
        )]);
        assert_eq!(chosen_refused(true, &chosen), Some(NATIVE_CHOSEN));
        assert_eq!(chosen_refused(false, &chosen), None);
        assert_eq!(chosen_refused(true, &Chosen::new()), None);
        let flow = Flow::from_json(json!({"key": "a", "name": "A", "output": {"to": "manager"},
            "steps": [{"kind": "audio", "codec": "copy", "lossless": "drop"}]}))
        .unwrap();
        let plan = flow_run::plan(&flow, &Facts::default(), &Chosen::new()).unwrap();
        assert!(audio_choice(&plan, false).is_some());
        assert!(audio_choice(&plan, true).is_none());
    }
}
