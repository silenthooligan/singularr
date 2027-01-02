//! One file through one flow (`.agent/topics/processing-controller.md`, section 8): the run's plan and its
//! `run.json`, schema 2, as the toolkit reads it (contract 2, part T1). No IO here: the caller
//! hands in what it read of the file (its name, its size, its probe) and of its title.
//!
//! - **The plan** evaluates every `check` and every `grainy_when` of the flow against the file
//!   (the toolkit evaluates no condition), resolves each step's settings for the file's height
//!   class and kind (`by_height`, `by_kind`) and the first `by_condition` override that holds for
//!   it, lays over them the settings a person chose, and says where the output goes. A check that holds skips the run (not needed) or stops it; the plan
//!   says which, with the file's value and why.
//! - **run.json** is the plan written for the toolkit: the run, the flow version, the source,
//!   the manager's ids, the title's original language, the queue file's name, the steps with
//!   their settings and verdicts, and the output. Its fields are the ones the toolkit's launcher
//!   and step runner read, and its shape is the one T1's fixtures hold. A probe's settings keep
//!   the words of schema 2 there: `clean`, `grainy` and `grainy_when` for the flow's `under`,
//!   `over` and `over_when`. A verify step's settings there are its health check alone: the
//!   node only decodes, and Singularr makes the step's other checks at the hand-back from the
//!   plan ([`super::verify`]).

use super::{
    After, Codec, Condition, DolbyVision, FileFacts, Flow, Height, ImportMode, Installation, Kind,
    Step, StepKind, Then, To, Video, check_step, native,
};
use crate::policy::EvalContext;
use crate::release::ParsedRelease;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

/// The schema of the `run.json` Singularr writes.
pub const SCHEMA: u64 = 2;
/// Who wrote it.
pub const WRITER: &str = "singularr";

/// A check's outcome when its condition does not hold.
pub const PASS: &str = "pass";
/// A `grainy_when` that holds: the grainy settings, with no probe.
pub const GRAINY: &str = "grainy";
/// A `grainy_when` that does not hold: the probe encode decides on the node.
pub const PROBE: &str = "probe";
/// An override of `by_condition` whose condition holds: the file takes its settings.
pub const TAKEN: &str = "taken";
/// What a plan check of `by_condition` is: the overrides asked in order, up to the first that
/// holds.
pub const BY_CONDITION: &str = "by_condition";
/// The words of a probe's settings in `run.json`, schema 2, by the flow's own.
const SCHEMA_2_WORDS: [(&str, &str); 3] = [
    ("under", "clean"),
    ("over", "grainy"),
    ("over_when", "grainy_when"),
];

/// What the plan decides for the file: it runs, it is not needed (a check skips it), or a check
/// stops it.
pub const RUN: &str = "run";
pub const SKIP: &str = "skip";
pub const STOP: &str = "stop";

/// What is known of the file a run is planned for.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Facts {
    /// Its file name, without the folder.
    pub name: String,
    /// Its name, read.
    pub release: ParsedRelease,
    /// Its size, its title's tags and languages, what the manager's probe found.
    pub ctx: EvalContext,
    pub library: Option<String>,
    pub manager: Option<String>,
    /// The main video's frame, from the probe.
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub dolby_vision_profile: Option<u8>,
    pub video_kbps: Option<u32>,
    pub bitrate_kbps: Option<u32>,
    /// As the file's extension writes it: `mkv`.
    pub container: Option<String>,
    pub audio_languages: Vec<String>,
    /// An audio track has no language tag, or the tag `und`.
    pub audio_untagged: bool,
    pub default_audio_language: Option<String>,
    /// Movie or episode, as its manager holds it. `None` for a file no manager tracks.
    pub kind: Option<Kind>,
}

impl Facts {
    /// The facts as a condition reads them.
    pub fn file_facts(&self) -> FileFacts<'_> {
        FileFacts {
            release: &self.release,
            ctx: &self.ctx,
            library: self.library.as_deref(),
            manager: self.manager.as_deref(),
            height: self.height,
            dolby_vision_profile: self.dolby_vision_profile,
            video_kbps: self.video_kbps,
            bitrate_kbps: self.bitrate_kbps,
            container: self.container.as_deref(),
            audio_languages: &self.audio_languages,
            default_audio_language: self.default_audio_language.as_deref(),
        }
    }

    /// The height class the settings resolve by: the probe's frame, else the name's resolution.
    pub fn class(&self) -> Option<Height> {
        match (self.width, self.height) {
            (Some(w), Some(h)) => Some(Height::of_frame(w, h)),
            _ => self
                .release
                .resolution
                .or(self.ctx.media.as_ref().and_then(|m| m.resolution))
                .map(Height::of_resolution),
        }
    }
}

/// The plan's verdict on a check or a `grainy_when`, as `run.json` carries it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Verdict {
    /// `pass`, `skip` or `stop` for a check; `grainy` or `probe` for a `grainy_when`.
    pub outcome: String,
    /// The file's value of what the condition asks.
    pub value: Value,
}

/// One step of the run as the plan resolved it: what `run.json` holds for it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlannedStep {
    /// Processing step index, including the generated join and result steps.
    pub index: usize,
    pub kind: StepKind,
    /// Its settings resolved for the file, in the flow's JSON form. Empty for the compiler's own
    /// steps.
    pub settings: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<Verdict>,
    /// What the step will not make for this file, and why, where its settings say it would.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// One check of the flow and what the plan found for the file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlannedCheck {
    /// The run step it is.
    pub index: usize,
    /// `check`, `grainy_when` for the condition of a choose by probe, or `by_condition` for an
    /// override of a video setting (`under.by_condition` and `over.by_condition` for a probe's),
    /// whose outcome is `taken` or `pass`.
    pub what: String,
    pub reason: Option<String>,
    /// What a check that holds does: `skip` or `stop`. `None` for a `grainy_when`.
    pub then: Option<String>,
    pub value: Value,
    pub outcome: String,
    /// Why it holds, on what evidence. `None`: it does not hold.
    pub holds: Option<String>,
}

/// Where the output goes, as the plan has it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlannedOutput {
    /// The output's file name without its extension: the flow's template made for the file,
    /// with the group the manager's scores chose (`naming`). `None`: the toolkit names the
    /// output by the source.
    pub name: Option<String>,
    /// The release group the name carries.
    pub group: Option<String>,
    /// How the name and the group were chosen: the facts the name is made of, the names compared
    /// with the manager's scores, the source's own score, and the quality and the languages the
    /// manager read of the name chosen (what the import names). `None` until the caller asked the
    /// manager ([`super::name`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub naming: Option<super::name::Naming>,
    /// `manager`, `in_place` or `folder`.
    pub to: To,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remove_source: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub after: Vec<After>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub import_mode: Option<ImportMode>,
}

impl PlannedOutput {
    /// The node moves a source out of the way: in place always, to a folder with
    /// `remove_source`.
    pub fn recycles(&self) -> bool {
        self.to == To::InPlace || (self.to == To::Folder && self.remove_source == Some(true))
    }
}

/// A run's plan: nothing is written to make it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    /// The flow applies to the file: its `applies` holds, or it sets none.
    pub fits: bool,
    /// The flow's `applies`, with the file's value and whether it holds. `None`: the flow
    /// applies to every file.
    pub applies: Option<PlannedCheck>,
    /// `run`, `skip` (a check says the file needs nothing) or `stop` (a check refuses it).
    pub outcome: String,
    /// The reason of the check that skips or stops it.
    pub reason: Option<String>,
    /// The height class and the kind the settings were resolved for.
    pub height: Option<Height>,
    pub kind: Option<Kind>,
    pub checks: Vec<PlannedCheck>,
    pub steps: Vec<PlannedStep>,
    pub output: PlannedOutput,
    /// The variant the file's settings make, when the native form makes the flow in more than
    /// one (`native::variants`): the Tdarr flow and library the run is enqueued in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
    /// The flow as applied is of the native form: the run goes to its variant's flow and
    /// library, under a queue file the graph's output never replaces. The plan alone never
    /// sets it: the caller that read the apply does.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub native: bool,
    /// The flow as applied is of the step runner's form ([`super::compile::Form::Runner`]). As
    /// with `native`, the caller that read the apply sets it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub runner: bool,
}

impl Plan {
    /// The video step's settings as resolved for the file, when the flow has one.
    pub fn video(&self) -> Option<Video> {
        self.steps
            .iter()
            .find(|s| s.kind == StepKind::Video)
            .and_then(|s| serde_json::from_value(s.settings.clone()).ok())
    }
}

/// Why a plan cannot be made.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PlanError {
    /// A setting a person chose does not read as the step's.
    #[error("{0}")]
    Chosen(String),
    /// The flow `key` as stored fails the checks a save holds it to: a version saved before
    /// them, with a free-text preset or a language outside the list. Nothing of it reaches
    /// `run.json` or a plugin input. The text names the flow and its setting and says how to put
    /// it right.
    #[error("{why}")]
    Stored { key: String, why: String },
}

/// Hold a stored flow to the checks of its fields at save before any of it is planned, staged
/// or compiled: a flow saved before them may hold a free-text preset or a language outside the
/// list. Its installation's own refusals are Apply's; these are the fields' alone. The error
/// names the flow's own setting and the remedy.
pub fn check_stored(flow: &Flow) -> Result<(), PlanError> {
    let at = Installation {
        toolkit: true,
        runner: super::StepRunner::WithSpeech,
        speech: false,
        roots: &[],
        folder_libraries: &[],
    };
    flow.check_fields(&at).map_err(|e| {
        let field = e.spot().and_then(|s| s.field);
        let name = &flow.name;
        PlanError::Stored {
            key: flow.key.clone(),
            why: match field {
                Some(field) if field == "key" && super::native::ends_like_a_variant(&flow.key) => format!(
                    "The flow {name} uses a key reserved for worker variants. Use New flow to copy it under another key. Check the new flow before retiring the old one."
                ),
                Some(field) => format!(
                    "The flow {name}'s setting `{field}` is refused: {e} Edit the flow and save it again."
                ),
                None => format!("The flow {name} is refused: {e} Edit the flow and save it again."),
            },
        }
    })
}

/// Why a file with Dolby Vision stops in a native run whose video is encoded with no Dolby Vision
/// setting, or `stop`.
pub const NATIVE_DOLBY_VISION: &str = "The file has Dolby Vision, and the flow's video setting stops it: Tdarr's encoder would make the video without it";

/// The plan of a run of a flow applied in the native form (S3 of #254). Tdarr's plugins make its
/// steps with fixed inputs, so what a toolkit node decides by the file is the plan's here:
/// - a file with a Dolby Vision profile stops where an encoding video step's `dolby_vision` is
///   `stop` or unset;
/// - Tdarr's Ensure audio stream makes a compatibility track from English audio, else from
///   untagged audio, else makes none: for a file with neither the audio step says so.
pub fn hold_native(plan: &mut Plan, facts: &Facts) {
    plan.native = true;
    if plan.outcome == RUN
        && let Some(profile) = facts.dolby_vision_profile
        && let Some(v) = plan.video()
        && v.codec.is_some_and(|c| c != Codec::Copy)
        && matches!(v.dolby_vision, None | Some(DolbyVision::Stop))
    {
        plan.outcome = STOP.to_string();
        plan.reason = Some(format!("{NATIVE_DOLBY_VISION} (profile {profile})."));
    }
    // As Ensure audio stream matches: a language tag holding `en`, case aside.
    let english = facts
        .audio_languages
        .iter()
        .any(|l| l.to_ascii_lowercase().contains("en"));
    if facts.audio_languages.is_empty() || english || facts.audio_untagged {
        return;
    }
    for step in plan.steps.iter_mut().filter(|s| s.kind == StepKind::Audio) {
        if step.settings.get("compat").is_some_and(|c| !c.is_null()) {
            step.note = Some(format!(
                "No compatibility track will be added: Tdarr makes it from English or untagged audio, and this file's audio is {}.",
                facts.audio_languages.join(", ")
            ));
        }
    }
}

/// The settings a person may choose for one run, by step kind, laid over the flow's: the audio
/// step's alone (dual audio is `languages = { original_and = ["eng"] }`).
pub type Chosen = BTreeMap<String, Map<String, Value>>;

/// The step kinds whose settings a person may choose for a run.
pub const CHOOSABLE: [&str; 1] = ["audio"];

/// The keys of every part of a condition that is set, nested ones included.
fn asked(c: &Condition) -> Vec<String> {
    fn of_policy(v: &Value, out: &mut Vec<String>) {
        let Some(map) = v.as_object() else { return };
        for (k, v) in map {
            match k.as_str() {
                "any" => {
                    for c in v.as_array().into_iter().flatten() {
                        of_policy(c, out);
                    }
                }
                "not" => of_policy(v, out),
                other => out.push(other.to_string()),
            }
        }
    }
    let mut out = Vec::new();
    if let Ok(file) = serde_json::to_value(&c.file) {
        of_policy(&file, &mut out);
    }
    for (set, key) in [
        (!c.libraries.is_empty(), "libraries"),
        (!c.managers.is_empty(), "managers"),
        (c.height.is_some(), "height"),
        (!c.dolby_vision_profile.is_empty(), "dolby_vision_profile"),
        (c.video_kbps.is_some(), "video_kbps"),
        (c.bitrate_kbps.is_some(), "bitrate_kbps"),
        (!c.container.is_empty(), "container"),
        (!c.audio_languages.is_empty(), "audio_languages"),
        (
            !c.default_audio_language.is_empty(),
            "default_audio_language",
        ),
    ] {
        if set {
            out.push(key.to_string());
        }
    }
    out.dedup();
    out
}

/// A size in GiB, as the fixtures and the pages write it: `12.00 GiB`.
pub fn gib(bytes: u64) -> String {
    format!("{:.2} GiB", bytes as f64 / 1_073_741_824.0)
}

/// What the file is, for the parts of a condition: each fact the condition asks for, as words. A
/// fact that is not known says so.
pub fn value_of(c: &Condition, f: &Facts) -> Value {
    let unknown = |what: &str| format!("{what} not known");
    let media = f.ctx.media.as_ref();
    let mut parts: Vec<String> = Vec::new();
    for key in asked(c) {
        let part = match key.as_str() {
            "max_size_gb" | "min_size_gb" => f.ctx.size_bytes.map_or(unknown("size"), gib),
            "resolution" => f
                .release
                .resolution
                .or(media.and_then(|m| m.resolution))
                .map(|r| r.label().to_string())
                .or(f.class().map(|h| h.label().to_string()))
                .unwrap_or_else(|| unknown("resolution")),
            "video_codec" => f
                .release
                .video_codec
                .or(media.and_then(|m| m.video_codec))
                .and_then(|v| serde_json::to_value(v).ok())
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_else(|| unknown("video codec")),
            "name" => f.name.clone(),
            "kind" => f.kind.map_or(unknown("kind"), |k| k.label().to_string()),
            "group" => f
                .release
                .group
                .clone()
                .unwrap_or_else(|| unknown("release group")),
            "libraries" => f.library.clone().unwrap_or_else(|| unknown("library")),
            "managers" => f.manager.clone().unwrap_or_else(|| unknown("manager")),
            "height" => f.height.map_or(unknown("height"), |h| format!("{h} lines")),
            "dolby_vision_profile" => f
                .dolby_vision_profile
                .map_or("no Dolby Vision".to_string(), |p| {
                    format!("Dolby Vision profile {p}")
                }),
            "video_kbps" => f
                .video_kbps
                .map_or(unknown("video bitrate"), |k| format!("video {k} kbps")),
            "bitrate_kbps" => f
                .bitrate_kbps
                .map_or(unknown("bitrate"), |k| format!("{k} kbps")),
            "container" => f.container.clone().unwrap_or_else(|| unknown("container")),
            "audio_languages" => {
                if f.audio_languages.is_empty() {
                    unknown("audio languages")
                } else {
                    format!("audio {}", f.audio_languages.join(", "))
                }
            }
            "default_audio_language" => f
                .default_audio_language
                .as_ref()
                .map_or(unknown("default audio"), |l| format!("default audio {l}")),
            // A part the words above do not cover is said by the evidence when it holds.
            _ => continue,
        };
        if !parts.contains(&part) {
            parts.push(part);
        }
    }
    Value::String(parts.join(", "))
}

/// A step's settings in the flow's JSON form, without its `kind`, a probe's in the words of
/// schema 2 ([`SCHEMA_2_WORDS`]).
fn settings_of(step: &Step) -> Value {
    let mut v = serde_json::to_value(step).unwrap_or(Value::Null);
    if let Some(map) = v.as_object_mut() {
        map.remove("kind");
        if matches!(step, Step::ChooseByProbe(_)) {
            for (word, old) in SCHEMA_2_WORDS {
                if let Some(value) = map.remove(word) {
                    map.insert(old.to_string(), value);
                }
            }
        }
    }
    v
}

/// The chosen settings laid over a step's: each member replaces the flow's. `Err` when the step
/// does not read with them, or the laid step fails the checks a save holds a step to (a
/// language outside ISO 639-2 among them), naming the field. `n` is the step, from 1.
fn lay_chosen(step: &Step, over: &Map<String, Value>, n: usize) -> Result<Step, PlanError> {
    let mut v = serde_json::to_value(step).unwrap_or(Value::Null);
    if let Some(map) = v.as_object_mut() {
        for (k, val) in over {
            if k == "kind" {
                return Err(PlanError::Chosen(
                    "A step's kind cannot be chosen".to_string(),
                ));
            }
            map.insert(k.clone(), val.clone());
        }
    }
    let laid: Step = serde_json::from_value(v).map_err(|e| {
        PlanError::Chosen(format!(
            "The chosen {} settings do not read: {e}",
            step.kind().id()
        ))
    })?;
    check_step(&laid, n).map_err(|e| {
        let kind = step.kind().id();
        PlanError::Chosen(match e.spot().and_then(|s| s.field) {
            Some(field) => format!("The chosen {kind} setting `{field}` is refused: {e}"),
            None => format!("The chosen {kind} settings are refused: {e}"),
        })
    })?;
    Ok(laid)
}

/// The plan of one file through one flow. `chosen` holds the settings a person chose, by step
/// kind ([`CHOOSABLE`]); the checks and every `grainy_when` are evaluated against `facts`.
pub fn plan(flow: &Flow, facts: &Facts, chosen: &Chosen) -> Result<Plan, PlanError> {
    check_stored(flow)?;
    for kind in chosen.keys() {
        if !CHOOSABLE.contains(&kind.as_str()) {
            return Err(PlanError::Chosen(format!(
                "Only the {} settings can be chosen for a run, not {kind}",
                CHOOSABLE.join(", ")
            )));
        }
    }
    let height = facts.class();
    let kind = facts.kind;
    let file = facts.file_facts();
    let mut checks = Vec::new();
    let mut steps = Vec::new();
    let mut outcome = RUN.to_string();
    let mut reason = None;
    for rs in flow.run_steps() {
        let Some(own) = rs.step.and_then(|i| flow.steps.get(i)) else {
            steps.push(PlannedStep {
                index: rs.index,
                kind: rs.kind,
                settings: Value::Object(Map::new()),
                verdict: None,
                note: None,
            });
            continue;
        };
        let (mut step, taken) = own.resolve_file(height, kind, &file);
        let parts: &[&str] = match own {
            Step::ChooseByProbe(_) => &["under", "over"],
            _ => &[""],
        };
        for ((setting, part), taken) in own.video_settings().into_iter().zip(parts).zip(taken) {
            // The overrides asked in order, up to the first that holds: each with the file's
            // value of what it asks.
            let asked = taken.map_or(setting.by_condition.len(), |i| i + 1);
            for o in &setting.by_condition[..asked] {
                let Some(when) = &o.when else { continue };
                let holds = when.matches(&file);
                checks.push(PlannedCheck {
                    index: rs.index,
                    what: if part.is_empty() {
                        BY_CONDITION.to_string()
                    } else {
                        format!("{part}.{BY_CONDITION}")
                    },
                    reason: None,
                    then: None,
                    value: value_of(when, facts),
                    outcome: if holds.is_some() { TAKEN } else { PASS }.to_string(),
                    holds,
                });
            }
        }
        if let Some(over) = chosen.get(step.kind().id()) {
            step = lay_chosen(&step, over, rs.step.unwrap_or(rs.index) + 1)?;
        }
        let verdict = match &step {
            Step::Check(c) => {
                let holds = c.when.matches(&file);
                let value = value_of(&c.when, facts);
                let out = match holds {
                    Some(_) => c.then.id(),
                    None => PASS,
                };
                if holds.is_some() && outcome == RUN {
                    outcome = match c.then {
                        Then::Skip => SKIP,
                        Then::Stop => STOP,
                    }
                    .to_string();
                    reason = Some(c.reason.clone());
                }
                checks.push(PlannedCheck {
                    index: rs.index,
                    what: "check".to_string(),
                    reason: Some(c.reason.clone()),
                    then: Some(c.then.id().to_string()),
                    value: value.clone(),
                    outcome: out.to_string(),
                    holds,
                });
                Some(Verdict {
                    outcome: out.to_string(),
                    value,
                })
            }
            Step::ChooseByProbe(p) => p.grainy_when.as_ref().map(|when| {
                let holds = when.matches(&file);
                let value = value_of(when, facts);
                let out = if holds.is_some() { GRAINY } else { PROBE };
                checks.push(PlannedCheck {
                    index: rs.index,
                    what: "grainy_when".to_string(),
                    reason: None,
                    then: None,
                    value: value.clone(),
                    outcome: out.to_string(),
                    holds,
                });
                Verdict {
                    outcome: out.to_string(),
                    value,
                }
            }),
            _ => None,
        };
        steps.push(PlannedStep {
            index: rs.index,
            kind: rs.kind,
            settings: settings_of(&step),
            verdict,
            note: None,
        });
    }
    let applies = (!flow.applies.is_empty()).then(|| {
        let holds = flow.applies.matches(&file);
        PlannedCheck {
            index: 0,
            what: "applies".to_string(),
            reason: None,
            then: None,
            value: value_of(&flow.applies, facts),
            outcome: if holds.is_some() { PASS } else { STOP }.to_string(),
            holds,
        }
    });
    let o = &flow.output;
    let video: Option<Video> = steps
        .iter()
        .find(|s| s.kind == StepKind::Video)
        .and_then(|s| serde_json::from_value(s.settings.clone()).ok());
    let variant = native::variant_of(flow, video.as_ref());
    Ok(Plan {
        variant,
        native: false,
        runner: false,
        fits: applies.as_ref().is_none_or(|a| a.holds.is_some()),
        applies,
        outcome,
        reason,
        height,
        kind,
        checks,
        steps,
        output: PlannedOutput {
            name: None,
            group: None,
            naming: None,
            to: o.to,
            folder: o.folder.clone(),
            remove_source: o.remove_source,
            after: o.after.clone(),
            import_mode: o.import_mode,
        },
    })
}

/// The source of a run, as `run.json` names it.
#[derive(Debug, Clone, PartialEq)]
pub struct Source<'a> {
    /// The library file, its whole path.
    pub path: &'a str,
    pub size: u64,
    /// `sha256:<hex>` of its sample ([`SAMPLE_BLOCKS`] blocks), as the ledger takes it.
    pub fingerprint: Option<&'a str>,
    /// The queue root it is staged under, by id.
    pub root: &'a str,
}

/// Everything `run.json` says beside the plan.
#[derive(Debug, Clone, PartialEq)]
pub struct RunFile<'a> {
    /// The run id, in the ledger's form: `20261127T193000Z-1a2b3c4d`.
    pub run: &'a str,
    /// When it was made: `2026-11-27T19:30:00Z`.
    pub created: &'a str,
    /// The queue class: `hand`, `rule` or `batch`.
    pub trigger: &'a str,
    pub requested_by: &'a str,
    pub flow: &'a str,
    pub version: i32,
    pub steps_hash: &'a str,
    /// The toolkit version `current` named when the run was staged. `None`: none could be read,
    /// and the launcher takes `current` at each step.
    pub toolkit: Option<&'a str>,
    pub source: Source<'a>,
    /// The manager's ids of the title and the file: `{integration, type, movie, file}` or
    /// `{integration, type, series, episode, file}`. `None` for a file no manager tracks.
    pub manager: Option<Value>,
    /// The title's original language, ISO 639-2.
    pub original_language: Option<&'a str>,
    /// The queue file's name in the run folder: the library file's own name.
    pub file: &'a str,
    /// Where `place` moves a source, beside the queue root: `<processing root>/_discard/<day>/recycle`
    /// (the toolkit adds the run id). Only for an output that recycles its source.
    pub recycle: Option<&'a str>,
}

/// The settings of a step the node is given: a verify step's without the checks Singularr makes
/// at the hand-back ([`super::verify::AT_HANDBACK`]), every other step's as planned.
pub fn node_settings(kind: StepKind, settings: &Value) -> Value {
    let mut out = settings.clone();
    if kind == StepKind::Verify
        && let Some(map) = out.as_object_mut()
    {
        for key in super::verify::AT_HANDBACK {
            map.remove(key);
        }
    }
    out
}

/// The node checked the verify step at run step `index` itself: the run's `run.json`, as the stage
/// wrote it, gives that step a check Singularr makes at the hand-back now. A run staged before the
/// hand-back made them keeps its node's verdict, so no output is verified twice to two verdicts.
pub fn node_checked(run_json: &Value, index: usize) -> bool {
    let step = &run_json["steps"][index];
    step["kind"] == StepKind::Verify.id()
        && step["settings"].as_object().is_some_and(|m| {
            super::verify::AT_HANDBACK
                .iter()
                .any(|k| m.contains_key(*k))
        })
}

/// The node was given nothing of the verify step at run step `index`: the run's `run.json`, as the
/// stage wrote it, gives that step no setting (a verify step without a health check, every check
/// of it Singularr's at the hand-back). The hand-back then needs no record of the node's for it.
pub fn node_given_nothing(run_json: &Value, index: usize) -> bool {
    let step = &run_json["steps"][index];
    step["kind"] == StepKind::Verify.id()
        && step["settings"].as_object().is_some_and(|m| m.is_empty())
}

/// The `run.json` of a run, schema 2: the frame the launcher holds a run to (`schema`, `file`,
/// `toolkit`), the steps the step runner runs with their settings and verdicts, and the output.
pub fn run_json(r: &RunFile<'_>, plan: &Plan) -> Value {
    let steps: Vec<Value> = plan
        .steps
        .iter()
        .map(|s| {
            let mut entry =
                json!({"kind": s.kind.id(), "settings": node_settings(s.kind, &s.settings)});
            if let Some(v) = &s.verdict {
                entry["verdict"] = json!({"outcome": v.outcome, "value": v.value});
            }
            entry
        })
        .collect();
    let mut output = json!({
        "name": plan.output.name,
        "group": plan.output.group,
        "to": plan.output.to.id(),
    });
    if let Some(folder) = &plan.output.folder {
        output["folder"] = json!(folder);
    }
    if let Some(remove) = plan.output.remove_source {
        output["remove_source"] = json!(remove);
    }
    if !plan.output.after.is_empty() {
        output["after"] = json!(plan.output.after);
    }
    if let Some(mode) = plan.output.import_mode {
        output["import_mode"] = json!(mode.id());
    }
    if let Some(recycle) = r.recycle.filter(|_| plan.output.recycles()) {
        output["recycle"] = json!(recycle);
    }
    let mut title = Map::new();
    if let Some(lang) = r.original_language {
        title.insert("original_language".to_string(), json!(lang));
    }
    json!({
        "schema": SCHEMA,
        "run": r.run,
        "created": r.created,
        "writer": WRITER,
        "trigger": r.trigger,
        "requested_by": r.requested_by,
        "flow": {"key": r.flow, "version": r.version, "steps_hash": r.steps_hash},
        "toolkit": r.toolkit,
        "source": {
            "path": r.source.path,
            "size": r.source.size,
            "fingerprint": r.source.fingerprint,
            "kind": plan.kind.map(Kind::label),
            "height": plan.height.map(|h| match h {
                Height::P1080 => 1080,
                Height::P2160 => 2160,
            }),
            "root": r.source.root,
        },
        "manager": r.manager,
        "title": Value::Object(title),
        "file": r.file,
        "steps": steps,
        "output": output,
    })
}

/// The blocks a source's sample hash reads, and their size: 16 evenly spaced 1 MiB blocks, the
/// first and the last included, as the ledger's `sample_hash` reads them.
pub const SAMPLE_BLOCKS: u64 = 16;
pub const SAMPLE_BLOCK: u64 = 1 << 20;

/// Where each block of a file's sample starts. A file of 16 MiB or less is read whole: one read
/// from 0 of all of it.
pub fn sample_offsets(size: u64) -> Vec<(u64, u64)> {
    if size <= SAMPLE_BLOCKS * SAMPLE_BLOCK {
        return vec![(0, size)];
    }
    (0..SAMPLE_BLOCKS)
        .map(|i| {
            (
                (size - SAMPLE_BLOCK) * i / (SAMPLE_BLOCKS - 1),
                SAMPLE_BLOCK,
            )
        })
        .collect()
}

/// A run id in the ledger's form, from the time it is made (`YYYYMMDDTHHMMSSZ`) and eight hex
/// digits: ids sort by creation.
pub fn run_id(stamp: &str, hex8: &str) -> String {
    format!("{stamp}-{hex8}")
}

/// A run id as the ledger hands them out: `20261127T193000Z-1a2b3c4d`.
pub fn is_run_id(id: &str) -> bool {
    let b = id.as_bytes();
    b.len() == 25
        && b[..8].iter().all(u8::is_ascii_digit)
        && b[8] == b'T'
        && b[9..15].iter().all(u8::is_ascii_digit)
        && b[15] == b'Z'
        && b[16] == b'-'
        && b[17..]
            .iter()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(c))
}

/// The ISO 639-2 code of a language as the managers name it (`English`), for the toolkit's
/// `title.original_language`. `None` for a name it does not know: the toolkit then asks the
/// manager.
pub fn language_code(name: &str) -> Option<&'static str> {
    const CODES: &[(&str, &str)] = &[
        ("english", "eng"),
        ("german", "deu"),
        ("french", "fra"),
        ("spanish", "spa"),
        ("spanish (latino)", "spa"),
        ("italian", "ita"),
        ("japanese", "jpn"),
        ("korean", "kor"),
        ("chinese", "zho"),
        ("mandarin", "zho"),
        ("cantonese", "zho"),
        ("russian", "rus"),
        ("portuguese", "por"),
        ("portuguese (brazil)", "por"),
        ("dutch", "nld"),
        ("flemish", "nld"),
        ("swedish", "swe"),
        ("norwegian", "nor"),
        ("danish", "dan"),
        ("finnish", "fin"),
        ("polish", "pol"),
        ("hindi", "hin"),
        ("arabic", "ara"),
        ("turkish", "tur"),
        ("hebrew", "heb"),
        ("czech", "ces"),
        ("hungarian", "hun"),
        ("greek", "ell"),
        ("thai", "tha"),
        ("vietnamese", "vie"),
        ("ukrainian", "ukr"),
        ("indonesian", "ind"),
        ("malay", "msa"),
        ("romanian", "ron"),
        ("tamil", "tam"),
        ("telugu", "tel"),
        ("icelandic", "isl"),
        ("persian", "fas"),
        ("bengali", "ben"),
        ("bulgarian", "bul"),
        ("catalan", "cat"),
        ("croatian", "hrv"),
        ("serbian", "srp"),
        ("slovak", "slk"),
        ("slovenian", "slv"),
        ("lithuanian", "lit"),
        ("latvian", "lav"),
        ("estonian", "est"),
        ("tagalog", "tgl"),
        ("urdu", "urd"),
        ("malayalam", "mal"),
        ("kannada", "kan"),
        ("marathi", "mar"),
    ];
    let name = name.trim().to_ascii_lowercase();
    CODES.iter().find(|(n, _)| *n == name).map(|(_, c)| *c)
}

/// The ISO 639-2 code of a language tag's language (`en-US` is `eng`), in the codes
/// [`language_code`] gives: the language dual audio keeps beside the original is the
/// installation's. `None` for a language it does not know.
pub fn language_code_of_tag(tag: &str) -> Option<&'static str> {
    const CODES: &[(&str, &str)] = &[
        ("en", "eng"),
        ("de", "deu"),
        ("fr", "fra"),
        ("es", "spa"),
        ("it", "ita"),
        ("ja", "jpn"),
        ("ko", "kor"),
        ("zh", "zho"),
        ("ru", "rus"),
        ("pt", "por"),
        ("nl", "nld"),
        ("sv", "swe"),
        ("no", "nor"),
        ("nb", "nor"),
        ("nn", "nor"),
        ("da", "dan"),
        ("fi", "fin"),
        ("pl", "pol"),
        ("hi", "hin"),
        ("ar", "ara"),
        ("tr", "tur"),
        ("he", "heb"),
        ("cs", "ces"),
        ("hu", "hun"),
        ("el", "ell"),
        ("th", "tha"),
        ("vi", "vie"),
        ("uk", "ukr"),
        ("id", "ind"),
        ("ms", "msa"),
        ("ro", "ron"),
        ("ta", "tam"),
        ("te", "tel"),
        ("is", "isl"),
        ("fa", "fas"),
        ("bn", "ben"),
        ("bg", "bul"),
        ("ca", "cat"),
        ("hr", "hrv"),
        ("sr", "srp"),
        ("sk", "slk"),
        ("sl", "slv"),
        ("lt", "lit"),
        ("lv", "lav"),
        ("et", "est"),
        ("tl", "tgl"),
        ("ur", "urd"),
        ("ml", "mal"),
        ("kn", "kan"),
        ("mr", "mar"),
    ];
    let primary = tag.trim().split(['-', '_']).next()?.to_ascii_lowercase();
    CODES
        .iter()
        .find(|(t, c)| *t == primary || *c == primary)
        .map(|(_, c)| *c)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::release::parse;

    const CHECKED: &str = r#"
[flow]
key = "check-it"
name = "Check it"

[[step]]
kind = "check"
when = { file = { max_size_gb = 0.048828125 } }
then = "skip"
reason = "At most 50 MiB"

[[step]]
kind = "check"
when = { dolby_vision_profile = [5] }
then = "stop"
reason = "Dolby Vision profile 5"

[[step]]
kind = "audio"
codec = "opus"
languages = "original"

[[step]]
kind = "choose_by_probe"
probe = { codec = "hevc", quality = { cq = 20 } }
threshold_kbps = 10000
grainy_when = { file = { name = "grain" } }

[step.clean]
codec = "hevc"
quality = { qp = 20 }
by_height."1080p" = { quality = { cq = 20 }, cap = { max_kbps = 14000 } }

[step.grainy]
codec = "hevc"
quality = { qp = 20 }

[[step]]
kind = "verify"
health = "quick"

[output]
to = "in_place"
"#;

    fn facts(name: &str, size: u64, dv: Option<u8>) -> Facts {
        Facts {
            name: name.to_string(),
            release: parse(name),
            ctx: EvalContext {
                size_bytes: Some(size),
                ..EvalContext::default()
            },
            width: Some(1920),
            height: Some(800),
            dolby_vision_profile: dv,
            kind: Some(Kind::Movie),
            ..Facts::default()
        }
    }

    #[test]
    fn every_check_and_grainy_when_has_its_verdict_and_value() {
        let flow = Flow::from_toml(CHECKED).unwrap();
        let big = facts("Film (2001) [Bluray-1080p].mkv", 12 * 1_073_741_824, None);
        let p = plan(&flow, &big, &Chosen::new()).unwrap();
        assert_eq!((p.outcome.as_str(), p.reason.as_deref()), (RUN, None));
        // A cropped 1920x800 picture is of the 1080p class; the settings resolve by it.
        assert_eq!((p.height, p.kind), (Some(Height::P1080), Some(Kind::Movie)));
        let kinds: Vec<&str> = p.steps.iter().map(|s| s.kind.id()).collect();
        assert_eq!(
            kinds,
            [
                "check",
                "check",
                "audio",
                "choose_by_probe",
                "join",
                "verify",
                "result"
            ]
        );
        assert_eq!(p.steps[0].verdict.as_ref().unwrap().outcome, PASS);
        assert_eq!(
            p.steps[0].verdict.as_ref().unwrap().value,
            json!("12.00 GiB")
        );
        assert_eq!(
            p.steps[1].verdict.as_ref().unwrap().value,
            json!("no Dolby Vision")
        );
        let probe = p.steps[3].verdict.as_ref().unwrap();
        assert_eq!(probe.outcome, PROBE);
        assert_eq!(probe.value, json!("Film (2001) [Bluray-1080p].mkv"));
        // The clean settings resolved for 1080p: the CQ and the cap of the height class.
        assert_eq!(p.steps[3].settings["clean"]["quality"], json!({"cq": 20}));
        assert_eq!(
            p.steps[3].settings["clean"]["cap"],
            json!({"max_kbps": 14000})
        );
        assert!(p.steps[3].settings["clean"].get("by_height").is_none());
        // The compiler's steps carry no settings and no verdict; the audio step none either.
        assert_eq!(p.steps[4].settings, json!({}));
        assert!(p.steps[2].verdict.is_none() && p.steps[4].verdict.is_none());
        assert_eq!(p.checks.len(), 3);
        assert!(p.checks.iter().all(|c| c.holds.is_none()));
        assert!(p.output.recycles());
    }

    #[test]
    fn a_check_that_holds_skips_or_stops_the_run_with_its_reason() {
        let flow = Flow::from_toml(CHECKED).unwrap();
        let small = facts("Clip [WEBDL-1080p].mkv", 10 * 1_048_576, Some(5));
        let p = plan(&flow, &small, &Chosen::new()).unwrap();
        // The first check that holds decides; the later one is still evaluated and shown.
        assert_eq!(
            (p.outcome.as_str(), p.reason.as_deref()),
            (SKIP, Some("At most 50 MiB"))
        );
        assert_eq!(p.steps[0].verdict.as_ref().unwrap().outcome, SKIP);
        assert_eq!(p.steps[1].verdict.as_ref().unwrap().outcome, STOP);
        assert_eq!(
            p.steps[1].verdict.as_ref().unwrap().value,
            json!("Dolby Vision profile 5")
        );
        assert!(p.checks[0].holds.is_some() && p.checks[1].holds.is_some());
        let stops = plan(
            &flow,
            &facts("Film [Bluray-2160p].mkv", 40 << 30, Some(5)),
            &Chosen::new(),
        )
        .unwrap();
        assert_eq!(
            (stops.outcome.as_str(), stops.reason.as_deref()),
            (STOP, Some("Dolby Vision profile 5"))
        );
        // A file whose name holds "grain" takes the grainy settings with no probe.
        let grain = plan(
            &flow,
            &facts("Film grain [Bluray-1080p].mkv", 40 << 30, None),
            &Chosen::new(),
        )
        .unwrap();
        assert_eq!(grain.steps[3].verdict.as_ref().unwrap().outcome, GRAINY);
    }

    #[test]
    fn a_person_chooses_the_audio_settings_and_nothing_else() {
        let flow = Flow::from_toml(CHECKED).unwrap();
        let f = facts("Film (2001) [Bluray-1080p].mkv", 12 << 30, None);
        let dual = Chosen::from([(
            "audio".to_string(),
            json!({"languages": {"original_and": ["eng"]}})
                .as_object()
                .unwrap()
                .clone(),
        )]);
        let p = plan(&flow, &f, &dual).unwrap();
        assert_eq!(
            p.steps[2].settings["languages"],
            json!({"original_and": ["eng"]})
        );
        assert_eq!(p.steps[2].settings["codec"], json!("opus"));
        let video = Chosen::from([("video".to_string(), Map::new())]);
        assert!(matches!(plan(&flow, &f, &video), Err(PlanError::Chosen(_))));
        let wrong = Chosen::from([(
            "audio".to_string(),
            json!({"codec": "mp3"}).as_object().unwrap().clone(),
        )]);
        assert!(matches!(plan(&flow, &f, &wrong), Err(PlanError::Chosen(_))));
        // A chosen language is an ISO 639-2 code of the list, as a saved one is: refused at its
        // field.
        for hostile in ["; rm -rf /", "-i http://x", "../", "'", "\"", "\n", "en"] {
            let chosen = Chosen::from([(
                "audio".to_string(),
                json!({"languages": {"original_and": [hostile]}})
                    .as_object()
                    .unwrap()
                    .clone(),
            )]);
            let Err(PlanError::Chosen(why)) = plan(&flow, &f, &chosen) else {
                panic!("{hostile:?} is refused");
            };
            assert!(why.contains("`languages`"), "{hostile:?}: {why}");
        }
    }

    #[test]
    fn a_flow_for_episodes_says_a_movie_is_not_one_of_its_files() {
        let flow = Flow::from_toml(
            r#"
[flow]
key = "episodes"
name = "Episodes"
applies = { file = { kind = ["Episode"] } }

[[step]]
kind = "video"
codec = "hevc"
quality = { cq = 23 }

[output]
to = "manager"
"#,
        )
        .unwrap();
        let movie = facts("Film (2001) [Bluray-1080p].mkv", 12 << 30, None);
        let p = plan(&flow, &movie, &Chosen::new()).unwrap();
        assert!(!p.fits);
        assert_eq!(p.applies.unwrap().value, json!("movie"));
    }

    #[test]
    fn run_ids_samples_and_languages_follow_the_ledger() {
        assert!(is_run_id("20261127T193000Z-1a2b3c4d"));
        assert_eq!(
            run_id("20261127T193000Z", "1a2b3c4d"),
            "20261127T193000Z-1a2b3c4d"
        );
        for bad in [
            "20261127T193000Z-1A2B3C4D",
            "20261127T193000-1a2b3c4d",
            "x",
            "20261127T193000Z_1a2b3c4d",
        ] {
            assert!(!is_run_id(bad), "{bad}");
        }
        // 16 evenly spaced blocks, the first at 0 and the last ending at the file's end.
        let size = 40 * SAMPLE_BLOCK;
        let blocks = sample_offsets(size);
        assert_eq!(blocks.len(), 16);
        assert_eq!(blocks[0], (0, SAMPLE_BLOCK));
        assert_eq!(blocks[15], (size - SAMPLE_BLOCK, SAMPLE_BLOCK));
        assert_eq!(sample_offsets(1000), vec![(0, 1000)]);
        assert_eq!(language_code(" English "), Some("eng"));
        assert_eq!(language_code("Klingon"), None);
        // A language tag's language in the same codes: the region and the script do not count.
        assert_eq!(language_code_of_tag("en-US"), Some("eng"));
        assert_eq!(language_code_of_tag("pt-BR"), Some("por"));
        assert_eq!(language_code_of_tag("de"), Some("deu"));
        assert_eq!(language_code_of_tag("zh_Hant_TW"), Some("zho"));
        assert_eq!(language_code_of_tag(" nb-NO "), Some("nor"));
        assert_eq!(language_code_of_tag("deu"), Some("deu"));
        assert_eq!(language_code_of_tag("tlh"), None);
        assert_eq!(language_code_of_tag(""), None);
    }

    const VERIFIED: &str = r#"
[flow]
key = "verified"
name = "Verified"

[[step]]
kind = "video"
codec = "hevc"
quality = { cq = 23 }

[[step]]
kind = "verify"
health = "quick"
tracks_agree = { share = 0.02 }
video_coverage = 0.9
size = { min_share = 0.1, max_share = 0.9 }

[output]
to = "manager"
"#;

    fn file_of(plan_steps_hash: &str) -> RunFile<'_> {
        RunFile {
            run: "20261214T120000Z-0000ab01",
            created: "2026-12-14T12:00:00Z",
            trigger: "hand",
            requested_by: "owner",
            flow: "verified",
            version: 1,
            steps_hash: plan_steps_hash,
            toolkit: None,
            source: Source {
                path: "/library/Film (2001)/Film (2001).mkv",
                size: 1000,
                fingerprint: None,
                root: "plex",
            },
            manager: None,
            original_language: None,
            file: "Film (2001).mkv",
            recycle: None,
        }
    }

    /// The node only decodes: run.json gives a verify step its health check alone, and the plan
    /// keeps the step's other checks for the hand-back. A run.json that gives the node one of them
    /// is a run staged before, whose node checked them.
    #[test]
    fn the_node_is_asked_the_health_check_alone() {
        let flow = Flow::from_toml(VERIFIED).unwrap();
        let p = plan(
            &flow,
            &facts("Film (2001) [Bluray-1080p].mkv", 1000, None),
            &Chosen::new(),
        )
        .unwrap();
        let at = p
            .steps
            .iter()
            .position(|s| s.kind == StepKind::Verify)
            .unwrap();
        assert_eq!(
            p.steps[at].settings,
            json!({"health": "quick", "tracks_agree": {"share": 0.02}, "video_coverage": 0.9,
                   "size": {"min_share": 0.1, "max_share": 0.9}})
        );
        let hash = flow.steps_hash();
        let written = run_json(&file_of(&hash), &p);
        assert_eq!(written["steps"][at]["kind"], json!("verify"));
        assert_eq!(written["steps"][at]["settings"], json!({"health": "quick"}));
        // Every other step's settings as planned.
        assert_eq!(written["steps"][0]["settings"], p.steps[0].settings);
        assert!(!node_checked(&written, at));
        // Without a health check the node has nothing of the step's to do.
        let mut bare = p.clone();
        bare.steps[at].settings = json!({"video_coverage": 0.9});
        let bare_written = run_json(&file_of(&hash), &bare);
        assert_eq!(bare_written["steps"][at]["settings"], json!({}));
        assert!(node_given_nothing(&bare_written, at));
        assert!(!node_given_nothing(&written, at), "the health check");
        // A run.json staged before this: the node checked the step's video coverage.
        let mut before = written.clone();
        before["steps"][at]["settings"]["video_coverage"] = json!(0.9);
        assert!(node_checked(&before, at));
        assert!(!node_checked(&before, 0), "no verify step");
        assert!(!node_checked(&json!({}), at), "no steps written");
        let mut before = bare_written.clone();
        before["steps"][at]["settings"]["video_coverage"] = json!(0.9);
        assert!(!node_given_nothing(&before, at));
        assert!(!node_given_nothing(&bare_written, 0), "no verify step");
        assert!(!node_given_nothing(&json!({}), at), "no steps written");
    }
}
