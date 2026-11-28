//! The `/api/v1/processing/flows` routes: the processing controller's flows
//! (`docs/processing-controller.md`, section 15), their versions, a flow as a file, what the
//! compiler writes for Tdarr beside what Tdarr holds, and the parity with the worker flows a
//! flow replaces.
//!
//! Reading needs a caller with `read`. Saving a flow and importing are the owner's alone, each a
//! new version with a `processing_flow_saved` event. While the flows folder is the source
//! (`system.flowsSource`), the flows are read-only: Import reads the folder's files in as the
//! next versions and makes the saved flows the source. Nothing here writes to Tdarr: Apply is
//! part P3, and its button says what it needs.
//!
//! The folder is read on a blocking thread and again only when one of its files changed. Its
//! problems name files, never paths; the parser's text in them is the owner's alone.

use super::processing::problem;
use super::routes::{ApiJson, ApiPath};
use super::state::AppState;
use crate::core::auth::Caller;
use crate::core::error::{AppError, AppResult};
use crate::core::schema::ProblemDoc;
use crate::engines::WorkerSetup;
use crate::processing::flows::{
    self, Folder, FolderProblem, InForce, LibraryParity, Named, Origin, ReplacedLibrary,
};
use crate::processing::store;
use crate::settings::PatchError;
use crate::settings::model::SettingsPatch;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use singularr_core::flow::compile::{flow_id, library_id};
use singularr_core::flow::words::{self, Setting};
use singularr_core::flow::{Flow, FlowError, Height, Kind, Step, Video};
use std::collections::BTreeMap;
use std::sync::Arc;
use utoipa::{OpenApi, ToSchema};

/// The kind of worker the controller writes to.
const WORKER: &str = "tdarr";
/// What Apply needs, as its disabled button says.
const APPLY_NEEDS: &str = "Needs write access to Tdarr";

/// One setting in words.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct SettingView {
    pub key: String,
    pub value: String,
}

fn views(settings: Vec<Setting>, prefix: &str) -> Vec<SettingView> {
    settings
        .into_iter()
        .map(|s| SettingView {
            key: s.key.strip_prefix(prefix).unwrap_or(&s.key).to_string(),
            value: s.value,
        })
        .collect()
}

/// Settings a step takes for some files, beside the ones it takes for every file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct VariantView {
    /// The files: `2160p`, `episode`, `episode, 1080p`.
    pub when: String,
    pub settings: Vec<SettingView>,
}

/// A step as its card shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct StepView {
    /// Its number, from 1.
    pub number: usize,
    /// `check`, `video`, `choose_by_probe`, `quality_search`, `audio`, `subtitles`, `verify`.
    pub kind: String,
    pub label: String,
    /// It runs the toolkit: Tdarr's own plugins cannot make it.
    pub smart: bool,
    /// Its settings for every file, in words.
    pub settings: Vec<SettingView>,
    /// The settings it takes for some files, where they differ.
    pub variants: Vec<VariantView>,
}

/// Both settings set one field at least: then a file of that height and kind takes the kind's.
fn overlap(a: &Video, b: &Video) -> bool {
    (a.codec.is_some() && b.codec.is_some())
        || (a.quality.is_some() && b.quality.is_some())
        || (a.cap.is_some() && b.cap.is_some())
        || (a.bit_depth.is_some() && b.bit_depth.is_some())
        || (a.preset.is_some() && b.preset.is_some())
        || (a.scale.is_some() && b.scale.is_some())
        || (a.hdr.is_some() && b.hdr.is_some())
        || (a.dolby_vision.is_some() && b.dolby_vision.is_some())
}

/// The heights and kinds a video setting names in `by_height` and `by_kind`, and each kind and
/// height that both set a field: the card shows what those files get, the setting that wins.
fn named_files(v: &Video) -> Vec<(String, Option<Height>, Option<Kind>)> {
    let mut out = Vec::new();
    if let Some(by) = v.by_height.as_deref() {
        for h in Height::ALL {
            if by.of(h).is_some() {
                out.push((h.label().to_string(), Some(h), None));
            }
        }
    }
    if let Some(by) = v.by_kind.as_deref() {
        for k in Kind::ALL {
            let Some(over) = by.of(k) else {
                continue;
            };
            out.push((k.label().to_string(), None, Some(k)));
            if let Some(inner) = over.by_height.as_deref() {
                for h in Height::ALL {
                    if inner.of(h).is_some() {
                        out.push((format!("{}, {}", k.label(), h.label()), Some(h), Some(k)));
                    }
                }
            }
        }
    }
    if let (Some(heights), Some(kinds)) = (v.by_height.as_deref(), v.by_kind.as_deref()) {
        for k in Kind::ALL {
            let Some(kind_over) = kinds.of(k) else {
                continue;
            };
            for h in Height::ALL {
                let label = format!("{}, {}", k.label(), h.label());
                if let Some(height_over) = heights.of(h)
                    && overlap(height_over, kind_over)
                    && !out.iter().any(|(l, ..)| *l == label)
                {
                    out.push((label, Some(h), Some(k)));
                }
            }
        }
    }
    out
}

/// A step's settings in words for files of a height and kind.
fn step_words(step: &Step, height: Option<Height>, kind: Option<Kind>) -> Vec<Setting> {
    let mut out = Vec::new();
    match step.resolve(height, kind) {
        Step::Check(c) => {
            out.push(Setting::new("when", words::condition(&c.when)));
            out.push(Setting::new("then", c.then.id()));
            out.push(Setting::new("reason", c.reason.clone()));
        }
        Step::Video(v) => words::video_settings("video", &v, &mut out),
        Step::ChooseByProbe(p) => {
            words::probe_settings(&p, &mut out);
            words::video_settings("clean", &p.clean, &mut out);
            words::video_settings("grainy", &p.grainy, &mut out);
        }
        Step::QualitySearch(q) => words::quality_search_settings(&q, &mut out),
        Step::Audio(a) => words::audio_settings(&a, &mut out),
        Step::Subtitles(s) => words::subtitles_settings(&s, &mut out),
        Step::Verify(v) => words::verify_settings(&v, &mut out),
    }
    out
}

/// The step's prefix in a setting's key, which its card leaves out.
fn prefix_of(step: &Step) -> &'static str {
    match step {
        Step::Video(_) => "video.",
        Step::Audio(_) => "audio.",
        Step::Subtitles(_) => "subtitles.",
        Step::Verify(_) => "verify.",
        Step::QualitySearch(_) => "quality_search.",
        Step::Check(_) | Step::ChooseByProbe(_) => "",
    }
}

fn step_view(number: usize, step: &Step) -> StepView {
    let base = step_words(step, None, None);
    let named = match step {
        Step::Video(v) => named_files(v),
        Step::ChooseByProbe(p) => {
            let mut all = named_files(&p.clean);
            for n in named_files(&p.grainy) {
                if !all.iter().any(|a| a.0 == n.0) {
                    all.push(n);
                }
            }
            all
        }
        _ => Vec::new(),
    };
    let prefix = prefix_of(step);
    let variants = named
        .into_iter()
        .filter_map(|(when, h, k)| {
            let differ: Vec<Setting> = step_words(step, h, k)
                .into_iter()
                .filter(|s| !base.contains(s))
                .collect();
            (!differ.is_empty()).then(|| VariantView {
                when,
                settings: views(differ, prefix),
            })
        })
        .collect();
    StepView {
        number,
        kind: step.kind().id().to_string(),
        label: step.kind().label().to_string(),
        smart: step.is_smart(),
        settings: views(base, prefix),
        variants,
    }
}

/// Runs of a flow over the last 30 days. Runs name their flow from part P4: until then there
/// are none.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct FlowRuns {
    pub runs: i64,
    /// The bytes the runs saved: the size change.
    pub saved_bytes: i64,
    pub failed: i64,
}

/// A flow as the Flows table lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct FlowSummary {
    pub key: String,
    pub name: String,
    /// The version that holds what is in force. `None`: a pinned file changed since a start
    /// recorded it.
    pub version: Option<i32>,
    /// Where the current version came from: `file`, `import` or `saved`.
    pub source: Option<String>,
    /// The pinned file it is read from, while the flows folder is the source.
    pub file: Option<String>,
    /// What it applies to, in words.
    pub applies: String,
    /// Its steps, by name.
    pub steps: Vec<String>,
    pub steps_hash: String,
    /// The queue roots it serves.
    pub roots: Vec<String>,
    pub runs: FlowRuns,
    /// Tdarr's state of the flow: `notApplied`, `applied`.
    pub tdarr: String,
    pub updated_at: Option<DateTime<Utc>>,
    pub updated_by: Option<String>,
}

/// Where the flows come from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SourceView {
    /// `file`: the flows folder, read-only, with Import. `saved`: the saved flows, editable.
    pub kind: String,
    /// The flows folder, and the variable that names it.
    pub folder: Option<String>,
    pub folder_env: Option<String>,
    /// Where the choice of source comes from: `default`, `environment` or `saved`.
    pub setting_source: String,
    /// The variable that fixes the source, when one does; it cannot be changed here then.
    pub setting_env: Option<String>,
    /// The folder's files that are not in force, by name. `detail` is the owner's alone.
    pub problems: Vec<FolderProblem>,
}

/// A queue root, as the controller file names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct RootView {
    pub id: String,
    pub path: String,
    pub cache: String,
}

/// What the installation tells the controller.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ControllerView {
    /// The toolkit's launcher on the node. `None`: no node runs the toolkit.
    pub launcher: Option<String>,
    pub roots: Vec<RootView>,
    /// The library template the compiler starts from is read.
    pub template: bool,
}

/// `GET /api/v1/processing/flows`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct FlowList {
    pub flows: Vec<FlowSummary>,
    pub source: SourceView,
    pub controller: ControllerView,
}

/// `GET /api/v1/processing/flows/{key}`: a flow, its steps' cards and its output.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct FlowDetail {
    #[serde(flatten)]
    pub summary: FlowSummary,
    /// The flow in its JSON form, as `PUT` takes it.
    #[schema(value_type = Object)]
    pub flow: Value,
    pub cards: Vec<StepView>,
    pub output: Vec<SettingView>,
    /// The flow can be saved here: the saved flows are the source and the caller is the owner.
    pub editable: bool,
}

/// One version of a flow.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct VersionView {
    pub version: i32,
    pub at: DateTime<Utc>,
    /// `user:<email>`, or `file:<name>` for a version read from the flows folder.
    pub author: String,
    pub steps_hash: String,
    #[schema(value_type = Object)]
    pub flow: Value,
}

/// `GET /api/v1/processing/flows/{key}/versions`, newest first.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct VersionList {
    pub key: String,
    pub versions: Vec<VersionView>,
}

/// A library the compiler writes, beside what Tdarr holds under its id.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct LiveLibrary {
    pub root: String,
    pub id: String,
    /// What Tdarr holds under the id. `None`: nothing, as for a flow never applied.
    #[schema(value_type = Option<Object>)]
    pub document: Option<Value>,
}

/// What Tdarr holds under a flow's ids.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct LiveView {
    pub id: String,
    #[schema(value_type = Option<Object>)]
    pub flow: Option<Value>,
    pub libraries: Vec<LiveLibrary>,
}

/// Apply, and why it cannot act.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ApplyView {
    pub enabled: bool,
    pub reason: Option<String>,
}

/// `GET /api/v1/processing/flows/{key}/tdarr`: the flow in Tdarr.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TdarrCard {
    pub key: String,
    /// The worker the flow is written to, when one is configured.
    pub worker: Option<Named>,
    /// The worker's configuration was read.
    pub read: bool,
    /// `notApplied`, or `applied` with the version last applied.
    pub state: String,
    pub applied_version: Option<i32>,
    pub apply: ApplyView,
    /// What the compiler writes now: the Tdarr flow, a library per queue root, the steps' hash.
    #[schema(value_type = Option<Object>)]
    pub written: Option<Value>,
    /// Why the compiler writes nothing now.
    pub written_error: Option<String>,
    pub live: LiveView,
    /// The worker libraries the flow replaces, with their flows.
    pub replaces: Vec<ReplacedLibrary>,
}

/// `GET /api/v1/processing/flows/{key}/parity`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ParityAnswer {
    pub key: String,
    pub version: Option<i32>,
    pub worker: Option<Named>,
    /// The worker's configuration was read.
    pub read: bool,
    /// This build reads the worker's flows. `false`: there are no worker flows to compare.
    pub compared: bool,
    pub libraries: Vec<LibraryParity>,
    pub differences: usize,
    pub unexplained: usize,
}

/// `POST /api/v1/processing/flows/import`: one flow file, or the flows folder's files.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ImportRequest {
    /// A flow file (TOML), as Export writes it. Left out: every file of the flows folder.
    pub file: Option<String>,
}

/// What an import saved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ImportAnswer {
    /// The flows saved, each with the version it got.
    pub saved: Vec<ImportedFlow>,
    pub source: SourceView,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ImportedFlow {
    pub key: String,
    pub version: i32,
}

// Reading ------------------------------------------------------------------------------------

/// The flows folder, as last read when none of its files changed since; `fresh` reads it again.
async fn folder_of(state: &AppState, fresh: bool) -> Option<Arc<Folder>> {
    match state.config.flows_path.as_deref() {
        Some(path) => Some(flows::folder(path, fresh).await),
        None => None,
    }
}

fn source_view(state: &AppState, caller: &Caller, folder: Option<&Folder>) -> SourceView {
    let owner = matches!(caller, Caller::Owner { .. });
    let field = state.settings.field(flows::SOURCE, caller);
    SourceView {
        kind: flows::origin(&state.settings).as_str().to_string(),
        folder: state.config.flows_path.clone(),
        folder_env: state.settings.env_of("system.flowsFolder"),
        setting_source: field
            .as_ref()
            .map_or_else(|| "default".to_string(), |f| f.source.clone()),
        setting_env: field.and_then(|f| f.env),
        problems: folder
            .map(|f| {
                f.problems
                    .iter()
                    .map(|p| FolderProblem {
                        detail: p.detail.clone().filter(|_| owner),
                        ..p.clone()
                    })
                    .collect()
            })
            .unwrap_or_default(),
    }
}

fn controller_view(folder: Option<&Folder>) -> ControllerView {
    let c = folder.and_then(|f| f.controller.as_ref());
    ControllerView {
        launcher: c.and_then(|c| c.launcher.clone()),
        roots: c
            .map(|c| {
                c.roots
                    .iter()
                    .map(|r| RootView {
                        id: r.id.clone(),
                        path: r.path.clone(),
                        cache: r.cache.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default(),
        template: folder.is_some_and(|f| f.template.is_some()),
    }
}

/// The Tdarr worker, and its configuration as last read.
fn worker(state: &AppState) -> (Option<Named>, Option<Arc<WorkerSetup>>) {
    let Some(p) = state.engines.processors.iter().find(|p| p.kind() == WORKER) else {
        return (None, None);
    };
    let name = state
        .config
        .integration(p.id())
        .map_or_else(|| p.id().to_string(), |i| i.name.clone());
    (
        Some(Named {
            id: p.id().to_string(),
            name,
        }),
        p.setup(),
    )
}

/// The queue roots a flow serves, of the installation's.
fn roots_of(flow: &Flow, folder: Option<&Folder>) -> Vec<String> {
    let all = folder
        .and_then(|f| f.controller.as_ref())
        .map(|c| c.root_ids())
        .unwrap_or_default();
    flow.served_roots(&all).into_iter().cloned().collect()
}

fn summary(f: &InForce, folder: Option<&Folder>, applied: &[store::FlowApply]) -> FlowSummary {
    let stored = f.stored.as_ref();
    let current = f.version.is_some();
    FlowSummary {
        key: f.flow.key.clone(),
        name: f.flow.name.clone(),
        version: f.version,
        source: stored.filter(|_| current).map(|s| s.source.clone()),
        file: f.file.clone(),
        applies: words::condition(&f.flow.applies),
        steps: f
            .flow
            .steps
            .iter()
            .map(|s| s.kind().label().to_string())
            .collect(),
        steps_hash: f.flow.steps_hash(),
        roots: roots_of(&f.flow, folder),
        runs: FlowRuns::default(),
        tdarr: if applied.iter().any(|a| a.key == f.flow.key) {
            "applied"
        } else {
            "notApplied"
        }
        .to_string(),
        updated_at: stored.filter(|_| current).map(|s| s.at),
        updated_by: stored.filter(|_| current).map(|s| s.author.clone()),
    }
}

fn detail(
    f: &InForce,
    folder: Option<&Folder>,
    applied: &[store::FlowApply],
    editable: bool,
) -> FlowDetail {
    let mut output = Vec::new();
    words::output_settings(&f.flow.output, &mut output);
    FlowDetail {
        summary: summary(f, folder, applied),
        flow: flows::body_of(&f.flow),
        cards: f
            .flow
            .steps
            .iter()
            .enumerate()
            .map(|(i, s)| step_view(i + 1, s))
            .collect(),
        output: views(output, "output."),
        editable,
    }
}

async fn in_force(state: &AppState, folder: Option<&Folder>) -> AppResult<Vec<InForce>> {
    Ok(flows::in_force(&state.pool, flows::origin(&state.settings), folder).await?)
}

async fn one(state: &AppState, key: &str, folder: Option<&Folder>) -> AppResult<InForce> {
    in_force(state, folder)
        .await?
        .into_iter()
        .find(|f| f.flow.key == key)
        .ok_or_else(|| AppError::not_found(format!("There is no flow `{key}`.")))
}

fn owner_only(caller: &Caller) -> AppResult<()> {
    if matches!(caller, Caller::Owner { .. }) {
        Ok(())
    } else {
        Err(AppError::Forbidden(
            "Only the owner may change processing flows.".to_string(),
        ))
    }
}

/// The problem a change meets while the flows folder is the source: it names the folder.
fn pinned(state: &AppState) -> Response {
    let detail = match (
        state.config.flows_path.as_deref(),
        state.settings.env_of("system.flowsFolder"),
    ) {
        (Some(folder), Some(var)) => {
            format!("The flows folder {folder} ({var}) is in force. Import it to edit.")
        }
        (Some(folder), None) => {
            format!("The flows folder {folder} is in force. Import it to edit.")
        }
        (None, _) => {
            "The flows folder is the source, and no flows folder is set (SINGULARR_FLOWS)."
                .to_string()
        }
    };
    problem(
        StatusCode::CONFLICT,
        "singularr.flows_folder",
        "Read-only",
        detail,
    )
}

/// The problem of a flow that does not pass the checks at save.
fn refused(e: FlowError) -> Response {
    match e {
        FlowError::Refused(r) => problem(
            StatusCode::UNPROCESSABLE_ENTITY,
            "singularr.flow_refused",
            "Refused",
            r.to_string(),
        ),
        other => AppError::BadRequest(other.to_string()).into_response(),
    }
}

/// Hold a flow to the checks at save, with what the installation offers: the problem of the
/// first check it fails, or none when it passes.
fn refusal(flow: &Flow, folder: Option<&Folder>) -> Option<Response> {
    // `import` is a route of its own below `/processing/flows`.
    if flow.key == "import" {
        return Some(AppError::bad_request("`import` cannot be a flow's key.").into_response());
    }
    let controller = folder.and_then(|f| f.controller.as_ref());
    flow.check(&flows::installation(controller))
        .err()
        .map(refused)
}

/// Put the flows' source in force at once: while the flows folder is the source, each of its
/// flows whose file changed is recorded as the flow's next version.
pub async fn apply_source(state: &AppState) -> AppResult<()> {
    if flows::origin(&state.settings) == Origin::File
        && let Some(folder) = folder_of(state, true).await
    {
        flows::record_pinned(&state.pool, &state.journal, &folder).await?;
    }
    Ok(())
}

// Handlers -----------------------------------------------------------------------------------

/// The flows in force, with where they come from and what the controller knows of the
/// installation.
#[utoipa::path(get, path = "/api/v1/processing/flows", tag = "processing",
    responses((status = 200, body = FlowList), (status = 401, body = ProblemDoc)))]
async fn flows_list(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> AppResult<Json<FlowList>> {
    let folder = folder_of(&state, false).await;
    let applied = store::last_applies(&state.pool).await?;
    let all = in_force(&state, folder.as_deref()).await?;
    Ok(Json(FlowList {
        flows: all
            .iter()
            .map(|f| summary(f, folder.as_deref(), &applied))
            .collect(),
        source: source_view(&state, &caller, folder.as_deref()),
        controller: controller_view(folder.as_deref()),
    }))
}

/// One flow in force: its steps as cards with their settings, and its output.
#[utoipa::path(get, path = "/api/v1/processing/flows/{key}", tag = "processing",
    params(("key" = String, Path, description = "The flow's key")),
    responses((status = 200, body = FlowDetail), (status = 404, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn flows_one(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(key): ApiPath<String>,
) -> AppResult<Json<FlowDetail>> {
    let folder = folder_of(&state, false).await;
    let f = one(&state, &key, folder.as_deref()).await?;
    let applied = store::last_applies(&state.pool).await?;
    let editable =
        flows::origin(&state.settings) == Origin::Saved && matches!(caller, Caller::Owner { .. });
    Ok(Json(detail(&f, folder.as_deref(), &applied, editable)))
}

/// Save a flow: its next version, or version 1 for a new key. The owner alone, while the saved
/// flows are the source. The flow is held to the checks at save with what the installation
/// offers (the toolkit, its queue roots).
#[utoipa::path(put, path = "/api/v1/processing/flows/{key}", tag = "processing", request_body = Object,
    params(("key" = String, Path, description = "The flow's key")),
    responses((status = 200, body = FlowDetail), (status = 400, body = ProblemDoc), (status = 403, body = ProblemDoc),
        (status = 409, description = "`singularr.flows_folder`: the flows folder is in force", body = ProblemDoc),
        (status = 422, description = "`singularr.flow_refused`: one of the refusals at save", body = ProblemDoc),
        (status = 401, body = ProblemDoc)))]
async fn flows_save(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(key): ApiPath<String>,
    ApiJson(body): ApiJson<Value>,
) -> AppResult<Response> {
    owner_only(&caller)?;
    if flows::origin(&state.settings) == Origin::File {
        return Ok(pinned(&state));
    }
    // A condition nested too deep is refused before the flow is read.
    let flow = Flow::from_json(body).map_err(|e| AppError::bad_request(e.to_string()))?;
    if flow.key != key {
        return Err(AppError::bad_request(format!(
            "The flow's `key` is the address's, `{key}`."
        )));
    }
    let folder = folder_of(&state, false).await;
    if let Some(no) = refusal(&flow, folder.as_deref()) {
        return Ok(no);
    }
    flows::save(&state.pool, &state.journal, &flow, "saved", &caller.actor()).await?;
    let f = one(&state, &key, folder.as_deref()).await?;
    let applied = store::last_applies(&state.pool).await?;
    Ok(Json(detail(&f, folder.as_deref(), &applied, true)).into_response())
}

/// Every version of a flow, newest first.
#[utoipa::path(get, path = "/api/v1/processing/flows/{key}/versions", tag = "processing",
    params(("key" = String, Path, description = "The flow's key")),
    responses((status = 200, body = VersionList), (status = 404, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn flows_versions(
    State(state): State<AppState>,
    ApiPath(key): ApiPath<String>,
) -> AppResult<Json<VersionList>> {
    let versions = store::flow_versions(&state.pool, &key).await?;
    if versions.is_empty() {
        return Err(AppError::not_found(format!(
            "There is no saved flow `{key}`."
        )));
    }
    Ok(Json(VersionList {
        key,
        versions: versions
            .into_iter()
            .map(|v| VersionView {
                version: v.version,
                at: v.at,
                author: v.author,
                steps_hash: v.steps_hash,
                flow: v.body,
            })
            .collect(),
    }))
}

/// A flow in force in its file form.
#[utoipa::path(get, path = "/api/v1/processing/flows/{key}/export", tag = "processing",
    params(("key" = String, Path, description = "The flow's key")),
    responses((status = 200, description = "The flow file (TOML)", content_type = "application/toml", body = String),
        (status = 404, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn flows_export(
    State(state): State<AppState>,
    ApiPath(key): ApiPath<String>,
) -> AppResult<Response> {
    let folder = folder_of(&state, false).await;
    let f = one(&state, &key, folder.as_deref()).await?;
    let text = f
        .flow
        .to_toml()
        .map_err(|e| AppError::Internal(e.to_string()))?;
    Ok((
        [
            (
                header::CONTENT_TYPE,
                "application/toml; charset=utf-8".to_string(),
            ),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{key}.toml\""),
            ),
        ],
        text,
    )
        .into_response())
}

/// Import a flow file as the next version of its flow, or with no file every file of the flows
/// folder, which then makes the saved flows the source (unless the environment fixes it). The
/// owner alone. Each flow is held to the checks at save; one that does not pass saves nothing.
/// The folder's flows are saved in one transaction, all or none; the switch of the source
/// follows, and an Import again after it failed saves the flows again and switches.
#[utoipa::path(post, path = "/api/v1/processing/flows/import", tag = "processing", request_body = ImportRequest,
    responses((status = 200, body = ImportAnswer), (status = 400, body = ProblemDoc), (status = 403, body = ProblemDoc),
        (status = 409, description = "`singularr.flows_folder`: a file cannot be imported while the flows folder is in force; `singularr.fixed`: the environment keeps it in force; or there is no flows folder", body = ProblemDoc),
        (status = 422, description = "`singularr.flow_refused`: one of the refusals at save", body = ProblemDoc),
        (status = 401, body = ProblemDoc)))]
async fn flows_import(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiJson(req): ApiJson<ImportRequest>,
) -> AppResult<Response> {
    owner_only(&caller)?;
    let folder = folder_of(&state, true).await;
    let actor = caller.actor();
    let origin = flows::origin(&state.settings);
    let mut saved = Vec::new();
    match req.file {
        Some(text) => {
            if origin == Origin::File {
                return Ok(pinned(&state));
            }
            let flow = Flow::from_toml(&text).map_err(|e| AppError::bad_request(e.to_string()))?;
            if let Some(no) = refusal(&flow, folder.as_deref()) {
                return Ok(no);
            }
            let version = flows::save(&state.pool, &state.journal, &flow, "import", &actor).await?;
            saved.push(ImportedFlow {
                key: flow.key,
                version,
            });
        }
        None => {
            let Some(folder) = folder.as_deref() else {
                return Ok(problem(
                    StatusCode::CONFLICT,
                    "singularr.flows_folder",
                    "No flows folder",
                    "No flows folder is set (SINGULARR_FLOWS).",
                ));
            };
            let field = state.settings.field(flows::SOURCE, &caller);
            if let Some(var) = field.as_ref().and_then(|f| f.env.clone())
                && origin == Origin::File
            {
                return Ok(problem(
                    StatusCode::CONFLICT,
                    "singularr.fixed",
                    "Fixed by the environment",
                    format!("{var} keeps the flows folder in force."),
                ));
            }
            for (_, flow) in &folder.flows {
                if let Some(no) = refusal(flow, Some(folder)) {
                    return Ok(no);
                }
            }
            let all: Vec<&Flow> = folder.flows.iter().map(|(_, f)| f).collect();
            let versions =
                flows::save_all(&state.pool, &state.journal, &all, "import", &actor).await?;
            for (flow, version) in all.into_iter().zip(versions) {
                saved.push(ImportedFlow {
                    key: flow.key.clone(),
                    version,
                });
            }
            if origin == Origin::File {
                let patch = SettingsPatch {
                    values: BTreeMap::from([(flows::SOURCE.to_string(), json!("saved"))]),
                    scope: None,
                };
                state
                    .settings
                    .patch(&state.pool, &state.journal, &caller, &patch)
                    .await
                    .map_err(|e| match e {
                        PatchError::Db(e) => AppError::Db(e),
                        other => AppError::BadRequest(other.to_string()),
                    })?;
            }
        }
    }
    Ok(Json(ImportAnswer {
        saved,
        source: source_view(&state, &caller, folder.as_deref()),
    })
    .into_response())
}

/// The flow in Tdarr: what the compiler writes now, what Tdarr holds under the flow's ids
/// (nothing for a flow never applied), the worker libraries it replaces, and Apply with what
/// it needs.
#[utoipa::path(get, path = "/api/v1/processing/flows/{key}/tdarr", tag = "processing",
    params(("key" = String, Path, description = "The flow's key")),
    responses((status = 200, body = TdarrCard), (status = 404, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn flows_tdarr(
    State(state): State<AppState>,
    ApiPath(key): ApiPath<String>,
) -> AppResult<Json<TdarrCard>> {
    let folder = folder_of(&state, false).await;
    let f = one(&state, &key, folder.as_deref()).await?;
    let (worker, setup) = worker(&state);
    let applied = store::last_applies(&state.pool)
        .await?
        .into_iter()
        .find(|a| a.key == key);
    let (written, written_error) = match flows::written(&f.flow, folder.as_deref()) {
        Ok(c) => (serde_json::to_value(&c).ok(), None),
        Err(why) => (None, Some(why)),
    };
    let id = flow_id(&key);
    let live = LiveView {
        flow: setup.as_ref().and_then(|s| s.flow_document(&id)).cloned(),
        libraries: roots_of(&f.flow, folder.as_deref())
            .into_iter()
            .map(|root| {
                let lib = library_id(&key, &root);
                LiveLibrary {
                    document: setup
                        .as_ref()
                        .and_then(|s| s.library_document(&lib))
                        .cloned(),
                    id: lib,
                    root,
                }
            })
            .collect(),
        id,
    };
    Ok(Json(TdarrCard {
        key,
        read: setup.is_some(),
        state: if applied.is_some() {
            "applied"
        } else {
            "notApplied"
        }
        .to_string(),
        applied_version: applied.as_ref().map(|a| a.version),
        apply: ApplyView {
            enabled: false,
            reason: Some(APPLY_NEEDS.to_string()),
        },
        written,
        written_error,
        live,
        replaces: setup
            .as_ref()
            .map(|s| flows::replaced(&f.flow, s))
            .unwrap_or_default(),
        worker,
    }))
}

/// The flow's settings against the flows of the worker libraries it replaces: for each library,
/// every setting of either side for the height and kind of its files, each difference with
/// both values and the flow's reason.
#[utoipa::path(get, path = "/api/v1/processing/flows/{key}/parity", tag = "processing",
    params(("key" = String, Path, description = "The flow's key")),
    responses((status = 200, body = ParityAnswer), (status = 404, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn flows_parity(
    State(state): State<AppState>,
    ApiPath(key): ApiPath<String>,
) -> AppResult<Json<ParityAnswer>> {
    let folder = folder_of(&state, false).await;
    let f = one(&state, &key, folder.as_deref()).await?;
    let (worker, setup) = worker(&state);
    let libraries = setup
        .as_ref()
        .map(|s| flows::parity(&f.flow, s))
        .unwrap_or_default();
    Ok(Json(ParityAnswer {
        key,
        version: f.version,
        worker,
        read: setup.is_some(),
        compared: flows::READS_WORKER_FLOWS,
        differences: libraries.iter().map(|l| l.differences).sum(),
        unexplained: libraries.iter().map(|l| l.unexplained).sum(),
        libraries,
    }))
}

/// The flows routes, relative to `/api/v1`.
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/processing/flows", get(flows_list))
        .route("/processing/flows/import", post(flows_import))
        .route("/processing/flows/{key}", get(flows_one).put(flows_save))
        .route("/processing/flows/{key}/versions", get(flows_versions))
        .route("/processing/flows/{key}/export", get(flows_export))
        .route("/processing/flows/{key}/tdarr", get(flows_tdarr))
        .route("/processing/flows/{key}/parity", get(flows_parity))
}

#[derive(OpenApi)]
#[openapi(paths(
    flows_list,
    flows_one,
    flows_save,
    flows_versions,
    flows_export,
    flows_import,
    flows_tdarr,
    flows_parity
))]
struct FlowsDoc;

/// The flows routes' part of the OpenAPI document.
pub fn openapi() -> utoipa::openapi::OpenApi {
    FlowsDoc::openapi()
}
