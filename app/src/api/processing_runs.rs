//! The `/api/v1` routes of the processing controller's runs (`docs/processing-controller.md`,
//! sections 8, 15 and 16, part P4).
//!
//! - `POST /processing/plans`: what a run of one file of a title through one flow would do, from
//!   the file's probe (the image's ffprobe over the read-only mount), the title and the settings
//!   chosen. Nothing is written.
//! - `POST /processing/runs` with the controller's worker as `service` starts a run of a flow
//!   applied to it: the owner's alone. The plan is made again there, and a file it does not run
//!   (the flow does not apply, a check skips or stops it, the file is not readable) starts none.
//! - `GET /processing/queue` shows the queue by class with its limits and pauses; `PATCH` changes
//!   them (they are settings: the owner's, with the `settings` scope).
//! - `POST /processing/runs/{id}/retry` and `/cancel` (the owner's) retry a failed run and cancel
//!   an open one before its hand-back.
//! - A run's detail (`GET /processing/runs/{id}`) carries its plan, its steps with their evidence
//!   and its result ([`detail`]).

use super::processing::{SendRequest, not_allowed, problem, title_file};
use super::routes::{ApiJson, ApiPath};
use super::state::AppState;
use crate::catalog::store as catalog_store;
use crate::core::auth::Caller;
use crate::core::error::{AppError, AppResult};
use crate::core::schema::ProblemDoc;
use crate::engines::Processor;
use crate::processing::controller::{Documents, WORKER};
use crate::processing::flows;
use crate::processing::model::{Run, file_name};
use crate::processing::runs::{self, Ask, QueueSettings, Refused, RetryError, RunsDeps, Started};
use crate::processing::store;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use singularr_core::flow::compile::Root;
use singularr_core::flow::run::{self as flow_run, Chosen, Facts, Plan};
use singularr_core::flow::{Flow, Kind};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use utoipa::{OpenApi, ToSchema};

type ApiResult<T> = Result<Json<T>, AppError>;

/// `POST /api/v1/processing/plans`: one file of a title, a flow, the settings chosen.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PlanRequest {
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
    view: PlanView,
    plan: Option<Plan>,
    flow: Option<Flow>,
    version: Option<i32>,
    root: Option<Root>,
    source_path: String,
    source_size: i64,
    title_id: i64,
    season: Option<i32>,
    episode: Option<i32>,
    manager: Option<Value>,
    language_code: Option<&'static str>,
    /// The code of the problem a start answers with when the plan does not run.
    refusal: Option<(StatusCode, &'static str)>,
    /// The open run a bridge holds the file with, by its run id and its service.
    held: Option<(Option<String>, String)>,
}

/// The worker the controller writes to: the one asked for, else the first Tdarr.
fn controller_worker(state: &AppState, asked: Option<&str>) -> AppResult<Arc<dyn Processor>> {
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

/// The plan of one file through one flow, with what a start needs.
async fn planned(
    state: &AppState,
    service: &str,
    title: &str,
    file: &str,
    key: &str,
    chosen: &Chosen,
) -> AppResult<Planned> {
    let (title_ref, held, path) = title_file(state, title.trim(), file.trim()).await?;
    let copy_id = held.copy_id.ok_or_else(|| {
        AppError::bad_request("The file is no manager's: folder libraries come later.")
    })?;
    let copy = catalog_store::copy(&state.pool, copy_id)
        .await?
        .ok_or_else(|| AppError::not_found("The file is no longer in the library."))?;
    let rule = catalog_store::rule_files(&state.pool, Some(&[copy_id]))
        .await?
        .into_iter()
        .next();
    // The flow in force, and its last apply to this worker.
    let folder = match state.config.flows_path.as_deref() {
        Some(p) => Some(flows::folder(p, false).await),
        None => None,
    };
    let all_flows = flows::in_force(
        &state.pool,
        flows::origin(&state.settings),
        folder.as_deref(),
    )
    .await?;
    // The groups the flows write: a source of one of them has no group of its own to keep.
    let own = crate::processing::handback::own_groups(all_flows.iter().map(|f| &f.flow));
    let in_force = all_flows
        .into_iter()
        .find(|f| f.flow.key == key.trim())
        .ok_or_else(|| AppError::not_found(format!("There is no flow `{}`.", key.trim())))?;
    let flow = in_force.flow.clone();
    let apply = store::last_apply(&state.pool, &flow.key)
        .await?
        .filter(|a| a.integration == service);
    let applied_hash = match &apply {
        Some(a) => store::flow_versions(&state.pool, &flow.key)
            .await?
            .into_iter()
            .find(|v| v.version == a.version)
            .map(|v| v.steps_hash),
        None => None,
    };
    let controller = folder.as_ref().and_then(|f| f.controller.clone());
    let roots = controller
        .as_ref()
        .map(|c| c.roots.clone())
        .unwrap_or_default();
    let ids: Vec<String> = roots.iter().map(|r| r.id.clone()).collect();
    let served: Vec<String> = flow.served_roots(&ids).into_iter().cloned().collect();
    // A root on the file's own dataset: the hand-back is a rename.
    let root = runs::root_for(&path, &roots, &served, |r| {
        runs::same_dataset(Path::new(&path), Path::new(&r.path))
    })
    .cloned();
    let applied_roots = apply
        .as_ref()
        .map(|a| Documents::of_apply(a).roots())
        .unwrap_or_default();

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
        copy.size_bytes,
        &tags,
        original.as_deref(),
        &languages,
        media_info.as_ref(),
    );
    let kind = if title_ref.kind == "show" {
        Kind::Episode
    } else {
        Kind::Movie
    };
    let mut facts = Facts {
        name: name.clone(),
        release,
        ctx,
        library: Some(copy.library_id.clone()),
        manager: Some(copy.engine.clone()),
        container: Path::new(&name)
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase),
        kind: Some(kind),
        ..Facts::default()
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
    let probed = probe.is_some();
    let mut plan =
        flow_run::plan(&flow, &facts, chosen).map_err(|e| AppError::bad_request(e.to_string()))?;

    let integration = state.config.integration(&copy.engine);
    let manager_type = integration.map(|i| i.kind.as_str().to_string());
    let manager_name = integration.map(|i| i.name.clone());
    let manager_engine = state.engines.arr(&copy.engine).cloned();
    // An episode file's episodes as Sonarr maps the source file to them (its own ids), not as the
    // file's name lists them: the import names them (part P5). A file Sonarr maps to no episode
    // is not handed to it.
    let mut episode_map: Option<Result<Vec<crate::engines::ManagerEpisode>, String>> = None;
    if manager_type.as_deref() == Some("sonarr")
        && plan.output.to == singularr_core::flow::To::Manager
        && let Some(engine) = &manager_engine
    {
        episode_map = Some(
            match engine
                .episodes(copy.engine_title_id, copy.season_number)
                .await
            {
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
            },
        );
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
        _ => None,
    };
    let language_code = original.as_deref().and_then(flow_run::language_code);
    // The output's name and group: the manager's parse of each name tried against the source's
    // own score (part P5). A manager that does not answer leaves an output it imports unnamed.
    let editions = facts.release.editions.clone();
    let dynamic_range = media_info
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
        kind,
        title_id: Some(copy.engine_title_id),
        file_id: Some(copy.engine_file_id),
        file: &name,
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
        facts: &facts,
        probe: probe.as_ref(),
        language: language_code,
        own: &own,
    };
    let naming_failed = match crate::processing::handback::name_output(
        manager_engine.as_ref(),
        &flow,
        &plan,
        &source,
    )
    .await
    {
        Ok(naming) => {
            plan.output.name = naming
                .as_ref()
                .map(|n| n.name.clone())
                .filter(|n| !n.is_empty());
            plan.output.group = naming.as_ref().and_then(|n| n.group.clone());
            plan.output.naming = naming;
            false
        }
        Err(e) => {
            tracing::warn!(path = %path, error = %e, "a file's output could not be named");
            plan.output.to == singularr_core::flow::To::Manager
        }
    };
    let runtime = media_info
        .as_ref()
        .and_then(|m| m.get("runTime"))
        .and_then(Value::as_str)
        .and_then(|t| {
            let parts: Option<Vec<i64>> = t.split(':').map(|p| p.trim().parse().ok()).collect();
            parts
                .filter(|p| p.len() >= 2)
                .map(|p| p.iter().fold(0, |s, v| s * 60 + v))
        });

    // Why a run would not start, the first reason that holds.
    let not_applied =
        apply.is_none() || applied_hash.as_deref() != Some(flow.steps_hash().as_str());
    // A title its owner protects from a processing service is never sent (P6's protection takes
    // over from the tag).
    let protected = state
        .engines
        .processors
        .iter()
        .find_map(|p| super::processing::protected_by(p.as_ref(), &held));
    // A flow for some managers alone; an empty list takes folder libraries only.
    let manager_refused = flow
        .managers
        .as_ref()
        .is_some_and(|m| !m.iter().any(|id| id == &copy.engine));
    // A bridge's open job on the file, as its `GET /stage` says now: a file runs once at a time. A
    // bridge that does not answer leaves its runs as the table stores them (`runs::start`).
    let mut held_by: Option<(Option<String>, String)> = None;
    for bridge in state
        .engines
        .processors
        .iter()
        .filter(|b| b.role() == "bridge")
    {
        match bridge.options(&path).await {
            Ok(Some(found)) => {
                if let Some(job) = found
                    .flows
                    .iter()
                    .filter(|f| f.reason.as_deref() == Some("already_staged"))
                    .find_map(|f| f.job.clone())
                {
                    held_by = Some((
                        Some(crate::processing::model::run_id(bridge.id(), &job)),
                        bridge.id().to_string(),
                    ));
                    break;
                }
            }
            Ok(None) => {}
            Err(e) => {
                tracing::warn!(service = %bridge.id(), error = %e, "a bridge was not asked about a file to plan");
            }
        }
    }
    let (why, refusal): (Option<String>, Option<(StatusCode, &'static str)>) =
        if let Some(tag) = protected {
            (
                Some(super::processing::protected_words(tag)),
                Some((StatusCode::FORBIDDEN, "singularr.not_allowed")),
            )
        } else if held_by.is_some() {
            (
                Some("The file has an open run".to_string()),
                Some((StatusCode::CONFLICT, "singularr.already_staged")),
            )
        } else if manager_refused {
            (
                Some(format!("Does not apply: manager {}", copy.engine)),
                Some((StatusCode::UNPROCESSABLE_ENTITY, "singularr.refused")),
            )
        } else if in_force.version.is_none() {
            (
                Some("Not recorded".to_string()),
                Some((StatusCode::CONFLICT, "singularr.conflict")),
            )
        } else if not_applied {
            (
                Some("Needs Apply".to_string()),
                Some((StatusCode::CONFLICT, "singularr.conflict")),
            )
        } else if root.is_none()
            || root
                .as_ref()
                .is_some_and(|r| !applied_roots.contains(&r.id))
        {
            (
                Some("No queue root for this file".to_string()),
                Some((StatusCode::CONFLICT, "singularr.conflict")),
            )
        } else if !probed {
            (
                Some("File not readable".to_string()),
                Some((StatusCode::CONFLICT, "singularr.conflict")),
            )
        } else if naming_failed || episodes_unread {
            (
                Some(format!(
                    "Couldn't reach {}",
                    manager_name.as_deref().unwrap_or(&copy.engine)
                )),
                Some((StatusCode::CONFLICT, "singularr.conflict")),
            )
        } else if no_episodes {
            (
                Some(format!(
                    "No episodes in {}",
                    manager_name.as_deref().unwrap_or(&copy.engine)
                )),
                Some((StatusCode::CONFLICT, "singularr.conflict")),
            )
        } else if !plan.fits {
            let value = plan
                .applies
                .as_ref()
                .and_then(|a| a.value.as_str())
                .unwrap_or_default();
            (
                Some(format!("Does not apply: {value}")),
                Some((StatusCode::UNPROCESSABLE_ENTITY, "singularr.refused")),
            )
        } else if plan.outcome == flow_run::SKIP {
            (
                Some(format!(
                    "Not needed: {}",
                    plan.reason.clone().unwrap_or_default()
                )),
                Some((StatusCode::CONFLICT, "singularr.not_needed")),
            )
        } else if plan.outcome == flow_run::STOP {
            (
                Some(format!(
                    "Refused: {}",
                    plan.reason.clone().unwrap_or_default()
                )),
                Some((StatusCode::UNPROCESSABLE_ENTITY, "singularr.refused")),
            )
        } else {
            (None, None)
        };
    let view = PlanView {
        service: service.to_string(),
        file: PlanFile {
            name: name.clone(),
            path: path.clone(),
            size: copy.size_bytes,
        },
        flow: PlanFlow {
            key: flow.key.clone(),
            name: flow.name.clone(),
            version: in_force.version,
            steps_hash: flow.steps_hash(),
            applied: apply.as_ref().map(|a| a.version),
        },
        title: PlanTitle {
            id: title.trim().to_string(),
            name: title_ref.title.clone(),
            year: title_ref.year,
            manager: manager.clone(),
            original_language: original.clone(),
            language_code: language_code.map(str::to_string),
            runtime,
            protections: copy.protections.clone(),
        },
        root: root.as_ref().map(|r| r.id.clone()),
        library: root
            .as_ref()
            .map(|r| singularr_core::flow::compile::library_id(&flow.key, &r.id)),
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
        view,
        plan: Some(plan),
        flow: Some(flow),
        version: in_force.version,
        root,
        source_path: path,
        source_size: copy.size_bytes,
        title_id: copy.title_id,
        season,
        episode: episode_numbers.first().copied(),
        manager,
        language_code,
        refusal,
        held: held_by,
    })
}

fn chosen_of(settings: &Option<BTreeMap<String, Map<String, Value>>>) -> Chosen {
    settings.clone().unwrap_or_default()
}

/// What a run looks like in these routes' answers.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ControllerRunView {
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
    pub can_cancel: bool,
}

/// A controller run's detail. `None` for a service's run.
pub(super) async fn detail(state: &AppState, run: &Run) -> AppResult<Option<ControllerDetail>> {
    if !run.controller {
        return Ok(None);
    }
    let papers = store::papers(&state.pool, &run.id).await?;
    let steps = store::steps_of(&state.pool, &run.id).await?;
    let mut plan = papers.as_ref().and_then(|p| p.plan.clone());
    if let Some(Value::Object(map)) = plan.as_mut() {
        map.remove(runs::FRAME);
    }
    Ok(Some(ControllerDetail {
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
        can_retry: run.state == crate::processing::model::FAILED,
        // A run handing back can be canceled too: a hand-back that cannot go on.
        can_cancel: run.is_open(),
    }))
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

fn owner_only(caller: &Caller, what: &str) -> AppResult<()> {
    if matches!(caller, Caller::Owner { .. }) {
        Ok(())
    } else {
        Err(AppError::Forbidden(format!("Only the owner can {what}.")))
    }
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

/// `POST /api/v1/processing/runs` for the controller's worker: a run of an applied flow, queued
/// in the `hand` class.
pub(super) async fn start(
    state: &AppState,
    caller: &Caller,
    body: &SendRequest,
    processor: Arc<dyn Processor>,
) -> AppResult<Response> {
    owner_only(caller, "start runs")?;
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
            plan,
            chosen: &chosen_value,
            source_path: &p.source_path,
            source_size: p.source_size,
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
        Started::Queued(run) => Ok((
            StatusCode::CREATED,
            Json(json!({"run": ControllerRunView::of(&run), "plan": p.view})),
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

/// What a plan is asked with.
#[utoipa::path(post, path = "/api/v1/processing/plans", tag = "processing", request_body = PlanRequest,
    responses((status = 200, body = PlanView), (status = 400, body = ProblemDoc),
        (status = 404, description = "No such title, file, flow or worker", body = ProblemDoc),
        (status = 401, body = ProblemDoc)))]
async fn processing_plan(
    State(state): State<AppState>,
    ApiJson(body): ApiJson<PlanRequest>,
) -> ApiResult<PlanView> {
    let processor = controller_worker(&state, body.service.as_deref())?;
    let p = planned(
        &state,
        processor.id(),
        &body.title,
        &body.file,
        &body.flow,
        &chosen_of(&body.settings),
    )
    .await?;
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
}

async fn queue(state: &AppState) -> AppResult<QueueView> {
    let q = QueueSettings::of(&state.settings);
    let open = store::controller_open(&state.pool).await?;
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
                .filter(|r| crate::processing::model::IN_TDARR.contains(&r.state.as_str()))
                .map(|r| ControllerRunView::of(r))
                .collect();
            QueueClass {
                class: class.to_string(),
                limit: q.limit(class),
                paused: q.paused(class),
                in_tdarr: running.len(),
                queued: of
                    .iter()
                    .filter(|r| r.state == crate::processing::model::QUEUED)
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
    Ok(QueueView {
        applied,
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
async fn processing_queue(State(state): State<AppState>) -> ApiResult<QueueView> {
    Ok(Json(queue(&state).await?))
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
/// event. The owner's, with the `settings` scope.
#[utoipa::path(patch, path = "/api/v1/processing/queue", tag = "processing", request_body = QueuePatch,
    responses((status = 200, body = QueueView), (status = 400, body = ProblemDoc),
        (status = 403, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn processing_queue_patch(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiJson(body): ApiJson<QueuePatch>,
) -> Result<Response, AppError> {
    owner_only(&caller, "change the queue")?;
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
        Ok(_) => Ok(Json(queue(&state).await?).into_response()),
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

/// Retry a run that failed: it is queued again in its class, and once the queue admits it Tdarr's
/// record of its file is removed and the run handed over again (the toolkit skips the steps done).
/// The owner's.
#[utoipa::path(post, path = "/api/v1/processing/runs/{id}/retry", tag = "processing",
    params(("id" = String, Path, description = "The run's id")),
    responses((status = 200, body = ControllerRunView),
        (status = 403, description = "Not the owner, or `singularr.not_allowed`: Tdarr's record removal is read-only", body = ProblemDoc),
        (status = 404, body = ProblemDoc), (status = 409, description = "The run did not fail, or its file has an open run", body = ProblemDoc),
        (status = 401, body = ProblemDoc)))]
async fn processing_retry(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
) -> Result<Response, AppError> {
    owner_only(&caller, "retry runs")?;
    match runs::retry(&deps(&state), &id, &caller.actor()).await {
        Ok(run) => Ok(Json(ControllerRunView::of(&run)).into_response()),
        Err(e) => refused(e),
    }
}

/// Cancel an open run, a run handing back included. An act of the run on its way settles first,
/// and the run closes canceled then. A worker on it: Tdarr's `cancel` act, and the run closes
/// canceled once the worker left it. Else canceled and closed now. The owner's.
#[utoipa::path(post, path = "/api/v1/processing/runs/{id}/cancel", tag = "processing",
    params(("id" = String, Path, description = "The run's id")),
    responses((status = 200, body = ControllerRunView),
        (status = 403, description = "Not the owner, or `singularr.not_allowed`: Tdarr's cancel is read-only", body = ProblemDoc),
        (status = 404, body = ProblemDoc), (status = 409, description = "The run is closed", body = ProblemDoc),
        (status = 502, description = "The worker did not answer", body = ProblemDoc),
        (status = 401, body = ProblemDoc)))]
async fn processing_cancel(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
) -> Result<Response, AppError> {
    owner_only(&caller, "cancel runs")?;
    let run = store::one(&state.pool, &id)
        .await?
        .ok_or_else(|| AppError::not_found(format!("There is no run `{id}`.")))?;
    let processor = controller_worker(&state, Some(&run.integration))?;
    match runs::cancel(&deps(&state), &processor, &id, &caller.actor()).await {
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
}

#[derive(OpenApi)]
#[openapi(paths(
    processing_plan,
    processing_queue,
    processing_queue_patch,
    processing_retry,
    processing_cancel
))]
struct RunsDoc;

/// These routes' part of the OpenAPI document.
pub fn openapi() -> utoipa::openapi::OpenApi {
    RunsDoc::openapi()
}
