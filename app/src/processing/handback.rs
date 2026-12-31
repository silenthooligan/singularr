//! The processing controller's hand-back (`.agent/topics/processing-controller.md`, section 8: Plan, Hand
//! back, Close, Retry; section 13; part P5): what a run does with its output once Tdarr finished
//! it.
//!
//! - **The name and the group** are the plan's ([`name_output`]): the flow's template made for the
//!   file (`singularr_core::flow::name`), each entry of its group list tried in order as the
//!   title's manager parses and scores the name, `source` being the source's own group. A name
//!   scored at least as high as the source keeps its group, the last entry is the last resort.
//!   The manager's parse of each name is read once. At the hand back the parts of the name that
//!   describe the streams are taken from result.json's streams of the output; when that changes
//!   the name, the group is chosen again with the manager's parse ([`naming_now`]).
//! - **Placement** verifies the approved source, the output media and the verify steps. The
//!   scoped worker retains the original and publishes the verified output. A separate durable
//!   act requests a scan of the movie or series. Legacy submitted imports are reconciled.
//! - **Confirmation** checks the worker receipt and the manager's file. For Sonarr, every
//!   planned episode must point to that file. An external folder export records the placement.
//! - **After** can update a Radarr movie's quality profile. Its directory stays with the
//!   verified placement. A configured alternative root is shown in the run for a separate move.
//! - **Close**: imported or placed, the closing event with the sizes, the times, the Tdarr jobs,
//!   the name the output went under and the name the manager gave the file; the run folder and
//!   Tdarr's record go with the close of part P4. A cancel asked before the import went through
//!   closes the run canceled once its act settled; an import not sent yet is canceled, and
//!   nothing more goes out. Once the import went through (the file is the title's), a cancel
//!   stops nothing: the profile change after it still goes, and the run closes imported with the
//!   cancel noted ([`CANCEL_NOTE`]).
//! - **Retry** of a failed hand-back hands the run back again without a new encode: the identity
//!   check (with the output as recorded at its import when a move took it from the run folder)
//!   and the import, or the profile change alone once the import was confirmed.

use super::controller_acts::lies_in;
use super::model::{CANCELLED as RUN_CANCELLED, HANDING_BACK, IMPORTED, PLACED, Run, file_name};
use super::runs::{self, CHANGED, CLOSED, RunsDeps, run_event};
use super::store;
use crate::core::journal::JournalTx;
use crate::core::media::Probe;
use crate::core::outbound::OutboundError;
use crate::core::outbox::{
    self, ACCESS, Act, CANCELLED, CONFIRMED, ConfirmBy, Confirmation, Deliver, Delivered,
    EnqueueError, Enqueued, FAILED, Held, Hold, NewAct, Outbox, Plan as ActPlan, REFUSED, Resend,
    UNAVAILABLE,
};
use crate::core::units;
use crate::engines::arr::{EDIT, IMPORT_FILE};
use crate::engines::service::EngineSet;
use crate::engines::{
    EngineError, ImportMode, LibraryEngine, ManagerAct, ManagerActed, ManagerEpisode,
};
use crate::processing::sends::{NO_CLEAR_ANSWER, NO_SYNC, SYNC_IS_OFF};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use singularr_core::flow::name::{
    self, Candidate, Decision, NameInputs, Naming, Parsed, SourceScore,
};
use singularr_core::flow::run::{self as flow_run, Facts, Plan};
use singularr_core::flow::{Flow, Group, Kind, To, verify};
use sqlx::{PgConnection, PgPool};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

mod library;
mod recording;
pub(crate) use library::{FOLDER as LIBRARY_FOLDER, NEED as LIBRARY_NEED, not_allowed};
pub(crate) use library::{Follow, folder_at, give_back, named_profile};
pub(crate) use library::{LIBRARY, LibraryFile, is_processed, library_refused};
pub(crate) use recording::{is_recording, recording_action, recording_allowed};

/// The kind of integration these acts are for: the managers'.
pub const KIND: &str = "manager";
/// The actions this delivery sends.
pub const ACTIONS: [&str; 2] = [IMPORT_FILE, EDIT];

/// The classes of a hand-back that did not go through: the identity check refused it, the import
/// or the profile change failed, a place was not seen, the output's verification failed (at the
/// flow's verify step).
pub const IDENTITY: &str = "identity";
pub const IMPORT: &str = "import";
pub const AFTER: &str = "after";
pub const CONFIRM: &str = "confirm";
pub const VERIFY: &str = "verify";
/// The classes a retry hands back again. A verification is made again on the same output: no new
/// encode.
pub const RETRIED: [&str; 4] = [IMPORT, AFTER, CONFIRM, VERIFY];

/// The note of a run whose cancel came once its import went through: it closes imported.
pub const CANCEL_NOTE: &str = "Cancel asked after the import was sent";

/// The identity check's verdicts. It passes on the first three; `unreadable` fails the hand-back
/// for a retry; the rest refuse the run.
pub const MATCH: &str = "match";
pub const MATCH_CONTENT: &str = "match_content";
pub const ALREADY: &str = "imported";
pub const UNREADABLE: &str = "unreadable";
pub const SIZE_CHANGED: &str = "size_changed";
pub const ANOTHER_FILE: &str = "another_file";
pub const NO_FILE: &str = "no_file";
pub const UNVERIFIED: &str = "unverified";

/// An import: read after 10 s, then a minute on, twice as long each time: six reads in 31 min. A
/// manager busy with another import keeps it open; then each pass reads it again. Never sent
/// again: a file imported twice is two files.
const IMPORT_PLAN: ActPlan = ActPlan {
    confirm: ConfirmBy::Read {
        first: Duration::from_secs(10),
        every: Duration::from_secs(60),
        window: Duration::from_secs(3600),
    },
    resend: Resend::Never,
    hold: Hold::UntilSettled,
};
/// A movie's change: read after 5 s, then 10 s on, twice as long each time. Setting a profile
/// twice changes nothing: sent again when a read does not find it.
const EDIT_PLAN: ActPlan = ActPlan {
    confirm: ConfirmBy::Read {
        first: Duration::from_secs(5),
        every: Duration::from_secs(10),
        window: Duration::from_secs(600),
    },
    resend: Resend::WhenAbsent,
    hold: Hold::UntilSettled,
};

// The plan's name and group ---------------------------------------------------------------------

/// What the plan's name is made from, beside the plan: the source as the catalog and the probe
/// know it, and the title's manager.
pub struct SourceOf<'a> {
    pub kind: Kind,
    /// The manager's ids of the movie or the series, and of the source file.
    pub title_id: Option<i64>,
    pub file_id: Option<i64>,
    /// The library file's name.
    pub file: &'a str,
    pub title: &'a str,
    pub year: Option<i32>,
    pub season: Option<i32>,
    pub episodes: &'a [i32],
    /// The catalog's record of the source: the manager's quality, formats, group and score as the
    /// last sync read them. A read of the manager now takes their place.
    pub quality: Option<&'a str>,
    pub formats: &'a [String],
    pub group: Option<&'a str>,
    pub score: Option<i64>,
    pub names: Vec<&'a str>,
    pub editions: &'a [String],
    /// The manager's words for the source's dynamic range.
    pub dynamic_range: Option<&'a str>,
    pub facts: &'a Facts,
    pub probe: Option<&'a Probe>,
    /// The title's original language, ISO 639-2: the audio track the output leads with.
    pub language: Option<&'a str>,
    /// The groups the installation's flows write: a source of one of them has no group of its own.
    pub own: &'a [String],
}

/// The groups the flows write: every fixed group of their group lists.
pub fn own_groups<'f>(flows: impl IntoIterator<Item = &'f Flow>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for f in flows {
        for g in &f.output.group {
            let word = match g {
                Group::Fixed(g) | Group::When { group: g, .. } => g,
                Group::Source => continue,
            };
            if !out.iter().any(|o| o.eq_ignore_ascii_case(word)) {
                out.push(word.clone());
            }
        }
    }
    out
}

fn names_of(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|f| f.get("name").and_then(Value::as_str).or(f.as_str()))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// What a manager's parse says of a name, for the run's title.
pub fn parsed_of(rec: &Value, kind: Kind, title_id: Option<i64>) -> Parsed {
    let (owner, info) = match kind {
        Kind::Movie => ("movie", "parsedMovieInfo"),
        Kind::Episode => ("series", "parsedEpisodeInfo"),
    };
    let matched = title_id.is_some() && rec[owner]["id"].as_i64() == title_id;
    Parsed {
        matched,
        score: rec["customFormatScore"].as_i64().filter(|_| matched),
        formats: names_of(&rec["customFormats"]),
        quality: rec[info].get("quality").filter(|q| q.is_object()).cloned(),
        languages: rec.get("languages").filter(|l| l.is_array()).cloned(),
    }
}

fn known_quality(value: &Value) -> bool {
    value
        .pointer("/quality/id")
        .and_then(Value::as_i64)
        .is_some_and(|id| id > 0)
        && value
            .pointer("/quality/name")
            .and_then(Value::as_str)
            .is_none_or(|name| !name.eq_ignore_ascii_case("unknown"))
}

/// A manager's quality id: `{quality: {id}}`, `None` for none or Unknown.
fn quality_id(value: &Value) -> Option<i64> {
    known_quality(value)
        .then(|| value.pointer("/quality/id").and_then(Value::as_i64))
        .flatten()
}

/// A manager's quality name: `Bluray-1080p`.
fn quality_name(value: &Value) -> Option<&str> {
    value.pointer("/quality/name").and_then(Value::as_str)
}

/// Why a run waits at its hand-back on an installation without the library placement worker.
pub const NEEDS_WRITER: &str = "Needs the library placement worker";

/// Why an earlier manual import failed once its output left the path it names.
pub const WITHDRAWN: &str = "Import withdrawn before it ran";
/// Why its run is refused then.
pub const WITHDRAWN_NEW_PLAN: &str = "Import withdrawn before it ran. Review a new plan.";
/// Why an earlier manual import not sent yet is never sent.
pub const EARLIER_NOT_SENT: &str = "Review a new plan with the library placement worker";
/// The name an earlier manual import's output keeps in its run folder once withdrawn.
const WITHDRAWN_SUFFIX: &str = ".withdrawn";

/// Languages a manager says it does not know.
fn unknown_languages(v: Option<&Value>) -> bool {
    v.and_then(Value::as_array).is_none_or(|a| {
        a.is_empty()
            || a.iter().all(|l| {
                l.get("id").and_then(Value::as_i64) == Some(0)
                    || l.get("name").and_then(Value::as_str) == Some("Unknown")
            })
    })
}

/// The main video and the audio track the output leads with, as the probe found them: the codec,
/// the bit depth; the codec and the channels.
fn streams_of(
    probe: Option<&Probe>,
    language: Option<&str>,
) -> (Option<String>, Option<u8>, Option<String>, Option<u32>) {
    let Some(p) = probe else {
        return (None, None, None, None);
    };
    let video = p.primary_video();
    let depth = video.and_then(|v| v.pix_fmt.as_deref()).map(|f| {
        if f.contains("12le") || f.contains("12be") {
            12
        } else if f.contains("10le") || f.contains("10be") {
            10
        } else {
            8
        }
    });
    let audio: Vec<_> = p
        .streams
        .iter()
        .filter(|s| s.codec_type.as_deref() == Some("audio"))
        .collect();
    let lead = language
        .and_then(|l| {
            audio
                .iter()
                .find(|s| s.tags.get("language").map(String::as_str) == Some(l))
        })
        .or_else(|| {
            audio
                .iter()
                .find(|s| s.disposition.get("default").copied() == Some(1))
        })
        .or(audio.first())
        .copied();
    (
        video.and_then(|v| v.codec_name.clone()),
        depth,
        lead.and_then(|a| a.codec_name.clone()),
        lead.and_then(|a| a.channels),
    )
}

/// The manager's choice over a naming's names: each parsed once, in order, until `decide` is
/// done, with the manager's read of the chosen name (`None` without a manager). `Err`: the
/// manager's parse did not answer.
async fn choose(
    manager: Option<&Arc<dyn LibraryEngine>>,
    candidates: &[Candidate],
    source: &SourceScore,
    facts: &name::NameFacts,
    kind: Kind,
    title_id: Option<i64>,
) -> Result<(Naming, Option<Parsed>), String> {
    // Without a manager nothing is scored and the first entry stands.
    let mut parsed: BTreeMap<String, Parsed> = BTreeMap::new();
    if manager.is_none() {
        for c in candidates {
            parsed.insert(c.name.clone(), Parsed::default());
        }
    }
    loop {
        match name::decide(candidates, source, &parsed, facts) {
            Decision::Done(n) => {
                let read = manager.and_then(|_| parsed.get(&n.name).cloned());
                return Ok((*n, read));
            }
            Decision::Parse(asked) => {
                let Some(m) = manager else {
                    parsed.insert(asked, Parsed::default());
                    continue;
                };
                let rec = m
                    .parse_record(&asked)
                    .await
                    .map_err(|e| e.to_string())?
                    .unwrap_or(Value::Null);
                parsed.insert(asked, parsed_of(&rec, kind, title_id));
            }
        }
    }
}

/// Why the plan has no name for an output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NameError {
    /// The manager's parse did not answer.
    Unreachable(String),
    /// No name keeps the selected movie edition.
    Edition,
    /// The manager reads no quality from the planned name, or one other than planned: what it
    /// reads and what is planned, by the manager's quality names. A rescan records what a name
    /// gives, so such a name is never placed.
    Quality {
        read: Option<String>,
        planned: Option<String>,
    },
}

impl NameError {
    /// The words a plan's refusal shows, with the manager's name.
    pub fn words(&self, manager: &str) -> String {
        match self {
            NameError::Unreachable(_) => format!("Couldn't reach {manager}"),
            NameError::Edition => "No output filename preserved the selected movie edition".into(),
            NameError::Quality { read, planned } => format!(
                "{manager} reads {} in the output name. Planned: {}. Add {{quality}} to the flow's name.",
                read.as_deref().unwrap_or("no quality"),
                planned.as_deref().unwrap_or("the source's quality"),
            ),
        }
    }
}

impl std::fmt::Display for NameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NameError::Unreachable(e) => f.write_str(e),
            other => f.write_str(&other.words("The manager")),
        }
    }
}

/// The quality a name must give the manager: its read of the name when it reads the name as this
/// title and gives a known quality, else the source's as the manager holds it. `None` when the
/// name gives neither: such a name is not placed. The hand-back and the plan hold a name to it.
fn planned_quality(read: &Parsed, source: Option<&Value>) -> Option<Value> {
    let named = read.quality.clone().filter(known_quality);
    match named {
        Some(q) if read.matched => Some(q),
        _ => source
            .filter(|q| {
                known_quality(q)
                    || (q.pointer("/quality/id").is_none()
                        && quality_name(q).is_some_and(|n| !n.eq_ignore_ascii_case("unknown")))
            })
            .cloned(),
    }
}

/// A name gives the manager the planned quality: the same quality by the manager's id, or by its
/// name where a record names no id.
fn gives_quality(read: &Parsed, planned: &Value) -> bool {
    let Some(named) = read.quality.as_ref().filter(|q| known_quality(q)) else {
        return false;
    };
    match (quality_id(named), quality_id(planned)) {
        (Some(a), Some(b)) => a == b,
        _ => quality_name(named)
            .zip(quality_name(planned))
            .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b)),
    }
}

/// The plan's name and group for a run's output. `None` for an output the flow does not name and
/// no manager takes: the toolkit names it by the source. An output to a manager needs the
/// manager's parse of each name tried; without an answer there is no name
/// ([`NameError::Unreachable`]). A name that keeps no selected movie edition, or gives the
/// manager no quality or another than planned, is refused here, before anything is encoded.
pub async fn name_output(
    manager: Option<&Arc<dyn LibraryEngine>>,
    flow: &Flow,
    plan: &Plan,
    s: &SourceOf<'_>,
) -> Result<Option<Naming>, NameError> {
    let to_manager = plan.output.to == To::Manager;
    let template = match flow
        .output
        .name
        .as_ref()
        .and_then(|n| n.for_kind(Some(s.kind)))
    {
        Some(t) => t.to_string(),
        // An output a manager imports carries a name of its own: the source's, with nothing added.
        None if to_manager || (s.kind == Kind::Movie && !s.editions.is_empty()) => {
            "{name}".to_string()
        }
        None => return Ok(None),
    };
    let mut quality = s.quality.map(str::to_string);
    let mut formats = s.formats.to_vec();
    let mut source = SourceScore {
        group: s.group.map(str::to_string),
        score: s.score,
        formats: formats.clone(),
    };
    let mut source_languages: Option<Value> = None;
    let mut source_quality: Option<Value> = None;
    let manager = manager.filter(|_| to_manager);
    // The source as the manager holds it now; the catalog's record when it does not say.
    if let (Some(m), Some(title)) = (manager, s.title_id) {
        let records = match m.file_records(title).await {
            Ok(r) => r.unwrap_or_default(),
            Err(e) => {
                tracing::warn!(title, error = %e, "a source's file record was not read: the catalog's stands");
                Vec::new()
            }
        };
        let rec = records.iter().find(|r| {
            r["id"].as_i64() == s.file_id
                || r["path"]
                    .as_str()
                    .or(r["relativePath"].as_str())
                    .is_some_and(|p| file_name(p) == s.file)
        });
        if let Some(r) = rec {
            formats = names_of(&r["customFormats"]);
            source = SourceScore {
                group: r["releaseGroup"].as_str().map(str::to_string),
                score: r["customFormatScore"].as_i64(),
                formats: formats.clone(),
            };
            if let Some(q) = r["quality"]["quality"]["name"].as_str() {
                quality = Some(q.to_string());
            }
            source_quality = r.get("quality").filter(|q| q.is_object()).cloned();
            source_languages = r.get("languages").filter(|l| l.is_array()).cloned();
        }
    }
    let (video_codec, bit_depth, audio_codec, audio_channels) = streams_of(s.probe, s.language);
    let inputs = NameInputs {
        file: s.file,
        title: s.title,
        year: s.year,
        kind: Some(s.kind),
        quality: quality.as_deref(),
        formats: &formats,
        names: &s.names,
        editions: s.editions,
        season: s.season,
        episodes: s.episodes,
        episode_title: None,
        width: s.facts.width,
        height: s.facts.height,
        video_codec: video_codec.as_deref(),
        bit_depth,
        dynamic_range: s.dynamic_range,
        audio_codec: audio_codec.as_deref(),
        audio_channels,
        bitrate_kbps: s.facts.bitrate_kbps,
    };
    let facts = name::facts(&inputs, plan);
    let candidates: Vec<Candidate> = name::candidates(
        &template,
        &facts,
        &flow.output.group,
        &s.facts.file_facts(),
        source.group.as_deref(),
        s.own,
    );
    let (mut naming, read) = choose(manager, &candidates, &source, &facts, s.kind, s.title_id)
        .await
        .map_err(NameError::Unreachable)?;
    if !facts.accepts_filename(&naming.name) {
        return Err(NameError::Edition);
    }
    // The catalog's quality name stands for the source when the manager's record did not answer.
    let source_quality =
        source_quality.or_else(|| quality.as_ref().map(|q| json!({"quality": {"name": q}})));
    if let Some(read) = &read {
        let planned = planned_quality(read, source_quality.as_ref());
        if !planned.as_ref().is_some_and(|p| gives_quality(read, p)) {
            return Err(NameError::Quality {
                read: read
                    .quality
                    .as_ref()
                    .filter(|q| known_quality(q))
                    .and_then(quality_name)
                    .map(str::to_string),
                planned: planned.as_ref().and_then(quality_name).map(str::to_string),
            });
        }
    }
    naming.template = template;
    // The languages the import names: the manager's of the name, else the source's as it holds
    // them.
    if unknown_languages(naming.languages.as_ref()) && source_languages.is_some() {
        naming.languages = source_languages;
    }
    Ok(Some(naming))
}

/// The name and the group the import goes under, made again from the output's streams
/// (result.json's `output.streams`) when they describe it otherwise than the plan predicted: the
/// group chosen again over the manager's parse of each name. `None`: the plan's stands. `Err`: the
/// manager's parse did not answer.
pub async fn naming_now(
    engine: &Arc<dyn LibraryEngine>,
    planned: &Naming,
    result: &Value,
    kind: Kind,
    title_id: i64,
) -> Result<Option<Naming>, String> {
    let Some(streams) = result["output"]["streams"].as_array() else {
        return Ok(None);
    };
    let facts = name::from_streams(&planned.facts, streams);
    let candidates = name::remake(planned, &facts);
    // The plan's group with the output's streams: the same name, nothing to choose again.
    let same = candidates
        .iter()
        .find(|c| c.group == planned.group)
        .is_some_and(|c| c.name == planned.name);
    if candidates.is_empty() || same {
        return Ok(None);
    }
    let (mut naming, _) = choose(
        Some(engine),
        &candidates,
        &planned.source,
        &facts,
        kind,
        Some(title_id),
    )
    .await?;
    naming.template = planned.template.clone();
    if unknown_languages(naming.languages.as_ref()) {
        naming.languages = planned.languages.clone();
    }
    if naming.quality.is_none() {
        naming.quality = planned.quality.clone();
    }
    Ok(Some(naming).filter(|n| !n.name.is_empty()))
}

// The hand-back's record ---------------------------------------------------------------------

/// What the identity check found.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Identity {
    /// One of the verdicts above: [`MATCH`], [`MATCH_CONTENT`] (the path changed, the fingerprint
    /// is the source's), [`ALREADY`] (the output is the title's file already); [`UNREADABLE`];
    /// refused: [`SIZE_CHANGED`], [`ANOTHER_FILE`], [`NO_FILE`], [`UNVERIFIED`].
    pub verdict: String,
    pub detail: String,
    /// The title's file now, as the manager holds it: `{id, path, name, size}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<Value>,
    pub at: Option<DateTime<Utc>>,
}

impl Identity {
    pub fn passes(&self) -> bool {
        matches!(
            self.verdict.as_str(),
            MATCH | MATCH_CONTENT | ALREADY | "recover_missing"
        )
    }

    /// The title's file is not the run's source: the run is refused.
    pub fn refuses(&self) -> bool {
        !self.passes() && self.verdict != UNREADABLE
    }
}

/// A run's hand-back so far: `processing_runs.handback`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Handback {
    /// When the run began handing back.
    #[serde(default)]
    pub since: Option<DateTime<Utc>>,
    #[serde(default)]
    pub identity: Option<Identity>,
    /// The output as it was imported from: `{path, name, size, fingerprint, renamed_from}`.
    #[serde(default)]
    pub output: Option<Value>,
    /// The name and the group made again from the output's streams, when they changed the plan's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub naming: Option<Naming>,
    /// The import: `{act, mode, file}`; `file` once a read found it on the title
    /// (`{id, path, name, size}`).
    #[serde(default)]
    pub import: Option<Value>,
    /// Earlier attempts retained so recovery can verify a terminal command against this output.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub previous_imports: Vec<i64>,
    /// Placement receipt that authorized a subsequent manager rescan.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub writer_act: Option<i64>,
    /// The profile change after the import: `{act, profile, root, done}`.
    #[serde(default)]
    pub after: Option<Value>,
    /// The place confirmed: `{path, name, size, by}`.
    #[serde(default)]
    pub placed: Option<Value>,
    /// Where a refused run keeps its output: `{folder, output}`, its run folder, kept as a failed
    /// run's is.
    #[serde(default)]
    pub kept: Option<Value>,
    /// The original the placement worker keeps for this run's placement: `{bytes}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retained: Option<Value>,
    /// Its release once the owner's retention passed: `{at, bytes}`, or `{at, held}` with why the
    /// files stay for a person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub released: Option<Value>,
    /// The last time a release could not be asked or answered: the next ones go first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_tried: Option<DateTime<Utc>>,
    /// The imports of this run an earlier hand-back sent, checked once after the upgrade so that
    /// none of them can land: `{at, acts: {<act>: ended | withdrawn | imported | cancelled |
    /// not_earlier | no_path}}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub earlier: Option<Value>,
    /// The last pass that could not finish that check: the next runs go first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub earlier_tried: Option<DateTime<Utc>>,
    /// The output's verification, kept with the file it read: `{file: {dev, ino, size, modified},
    /// content: {bytes, sha256}, at}`. A run that waits verifies again only once the file changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified: Option<Value>,
}

impl Handback {
    fn of(v: Option<&Value>) -> Handback {
        v.and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default()
    }

    fn value(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }

    fn written(&self) -> bool {
        self.writer_act.is_some() || self.imported().is_some()
    }

    fn imported(&self) -> Option<&Value> {
        self.import
            .as_ref()
            .and_then(|i| i.get("file"))
            .filter(|f| !f.is_null())
    }
}

/// The run's import went through: a file of the title is the output (the import's confirmation,
/// or the identity check finding it so). From then on a cancel stops nothing of its hand-back.
pub async fn went_through(pool: &PgPool, id: &str) -> Result<bool, sqlx::Error> {
    Ok(store::papers(pool, id)
        .await?
        .is_some_and(|p| Handback::of(p.handback.as_ref()).written()))
}

/// The same in a transaction, the run's row locked first: an act that settles meanwhile has
/// settled before this reads.
pub async fn went_through_in(conn: &mut PgConnection, id: &str) -> Result<bool, sqlx::Error> {
    store::run_for_update(&mut *conn, id).await?;
    Ok(store::papers_in(conn, id)
        .await?
        .is_some_and(|p| Handback::of(p.handback.as_ref()).written()))
}

/// The manager's ids the plan's frame names: `{integration, type, movie, file}` or
/// `{integration, type, series, episode, file, season, episodes, episode_ids}`.
struct Ids {
    manager: String,
    name: String,
    kind: Kind,
    title: i64,
    file: Option<i64>,
    season: Option<i32>,
    episodes: Vec<i32>,
    /// The episodes as Sonarr maps the source file to them, by its ids (read at the plan). Empty
    /// in a run planned before it: the episodes go by their numbers.
    episode_ids: Vec<i64>,
}

impl Ids {
    fn of(frame: &Value) -> Option<Ids> {
        let m = frame.get("manager")?;
        let manager = m["integration"].as_str()?.to_string();
        let (kind, title) = match m["type"].as_str()? {
            "radarr" => (Kind::Movie, m["movie"].as_i64()?),
            "sonarr" => (Kind::Episode, m["series"].as_i64()?),
            _ => return None,
        };
        let label = match kind {
            Kind::Movie => "Radarr",
            Kind::Episode => "Sonarr",
        };
        let ints = |key: &str| -> Vec<i64> {
            m[key]
                .as_array()
                .map(|a| a.iter().filter_map(Value::as_i64).collect())
                .unwrap_or_default()
        };
        Some(Ids {
            name: m["name"].as_str().unwrap_or(label).to_string(),
            manager,
            kind,
            title,
            file: m["file"].as_i64(),
            season: m["season"].as_i64().and_then(|s| i32::try_from(s).ok()),
            episodes: ints("episodes")
                .into_iter()
                .filter_map(|e| i32::try_from(e).ok())
                .collect(),
            episode_ids: ints("episode_ids"),
        })
    }

    /// One of the run's episodes.
    fn holds(&self, e: &ManagerEpisode) -> bool {
        if self.episode_ids.is_empty() {
            self.season.is_none_or(|s| s == e.season) && self.episodes.contains(&e.number)
        } else {
            self.episode_ids.contains(&e.id)
        }
    }
}

/// A file record of the manager: `{id, path, name, size}`.
fn file_view(r: &Value) -> Value {
    json!({
        "id": r["id"],
        "path": r["path"].as_str().or(r["relativePath"].as_str()),
        "name": r["relativePath"].as_str().or(r["path"].as_str()).map(file_name),
        "size": r["size"],
    })
}

/// The output as the identity check and the confirmation know it: its size and the sampled
/// fingerprint the run records (`runs::fingerprint`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputPrint {
    pub size: i64,
    pub fingerprint: String,
}

impl OutputPrint {
    /// As an import's request or the hand-back's `output` records it.
    fn of(v: &Value) -> Option<OutputPrint> {
        Some(OutputPrint {
            size: v["size"].as_i64()?,
            fingerprint: v["fingerprint"].as_str()?.to_string(),
        })
    }
}

/// A file on disk now: its size and its fingerprint at that size.
fn read_file(path: &str) -> std::io::Result<(u64, String)> {
    let len = std::fs::metadata(path)?.len();
    Ok((len, runs::fingerprint(Path::new(path), len)?))
}

async fn on_disk(path: &str) -> std::io::Result<(u64, String)> {
    let p = path.to_string();
    tokio::task::spawn_blocking(move || read_file(&p))
        .await
        .map_err(std::io::Error::other)?
}

/// A record of the output's own: the output's size, and at its path a file with the output's
/// fingerprint, read from disk now (a manager renames the file and keeps no original name).
async fn is_output(r: &Value, out: &OutputPrint) -> std::io::Result<bool> {
    if r["size"].as_i64() != Some(out.size) {
        return Ok(false);
    }
    let Some(path) = r["path"].as_str() else {
        return Ok(false);
    };
    let (len, fp) = on_disk(path).await?;
    Ok(i64::try_from(len).ok() == Some(out.size) && fp == out.fingerprint)
}

/// Confirm every selected file. An incomplete episode mapping cannot certify a multi-episode import.
async fn confirmed_output<'a>(
    records: &'a [Value],
    print: &OutputPrint,
) -> std::io::Result<Option<&'a Value>> {
    for record in records {
        if !is_output(record, print).await? {
            return Ok(None);
        }
    }
    Ok(records.first())
}

pub(crate) fn consecutive_episodes(sorted: &[i32]) -> bool {
    sorted
        .windows(2)
        .all(|pair| pair[0].checked_add(1) == Some(pair[1]))
}

/// The title's files now. For Sonarr, None means the file's episode membership changed.
async fn current_files(
    engine: &Arc<dyn LibraryEngine>,
    ids: &Ids,
) -> Result<Option<Vec<Value>>, String> {
    let records = engine
        .file_records(ids.title)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "The manager could not report this title's files".to_string())?;
    if ids.kind == Kind::Movie {
        return Ok(Some(records));
    }
    let episodes = engine
        .episodes(ids.title, None)
        .await
        .map_err(|e| e.to_string())?;
    let selected: Vec<_> = episodes
        .iter()
        .filter(|episode| ids.holds(episode))
        .collect();
    let expected = if ids.episode_ids.is_empty() {
        if ids.season.is_none()
            || ids
                .episodes
                .iter()
                .any(|number| selected.iter().filter(|e| e.number == *number).count() != 1)
        {
            return Ok(None);
        }
        ids.episodes.len()
    } else {
        ids.episode_ids.len()
    };
    let distinct: std::collections::BTreeSet<_> = selected.iter().map(|e| e.id).collect();
    if expected == 0 || selected.len() != expected || distinct.len() != expected {
        return Err("The manager has not mapped every selected episode".into());
    }
    let mut numbers: Vec<_> = selected.iter().map(|episode| episode.number).collect();
    numbers.sort_unstable();
    let mut approved_numbers = ids.episodes.clone();
    approved_numbers.sort_unstable();
    if ids.season.is_none()
        || selected
            .iter()
            .any(|episode| Some(episode.season) != ids.season)
        || numbers != approved_numbers
        || !consecutive_episodes(&numbers)
    {
        return Ok(None);
    }
    let file = selected[0].file_id;
    if selected.iter().any(|e| e.file_id != file) {
        return Ok(None);
    }
    let Some(file) = file else {
        // An old file that Sonarr still holds or has reassigned is not an empty slot.
        if let Some(original) = ids.file
            && (episodes.iter().any(|e| e.file_id == Some(original))
                || records.iter().any(|r| r["id"].as_i64() == Some(original)))
        {
            return Ok(None);
        }
        return Ok(Some(Vec::new()));
    };
    if episodes
        .iter()
        .any(|e| e.file_id == Some(file) && !ids.holds(e))
    {
        return Ok(None);
    }
    let mut matches = records
        .into_iter()
        .filter(|r| r["id"].as_i64() == Some(file));
    let Some(record) = matches.next() else {
        return Err("The manager's episode and file records are not in agreement".into());
    };
    if matches.next().is_some() {
        return Ok(None);
    }
    Ok(Some(vec![record]))
}

/// The identity check: the title's file now against the run's source (`run.json`'s `source`),
/// by the file on disk: at the source's path its size and fingerprint, at another path the
/// source's fingerprint. Files that are the output (its size and fingerprint) are the output,
/// imported already. `Err`: the manager did not answer.
pub async fn identity(
    engine: &Arc<dyn LibraryEngine>,
    ids_frame: &Value,
    source: &Value,
    output: Option<&OutputPrint>,
) -> Result<Identity, String> {
    let ids = Ids::of(ids_frame).ok_or("the run names no title of a manager")?;
    let now = Some(Utc::now());
    let verdict = |v: &str, detail: String, file: Option<&Value>| Identity {
        verdict: v.to_string(),
        detail,
        file: file.map(file_view),
        at: now,
    };
    let Some(files) = current_files(engine, &ids).await? else {
        return Ok(verdict(
            ANOTHER_FILE,
            "The file's episode mapping changed".into(),
            None,
        ));
    };
    if files.is_empty() {
        return Ok(verdict(NO_FILE, format!("No file in {}", ids.name), None));
    }
    if let Some(out) = output
        && let Ok(Some(file)) = confirmed_output(&files, out).await
    {
        return Ok(verdict(ALREADY, "Already imported".to_string(), Some(file)));
    }
    let path = source["path"].as_str().unwrap_or_default();
    let size = source["size"].as_i64();
    let want = source["fingerprint"].as_str();
    let Some(want) = want else {
        return Ok(verdict(
            UNVERIFIED,
            "Source fingerprint unavailable".to_owned(),
            None,
        ));
    };
    if let Some(expected) = ids_frame["manager"]["file"].as_i64()
        && files.iter().any(|r| r["id"].as_i64() != Some(expected))
    {
        return Ok(verdict(
            ANOTHER_FILE,
            "Manager file identity changed".to_owned(),
            None,
        ));
    }
    let want = Some(want);
    let mut found = None;
    for r in &files {
        let at = r["path"].as_str().unwrap_or_default();
        let name = file_name(at);
        // The file on disk, not the manager's record of it: a record may wait for a rescan.
        let (len, fp) = match on_disk(at).await {
            Ok(read) => read,
            Err(e) => {
                tracing::warn!(path = at, error = %e, "a title's file was not read for the identity check");
                return Ok(verdict(
                    UNREADABLE,
                    format!("Couldn't read {name}"),
                    Some(r),
                ));
            }
        };
        let len = i64::try_from(len).unwrap_or(i64::MAX);
        if at == path {
            if Some(len) != size {
                return Ok(verdict(
                    SIZE_CHANGED,
                    format!(
                        "Size changed: {}, staged {}",
                        units::size(len),
                        units::size(size.unwrap_or(0))
                    ),
                    Some(r),
                ));
            }
            if want.is_some_and(|w| w != fp) {
                return Ok(verdict(
                    ANOTHER_FILE,
                    format!("Content changed: {name}"),
                    Some(r),
                ));
            }
            found = Some(verdict(MATCH, "Same path and content".to_string(), Some(r)));
            continue;
        }
        // Another path: the same file moved, if its fingerprint is the source's.
        found = Some(match want {
            Some(w) if w == fp => verdict(MATCH_CONTENT, format!("Moved to {name}"), Some(r)),
            Some(_) => {
                return Ok(verdict(
                    ANOTHER_FILE,
                    format!("Another file: {name}"),
                    Some(r),
                ));
            }
            None => return Ok(verdict(UNVERIFIED, "No fingerprint".to_string(), Some(r))),
        });
    }
    Ok(found.unwrap_or_else(|| verdict(UNVERIFIED, "No fingerprint".to_string(), None)))
}

// The pass ------------------------------------------------------------------------------------

fn db(e: sqlx::Error) -> String {
    e.to_string()
}

/// The frame a stored plan carries: the manager's ids, the original language, the steps hash.
fn frame_of(plan: &Value) -> Value {
    plan.get(runs::FRAME).cloned().unwrap_or(Value::Null)
}

/// Every run of this worker handing back, one step each: the identity check and the import, the
/// profile change after it, a place's confirmation, the close. A run whose act is on its way waits
/// for it; one whose act is unknown after its reads has it read once more. A cancel asked with no
/// act on its way is the runs pass's (`runs::follow` closes it), unless the run's import went
/// through: its hand-back goes on to its close. Answers how many moved.
pub async fn pass(deps: &RunsDeps, worker: &str) -> Result<usize, String> {
    if let Err(e) = withdraw_settled_earlier(deps).await {
        tracing::warn!(error = %e, "earlier imports were not checked");
    }
    let mut moved = 0;
    for run in store::controller_open(&deps.pool).await.map_err(db)? {
        if run.integration != worker {
            continue;
        }
        if run.trial {
            if run.state == super::model::VERIFYING {
                match finish_trial(deps, &run).await {
                    Ok(true) => moved += 1,
                    Ok(false) => {}
                    Err(e) => {
                        tracing::warn!(run = %run.id, error = %e, "trial verification failed")
                    }
                }
            }
            continue;
        }
        if run.state != HANDING_BACK {
            continue;
        }
        let r = match (run.act_id, run.cancel_asked_at) {
            (Some(act), _) => read_again(deps, &run, act).await,
            (None, Some(_)) => match went_through(&deps.pool, &run.id).await {
                Ok(true) => hand_back(deps, &run).await,
                Ok(false) => continue,
                Err(e) => Err(db(e)),
            },
            (None, None) => hand_back(deps, &run).await,
        };
        match r {
            Ok(true) => moved += 1,
            Ok(false) => {}
            Err(e) => tracing::warn!(run = %run.id, error = %e, "a run was not handed back"),
        }
    }
    Ok(moved)
}

/// The papers of a run the hand-back reads.
struct Papers {
    plan: Plan,
    frame: Value,
    run_json: Value,
    result: Value,
    hb: Handback,
}

async fn papers(pool: &PgPool, id: &str) -> Result<Option<Papers>, String> {
    let Some(p) = store::papers(pool, id).await.map_err(db)? else {
        return Ok(None);
    };
    let Some(plan_value) = p.plan else {
        return Ok(None);
    };
    let Ok(plan) = serde_json::from_value::<Plan>(plan_value.clone()) else {
        return Ok(None);
    };
    Ok(Some(Papers {
        frame: frame_of(&plan_value),
        plan,
        run_json: p.run_json.unwrap_or(Value::Null),
        result: p.result.unwrap_or(Value::Null),
        hb: Handback::of(p.handback.as_ref()),
    }))
}

/// Save the hand-back, with a note on the run (why it waits) or none.
async fn save(
    deps: &RunsDeps,
    run: &Run,
    hb: &Handback,
    note: Option<String>,
) -> Result<(), String> {
    let mut tx = deps.journal.begin(&deps.pool).await.map_err(db)?;
    store::set_handback(tx.conn(), &run.id, &hb.value())
        .await
        .map_err(db)?;
    store::note_run(tx.conn(), &run.id, note.as_deref())
        .await
        .map_err(db)?;
    tx.commit().await.map(|_| ()).map_err(db)
}

/// Fail a run's hand-back with its class and why, for Retry.
async fn fail(
    deps: &RunsDeps,
    run: &Run,
    hb: &Handback,
    class: &str,
    why: &str,
) -> Result<bool, String> {
    fail_at(deps, run, hb, class, None, why).await
}

/// [`fail`] at a step of the run.
async fn fail_at(
    deps: &RunsDeps,
    run: &Run,
    hb: &Handback,
    class: &str,
    step: Option<i32>,
    why: &str,
) -> Result<bool, String> {
    let mut tx = deps.journal.begin(&deps.pool).await.map_err(db)?;
    store::set_handback(tx.conn(), &run.id, &hb.value())
        .await
        .map_err(db)?;
    if let Some(f) = store::fail_run(tx.conn(), &run.id, step, class, why)
        .await
        .map_err(db)?
    {
        let jobs = store::run_jobs(tx.conn(), &run.id).await.map_err(db)?;
        let facts = closing(&f, hb, None, &jobs);
        tx.append_one(run_event(CLOSED, &f, "sync", facts))
            .await
            .map_err(db)?;
    }
    tx.commit().await.map_err(db)?;
    Ok(true)
}

/// One step of a run handing back.
async fn hand_back(deps: &RunsDeps, run: &Run) -> Result<bool, String> {
    let Some(mut p) = papers(&deps.pool, &run.id).await? else {
        return fail(deps, run, &Handback::default(), IMPORT, "No plan").await;
    };
    if p.hb.since.is_none() {
        p.hb.since = Some(Utc::now());
    }
    if p.plan.output.to == To::CheckOnly {
        return fail(
            deps,
            run,
            &p.hb,
            IMPORT,
            "A check-only run has no output to import",
        )
        .await;
    }
    if p.result["placed"].is_object()
        || p.plan
            .steps
            .iter()
            .any(|s| s.kind == singularr_core::flow::StepKind::Place)
    {
        return fail(deps, run, &p.hb, CONFIRM, "A previous processing node handled placement. Inspect the retained files and review a new plan.").await;
    }
    if p.frame.get("recording").is_some() {
        return Box::pin(recording::place(deps, run, &mut p)).await;
    }
    if let Some(file) = LibraryFile::of(&p.frame) {
        return Box::pin(library::place(deps, run, &mut p, &file)).await;
    }
    to_manager(deps, run, &mut p).await
}

/// A trial can only verify the output of its own run folder: beside the queue file when Tdarr's
/// plugins made it, in `work` when the step runner did. Never resolve a manager path, rename the
/// output, or reuse the outcome of a previous attempt.
async fn trial_evidence(
    deps: &RunsDeps,
    run: &Run,
    checks: &mut Vec<StepCheck>,
) -> Result<Value, Unverified> {
    let p = papers(&deps.pool, &run.id)
        .await?
        .ok_or("Missing trial plan")?;
    let made = if p.plan.native {
        p.frame["native"] == true && p.result["form"] == "native"
    } else {
        p.plan.runner
    };
    if !made
        || p.result["ok"] != true
        || !p.result["placed"].is_null()
        || p.run_json["trial"] != true
        || p.run_json["run"] != run.job_id
        || p.plan.output.to == To::CheckOnly
        || runs::placement_plan_issue(&p.plan).is_some()
    {
        return Err("Incomplete trial evidence".into());
    }
    let roots = deps.roots().await;
    let root = roots
        .iter()
        .find(|r| Some(r.id.as_str()) == run.root.as_deref())
        .ok_or("Trial queue root unavailable")?;
    if !owned_run_folder(run, &root.path) {
        return Err("Trial folder outside the queue root".into());
    }
    let input = Path::new(
        run.queue_path
            .as_deref()
            .ok_or("Missing trial queue file")?,
    );
    let folder = run
        .run_folder
        .as_deref()
        .map(Path::new)
        .ok_or("Missing trial folder")?;
    let path = p.result["output"]["path"]
        .as_str()
        .ok_or("Missing trial output")?;
    let (file, size) =
        output_at(run, path).ok_or("Trial output is missing or outside its folder")?;
    let in_its_place = if p.plan.native {
        let container = runs::native_container(&json!(p.plan));
        let expected = runs::native_output(input, &container).ok_or("Unknown trial container")?;
        file == expected && file.parent() == Some(folder)
    } else {
        file.parent() == Some(folder.join("work").as_path())
    };
    if !in_its_place
        || run.output_path.as_deref() != Some(path)
        || run.output_size != Some(size)
        || p.result["output"]["size"].as_i64() != Some(size)
    {
        return Err("Trial output differs from the worker result".into());
    }
    let before = &p.result["output"]["version"];
    if before["file"]["size"].as_i64() != Some(size) {
        return Err("Trial output size differs from the file observed after encoding".into());
    }
    let verified = verify_media(deps, run, &p, &file, checks).await?;
    let final_name = open_trial(deps, run, &file).await?;
    let current = final_name.metadata().map_err(|e| e.to_string())?;
    if &trial_version(&current).map_err(|e| e.to_string())? != before {
        return Err("Trial output changed during verification".into());
    }
    Ok(
        json!({"file":before["file"], "content":verified.content, "at":Utc::now(),
              "video_seconds":verified.seconds, "tracks":verified.tracks, "bytes":size}),
    )
}

/// Verification may take time. Re-read the run under lock before recording any outcome
/// so cancellation or a second scheduler cannot close the same trial twice.
async fn finish_trial(deps: &RunsDeps, run: &Run) -> Result<bool, String> {
    use super::model::{CHECKED, VERIFYING};
    let mut checks = Vec::new();
    let evidence = if run.cancel_asked_at.is_some() {
        None
    } else {
        Some(trial_evidence(deps, run, &mut checks).await)
    };
    let mut tx = deps.journal.begin(&deps.pool).await.map_err(db)?;
    let current = store::run_for_update(tx.conn(), &run.id)
        .await
        .map_err(db)?;
    if !current.is_some_and(|r| {
        r.trial
            && r.state == VERIFYING
            && r.cancel_asked_at == run.cancel_asked_at
            && r.updated_at == run.updated_at
    }) {
        return Ok(false);
    }
    for check in checks {
        store::set_step_handback(tx.conn(), &run.id, check.step, check.failed, &check.record)
            .await
            .map_err(db)?;
    }
    let closed = match evidence {
        None => store::move_run(tx.conn(), &run.id, &[VERIFYING], RUN_CANCELLED, None)
            .await
            .map_err(db)?,
        Some(Ok(verified)) => {
            let hb = Handback {
                verified: Some(verified),
                kept: Some(json!({"folder":run.run_folder, "output":run.output_path})),
                ..Handback::default()
            };
            store::set_handback(tx.conn(), &run.id, &hb.value())
                .await
                .map_err(db)?;
            store::move_run(
                tx.conn(),
                &run.id,
                &[VERIFYING],
                CHECKED,
                Some("Trial output verified"),
            )
            .await
            .map_err(db)?
        }
        Some(Err(problem)) => {
            store::fail_run(tx.conn(), &run.id, problem.step, VERIFY, &problem.why)
                .await
                .map_err(db)?
        }
    };
    let Some(closed) = closed else {
        return Ok(false);
    };
    tx.append_one(run_event(CLOSED, &closed, "sync", json!({})))
        .await
        .map_err(db)?;
    tx.commit().await.map_err(db)?;
    Ok(true)
}

/// The output as the hand-back renamed it, else as result.json names it, when it lies in the run's
/// folder and is there.
fn output_of(run: &Run, hb: &Handback, result: &Value) -> Option<(PathBuf, i64)> {
    let renamed = hb.output.as_ref().and_then(|o| o["path"].as_str());
    let named = result["output"]["path"].as_str();
    renamed
        .and_then(|p| output_at(run, p))
        .or_else(|| named.and_then(|p| output_at(run, p)))
        .or_else(|| {
            hb.output
                .as_ref()
                .and_then(|o| o["recovery_path"].as_str())
                .and_then(|path| output_at(run, path))
        })
        .filter(|(_, size)| result["output"]["size"].as_i64() == Some(*size))
}

fn owned_run_folder(run: &Run, root: &str) -> bool {
    let (Some(folder), Some(flow)) = (&run.run_folder, &run.flow_key) else {
        return false;
    };
    let components = [flow.as_str(), run.job_id.as_str()];
    if root.is_empty()
        || components
            .iter()
            .any(|s| Path::new(s).file_name().and_then(|n| n.to_str()) != Some(*s))
    {
        return false;
    }
    let (Ok(base), Ok(actual)) = (
        Path::new(root).canonicalize(),
        Path::new(folder).canonicalize(),
    ) else {
        return false;
    };
    actual == base.join(flow).join(&run.job_id)
}

pub(super) fn output_at(run: &Run, path: &str) -> Option<(PathBuf, i64)> {
    let folder = run.run_folder.as_deref()?;
    if !lies_in(path, folder) {
        return None;
    }
    let folder = Path::new(folder);
    let path = Path::new(path);
    let relative = path.strip_prefix(folder).ok()?;
    if relative
        .components()
        .any(|c| !matches!(c, std::path::Component::Normal(_)))
        || path.canonicalize().ok()? != folder.canonicalize().ok()?.join(relative)
    {
        return None;
    }
    let meta = std::fs::symlink_metadata(path).ok()?;
    (meta.is_file() && meta.len() > 0).then(|| (path.to_owned(), meta.len() as i64))
}

/// The output's file name: its name with the output's own extension, else the output's own.
fn file_for(name: Option<&str>, output: &Path) -> String {
    let ext = output.extension().and_then(|e| e.to_str()).unwrap_or("mkv");
    match name.map(str::trim).filter(|n| !n.is_empty()) {
        Some(n) => format!("{n}.{ext}"),
        None => file_name(&output.to_string_lossy()).to_string(),
    }
}

/// The output's fingerprint, read from the run folder.
async fn print_of(output: &Path, size: i64) -> std::io::Result<OutputPrint> {
    let (p, s) = (output.to_path_buf(), size.max(0) as u64);
    let fingerprint = tokio::task::spawn_blocking(move || runs::fingerprint(&p, s))
        .await
        .map_err(std::io::Error::other)??;
    Ok(OutputPrint { size, fingerprint })
}

/// An output to its manager: the identity check, the name from the output's streams, the output
/// renamed to it, the import act; once imported, the profile change; then the close.
/// A missing destination may be recovered only from the same previously submitted
/// output, after a fresh manager read proves that the previous command is terminal.
async fn recover_missing(
    pool: &PgPool,
    engine: &Arc<dyn LibraryEngine>,
    run: &Run,
    frame: &Value,
    print: Option<&OutputPrint>,
    hb: &Handback,
    checked: &mut Identity,
) -> Result<(), String> {
    if checked.verdict != NO_FILE {
        return Ok(());
    }
    let (Some(print), Some(ids)) = (print, Ids::of(frame)) else {
        return Ok(());
    };
    let mut prior_command = None;
    for prior in hb.previous_imports.iter().rev() {
        let Some(act) = outbox::act(pool, *prior).await.map_err(db)? else {
            return Ok(());
        };
        let request = &act.request;
        if act.integration != ids.manager
            || act.kind != KIND
            || act.action != IMPORT_FILE
            || act.state != FAILED
            || request["run"].as_str() != Some(run.id.as_str())
            || request["title"].as_i64() != Some(ids.title)
            || OutputPrint::of(request).as_ref() != Some(print)
        {
            return Ok(());
        }
        if request.get("phase").is_none() {
            prior_command = act.result.as_ref().and_then(|r| r["command"].as_i64());
            break;
        }
        // A guarded retry that never reached the writer cannot have filled this empty
        // slot. Any submitted or uncertain placement must reconcile its own receipt.
        if request["phase"] != "place"
            || request.pointer("/writer/expected") != Some(&Value::Null)
            || !(act
                .result
                .as_ref()
                .is_some_and(|r| r["writer_submitted"] == false)
                || act.error_class.as_deref() == Some(super::worker_acts::UNREACHABLE))
        {
            return Ok(());
        }
    }
    let Some(command_id) = prior_command else {
        return Ok(());
    };
    let Some(title) = engine
        .title_record(ids.title)
        .await
        .map_err(|e| e.to_string())?
    else {
        return Ok(());
    };
    if title["id"].as_i64() != Some(ids.title)
        || !title["path"]
            .as_str()
            .zip(run.source_path.as_deref())
            .is_some_and(|(folder, source)| lies_in(source, folder))
    {
        return Ok(());
    }
    if engine
        .command(command_id)
        .await
        .map_err(|e| e.to_string())?
        .is_some_and(|c| c.failed() || c.completed() || c.status == "cancelled")
    {
        checked.verdict = "recover_missing".into();
        checked.detail =
            "Prior import ended without a library file. Recovering its verified output.".into();
    }
    Ok(())
}

/// The output's file as its verification read it: device, inode, length and modification time.
fn file_version(path: &Path) -> std::io::Result<Value> {
    version_of(&std::fs::metadata(path)?)
}

async fn open_trial(deps: &RunsDeps, run: &Run, path: &Path) -> Result<std::fs::File, Unverified> {
    let output = run
        .run_folder
        .as_deref()
        .and_then(|folder| path.strip_prefix(folder).ok())
        .ok_or("Missing trial file name")?
        .to_owned();
    runs::native_job(&deps.roots().await, run, move |dir, _| {
        singularr_platform::queue_directory::trial_output(dir, &output)
    })
    .await
    .map_err(Unverified::from)
}

/// The result of a trial the step runner made, with its output's identity as Tdarr left it: the
/// verification and the comparison hold the file to it. A result that names no file of the trial's
/// own is a failed one.
pub(super) async fn trial_result(deps: &RunsDeps, run: &Run, mut result: Value) -> Value {
    if result["ok"] != true || result["not_needed"] == true {
        return result;
    }
    let version = async {
        let (path, _) = output_at(run, result["output"]["path"].as_str()?)?;
        let file = open_trial(deps, run, &path).await.ok()?;
        trial_version(&file.metadata().ok()?).ok()
    }
    .await;
    match version {
        Some(version) => result["output"]["version"] = version,
        None => result = json!({"ok": false, "reason": "Cannot identify the trial output"}),
    }
    result
}

pub(super) fn trial_version(m: &std::fs::Metadata) -> std::io::Result<Value> {
    let version = version_of(m)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if !m.is_file() || m.nlink() != 1 {
            return Err(std::io::Error::other(
                "Expected an independent trial output",
            ));
        }
        Ok(json!({"file":version, "changed":[m.ctime(),m.ctime_nsec()]}))
    }
    #[cfg(not(unix))]
    Ok(json!({"file":version}))
}

fn version_of(m: &std::fs::Metadata) -> std::io::Result<Value> {
    let modified = m
        .modified()?
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    #[cfg(unix)]
    let (dev, ino) = {
        use std::os::unix::fs::MetadataExt;
        (m.dev(), m.ino())
    };
    #[cfg(not(unix))]
    let (dev, ino) = (0u64, 0u64);
    Ok(json!({"dev": dev, "ino": ino, "size": m.len(),
              "modified": [modified.as_secs(), modified.subsec_nanos()]}))
}

/// The output's verification (its running time against the source's, its full digest), taken
/// from the run's record while the file is the one it read: the same device, inode, length and
/// modification time. A run that waits for write access, for the placement worker or for its
/// manager does not hash and scan its output again at every pass.
async fn verified_output(
    deps: &RunsDeps,
    run: &Run,
    p: &mut Papers,
    path: &Path,
) -> Result<singularr_platform::placement::Content, Unverified> {
    let file = file_version(path).map_err(|e| e.to_string())?;
    if let Some(kept) = p.hb.verified.as_ref()
        && kept["file"] == file
        && let Ok(content) = serde_json::from_value::<singularr_platform::placement::Content>(
            kept["content"].clone(),
        )
    {
        return Ok(content);
    }
    let mut checks = Vec::new();
    let verification = verify_media(deps, run, p, path, &mut checks).await;
    for check in checks {
        store::set_step_handback(&deps.pool, &run.id, check.step, check.failed, &check.record)
            .await
            .map_err(db)?;
    }
    let content = verification?.content;
    p.hb.verified = Some(json!({"file": file, "content": &content, "at": Utc::now()}));
    Ok(content)
}

/// Why the output's verification failed, as the run's detail says it, and the verify step whose
/// check failed (`None`: the run's first verify step).
struct Unverified {
    step: Option<i32>,
    why: String,
}

impl From<String> for Unverified {
    fn from(why: String) -> Unverified {
        Unverified { step: None, why }
    }
}

impl From<&str> for Unverified {
    fn from(why: &str) -> Unverified {
        why.to_string().into()
    }
}

/// Read only declared lengths from a probe when comparing its tags with packet timing.
pub fn tracks_of(probe: &crate::core::media::Probe) -> Vec<verify::Track> {
    read_tracks(probe, None)
}

/// Use the packet measurement of the primary video and every audio track. A missing
/// audio measurement must remain unknown even when its duration tag looks complete.
pub(super) fn measured_tracks(m: &crate::core::media::MeasuredTracks) -> Vec<verify::Track> {
    read_tracks(&m.probe, Some(m))
}

fn read_tracks(
    probe: &crate::core::media::Probe,
    measured: Option<&crate::core::media::MeasuredTracks>,
) -> Vec<verify::Track> {
    let primary = probe.primary_video().map(|s| s.index);
    probe
        .streams
        .iter()
        .filter_map(|s| {
            let kind = match s.codec_type.as_deref() {
                Some("video") => verify::TrackKind::Video,
                Some("audio") => verify::TrackKind::Audio,
                _ => return None,
            };
            if ["attached_pic", "timed_thumbnails", "still_image"]
                .iter()
                .any(|flag| s.disposition.get(*flag).copied().unwrap_or(0) != 0)
            {
                return None;
            }
            let tagged = s
                .tags
                .iter()
                .find(|(k, _)| {
                    k.eq_ignore_ascii_case("DURATION")
                        || k.to_ascii_uppercase().starts_with("DURATION-")
                })
                .and_then(|(_, v)| tag_seconds(v));
            let seconds = tagged
                .or_else(|| s.duration.as_deref().and_then(|d| d.trim().parse().ok()))
                .filter(|n: &f64| n.is_finite() && *n > 0.0);
            let seconds = match measured {
                Some(m) if kind == verify::TrackKind::Audio => {
                    m.audio_seconds.get(&s.index).copied()
                }
                Some(m) if Some(s.index) == primary => Some(m.video_seconds),
                _ => seconds,
            };
            let language = s
                .tags
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("language"))
                .map(|(_, v)| v.trim().to_ascii_lowercase())
                .filter(|l| !l.is_empty() && l != "und");
            Some(verify::Track {
                kind,
                language,
                seconds,
            })
        })
        .collect()
}

/// Seconds from a Matroska `DURATION` tag: `HH:MM:SS.nnnnnnnnn`.
fn tag_seconds(text: &str) -> Option<f64> {
    let mut parts = text.trim().split(':');
    let (h, m, s) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    let seconds = h.parse::<u64>().ok()? as f64 * 3600.0
        + m.parse::<u64>().ok()? as f64 * 60.0
        + s.parse::<f64>().ok()?;
    seconds.is_finite().then_some(seconds)
}

/// The node's record of a verify step says it passed: done, or failed by the hand-back's own
/// checks (the node's record beside them) for a retry of the hand-back. A step the node was given
/// nothing of (`given_nothing`, [`flow_run::node_given_nothing`]) needs no record of the node's,
/// every check of it being the hand-back's: no record goes on, and so does one the node wrote
/// done or skipped; one it wrote failed does not.
fn node_passed(e: &store::StepRow, given_nothing: bool) -> bool {
    let record = e.evidence.as_ref();
    if e.kind != "verify" {
        return false;
    }
    let Some(record) = record else {
        return given_nothing && e.state != "failed";
    };
    let Some(fields) = record.as_object() else {
        return false;
    };
    // A controller-only step has no worker verdict even after a retry. Only the
    // controller's own complete evidence can stand alone in place of an absent record.
    let checked = fields
        .get("handback")
        .is_some_and(|h| h["ok"].is_boolean() && h["checks"].is_array() && h["at"].is_string());
    let passed = match fields.get("ok") {
        Some(ok) => ok.as_bool() == Some(true),
        None => given_nothing && checked && fields.len() == 1,
    };
    passed
        && (e.state == "done"
            || (given_nothing && e.state == "skipped")
            || (e.state == "failed" && checked && record["handback"]["ok"] == false))
}

/// Keep the evidence of the same opened file that passed verification.
struct VerifiedMedia {
    content: singularr_platform::placement::Content,
    seconds: f64,
    tracks: Option<Vec<verify::Track>>,
}

async fn verify_media(
    deps: &RunsDeps,
    run: &Run,
    p: &Papers,
    path: &Path,
    checks: &mut Vec<StepCheck>,
) -> Result<VerifiedMedia, Unverified> {
    let verifications: Vec<_> = p
        .plan
        .steps
        .iter()
        .filter(|step| step.kind == singularr_core::flow::StepKind::Verify)
        .collect();
    let evidence = store::steps_of(&deps.pool, &run.id).await.map_err(db)?;
    if verifications.is_empty()
        || verifications.iter().any(|v| {
            // Tdarr's plugins end a native trial with a record for every step.
            let given_nothing =
                !(run.trial && p.plan.native) && flow_run::node_given_nothing(&p.run_json, v.index);
            !evidence
                .iter()
                .any(|e| e.index == v.index as i32 && node_passed(e, given_nothing))
        })
    {
        return Err("Output verification did not finish".into());
    }
    let recorded = p.frame["source_video_seconds"]
        .as_f64()
        .filter(|n| n.is_finite() && *n > 0.0);
    // Earlier plans did not store a runtime. The completed verify step recorded the
    // original video's duration when the source still existed. Use it only for recovery
    // into an empty slot, and probe today's output independently below.
    let recorded = recorded.or_else(|| {
        if p.hb.identity.as_ref()?.verdict != "recover_missing" {
            return None;
        }
        let mut seconds = None;
        for step in &evidence {
            if step.kind != "verify" || !verifications.iter().any(|v| v.index as i32 == step.index)
            {
                continue;
            }
            let Some(checks) = step
                .evidence
                .as_ref()?
                .pointer("/measured/checks")
                .and_then(Value::as_array)
            else {
                continue;
            };
            for check in checks
                .iter()
                .filter(|c| c["check"] == "video_coverage" && c["ok"] == true)
            {
                let Some(source) = check["source"]
                    .as_f64()
                    .filter(|n| n.is_finite() && *n > 0.0)
                else {
                    continue;
                };
                if seconds.is_some_and(|previous: f64| (previous - source).abs() > 0.01) {
                    return None;
                }
                seconds = Some(source);
            }
        }
        seconds
    });
    // In-flight older runs can still have an intact original. Read its picture track.
    let src = match recorded {
        Some(seconds) => seconds,
        None => {
            let path = p.hb.identity.as_ref().and_then(|id| id.file.as_ref())
                .and_then(|entry| entry["path"].as_str()).map(Path::new)
                .ok_or("Source running time unavailable. Keep the recovery output and review the source.")?;
            let expected: singularr_platform::placement::Content =
                serde_json::from_value(p.frame["source_content"].clone())
                    .map_err(|_| "Original video evidence unavailable. Review a new plan.")?;
            let file = std::fs::File::open(path).map_err(|_| "Original video is unreadable")?;
            let before = file.metadata().map_err(|e| e.to_string())?;
            let copy = file.try_clone().map_err(|e| e.to_string())?;
            let matches = tokio::task::spawn_blocking(move || {
                singularr_platform::placement::Content::read(&copy)
            })
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?
                == expected;
            if !matches {
                return Err("Original video changed. Review a new plan.".into());
            }
            let seconds = crate::core::media::primary_video_seconds(&file, path)
                .await
                .map_err(|_| "Source video running time unavailable".to_string())?;
            if !singularr_platform::placement::same_version(
                &before,
                &file.metadata().map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?
            {
                return Err("Original video changed during measurement".into());
            }
            seconds
        }
    };
    let file = if run.trial {
        open_trial(deps, run, path).await?
    } else {
        std::fs::File::open(path).map_err(|e| e.to_string())?
    };
    let before = file.metadata().map_err(|e| e.to_string())?;
    if run.trial
        && trial_version(&before).map_err(|e| e.to_string())? != p.result["output"]["version"]
    {
        return Err("Trial output changed after encoding".into());
    }
    let measured = crate::core::media::measure_tracks(&file, path).await.ok();
    // The flow's own checks first, each into its step's evidence: an output that cannot be
    // measured fails them with nothing measured.
    let output = verify::Probed {
        tracks: measured.as_ref().map(measured_tracks),
        video_seconds: measured.as_ref().map(|m| m.video_seconds),
        bytes: Some(before.len()),
    };
    let failed = flow_checks(run, p, &verifications, src, &output, checks);
    let Some(seconds) = output.video_seconds else {
        return Err(Unverified {
            step: failed.and_then(|f| f.step),
            why: "Output video could not be measured".into(),
        });
    };
    if let Some(failed) = failed {
        return Err(failed);
    }
    // A re-encode keeps each frame's time. The picture's covered time differs from the
    // source's by the frames an encoder drops before a first keyframe or in an unfinished last
    // group: a fraction of a second. 0.1% of the source, at least 0.1 s and at most 2 s, takes
    // that and refuses a lost scene or lost end credits. A flow's `video_coverage` can only
    // tighten it.
    let slack = (src * 0.001).clamp(0.1, 2.0);
    let floor = verifications
        .iter()
        .filter_map(|v| v.settings["video_coverage"].as_f64())
        .fold(src - slack, |floor, share| floor.max(src * share));
    if seconds < floor || seconds > src + slack {
        return Err("Output running time differs from the source".into());
    }
    let content = tokio::task::spawn_blocking(move || -> std::io::Result<_> {
        use singularr_platform::placement::{Content, same_version};
        let content = Content::read(&file)?;
        if !same_version(&before, &file.metadata()?)? {
            return Err(std::io::Error::other(
                "Output changed during media verification",
            ));
        }
        Ok(content)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())?;
    Ok(VerifiedMedia {
        content,
        seconds,
        tracks: output.tracks,
    })
}

/// A trial commits these records with its final state after checking the attempt under lock.
struct StepCheck {
    step: i32,
    failed: bool,
    record: Value,
}

/// The checks of the flow's verify steps that Singularr makes at the hand-back (tracks agree, video
/// coverage, size share: [`verify`]), each step's into its evidence. The first that failed, with
/// its step. A run staged before Singularr made them had its node check them: that verdict holds
/// ([`flow_run::node_checked`]), and they are not made again.
fn flow_checks(
    run: &Run,
    p: &Papers,
    verifications: &[&singularr_core::flow::run::PlannedStep],
    source_seconds: f64,
    output: &verify::Probed,
    checks: &mut Vec<StepCheck>,
) -> Option<Unverified> {
    let source = verify::Probed {
        tracks: serde_json::from_value(p.frame["source_tracks"].clone()).ok(),
        video_seconds: Some(source_seconds),
        bytes: run.source_size.and_then(|b| u64::try_from(b).ok()),
    };
    let original = p.frame["original_language"].as_str();
    let mut first = None;
    for v in verifications {
        if flow_run::node_checked(&p.run_json, v.index) {
            continue;
        }
        let step = v.index as i32;
        let measures =
            match serde_json::from_value::<singularr_core::flow::Verify>(v.settings.clone()) {
                Ok(settings) => {
                    verify::checks_for_plan(&settings, &source, output, &p.plan.steps, original)
                }
                // A stored step that does not read fails rather than passes.
                Err(_) => {
                    let record = json!({"ok": false, "at": Utc::now(), "checks": [],
                                    "detail": "The step's settings do not read"});
                    checks.push(StepCheck {
                        step,
                        failed: true,
                        record,
                    });
                    if first.is_none() {
                        first = Some(Unverified {
                            step: Some(step),
                            why: "Verify settings could not be read".into(),
                        });
                    }
                    continue;
                }
            };
        // A step the node was given nothing of is the hand-back's alone: its record says so even
        // with no check in it.
        if measures.is_empty() && !flow_run::node_given_nothing(&p.run_json, v.index) {
            continue;
        }
        let failed = measures.iter().find(|m| !m.ok);
        let record = json!({"ok": failed.is_none(), "at": Utc::now(), "checks": measures});
        checks.push(StepCheck {
            step,
            failed: failed.is_some(),
            record,
        });
        if let Some(m) = failed
            && first.is_none()
        {
            first = Some(Unverified {
                step: Some(step),
                why: m.why().into(),
            });
        }
    }
    first
}

async fn to_manager(deps: &RunsDeps, run: &Run, p: &mut Papers) -> Result<bool, String> {
    let Some(ids) = Ids::of(&p.frame) else {
        return fail(deps, run, &p.hb, IMPORT, "No manager named").await;
    };
    let Some(engine) = deps.engines.arr(&ids.manager).cloned() else {
        return fail(deps, run, &p.hb, IMPORT, "Not configured").await;
    };
    if p.hb.imported().is_some() {
        return after_import(deps, run, p, &ids).await;
    }
    if let Some(prior) = p.hb.writer_act {
        return queue_rescan(deps, run, &mut p.hb, prior).await;
    }
    let roots = deps.roots().await;
    let Some(root) = roots
        .iter()
        .find(|root| Some(root.id.as_str()) == run.root.as_deref())
    else {
        return fail(deps, run, &p.hb, IMPORT, "Queue root unavailable").await;
    };
    if !owned_run_folder(run, &root.path) {
        return fail(
            deps,
            run,
            &p.hb,
            IMPORT,
            "Run folder outside the configured queue root",
        )
        .await;
    }
    // The output in the run folder; when a move took it, as recorded at its import.
    let output = output_of(run, &p.hb, &p.result);
    let print = match &output {
        Some((path, size)) => match print_of(path, *size).await {
            Ok(print) => Some(print),
            Err(e) => {
                tracing::warn!(run = %run.id, error = %e, "a run's output was not read");
                let why = format!("Couldn't read {}", file_name(&path.to_string_lossy()));
                return fail(deps, run, &p.hb, IMPORT, &why).await;
            }
        },
        None => p.hb.output.as_ref().and_then(OutputPrint::of),
    };
    if let (Some(actual), Some(expected)) = (&print, p.hb.output.as_ref().and_then(OutputPrint::of))
        && actual != &expected
    {
        return fail(deps, run, &p.hb, IMPORT, "Recovery output changed").await;
    }
    let source = p.run_json.get("source").cloned().unwrap_or(Value::Null);
    let mut checked = match identity(&engine, &p.frame, &source, None).await {
        Ok(i) => i,
        Err(e) => {
            tracing::warn!(run = %run.id, error = %e, "a run's identity check could not read its manager");
            save(
                deps,
                run,
                &p.hb,
                Some(format!("Couldn't reach {}", ids.name)),
            )
            .await?;
            return Ok(false);
        }
    };
    recover_missing(
        &deps.pool,
        &engine,
        run,
        &p.frame,
        print.as_ref(),
        &p.hb,
        &mut checked,
    )
    .await?;
    p.hb.identity = Some(checked.clone());
    if checked.verdict == UNREADABLE {
        return fail(deps, run, &p.hb, IMPORT, &checked.detail).await;
    }
    if !checked.passes() {
        let kept = output.as_ref().map(|(o, _)| o.as_path());
        return refuse(deps, run, p, kept, &checked.detail).await;
    }
    let (Some((output, size)), Some(print)) = (output, print) else {
        return fail(deps, run, &p.hb, IMPORT, "No output in the run folder").await;
    };
    let output_content = match verified_output(deps, run, p, &output).await {
        Ok(content) => content,
        // Nothing is placed: the run fails at its verify step and keeps its output.
        Err(u) => {
            let step = u.step.or_else(|| {
                p.plan
                    .steps
                    .iter()
                    .find(|s| s.kind == singularr_core::flow::StepKind::Verify)
                    .map(|s| s.index as i32)
            });
            if p.hb.kept.is_none() {
                let output = output.to_string_lossy();
                p.hb.kept = Some(json!({"folder": run.run_folder, "output": output}));
            }
            return fail_at(deps, run, &p.hb, VERIFY, step, &u.why).await;
        }
    };
    // The name from the output's streams, the group chosen again when that changed it.
    let planned = p.plan.output.naming.clone();
    if p.hb.naming.is_none()
        && let Some(n) = planned.as_ref()
    {
        match naming_now(&engine, n, &p.result, ids.kind, ids.title).await {
            Ok(again) => p.hb.naming = again,
            Err(e) => {
                tracing::warn!(run = %run.id, error = %e, "a run's output name was not parsed");
                save(
                    deps,
                    run,
                    &p.hb,
                    Some(format!("Couldn't reach {}", ids.name)),
                )
                .await?;
                return Ok(false);
            }
        }
    }
    let naming = p.hb.naming.clone().or(planned);
    let name = naming
        .as_ref()
        .map(|n| n.name.clone())
        .filter(|n| !n.trim().is_empty())
        .or_else(|| p.plan.output.name.clone());
    let file =
        p.hb.output
            .as_ref()
            .and_then(|o| o["name"].as_str())
            .map(str::to_owned)
            .unwrap_or_else(|| file_for(name.as_deref(), &output));
    if Path::new(&file).file_name().and_then(|n| n.to_str()) != Some(file.as_str()) {
        return fail(deps, run, &p.hb, IMPORT, "Invalid output filename").await;
    }
    // The final name keeps the movie edition the plan approved, before anything records it.
    if naming
        .as_ref()
        .is_some_and(|n| !n.facts.accepts_filename(&file))
    {
        return fail(
            deps,
            run,
            &p.hb,
            IMPORT,
            "The final filename lost the approved movie edition. Review a new plan.",
        )
        .await;
    }
    let mut target = output.with_file_name(&file);
    // A path an earlier manual import names stays empty: the worker takes the bytes from the
    // name they have now.
    if p.hb
        .output
        .as_ref()
        .and_then(|o| o["withdrawn"].as_array())
        .is_some_and(|w| {
            w.iter()
                .any(|x| x.as_str().map(Path::new) == Some(target.as_path()))
        })
    {
        target = output.clone();
    }
    let recovery = target.with_file_name(".singularr-recovery");
    if p.hb.output.is_none() {
        p.hb.output = Some(json!({
            "path": target.to_string_lossy(), "name": file, "size": size,
            "fingerprint": print.fingerprint, "recovery_path": recovery,
            "renamed_from": (target != output).then(|| file_name(&output.to_string_lossy()).to_string()),
        }));
        save(deps, run, &p.hb, None).await?;
    }
    if let Some(saved) = p.hb.output.as_mut()
        && saved["recovery_path"].is_null()
    {
        saved["recovery_path"] = json!(recovery);
        save(deps, run, &p.hb, None).await?;
    }
    if output != recovery {
        match tokio::fs::hard_link(&output, &recovery).await {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let valid = recovery
                    .to_str()
                    .and_then(|s| output_at(run, s))
                    .is_some_and(|(_, n)| n == size)
                    && print_of(&recovery, size).await.ok().as_ref() == Some(&print);
                if !valid {
                    return fail(deps, run, &p.hb, IMPORT, "Recovery copy changed").await;
                }
            }
            Err(_) => {
                return fail(
                    deps,
                    run,
                    &p.hb,
                    IMPORT,
                    "Could not retain a recovery copy in the run folder",
                )
                .await;
            }
        }
    }
    if target != output {
        // Publish the manager's name exclusively. The worker's original path remains
        // valid for the run drawer and for recovery. Both names share the same bytes.
        if let Err(e) = tokio::fs::hard_link(&output, &target).await {
            tracing::warn!(run = %run.id, error = %e, "the recovery output was kept under its existing name");
            return fail(deps, run, &p.hb, IMPORT, "Output not renamed").await;
        }
    }
    if !deps.engines.access.allows(&ids.manager, IMPORT_FILE) {
        save(
            deps,
            run,
            &p.hb,
            Some(format!("Needs write access to {}", ids.name)),
        )
        .await?;
        return Ok(false);
    }
    // A series' episodes, as Sonarr mapped the source file to them at the plan.
    let mut entry = match ids.kind {
        Kind::Movie => json!({"path": target.to_string_lossy(), "movieId": ids.title}),
        Kind::Episode => {
            let wanted = if ids.episode_ids.is_empty() {
                // A run planned before the plan read the map: by the numbers, as Sonarr has them.
                let episodes = engine
                    .episodes(ids.title, ids.season)
                    .await
                    .map_err(|e| e.to_string())?;
                let ids_now: Vec<i64> = episodes
                    .iter()
                    .filter(|e| ids.holds(e))
                    .map(|e| e.id)
                    .collect();
                if ids_now.len() != ids.episodes.len() {
                    Vec::new()
                } else {
                    ids_now
                }
            } else {
                ids.episode_ids.clone()
            };
            if wanted.is_empty() {
                let why = format!("No episodes in {}", ids.name);
                return fail(deps, run, &p.hb, IMPORT, &why).await;
            }
            json!({"path": target.to_string_lossy(), "seriesId": ids.title, "episodeIds": wanted})
        }
    };
    // The manager's rescan records the quality the final name gives, so the name must give the
    // quality planned: the manager's read of the name when it reads the name as this title, else
    // the source's as the manager holds it. A name that gives none or another is not placed.
    let stem = Path::new(&file)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(&file)
        .to_string();
    let read = match engine.parse_record(&stem).await {
        Ok(rec) => parsed_of(&rec.unwrap_or(Value::Null), ids.kind, Some(ids.title)),
        Err(e) => {
            tracing::warn!(run = %run.id, error = %e, "a run's final name was not parsed");
            save(
                deps,
                run,
                &p.hb,
                Some(format!("Couldn't reach {}", ids.name)),
            )
            .await?;
            return Ok(false);
        }
    };
    let mut languages = naming.as_ref().and_then(|n| n.languages.clone());
    let wanted = p.frame["manager"]["file"].as_i64();
    let source = match engine.file_records(ids.title).await {
        Ok(Some(records)) => records.into_iter().find(|r| r["id"].as_i64() == wanted),
        _ => None,
    };
    if let Some(r) = &source
        && unknown_languages(languages.as_ref())
    {
        languages = r.get("languages").cloned().or(languages);
    }
    let planned = planned_quality(&read, source.as_ref().and_then(|r| r.get("quality")));
    let Some(quality) = planned.filter(|q| gives_quality(&read, q)) else {
        // A run planned before the plan held its name to the quality: its name is recorded and
        // no retry can change it.
        let why = format!(
            "{} reads {} in the output name. Planned: {}. Review a new plan.",
            ids.name,
            read.quality
                .as_ref()
                .filter(|q| known_quality(q))
                .and_then(quality_name)
                .unwrap_or("no quality"),
            planned_quality(&read, source.as_ref().and_then(|r| r.get("quality")))
                .as_ref()
                .and_then(quality_name)
                .unwrap_or("the source's quality"),
        );
        return new_plan(deps, run, p, &why).await;
    };
    entry["quality"] =
        json!({"quality": quality.get("quality"), "revision": quality.get("revision")});
    entry["languages"] = languages.unwrap_or_else(|| json!([]));
    let group = match naming.as_ref() {
        Some(n) => n.group.clone(),
        None => p.plan.output.group.clone(),
    };
    if let Some(g) = group.filter(|g| !g.trim().is_empty()) {
        entry["releaseGroup"] = json!(g);
    }
    let mode = match p.plan.output.import_mode {
        Some(singularr_core::flow::ImportMode::Copy) => ImportMode::Copy,
        _ => ImportMode::Move,
    };
    // Without the placement worker nothing replaces the file: the run waits, and no other way
    // writes into the library.
    if deps.engines.placement_socket.is_none() {
        save(deps, run, &p.hb, Some(NEEDS_WRITER.into())).await?;
        return Ok(false);
    }
    let recovering = checked.verdict == "recover_missing";
    let original = if recovering {
        run.source_path.as_deref()
    } else {
        checked.file.as_ref().and_then(|f| f["path"].as_str())
    };
    let Some(original) = original else {
        return fail(
            deps,
            run,
            &p.hb,
            IMPORT,
            "The library destination could not be verified",
        )
        .await;
    };
    let library_path = PathBuf::from(original);
    use singularr_platform::placement::Destination;
    let placement_mode = match (p.plan.output.to, p.plan.output.remove_source) {
        (To::Folder, Some(true)) => Destination::MoveToFolder,
        (To::Folder, _) => Destination::CopyToFolder,
        _ => Destination::Replace,
    };
    let destination = if p.plan.output.to == To::Folder {
        let Some(folder) = p
            .plan
            .output
            .folder
            .as_deref()
            .map(Path::new)
            .filter(|p| p.is_absolute())
        else {
            return fail(
                deps,
                run,
                &p.hb,
                IMPORT,
                "Choose an absolute destination folder on a selected library.",
            )
            .await;
        };
        folder.join(&file)
    } else if p.plan.output.to == To::InPlace || naming.is_some() || p.plan.output.name.is_some() {
        library_path.with_file_name(&file)
    } else if library_path.extension() == target.extension() {
        library_path.clone()
    } else {
        library_path.with_extension(target.extension().unwrap_or_default())
    };
    let source_path = library_path.clone();
    let contents = tokio::task::spawn_blocking(move || -> std::io::Result<_> {
        if recovering {
            Ok(None)
        } else {
            Ok(Some(singularr_platform::placement::Content::read(
                &std::fs::File::open(source_path)?,
            )?))
        }
    })
    .await
    .map_err(|e| e.to_string())?;
    let expected = match contents {
        Ok(contents) => contents,
        Err(_) => {
            return fail(
                deps,
                run,
                &p.hb,
                IMPORT,
                "The placement inputs could not be verified",
            )
            .await;
        }
    };
    // An older run has only a sampled fingerprint. It needs a fresh plan before a replacement.
    if !recovering
        && expected.as_ref().is_none_or(|source| {
            serde_json::from_value::<singularr_platform::placement::Content>(
                p.frame["source_content"].clone(),
            )
            .ok()
            .as_ref()
                != Some(source)
        })
    {
        return fail(
            deps,
            run,
            &p.hb,
            IMPORT,
            "The approved source changed or predates full verification. Review a new plan.",
        )
        .await;
    }
    let writer = singularr_platform::placement::Placement {
        mode: placement_mode,
        id: uuid::Uuid::new_v4(),
        original: library_path,
        destination,
        staged: target.clone(),
        expected,
        output: output_content,
        folders: 0,
        link: false,
        method: None,
    };
    let root = &root.path;
    let act = NewAct {
        integration: ids.manager.clone(),
        kind: KIND.to_string(),
        action: IMPORT_FILE.to_string(),
        key: format!("handback:{}:import:{}", run.id, uuid::Uuid::new_v4()),
        ask: None,
        open_key: Some(format!("import-file:{}:{}", ids.manager, ids.title)),
        request: json!({
            "run": run.id, "title": ids.title, "kind": ids.kind.label(), "file": entry,
            "phase":"place", "writer": writer,
            "mode": mode.as_str(), "name": file, "size": size, "fingerprint": print.fingerprint,
            "root": root, "folder": run.run_folder, "manager_name": ids.name,
            "title_id": run.title_id, "flow": run.flow_key, "flow_name": run.flow_name,
        }),
        subject: run.title_id.map(|t| ("title".to_string(), t.to_string())),
        actor: run
            .requested_by
            .clone()
            .unwrap_or_else(|| "sync".to_string()),
        caused_by: None,
    };
    let mut tx = deps.journal.begin(&deps.pool).await.map_err(db)?;
    match deps.outbox().enqueue(&mut tx, act).await {
        // Another run's import into the title is on its way: the next pass asks again.
        Ok(Enqueued::Open(_)) => {}
        Ok(enqueued) => {
            let a = enqueued.act().id;
            p.hb.import = Some(json!({"act": a, "mode": mode.as_str()}));
            store::set_run_act(tx.conn(), &run.id, Some(a))
                .await
                .map_err(db)?;
        }
        // Another import into the title is on its way: the next pass asks again.
        Err(EnqueueError::Mismatch(_)) => {}
        Err(EnqueueError::Db(e)) => return Err(db(e)),
    }
    store::set_handback(tx.conn(), &run.id, &p.hb.value())
        .await
        .map_err(db)?;
    store::note_run(tx.conn(), &run.id, None)
        .await
        .map_err(db)?;
    tx.commit().await.map_err(db)?;
    Ok(true)
}

/// The profile to set after the import, when the flow says so and the manager is Radarr.
fn after_profile(plan: &Plan, ids: &Ids) -> Option<String> {
    (ids.kind == Kind::Movie)
        .then(|| plan.output.after.first())
        .flatten()
        .map(|a| a.profile.clone())
}

/// Queue a title-scoped rescan after the writer's durable receipt.
async fn queue_rescan(
    deps: &RunsDeps,
    run: &Run,
    hb: &mut Handback,
    writer_act: i64,
) -> Result<bool, String> {
    let Some(prior) = outbox::act(&deps.pool, writer_act).await.map_err(db)? else {
        return Err("Missing placement receipt".into());
    };
    if prior.state != CONFIRMED
        || prior.request["run"].as_str() != Some(run.id.as_str())
        || prior.request["phase"] != "place"
    {
        return Err("Invalid placement receipt".into());
    }
    let mut request = prior.request.clone();
    request["phase"] = json!("rescan");
    let act = NewAct {
        integration: prior.integration,
        kind: KIND.into(),
        action: IMPORT_FILE.into(),
        key: format!(
            "handback:{}:rescan:{writer_act}:{}",
            run.id,
            uuid::Uuid::new_v4()
        ),
        ask: None,
        open_key: prior.open_key,
        subject: run.title_id.map(|t| ("title".into(), t.to_string())),
        actor: prior.actor,
        caused_by: None,
        request,
    };
    let mut tx = deps.journal.begin(&deps.pool).await.map_err(db)?;
    let current = store::run_for_update(tx.conn(), &run.id)
        .await
        .map_err(db)?;
    if !current.is_some_and(|r| r.state == HANDING_BACK && r.act_id.is_none()) {
        return Ok(false);
    }
    let enqueued = match deps.outbox().enqueue(&mut tx, act).await {
        Ok(Enqueued::Open(_)) | Err(EnqueueError::Mismatch(_)) => return Ok(false),
        Ok(value) => value,
        Err(EnqueueError::Db(e)) => return Err(db(e)),
    };
    let id = enqueued.act().id;
    hb.import = Some(json!({"act":id,"mode":"rescan"}));
    store::set_run_act(tx.conn(), &run.id, Some(id))
        .await
        .map_err(db)?;
    store::set_handback(tx.conn(), &run.id, &hb.value())
        .await
        .map_err(db)?;
    store::note_run(
        tx.conn(),
        &run.id,
        Some("Waiting for the manager to rescan the placed file"),
    )
    .await
    .map_err(db)?;
    tx.commit().await.map(|_| true).map_err(db)
}

/// The profile change's act, in the caller's transaction.
fn edit_act(run: &Run, ids: &Ids, profile: &str, root: Option<&str>) -> NewAct {
    NewAct {
        integration: ids.manager.clone(),
        kind: KIND.to_string(),
        action: EDIT.to_string(),
        key: format!("handback:{}:edit:{}", run.id, uuid::Uuid::new_v4()),
        ask: None,
        open_key: Some(format!("edit:{}:{}", ids.manager, ids.title)),
        request: json!({
            "run": run.id, "movie": ids.title, "profile": profile, "root": root,
            "manager_name": ids.name, "title_id": run.title_id, "flow": run.flow_key,
            "flow_name": run.flow_name,
        }),
        subject: run.title_id.map(|t| ("title".to_string(), t.to_string())),
        actor: run
            .requested_by
            .clone()
            .unwrap_or_else(|| "sync".to_string()),
        caused_by: None,
    }
}

/// After a confirmed import: the profile change when the flow asks for one, else the close. A
/// cancel asked meanwhile stops neither (the import went through), but a profile change that
/// cannot go, for want of write access, is not waited for then: the run closes imported, the
/// cancel noted.
async fn after_import(
    deps: &RunsDeps,
    run: &Run,
    p: &mut Papers,
    ids: &Ids,
) -> Result<bool, String> {
    let pending = after_profile(&p.plan, ids).filter(|_| {
        !p.hb
            .after
            .as_ref()
            .is_some_and(|a| a["done"] == json!(true))
    });
    let canceled = run.cancel_asked_at.is_some();
    let held = pending.is_some() && !deps.engines.access.allows(&ids.manager, EDIT);
    let Some(profile) = pending.filter(|_| !(held && canceled)) else {
        let mut tx = deps.journal.begin(&deps.pool).await.map_err(db)?;
        store::set_handback(tx.conn(), &run.id, &p.hb.value())
            .await
            .map_err(db)?;
        close_in(&mut tx, run, IMPORTED, &p.hb, Some(&p.plan))
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)?;
        return Ok(true);
    };
    // The profile's root folder, as the controller file names it.
    let root = deps
        .controller()
        .await
        .and_then(|c| c.profile_roots.get(&profile).cloned());
    if held {
        save(
            deps,
            run,
            &p.hb,
            Some(format!("Needs write access to {}", ids.name)),
        )
        .await?;
        return Ok(false);
    }
    let mut tx = deps.journal.begin(&deps.pool).await.map_err(db)?;
    match deps
        .outbox()
        .enqueue(&mut tx, edit_act(run, ids, &profile, root.as_deref()))
        .await
    {
        // Another change of the movie is on its way: the next pass asks again.
        Ok(Enqueued::Open(_)) => {}
        Ok(enqueued) => {
            let a = enqueued.act().id;
            p.hb.after = Some(json!({"act": a, "profile": profile, "root": root, "done": false}));
            store::set_run_act(tx.conn(), &run.id, Some(a))
                .await
                .map_err(db)?;
        }
        Err(EnqueueError::Mismatch(_)) => {}
        Err(EnqueueError::Db(e)) => return Err(db(e)),
    }
    store::set_handback(tx.conn(), &run.id, &p.hb.value())
        .await
        .map_err(db)?;
    // A cancel asked: the run says so while its profile change goes.
    store::note_run(tx.conn(), &run.id, canceled.then_some(CANCEL_NOTE))
        .await
        .map_err(db)?;
    tx.commit().await.map_err(db)?;
    Ok(true)
}

/// The facts of a hand-back's closing event: the sizes, the times, the Tdarr jobs its steps ran
/// in, the name the output went under, the name the manager gave the file, the group, the
/// identity check's verdict, where a refused run keeps its output.
fn closing(run: &Run, hb: &Handback, plan: Option<&Plan>, jobs: &[String]) -> Value {
    let file = hb.imported().or(hb.placed.as_ref());
    let naming = hb
        .naming
        .as_ref()
        .or_else(|| plan.and_then(|p| p.output.naming.as_ref()));
    let planned = naming
        .map(|n| n.name.clone())
        .filter(|n| !n.is_empty())
        .or_else(|| plan.and_then(|p| p.output.name.clone()));
    let group = match naming {
        Some(n) => n.group.clone(),
        None => plan.and_then(|p| p.output.group.clone()),
    };
    json!({
        "source_size": run.source_size,
        "output_size": run.output_size,
        "imported_size": file.and_then(|f| f["size"].as_i64()),
        "planned_name": planned,
        "imported_name": file.and_then(|f| f["name"].as_str().or(f["path"].as_str().map(file_name))),
        "group": group,
        "identity": hb.identity.as_ref().map(|i| i.verdict.clone()),
        "kept": hb.kept,
        "withdrawn": hb.output.as_ref().and_then(|o| o.get("withdrawn")),
        "handed_at": run.handed_at,
        "took": run.finished_at.map(|f| (f - run.created_at).num_seconds()),
        "jobs": jobs,
    })
}

/// Close a run that handed back, in the caller's transaction: imported or placed, its closing
/// event, and the sweep told to remove its folder and Tdarr's record now. An import that went
/// through closes imported whatever cancel was asked meanwhile: the cancel is noted on the run.
async fn close_in(
    tx: &mut JournalTx,
    run: &Run,
    to: &str,
    hb: &Handback,
    plan: Option<&Plan>,
) -> Result<(), sqlx::Error> {
    let asked = store::run_for_update(tx.conn(), &run.id)
        .await?
        .is_some_and(|r| r.cancel_asked_at.is_some());
    let note = (asked && to == IMPORTED).then_some(CANCEL_NOTE);
    if let Some(c) = store::move_run(tx.conn(), &run.id, &[HANDING_BACK], to, note).await? {
        let jobs = store::run_jobs(tx.conn(), &run.id).await?;
        tx.append_one(run_event(CLOSED, &c, "sync", closing(&c, hb, plan, &jobs)))
            .await?;
        store::sweep_soon(tx.conn(), &run.id).await?;
    }
    Ok(())
}

/// Refuse a run, in the caller's transaction: nothing imported, its folder kept with the output
/// as a failed run's is (the sweep keeps it for the keep period), the closing event to the
/// notification channels.
async fn refused_in(
    tx: &mut JournalTx,
    run: &Run,
    hb: &mut Handback,
    plan: Option<&Plan>,
    why: &str,
) -> Result<(), sqlx::Error> {
    refused_as(tx, run, hb, plan, IDENTITY, why).await
}

/// Refuse a run with its class, in the caller's transaction.
async fn refused_as(
    tx: &mut JournalTx,
    run: &Run,
    hb: &mut Handback,
    plan: Option<&Plan>,
    class: &str,
    why: &str,
) -> Result<(), sqlx::Error> {
    if hb.kept.is_none() {
        let output = hb.output.as_ref().and_then(|o| o["path"].as_str());
        hb.kept = Some(json!({"folder": run.run_folder, "output": output}));
    }
    store::set_handback(tx.conn(), &run.id, &hb.value()).await?;
    if let Some(r) = store::refuse_run(tx.conn(), &run.id, class, why).await? {
        let jobs = store::run_jobs(tx.conn(), &run.id).await?;
        tx.append_one(run_event(CLOSED, &r, "sync", closing(&r, hb, plan, &jobs)))
            .await?;
    }
    Ok(())
}

/// The class of a run that needs a new plan: what it would place cannot be placed as planned, and
/// a retry would meet the same recorded plan.
pub const PLAN: &str = "plan";

/// A run refused for a new plan: nothing placed, the run refused with why, its folder with the
/// output kept.
async fn new_plan(deps: &RunsDeps, run: &Run, p: &mut Papers, why: &str) -> Result<bool, String> {
    let mut tx = deps.journal.begin(&deps.pool).await.map_err(db)?;
    refused_as(&mut tx, run, &mut p.hb, Some(&p.plan), PLAN, why)
        .await
        .map_err(db)?;
    tx.commit().await.map_err(db)?;
    Ok(true)
}

/// A run its identity check refused: nothing imported, the run refused with why, its folder with
/// the output kept.
async fn refuse(
    deps: &RunsDeps,
    run: &Run,
    p: &mut Papers,
    output: Option<&Path>,
    why: &str,
) -> Result<bool, String> {
    p.hb.kept = Some(json!({
        "folder": run.run_folder,
        "output": output.map(|o| o.to_string_lossy().into_owned()),
    }));
    let mut tx = deps.journal.begin(&deps.pool).await.map_err(db)?;
    refused_in(&mut tx, run, &mut p.hb, Some(&p.plan), why)
        .await
        .map_err(db)?;
    tx.commit().await.map_err(db)?;
    Ok(true)
}

/// A run whose act's reads are over without an answer (a busy manager, or unseen): the act read
/// once more, as each read reads it (an import's command, then the title's files). It settles when
/// the output shows, the command failed, or it ran with nothing imported; its settlement moves the
/// run.
async fn read_again(deps: &RunsDeps, run: &Run, act_id: i64) -> Result<bool, String> {
    let Some(act) = outbox::act(&deps.pool, act_id).await.map_err(db)? else {
        return Ok(false);
    };
    // An earlier hand-back's import is read at every pass, sent or unknown: it is withdrawn at
    // the first pass after the upgrade, not at the end of its reads.
    let earlier = act.action == IMPORT_FILE && act.request.get("phase").is_none();
    if !(ACTIONS.contains(&act.action.as_str()) || is_recording(&act) || is_processed(&act))
        || !(act.state == outbox::UNKNOWN || (earlier && act.state == outbox::SENT))
        || act.request["run"].as_str() != Some(run.id.as_str())
    {
        return Ok(false);
    }
    deps.outbox()
        .confirm(act.id, act.attempts, outbox::READS)
        .await?;
    let after = outbox::act(&deps.pool, act_id).await.map_err(db)?;
    Ok(after.is_some_and(|a| a.state != outbox::UNKNOWN))
}

// Earlier imports ----------------------------------------------------------------------------------

/// The imports an earlier hand-back sent as the manager's manual import, found by the run's own id
/// (an earlier Retry emptied the record's reference): once per run, after the upgrade, none of
/// them may land. One that settled failed while its command could still wait in the manager's
/// queue (it failed an import whose title changed meanwhile) has its command read, and one queued
/// or no longer reported has its output taken off the path it names (`withdraw`). One still open
/// is the hand-back's reads' (`earlier_import`): the run's own act at its pass, any other here. A
/// command that runs, a manager that does not answer or an act still open is read again at a
/// later pass, after the other runs.
async fn withdraw_settled_earlier(deps: &RunsDeps) -> Result<(), String> {
    for id in store::unchecked_imports(&deps.pool, 20).await.map_err(db)? {
        let Some(run) = store::one(&deps.pool, &id).await.map_err(db)? else {
            continue;
        };
        let mut outcomes = Map::new();
        let mut withdrawn = Vec::new();
        let mut done = true;
        for act_id in store::earlier_imports_of(&deps.pool, &id)
            .await
            .map_err(db)?
        {
            let Some(act) = outbox::act(&deps.pool, act_id).await.map_err(db)? else {
                continue;
            };
            let outcome = if act.action != IMPORT_FILE || act.request.get("phase").is_some() {
                "not_earlier"
            } else if act.state == CONFIRMED {
                // Its command ran: the title's file was the output.
                "imported"
            } else if act.state == CANCELLED {
                // Never at the manager.
                "cancelled"
            } else if act.state != FAILED {
                // Open: read now, unless it is the run's own act, which its hand-back reads. The
                // read withdraws it, and the next pass finds it settled.
                if run.act_id != Some(act.id)
                    && (act.state == outbox::SENT || act.state == outbox::UNKNOWN)
                {
                    deps.outbox()
                        .confirm(act.id, act.attempts, outbox::READS)
                        .await?;
                }
                done = false;
                continue;
            } else {
                let Some(engine) = deps.engines.arr(&act.integration).cloned() else {
                    done = false;
                    continue;
                };
                let command = match act.result.as_ref().and_then(|r| r["command"].as_i64()) {
                    Some(c) => match engine.command(c).await {
                        Ok(c) => c,
                        Err(_) => {
                            done = false;
                            continue;
                        }
                    },
                    None => None,
                };
                match &command {
                    Some(c) if c.failed() || c.completed() || c.status == "cancelled" => "ended",
                    Some(c) if c.status != "queued" => {
                        // It runs: it may be writing now. Read again at a later pass.
                        done = false;
                        continue;
                    }
                    _ => match (
                        act.request["file"]["path"].as_str(),
                        OutputPrint::of(&act.request),
                    ) {
                        (Some(path), Some(print)) => {
                            if !withdraw(&deps.pool, &run, path, &print).await? {
                                done = false;
                                continue;
                            }
                            withdrawn.push(path.to_string());
                            "withdrawn"
                        }
                        _ => "no_path",
                    },
                }
            };
            outcomes.insert(act_id.to_string(), json!(outcome));
        }
        let mut tx = deps.journal.begin(&deps.pool).await.map_err(db)?;
        let Some(run) = store::run_for_update(tx.conn(), &id).await.map_err(db)? else {
            continue;
        };
        let Some(p) = store::papers_in(tx.conn(), &id).await.map_err(db)? else {
            continue;
        };
        let mut now = Handback::of(p.handback.as_ref());
        if done {
            now.earlier = Some(json!({"at": Utc::now(), "acts": outcomes}));
        } else {
            now.earlier_tried = Some(Utc::now());
        }
        store::set_handback(tx.conn(), &id, &now.value())
            .await
            .map_err(db)?;
        if !withdrawn.is_empty() {
            tx.append_one(run_event(
                CHANGED,
                &run,
                "sync",
                json!({"withdrawn": withdrawn}),
            ))
            .await
            .map_err(db)?;
        }
        tx.commit().await.map_err(db)?;
    }
    Ok(())
}

// Retained originals ----------------------------------------------------------------------------

/// How long the placement worker keeps the original a placement displaced, counted from the
/// close of a run whose replacement the manager confirmed. 0: kept until the owner sets a time.
pub const KEEP_ORIGINALS: &str = "jobs.processing.keepOriginals";

/// Release the originals the placement worker keeps for runs that closed imported or placed, once
/// the owner's retention passed since the close, the longest unasked first. The manager's title
/// must still have a file at the path the run confirmed, and the worker releases a placement only
/// while the installed file is still the one its receipt recorded. A folder move's original is
/// never released: the title's folder holds no file after the move. Each release is recorded on
/// the run's hand-back with the bytes freed. One that cannot be (the library file changed, the
/// title has no file there, the worker has no record of the placement, the record is incomplete)
/// is recorded with why and not asked again: its files stay for a person. A worker or a manager
/// that does not answer is asked again after the others (`release_tried`). Answers how many were
/// released.
pub async fn release_retained(deps: &RunsDeps) -> Result<usize, String> {
    let keep = deps
        .settings
        .value(KEEP_ORIGINALS)
        .as_u64()
        .unwrap_or(0)
        .min(315_360_000);
    let Some(socket) = deps.engines.placement_socket.clone().filter(|_| keep > 0) else {
        return Ok(0);
    };
    let before = Utc::now() - chrono::Duration::seconds(keep as i64);
    let mut released = 0;
    for (id, act_id) in store::retained_originals(&deps.pool, before, 20)
        .await
        .map_err(db)?
    {
        let outcome = release_one(deps, &socket, &id, act_id).await?;
        let record = match &outcome {
            Release::Done(bytes) => Some(json!({"at": Utc::now(), "bytes": bytes})),
            Release::Held(why) => Some(json!({"at": Utc::now(), "held": why})),
            Release::Again(why) => {
                tracing::warn!(run = %id, error = %why, "a retained original was not released");
                None
            }
        };
        let mut tx = deps.journal.begin(&deps.pool).await.map_err(db)?;
        let Some(run) = store::run_for_update(tx.conn(), &id).await.map_err(db)? else {
            continue;
        };
        let Some(p) = store::papers_in(tx.conn(), &id).await.map_err(db)? else {
            continue;
        };
        let mut hb = Handback::of(p.handback.as_ref());
        if hb.released.is_some() {
            continue;
        }
        match record {
            Some(record) => {
                if matches!(outcome, Release::Done(_)) {
                    released += 1;
                }
                hb.released = Some(record.clone());
                tx.append_one(run_event(
                    CHANGED,
                    &run,
                    "sync",
                    json!({"released": record}),
                ))
                .await
                .map_err(db)?;
            }
            None => hb.release_tried = Some(Utc::now()),
        }
        store::set_handback(tx.conn(), &id, &hb.value())
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)?;
    }
    Ok(released)
}

/// What became of one release.
enum Release {
    /// Released: the bytes the worker freed.
    Done(u64),
    /// Not released, and not asked again: why.
    Held(String),
    /// Not released now: asked again after the others.
    Again(String),
}

/// One run's release: its placement act, the manager's file at the confirmed path, the worker.
async fn release_one(
    deps: &RunsDeps,
    socket: &Path,
    id: &str,
    act_id: i64,
) -> Result<Release, String> {
    const INCOMPLETE: &str = "The placement record is incomplete";
    let Some(act) = outbox::act(&deps.pool, act_id).await.map_err(db)? else {
        return Ok(Release::Held(INCOMPLETE.into()));
    };
    let Ok(placement) = serde_json::from_value::<singularr_platform::placement::Placement>(
        act.request["writer"].clone(),
    ) else {
        return Ok(Release::Held(INCOMPLETE.into()));
    };
    if act.state != CONFIRMED
        || act.request["phase"] != "place"
        || act.request["run"].as_str() != Some(id)
    {
        return Ok(Release::Held(INCOMPLETE.into()));
    }
    if is_processed(&act) {
        return Ok(Release::Held(
            "The library decides how long this original is kept".into(),
        ));
    }
    if is_recording(&act) {
        return Ok(Release::Held(
            "A recording keeps its original for recovery".into(),
        ));
    }
    if placement.mode == singularr_platform::placement::Destination::MoveToFolder {
        return Ok(Release::Held("A folder move keeps its original".into()));
    }
    // The manager's title still has a file at the path the run confirmed.
    let Some(p) = store::papers(&deps.pool, id).await.map_err(db)? else {
        return Ok(Release::Held(INCOMPLETE.into()));
    };
    let hb = Handback::of(p.handback.as_ref());
    let confirmed = hb
        .imported()
        .or(hb.placed.as_ref())
        .and_then(|f| f["path"].as_str())
        .map(str::to_string);
    let ids = p.plan.as_ref().map(frame_of).as_ref().and_then(Ids::of);
    let (Some(confirmed), Some(ids)) = (confirmed, ids) else {
        return Ok(Release::Held(INCOMPLETE.into()));
    };
    let Some(engine) = deps.engines.arr(&ids.manager).cloned() else {
        return Ok(Release::Again(format!("{} is not configured", ids.name)));
    };
    match current_files(&engine, &ids).await {
        Ok(Some(records))
            if records
                .iter()
                .any(|r| r["path"].as_str() == Some(confirmed.as_str())) => {}
        Ok(_) => {
            return Ok(Release::Held(format!(
                "{} has no file of the title at the placed path",
                ids.name
            )));
        }
        Err(e) => return Ok(Release::Again(e)),
    }
    let at = socket.to_path_buf();
    let answer = tokio::task::spawn_blocking(move || release_call(&at, &placement))
        .await
        .map_err(|e| e.to_string())?;
    Ok(match answer {
        Ok(bytes) => Release::Done(bytes),
        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => Release::Held(e.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotConnected => {
            Release::Held("The placement worker has no record of this placement".into())
        }
        Err(e) => Release::Again(e.to_string()),
    })
}

#[cfg(target_os = "linux")]
fn release_call(
    socket: &Path,
    placement: &singularr_platform::placement::Placement,
) -> std::io::Result<u64> {
    singularr_platform::placement::socket::release(socket, placement, None)
}

#[cfg(not(target_os = "linux"))]
fn release_call(
    _socket: &Path,
    _placement: &singularr_platform::placement::Placement,
) -> std::io::Result<u64> {
    Err(std::io::Error::other(
        "Library placement requires a Linux worker socket",
    ))
}

// Retry -----------------------------------------------------------------------------------------

/// Hand a run whose hand-back failed back again, without a new encode: the identity check and the
/// import again (`import`, `confirm`), the output's verification and all after it (`verify`), or
/// the profile change alone once the import was confirmed (`after`). Refused while the action it
/// needs is read-only.
pub async fn retry(deps: &RunsDeps, run: &Run, actor: &str) -> Result<Run, runs::RetryError> {
    let papers = store::papers(&deps.pool, &run.id).await?;
    let mut hb = Handback::of(papers.as_ref().and_then(|p| p.handback.as_ref()));
    let frame = papers
        .as_ref()
        .and_then(|p| p.plan.as_ref())
        .map(frame_of)
        .unwrap_or(Value::Null);
    let needs = match run.failure.as_deref() {
        Some(AFTER) => Some(EDIT),
        Some(IMPORT | VERIFY) => Some(IMPORT_FILE),
        _ => None,
    };
    if let (Some(action), Some(ids)) = (needs, Ids::of(&frame))
        && !deps.engines.access.allows(&ids.manager, action)
    {
        return Err(runs::Refused::ReadOnly(format!("Needs write access to {}", ids.name)).into());
    }
    if needs.is_some()
        && LibraryFile::of(&frame).is_some()
        && let Some(why) = not_allowed(&deps.engines)
    {
        return Err(runs::Refused::ReadOnly(why.to_string()).into());
    }
    // The output a failed verification kept goes on to its place if it passes now.
    if run.failure.as_deref() == Some(VERIFY) {
        hb.kept = None;
    }
    match run.failure.as_deref() {
        Some(AFTER) => hb.after = None,
        _ => {
            if let Some(prior) = hb.import.take().and_then(|i| i["act"].as_i64())
                && !hb.previous_imports.contains(&prior)
            {
                hb.previous_imports.push(prior);
            }
            hb.identity = None;
        }
    }
    hb.since = Some(Utc::now());
    let mut tx = deps.journal.begin(&deps.pool).await?;
    let again = match store::hand_back_again(tx.conn(), &run.id, actor).await {
        Ok(Some(r)) => r,
        Ok(None) => {
            return Err(
                runs::Refused::NotNow("Only a failed run can be retried".to_string()).into(),
            );
        }
        Err(e)
            if e.as_database_error()
                .and_then(|d| d.code())
                .is_some_and(|c| c == "23505") =>
        {
            return Err(runs::Refused::NotNow("The file has an open run".to_string()).into());
        }
        Err(e) => return Err(e.into()),
    };
    runs::finish_retry(&mut tx, deps, &again).await?;
    store::set_handback(tx.conn(), &run.id, &hb.value()).await?;
    tx.append_one(run_event(CHANGED, &again, actor, json!({"retry": true})))
        .await?;
    tx.commit().await?;
    Ok(store::one(&deps.pool, &run.id).await?.unwrap_or(again))
}

// The acts' delivery --------------------------------------------------------------------------

/// The hand-back's acts: the delivery of `import-file` and `edit`.
pub struct HandbackActs {
    pool: PgPool,
    engines: Arc<EngineSet>,
    /// The integrations' sync runs. Off, no act goes out.
    sync: bool,
}

/// This outbox with the hand-back's acts.
pub fn with(outbox: Outbox, pool: &PgPool, engines: &Arc<EngineSet>, sync: bool) -> Outbox {
    let delivery: Arc<dyn Deliver> = Arc::new(HandbackActs {
        pool: pool.clone(),
        engines: engines.clone(),
        sync,
    });
    use crate::engines::access::{
        EXPORT_RECORDING, PLACEMENT, REPLACE_PROCESSED, REPLACE_RECORDING,
    };
    let outbox = outbox
        .deliver(PLACEMENT, REPLACE_PROCESSED, delivery.clone())
        .deliver(PLACEMENT, EXPORT_RECORDING, delivery.clone())
        .deliver(PLACEMENT, REPLACE_RECORDING, delivery.clone());
    ACTIONS.iter().fold(outbox, |outbox, action| {
        outbox.deliver(KIND, action, delivery.clone())
    })
}

fn no(error: &str, class: &str) -> Delivered {
    Delivered::No {
        error: error.to_string(),
        class: class.to_string(),
        result: None,
    }
}

/// The class of an act whose run or bounds no longer hold: nothing went out.
pub const OUT_OF_BOUNDS: &str = "outside";

impl HandbackActs {
    /// The run an act names, held to its bounds: open, handing back, this act its own, and for an
    /// import no cancel asked (a cancel asked sends no import). A profile change follows an import
    /// that went through, so a cancel does not stop it.
    async fn run_of(&self, act: &Act) -> Result<Run, Delivered> {
        let id = act.request["run"].as_str().unwrap_or_default();
        match store::one(&self.pool, id).await {
            Ok(Some(r)) if r.controller && r.state == HANDING_BACK && r.act_id == Some(act.id) => {
                if r.cancel_asked_at.is_some()
                    && act.action != EDIT
                    && act.request["phase"] != "rescan"
                {
                    Err(no("Canceled", CANCELLED))
                } else {
                    Ok(r)
                }
            }
            Ok(_) => Err(no("The run moved on", OUT_OF_BOUNDS)),
            Err(e) => Err(no(&e.to_string(), "error")),
        }
    }

    /// The identity check again, for an import on its way: the run's papers, the output as the
    /// act names it. A verdict that no longer passes is recorded on the run's hand-back, for the
    /// act's settlement.
    async fn check_again(
        &self,
        engine: &Arc<dyn LibraryEngine>,
        act: &Act,
        media_run: &Run,
    ) -> Result<Identity, String> {
        let run = media_run.id.as_str();
        let Some(p) = store::papers(&self.pool, run).await.map_err(db)? else {
            return Err("the run has no papers".to_string());
        };
        let frame = p.plan.as_ref().map(frame_of).unwrap_or(Value::Null);
        let source = p
            .run_json
            .as_ref()
            .and_then(|r| r.get("source"))
            .cloned()
            .unwrap_or(Value::Null);
        let print = OutputPrint::of(&act.request);
        let mut checked = identity(engine, &frame, &source, None).await?;
        let mut hb = Handback::of(p.handback.as_ref());
        recover_missing(
            &self.pool,
            engine,
            media_run,
            &frame,
            print.as_ref(),
            &hb,
            &mut checked,
        )
        .await?;
        if !checked.passes() {
            hb.identity = Some(checked.clone());
            let mut conn = self.pool.acquire().await.map_err(db)?;
            store::set_handback(&mut conn, run, &hb.value())
                .await
                .map_err(db)?;
        }
        Ok(checked)
    }

    /// An import held to its bounds: one path in the run's folder under a queue root, the title
    /// and the episodes of the run; the title's file still the run's source, checked right before
    /// it goes. The writer also checks the whole approved input and output.
    async fn check_placement(
        &self,
        engine: &Arc<dyn LibraryEngine>,
        act: &Act,
    ) -> Result<(), Delivered> {
        let run = self.run_of(act).await?;
        let r = &act.request;
        let file = r["file"].clone();
        let path = file["path"].as_str().unwrap_or_default();
        let folder = run.run_folder.as_deref().unwrap_or_default();
        let root = r["root"].as_str().unwrap_or_default();
        if !lies_in(path, folder) || !lies_in(folder, root) || !owned_run_folder(&run, root) {
            return Err(no("Outside the run folder", OUT_OF_BOUNDS));
        }
        let plan = store::papers(&self.pool, &run.id)
            .await
            .map_err(|e| no(&e.to_string(), "error"))?
            .and_then(|p| p.plan)
            .unwrap_or(Value::Null);
        let ids = Ids::of(&frame_of(&plan)).ok_or_else(|| no("No title", OUT_OF_BOUNDS))?;
        let own = match ids.kind {
            Kind::Movie => file["movieId"].as_i64() == Some(ids.title),
            Kind::Episode => {
                let mut sent: Vec<i64> = file["episodeIds"]
                    .as_array()
                    .map(|a| a.iter().filter_map(Value::as_i64).collect())
                    .unwrap_or_default();
                sent.sort_unstable();
                let mut wanted = ids.episode_ids.clone();
                wanted.sort_unstable();
                file["seriesId"].as_i64() == Some(ids.title)
                    && !sent.is_empty()
                    && if wanted.is_empty() {
                        sent.len() == ids.episodes.len()
                    } else {
                        sent == wanted
                    }
            }
        };
        if !own || act.integration != ids.manager {
            return Err(no("Not the run's title", OUT_OF_BOUNDS));
        }
        let checked = self
            .check_again(engine, act, &run)
            .await
            .map_err(|e| no(&e, super::worker_acts::UNREACHABLE))?;
        if !checked.passes() {
            return Err(no(&checked.detail, REFUSED));
        }
        let Some(expected) = OutputPrint::of(r) else {
            return Err(no("Missing output identity", REFUSED));
        };
        let Some((output, size)) = output_at(&run, path) else {
            return Err(no("Output unavailable", REFUSED));
        };
        if size != expected.size || print_of(&output, size).await.ok() != Some(expected) {
            return Err(no("Output changed before import", REFUSED));
        }
        let placement: singularr_platform::placement::Placement =
            serde_json::from_value(r["writer"].clone())
                .map_err(|_| no("Invalid placement intent", REFUSED))?;
        let current = if checked.verdict == "recover_missing" && placement.expected.is_none() {
            run.source_path.as_deref()
        } else {
            checked.file.as_ref().and_then(|f| f["path"].as_str())
        };
        if current.map(Path::new) != Some(placement.original.as_path())
            || placement.staged != output
        {
            return Err(no(
                "Placement inputs no longer match the manager file",
                REFUSED,
            ));
        }
        Ok(())
    }

    async fn writer(
        &self,
        act: &Act,
        submit: bool,
    ) -> std::io::Result<Option<singularr_platform::placement::Receipt>> {
        use std::io::Error;
        let socket = self
            .engines
            .placement_socket
            .clone()
            .ok_or_else(|| Error::other("Connect the library placement worker"))?;
        let intent: singularr_platform::placement::Placement =
            serde_json::from_value(act.request["writer"].clone())?;
        #[cfg(target_os = "linux")]
        {
            tokio::task::spawn_blocking(move || {
                use singularr_platform::placement::socket as writer;
                let found = if submit {
                    Some(writer::submit(&socket, &intent)?)
                } else {
                    writer::receipt(&socket, &intent)?
                };
                if let Some(receipt) = &found
                    && (receipt.id != intent.id
                        || receipt.path != intent.destination
                        || receipt.output != intent.output)
                {
                    return Err(Error::other("Waiting for a matching placement receipt"));
                }
                Ok(found)
            })
            .await
            .map_err(Error::other)?
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (socket, intent, submit);
            Err(Error::other(
                "Library placement requires a Linux worker socket",
            ))
        }
    }

    /// Ask the worker to do an act's placement, and say what its answer means.
    async fn submit(&self, act: &Act) -> Delivered {
        match self.writer(act, true).await {
            Ok(Some(receipt)) => Delivered::Answered(json!({"writer":receipt})),
            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => no(&e.to_string(), REFUSED),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
                ) =>
            {
                no(
                    "The placement worker is offline. Reconnect it and retry.",
                    super::worker_acts::UNREACHABLE,
                )
            }
            Ok(None) | Err(_) => Delivered::Unknown {
                error: "Waiting for the placement worker receipt".into(),
                result: None,
            },
        }
    }

    /// The current movie record with only its quality profile changed.
    async fn edit_call(
        &self,
        engine: &Arc<dyn LibraryEngine>,
        act: &Act,
    ) -> Result<Option<(ManagerAct, Value)>, Delivered> {
        self.run_of(act).await?;
        let r = &act.request;
        let movie = r["movie"].as_i64().unwrap_or_default();
        let profile = r["profile"].as_str().unwrap_or_default();
        let unreachable = |e: EngineError| no(&e.to_string(), super::worker_acts::UNREACHABLE);
        let profiles = engine
            .profile_records()
            .await
            .map_err(unreachable)?
            .unwrap_or_default();
        let Some(pid) = profiles
            .iter()
            .find(|p| p["name"].as_str() == Some(profile))
            .and_then(|p| p["id"].as_i64())
        else {
            return Err(no(&format!("No quality profile {profile}"), REFUSED));
        };
        let Some(record) = engine.movie_record(movie).await.map_err(unreachable)? else {
            return Err(no("No such movie", REFUSED));
        };
        if record["id"].as_i64() != Some(movie) {
            return Err(no("Not the run's movie", OUT_OF_BOUNDS));
        }
        if record["qualityProfileId"].as_i64() == Some(pid) {
            return Ok(None);
        }
        let mut body = record;
        body["qualityProfileId"] = json!(pid);
        Ok(Some((
            ManagerAct::Edit {
                movie,
                record: body,
                move_files: false,
            },
            json!({"changes": {"qualityProfileId": pid}, "profile_id": pid, "move_files": false}),
        )))
    }

    /// A queued, unknown or unreported command may still write. A terminal receipt allows
    /// verifying the file for the requested movie or every requested episode.
    async fn imported(
        &self,
        engine: &Arc<dyn LibraryEngine>,
        act: &Act,
    ) -> Result<Confirmation, String> {
        if act.request.get("phase").is_none() {
            return self.earlier_import(engine, act).await;
        }
        let result = act.result.as_ref();
        let command = if let Some(id) = result.and_then(|r| r["command"].as_i64()) {
            let Some(c) = engine.command(id).await.map_err(|e| e.to_string())? else {
                return Ok(Confirmation::NotYet);
            };
            if c.failed() || c.status == "cancelled" {
                return Ok(Confirmation::Failed(
                    c.message.unwrap_or_else(|| format!("Import {}", c.status)),
                ));
            }
            if !c.completed() {
                return Ok(Confirmation::NotYet);
            }
            Some(c)
        } else if result.and_then(|r| r["sent"].as_bool()) == Some(false) {
            None
        } else if act.request["phase"] == "rescan" {
            return Ok(Confirmation::Absent);
        } else {
            return Ok(Confirmation::NotYet);
        };
        let Some(print) = OutputPrint::of(&act.request) else {
            return Ok(Confirmation::NotYet);
        };
        let run = act.request["run"]
            .as_str()
            .ok_or("Missing controller run")?;
        let frame = store::papers(&self.pool, run)
            .await
            .map_err(db)?
            .and_then(|papers| papers.plan)
            .map(|p| frame_of(&p))
            .ok_or("Missing controller plan")?;
        let ids = Ids::of(&frame).ok_or("Missing manager identity")?;
        if ids.manager != act.integration || Some(ids.title) != act.request["title"].as_i64() {
            return Ok(Confirmation::NotYet);
        }
        let Some(records) = current_files(engine, &ids).await? else {
            return Ok(Confirmation::NotYet);
        };
        if act.request["phase"] == "rescan" {
            let Some(receipt) = self.writer(act, false).await.map_err(|e| e.to_string())? else {
                return Ok(Confirmation::NotYet);
            };
            let mode = &act.request["writer"]["mode"];
            if mode == "copy_to_folder" || mode == "move_to_folder" {
                // Folder exports may be outside the manager's indexed title directory.
                // The terminal, title-scoped scan and writer receipt confirm the export.
                return Ok(Confirmation::Done(
                    json!({"file":{"path":receipt.path,"size":receipt.output.bytes},"by":"placement-worker"}),
                ));
            }
            // A completed rescan can still report the previous file at the
            // same path. Wait for its size as well before checking the bytes.
            if records.is_empty()
                || records.iter().any(|r| {
                    r["path"].as_str().map(Path::new) != Some(receipt.path.as_path())
                        || r["size"].as_i64() != Some(print.size)
                })
            {
                return Ok(Confirmation::NotYet);
            }
        }
        match confirmed_output(&records, &print).await {
            Ok(Some(r)) if act.request["phase"] == "rescan" => {
                // The rescan records the quality the file's name gives. A run settles once the
                // manager holds the quality the hand-back planned; until then it waits, with why.
                let want = &act.request["file"]["quality"];
                if quality_id(&r["quality"]) != quality_id(want) {
                    let note = format!(
                        "{} recorded {}. Planned: {}",
                        act.request["manager_name"]
                            .as_str()
                            .unwrap_or("The manager"),
                        quality_name(&r["quality"]).unwrap_or("no quality"),
                        quality_name(want).unwrap_or("the planned quality"),
                    );
                    let mut conn = self.pool.acquire().await.map_err(db)?;
                    store::note_run(&mut conn, run, Some(&note))
                        .await
                        .map_err(db)?;
                    return Ok(Confirmation::NotYet);
                }
                Ok(Confirmation::Done(json!({"file": file_view(r)})))
            }
            Ok(Some(r)) => Ok(Confirmation::Done(json!({"file": file_view(r)}))),
            Ok(None) => Ok(match command {
                Some(c) => Confirmation::Failed(
                    c.message
                        .filter(|m| !m.trim().eq_ignore_ascii_case("completed"))
                        .unwrap_or_else(|| "Nothing imported".to_string()),
                ),
                None => Confirmation::NotYet,
            }),
            Err(e) => {
                tracing::warn!(act = act.id, error = %e, "an imported file was not read");
                Ok(Confirmation::NotYet)
            }
        }
    }

    /// An import an earlier hand-back sent as the manager's manual import of a path in the run
    /// folder, still open after the upgrade. None of them may land: an import that waits in the
    /// manager's queue can run after an upgrade of the title arrived and replace it. It settles
    /// imported when the title's file is the output, failed when its command ended without it,
    /// and a command that runs is waited for (it may be writing now). Every other one, queued,
    /// not reported or never answered, is withdrawn: the output leaves the path the command names
    /// and a read confirms it (`withdraw`), the command is read again, and only then does the act
    /// fail. Its run is refused for a new plan (`act_settled`); a new encode is the cost.
    async fn earlier_import(
        &self,
        engine: &Arc<dyn LibraryEngine>,
        act: &Act,
    ) -> Result<Confirmation, String> {
        let Some(print) = OutputPrint::of(&act.request) else {
            return Ok(Confirmation::NotYet);
        };
        let id = act.request["run"]
            .as_str()
            .ok_or("Missing controller run")?;
        let (Some(run), Some(p)) = (
            store::one(&self.pool, id).await.map_err(db)?,
            store::papers(&self.pool, id).await.map_err(db)?,
        ) else {
            return Ok(Confirmation::NotYet);
        };
        let frame = p.plan.as_ref().map(frame_of).unwrap_or(Value::Null);
        let ids = Ids::of(&frame).ok_or("Missing manager identity")?;
        if ids.manager != act.integration || Some(ids.title) != act.request["title"].as_i64() {
            return Ok(Confirmation::NotYet);
        }
        let command_id = act.result.as_ref().and_then(|r| r["command"].as_i64());
        let command = match command_id {
            Some(c) => engine.command(c).await.map_err(|e| e.to_string())?,
            None => None,
        };
        if let Some(c) = &command {
            if c.failed() || c.status == "cancelled" {
                return Ok(Confirmation::Failed(
                    c.message
                        .clone()
                        .unwrap_or_else(|| format!("Import {}", c.status)),
                ));
            }
            if !c.completed() && c.status != "queued" {
                // It runs: it may be writing the title's file now.
                return Ok(Confirmation::NotYet);
            }
        }
        let Some(records) = current_files(engine, &ids).await? else {
            return Ok(Confirmation::NotYet);
        };
        match confirmed_output(&records, &print).await {
            Ok(Some(r)) => return Ok(Confirmation::Done(json!({"file": file_view(r)}))),
            Ok(None) => {}
            Err(e) => {
                tracing::warn!(act = act.id, error = %e, "an imported file was not read");
                return Ok(Confirmation::NotYet);
            }
        }
        if let Some(c) = command.as_ref().filter(|c| c.completed()) {
            return Ok(Confirmation::Failed(
                c.message
                    .clone()
                    .filter(|m| !m.trim().eq_ignore_ascii_case("completed"))
                    .unwrap_or_else(|| "Nothing imported".to_string()),
            ));
        }
        // Queued, not reported, or never answered: withdrawn, whatever the title holds now.
        let Some(path) = act.request["file"]["path"].as_str() else {
            return Ok(Confirmation::NotYet);
        };
        if !withdraw(&self.pool, &run, path, &print).await? {
            return Ok(Confirmation::NotYet);
        }
        // Read again: a command that started meanwhile may have opened the file before it left.
        if let Some(c) = command_id
            && engine
                .command(c)
                .await
                .map_err(|e| e.to_string())?
                .is_some_and(|c| c.status != "queued")
        {
            return Ok(Confirmation::NotYet);
        }
        Ok(Confirmation::Failed(WITHDRAWN.to_string()))
    }
}

/// Take the output off the path an earlier manual import names, in the run's folder: a second
/// name keeps its bytes, the named path goes, and a read confirms it is gone. The hand-back's
/// record follows the bytes, and remembers the path so that no later step names it again.
/// `false` when it is not confirmed.
async fn withdraw(
    pool: &PgPool,
    run: &Run,
    path: &str,
    print: &OutputPrint,
) -> Result<bool, String> {
    let Some(folder) = run.run_folder.as_deref() else {
        return Ok(false);
    };
    if !lies_in(path, folder) {
        return Ok(false);
    }
    let named = PathBuf::from(path);
    let kept = named.with_file_name(format!("{}{WITHDRAWN_SUFFIX}", file_name(path)));
    let (from, to) = (named.clone(), kept.clone());
    let gone = tokio::task::spawn_blocking(move || -> std::io::Result<bool> {
        use std::io::ErrorKind::{AlreadyExists, NotFound};
        match std::fs::symlink_metadata(&from) {
            Err(e) if e.kind() == NotFound => {}
            Err(e) => return Err(e),
            Ok(meta) if !meta.is_file() => return Ok(false),
            Ok(meta) => {
                match std::fs::hard_link(&from, &to) {
                    Ok(()) => {}
                    // An earlier withdrawal stopped between its two steps: the same file.
                    Err(e) if e.kind() == AlreadyExists => {
                        if !singularr_platform::placement::same_version(
                            &meta,
                            &std::fs::symlink_metadata(&to)?,
                        )? {
                            return Ok(false);
                        }
                    }
                    Err(e) => return Err(e),
                }
                std::fs::remove_file(&from)?;
            }
        }
        Ok(matches!(std::fs::symlink_metadata(&from), Err(e) if e.kind() == NotFound))
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())?;
    if !gone {
        return Ok(false);
    }
    let mut tx = pool.begin().await.map_err(db)?;
    store::run_for_update(&mut tx, &run.id).await.map_err(db)?;
    let Some(p) = store::papers_in(&mut tx, &run.id).await.map_err(db)? else {
        return Ok(false);
    };
    let mut hb = Handback::of(p.handback.as_ref());
    let output = hb.output.get_or_insert_with(|| {
        json!({"path": path, "name": file_name(path), "size": print.size,
               "fingerprint": print.fingerprint})
    });
    if output["path"].as_str() == Some(path) && kept.is_file() {
        output["path"] = json!(kept);
    }
    let mut withdrawn = output["withdrawn"].as_array().cloned().unwrap_or_default();
    if !withdrawn.iter().any(|w| w.as_str() == Some(path)) {
        withdrawn.push(json!(path));
    }
    output["withdrawn"] = Value::Array(withdrawn);
    store::set_handback(&mut tx, &run.id, &hb.value())
        .await
        .map_err(db)?;
    tx.commit().await.map_err(db)?;
    Ok(true)
}

impl HandbackActs {
    /// The change took place: the movie's record holds the profile and the path asked.
    async fn changed_movie(
        &self,
        engine: &Arc<dyn LibraryEngine>,
        act: &Act,
    ) -> Result<Confirmation, String> {
        let movie = act.request["movie"].as_i64().unwrap_or_default();
        let Some(record) = engine
            .movie_record(movie)
            .await
            .map_err(|e| e.to_string())?
        else {
            return Ok(Confirmation::Absent);
        };
        let changes = act
            .result
            .as_ref()
            .and_then(|r| r.get("changes"))
            .cloned()
            .unwrap_or(Value::Null);
        let holds = changes
            .as_object()
            .is_none_or(|c| c.iter().all(|(k, v)| record.get(k) == Some(v)));
        Ok(if holds {
            let mut result = json!({"profile": record["qualityProfileId"], "path": record["path"]});
            if let (Some(root), Some(path)) =
                (act.request["root"].as_str(), record["path"].as_str())
                && !lies_in(path, root.trim_end_matches('/'))
            {
                result["suggested_root"] = json!(root);
            }
            Confirmation::Done(result)
        } else {
            Confirmation::Absent
        })
    }
}

#[async_trait]
impl Deliver for HandbackActs {
    fn plan(&self, act: &Act) -> ActPlan {
        if act.action == EDIT {
            EDIT_PLAN
        } else if matches!(act.request["phase"].as_str(), Some("rescan" | "place")) {
            ActPlan {
                resend: Resend::WhenAbsent,
                ..IMPORT_PLAN
            }
        } else {
            IMPORT_PLAN
        }
    }

    fn held(&self, act: &Act) -> Option<Held> {
        // A recording checks the latest saved permission under the delivery lock.
        if !is_recording(act) && !self.engines.access.allows(&act.integration, &act.action) {
            return Some(Held::new("Read-only", ACCESS));
        }
        (!self.sync).then(|| Held::new(SYNC_IS_OFF, NO_SYNC))
    }

    /// A hand-back import is settled by its reads alone: the file's size and fingerprint on the
    /// title, or a command that ended. A person's word settles neither way.
    fn accepts_manual_confirmation(&self, act: &Act) -> bool {
        act.action != IMPORT_FILE && !is_recording(act) && !is_processed(act)
    }

    fn accepts_manual_failure(&self, act: &Act) -> bool {
        act.action != IMPORT_FILE && !is_recording(act) && !is_processed(act)
    }

    fn area(&self, act: &Act) -> crate::core::model::Area {
        crate::acquire::acts::area_of_act(&act.kind, &act.action)
    }

    /// A library's file changes under the grant every change of its files needs.
    fn need<'a>(&self, act: &'a Act) -> crate::core::model::Need<'a> {
        if is_processed(act) {
            LIBRARY_NEED
        } else {
            crate::core::model::Need::act(self.area(act), &act.integration, &act.action)
        }
    }

    /// A profile change waits for its own reads before a person settles it.
    fn settles_by_hand_while_checking(&self, _act: &Act) -> bool {
        false
    }

    async fn send(&self, act: &Act) -> Delivered {
        if is_recording(act) {
            return self.send_recording(act).await;
        }
        if is_processed(act) {
            return self.send_processed(act).await;
        }
        let Some(engine) = self.engines.arr(&act.integration).cloned() else {
            return no("Not configured", UNAVAILABLE);
        };
        let (call, extra) = if act.action == EDIT {
            match self.edit_call(&engine, act).await {
                Ok(Some((call, extra))) => (call, extra),
                // The selected profile is already active.
                Ok(None) => return Delivered::Answered(json!({"changes": {}, "sent": false})),
                Err(stop) => return stop,
            }
        } else if act.request["phase"] == "place" {
            if let Err(mut stop) = self.check_placement(&engine, act).await {
                if let Delivered::No { result, .. } = &mut stop {
                    *result = Some(json!({"writer_submitted": false}));
                }
                return stop;
            }
            return self.submit(act).await;
        } else if act.request["phase"] == "rescan" {
            if let Err(e) = self.run_of(act).await {
                return e;
            }
            if !matches!(self.writer(act, false).await, Ok(Some(_))) {
                return no("The placed file could not be verified", REFUSED);
            }
            let Some(title) = act.request["title"].as_i64().filter(|id| *id > 0) else {
                return no("Invalid rescan target", OUT_OF_BOUNDS);
            };
            let file = &act.request["file"];
            let call = if file["movieId"].as_i64() == Some(title) {
                ManagerAct::RescanMovie { movie: title }
            } else if file["seriesId"].as_i64() == Some(title) {
                ManagerAct::RescanSeries { series: title }
            } else {
                return no("The manager title changed", OUT_OF_BOUNDS);
            };
            (call, json!({}))
        } else {
            return no(EARLIER_NOT_SENT, REFUSED);
        };
        match engine.act(&call).await {
            Ok(ManagerActed::Done { command }) => {
                let mut answer = extra;
                answer["command"] = json!(command);
                Delivered::Answered(answer)
            }
            Ok(ManagerActed::NotOffered) => no("Not supported", super::worker_acts::NOT_OFFERED),
            Ok(ManagerActed::Refused(words)) if words.trim().is_empty() => no("Refused", REFUSED),
            Ok(ManagerActed::Refused(words)) => no(words.trim(), REFUSED),
            Err(EngineError::Outbound(OutboundError::NotAllowed { .. })) => no("Read-only", ACCESS),
            Err(e) if e.act_settled_no() => no(&e.to_string(), super::worker_acts::UNREACHABLE),
            Err(_) => Delivered::Unknown {
                error: NO_CLEAR_ANSWER.to_string(),
                result: Some(extra),
            },
        }
    }

    async fn confirm(&self, act: &Act) -> Result<Confirmation, String> {
        if act.request["phase"] == "place"
            && !act.result.as_ref().is_some_and(|r| r["sent"] == false)
        {
            return match self.writer(act, false).await {
                Ok(Some(written)) => Ok(Confirmation::Done(json!({"writer": written}))),
                Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                    Ok(Confirmation::Failed(e.to_string()))
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotConnected => Ok(Confirmation::Absent),
                Ok(None) | Err(_) => Ok(Confirmation::NotYet),
            };
        }
        let Some(engine) = self.engines.arr(&act.integration).cloned() else {
            return Err(format!("{} is not configured", act.integration));
        };
        if act.action == EDIT {
            self.changed_movie(&engine, act).await
        } else {
            self.imported(&engine, act).await
        }
    }

    fn words(&self, act: &Act) -> Map<String, Value> {
        let r = &act.request;
        let mut out = Map::new();
        for key in [
            "run",
            "title_id",
            "flow",
            "flow_name",
            "manager_name",
            "profile",
        ] {
            if let Some(v) = r.get(key).filter(|v| !v.is_null()) {
                out.insert(key.to_string(), v.clone());
            }
        }
        if !is_recording(act) {
            if let Some(n) = r["name"].as_str() {
                out.insert("file".to_string(), json!(n));
            }
            out.insert("manager".to_string(), json!(act.integration));
        }
        out.insert("label".to_string(), json!(label(act)));
        out
    }

    fn not_done(&self, act: &Act) -> String {
        if is_recording(act) || is_processed(act) {
            "Not placed"
        } else if act.action == EDIT {
            "Not changed"
        } else {
            "Not imported"
        }
        .to_string()
    }

    async fn changed(&self, tx: &mut JournalTx, act: &Act) -> Result<(), sqlx::Error> {
        act_settled(tx, act).await
    }
}

/// What an act does, as a label: `Import of <name>`, `Profile change to HD-1080p`.
pub fn label(act: &Act) -> String {
    if is_recording(act) {
        return if act.action == crate::engines::access::EXPORT_RECORDING {
            "Recording export".to_owned()
        } else {
            "Recording replacement".to_owned()
        };
    }
    let r = &act.request;
    if is_processed(act) {
        return format!("Replace {}", r["name"].as_str().unwrap_or("a file"));
    }
    if act.action == EDIT {
        format!(
            "Profile change to {}",
            r["profile"].as_str().unwrap_or("a profile")
        )
    } else {
        format!("Import of {}", r["name"].as_str().unwrap_or("a file"))
    }
}

/// Why an earlier hand-back's import act that failed leaves its run for a new plan: withdrawn
/// before it ran, or never sent. `None` for any other act, and for an import whose command
/// ended at the manager (its run may recover the file on Retry).
fn new_plan_after(act: &Act) -> Option<&'static str> {
    if act.action != IMPORT_FILE || act.request.get("phase").is_some() {
        return None;
    }
    match act.error.as_deref() {
        Some(WITHDRAWN) => Some(WITHDRAWN_NEW_PLAN),
        Some(EARLIER_NOT_SENT) => Some(EARLIER_NOT_SENT),
        _ => None,
    }
}

/// A hand-back act settled, in the transaction that settles it: an import confirmed records the
/// file and closes the run imported, or leaves the profile change to the next pass; a profile
/// change confirmed closes it; an import failed because the title's file changed while it waited
/// refuses the run; any other failure fails the run's hand-back for a retry. A cancel asked
/// before the import went through closes the run canceled once its act settled: nothing more goes
/// out. A cancel asked once it went through stops nothing: the profile change still goes, and the
/// run closes imported whatever that change's end, the cancel noted ([`CANCEL_NOTE`]).
pub async fn act_settled(tx: &mut JournalTx, act: &Act) -> Result<(), sqlx::Error> {
    let Some(id) = act.request["run"].as_str() else {
        return Ok(());
    };
    let Some(run) = store::run_for_update(tx.conn(), id).await? else {
        return Ok(());
    };
    if !run.controller || run.act_id != Some(act.id) || run.state != HANDING_BACK {
        return Ok(());
    }
    let confirmed = act.state == CONFIRMED;
    if !(confirmed || matches!(act.state.as_str(), FAILED | CANCELLED)) {
        return Ok(());
    }
    store::set_run_act(tx.conn(), id, None).await?;
    let Some(p) = store::papers_in(tx.conn(), id).await? else {
        return Ok(());
    };
    let mut hb = Handback::of(p.handback.as_ref());
    let plan: Option<Plan> = p.plan.clone().and_then(|v| serde_json::from_value(v).ok());
    if confirmed {
        let found = act
            .result
            .as_ref()
            .and_then(|r| r.get("confirmed"))
            .cloned()
            .unwrap_or(Value::Null);
        if act.request["phase"] == "place" && found.get("writer").is_some_and(Value::is_object) {
            hb.writer_act = Some(act.id);
            // The worker keeps a verified copy of the original a replacement or a move displaced.
            let writer = &act.request["writer"];
            // A library that Singularr manages counts and releases its own.
            if writer["mode"] != "copy_to_folder"
                && !is_processed(act)
                && let Some(bytes) = writer["expected"]["bytes"].as_u64()
            {
                hb.retained = Some(json!({"bytes": bytes}));
            }
            if is_recording(act) || is_processed(act) {
                let receipt = &found["writer"];
                hb.placed = Some(
                    json!({"path":receipt["path"],"size":receipt["output"]["bytes"],"by":"placement-worker","name":act.request["name"]}),
                );
                let frame = p.plan.as_ref().map(frame_of).unwrap_or(Value::Null);
                if is_processed(act)
                    && let Some(file) = LibraryFile::of(&frame)
                {
                    hb.after = library::follow(tx, &run, &file).await?;
                }
                store::set_handback(tx.conn(), id, &hb.value()).await?;
                return close_in(tx, &run, PLACED, &hb, plan.as_ref()).await;
            }
            store::set_handback(tx.conn(), id, &hb.value()).await?;
            store::note_run(
                tx.conn(),
                id,
                Some("File placed. Waiting for the manager rescan."),
            )
            .await?;
            return Ok(());
        }
        if act.request["phase"] == "rescan"
            && plan.as_ref().is_some_and(|p| p.output.to != To::Manager)
        {
            let file = found.get("file").cloned().unwrap_or(Value::Null);
            hb.placed = Some(
                json!({"path":file["path"],"name":act.request["name"],"size":file["size"],"by":"placement-worker","rescan":act.id}),
            );
            store::set_handback(tx.conn(), id, &hb.value()).await?;
            return close_in(tx, &run, PLACED, &hb, plan.as_ref()).await;
        }
        if act.action == EDIT {
            if let Some(a) = hb.after.as_mut() {
                a["done"] = json!(true);
                a["record"] = found;
            }
        } else if let Some(i) = hb.import.as_mut() {
            i["file"] = found.get("file").cloned().unwrap_or(Value::Null);
        } else {
            hb.import = Some(json!({"act": act.id, "file": found.get("file")}));
        }
    }
    // The profile change's end, for the run's page: confirmed, failed or canceled.
    if act.action == EDIT
        && let Some(a) = hb.after.as_mut()
    {
        a["state"] = json!(act.state);
    }
    store::set_handback(tx.conn(), id, &hb.value()).await?;
    let canceled = run.cancel_asked_at.is_some();
    // A cancel asked before the import went through closes the run canceled once its act
    // settled: nothing more goes out. Once the import went through it stops nothing.
    if canceled && !hb.written() {
        if let Some(c) =
            store::move_run(tx.conn(), id, &[HANDING_BACK], RUN_CANCELLED, None).await?
        {
            let jobs = store::run_jobs(tx.conn(), id).await?;
            tx.append_one(run_event(
                CLOSED,
                &c,
                "sync",
                closing(&c, &hb, plan.as_ref(), &jobs),
            ))
            .await?;
            store::sweep_soon(tx.conn(), id).await?;
        }
        return Ok(());
    }
    if !confirmed && canceled && act.action == EDIT {
        // The profile change after an import that went through did not take place: the run
        // closes imported all the same, the cancel noted, the change's end on its page.
        return close_in(tx, &run, IMPORTED, &hb, plan.as_ref()).await;
    }
    if !confirmed {
        // An earlier hand-back's import withdrawn, or one never sent: nothing of it can land, and
        // its run needs a new plan.
        if let Some(why) = new_plan_after(act) {
            return refused_as(tx, &run, &mut hb, plan.as_ref(), PLAN, why).await;
        }
        // The title's file changed while the import waited: refused, nothing imported.
        if act.action == IMPORT_FILE
            && let Some(i) = hb.identity.clone().filter(Identity::refuses)
        {
            return refused_in(tx, &run, &mut hb, plan.as_ref(), &i.detail).await;
        }
        let class = if act.action == EDIT { AFTER } else { IMPORT };
        let reason = outbox::reason(act.error_class.as_deref(), act.error.as_deref());
        if let Some(f) = store::fail_run(tx.conn(), id, None, class, &reason).await? {
            let jobs = store::run_jobs(tx.conn(), id).await?;
            tx.append_one(run_event(
                CLOSED,
                &f,
                "sync",
                closing(&f, &hb, plan.as_ref(), &jobs),
            ))
            .await?;
        }
        return Ok(());
    }
    if act.action == EDIT {
        return close_in(tx, &run, IMPORTED, &hb, plan.as_ref()).await;
    }
    // The import confirmed. The profile change after it is the next pass's: it reads the
    // profile's root folder from the controller file. It goes whatever cancel was asked; the run
    // says so meanwhile.
    let ids = Ids::of(&p.plan.as_ref().map(frame_of).unwrap_or(Value::Null));
    let after = match (&plan, &ids) {
        (Some(plan), Some(ids)) => after_profile(plan, ids).is_some(),
        _ => false,
    };
    if after {
        if canceled {
            store::note_run(tx.conn(), id, Some(CANCEL_NOTE)).await?;
        }
        return Ok(());
    }
    close_in(tx, &run, IMPORTED, &hb, plan.as_ref()).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_manager_s_records_and_parse_read_as_the_hand_back_needs_them() {
        let rec = json!({"id": 9, "path": "/m/A (2001)/A (2001) [Bluray-1080p][Opus 5.1][HEVC]-SHH.mkv",
            "relativePath": "A (2001) [Bluray-1080p][Opus 5.1][HEVC]-SHH.mkv", "size": 100});
        assert_eq!(
            file_view(&rec)["name"],
            json!("A (2001) [Bluray-1080p][Opus 5.1][HEVC]-SHH.mkv")
        );
        assert_eq!(
            OutputPrint::of(&json!({"size": 100, "fingerprint": "sha256:ab"})),
            Some(OutputPrint {
                size: 100,
                fingerprint: "sha256:ab".to_string()
            })
        );
        assert_eq!(OutputPrint::of(&json!({"size": 100})), None);
        let refused = Identity {
            verdict: SIZE_CHANGED.to_string(),
            ..Identity::default()
        };
        let unread = Identity {
            verdict: UNREADABLE.to_string(),
            ..Identity::default()
        };
        assert!(refused.refuses() && !refused.passes());
        assert!(!unread.refuses() && !unread.passes());
        let frame = json!({"manager": {"integration": "sonarr", "type": "sonarr", "series": 7,
            "season": 2, "episodes": [1], "episode_ids": [1797, 1798]}});
        let ids = Ids::of(&frame).unwrap();
        let ep = |id: i64, number: i32| ManagerEpisode {
            id,
            series_id: None,
            tvdb_id: None,
            season: 2,
            number,
            has_file: true,
            monitored: true,
            file_id: Some(501),
        };
        // Sonarr's map of the source file, not the numbers its name lists.
        assert!(ids.holds(&ep(1798, 2)) && !ids.holds(&ep(1799, 1)));
        let old = Ids::of(
            &json!({"manager": {"integration": "sonarr", "type": "sonarr",
            "series": 7, "season": 2, "episodes": [1]}}),
        )
        .unwrap();
        assert!(old.holds(&ep(1799, 1)) && !old.holds(&ep(1798, 2)));
        assert_eq!(
            file_for(Some("A (2001) [x]"), Path::new("/q/work/A.mkv")),
            "A (2001) [x].mkv"
        );
        assert_eq!(file_for(None, Path::new("/q/work/A.mkv")), "A.mkv");
        let parsed = parsed_of(
            &json!({"movie": {"id": 4800}, "customFormatScore": 700,
                    "customFormats": [{"id": 13, "name": "5.1 Surround"}],
                    "languages": [{"id": 1, "name": "English"}],
                    "parsedMovieInfo": {"quality": {"quality": {"id": 3}, "revision": {"version": 1}}}}),
            Kind::Movie,
            Some(4800),
        );
        assert_eq!((parsed.matched, parsed.score), (true, Some(700)));
        assert_eq!(parsed.formats, ["5.1 Surround"]);
        assert!(!unknown_languages(parsed.languages.as_ref()));
        let other = parsed_of(
            &json!({"movie": {"id": 1}, "customFormatScore": 700}),
            Kind::Movie,
            Some(4800),
        );
        assert_eq!((other.matched, other.score), (false, None));
        assert!(unknown_languages(Some(
            &json!([{"id": 0, "name": "Unknown"}])
        )));
    }
}
