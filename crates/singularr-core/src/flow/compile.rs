//! The compiler: a flow version into one Tdarr flow and one Tdarr library per queue root it
//! serves (`docs/processing-controller.md`, section 6). A pure function: the flow and its
//! version, the toolkit's launcher, the installation's library template and its queue roots
//! in; JSON documents out, as Tdarr's record store holds them.
//!
//! Every step becomes a node that runs the toolkit (`runCli` with the launcher): it finds its
//! run folder from the queue path and its settings in `run.json`, so the graph depends on the
//! order and kinds of the steps and on the verify step's health check alone (the flow's
//! `steps_hash`), and a save that changes only settings writes the same documents. A flow's
//! verify with `health` adds Tdarr's health check of the output. The compiler adds `join` when
//! video and audio are made apart, and at the end `result` (the output becomes the working file)
//! and Set Original File (which swaps it into the queue path). Basic steps, built from Tdarr's
//! Community plugins, are part P10: they take another [`Form`].
//!
//! A library Singularr writes takes files only as Singularr sends them: no folder watching, no
//! scan at start or by the hour, no holding of new files, and the run folders' work folders out
//! of every scan.

use super::{Day, Flow, FlowError, Health, LONGEST, MOST_ITEMS, RunStep, StepKind, valid_root_id};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// The start of every id Singularr writes in Tdarr. Nothing else there is changed.
pub const ID_PREFIX: &str = "singularr-";
/// Pixels between two nodes in the one column of a flow.
pub const ROW: i64 = 150;
/// What a toolkit node passes the launcher after the step's index: the file Tdarr's library
/// holds, which is the run's queue path.
pub const FILE_ARGUMENT: &str = "--file \"{{{args.originalLibraryFile._id}}}\"";
/// Where the result step writes the output: Tdarr's cache, where it becomes the working file.
pub const OUTPUT_PATH: &str = "${cacheDir}/${fileName}.mkv";
/// What the library fields of a captured library hold that a template must not: its counters,
/// its statistics and its history. The compiler drops them from any template it is given.
pub const NOT_IN_A_TEMPLATE: [&str; 6] = [
    "totalTranscodeCount",
    "totalHealthCheckCount",
    "sizeDiff",
    "scanFound",
    "createdAt",
    "schedule",
];
/// Fields of a captured library that are its own: its id, its name, its folder, its cache and
/// its flow. The compiler writes each.
pub const OWN_FIELDS: [&str; 5] = ["_id", "name", "folder", "cache", "flowId"];
/// What a library Singularr writes leaves out of its scans: the folder a run keeps its work files
/// in, below the run's own folder. Tdarr matches each entry anywhere in a file's path, so the
/// entry holds its slashes: a title with the word in its name is not left out.
pub const WORK_FOLDERS: &str = "/work/";

/// A queue root: the folder runs are staged under, one per dataset so that an import is a
/// rename, with Tdarr's cache folder on the same dataset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Root {
    /// Its id, as library ids name it: `plex`, `jellyfin`.
    pub id: String,
    pub path: String,
    pub cache: String,
    /// The folders the root holds already, which no flow's key may name: its flows' libraries
    /// watch `<path>/<key>`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reserved: Vec<String>,
}

/// What the installation tells the controller, as its controller file holds it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Controller {
    /// The toolkit's launcher on the Tdarr node. `None`: no node runs the toolkit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launcher: Option<String>,
    /// The library template's file, beside the controller file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library_template: Option<String>,
    #[serde(default, rename = "root", skip_serializing_if = "Vec::is_empty")]
    pub roots: Vec<Root>,
}

impl Controller {
    pub fn from_toml(text: &str) -> Result<Controller, FlowError> {
        let c: Controller = toml::from_str(text).map_err(|e| FlowError::Read(e.to_string()))?;
        if c.roots.len() > MOST_ITEMS {
            return Err(FlowError::Invalid(format!(
                "A controller file names {MOST_ITEMS} queue roots at most."
            )));
        }
        for (i, r) in c.roots.iter().enumerate() {
            if !valid_root_id(&r.id) {
                return Err(FlowError::Invalid(format!(
                    "A queue root's id is lowercase letters and digits, at most 16, not `{}`.",
                    r.id
                )));
            }
            let plain = |w: &String| {
                !w.is_empty()
                    && w.chars().count() <= LONGEST
                    && !w.chars().any(|c| c.is_control() || c == '/' || c == '\\')
                    && w != "."
                    && w != ".."
            };
            if r.reserved.len() > MOST_ITEMS || !r.reserved.iter().all(plain) {
                return Err(FlowError::Invalid(format!(
                    "The queue root `{}` reserves folder names, {MOST_ITEMS} at most.",
                    r.id
                )));
            }
            if c.roots[..i].iter().any(|o| o.id == r.id) {
                return Err(FlowError::Invalid(format!(
                    "The queue root `{}` is named twice.",
                    r.id
                )));
            }
            if !r.path.starts_with('/') || !r.cache.starts_with('/') {
                return Err(FlowError::Invalid(format!(
                    "The queue root `{}` has a path and a cache that are absolute paths.",
                    r.id
                )));
            }
        }
        if c.launcher.as_ref().is_some_and(|l| !l.starts_with('/')) {
            return Err(FlowError::Invalid(
                "The launcher is an absolute path on the Tdarr node.".to_string(),
            ));
        }
        // The template is a file beside the controller file, never one elsewhere.
        if c.library_template.as_ref().is_some_and(|t| {
            t.is_empty()
                || t.starts_with('.')
                || t.chars()
                    .any(|c| c.is_control() || c == '/' || c == '\\' || c == ':')
        }) {
            return Err(FlowError::Invalid(
                "The library template is the name of a file beside the controller file."
                    .to_string(),
            ));
        }
        Ok(c)
    }

    pub fn root_ids(&self) -> Vec<String> {
        self.roots.iter().map(|r| r.id.clone()).collect()
    }
}

/// How the steps are built. P1 knows one form: every step runs the toolkit. P10 adds the
/// basic form, Tdarr's Community plugins with the settings as their inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    Toolkit,
}

/// What the compiler is given beside the flow.
#[derive(Debug, Clone, Copy)]
pub struct Target<'a> {
    pub form: Form,
    /// The toolkit's launcher on the node.
    pub launcher: &'a str,
    /// A library of this Tdarr with its ids, counters and history removed.
    pub template: &'a Value,
    /// The installation's queue roots; the flow serves those it names, or all of them.
    pub roots: &'a [Root],
}

/// What the compiler writes for one flow version.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Compiled {
    pub flow: Value,
    /// One library per root the flow serves, in the installation's order of roots.
    pub libraries: Vec<CompiledLibrary>,
    pub steps_hash: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CompiledLibrary {
    pub root: String,
    pub library: Value,
}

pub fn flow_id(key: &str) -> String {
    format!("{ID_PREFIX}{key}")
}

pub fn library_id(key: &str, root: &str) -> String {
    format!("{ID_PREFIX}{key}-{root}")
}

/// A library template from a library Tdarr holds: its own fields, counters, statistics and
/// history removed. `None` for a document that is no library.
pub fn template_of(library: &Value) -> Option<Value> {
    let mut map = library.as_object()?.clone();
    for key in OWN_FIELDS.iter().chain(NOT_IN_A_TEMPLATE.iter()) {
        map.remove(*key);
    }
    Some(Value::Object(map))
}

/// The id of a run step's node.
fn node_id(s: &RunStep) -> String {
    format!("step-{}-{}", s.index, s.kind.id().replace('_', "-"))
}

/// The nodes' names: the step's name, and its number among the steps of its kind when there
/// are more of them.
fn node_names(steps: &[RunStep]) -> Vec<String> {
    steps
        .iter()
        .map(|s| {
            let same: Vec<&RunStep> = steps.iter().filter(|o| o.kind == s.kind).collect();
            if same.len() < 2 {
                s.kind.label().to_string()
            } else {
                let n = same.iter().position(|o| o.index == s.index).unwrap_or(0) + 1;
                format!("{} {n}", s.kind.label())
            }
        })
        .collect()
}

fn node(id: &str, name: &str, plugin: &str, inputs: Value, row: usize) -> Value {
    let y = ROW * row as i64;
    json!({
        "id": id,
        "name": name,
        "sourceRepo": "Community",
        "pluginName": plugin,
        "version": "1.0.0",
        "inputsDB": inputs,
        "fpEnabled": true,
        "position": {"x": 0, "y": y},
    })
}

/// A step that runs the toolkit. The result step writes the output into Tdarr's cache, where it
/// becomes the working file.
fn toolkit_node(launcher: &str, s: &RunStep, name: &str, row: usize) -> Value {
    let result = s.kind == StepKind::Result;
    let arguments = if result {
        format!(
            "step {} {FILE_ARGUMENT} --output \"${{outputFilePath}}\"",
            s.index
        )
    } else {
        format!("step {} {FILE_ARGUMENT}", s.index)
    };
    let inputs = json!({
        "useCustomCliPath": "true",
        "customCliPath": launcher,
        "cliArguments": arguments,
        "outputFileBecomesWorkingFile": if result { "true" } else { "false" },
        "doesCommandCreateOutputFile": if result { "true" } else { "false" },
        "userOutputFilePath": if result { OUTPUT_PATH } else { "" },
    });
    node(&node_id(s), name, "runCli", inputs, row)
}

/// The schedule as Tdarr writes it: a slot per hour of the week, `Sun:00-01` to `Sat:23-00`.
fn schedule(flow: &Flow) -> Value {
    let mut slots = Vec::with_capacity(7 * 24);
    for day in Day::ALL {
        for hour in 0..24u8 {
            let checked =
                flow.schedule.is_empty() || flow.schedule.iter().any(|w| w.holds(day, hour));
            slots.push(json!({
                "_id": format!("{}:{hour:02}-{:02}", day.tdarr(), (hour + 1) % 24),
                "checked": checked,
            }));
        }
    }
    Value::Array(slots)
}

/// The description Tdarr shows: the flow is Singularr's, with its key and its steps' hash. No
/// version: a save that changes only settings writes the same documents.
pub fn description(key: &str, steps_hash: &str) -> String {
    format!("Singularr flow {key}, steps {steps_hash}")
}

/// The Tdarr flow and libraries of a flow.
pub fn compile(flow: &Flow, target: &Target<'_>) -> Result<Compiled, FlowError> {
    let template = target
        .template
        .as_object()
        .ok_or_else(|| FlowError::Invalid("The library template is no JSON object.".into()))?;
    let served: Vec<&Root> = match &flow.roots {
        None => target.roots.iter().collect(),
        Some(ids) => {
            let mut out = Vec::new();
            for id in ids {
                let root = target.roots.iter().find(|r| &r.id == id).ok_or_else(|| {
                    FlowError::Invalid(format!("`{id}` is not a queue root of the installation."))
                })?;
                out.push(root);
            }
            out.sort_by_key(|r| target.roots.iter().position(|o| o.id == r.id));
            out
        }
    };
    let steps_hash = flow.steps_hash();
    let steps = flow.run_steps();
    let names = node_names(&steps);
    let mut nodes = vec![node(
        "input",
        "Input",
        "inputFile",
        json!({"fileAccessChecks": "true", "pauseNodeIfAccessChecksFail": "true"}),
        0,
    )];
    for (s, name) in steps.iter().zip(&names) {
        let row = nodes.len();
        nodes.push(match target.form {
            Form::Toolkit => toolkit_node(target.launcher, s, name, row),
        });
    }
    if let Some(health) = flow.verify().and_then(|v| v.health) {
        let kind = match health {
            Health::Quick => "quick",
            Health::Thorough => "thorough",
        };
        nodes.push(node(
            "health",
            "Health check",
            "runHealthCheck",
            json!({"type": kind}),
            nodes.len(),
        ));
    }
    nodes.push(node(
        "set-original",
        "Set Original File",
        "replaceOriginalFile",
        json!({}),
        nodes.len(),
    ));
    let edges: Vec<Value> = nodes
        .windows(2)
        .enumerate()
        .map(|(i, pair)| {
            json!({
                "id": format!("e{}", i + 1),
                "source": pair[0]["id"],
                "sourceHandle": "1",
                "target": pair[1]["id"],
            })
        })
        .collect();
    let id = flow_id(&flow.key);
    let display = format!("{} (Singularr)", flow.name);
    let tdarr_flow = json!({
        "_id": id,
        "name": display,
        "description": description(&flow.key, &steps_hash),
        "tags": "",
        "priority": 1,
        "flowPlugins": nodes,
        "flowEdges": edges,
    });
    let libraries = served
        .into_iter()
        .map(|root| {
            let mut map: Map<String, Value> = template.clone();
            for key in NOT_IN_A_TEMPLATE {
                map.remove(key);
            }
            map.insert("_id".into(), json!(library_id(&flow.key, &root.id)));
            map.insert("name".into(), json!(display));
            map.insert(
                "folder".into(),
                json!(format!("{}/{}", root.path.trim_end_matches('/'), flow.key)),
            );
            map.insert("cache".into(), json!(root.cache));
            map.insert("output".into(), json!("."));
            // Files reach the library as Singularr sends them, one run at a time.
            map.insert("folderWatching".into(), json!(false));
            map.insert("scanOnStart".into(), json!(false));
            map.insert("scheduledScanFindNew".into(), json!(false));
            map.insert("holdNewFiles".into(), json!(false));
            map.insert("foldersToIgnore".into(), json!(WORK_FOLDERS));
            map.insert("processLibrary".into(), json!(true));
            map.insert("flowId".into(), json!(id));
            map.insert("schedule".into(), schedule(flow));
            let decision = map.entry("decisionMaker").or_insert_with(|| json!({}));
            if let Some(d) = decision.as_object_mut() {
                d.insert("settingsFlows".into(), json!(true));
                d.insert("settingsPlugin".into(), json!(false));
                d.insert("settingsVideo".into(), json!(false));
                d.insert("settingsAudio".into(), json!(false));
            }
            CompiledLibrary {
                root: root.id.clone(),
                library: Value::Object(map),
            }
        })
        .collect();
    Ok(Compiled {
        flow: tdarr_flow,
        libraries,
        steps_hash,
    })
}
