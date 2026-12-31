//! One step of a run: what it is asked with, what it answers, and the frame every kind shares.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use singularr_core::flow::StepKind;

use crate::media::Media;

/// The run file's schema this runner reads.
const SCHEMA: u64 = 2;

/// A program of the node. The plugin finds it where Tdarr keeps its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tool {
    Ffmpeg,
    Ffprobe,
    Mkvmerge,
}

impl Tool {
    fn name(self) -> &'static str {
        match self {
            Tool::Ffmpeg => "ffmpeg",
            Tool::Ffprobe => "ffprobe",
            Tool::Mkvmerge => "mkvmerge",
        }
    }
}

/// What the plugin keeps of a program's standard output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Keep {
    /// All of it, as text.
    All,
    /// Its last lines.
    Tail,
    /// Only how many bytes it was.
    Count,
}

/// One thing for the plugin to do. A name of a work file is a bare file name in the run's `work`
/// folder; every other path stands in a program's arguments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Act {
    /// Remove the `result.json` a failed pass left: this pass decides again.
    Forget,
    /// Remove the temporary files an earlier pass left in `work`.
    Sweep,
    /// Start a program and wait for its end.
    Run {
        tool: Tool,
        args: Vec<String>,
        keep: Keep,
        /// Stop it after this many seconds.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u32>,
        /// Hand it the arguments in a JSON file (mkvmerge).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        by_file: bool,
        /// The running time it goes through in milliseconds, for the progress Tdarr shows.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        span_ms: Option<u64>,
    },
    /// The size of a file, by its path below the run's folder.
    Size { path: String },
    /// A small text file of `work`.
    Text { name: String },
    /// A finished temporary file of `work` takes its name.
    Take { from: String, name: String },
    /// Remove a file of `work`.
    Drop { name: String },
}

/// What came of an act.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Got {
    /// A program's exit code. `None`: it did not start, or was stopped.
    pub code: Option<i64>,
    /// It ran longer than its limit.
    pub late: bool,
    /// Why it did not start, or why a file could not be read, named or removed.
    pub error: Option<String>,
    /// The output kept, or a file's text.
    pub text: String,
    /// The bytes of the output, or a file's size. `None`: there is no such file.
    pub bytes: Option<u64>,
    /// The last lines of its standard error.
    pub said: String,
    /// The seconds it took.
    pub took: f64,
    /// The files a sweep removed.
    pub count: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Seen {
    pub act: Act,
    pub got: Got,
}

/// The node a step runs on.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Node {
    pub name: String,
    /// The encoders it uses, `nvenc` or `software`, where its environment says so
    /// (`SINGULARR_ENCODER`). `None`: found by trying.
    pub encoder: Option<String>,
    /// A preset of the software encoders in place of the flow's (`SINGULARR_SOFTWARE_PRESET`), for
    /// tests.
    pub preset: Option<String>,
}

/// What a step is asked with.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Ask {
    /// The step's place in the run, from 0.
    pub index: usize,
    /// The run's folder: an absolute path with no slash at its end.
    pub dir: String,
    /// The file the job came in on: a name in that folder.
    pub file: String,
    /// `run.json`.
    pub run: Value,
    /// The evidence of the run's steps, by index.
    #[serde(default)]
    pub evidence: BTreeMap<usize, Value>,
    /// `result.json`.
    #[serde(default)]
    pub result: Option<Value>,
    #[serde(default)]
    pub node: Node,
    #[serde(default)]
    pub seen: Vec<Seen>,
}

/// A step's end.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Done {
    pub ok: bool,
    /// Its evidence. `None`: an earlier pass did this step, and what it wrote stays. The plugin
    /// adds when it started and ended.
    pub evidence: Option<Value>,
    /// `result.json`, when the run ends with this step or stands differently after it.
    pub result: Option<Value>,
    /// Lines for Tdarr's job report.
    pub log: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reply {
    Do(Act),
    Done(Box<Done>),
    /// The step cannot run at all: nothing is written, and the job fails with this reason.
    Refused(String),
}

/// Why a step's walk stopped before its end.
pub(crate) enum Stop {
    /// It needs to see what comes of this.
    Need(Act),
    /// The step fails: the reason a person reads.
    Failed(String),
    /// The step cannot run.
    Refused(String),
}

pub(crate) type Go<T> = Result<T, Stop>;

pub(crate) fn failed<T>(why: impl Into<String>) -> Go<T> {
    Err(Stop::Failed(why.into()))
}

pub(crate) struct Step<'a> {
    pub ask: &'a Ask,
    pub settings: &'a Value,
    /// What the evidence says was measured.
    pub measured: Map<String, Value>,
    kind: StepKind,
    at: usize,
    parts: usize,
    notes: Vec<String>,
    inputs: Vec<Value>,
    outputs: Vec<Value>,
    /// The run needs nothing more: why.
    pub not_needed: Option<String>,
    /// The output `result.json` names.
    pub output: Option<Value>,
    source: Option<std::rc::Rc<Media>>,
    size: Option<u64>,
}

static NOTHING: Value = Value::Null;

impl<'a> Step<'a> {
    fn entry(&self, index: usize) -> &'a Value {
        &self.ask.run["steps"][index]
    }

    pub fn index(&self) -> usize {
        self.ask.index
    }

    /// The step's settings, held to their type: a word or a field nobody knows ends the step before
    /// a program starts.
    pub fn typed<T: serde::de::DeserializeOwned>(&self) -> Go<T> {
        match T::deserialize(self.settings) {
            Ok(v) => Ok(v),
            Err(e) => failed(format!("The step's settings do not read: {e}")),
        }
    }

    /// What comes of an act: seen already, or to be done first.
    fn act(&mut self, act: Act) -> Go<&'a Got> {
        let n = self.at;
        self.at += 1;
        match self.ask.seen.get(n) {
            None => Err(Stop::Need(act)),
            Some(s) if s.act == act => Ok(&s.got),
            Some(_) => Err(Stop::Refused(
                "What was seen does not follow from what was asked.".to_string(),
            )),
        }
    }

    pub fn note(&mut self, line: impl Into<String>) {
        self.notes.push(line.into());
    }

    /// Run a program to its end, whatever it says.
    pub fn run_for(
        &mut self,
        tool: Tool,
        args: Vec<String>,
        keep: Keep,
        limit: Option<u32>,
        span_ms: Option<u64>,
    ) -> Go<&'a Got> {
        let got = self.act(Act::Run {
            tool,
            args,
            keep,
            limit,
            by_file: tool == Tool::Mkvmerge && keep != Keep::All,
            span_ms,
        })?;
        match &got.error {
            Some(why) => failed(format!("Could not start {}: {why}", tool.name())),
            None => Ok(got),
        }
    }

    /// Run a program that has to succeed: `what` failed, with its last words, when it does not.
    pub fn run_or(
        &mut self,
        what: &str,
        tool: Tool,
        args: Vec<String>,
        keep: Keep,
        span_ms: Option<u64>,
    ) -> Go<&'a Got> {
        let got = self.run_for(tool, args, keep, None, span_ms)?;
        // mkvmerge ends with 1 for a warning: the checks after it decide.
        let fine = got.code == Some(0) || (tool == Tool::Mkvmerge && got.code == Some(1));
        if fine {
            return Ok(got);
        }
        let said = if tool == Tool::Mkvmerge && !got.text.trim().is_empty() {
            &got.text
        } else {
            &got.said
        };
        failed(format!("{what} failed: {}", last_words(said, got)))
    }

    /// A temporary name in `work`: short, whatever the output's is, since a file name has 255 bytes.
    pub fn part(&mut self) -> String {
        self.parts += 1;
        format!(".{}.{}.part", self.ask.index, self.parts)
    }

    /// The whole path of a file of `work`.
    pub fn work(&self, name: &str) -> String {
        format!("{}/work/{name}", self.ask.dir)
    }

    /// A finished file takes its name: the step made it. Its size.
    pub fn take(&mut self, from: &str, name: &str) -> Go<u64> {
        let got = self.act(Act::Take {
            from: from.to_string(),
            name: name.to_string(),
        })?;
        let Some(size) = got.bytes else {
            return failed(format!(
                "Could not keep {name}: {}",
                got.error.as_deref().unwrap_or("it was not written")
            ));
        };
        self.outputs
            .push(json!({"path": format!("work/{name}"), "size": size}));
        Ok(size)
    }

    pub fn drop_part(&mut self, name: &str) -> Go<()> {
        self.act(Act::Drop {
            name: name.to_string(),
        })
        .map(|_| ())
    }

    /// The text of a small work file: empty when it was not written.
    pub fn text(&mut self, name: &str) -> Go<&'a str> {
        self.act(Act::Text {
            name: name.to_string(),
        })
        .map(|got| got.text.as_str())
    }

    /// The size of a file below the run's folder.
    pub fn size_of(&mut self, path: &str) -> Go<Option<u64>> {
        self.act(Act::Size {
            path: path.to_string(),
        })
        .map(|got| got.bytes)
    }

    /// The step reads a file an earlier step made.
    pub fn reads(&mut self, path: &str) -> Go<u64> {
        let Some(size) = self.size_of(path)? else {
            return failed(format!("{path} is gone"));
        };
        self.inputs.push(json!({"path": path, "size": size}));
        Ok(size)
    }

    pub fn forget_input(&mut self, path: &str) {
        self.inputs.retain(|i| i["path"] != path);
    }

    /// The source, read through the queue link.
    pub fn source_path(&self) -> String {
        format!("{}/{}", self.ask.dir, self.ask.file)
    }

    pub fn source_size(&mut self) -> Go<u64> {
        if let Some(size) = self.size {
            return Ok(size);
        }
        let file = self.ask.file.clone();
        match self.size_of(&file)? {
            Some(size) => {
                self.size = Some(size);
                Ok(size)
            }
            None => failed("The file is not there, or the link to it leads nowhere"),
        }
    }

    pub fn source(&mut self) -> Go<std::rc::Rc<Media>> {
        if let Some(m) = &self.source {
            return Ok(m.clone());
        }
        self.source_size()?;
        let path = self.source_path();
        let media = std::rc::Rc::new(self.probe(&path)?);
        self.source = Some(media.clone());
        Ok(media)
    }

    /// The streams and the format of a file.
    pub fn probe(&mut self, path: &str) -> Go<Media> {
        let args = words(&[
            "-v",
            "error",
            "-protocol_whitelist",
            "file",
            "-print_format",
            "json",
            "-show_streams",
            "-show_format",
            path,
        ]);
        let got = self.run_for(Tool::Ffprobe, args, Keep::All, Some(600), None)?;
        if got.code != Some(0) {
            return failed(format!(
                "ffprobe cannot read {}: {}",
                file_name(path),
                last_words(&got.said, got)
            ));
        }
        match serde_json::from_str(&got.text) {
            Ok(m) => Ok(m),
            Err(_) => failed(format!("ffprobe gave no answer for {}", file_name(path))),
        }
    }

    pub fn evidence_of(&self, index: usize) -> &'a Value {
        self.ask.evidence.get(&index).unwrap_or(&NOTHING)
    }

    /// The steps before this one of these kinds, in order.
    pub fn earlier(&self, kinds: &[StepKind]) -> Vec<(usize, StepKind, &'a Value)> {
        (0..self.ask.index)
            .filter_map(|i| {
                let entry = self.entry(i);
                let kind = kind_of(entry)?;
                kinds.contains(&kind).then_some((i, kind, entry))
            })
            .collect()
    }

    /// The whole file the last join before this step made, by its path below the run's folder.
    pub fn joined(&self) -> Go<&'a str> {
        let Some((i, ..)) = self.earlier(&[StepKind::Join]).pop() else {
            return failed("No step before this one made a whole file");
        };
        let ev = self.evidence_of(i);
        match ev["measured"]["product"]["file"].as_str() {
            Some(file) if ev["ok"] == true => Ok(file),
            _ => failed(format!("Step {i} (join) has made no output")),
        }
    }

    pub fn measure(&mut self, key: &str, value: impl Into<Value>) {
        self.measured.insert(key.to_string(), value.into());
    }

    fn evidence(&self, ok: bool, skipped: bool, reason: Option<&str>) -> Value {
        json!({
            "index": self.ask.index,
            "kind": self.kind.id(),
            "ok": ok,
            "skipped": skipped,
            "settings": self.settings,
            "measured": self.measured,
            "notes": self.notes,
            "inputs": self.inputs,
            "outputs": self.outputs,
            "reason": reason,
            "toolkit": crate::made_by(),
            "node": self.ask.node.name,
        })
    }

    fn result(&self, ok: bool, not_needed: bool, reason: Option<&str>) -> Value {
        let mut out = json!({
            "ok": ok,
            "not_needed": not_needed,
            "reason": reason,
            "output": self.output,
            "toolkit": crate::made_by(),
            "node": self.ask.node.name,
        });
        if !ok {
            out["step"] = json!(self.ask.index);
        }
        out
    }

    fn log(&self, end: &str) -> Vec<String> {
        let mut out = self.notes.clone();
        out.push(end.to_string());
        out.iter()
            .map(|l| format!("Step {} ({}): {l}", self.ask.index, self.kind.label()))
            .collect()
    }

    /// What the step read and made in `work` is there, with the sizes it had.
    fn unchanged(&mut self, evidence: &'a Value) -> Go<bool> {
        for list in ["inputs", "outputs"] {
            for item in evidence[list].as_array().into_iter().flatten() {
                let Some(path) = item["path"].as_str().filter(|p| below(p)) else {
                    return Ok(false);
                };
                if self.size_of(path)? != item["size"].as_u64() {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    /// The run's result step did its work: every step is done, whatever became of their files.
    fn result_done(&self) -> bool {
        self.ask.run["steps"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
            .any(|(i, e)| {
                let ev = self.evidence_of(i);
                kind_of(e) == Some(StepKind::Result) && ev["ok"] == true && ev["skipped"] != true
            })
    }

    fn walk(&mut self) -> Go<Done> {
        let prior = self.evidence_of(self.ask.index);
        if prior["ok"] == true && (self.result_done() || self.unchanged(prior)?) {
            return Ok(Done {
                ok: true,
                evidence: None,
                result: None,
                log: self.log("done in an earlier pass"),
            });
        }
        if let Some(result) = &self.ask.result {
            if result["not_needed"] == true {
                let why = format!(
                    "not needed: {}",
                    result["reason"].as_str().unwrap_or("a check said so")
                );
                self.note(why);
                return Ok(Done {
                    ok: true,
                    evidence: Some(self.evidence(true, true, None)),
                    result: None,
                    log: self.log("nothing to do"),
                });
            }
            if result["ok"] == false {
                self.act(Act::Forget)?;
            }
        }
        let swept = self.act(Act::Sweep)?.count;
        if swept > 0 {
            self.note(format!(
                "removed {swept} unfinished files of an earlier pass"
            ));
        }
        match self.kind {
            StepKind::Check => check(self)?,
            StepKind::Video => crate::video::video(self)?,
            StepKind::ChooseByProbe => crate::video::choose_by_probe(self)?,
            StepKind::Audio => crate::audio::audio(self)?,
            StepKind::Subtitles => crate::subtitles::subtitles(self)?,
            StepKind::Container => crate::join::container(self)?,
            StepKind::Join => crate::join::join(self)?,
            StepKind::Verify => crate::verify::verify(self)?,
            StepKind::Result => crate::verify::result(self)?,
            StepKind::QualitySearch => return failed("The step runner makes no quality search"),
            StepKind::Place => {
                return failed("The step runner places no file: Singularr does that");
            }
        }
        let result = match (&self.not_needed, &self.output) {
            (Some(why), _) => Some(self.result(true, true, Some(why))),
            (None, Some(_)) => Some(self.result(true, false, None)),
            (None, None) => None,
        };
        Ok(Done {
            ok: true,
            evidence: Some(self.evidence(true, false, None)),
            result,
            log: self.log("done"),
        })
    }
}

/// The plan's verdict: pass, skip (the run is not needed) or stop (the run fails).
fn check(step: &mut Step<'_>) -> Go<()> {
    let verdict = &step.entry(step.index())["verdict"];
    let value = &verdict["value"];
    let Some(outcome) = verdict["outcome"]
        .as_str()
        .filter(|o| ["pass", "skip", "stop"].contains(o))
    else {
        return failed("The plan wrote no verdict for this check");
    };
    if let Some(then) = step.settings["then"].as_str()
        && outcome != "pass"
        && outcome != then
    {
        return failed(format!(
            "The plan's verdict is {outcome}, and the check says {then}"
        ));
    }
    let reason = step.settings["reason"]
        .as_str()
        .filter(|r| !r.is_empty())
        .unwrap_or("A check of the flow")
        .to_string();
    step.measure("verdict", outcome);
    step.measure("value", value.clone());
    let shown = value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_string);
    match outcome {
        "stop" => failed(reason),
        "skip" => {
            step.note(format!("not needed: {reason} ({shown})"));
            step.not_needed = Some(reason);
            Ok(())
        }
        _ => {
            step.note(format!("passed ({shown})"));
            Ok(())
        }
    }
}

/// The next thing to do for a step, or its end.
pub fn advance(ask: &Ask) -> Reply {
    let kind = match frame(ask) {
        Ok(kind) => kind,
        Err(why) => return Reply::Refused(why),
    };
    let entry = &ask.run["steps"][ask.index];
    let mut step = Step {
        ask,
        settings: &entry["settings"],
        measured: Map::new(),
        kind,
        at: 0,
        parts: 0,
        notes: Vec::new(),
        inputs: Vec::new(),
        outputs: Vec::new(),
        not_needed: None,
        output: None,
        source: None,
        size: None,
    };
    match step.walk() {
        Ok(done) => Reply::Done(Box::new(done)),
        Err(Stop::Need(act)) => Reply::Do(act),
        Err(Stop::Refused(why)) => Reply::Refused(why),
        Err(Stop::Failed(why)) => {
            step.output = None;
            let reason = format!("Step {} ({}): {why}", ask.index, kind.label());
            Reply::Done(Box::new(Done {
                ok: false,
                evidence: Some(step.evidence(false, false, Some(&why))),
                result: Some(step.result(false, false, Some(&reason))),
                log: step.log(&format!("failed: {why}")),
            }))
        }
    }
}

/// Hold the run file to its frame before anything runs: its schema, the file it names, its steps.
fn frame(ask: &Ask) -> Result<StepKind, String> {
    let schema = &ask.run["schema"];
    if schema.as_u64() != Some(SCHEMA) {
        return Err(format!(
            "The run file is of schema {schema}, and this step runner reads {SCHEMA}."
        ));
    }
    if !bare(&ask.file) || ask.run["file"].as_str() != Some(ask.file.as_str()) {
        return Err("The run file names another file than the one in the queue.".to_string());
    }
    if ask.dir.is_empty() || ask.dir.contains('\0') {
        return Err("The run has no folder.".to_string());
    }
    let steps = ask.run["steps"].as_array().map_or(0, Vec::len);
    let Some(entry) = ask.run["steps"].get(ask.index) else {
        return Err(format!(
            "The run has {steps} steps, and none of number {}.",
            ask.index
        ));
    };
    kind_of(entry).ok_or_else(|| format!("Step {} is of a kind nobody knows.", ask.index))
}

fn kind_of(entry: &Value) -> Option<StepKind> {
    serde_json::from_value(entry["kind"].clone()).ok()
}

/// A bare file name.
pub(crate) fn bare(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\', '\0'])
}

/// A path below the run's folder, with nothing that leads out of it.
fn below(path: &str) -> bool {
    path.split('/').all(bare)
}

pub(crate) fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

pub(crate) fn words(list: &[&str]) -> Vec<String> {
    list.iter().map(|w| w.to_string()).collect()
}

/// The arguments of an ffmpeg that reads the source and writes files of `work`: the source is a file
/// and nothing else, and how far it is goes to standard output.
pub(crate) fn from(path: &str, how: &[&str]) -> Vec<String> {
    let mut args = words(&[
        "-nostdin",
        "-y",
        "-hide_banner",
        "-v",
        "error",
        "-progress",
        "pipe:1",
        "-stats_period",
        "5",
        "-protocol_whitelist",
        "file",
    ]);
    args.extend(words(how));
    args.extend(words(&["-i", path]));
    args
}

/// The running time a program goes through, for its progress.
pub(crate) fn span(media: &Media) -> Option<u64> {
    Some((media.seconds() * 1000.0) as u64).filter(|n| *n > 0)
}

/// The last lines a program said, or how it ended.
pub(crate) fn last_words(said: &str, got: &Got) -> String {
    let lines: Vec<&str> = said.trim().lines().collect();
    let tail = lines[lines.len().saturating_sub(6)..].join("\n");
    if !tail.is_empty() {
        return tail;
    }
    match got.code {
        _ if got.late => "it took too long".to_string(),
        Some(code) => format!("it ended with {code}"),
        None => "it was stopped".to_string(),
    }
}
