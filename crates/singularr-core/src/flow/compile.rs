//! The compiler: a flow version into one Tdarr flow and one Tdarr library per queue root it
//! serves (`.agent/topics/processing-controller.md`, section 6). A pure function: the flow and its
//! version, the toolkit's launcher, the installation's library template and its queue roots
//! in; JSON documents out, as Tdarr's record store holds them.
//!
//! Every step becomes a node that runs the toolkit (`runCli` with the launcher): it finds its
//! run folder from the queue path and its settings in `run.json`, so the graph depends on the
//! order and kinds of the steps alone (the flow's `steps_hash`), and a save that changes only
//! settings writes the same documents. The step runner's form ([`Form::Runner`]) is the same graph
//! with Singularr's own plugin in each node ([`STEP_PLUGIN`]), which reads the same `run.json`. Each node passes the launcher `step <index> --file <queue
//! path>` and nothing else, the one form the launcher takes. No step makes an output file of
//! Tdarr's: Tdarr's working file stays the queue file from the first node to the last. The
//! compiler adds `join` when video and audio are made apart, `result` after the flow's steps,
//! which leaves the output in the run folder and names it in `result.json` for the hand back, and
//! `place` after it when the node places the output (`to = in_place` or `folder`). The graph holds
//! no Set Original File and no health check of Tdarr's: `verify.health` is the toolkit's, and the
//! only setting of a verify step `run.json` gives the node; Singularr makes the step's other checks
//! at the hand-back ([`super::verify`]). Basic
//! steps, built from Tdarr's Community plugins, are part P10: they take another [`Form`].
//! A container step is one of them (Set container): the toolkit's join writes Matroska on its
//! own, so the toolkit's form takes no container step.
//!
//! The native form ([`Form::Native`], `super::native`) is for an installation with no step
//! runner: Tdarr's Community plugins with fixed inputs, one Tdarr flow per variant, each node at
//! the version Tdarr's catalog holds. Its libraries are one per variant and root, all watching the
//! flow's folder of the root, so a run's folder lies in each.
//!
//! A library Singularr writes takes files only as Singularr sends them: no folder watching, no
//! scan at start or by the hour, no holding of new files, and the run folders' work folders out
//! of every scan. It runs no health check of Tdarr's either: the toolkit's verify checks the file,
//! and Tdarr's own would decode every queue file again.

use super::native::{self, Catalog};
use super::{
    Day, Flow, FlowError, LONGEST, LONGEST_TEXT, MOST_ITEMS, RunStep, Spot, StepKind, Video,
    valid_root_id,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

/// The start of every id Singularr writes in Tdarr. Nothing else there is changed.
pub const ID_PREFIX: &str = "singularr-";
/// Pixels between two nodes in the one column of a flow.
pub const ROW: i64 = 150;
/// What a toolkit node passes the launcher after the step's index: the file Tdarr's library
/// holds, which is the run's queue path.
pub const FILE_ARGUMENT: &str = "--file \"{{{args.originalLibraryFile._id}}}\"";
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
    /// The root folder of each quality profile, by the profile's name: where a flow's `after`
    /// moves a movie whose profile it sets. A profile it does not name moves nothing.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub profile_roots: BTreeMap<String, String>,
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
        if c.profile_roots.len() > MOST_ITEMS
            || c.profile_roots.iter().any(|(name, root)| {
                name.trim().is_empty()
                    || name.chars().count() > LONGEST
                    || !root.starts_with('/')
                    || root.chars().count() > LONGEST_TEXT
            })
        {
            return Err(FlowError::Invalid(format!(
                "`profile_roots` names quality profiles, {MOST_ITEMS} at most, each with an absolute path."
            )));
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

/// The flow plugin of the step runner, in Tdarr's folder of local plugins: one step of a run.
pub const STEP_PLUGIN: &str = "singularrStep";

/// The toolkit runs arbitrary supported flows, and so does the step runner. Stock health uses two
/// verified Community plugins. Native compiles the steps Tdarr's Community plugins make with fixed
/// inputs, one flow per variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    Toolkit,
    /// Each step is Singularr's own plugin, installed in Tdarr.
    Runner,
    StockHealth,
    Native,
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
    /// Tdarr's catalog of Community flow plugins: the native form writes each node at its
    /// plugin's version there, and is refused for a plugin it lacks. The step runner's form
    /// takes its own plugin's version from it. The other forms write `1.0.0`.
    pub catalog: Option<&'a Catalog>,
}

/// What the compiler writes for one flow version.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Compiled {
    /// The flow, or the first variant's.
    pub flow: Value,
    /// One library per root the flow serves, in the installation's order of roots; for a flow
    /// of more variants, one per variant and root, the variants in order.
    pub libraries: Vec<CompiledLibrary>,
    pub steps_hash: String,
    /// The flows of the second variant on, in order. Empty for a flow of one variant.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub more: Vec<Value>,
    /// The variants' names, in order, the first's included. Empty for a flow of one variant.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub variants: Vec<String>,
    /// Each plugin's version the nodes name, by plugin: the catalog's, for the native form.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub plugins: BTreeMap<String, String>,
}

impl Compiled {
    /// Every flow it writes, the first variant's first.
    pub fn flows(&self) -> Vec<&Value> {
        std::iter::once(&self.flow)
            .chain(self.more.iter())
            .collect()
    }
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

/// A variant's flow: `singularr-<key>-<variant>`; the flow's own id for none.
pub fn variant_flow_id(key: &str, variant: Option<&str>) -> String {
    match variant {
        Some(v) => format!("{ID_PREFIX}{key}-{v}"),
        None => flow_id(key),
    }
}

/// A variant's library at a root: `singularr-<key>-<variant>-<root>`; the flow's own for none.
pub fn variant_library_id(key: &str, variant: Option<&str>, root: &str) -> String {
    match variant {
        Some(v) => format!("{ID_PREFIX}{key}-{v}-{root}"),
        None => library_id(key, root),
    }
}

/// The variant and the root of a library of the flow `key`, by its id: `(None, root)` for a
/// flow of one variant. `None` for an id that is not one of the flow's libraries.
pub fn library_parts(key: &str, id: &str) -> Option<(Option<String>, String)> {
    let rest = id.strip_prefix(&format!("{ID_PREFIX}{key}-"))?;
    match rest.split_once('-') {
        Some((v, root)) if native::is_variant(v) && valid_root_id(root) => {
            Some((Some(v.to_string()), root.to_string()))
        }
        None if valid_root_id(rest) => Some((None, rest.to_string())),
        _ => None,
    }
}

/// The variant of a flow document of the flow `key`, by its id: `Some(None)` for the flow's own.
/// The whole remainder after `singularr-<key>-` is the variant's name, so a variant of the flow
/// `a-b` is never read as one of the flow `a`.
pub fn flow_variant(key: &str, id: &str) -> Option<Option<String>> {
    if id == flow_id(key) {
        return Some(None);
    }
    let v = id.strip_prefix(&format!("{ID_PREFIX}{key}-"))?;
    native::is_variant(v).then(|| Some(v.to_string()))
}

/// The flows an apply of the native form wrote still make the flow as it is now: for each
/// variant the flow makes, the written flow of its id holds the same plugins with the same
/// inputs, in order (versions left out). A setting saved since, or a variant the written flows
/// lack, is not applied; nor is a flow the native form cannot make now.
pub fn native_written_now(flow: &Flow, written: &[&Value]) -> bool {
    let all = native::variants(flow);
    if all.len() > native::MOST_VARIANTS {
        return false;
    }
    let named = native::variant_names(&all);
    all.iter().zip(&named).all(|(video, variant)| {
        let Ok(graph) = native::graph(flow, video.as_ref()) else {
            return false;
        };
        let id = variant_flow_id(&flow.key, variant.as_deref());
        written
            .iter()
            .find(|d| d["_id"] == id.as_str())
            .is_some_and(|d| native::written_nodes(d) == native::graph_nodes(&graph))
    })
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
pub fn node_id(index: usize, kind: super::StepKind) -> String {
    format!("step-{index}-{}", kind.id().replace('_', "-"))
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
    versioned(id, name, plugin, "1.0.0", inputs, row)
}

fn versioned(
    id: &str,
    name: &str,
    plugin: &str,
    version: &str,
    inputs: Value,
    row: usize,
) -> Value {
    let y = ROW * row as i64;
    json!({
        "id": id,
        "name": name,
        "sourceRepo": "Community",
        "pluginName": plugin,
        "version": version,
        "inputsDB": inputs,
        "fpEnabled": true,
        "position": {"x": 0, "y": y},
    })
}

/// A step that runs the toolkit. It makes no output file of Tdarr's: the working file stays the
/// queue file, and the step finds its run from it.
fn toolkit_node(launcher: &str, s: &RunStep, name: &str, row: usize) -> Value {
    let inputs = json!({
        "useCustomCliPath": "true",
        "customCliPath": launcher,
        "cliArguments": format!("step {} {FILE_ARGUMENT}", s.index),
        "outputFileBecomesWorkingFile": "false",
        "doesCommandCreateOutputFile": "false",
        "userOutputFilePath": "",
    });
    node(&node_id(s.index, s.kind), name, "runCli", inputs, row)
}

/// A step the step runner makes. Its working file stays the queue file too: the plugin finds the
/// run beside it, and the step's settings in `run.json`.
fn runner_node(version: &str, s: &RunStep, name: &str, row: usize) -> Value {
    let inputs = json!({"step": s.index.to_string()});
    let id = node_id(s.index, s.kind);
    let mut node = versioned(&id, name, STEP_PLUGIN, version, inputs, row);
    node["sourceRepo"] = json!("Local");
    node
}

/// The node is a step the step runner makes.
pub fn is_step(node: &Value) -> bool {
    node["pluginName"] == STEP_PLUGIN && node["sourceRepo"] == "Local"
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

/// The id of a native node: its place in the graph and its plugin.
pub fn native_node_id(row: usize, plugin: &str) -> String {
    format!("n{row}-{plugin}")
}

/// One variant's native graph: its nodes with the catalog's versions, and the plugins they name.
fn native_flow(
    flow: &Flow,
    video: Option<&Video>,
    catalog: &Catalog,
    plugins: &mut BTreeMap<String, String>,
) -> Result<(Vec<Value>, Vec<Value>), FlowError> {
    let graph = native::graph(flow, video)?;
    let mut nodes = Vec::with_capacity(graph.len());
    for (row, n) in graph.iter().enumerate() {
        let version = catalog.version(n.plugin)?;
        catalog.check_inputs(n)?;
        plugins.insert(n.plugin.to_string(), version.to_string());
        nodes.push(versioned(
            &native_node_id(row, n.plugin),
            n.plugin,
            n.plugin,
            version,
            n.inputs.clone(),
            row,
        ));
    }
    Ok((nodes.clone(), edges(&nodes)))
}

/// One column of nodes, each to the next by its first output.
fn edges(nodes: &[Value]) -> Vec<Value> {
    nodes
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
        .collect()
}

/// The native form: a Tdarr flow per variant, libraries per variant and root.
fn compile_native(
    flow: &Flow,
    target: &Target<'_>,
    template: &Map<String, Value>,
    served: &[&Root],
) -> Result<Compiled, FlowError> {
    let catalog = target
        .catalog
        .ok_or_else(|| FlowError::Invalid("Tdarr's plugin catalog was not read.".to_string()))?;
    if served.is_empty() {
        return Err(FlowError::Invalid(
            "Configure a queue root for this flow.".to_string(),
        ));
    }
    let all = native::variants(flow);
    if all.len() > native::MOST_VARIANTS {
        return Err(FlowError::Invalid(native::TOO_MANY_VARIANTS.to_string()));
    }
    let named = native::variant_names(&all);
    let steps_hash = flow.steps_hash();
    let display = format!("{} (Singularr)", flow.name);
    let mut plugins = BTreeMap::new();
    let mut flows = Vec::with_capacity(all.len());
    let mut libraries = Vec::new();
    for (video, variant) in all.iter().zip(&named) {
        let (nodes, edges) = native_flow(flow, video.as_ref(), catalog, &mut plugins)?;
        let id = variant_flow_id(&flow.key, variant.as_deref());
        let name = match variant {
            Some(v) => format!("{} (Singularr, {v})", flow.name),
            None => display.clone(),
        };
        flows.push(json!({
            "_id": id,
            "name": name,
            "description": description(&flow.key, &steps_hash),
            "tags": "",
            "priority": 1,
            "flowPlugins": nodes,
            "flowEdges": edges,
        }));
        for root in served {
            let mut map = library(flow, template, root, &name, &id);
            map.insert(
                "_id".into(),
                json!(variant_library_id(&flow.key, variant.as_deref(), &root.id)),
            );
            // Run as a transcode job: the graph makes the output and moves it beside the queue
            // file, in the run folder. Nothing is copied or converted folder to folder.
            map.insert("processTranscodes".into(), json!(true));
            map.insert("folderToFolderConversion".into(), json!(false));
            map.insert("folderToFolderConversionDeleteSource".into(), json!(false));
            map.insert("copyIfConditionsMet".into(), json!(false));
            // The queue file of a native run is `<stem>.source` (no container's extension), so
            // the output moved beside it never takes its place, or a ts, avi or mpg source's own
            // name: the library takes them.
            let mut filter: Vec<String> = map
                .get("containerFilter")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .split(',')
                .map(|c| c.trim().to_string())
                .filter(|c| !c.is_empty())
                .collect();
            for c in std::iter::once(native::INPUT_EXTENSION).chain(native::GENPTS_CONTAINERS) {
                if !filter.iter().any(|f| f == c) {
                    filter.push(c.to_string());
                }
            }
            map.insert("containerFilter".into(), json!(filter.join(",")));
            libraries.push(CompiledLibrary {
                root: root.id.clone(),
                library: Value::Object(map),
            });
        }
    }
    let first = flows.remove(0);
    Ok(Compiled {
        flow: first,
        libraries,
        steps_hash,
        more: flows,
        variants: named.into_iter().flatten().collect(),
        plugins,
    })
}

/// A library of the flow at a root, from the template: the fields every form writes.
fn library(
    flow: &Flow,
    template: &Map<String, Value>,
    root: &Root,
    name: &str,
    flow_id: &str,
) -> Map<String, Value> {
    let mut map: Map<String, Value> = template.clone();
    for key in NOT_IN_A_TEMPLATE {
        map.remove(key);
    }
    map.insert("_id".into(), json!(library_id(&flow.key, &root.id)));
    map.insert("name".into(), json!(name));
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
    // The toolkit's verify checks the file: Tdarr's own health check would decode every queue
    // file again.
    map.insert("processHealthChecks".into(), json!(false));
    map.insert("processLibrary".into(), json!(true));
    map.insert("flowId".into(), json!(flow_id));
    map.insert("schedule".into(), schedule(flow));
    let decision = map.entry("decisionMaker").or_insert_with(|| json!({}));
    if let Some(d) = decision.as_object_mut() {
        d.insert("settingsFlows".into(), json!(true));
        d.insert("settingsPlugin".into(), json!(false));
        d.insert("settingsVideo".into(), json!(false));
        d.insert("settingsAudio".into(), json!(false));
    }
    map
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
    if target.form == Form::Native {
        if flow.output.to == super::To::CheckOnly {
            return Err(FlowError::Invalid(
                "Check only uses the stock Tdarr health check.".into(),
            ));
        }
        return compile_native(flow, target, template, &served);
    }
    let stock = if target.form == Form::StockHealth {
        if template
            .get("decisionMaker")
            .is_some_and(|d| !d.is_object())
        {
            return Err(FlowError::Invalid(
                "The library template needs a valid decisionMaker object for stock Tdarr flows."
                    .into(),
            ));
        }
        if served.is_empty() {
            return Err(FlowError::Invalid(
                "Configure a queue root for this health check.".into(),
            ));
        }
        Some(flow.stock_health()?)
    } else {
        if flow.output.to == super::To::CheckOnly {
            return Err(FlowError::Invalid(
                "Check only uses the stock Tdarr health check.".into(),
            ));
        }
        if target.form == Form::Runner
            && let Some(i) = flow
                .steps
                .iter()
                .position(|s| s.kind() == StepKind::QualitySearch)
        {
            return Err(FlowError::At(
                Spot::step(i + 1),
                format!(
                    "Step {}: the step runner makes no quality search. Use Choose by probe, or a fixed quality.",
                    i + 1
                ),
            ));
        }
        // The toolkit's join holds what its steps made and nothing else: without a step for the sound,
        // the output would have none.
        if target.form == Form::Toolkit && flow.joins() && !flow.makes_both() {
            return Err(FlowError::Invalid(
                "The toolkit needs a video step and an audio step. Add the missing one as a copy, or use the step runner.".into(),
            ));
        }
        if target.form == Form::Toolkit
            && let Some(i) = flow
                .steps
                .iter()
                .position(|s| s.kind() == StepKind::Container)
        {
            return Err(FlowError::At(
                Spot::step(i + 1),
                format!(
                    "Step {}: the toolkit writes Matroska and takes no container step. Remove it to apply the flow.",
                    i + 1
                ),
            ));
        }
        None
    };
    let version = match target.form {
        Form::Runner => Some(
            target
                .catalog
                .and_then(|c| c.plugins.get(STEP_PLUGIN))
                .ok_or_else(|| FlowError::Invalid("Tdarr has no step runner.".into()))?,
        ),
        _ => None,
    };
    let steps_hash = flow.steps_hash();
    let steps = flow.run_steps();
    let names = node_names(&steps);
    let mut nodes = vec![node(
        "input",
        "Input",
        "inputFile",
        if stock.is_some() {
            json!({"fileAccessChecks":"false","pauseNodeIfAccessChecksFail":"false"})
        } else {
            json!({"fileAccessChecks": "true", "pauseNodeIfAccessChecksFail": "true"})
        },
        0,
    )];
    for (s, name) in steps.iter().zip(&names) {
        let row = nodes.len();
        nodes.push(match stock {
            Some(health) => node(
                &node_id(s.index, s.kind),
                name,
                "runHealthCheck",
                json!({"type":health.id(), "gpuAcceleration":"none"}),
                row,
            ),
            None => match version {
                Some(version) => runner_node(version, s, name, row),
                None => toolkit_node(target.launcher, s, name, row),
            },
        });
    }
    let edges = edges(&nodes);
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
            let mut map = library(flow, template, root, &display, &id);
            if stock.is_some() {
                // Run the graph as a transcode job. The graph only reads the source.
                map.insert("processTranscodes".into(), json!(true));
                map.insert("folderToFolderConversion".into(), json!(false));
                map.insert("folderToFolderConversionDeleteSource".into(), json!(false));
                map.insert("copyIfConditionsMet".into(), json!(false));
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
        more: Vec::new(),
        variants: Vec::new(),
        plugins: version
            .map(|v| (STEP_PLUGIN.to_string(), v.clone()))
            .into_iter()
            .collect(),
    })
}
