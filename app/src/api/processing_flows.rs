//! The `/api/v1/processing/flows` routes: the processing controller's flows
//! (`.agent/topics/processing-controller.md`, section 15), their versions, a flow as a file, what the
//! compiler writes for Tdarr beside what Tdarr holds, and the parity with the worker flows a
//! flow replaces.
//!
//! Reading needs a caller. Saving a flow and importing are the owner's, or a key's whose
//! `processing` grant covers Singularr's `flows` (`api::gates`), each a new version with a
//! `processing_flow_saved` event naming its author. While the flows folder is the source
//! (`system.flowsSource`), the flows are read-only: Import reads the folder's files in as the
//! next versions and makes the saved flows the source. A save the checks refuse says where the
//! problem lies (`spot`: the step, its part, the override's column and the field), and the
//! form of every flow (`/processing/flows/schema`, made from the model) names those fields.
//!
//! Apply and Restore write Tdarr through the processing controller's acts
//! (`processing::controller`), for the owner and a key whose `processing` grant covers each of
//! the worker's actions they need, each while its action has write access and the sync runs:
//! Apply the documents the flow's version compiles to, Restore the documents last applied. The
//! route waits 30 s for the acts and answers with what Tdarr holds after, read again: 202 with
//! the apply while its acts are on their way. The flow in Tdarr says its state there (Missing,
//! Available, Degraded, read now; `unknown` while Tdarr cannot be read), how Tdarr differs from
//! what was last applied, what Apply would change, and the last apply that failed.
//!
//! Delete removes a flow: it is no longer in force, and in Tdarr its libraries' processing is
//! turned off at once and its documents are removed once no open run names them.
//!
//! The folder is read on a blocking thread and again only when one of its files changed. Its
//! problems name files, never paths; the parser's text in them is for the owner and the keys
//! that hold `processing`.

mod adopt;

use super::pages::model::Attention;
use super::processing::{SYNC_OFF, problem, titled};
use super::routes::{ApiJson, ApiPath};
use super::state::AppState;
use crate::core::auth::Caller;
use crate::core::error::{AppError, AppResult};
use crate::core::journal::event;
use crate::core::model::{Area, Need};
use crate::core::outbox::{self, Act};
use crate::core::schema::ProblemDoc;
use crate::engines::access::read_only_words;
use crate::engines::{Processor, WorkerSetup};
use crate::processing::controller::{
    self, Ask, DocumentDifference, Documents, Held, InTdarr, Outcome, RemovalError, RemovalStep,
};
use crate::processing::controller_acts::{
    self, FLOW_REMOVE, FLOW_WRITE, LIBRARY_REMOVE, LIBRARY_WRITE,
};
use crate::processing::flows::{
    self, Folder, FolderProblem, InForce, LibraryParity, Named, Origin, ReplacedLibrary,
};
use crate::processing::store::{self, FlowApply};
use crate::settings::PatchError;
use crate::settings::model::SettingsPatch;
use axum::extract::State;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use singularr_core::flow::compile::{flow_id, variant_flow_id, variant_library_id};
use singularr_core::flow::schema::{self, Schema};
use singularr_core::flow::words::{self, Setting};
use singularr_core::flow::{Flow, FlowError, Height, Installation, Kind, Spot, Step, Video};
use std::collections::BTreeMap;
use std::sync::Arc;
use utoipa::{OpenApi, ToSchema};

/// What a write needs, as its disabled button says.
pub(super) fn needs_access(name: &str) -> String {
    format!("Needs write access to {name}")
}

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
    /// `check`, `video`, `choose_by_probe`, `quality_search`, `audio`, `subtitles`,
    /// `container`, `verify`.
    pub kind: String,
    pub label: String,
    /// It runs the toolkit: Tdarr's own plugins cannot make it.
    pub smart: bool,
    /// Where it runs, by its settings: `singularr` (at the plan or the hand-back), `tdarr`
    /// (Tdarr's own plugins) or `runner` (the step runner).
    pub runs: String,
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
        Step::Container(c) => words::container_settings(&c, &mut out),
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
        Step::Container(_) => "container.",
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
        runs: step.runs().id().to_string(),
        settings: views(base, prefix),
        variants,
    }
}

/// The controller's runs of a flow over the last 30 days.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct FlowRuns {
    pub runs: i64,
    /// The bytes the runs whose output was imported or placed saved: the sources' sizes less
    /// the outputs'.
    pub saved_bytes: i64,
    /// The runs that failed or were refused.
    pub failed: i64,
}

/// How far back the Flows table counts runs.
const RUNS_DAYS: i64 = 30;

/// Each flow's runs over the last [`RUNS_DAYS`], by its key.
async fn run_counts(state: &AppState) -> AppResult<BTreeMap<String, FlowRuns>> {
    let since = Utc::now() - chrono::Duration::days(RUNS_DAYS);
    Ok(store::flow_run_counts(&state.pool, since)
        .await?
        .into_iter()
        .map(|c| {
            (
                c.flow_key,
                FlowRuns {
                    runs: c.runs,
                    saved_bytes: c.saved_bytes,
                    failed: c.failed,
                },
            )
        })
        .collect())
}

/// A flow as the Flows table lists it.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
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
    /// What it applies to, as `PUT` takes it: a page words it with the form's fields.
    #[schema(value_type = Object)]
    pub condition: Value,
    /// Its steps, by name.
    pub steps: Vec<String>,
    pub steps_hash: String,
    /// Its flow in Tdarr, which its runs name as theirs: `GET /processing/runs?flow=` lists them.
    pub worker_flow: String,
    /// The queue roots it serves.
    pub roots: Vec<String>,
    pub runs: FlowRuns,
    /// The flow's state in Tdarr as its setup was last read: `missing` (never applied, or gone
    /// from Tdarr), `available` (as applied), `degraded` (changed in Tdarr), `unknown` (not read).
    pub tdarr: InTdarr,
    /// It is a draft: a step of it needs the step runner, which no node runs. It saves, and
    /// Apply refuses it ("Needs the step runner").
    pub draft: bool,
    pub updated_at: Option<DateTime<Utc>>,
    #[serde(serialize_with = "singularr_platform::auth::serialize_optional_actor")]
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
    /// The folder's files that are not in force, by name. `detail` is for the owner and the keys
    /// that hold `processing`.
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
    /// A node can run steps that require the step runner. Speech support is separate.
    pub runner: bool,
    /// The step runner this build offers and the one Tdarr has.
    pub step_runner: StepRunnerView,
    /// The language of a track can be confirmed by its speech: a Whisper service is connected, or
    /// the toolkit on the node has its own.
    pub speech: bool,
    pub roots: Vec<RootView>,
    /// The library template the compiler starts from is read.
    pub template: bool,
}

/// The step runner: a plugin of Singularr's own that a person installs in Tdarr once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct StepRunnerView {
    /// The version this build offers.
    pub version: String,
    /// The version Tdarr has, as last read. `None`: it has none, or was not read yet.
    pub installed: Option<String>,
    /// Flows of this build run on the installed version.
    pub fits: bool,
    /// Where the file goes, below the folder Tdarr keeps its plugins in.
    pub path: String,
}

/// `GET /api/v1/processing/flows`.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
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
    /// The flow can be saved here: the saved flows are the source and the caller may change
    /// processing flows.
    pub editable: bool,
}

/// One version of a flow.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct VersionView {
    pub version: i32,
    pub at: DateTime<Utc>,
    /// `user:<email>`, or `file:<name>` for a version read from the flows folder.
    #[serde(serialize_with = "singularr_platform::auth::serialize_actor")]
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

/// Apply: whether it can act, why not, whether it would change Tdarr, what it writes.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ApplyView {
    pub enabled: bool,
    /// What it needs, while it cannot act.
    pub reason: Option<String>,
    /// Tdarr does not hold what the compiler writes now, or the flow was never applied.
    pub needed: bool,
    /// The hash of what it writes: sent back with Apply, it writes nothing once the flow changed.
    pub hash: Option<String>,
    /// What Tdarr holds against what the compiler writes now, document by document.
    pub difference: Vec<DocumentDifference>,
}

/// Restore: whether it can act and why not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct RestoreView {
    pub enabled: bool,
    pub reason: Option<String>,
}

/// One apply of a flow, or a restore.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AppliedView {
    pub id: i64,
    pub version: i32,
    /// `apply` or `restore`.
    pub kind: String,
    /// `pending` while its acts are on their way, `applied`, `failed`.
    pub state: String,
    /// The hash of what it wrote.
    pub hash: String,
    pub at: DateTime<Utc>,
    #[serde(serialize_with = "singularr_platform::auth::serialize_actor")]
    pub by: String,
    /// Its acts (`GET /api/v1/acts/{id}`), the flow's write first.
    pub acts: Vec<i64>,
    /// The libraries it removed: of a root the flow no longer serves.
    pub removed: Vec<String>,
}

impl AppliedView {
    fn of(a: &FlowApply) -> AppliedView {
        AppliedView {
            id: a.id,
            version: a.version,
            kind: a.kind.clone(),
            state: a.state.clone(),
            hash: a.hash.clone(),
            at: a.applied_at,
            by: a.applied_by.clone(),
            acts: a.acts.clone(),
            removed: a.removed.clone(),
        }
    }
}

/// An apply that failed, and why: the act that failed, what it did and its reason.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct FailedView {
    pub id: i64,
    pub version: i32,
    /// `apply` or `restore`.
    pub kind: String,
    /// When it failed.
    pub at: DateTime<Utc>,
    #[serde(serialize_with = "singularr_platform::auth::serialize_actor")]
    pub by: String,
    /// The act that failed (`GET /api/v1/acts/{id}`). `None`: another change of one of its
    /// libraries held it back.
    pub act: Option<i64>,
    /// What that act did: `Write of singularr-convert-hevc-media`.
    pub label: Option<String>,
    /// Why, in a word or two.
    pub reason: String,
}

impl FailedView {
    fn of(a: &FlowApply) -> FailedView {
        let failure = a.failure.as_ref();
        let text = |key: &str| failure.and_then(|f| f[key].as_str()).map(str::to_string);
        FailedView {
            id: a.id,
            version: a.version,
            kind: a.kind.clone(),
            at: a.settled_at.unwrap_or(a.applied_at),
            by: a.applied_by.clone(),
            act: failure.and_then(|f| f["act"].as_i64()),
            label: text("label"),
            reason: text("reason").unwrap_or_else(|| "Failed".to_string()),
        }
    }
}

/// `GET /api/v1/processing/flows/{key}/tdarr`: the flow in Tdarr.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TdarrCard {
    pub key: String,
    /// The worker the flow is written to, when one is configured.
    pub worker: Option<Named>,
    /// Tdarr's documents were read now. `false`: Tdarr could not be read, or the sync is off.
    pub read: bool,
    /// `missing` (never applied, or gone from Tdarr), `available` (as applied), `degraded`
    /// (changed in Tdarr since), `unknown` (Tdarr not read now).
    pub state: InTdarr,
    pub applied_version: Option<i32>,
    /// The last apply that went through.
    pub applied: Option<AppliedView>,
    /// The apply whose acts are on their way.
    pub pending: Option<AppliedView>,
    /// The last apply that failed, while none went through after it.
    pub failed: Option<FailedView>,
    /// What Tdarr holds against what was last applied, document by document: Show difference.
    pub difference: Vec<DocumentDifference>,
    pub apply: ApplyView,
    pub restore: RestoreView,
    /// Confirmation for a supported edit, or why the edit cannot be adopted.
    pub adopt: Option<AdoptRequest>,
    pub adopt_reason: Option<String>,
    /// Tdarr's own screen: the integration's web address, else its address.
    pub open: Option<String>,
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

/// `POST /api/v1/processing/flows/{key}/apply`.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ApplyRequest {
    /// The hash of what the caller was shown written (`apply.hash` of the flow in Tdarr). Given,
    /// and not what the compiler writes now, nothing is written.
    #[serde(default)]
    pub hash: Option<String>,
}

/// What an apply or a restore wrote, and what Tdarr holds after it.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ApplyAnswer {
    pub key: String,
    pub apply: AppliedView,
    /// The flow's state in Tdarr after it, read again. `unknown` while its acts are on their way.
    pub state: InTdarr,
    /// What Tdarr holds after it against what was written, document by document. Empty while its
    /// acts are on their way, or when Tdarr could not be read back (`state` is `unknown` then).
    pub read_back: Vec<DocumentDifference>,
}

/// `DELETE /api/v1/processing/flows/{key}`: the flow removed, and where its removal stands in
/// Tdarr.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RemoveAnswer {
    pub key: String,
    /// The worker it was applied to, when it ever was.
    pub worker: Option<Named>,
    /// Tdarr was read for the removal. `false`: it could not be, and the removal goes on with the
    /// setup pass.
    pub read: bool,
    /// Each document Tdarr still holds of the flow: its processing being turned off, being
    /// removed, or waiting (for an open run, for its libraries, for write access). Empty once
    /// Tdarr holds nothing of it.
    pub tdarr: Vec<RemovalStep>,
}

// Reading ------------------------------------------------------------------------------------

/// The processing setup in force: the flows folder, as last read when none of its files changed
/// since, with the settings' queue roots and library template where its controller file names
/// none, or the settings' alone without a folder (`flows::setup`); `fresh` reads it again.
async fn folder_of(state: &AppState, fresh: bool) -> Option<Arc<Folder>> {
    Some(flows::setup(state.config.flows_path.as_deref(), &state.settings, fresh).await)
}

fn source_view(state: &AppState, caller: &Caller, folder: Option<&Folder>) -> SourceView {
    let may_see = caller.allows(Need::read(Area::Processing));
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
                        detail: p.detail.clone().filter(|_| may_see),
                        ..p.clone()
                    })
                    .collect()
            })
            .unwrap_or_default(),
    }
}

fn controller_view(
    folder: Option<&Folder>,
    installed: Option<String>,
    speech: bool,
) -> ControllerView {
    let c = folder.and_then(|f| f.controller.as_ref());
    let fits = installed.as_deref().is_some_and(singularr_runner::fits);
    let at = flows::installation(c, fits, speech);
    ControllerView {
        launcher: c.and_then(|c| c.launcher.clone()),
        runner: at.runner.available(),
        speech: at.runner.speech() || at.speech,
        step_runner: StepRunnerView {
            version: singularr_runner::VERSION.to_string(),
            installed,
            fits,
            path: runner_path(),
        },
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

/// Where Tdarr's server reads the step runner's plugin from, below its `Plugins` folder.
fn runner_path() -> String {
    format!(
        "FlowPlugins/LocalFlowPlugins/User/{}/{}/index.js",
        singularr_runner::NAME,
        singularr_runner::VERSION
    )
}

/// Whether flows of this build run on it.
fn runner_ready(state: &AppState) -> bool {
    runner_installed(state)
        .as_deref()
        .is_some_and(singularr_runner::fits)
}

/// The step runner of the Tdarr worker the flows are written to, as last read.
fn runner_installed(state: &AppState) -> Option<String> {
    let (worker, _) = tdarr(state)?;
    flows::runner_installed(&state.engines, worker.id()).flatten()
}

/// The Tdarr worker the flows are written to, with its name.
fn tdarr(state: &AppState) -> Option<(Arc<dyn Processor>, Named)> {
    let p = state
        .engines
        .processors
        .iter()
        .find(|p| p.kind() == controller::WORKER)?
        .clone();
    let name = state
        .config
        .integration(p.id())
        .map_or_else(|| p.id().to_string(), |i| i.name.clone());
    let named = Named {
        id: p.id().to_string(),
        name,
    };
    Some((p, named))
}

/// The Tdarr worker, and its configuration as last read.
fn worker(state: &AppState) -> (Option<Named>, Option<Arc<WorkerSetup>>) {
    match tdarr(state) {
        Some((p, named)) => (Some(named), p.setup()),
        None => (None, None),
    }
}

/// The installation's queue roots, as its controller file names them.
fn installation_roots(folder: Option<&Folder>) -> Vec<String> {
    folder
        .and_then(|f| f.controller.as_ref())
        .map(|c| c.root_ids())
        .unwrap_or_default()
}

/// A flow's last apply to this worker that went through, of the last applies of every flow.
fn applied_of<'a>(
    applied: &'a [FlowApply],
    key: &str,
    service: Option<&str>,
) -> Option<&'a FlowApply> {
    applied
        .iter()
        .find(|a| a.key == key && Some(a.integration.as_str()) == service)
}

/// A flow's state in Tdarr as the worker's setup was last read: what the Flows table shows,
/// with no read of Tdarr of its own.
fn cached_state(
    key: &str,
    applied: &[FlowApply],
    worker: Option<&Named>,
    setup: Option<&WorkerSetup>,
    roots: &[String],
) -> InTdarr {
    let applied = applied_of(applied, key, worker.map(|w| w.id.as_str())).map(Documents::of_apply);
    let probe = controller::roots_of(
        roots,
        &applied.as_ref().map(Documents::roots).unwrap_or_default(),
    );
    let variants = applied
        .as_ref()
        .map_or_else(|| vec![None], |a| a.variants(key));
    let held = setup.map(|s| controller::held_in(s, key, &variants, &probe));
    controller::state_of(key, applied.as_ref(), held.as_ref())
}

/// The queue roots a flow serves, of the installation's.
fn roots_of(flow: &Flow, folder: Option<&Folder>) -> Vec<String> {
    let all = folder
        .and_then(|f| f.controller.as_ref())
        .map(|c| c.root_ids())
        .unwrap_or_default();
    flow.served_roots(&all).into_iter().cloned().collect()
}

/// What the installation offers a flow now, for one read of the worker's setup (`runner`).
fn offers<'a>(state: &AppState, folder: Option<&'a Folder>, runner: bool) -> Installation<'a> {
    flows::installation(
        folder.and_then(|f| f.controller.as_ref()),
        runner,
        flows::speech(&state.engines),
    )
}

fn summary(
    f: &InForce,
    folder: Option<&Folder>,
    at: &Installation<'_>,
    tdarr: InTdarr,
    runs: FlowRuns,
) -> FlowSummary {
    let stored = f.stored.as_ref();
    let current = f.version.is_some();
    FlowSummary {
        key: f.flow.key.clone(),
        name: f.flow.name.clone(),
        version: f.version,
        source: stored.filter(|_| current).map(|s| s.source.clone()),
        file: f.file.clone(),
        applies: words::condition(&f.flow.applies),
        condition: serde_json::to_value(&f.flow.applies).unwrap_or_default(),
        steps: f
            .flow
            .steps
            .iter()
            .map(|s| s.kind().label().to_string())
            .collect(),
        steps_hash: f.flow.steps_hash(),
        worker_flow: flow_id(&f.flow.key),
        roots: roots_of(&f.flow, folder),
        runs,
        tdarr,
        draft: f.flow.draft(at).is_some(),
        updated_at: stored.filter(|_| current).map(|s| s.at),
        updated_by: stored.filter(|_| current).map(|s| s.author.clone()),
    }
}

fn detail(
    f: &InForce,
    folder: Option<&Folder>,
    at: &Installation<'_>,
    tdarr: InTdarr,
    runs: FlowRuns,
    editable: bool,
) -> FlowDetail {
    let mut output = Vec::new();
    words::output_settings(&f.flow.output, &mut output);
    FlowDetail {
        summary: summary(f, folder, at, tdarr, runs),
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

/// One flow's state in Tdarr as the worker's setup was last read.
async fn list_state(state: &AppState, key: &str, folder: Option<&Folder>) -> AppResult<InTdarr> {
    let applied = store::last_applies(&state.pool).await?;
    let (named, setup) = worker(state);
    Ok(cached_state(
        key,
        &applied,
        named.as_ref(),
        setup.as_deref(),
        &installation_roots(folder),
    ))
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

/// A problem document with where in the flow it lies (`spot`), when it lies in one place.
fn placed(problem: crate::core::http::Problem, spot: Option<Spot>) -> Response {
    let status = problem.status_code();
    let mut body = serde_json::to_value(&problem).unwrap_or_default();
    if let Some(spot) = spot {
        body["spot"] = serde_json::to_value(spot).unwrap_or_default();
    }
    let mut res = (status, Json(body)).into_response();
    res.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/problem+json"),
    );
    res
}

/// The problem of a flow that does not pass the checks at save, with where it lies.
fn refused(e: FlowError) -> Response {
    let spot = e.spot();
    match e {
        FlowError::Refused(r) => placed(
            titled(
                StatusCode::UNPROCESSABLE_ENTITY,
                "singularr.flow_refused",
                "Refused",
                r.to_string(),
            ),
            spot,
        ),
        other => placed(AppError::BadRequest(other.to_string()).problem(), spot),
    }
}

/// The words below `/processing/flows` that name routes of their own, which no flow's key takes.
const NOT_KEYS: [&str; 2] = ["import", "schema"];

/// Supply current folder ids to the model when a flow explicitly sends
/// selected libraries to a manager. Batch the whole import before saving.
async fn folder_targets<'a>(
    state: &AppState,
    flows: impl IntoIterator<Item = &'a Flow>,
) -> Result<Vec<String>, sqlx::Error> {
    let names: Vec<_> = flows
        .into_iter()
        .filter(|flow| flow.output.to == singularr_core::flow::To::Manager)
        .flat_map(|flow| {
            flow.applies
                .libraries
                .iter()
                .map(|id| id.to_ascii_lowercase())
        })
        .collect();
    if names.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_scalar(
        // Match the runtime's ASCII folding, independent of database locale.
        r#"SELECT id FROM defined_libraries
         WHERE NOT archived AND lower(id COLLATE "C") = ANY($1)
           AND definition->>'kind' = ANY($2)"#,
    )
    .bind(names)
    .bind(&crate::catalog::folders::FOLDER_KINDS[..])
    .fetch_all(&state.pool)
    .await
}

/// Hold a flow to the checks at save, with what the installation offers: the problem of the
/// first check it fails, or none when it passes.
fn refusal(
    state: &AppState,
    flow: &Flow,
    folder: Option<&Folder>,
    targets: &[String],
) -> Option<Response> {
    if NOT_KEYS.contains(&flow.key.as_str()) {
        return Some(placed(
            AppError::bad_request(format!("`{}` cannot be a flow's key.", flow.key)).problem(),
            Some(Spot {
                field: Some("key".to_string()),
                ..Spot::default()
            }),
        ));
    }
    let mut at = offers(state, folder, false);
    at.folder_libraries = targets;
    flow.check_save(&at).err().map(refused)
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
    let (named, setup) = worker(&state);
    let roots = installation_roots(folder.as_deref());
    let mut runs = run_counts(&state).await?;
    let controller = controller_view(
        folder.as_deref(),
        runner_installed(&state),
        flows::speech(&state.engines),
    );
    let at = offers(&state, folder.as_deref(), controller.runner);
    Ok(Json(FlowList {
        flows: all
            .iter()
            .map(|f| {
                let tdarr = cached_state(
                    &f.flow.key,
                    &applied,
                    named.as_ref(),
                    setup.as_deref(),
                    &roots,
                );
                let runs = runs.remove(&f.flow.key).unwrap_or_default();
                summary(f, folder.as_deref(), &at, tdarr, runs)
            })
            .collect(),
        source: source_view(&state, &caller, folder.as_deref()),
        controller,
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
    let editable = flows::origin(&state.settings) == Origin::Saved
        && caller.allows(Need::change(Area::Processing, "flows"));
    let tdarr = list_state(&state, &key, folder.as_deref()).await?;
    let runs = run_counts(&state).await?.remove(&key).unwrap_or_default();
    let at = offers(&state, folder.as_deref(), runner_ready(&state));
    Ok(Json(detail(
        &f,
        folder.as_deref(),
        &at,
        tdarr,
        runs,
        editable,
    )))
}

/// The step runner as one file: the plugin a person puts into Tdarr's own plugins folder, at
/// `stepRunner.path` of the flows' answer.
#[utoipa::path(get, path = "/api/v1/processing/step-runner", tag = "processing",
    responses((status = 200, description = "The plugin (JavaScript)", content_type = "text/javascript", body = String),
        (status = 404, description = "This build carries no step runner", body = ProblemDoc),
        (status = 401, body = ProblemDoc)))]
async fn step_runner(State(state): State<AppState>) -> AppResult<Response> {
    let rules = tokio::fs::read(&state.config.step_runner)
        .await
        .map_err(|e| {
            tracing::warn!(path = %state.config.step_runner, error = %e, "the step runner could not be read");
            AppError::not_found("No step runner in this build.")
        })?;
    Ok((
        [
            (
                header::CONTENT_TYPE,
                "text/javascript; charset=utf-8".to_string(),
            ),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"index.js\"".to_string(),
            ),
        ],
        singularr_runner::plugin(&rules),
    )
        .into_response())
}

/// The form of every flow, made from the model: each step kind with its settings (type, range,
/// choices, unit, words), the columns a setting differs by (height, kind, both), the steps the
/// compiler adds, the output's settings and the fields of a condition. A page draws the editor of
/// a flow from it, and the `spot` of a refused save names its fields.
#[utoipa::path(get, path = "/api/v1/processing/flows/schema", tag = "processing",
    responses((status = 200, description = "The form of every flow", body = Object), (status = 401, body = ProblemDoc)))]
async fn flows_schema() -> Json<Schema> {
    Json(schema::schema())
}

/// Save a flow: its next version, or version 1 for a new key. While the saved flows are the
/// source. The flow is held to the checks at save with what the installation
/// offers (the toolkit, its queue roots). A flow with a step that needs the step runner, where
/// no node runs it, saves as a draft (`draft`), which Apply refuses.
#[utoipa::path(put, path = "/api/v1/processing/flows/{key}", tag = "processing", request_body = Object,
    params(("key" = String, Path, description = "The flow's key")),
    responses((status = 200, body = FlowDetail),
        (status = 400, description = "A field is wrong; `spot` says where (step, part, column, field) when it lies in one place", body = ProblemDoc),
        (status = 403, body = ProblemDoc),
        (status = 409, description = "`singularr.flows_folder`: the flows folder is in force", body = ProblemDoc),
        (status = 422, description = "`singularr.flow_refused`: one of the refusals at save, with its `spot`", body = ProblemDoc),
        (status = 401, body = ProblemDoc)))]
async fn flows_save(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(key): ApiPath<String>,
    ApiJson(body): ApiJson<Value>,
) -> AppResult<Response> {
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
    let targets = folder_targets(&state, [&flow]).await?;
    if let Some(no) = refusal(&state, &flow, folder.as_deref(), &targets) {
        return Ok(no);
    }
    flows::save(&state.pool, &state.journal, &flow, "saved", &caller.actor()).await?;
    let f = one(&state, &key, folder.as_deref()).await?;
    let tdarr = list_state(&state, &key, folder.as_deref()).await?;
    let runs = run_counts(&state).await?.remove(&key).unwrap_or_default();
    let at = offers(&state, folder.as_deref(), runner_ready(&state));
    Ok(Json(detail(&f, folder.as_deref(), &at, tdarr, runs, true)).into_response())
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
                flow: version_body(v.body),
            })
            .collect(),
    }))
}

/// A version's body as the model writes it: read with the words of earlier releases (a probe's
/// `clean`, `grainy`, `grainy_when`), written with today's, so two versions of the same settings
/// compare as the same. A body the model does not read is answered as stored.
fn version_body(body: Value) -> Value {
    match Flow::from_json(body.clone()) {
        Ok(flow) => flows::body_of(&flow),
        Err(_) => body,
    }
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
/// Each flow is held to the checks at save; one that does not pass saves nothing.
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
            let targets = folder_targets(&state, [&flow]).await?;
            if let Some(no) = refusal(&state, &flow, folder.as_deref(), &targets) {
                return Ok(no);
            }
            let version = flows::save(&state.pool, &state.journal, &flow, "import", &actor).await?;
            saved.push(ImportedFlow {
                key: flow.key,
                version,
            });
        }
        None => {
            let Some(folder) = folder
                .as_deref()
                .filter(|_| state.config.flows_path.is_some())
            else {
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
            let targets = folder_targets(&state, folder.flows.iter().map(|(_, f)| f)).await?;
            for (_, flow) in &folder.flows {
                if let Some(no) = refusal(&state, flow, Some(folder), &targets) {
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

/// Why a write of a flow's documents cannot go out now: the worker's actions it needs read, or
/// the sync off. `None` when it can.
fn cannot_write(state: &AppState, service: &str, name: &str, actions: &[&str]) -> Option<String> {
    let access = state.engines.access.of(service);
    if actions.iter().any(|a| !access.allows(a)) {
        return Some(needs_access(name));
    }
    (!state.config.sync.enabled).then(|| SYNC_OFF.to_string())
}

/// What Tdarr holds under a flow's ids, read now while the sync runs. `None`: it could not be read,
/// or the sync is off; what the setup pass read last is not shown in its place.
async fn held_now(
    state: &AppState,
    processor: &Arc<dyn Processor>,
    key: &str,
    variants: &[Option<String>],
    roots: &[String],
) -> Option<Held> {
    if !state.config.sync.enabled {
        return None;
    }
    match controller::read_held(processor, key, variants, roots).await {
        Ok(held) => Some(held),
        Err(e) => {
            tracing::warn!(flow = %key, error = %e, "Tdarr could not be read for a flow");
            None
        }
    }
}

/// The stock graph uses the installed plugin contracts. Confirm them again when writing.
async fn written_for(
    state: &AppState,
    flow: &Flow,
    folder: Option<&Folder>,
    worker: Option<&Arc<dyn Processor>>,
) -> Result<singularr_core::flow::compile::Compiled, String> {
    written_with(state, flow, folder, worker)
        .await
        .map(|(c, _)| c)
}

/// What the compiler writes, with the Tdarr version the native form read its catalog at. The
/// native form reads Tdarr's plugin catalog now: a plugin missing refuses the write, naming it.
/// The step runner's form reads which step runner Tdarr has now.
async fn written_with(
    state: &AppState,
    flow: &Flow,
    folder: Option<&Folder>,
    worker: Option<&Arc<dyn Processor>>,
) -> Result<(singularr_core::flow::compile::Compiled, Option<String>), String> {
    // A saved version or pinned file can predate a folder library.
    // Refuse an invalid handoff before reading the worker catalog.
    let targets = folder_targets(state, [flow])
        .await
        .map_err(|_| "Could not check the selected folder libraries".to_string())?;
    if !targets.is_empty() {
        let mut at = offers(state, folder, false);
        at.folder_libraries = &targets;
        flow.check_save(&at).map_err(|e| e.to_string())?;
    }
    let catalog = if flows::native_on(flow, folder) {
        Some(catalog_of(state, worker, &singularr_core::flow::native::PLUGINS).await?)
    } else if flows::runner_on(flow, folder) {
        let plugin = singularr_core::flow::compile::STEP_PLUGIN;
        Some(catalog_of(state, worker, &[plugin]).await?)
    } else {
        None
    };
    let written = flows::written(
        flow,
        folder,
        catalog.as_ref(),
        flows::speech(&state.engines),
    )?;
    check_stock_worker(state, flow, worker).await?;
    Ok((written, catalog.map(|c| c.tdarr)))
}

/// Tdarr's plugin catalog, read now, for these plugins: each at the newest version the worker
/// runs. Read only.
async fn catalog_of(
    state: &AppState,
    worker: Option<&Arc<dyn Processor>>,
    plugins: &[&str],
) -> Result<singularr_core::flow::native::Catalog, String> {
    if !state.config.sync.enabled {
        return Err("Enable sync to read Tdarr's plugin catalog".into());
    }
    let worker = worker.ok_or("Configure Tdarr to read its plugin catalog")?;
    let read = worker
        .flow_plugins(plugins)
        .await
        .map_err(|e| e.to_string())?;
    Ok(singularr_core::flow::native::Catalog {
        tdarr: read.server,
        plugins: read.versions,
        inputs: read.inputs,
    })
}

pub(super) async fn check_stock_worker(
    state: &AppState,
    flow: &Flow,
    worker: Option<&Arc<dyn Processor>>,
) -> Result<(), String> {
    if flow.output.to == singularr_core::flow::To::CheckOnly {
        if !state.config.sync.enabled {
            return Err("Enable sync to check the installed Tdarr plugins".into());
        }
        let worker = worker.ok_or("Configure Tdarr to check the installed plugins")?;
        let health = flow.stock_health().map_err(|e| e.to_string())?;
        worker
            .check_health_plugins(health.id())
            .await
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// The flow in Tdarr: its state there against what was last applied (Missing, Available,
/// Degraded), how Tdarr differs from it (Show difference), what the compiler writes now and how
/// Tdarr differs from that (what Apply writes), Apply and Restore with what each needs, the last
/// apply that failed, the worker libraries the flow replaces, and Tdarr's own screen. Tdarr is
/// read now while the sync runs; while it cannot be, the state is `unknown`. The libraries listed
/// are those of the queue roots the flow serves, and one of another root only while Tdarr holds
/// it.
#[utoipa::path(get, path = "/api/v1/processing/flows/{key}/tdarr", tag = "processing",
    params(("key" = String, Path, description = "The flow's key")),
    responses((status = 200, body = TdarrCard), (status = 404, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn flows_tdarr(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(key): ApiPath<String>,
) -> AppResult<Json<TdarrCard>> {
    let folder = folder_of(&state, false).await;
    let f = one(&state, &key, folder.as_deref()).await?;
    let worker = tdarr(&state);
    let service = worker.as_ref().map(|(p, _)| p.id().to_string());
    let applied = store::last_apply(&state.pool, &key)
        .await?
        .filter(|a| Some(&a.integration) == service.as_ref());
    let pending = store::open_apply(&state.pool, &key).await?;
    // The last apply that failed, while none went through after it.
    let failed = match &service {
        Some(s) => store::last_failed_apply(&state.pool, &key, s, None)
            .await?
            .filter(|x| applied.as_ref().is_none_or(|a| x.id > a.id)),
        None => None,
    };
    let compiled = written_for(
        &state,
        &f.flow,
        folder.as_deref(),
        worker.as_ref().map(|(p, _)| p),
    )
    .await;
    let (written, written_error) = match &compiled {
        Ok(c) => (serde_json::to_value(c).ok(), None),
        Err(why) => (None, Some(why.clone())),
    };
    let now = compiled.as_ref().ok().map(Documents::of_compiled);
    let last = applied.as_ref().map(Documents::of_apply);
    let roots = controller::roots_of(
        &installation_roots(folder.as_deref()),
        &last.as_ref().map(Documents::roots).unwrap_or_default(),
    );
    let variants = controller::variants_of(
        &now.as_ref().map(|w| w.variants(&key)).unwrap_or_default(),
        &last.as_ref().map(|l| l.variants(&key)).unwrap_or_default(),
    );
    // A variant Tdarr still holds that neither names, its removal failed: listed too.
    let variants = match &worker {
        Some((p, _)) => controller::variants_of(&variants, &controller::read_variants(p, &key)),
        None => variants,
    };
    let variants = if variants.is_empty() {
        vec![None]
    } else {
        variants
    };
    let held = match &worker {
        Some((p, _)) => held_now(&state, p, &key, &variants, &roots).await,
        None => None,
    };
    let tdarr_state = controller::state_of(&key, last.as_ref(), held.as_ref());
    let difference = match (&last, &held) {
        (Some(l), Some(h)) => controller::differences(&key, l, h),
        _ => Vec::new(),
    };
    let to_apply = match (&now, &held) {
        (Some(w), Some(h)) => controller::differences(&key, w, h),
        _ => Vec::new(),
    };
    let needed = now.as_ref().is_some_and(|w| {
        last.as_ref().is_none_or(|l| l.hash() != w.hash()) || to_apply.iter().any(|d| !d.same())
    });
    let removes = to_apply.iter().any(|d| !d.written);
    let (apply_reason, restore_reason) = match &worker {
        Some((p, named)) => {
            let mut actions = vec![FLOW_WRITE, LIBRARY_WRITE];
            if removes {
                actions.push(LIBRARY_REMOVE);
            }
            let missing_grant = REPLACE_NEEDS
                .iter()
                .find_map(|act| caller.may(Need::act(Area::Processing, p.id(), act)).err())
                .map(|e| e.to_string());
            let held_back = missing_grant
                .clone()
                .or_else(|| cannot_write(&state, p.id(), &named.name, &actions));
            // A restore whose update Tdarr does not take as written falls back to a replace: it
            // needs the removals as well as the writes.
            let restore_held =
                missing_grant.or_else(|| cannot_write(&state, p.id(), &named.name, &REPLACE_NEEDS));
            let usage = store::stock_use(
                &mut *state.pool.acquire().await?,
                &key,
                p.id(),
                applied.as_ref().map(|a| (a.version, a.hash.as_str())),
            )
            .await?;
            let waiting = |blocked: bool| {
                blocked
                    .then(|| "A health check is using this flow".to_string())
                    .or_else(|| {
                        pending
                            .as_ref()
                            .map(|_| "Waiting for the last apply".to_string())
                    })
            };
            let apply = written_error
                .clone()
                .or_else(|| held_back.clone())
                .or_else(|| waiting(usage.open));
            let restore = if applied.is_none() {
                Some("Never applied".to_string())
            } else if tdarr_state == InTdarr::Available {
                Some("Nothing to restore".to_string())
            } else {
                restore_held.or_else(|| waiting(usage.blocks_restore))
            };
            (apply, restore)
        }
        None => (
            Some("Needs a Tdarr integration".to_string()),
            Some("Needs a Tdarr integration".to_string()),
        ),
    };
    // The first variant's flow; every variant's library. The difference lists hold each flow.
    let id = variant_flow_id(&key, variants[0].as_deref());
    // The roots the flow serves, and another root's library only while Tdarr holds it.
    let served = roots_of(&f.flow, folder.as_deref());
    let live = LiveView {
        flow: held.as_ref().and_then(|h| h.flow_of(&key, &id).cloned()),
        libraries: variants
            .iter()
            .flat_map(|v| roots.iter().map(move |root| (v, root)))
            .filter_map(|(v, root)| {
                let lib = variant_library_id(&key, v.as_deref(), root);
                let document = held.as_ref().and_then(|h| h.libraries.get(&lib).cloned());
                (served.contains(root) || document.is_some()).then(|| LiveLibrary {
                    document,
                    id: lib,
                    root: root.clone(),
                })
            })
            .collect(),
        id,
    };
    let setup = worker.as_ref().and_then(|(p, _)| p.setup());
    // The link to open Tdarr: never with a user, a password or a query in it.
    let open = service
        .as_deref()
        .and_then(|s| state.config.integration(s))
        .and_then(|i| i.web_url.as_deref().or(i.url.as_deref()))
        .map(crate::core::config::redact_url)
        .filter(|url| url != crate::core::config::NOT_AN_ADDRESS);
    let preview = match (&worker, &applied, &held) {
        (Some((p, _)), Some(a), Some(h)) if tdarr_state == InTdarr::Degraded => {
            let reason = caller
                .may(Need::change(Area::Processing, "flows"))
                .err()
                .map(|e| e.to_string())
                .or_else(|| apply_reason.clone())
                .or_else(|| restore_reason.clone());
            Some(if let Some(reason) = reason {
                Err(reason)
            } else if !store::can_adopt(&mut *state.pool.acquire().await?, &key, a.version, a.id)
                .await?
            {
                Err("Finish or cancel open runs and check for a newer flow version.".to_string())
            } else {
                adopt::candidate(&state, &f, folder.as_deref(), p, a, h)
                    .await
                    .map(|edit| AdoptRequest {
                        applied: a.id,
                        hash: edit.docs.hash(),
                    })
            })
        }
        _ => None,
    };
    let (adopt, adopt_reason) = match preview {
        Some(Ok(request)) => (Some(request), None),
        Some(Err(why)) => (None, Some(why)),
        None => (None, None),
    };
    Ok(Json(TdarrCard {
        adopt,
        adopt_reason,
        key,
        read: held.is_some(),
        state: tdarr_state,
        applied_version: applied.as_ref().map(|a| a.version),
        applied: applied.as_ref().map(AppliedView::of),
        pending: pending.as_ref().map(AppliedView::of),
        failed: failed.as_ref().map(FailedView::of),
        difference,
        apply: ApplyView {
            enabled: apply_reason.is_none(),
            reason: apply_reason,
            needed,
            hash: now.as_ref().map(Documents::hash),
            difference: to_apply,
        },
        restore: RestoreView {
            enabled: restore_reason.is_none(),
            reason: restore_reason,
        },
        open,
        written,
        written_error,
        live,
        replaces: setup
            .as_ref()
            .map(|s| flows::replaced(&f.flow, s))
            .unwrap_or_default(),
        worker: worker.map(|(_, n)| n),
    }))
}

/// The problem of a write that cannot start: a worker, a key whose `processing` grant leaves
/// one of the worker's actions out, its access, the sync. The worker and its name when it can.
fn writer(
    state: &AppState,
    caller: &Caller,
    actions: &[&str],
) -> Result<(Arc<dyn Processor>, String), Box<Response>> {
    let Some((processor, named)) = tdarr(state) else {
        return Err(Box::new(problem(
            StatusCode::CONFLICT,
            "singularr.conflict",
            "No worker",
            "Needs a Tdarr integration.",
        )));
    };
    for action in actions {
        if let Err(e) = caller.may(Need::act(Area::Processing, processor.id(), action)) {
            return Err(Box::new(e.into_response()));
        }
    }
    let access = state.engines.access.of(processor.id());
    if let Some(action) = actions.iter().find(|a| !access.allows(a)) {
        return Err(Box::new(super::processing::not_allowed(read_only_words(
            access.label(action),
            &named.name,
        ))));
    }
    if !state.config.sync.enabled {
        return Err(Box::new(problem(
            StatusCode::CONFLICT,
            "singularr.conflict",
            "Not changed",
            format!("{SYNC_OFF}."),
        )));
    }
    Ok((processor, named.name))
}

/// What Apply and Restore answer for how their write ended: 200 with what Tdarr holds after
/// (`unknown` when it could not be read back), 202 while its acts are on their way, a problem
/// naming the act that did not go through.
/// What an apply's read-back says of the documents it wrote. A flow it did not write (a variant
/// no longer made, its removal enqueued after the read) is no part of it: a clean Apply that
/// drops a variant is Available.
fn in_tdarr_after(read_back: Option<&[DocumentDifference]>) -> InTdarr {
    let Some(r) = read_back else {
        return InTdarr::Unknown;
    };
    let ours = || r.iter().filter(|d| d.written || d.document != "flow");
    if ours().any(|d| d.written && !d.in_tdarr) {
        InTdarr::Missing
    } else if ours().any(|d| !d.same()) {
        InTdarr::Degraded
    } else {
        InTdarr::Available
    }
}

fn written_answer(key: &str, name: &str, outcome: Outcome) -> Response {
    match outcome {
        Outcome::Done { apply, read_back } => {
            let state = in_tdarr_after(read_back.as_deref());
            Json(ApplyAnswer {
                key: key.to_string(),
                apply: AppliedView::of(&apply),
                state,
                read_back: read_back.unwrap_or_default(),
            })
            .into_response()
        }
        Outcome::Pending { apply } => (
            StatusCode::ACCEPTED,
            Json(ApplyAnswer {
                key: key.to_string(),
                apply: AppliedView::of(&apply),
                state: InTdarr::Unknown,
                read_back: Vec::new(),
            }),
        )
            .into_response(),
        Outcome::AdoptionChanged => problem(
            StatusCode::CONFLICT,
            "singularr.conflict",
            "Flow changed",
            "Review the current flow and finish or cancel any open runs before adopting.",
        ),
        Outcome::OverlappingFlow => problem(
            StatusCode::CONFLICT,
            "singularr.conflict",
            "Worker key in use",
            "An older flow shares a worker ID with this flow. Copy it under an unrelated key and verify the copy before retiring the old flow.",
        ),
        Outcome::StockRunOpen => problem(
            StatusCode::CONFLICT,
            "singularr.busy",
            "Flow in use",
            "Wait for the open health check to finish before changing its Tdarr flow.",
        ),
        Outcome::Busy { act } => titled(
            StatusCode::CONFLICT,
            "singularr.busy",
            "Busy",
            format!("{} is on its way.", controller_acts::label(&act)),
        )
        .with_act(act.id)
        .into_response(),
        Outcome::Failed { act: Some(act), .. } => failed(name, &act),
        // Its flow was written, and another change of one of its libraries held the rest back.
        Outcome::Failed { apply, act: None } => {
            let why = FailedView::of(&apply);
            titled(
                StatusCode::CONFLICT,
                "singularr.busy",
                "Busy",
                format!(
                    "{}: another change of it is on its way.",
                    why.label.as_deref().unwrap_or("A library's write")
                ),
            )
            .into_response()
        }
    }
}

/// The problem of an apply one of whose acts failed: one sentence, the act's own words kept on it.
fn failed(name: &str, act: &Act) -> Response {
    let reason = outbox::reason(act.error_class.as_deref(), act.error.as_deref());
    let label = controller_acts::label(act);
    let (status, code, title) = match act.error_class.as_deref().unwrap_or("") {
        outbox::ACCESS => (
            StatusCode::FORBIDDEN,
            "singularr.not_allowed",
            "Not allowed",
        ),
        outbox::REFUSED => (
            StatusCode::UNPROCESSABLE_ENTITY,
            "singularr.refused",
            "Refused",
        ),
        "unreachable" => (StatusCode::BAD_GATEWAY, "singularr.upstream", "Not reached"),
        _ => (StatusCode::CONFLICT, "singularr.conflict", "Not applied"),
    };
    let detail = match act.error_class.as_deref() {
        Some(outbox::REFUSED) => format!("{name} refused {label}: {reason}."),
        Some("unreachable") => format!("Could not reach {name}."),
        _ => format!("{label}: {reason}."),
    };
    titled(status, code, title, detail)
        .with_act(act.id)
        .into_response()
}

/// Write the flow's version to Tdarr: the Tdarr flow and a library per queue root the compiler
/// writes now, and the removal of a library of a root the flow no longer serves. While the
/// worker's `flow-write` and `library-write` (and `library-remove` for a removal) have write
/// access and the sync runs. With `hash`, nothing is written once the flow writes another
/// document than the caller was shown. Each document is an act: a read confirms that Tdarr holds
/// it as written, and Tdarr is read again at the end. A document Tdarr's update leaves otherwise
/// than written is replaced while its removal has write access; else its act fails with that
/// reason.
#[utoipa::path(post, path = "/api/v1/processing/flows/{key}/apply", tag = "processing", request_body = ApplyRequest,
    params(("key" = String, Path, description = "The flow's key")),
    responses((status = 200, body = ApplyAnswer),
        (status = 202, description = "Its acts are on their way after 30 s", body = ApplyAnswer),
        (status = 400, body = ProblemDoc),
        (status = 403, description = "A key whose grants leave one of the worker's actions out; or `singularr.not_allowed`: the worker's action is read-only", body = ProblemDoc),
        (status = 404, body = ProblemDoc),
        (status = 409, description = "`singularr.busy`: a change of one of its documents is on its way; `singularr.conflict`: the flow changed, writes nothing yet, the sync is off, or an act did not go through", body = ProblemDoc),
        (status = 422, description = "`singularr.refused`: Tdarr said no", body = ProblemDoc),
        (status = 502, body = ProblemDoc),
        (status = 401, body = ProblemDoc)))]
async fn flows_apply(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(key): ApiPath<String>,
    ApiJson(req): ApiJson<ApplyRequest>,
) -> AppResult<Response> {
    let folder = folder_of(&state, false).await;
    let f = one(&state, &key, folder.as_deref()).await?;
    let (processor, name) = match writer(&state, &caller, &[FLOW_WRITE, LIBRARY_WRITE]) {
        Ok(w) => w,
        Err(r) => return Ok(*r),
    };
    // The integration can apply new documents without removal access. A delegated
    // principal must cover replacement before any work is queued; actual external
    // removals are rechecked at the point of use.
    for action in [FLOW_REMOVE, LIBRARY_REMOVE] {
        caller.may(Need::act(Area::Processing, processor.id(), action))?;
    }
    let (compiled, tdarr_version) =
        match written_with(&state, &f.flow, folder.as_deref(), Some(&processor)).await {
            Ok(c) => c,
            Err(why) => {
                return Ok(problem(
                    StatusCode::CONFLICT,
                    "singularr.conflict",
                    "Nothing to write",
                    format!("{why}."),
                ));
            }
        };
    let written = Documents::of_compiled(&compiled);
    if req.hash.as_deref().is_some_and(|h| h != written.hash()) {
        return Ok(problem(
            StatusCode::CONFLICT,
            "singularr.conflict",
            "Changed",
            "The flow writes other documents than were shown.",
        ));
    }
    let Some(version) = f.version else {
        return Ok(problem(
            StatusCode::CONFLICT,
            "singularr.conflict",
            "Not recorded",
            "The flow's file changed since it was recorded.",
        ));
    };
    // A library of a root the flow no longer serves, or of a variant it no longer makes, is
    // removed: what Tdarr holds at every root, of every variant. A variant's flow goes once the
    // apply is applied (`controller::write`).
    let last = store::last_apply(&state.pool, &key)
        .await?
        .filter(|a| a.integration == processor.id())
        .map(|a| Documents::of_apply(&a));
    let roots = controller::roots_of(
        &installation_roots(folder.as_deref()),
        &last.as_ref().map(Documents::roots).unwrap_or_default(),
    );
    let variants = controller::variants_of(
        &controller::variants_of(
            &written.variants(&key),
            &last.as_ref().map(|l| l.variants(&key)).unwrap_or_default(),
        ),
        &controller::read_variants(&processor, &key),
    );
    let held = controller::read_held(&processor, &key, &variants, &roots)
        .await
        .map_err(|e| {
            tracing::warn!(flow = %key, error = %e, "Tdarr could not be read before an apply");
            AppError::Upstream(format!("Could not reach {name}."))
        })?;
    let remove: Vec<String> = controller::differences(&key, &written, &held)
        .into_iter()
        .filter(|d| !d.written && d.in_tdarr && d.document == "library")
        .map(|d| d.id)
        .collect();
    let plugins = serde_json::to_value(&compiled.plugins).unwrap_or_default();
    if !remove.is_empty()
        && let Err(r) = writer(&state, &caller, &[LIBRARY_REMOVE])
    {
        return Ok(*r);
    }
    let outbox = state.outbox();
    let actor = caller.actor();
    let outcome = controller::write(
        &state.pool,
        &state.journal,
        &outbox,
        &processor,
        &Ask {
            key: &key,
            version,
            kind: "apply",
            written: &written,
            adopting: None,
            remove: &remove,
            tdarr_version: tdarr_version.as_deref(),
            plugins: &plugins,
            service: processor.id(),
            actor: &actor,
        },
    )
    .await?;
    Ok(written_answer(&key, &name, outcome))
}

/// Confirmation of the specific applied version and the compiled settings reviewed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AdoptRequest {
    pub applied: i64,
    pub hash: String,
}

/// Save an edit read from Tdarr as a new version and apply it. The flow must be
/// editable, all replacement actions allowed and the reviewed graph unchanged.
#[utoipa::path(post, path = "/api/v1/processing/flows/{key}/adopt", tag = "processing",
    params(("key" = String, Path, description = "The flow's key")),
    request_body = AdoptRequest,
    responses((status = 200, body = ApplyAnswer), (status = 202, body = ApplyAnswer),
        (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc),
        (status = 404, body = ProblemDoc), (status = 409, body = ProblemDoc),
        (status = 422, body = ProblemDoc), (status = 502, body = ProblemDoc)))]
async fn flows_adopt(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(key): ApiPath<String>,
    ApiJson(req): ApiJson<AdoptRequest>,
) -> AppResult<Response> {
    if flows::origin(&state.settings) == Origin::File {
        return Ok(pinned(&state));
    }
    let (worker, name) = match writer(&state, &caller, &REPLACE_NEEDS) {
        Ok(value) => value,
        Err(response) => return Ok(*response),
    };
    let conflict = |why: &str| {
        problem(
            StatusCode::CONFLICT,
            "singularr.conflict",
            "Cannot adopt",
            why.to_owned(),
        )
    };
    let folder = folder_of(&state, true).await;
    let f = one(&state, &key, folder.as_deref()).await?;
    let Some(last) = store::last_apply(&state.pool, &key)
        .await?
        .filter(|a| a.integration == worker.id() && a.id == req.applied)
    else {
        return Ok(conflict("Review the latest applied version."));
    };
    // Adoption can edit plugin settings, never the library selection.
    // Name an invalid destination before the compiler reduces it to text.
    if f.version == Some(last.version) {
        let targets = folder_targets(&state, [&f.flow]).await?;
        if !targets.is_empty()
            && let Some(no) = refusal(&state, &f.flow, folder.as_deref(), &targets)
        {
            return Ok(no);
        }
    }
    let docs = Documents::of_apply(&last);
    let roots = controller::roots_of(&installation_roots(folder.as_deref()), &docs.roots());
    let variants = controller::variants_of(
        &docs.variants(&key),
        &controller::read_variants(&worker, &key),
    );
    let Some(held) = held_now(&state, &worker, &key, &variants, &roots).await else {
        return Ok(conflict("Could not read the current worker flow."));
    };
    let edit = match adopt::candidate(&state, &f, folder.as_deref(), &worker, &last, &held).await {
        Ok(edit) if edit.docs.hash() == req.hash => edit,
        Ok(_) => return Ok(conflict("The settings changed. Review the new difference.")),
        Err(why) => return Ok(conflict(&why)),
    };
    let targets = folder_targets(&state, [&edit.flow]).await?;
    if let Some(no) = refusal(&state, &edit.flow, folder.as_deref(), &targets) {
        return Ok(no);
    }
    let outcome = controller::write(
        &state.pool,
        &state.journal,
        &state.outbox(),
        &worker,
        &Ask {
            key: &key,
            version: last.version,
            kind: "apply",
            written: &edit.docs,
            adopting: Some((&edit.flow, last.id)),
            remove: &[],
            tdarr_version: edit.tdarr.as_deref(),
            plugins: &edit.plugins,
            service: worker.id(),
            actor: &caller.actor(),
        },
    )
    .await?;
    Ok(written_answer(&key, &name, outcome))
}

/// What Restore needs at write access: the writes, and the removals of the replace a write falls
/// back to when Tdarr's update leaves the document otherwise than written.
const REPLACE_NEEDS: [&str; 4] = [FLOW_WRITE, LIBRARY_WRITE, FLOW_REMOVE, LIBRARY_REMOVE];

/// Write the documents last applied to Tdarr again: the flow changed in Tdarr is as applied after.
/// While the worker's `flow-write`, `library-write`, `flow-remove` and
/// `library-remove` have write access and the sync runs: a document Tdarr's update leaves
/// otherwise than written is replaced, removed and inserted whole. A flow never applied has
/// nothing to restore.
#[utoipa::path(post, path = "/api/v1/processing/flows/{key}/restore", tag = "processing",
    params(("key" = String, Path, description = "The flow's key")),
    responses((status = 200, body = ApplyAnswer),
        (status = 202, description = "Its acts are on their way after 30 s", body = ApplyAnswer),
        (status = 403, description = "A key whose grants leave one of the worker's actions out; or `singularr.not_allowed`: the worker's action is read-only", body = ProblemDoc),
        (status = 404, body = ProblemDoc),
        (status = 409, description = "`singularr.busy`: a change of one of its documents is on its way; `singularr.conflict`: never applied, the sync is off, or an act did not go through", body = ProblemDoc),
        (status = 422, description = "`singularr.refused`: Tdarr said no", body = ProblemDoc),
        (status = 502, body = ProblemDoc),
        (status = 401, body = ProblemDoc)))]
async fn flows_restore(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(key): ApiPath<String>,
) -> AppResult<Response> {
    let folder = folder_of(&state, false).await;
    one(&state, &key, folder.as_deref()).await?;
    let (processor, name) = match writer(&state, &caller, &REPLACE_NEEDS) {
        Ok(w) => w,
        Err(r) => return Ok(*r),
    };
    let Some(last) = store::last_apply(&state.pool, &key)
        .await?
        .filter(|a| a.integration == processor.id())
    else {
        return Ok(problem(
            StatusCode::CONFLICT,
            "singularr.conflict",
            "Never applied",
            "The flow was never applied to this worker.",
        ));
    };
    let written = Documents::of_apply(&last);
    let outbox = state.outbox();
    let actor = caller.actor();
    let outcome = controller::write(
        &state.pool,
        &state.journal,
        &outbox,
        &processor,
        &Ask {
            key: &key,
            version: last.version,
            kind: "restore",
            written: &written,
            adopting: None,
            remove: &[],
            tdarr_version: last.tdarr_version.as_deref(),
            plugins: &last.plugins,
            service: processor.id(),
            actor: &actor,
        },
    )
    .await?;
    Ok(written_answer(&key, &name, outcome))
}

/// Delete a flow: it is no longer in force; its versions and applies are kept, and a save of its
/// key brings it back. In Tdarr each of its libraries' processing is turned off at once
/// (`processLibrary` false), each library is removed once no open run lies in its folders, and the
/// flow once no library of it is left; the route carries this as far as it goes within 30 s, and
/// the setup pass carries on with what is left. While the saved flows are the source. A flow
/// ever applied needs the worker's `library-write`, `library-remove` and `flow-remove` with write
/// access (and a key a grant that covers them), the sync, and Tdarr read: else nothing is
/// removed.
#[utoipa::path(delete, path = "/api/v1/processing/flows/{key}", tag = "processing",
    params(("key" = String, Path, description = "The flow's key")),
    responses((status = 200, body = RemoveAnswer),
        (status = 403, description = "A key whose grants leave one of the worker's actions out; or `singularr.not_allowed`: one of the worker's actions is read-only", body = ProblemDoc),
        (status = 404, body = ProblemDoc),
        (status = 409, description = "`singularr.flows_folder`: the flows folder is in force; `singularr.busy`: an apply of it is on its way; `singularr.conflict`: the sync is off", body = ProblemDoc),
        (status = 502, body = ProblemDoc),
        (status = 401, body = ProblemDoc)))]
async fn flows_remove(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(key): ApiPath<String>,
) -> AppResult<Response> {
    if flows::origin(&state.settings) == Origin::File {
        return Ok(pinned(&state));
    }
    let Some(row) = store::flow(&state.pool, &key).await? else {
        return Err(AppError::not_found(format!("There is no flow `{key}`.")));
    };
    if let Some(open) = store::open_apply(&state.pool, &key).await? {
        return Ok(titled(
            StatusCode::CONFLICT,
            "singularr.busy",
            "Busy",
            format!("Apply {} of the flow is on its way.", open.id),
        )
        .into_response());
    }
    let worker = tdarr(&state);
    let applied = match &worker {
        Some((p, _)) => store::ever_applied(&state.pool, &key, p.id()).await?,
        None => false,
    };
    // A flow that was ever applied is removed only while its libraries can be turned off now.
    let writer_of = if applied {
        let (processor, name) = match writer(
            &state,
            &caller,
            &[LIBRARY_WRITE, LIBRARY_REMOVE, FLOW_REMOVE],
        ) {
            Ok(w) => w,
            Err(r) => return Ok(*r),
        };
        if let Err(e) = processor.read_setup().await {
            tracing::warn!(flow = %key, error = %e, "Tdarr could not be read before a flow's removal");
            return Err(AppError::Upstream(format!("Could not reach {name}.")));
        }
        Some(processor)
    } else {
        None
    };
    let actor = caller.actor();
    let mut tx = state.journal.begin(&state.pool).await?;
    store::lock_flow(tx.conn(), &key).await?;
    if let Some(worker) = &writer_of
        && !singularr_core::flow::native::ends_like_a_variant(&key)
        && store::overlapping_flow(tx.conn(), &key, worker.id()).await?
    {
        return Ok(problem(
            StatusCode::CONFLICT,
            "singularr.conflict",
            "Worker key in use",
            "Copy and retire the older flow with a variant ending before removing this flow.",
        ));
    }
    if !store::remove_flow(tx.conn(), &key, &actor).await? {
        return Err(AppError::not_found(format!("There is no flow `{key}`.")));
    }
    tx.append_one(event(
        controller::REMOVED,
        "flow",
        key.as_str(),
        &actor,
        json!({"key": key, "name": row.name}),
    ))
    .await?;
    tx.commit().await?;
    let (read, steps) = match &writer_of {
        Some(p) => match controller::remove_now(
            &state.pool,
            &state.journal,
            &state.engines,
            p,
            &key,
            &actor,
        )
        .await
        {
            Ok(steps) => (true, steps),
            Err(RemovalError::Unread(e)) => {
                tracing::warn!(flow = %key, error = %e, "Tdarr could not be read for a flow's removal: the setup pass carries it on");
                (false, Vec::new())
            }
            Err(RemovalError::Db(e)) => return Err(e.into()),
        },
        None => (true, Vec::new()),
    };
    Ok(Json(RemoveAnswer {
        key,
        worker: worker.map(|(_, n)| n).filter(|_| applied),
        read,
        tdarr: steps,
    })
    .into_response())
}

/// The flows that need the owner's look, as items of the attention list: each flow in force that
/// was applied to a worker and that the setup pass last found Degraded or Missing there, since
/// when it found it so. No push goes out for it.
pub async fn attention(state: &AppState) -> AppResult<Vec<Attention>> {
    let Some((processor, named)) = tdarr(state) else {
        return Ok(Vec::new());
    };
    let seen = controller::seen(&state.pool, processor.id()).await?;
    let applied = store::last_applies(&state.pool).await?;
    let names: BTreeMap<String, String> = store::flows(&state.pool)
        .await?
        .into_iter()
        .map(|f| (f.key, f.name))
        .collect();
    Ok(seen
        .flows
        .iter()
        .filter(|(key, s)| {
            matches!(s.state.as_str(), "degraded" | "missing")
                && names.contains_key(*key)
                && applied_of(&applied, key, Some(processor.id())).is_some()
        })
        .map(|(key, s)| Attention {
            id: format!("flow-{key}"),
            kind: "flow".to_string(),
            title: names.get(key).cloned().unwrap_or_else(|| key.clone()),
            detail: if s.state == "degraded" {
                format!("Degraded in {}", named.name)
            } else {
                format!("Missing in {}", named.name)
            },
            tone: if s.state == "missing" { "bad" } else { "warn" }.to_string(),
            since: Some(s.since),
            act: None,
            page: None,
            hold_until: None,
            holds: Vec::new(),
        })
        .collect())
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
        .route("/processing/flows/schema", get(flows_schema))
        .route("/processing/step-runner", get(step_runner))
        .route(
            "/processing/flows/{key}",
            get(flows_one).put(flows_save).delete(flows_remove),
        )
        .route("/processing/flows/{key}/versions", get(flows_versions))
        .route("/processing/flows/{key}/export", get(flows_export))
        .route("/processing/flows/{key}/tdarr", get(flows_tdarr))
        .route("/processing/flows/{key}/apply", post(flows_apply))
        .route("/processing/flows/{key}/adopt", post(flows_adopt))
        .route("/processing/flows/{key}/restore", post(flows_restore))
        .route("/processing/flows/{key}/parity", get(flows_parity))
}

#[derive(OpenApi)]
#[openapi(paths(
    flows_list,
    flows_schema,
    step_runner,
    flows_one,
    flows_save,
    flows_versions,
    flows_export,
    flows_import,
    flows_tdarr,
    flows_apply,
    flows_adopt,
    flows_restore,
    flows_remove,
    flows_parity
))]
struct FlowsDoc;

/// The flows routes' part of the OpenAPI document.
pub fn openapi() -> utoipa::openapi::OpenApi {
    FlowsDoc::openapi()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_legacy_toolkit_keeps_speech_and_losing_it_blocks_apply() {
        use singularr_core::flow::compile::Controller;
        let old = Controller {
            launcher: Some("/toolkit/run".into()),
            ..Controller::default()
        };
        let mut folder = Folder {
            controller: Some(old),
            ..Folder::default()
        };
        let flow = Flow::from_json(json!({"key":"spoken", "name":"Spoken",
            "steps":[{"kind":"audio", "codec":"opus", "asr":true}],
            "output":{"to":"manager"}}))
        .unwrap();
        let toolkit = controller_view(Some(&folder), None, false);
        assert!(toolkit.runner && toolkit.speech);
        let at = flows::installation(folder.controller.as_ref(), false, false);
        assert!(at.runner.speech());
        assert!(flow.check_save(&at).is_ok());
        assert_eq!(flow.draft(&at), None);
        folder.controller = Some(Controller::default());
        let none = controller_view(Some(&folder), None, false);
        assert!(!none.runner && !none.speech);
        // Tdarr's step runner takes its place, and a connected service names the language.
        let own = controller_view(Some(&folder), Some("1.0.0".into()), true);
        assert!(own.runner && own.step_runner.fits && own.speech);
        let old = controller_view(Some(&folder), Some("0.9.0".into()), false);
        assert!(!old.runner && !old.step_runner.fits);
        let problem = flows::written(&flow, Some(&folder), None, false).unwrap_err();
        assert!(problem.contains("Whisper"), "{problem}");
        let problem = flows::written(&flow, Some(&folder), None, true).unwrap_err();
        assert_eq!(problem, singularr_core::flow::NEEDS_RUNNER);
    }

    /// Finding 11 of review 1: an apply's read-back holds the documents it wrote; a flow it no
    /// longer writes, whose removal goes after the read, is listed apart.
    #[test]
    fn a_clean_apply_that_drops_a_variant_answers_available() {
        use crate::processing::controller::{Held, differences};
        let w = Documents {
            flow: json!({"_id": "singularr-a", "flowPlugins": []}),
            more: Vec::new(),
            libraries: vec![(
                "plex".to_string(),
                json!({"_id": "singularr-a-plex", "flowId": "singularr-a"}),
            )],
        };
        let stale = "singularr-a-v0000000b";
        let mut held = Held {
            flow: Some(w.flow.clone()),
            more: std::collections::BTreeMap::new(),
            libraries: std::collections::BTreeMap::from([(
                "singularr-a-plex".to_string(),
                w.libraries[0].1.clone(),
            )]),
        };
        held.more
            .insert(stale.to_string(), json!({"_id": stale, "flowPlugins": []}));
        // The variant's flow is still in Tdarr when the apply is read back: its removal goes
        // after. It is listed, and it is no part of the answer's state.
        let back = differences("a", &w, &held);
        assert!(
            back.iter()
                .any(|d| d.id == stale && !d.written && d.in_tdarr)
        );
        assert_eq!(in_tdarr_after(Some(&back)), InTdarr::Available);
        held.flow = None;
        let back = differences("a", &w, &held);
        assert_eq!(in_tdarr_after(Some(&back)), InTdarr::Missing);
        assert_eq!(in_tdarr_after(None), InTdarr::Unknown);
    }

    /// The demo's form of every flow (`web/data/processing-flow-schema.json`, copied to the
    /// fixture) is the one the server serves. On a change of the form the failure prints the
    /// server's, between its marks, for both files.
    #[test]
    fn the_demo_s_form_of_a_flow_is_the_server_s() {
        let served = serde_json::to_value(schema::schema()).unwrap();
        let sample: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/contract_flow_schema.json"
        ))
        .unwrap();
        assert!(
            sample == served,
            "the sample of the form is not the server's. The server's:\nFORM_JSON_START{served}FORM_JSON_END"
        );
    }
}
