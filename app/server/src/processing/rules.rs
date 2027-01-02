//! Processing rules: Singularr's own rules that send a file to a flow of a processing service.
//!
//! A rule has a name, is on or off, runs on every import or on request for the files that
//! match then, says what a file must be, and names a service and one of its flows. What a
//! file must be is said in the policy's condition language (`singularr_core::policy::Condition`:
//! codec, resolution, source, dynamic range, audio, size, release group, title tags, ...),
//! with the libraries it lies in, the policy's traits it carries (a named list of release
//! groups, say) and its bitrate.
//!
//! For every import the rules pass records what each import rule would have sent, whether or
//! not anything is sent: an off rule leaves a `shadow` entry, so it can be watched before it is
//! trusted. A rule that is on sends only while its service's access is `act` and the
//! integrations are read; a file is sent once, by any rule, and never when its title carries
//! the tag the service's adapter names as protecting, or when processing made it. Every entry
//! is kept in the rule's log. A send is an act of the outbox (`super::sends`): the claim of the
//! file and the act commit together. The act's changes settle the claim. A confirmed send is also
//! a `processing_sent` event in the rule's name.
//!
//! A rule may name one of Singularr's flows instead (`super::triggers`): an on rule queues a run
//! of it, its claim and the run committing together. No rule sends or queues a title Protected
//! from processing (`super::protections`), on or in shadow.

use super::model::{IMPORTED, file_name};
use super::protections::{self, PROTECTED};
use super::runs::{self, Started};
use super::sends::{self, RuleSend};
use super::store;
use super::triggers::{self, NOT_STARTED, Prepared, QUEUED_BEFORE, Ready, Starter};
use crate::catalog::server_files::language_name;
use crate::catalog::store::{self as catalog_store, RuleFileRow, TitleRef};
use crate::core::journal::{Journal, JournalTx};
use crate::core::outbound::Access;
use crate::core::outbox::{EnqueueError, Enqueued, Outbox};
use crate::core::store as core_store;
use crate::engines::Processor;
use crate::engines::service::EngineSet;
use crate::policy::held_context;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use singularr_core::flow::words as flow_words;
use singularr_core::policy::{Condition, EvalContext, MediaInfo, Policy};
use singularr_core::release::{AudioCodec, ParsedRelease};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

/// The events an import is: a file of a manager the catalog did not hold, or one that took
/// another's place, and a file Singularr imported once its media server lists it.
pub const IMPORT_KINDS: [&str; 3] = ["copy_added", "copy_replaced", "copy_imported"];
/// Events the import pass reads at once.
pub const EVENTS_AT_ONCE: i64 = 500;
/// Files one request sends at most; the answer says how many matched.
pub const REQUEST_MAX: usize = 50;
/// At most two batches of candidates to plan and log, even when every file is protected.
pub const REQUEST_DECISIONS: usize = REQUEST_MAX * 2;
/// The words of a rule's moments.
pub const ON_IMPORT: &str = "import";
pub const ON_REQUEST: &str = "request";
/// The third moment: the rule works through the files the libraries hold, a few at a time.
pub const ON_LIBRARY: &str = "library";
/// The files of a library rule open at the same time, unless it says another number.
pub const AT_ONCE: u32 = 5;
pub const AT_ONCE_MAX: u32 = 40;
/// How long a library rule rests after its last file before it begins again at the first.
pub const ROUND_REST: chrono::TimeDelta = chrono::TimeDelta::minutes(15);

/// What a file must be for a rule. Every part that is set must hold.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct RuleConditions {
    /// What the file is, in the policy's condition language, as the policy writes it:
    /// `video_codec`, `resolution`, `source`, `hdr`, `sdr`, `audio_codec`, `atmos`,
    /// `channels`, `group`, `collective`, `title_tag`, `min_size_gb`, `max_size_gb`, `any`,
    /// `not`, and the rest of that language.
    #[schema(value_type = Object)]
    pub file: Condition,
    /// The libraries it lies in, by id. Empty: any.
    pub libraries: Vec<String>,
    /// The policy's traits it carries, by id (a named list of release groups, say): one of
    /// them. Empty: no such condition.
    pub traits: Vec<String>,
    /// Its bitrate in Mbit/s, from its size and its running time. A file whose running time
    /// is not known matches neither.
    pub min_bitrate: Option<f64>,
    pub max_bitrate: Option<f64>,
    /// `true`: the audio track that plays by default is not in the title's original language, and
    /// a track in that language is in the file. `false`: it is not so. A file whose tracks are not
    /// known matches neither.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dub_first: Option<bool>,
    /// `true`: the title's original language plays by default, and a track in another language is
    /// there beside it, commentary aside. `false`: it is not so. A file whose tracks are not known
    /// matches neither.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extra_dubs: Option<bool>,
    /// The codec of one of its audio tracks, commentary aside, is one of these. Of a file whose tracks
    /// are not known, the track that plays by default. Empty: no such condition.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[schema(value_type = Vec<String>)]
    pub any_audio: Vec<AudioCodec>,
    /// `true`: a language's text subtitles may have a forced track that is not marked as one: one
    /// named so, or one with clearly fewer lines than another. `false`: none may. Known of the files
    /// Singularr reads itself; any other matches neither.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unmarked_forced: Option<bool>,
    /// `true`: the file holds subtitles made of images (PGS, VobSub, DVB). `false`: it holds none.
    /// A file whose tracks are not known matches neither.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_subtitles: Option<bool>,
    /// Minimum accepted reports for this title during the preceding 168 hours.
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "read_minimum"
    )]
    #[schema(schema_with = demand_schema)]
    pub min_demand: Option<u32>,
}

// The automatically derived optional integer has a null default. Only
// omission is valid here, and values above the signed 32-bit range are valid.
fn demand_schema() -> utoipa::openapi::schema::Object {
    use utoipa::openapi::schema::{ObjectBuilder, Type};
    ObjectBuilder::new()
        .schema_type(Type::Integer)
        .description(Some("Minimum accepted reports for this title during the preceding 168 hours. Omit to disable."))
        .minimum(Some(1_i64))
        .maximum(Some(i64::from(u32::MAX)))
        .build()
}

// Omission keeps old rules unchanged. An explicit null or zero cannot
// silently remove a condition while editing an enabled rule.
fn read_minimum<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<u32>, D::Error> {
    std::num::NonZeroU32::deserialize(d).map(|minimum| Some(minimum.get()))
}

impl RuleConditions {
    /// Nothing is asked of the file: such a rule would match every file.
    pub fn is_empty(&self) -> bool {
        self.libraries.is_empty()
            && self.traits.is_empty()
            && self.min_bitrate.is_none()
            && self.max_bitrate.is_none()
            && self.dub_first.is_none()
            && self.extra_dubs.is_none()
            && self.any_audio.is_empty()
            && self.unmarked_forced.is_none()
            && self.image_subtitles.is_none()
            && self.min_demand.is_none()
            && self.file == Condition::default()
    }
}

/// A rule as it is saved.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuleBody {
    pub name: String,
    pub enabled: bool,
    /// `import` (every imported file), `request` (the files that match when asked) or `library`
    /// (the files the libraries hold, `atOnce` at a time).
    pub when: String,
    /// With `library`: the most files of the rule open at the same time, 1 to 40. 5 when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_once: Option<u32>,
    pub conditions: RuleConditions,
    /// The processing service, by integration id, and the id of one of its flows.
    pub service: String,
    pub flow: String,
}

/// A rule as stored.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct RuleRow {
    pub id: i64,
    pub name: String,
    pub enabled: bool,
    pub run_on: String,
    pub at_once: Option<i32>,
    #[sqlx(json)]
    pub conditions: RuleConditions,
    pub service: String,
    pub flow: String,
    pub version: i32,
    pub created_at: DateTime<Utc>,
    pub created_by: String,
    pub updated_at: DateTime<Utc>,
    pub updated_by: String,
}

impl RuleRow {
    pub fn body(&self) -> RuleBody {
        RuleBody {
            name: self.name.clone(),
            enabled: self.enabled,
            when: self.run_on.clone(),
            at_once: self.at_once.and_then(|n| u32::try_from(n).ok()),
            conditions: self.conditions.clone(),
            service: self.service.clone(),
            flow: self.flow.clone(),
        }
    }
}

/// One entry of a rule's log, as stored.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct LogRow {
    pub id: i64,
    pub rule_id: i64,
    pub rule_version: i32,
    pub at: DateTime<Utc>,
    pub event_id: Option<i64>,
    pub title_id: Option<i64>,
    pub copy_id: Option<i64>,
    pub path: String,
    pub service: String,
    pub flow: String,
    pub outcome: String,
    pub detail: Option<String>,
    pub evidence: Option<String>,
    pub run_id: Option<String>,
    /// The act of a claim's send.
    pub act_id: Option<i64>,
    /// A claim that needs a look ([`store::rule_log`]): its act is unknown.
    pub attention: bool,
    /// A claim whose act the owner marked not sent: its file can be sent again.
    pub marked_not_sent: bool,
}

/// An entry to write.
#[derive(Debug, Clone, PartialEq)]
pub struct NewLog {
    /// Its row was written as a claim with its send's act ([`store::claim_send`]). The act's
    /// changes settle it.
    pub claimed: bool,
    pub import_identity: Option<Value>,
    pub rule_id: i64,
    pub rule_version: i32,
    pub event_id: Option<i64>,
    pub title_id: Option<i64>,
    pub copy_id: Option<i64>,
    pub path: String,
    pub service: String,
    pub flow: String,
    pub outcome: &'static str,
    pub detail: Option<String>,
    pub evidence: Option<String>,
    pub run_id: Option<String>,
}

/// The detail of a claim whose send got no clear answer: the service may have taken the file.
pub use super::sends::NO_CLEAR_ANSWER;

/// A file of the library, read for the rules.
#[derive(Debug, Clone, PartialEq)]
pub struct RuleFile {
    pub demand: i64,
    pub copy: i64,
    pub import_identity: Value,
    pub title: TitleRef,
    pub library: String,
    /// The whole path. `None` when its manager names no folder.
    pub path: Option<String>,
    pub size: i64,
    pub held: ParsedRelease,
    pub ctx: EvalContext,
    /// The tags its title carries in the manager whose file it is.
    pub tags: Vec<String>,
    /// Its running time, when the manager's probe says.
    pub seconds: Option<i64>,
    /// A dub plays by default while the original language is there, when its tracks are known.
    pub dub_first: Option<bool>,
    /// The original plays by default with a dub beside it, when its tracks are known.
    pub extra_dubs: Option<bool>,
    /// The codecs of its audio tracks, commentary aside; of the one that plays by default when no
    /// other is known.
    pub audio: Vec<AudioCodec>,
    /// It may have a forced track that is not marked, when Singularr read it.
    pub unmarked_forced: Option<bool>,
    /// It holds subtitles made of images, when its tracks are known.
    pub image_subtitles: Option<bool>,
}

/// Whether a dub plays by default while a track in the title's original language is in the file.
/// `None` when the default track or the original language is not known.
fn dub_first(media: Option<&Value>, original: Option<&str>) -> Option<bool> {
    let media = media?;
    let default = language_name(media.get("defaultAudioLanguage")?.as_str()?)?;
    let original = language_name(original?)?;
    let there = media
        .get("audioLanguages")
        .and_then(Value::as_str)
        .is_some_and(|all| {
            all.split('/')
                .filter_map(language_name)
                .any(|l| l == original)
        });
    Some(default != original && there)
}

/// Whether the title's original language plays by default while a track in another one is in the file.
/// `None` when the default track or the original language is not known.
fn extra_dubs(media: Option<&Value>, original: Option<&str>) -> Option<bool> {
    let media = media?;
    let default = language_name(media.get("defaultAudioLanguage")?.as_str()?)?;
    let original = language_name(original?)?;
    let tracks = media
        .get("mainAudioLanguages")
        .or_else(|| media.get("audioLanguages"))?
        .as_str()?;
    let dub = tracks
        .split('/')
        .filter_map(language_name)
        .any(|l| l != original);
    Some(default == original && dub)
}

/// The codecs of the audio tracks that are no commentary, as far as they are known.
fn audio(media: Option<&Value>) -> Vec<AudioCodec> {
    let Some(media) = media else {
        return Vec::new();
    };
    let tracks = match media.get("mainAudio").and_then(Value::as_array) {
        Some(all) => all.iter().filter_map(Value::as_str).collect(),
        None => Vec::from_iter(media.get("audioCodec").and_then(Value::as_str)),
    };
    tracks.into_iter().filter_map(MediaInfo::audio).collect()
}

/// Whether subtitles made of images are inside the file. `None` when its tracks are not known. A
/// subtitle file beside the video is not inside it.
fn image_subtitles(media: Option<&Value>) -> Option<bool> {
    const IMAGES: [&str; 5] = ["pgs", "vobsub", "dvb_subtitle", "dvbsub", "xsub"];
    let tracks = media?.get("subtitleTracks")?.as_array()?;
    Some(tracks.iter().any(|t| {
        t["external"] != true
            && t["codec"]
                .as_str()
                .is_some_and(|c| IMAGES.contains(&c.to_ascii_lowercase().as_str()))
    }))
}

/// A running time as the managers write it: `1:43:34`, `43:34`.
fn seconds(text: &str) -> Option<i64> {
    let parts: Vec<i64> = text
        .trim()
        .split(':')
        .map(|p| p.trim().parse::<i64>().ok())
        .collect::<Option<Vec<_>>>()?;
    let total = parts.iter().fold(0, |sum, p| sum * 60 + p);
    (total > 0 && parts.len() >= 2).then_some(total)
}

impl RuleFile {
    pub fn of(row: RuleFileRow) -> RuleFile {
        let held: ParsedRelease = serde_json::from_value(row.held.clone()).unwrap_or_default();
        let ctx = held_context(
            &row.relative_path,
            row.size_bytes,
            &row.tags,
            row.original_language.as_deref(),
            &row.languages,
            row.media_info.as_ref(),
            row.indexer_flags.as_deref(),
        );
        let seconds = row
            .media_info
            .as_ref()
            .and_then(|m| m.get("runTime"))
            .and_then(|t| t.as_str())
            .and_then(seconds);
        let (media, original) = (row.media_info.as_ref(), row.original_language.as_deref());
        let (dub_first, extra_dubs) = (dub_first(media, original), extra_dubs(media, original));
        RuleFile {
            dub_first,
            extra_dubs,
            audio: audio(media),
            unmarked_forced: media.and_then(|m| m.get("unmarkedForced")?.as_bool()),
            image_subtitles: image_subtitles(row.media_info.as_ref()),
            demand: row.demand,
            copy: row.id,
            path: row.full_path(),
            import_identity: row.import_identity,
            title: TitleRef {
                id: row.title_id,
                kind: row.kind,
                tmdb_id: row.tmdb_id,
                title: row.title,
                year: row.year,
            },
            library: row.library_id,
            size: row.size_bytes,
            held,
            ctx,
            tags: row.tags,
            seconds,
        }
    }

    /// Its bitrate in Mbit/s, when its running time is known.
    pub fn bitrate(&self) -> Option<f64> {
        let seconds = self.seconds.filter(|s| *s > 0)?;
        Some(self.size as f64 * 8.0 / seconds as f64 / 1_000_000.0)
    }
}

/// Whether a file meets a rule's conditions, and on what evidence. `None`: it does not.
pub fn matches(c: &RuleConditions, f: &RuleFile, policy: &Policy) -> Option<String> {
    let mut why: Vec<String> = Vec::new();
    if let Some(minimum) = c.min_demand {
        if minimum == 0 || f.demand < i64::from(minimum) {
            return None;
        }
        let reports = if f.demand == 1 { "report" } else { "reports" };
        why.push(format!("{} demand {reports} in the last 7 days", f.demand));
    }
    if !c.libraries.is_empty() {
        if !c.libraries.iter().any(|l| l == &f.library) {
            return None;
        }
        why.push(format!("library {}", f.library));
    }
    if !c.traits.is_empty() {
        let found = policy
            .traits
            .iter()
            .filter(|t| c.traits.contains(&t.id))
            .find(|t| t.when.matches(&f.held, &f.ctx).is_some())?;
        why.push(format!("trait {}", found.label));
    }
    if c.min_bitrate.is_some() || c.max_bitrate.is_some() {
        let mbps = f.bitrate()?;
        if c.min_bitrate.is_some_and(|m| mbps < m) || c.max_bitrate.is_some_and(|m| mbps > m) {
            return None;
        }
        why.push(format!("{mbps:.1} Mbit/s"));
    }
    for (asked, there, yes, no) in [
        (
            c.dub_first,
            f.dub_first,
            "dub plays first",
            "no dub plays first",
        ),
        (c.extra_dubs, f.extra_dubs, "extra dubs", "no extra dubs"),
        (
            c.unmarked_forced,
            f.unmarked_forced,
            "unmarked forced subtitles",
            "no unmarked forced subtitles",
        ),
        (
            c.image_subtitles,
            f.image_subtitles,
            "image subtitles",
            "no image subtitles",
        ),
    ] {
        let Some(asked) = asked else {
            continue;
        };
        if there? != asked {
            return None;
        }
        why.push(if asked { yes } else { no }.to_string());
    }
    if !c.any_audio.is_empty() {
        let found = f.audio.iter().find(|a| c.any_audio.contains(a))?;
        why.push(format!("{} audio", flow_words::audio_codec(*found)));
    }
    let said = c.file.matches(&f.held, &f.ctx)?;
    if said != "always" || why.is_empty() {
        why.push(said);
    }
    Some(why.join(", "))
}

/// What a rule does with a file it matched, before anything is sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// The rule is off: what it would have sent is logged, nothing is sent.
    Shadow,
    /// It is on and cannot send now: the reason, in a few words.
    Held(String),
    /// It is on and will not send this file: the reason.
    Skipped(String),
    Send,
}

/// What is known of a file and its service when a rule decides.
#[derive(Clone, Copy)]
pub struct Facts<'a> {
    /// The service, when it is configured.
    pub processor: Option<&'a Arc<dyn Processor>>,
    pub access: Access,
    /// The integrations are read.
    pub sync: bool,
    /// A rule sent this file before.
    pub sent_before: bool,
    /// Processing made this file: it is the result of an imported run.
    pub processed: bool,
}

/// The decision of an on rule, in order: the service must be there and the file must have a
/// path; a protected title, a file processing made and a file sent before are skipped; then
/// the access and the sync must allow the send.
pub fn decide(rule: &RuleRow, file: &RuleFile, facts: Facts<'_>) -> Decision {
    if !rule.enabled {
        return Decision::Shadow;
    }
    let Some(processor) = facts.processor else {
        return Decision::Held("Service not configured".to_string());
    };
    if file.path.is_none() {
        return Decision::Held("No file path".to_string());
    }
    if let Some(tag) = processor.protecting_tag()
        && file.tags.iter().any(|t| t.trim().eq_ignore_ascii_case(tag))
    {
        return Decision::Skipped(format!("Protected by tag {tag}"));
    }
    if facts.processed {
        return Decision::Skipped("Processing result".to_string());
    }
    if facts.sent_before {
        return Decision::Skipped("Sent before".to_string());
    }
    if facts.access != Access::Act {
        return Decision::Held("Read-only".to_string());
    }
    if !facts.sync {
        return Decision::Held("Integration sync is off".to_string());
    }
    Decision::Send
}

/// What is known of a file and of the flow when a rule that names one of Singularr's flows
/// decides.
#[derive(Clone, Copy)]
pub struct FlowFacts<'a> {
    /// The title is Protected from processing.
    pub protected: bool,
    /// The flow's standing: ready, or why not.
    pub ready: Result<&'a Ready, &'a str>,
    /// The access of the flow's worker for `enqueue`.
    pub access: Access,
    pub sync: bool,
    /// A rule queued or sent this file before.
    pub queued_before: bool,
    pub processed: bool,
}

/// The decision of a rule that names one of Singularr's flows, in order: a protected title is
/// skipped and a flow that is not ready holds, on or in shadow; an off rule is a shadow; then as
/// [`decide`], the access being the worker's `enqueue`.
pub fn decide_flow(rule: &RuleRow, file: &RuleFile, facts: FlowFacts<'_>) -> Decision {
    if facts.protected {
        return Decision::Skipped(PROTECTED.to_string());
    }
    if let Err(why) = facts.ready {
        return Decision::Held(why.to_string());
    }
    if !rule.enabled {
        return Decision::Shadow;
    }
    if file.path.is_none() {
        return Decision::Held("No file path".to_string());
    }
    if facts.processed {
        return Decision::Skipped("Processing result".to_string());
    }
    if facts.queued_before {
        return Decision::Skipped(QUEUED_BEFORE.to_string());
    }
    if facts.access != Access::Act {
        return Decision::Held("Read-only".to_string());
    }
    if !facts.sync {
        return Decision::Held("Integration sync is off".to_string());
    }
    Decision::Send
}

/// What a pass knows before its transaction: the protecting tags not read yet, and for the rules
/// that name Singularr's flows, each flow's standing and the runs prepared for the files an on
/// rule may queue ([`flow_plans`]).
#[derive(Default)]
pub struct FlowPlans {
    unread: Vec<String>,
    ready: HashMap<String, Result<Ready, String>>,
    /// By the flow's key and the file's copy.
    prepared: HashMap<(String, i64), Result<Prepared, String>>,
}

/// Read before a pass's transaction what its rules that name Singularr's flows need: each flow's
/// standing, and the run of each file an on rule may queue, planned as Process plans it. A file
/// that a rule queued or sent before, that processing made, or whose title is protected, is not
/// read. A file is read once, whatever the rules that match it: one read, then a plan through
/// each of their flows. Its whole content is read when its run is staged. Without a starter
/// nothing is planned: such a rule holds, `Not started`.
async fn flow_plans(
    pool: &PgPool,
    engines: &EngineSet,
    sync: bool,
    starter: Option<&dyn Starter>,
    matched: &[(&RuleRow, &RuleFile)],
) -> Result<FlowPlans, sqlx::Error> {
    let mut plans = FlowPlans {
        unread: protections::unread(pool, engines).await?,
        ..FlowPlans::default()
    };
    let Some(starter) = starter else {
        return Ok(plans);
    };
    let flow_rules: Vec<&(&RuleRow, &RuleFile)> = matched
        .iter()
        .filter(|(rule, _)| triggers::names_a_flow(rule))
        .collect();
    if flow_rules.is_empty() {
        return Ok(plans);
    }
    for (rule, _) in &flow_rules {
        if !plans.ready.contains_key(&rule.flow) {
            plans
                .ready
                .insert(rule.flow.clone(), starter.ready(&rule.flow).await);
        }
    }
    let paths: Vec<String> = flow_rules
        .iter()
        .filter_map(|(_, f)| f.path.clone())
        .collect();
    let claimed: HashSet<String> = store::sent_paths(pool, &paths).await?.into_iter().collect();
    let mut titles: Vec<i64> = flow_rules.iter().map(|(_, f)| f.title.id).collect();
    titles.sort_unstable();
    titles.dedup();
    let (protected, processed) = {
        let mut conn = pool.acquire().await?;
        let files: Vec<&RuleFile> = flow_rules.iter().map(|(_, f)| *f).collect();
        (
            protections::protected_titles(&mut conn, &titles, &plans.unread).await?,
            processed_names(&mut conn, &files).await?,
        )
    };
    // Each file once, with the flows its on rules may queue it through, in the rules' order.
    let mut files: Vec<(&RuleFile, Vec<&Ready>)> = Vec::new();
    for &(rule, file) in flow_rules {
        let Some(Ok(ready)) = plans.ready.get(&rule.flow) else {
            continue;
        };
        let Some(path) = file.path.as_deref() else {
            continue;
        };
        if !rule.enabled
            || !sync
            || protected.contains(&file.title.id)
            || claimed.contains(path)
            || processed.contains(&(file.title.id, file_name(path).to_string()))
            || engines
                .access
                .of(&ready.worker)
                .of(super::controller_acts::ENQUEUE)
                != Access::Act
        {
            continue;
        }
        match files.iter_mut().find(|(f, _)| f.copy == file.copy) {
            Some((_, flows)) if flows.iter().any(|f| f.key == ready.key) => {}
            Some((_, flows)) => flows.push(ready),
            None => files.push((file, vec![ready])),
        }
    }
    for (file, flows) in files {
        let prepared = starter.prepare(file, &flows).await;
        for (flow, p) in flows.iter().zip(prepared) {
            plans.prepared.insert((flow.key.clone(), file.copy), p);
        }
    }
    Ok(plans)
}

/// An on rule's run whose source changed or could not be read while it was planned.
pub const SOURCE_CHANGED: &str = "Source changed or unreadable";
/// An on rule's run of a file another run holds.
pub const OPEN_RUN: &str = "The file has an open run";

/// What the files of these titles that processing made are named: the results of their
/// imported runs, by title.
async fn processed_names(
    conn: &mut sqlx::PgConnection,
    files: &[&RuleFile],
) -> Result<HashSet<(i64, String)>, sqlx::Error> {
    let mut ids: Vec<i64> = files.iter().map(|f| f.title.id).collect();
    ids.sort_unstable();
    ids.dedup();
    Ok(store::results_of_titles(conn, &ids, IMPORTED)
        .await?
        .into_iter()
        .map(|(title, path)| (title, file_name(&path).to_string()))
        .collect())
}

fn skip_demand(entry: &mut NewLog) {
    entry.outcome = "skipped";
    entry.evidence = None;
    entry.detail = Some("The title or its recent demand changed. Preview the rule again.".into());
}

/// Check after waiting on the catalog and any delegated permission checks.
/// Evidence must describe the count that authorized this claim.
async fn current_match(
    tx: &mut JournalTx,
    rule: &RuleRow,
    file: &RuleFile,
    policy: &Policy,
    entry: &mut NewLog,
) -> Result<bool, String> {
    if rule.conditions.min_demand.is_none() {
        return Ok(true);
    }
    let mut current = file.clone();
    current.demand = catalog_store::current_rule_demand(tx.conn(), file.title.id)
        .await
        .map_err(|e| e.to_string())?;
    entry.evidence = matches(&rule.conditions, &current, policy);
    if entry.evidence.is_none() {
        skip_demand(entry);
        return Ok(false);
    }
    Ok(true)
}

/// A competing transaction can keep the unique path locked past the
/// cutoff. Only the winner checks the final count and keeps its evidence.
async fn confirm_claim(
    tx: &mut JournalTx,
    claim: i64,
    rule: &RuleRow,
    file: &RuleFile,
    policy: &Policy,
    entry: &mut NewLog,
) -> Result<bool, String> {
    if rule.conditions.min_demand.is_none() {
        return Ok(true);
    }
    let previous = entry.evidence.take();
    if !current_match(tx, rule, file, policy, entry).await? {
        return Ok(false);
    }
    if entry.evidence != previous {
        store::claim_evidence(tx.conn(), claim, entry.evidence.as_deref())
            .await
            .map_err(|e| e.to_string())?;
    }
    Ok(true)
}

/// The rules and the files they matched, as entries to write: each decided. The sends of the
/// files an on rule may send are enqueued now, and the runs an on rule may queue are stored. `sent`
/// holds the paths claimed, sent or queued so far, by this call and before it.
#[allow(clippy::too_many_arguments)]
async fn apply(
    tx: &mut JournalTx,
    pool: &PgPool,
    policy: &Policy,
    engines: &EngineSet,
    sync: bool,
    outbox: &Outbox,
    actor: Option<&str>,
    flows: &FlowPlans,
    matched: Vec<(&RuleRow, &RuleFile, String, Option<i64>)>,
    sent: &mut HashSet<String>,
    claim_limit: Option<usize>,
) -> Result<Vec<NewLog>, String> {
    let files: Vec<&RuleFile> = matched.iter().map(|(_, f, ..)| *f).collect();
    // A slow probe can outlive the oldest observation. Check all affected
    // copies together before allowing a send or a controller claim.
    let demand_copies: Vec<_> = matched
        .iter()
        .filter(|(r, ..)| r.conditions.min_demand.is_some())
        .map(|(_, f, ..)| f.copy)
        .collect();
    let locked: HashMap<_, _> = catalog_store::lock_rule_demand(tx.conn(), &demand_copies)
        .await
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|row| (row.id, RuleFile::of(row)))
        .collect();
    // Read protections after the catalog lock wait, including the first
    // protection created by another instance. Keep them through commit.
    if !demand_copies.is_empty() {
        sqlx::query("LOCK TABLE processing_protections IN SHARE MODE")
            .execute(tx.conn())
            .await
            .map_err(|e| e.to_string())?;
    }
    let processed = processed_names(tx.conn(), &files)
        .await
        .map_err(|e| e.to_string())?;
    let mut titles: Vec<i64> = files.iter().map(|f| f.title.id).collect();
    titles.sort_unstable();
    titles.dedup();
    let protected = protections::protected_titles(tx.conn(), &titles, &flows.unread)
        .await
        .map_err(|e| e.to_string())?;
    let mut out = Vec::with_capacity(matched.len());
    for (rule, file, evidence, event) in matched {
        // Each successful claim adds a distinct path. Manual runs start with an empty set.
        if claim_limit.is_some_and(|limit| sent.len() >= limit) {
            break;
        }
        let processor = engines.processor(&rule.service);
        let path = file.path.clone().unwrap_or_default();
        let was_processed = file
            .path
            .as_deref()
            .is_some_and(|p| processed.contains(&(file.title.id, file_name(p).to_string())));
        let facts = Facts {
            processor,
            access: engines.access.of(&rule.service).of("send"),
            sync,
            sent_before: sent.contains(&path),
            processed: was_processed,
        };
        let mut entry = NewLog {
            claimed: false,
            import_identity: event
                .filter(|_| triggers::names_a_flow(rule))
                .map(|_| file.import_identity.clone()),
            rule_id: rule.id,
            rule_version: rule.version,
            event_id: event,
            title_id: Some(file.title.id),
            copy_id: Some(file.copy),
            path: path.clone(),
            service: rule.service.clone(),
            flow: rule.flow.clone(),
            outcome: "shadow",
            detail: None,
            evidence: Some(evidence),
            run_id: None,
        };
        if rule.conditions.min_demand.is_some() {
            let mut planned = file.clone();
            planned.demand = 0;
            if locked.get(&file.copy) != Some(&planned) {
                entry.outcome = "skipped";
                entry.evidence = None;
                entry.detail =
                    Some("The file or its title changed. Preview the rule again.".into());
                out.push(entry);
                continue;
            }
        }
        if triggers::names_a_flow(rule) {
            let ready = flows.ready.get(&rule.flow);
            let decision = decide_flow(
                rule,
                file,
                FlowFacts {
                    protected: protected.contains(&file.title.id),
                    ready: match ready {
                        Some(Ok(r)) => Ok(r),
                        Some(Err(why)) => Err(why.as_str()),
                        None => Err(NOT_STARTED),
                    },
                    access: match ready {
                        Some(Ok(r)) => engines
                            .access
                            .of(&r.worker)
                            .of(super::controller_acts::ENQUEUE),
                        _ => Access::Read,
                    },
                    sync,
                    queued_before: sent.contains(&path),
                    processed: was_processed,
                },
            );
            queue_run(
                tx,
                pool,
                policy,
                flows,
                actor,
                rule,
                file,
                decision,
                ready.and_then(|r| r.as_ref().ok()),
                &mut entry,
                sent,
            )
            .await?;
            out.push(entry);
            continue;
        }
        if !current_match(tx, rule, file, policy, &mut entry).await? {
            out.push(entry);
            continue;
        }
        // Singularr's mark keeps a title from a bridge's flows too, after the bridge's own tag.
        let decision = match decide(rule, file, facts) {
            Decision::Shadow | Decision::Send if protected.contains(&file.title.id) => {
                Decision::Skipped(PROTECTED.to_string())
            }
            decision => decision,
        };
        match decision {
            Decision::Shadow => {}
            Decision::Held(why) => {
                entry.outcome = "held";
                entry.detail = Some(why);
            }
            Decision::Skipped(why) => {
                entry.outcome = "skipped";
                entry.detail = Some(why);
            }
            Decision::Send => {
                // The claim and the send's act commit together. A run cut short before the commit
                // leaves neither. After it the act is sent once. The file is never sent again on its
                // own. A file another claim holds is not sent. Neither is one whose file and flow an
                // open act of a send by hand holds.
                let db = |e: sqlx::Error| e.to_string();
                let Some(claim) = store::claim_send(tx.conn(), &entry).await.map_err(db)? else {
                    entry.outcome = "skipped";
                    entry.detail = Some("Sent before".to_string());
                    out.push(entry);
                    continue;
                };
                if !confirm_claim(tx, claim, rule, file, policy, &mut entry).await? {
                    store::release_unqueued_claim(tx.conn(), claim)
                        .await
                        .map_err(db)?;
                    out.push(entry);
                    continue;
                }
                let mut act = sends::by_rule(RuleSend {
                    rule: rule.id,
                    copy: file.copy,
                    claim,
                    service: &rule.service,
                    title: &file.title,
                    path: &path,
                    flow: &rule.flow,
                    event,
                });
                // Scheduled rules retain a delegated key's authority through dispatch.
                // A manual run records the person or key that requested this evaluation.
                if let Some(principal) = actor.or_else(|| {
                    rule.updated_by
                        .starts_with("key:")
                        .then_some(rule.updated_by.as_str())
                }) {
                    act.actor = principal.to_string();
                }
                match outbox.enqueue(tx, act).await {
                    Ok(Enqueued::New(act) | Enqueued::Same(act)) => {
                        store::name_act(tx.conn(), claim, act.id)
                            .await
                            .map_err(db)?;
                        entry.claimed = true;
                        entry.outcome = "sending";
                        sent.insert(path.clone());
                    }
                    Ok(Enqueued::Open(_)) => {
                        store::release_unqueued_claim(tx.conn(), claim)
                            .await
                            .map_err(db)?;
                        entry.outcome = "skipped";
                        entry.detail = Some("Sending".to_string());
                    }
                    Err(EnqueueError::Mismatch(act)) => {
                        return Err(format!(
                            "the key of a rule's send names act {} of another request",
                            act.id
                        ));
                    }
                    Err(EnqueueError::Db(e)) => return Err(e.to_string()),
                }
            }
        }
        out.push(entry);
    }
    Ok(out)
}

/// A rule that names one of Singularr's flows, with its decision for a file: its entry, and for
/// an on rule that may queue it, the run stored queued in the pass's transaction with the claim
/// of the file. The run is the one planned before the transaction ([`flow_plans`]). A file whose
/// sampled print could not be taken when it was planned is held, `Source changed or unreadable`,
/// and claims nothing.
#[allow(clippy::too_many_arguments)]
async fn queue_run(
    tx: &mut JournalTx,
    pool: &PgPool,
    policy: &Policy,
    flows: &FlowPlans,
    actor: Option<&str>,
    rule: &RuleRow,
    file: &RuleFile,
    decision: Decision,
    ready: Option<&Ready>,
    entry: &mut NewLog,
    sent: &mut HashSet<String>,
) -> Result<(), String> {
    let db = |e: sqlx::Error| e.to_string();
    let held = |entry: &mut NewLog, outcome: &'static str, why: String| {
        entry.outcome = outcome;
        entry.detail = Some(why);
    };
    match decision {
        Decision::Shadow => {
            if current_match(tx, rule, file, policy, entry).await? {
                entry.detail = ready.map(Ready::would_queue);
            }
        }
        Decision::Held(why) => held(entry, "held", why),
        Decision::Skipped(why) => held(entry, "skipped", why),
        Decision::Send => {
            let prepared = flows.prepared.get(&(rule.flow.clone(), file.copy));
            let p = match prepared {
                Some(Ok(p)) => p,
                Some(Err(why)) => {
                    held(entry, "held", why.clone());
                    return Ok(());
                }
                None => {
                    held(entry, "held", NOT_STARTED.to_string());
                    return Ok(());
                }
            };
            // A source whose sampled print could not be taken is held, as Process refuses it: its
            // run would fail at stage, every retry the same, and its claim keep every rule from it.
            if p.unsampled() {
                held(entry, "held", SOURCE_CHANGED.to_string());
                return Ok(());
            }
            // A run on request is the person's or the key's that asked; an import's is the key's
            // that last saved the rule, else the rule's. A key's grants cover the run's acts
            // before the file is claimed: a run that could not be handed back takes no claim.
            let actor = triggers::acting(rule, actor);
            if let Some(why) = triggers::key_held(pool, &actor, p).await.map_err(db)? {
                held(entry, "held", why);
                return Ok(());
            }
            if !current_match(tx, rule, file, policy, entry).await? {
                return Ok(());
            }
            entry.detail = ready.map(Ready::would_queue);
            let Some(claim) = store::claim_run(tx.conn(), entry).await.map_err(db)? else {
                held(entry, "skipped", QUEUED_BEFORE.to_string());
                return Ok(());
            };
            if !confirm_claim(tx, claim, rule, file, policy, entry).await? {
                store::release_run_claim(tx.conn(), claim)
                    .await
                    .map_err(db)?;
                return Ok(());
            }
            let chosen = Value::Object(Default::default());
            // The source's whole content is read when the run is staged.
            let started = runs::queue_in(tx, pool, &p.ask(&chosen, &actor), None)
                .await
                .map_err(db)?;
            match started {
                Started::Queued(run) => {
                    store::name_run(tx.conn(), claim, &run.id)
                        .await
                        .map_err(db)?;
                    entry.claimed = true;
                    entry.outcome = "queued";
                    entry.run_id = Some(run.id.clone());
                    sent.insert(entry.path.clone());
                }
                other => {
                    store::release_run_claim(tx.conn(), claim)
                        .await
                        .map_err(db)?;
                    // `queue_in` reads no source: what is left is a graph changed since the plan.
                    match other {
                        Started::Held { .. } => held(entry, "skipped", OPEN_RUN.to_string()),
                        _ => held(entry, "held", triggers::NEEDS_APPLY.to_string()),
                    }
                }
            }
        }
    }
    Ok(())
}

/// What one import pass read and did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ImportPassed {
    /// Import events read.
    pub imports: usize,
    /// Entries written: a rule and a file it matched.
    pub logged: usize,
    /// Files claimed with their send's act queued.
    pub sent: usize,
}

/// Bridge rules can run without a starter. A rule in shadow also needs its flow
/// to decide what it would have queued. Wait for the controller in either mode.
fn require_starter(rules: &[RuleRow], starter: Option<&dyn Starter>) -> Result<(), String> {
    if starter.is_none() && rules.iter().any(triggers::names_a_flow) {
        return Err(
            "The processing controller is starting. Imports will be checked again.".to_string(),
        );
    }
    Ok(())
}

/// One pass over the imports since the last: every import rule, on or off, against every file
/// imported, each match decided and logged. A first pass only marks where the journal stands:
/// the rules start with the imports that come after them. The sends go to `outbox`. Without a
/// starter ([`import_pass_with`]) a pass with a Singularr flow waits without advancing the cursor.
pub async fn import_pass(
    pool: &PgPool,
    journal: &Journal,
    engines: &EngineSet,
    policy: &Policy,
    sync: bool,
    outbox: &Outbox,
) -> Result<ImportPassed, String> {
    import_pass_with(pool, journal, engines, policy, sync, outbox, None).await
}

/// [`import_pass`], with what starts the runs of the rules that name Singularr's flows.
pub async fn import_pass_with(
    pool: &PgPool,
    journal: &Journal,
    engines: &EngineSet,
    policy: &Policy,
    sync: bool,
    outbox: &Outbox,
    starter: Option<&dyn Starter>,
) -> Result<ImportPassed, String> {
    let db = |e: sqlx::Error| e.to_string();
    let Some(after) = store::rules_cursor(pool).await.map_err(db)? else {
        // Save the first boundary even while the controller starts. Seeding at
        // the next pass instead would lose imports made between the two passes.
        let latest = core_store::latest_event_id(pool).await.map_err(db)?;
        let mut tx = journal.begin(pool).await.map_err(db)?;
        let status = if starter.is_none() {
            require_starter(&store::import_rules(tx.conn()).await.map_err(db)?, starter)
        } else {
            Ok(())
        };
        store::advance_rules_cursor(tx.conn(), None, latest)
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)?;
        status?;
        return Ok(ImportPassed::default());
    };
    if starter.is_none() {
        let mut conn = pool.acquire().await.map_err(db)?;
        require_starter(&store::import_rules(&mut conn).await.map_err(db)?, starter)?;
    }
    let events = core_store::events_after(pool, after, EVENTS_AT_ONCE)
        .await
        .map_err(db)?;
    let Some(last) = events.last().map(|e| e.id) else {
        return Ok(ImportPassed::default());
    };
    let imports: Vec<(i64, i64)> = events
        .iter()
        .filter(|e| IMPORT_KINDS.contains(&e.kind.as_str()) && e.subject_type == "copy")
        .filter_map(|e| Some((e.id, e.subject_id.parse::<i64>().ok()?)))
        .collect();
    let ids: Vec<i64> = imports.iter().map(|(_, copy)| *copy).collect();
    let planned_rules = if imports.is_empty() {
        Vec::new()
    } else {
        let mut conn = pool.acquire().await.map_err(db)?;
        store::import_rules(&mut conn).await.map_err(db)?
    };
    let include_demand = planned_rules
        .iter()
        .any(|rule| rule.conditions.min_demand.is_some());
    use futures::TryStreamExt;
    let files: HashMap<i64, RuleFile> =
        catalog_store::rule_file_rows(pool, Some(&ids), 0, i64::MAX, None, include_demand)
            .try_collect::<Vec<_>>()
            .await
            .map_err(db)?
            .into_iter()
            .map(|row| (row.id, RuleFile::of(row)))
            .collect();
    // The runs the rules on Singularr's flows would queue are planned before the transaction: a
    // plan probes the file and reads its manager.
    let flows = {
        let rules = if starter.is_some() {
            planned_rules
        } else {
            Vec::new()
        };
        let mut matched = Vec::new();
        for (_, copy) in &imports {
            if let Some(file) = files.get(copy) {
                for rule in rules.iter().filter(|r| triggers::names_a_flow(r)) {
                    if matches(&rule.conditions, file, policy).is_some() {
                        matched.push((rule, file));
                    }
                }
            }
        }
        flow_plans(pool, engines, sync, starter, &matched)
            .await
            .map_err(db)?
    };
    let mut tx = journal.begin(pool).await.map_err(db)?;
    if !store::advance_rules_cursor(tx.conn(), Some(after), last)
        .await
        .map_err(db)?
    {
        return Ok(ImportPassed::default());
    }
    let mut passed = ImportPassed {
        imports: imports.len(),
        ..ImportPassed::default()
    };
    if imports.is_empty() {
        tx.commit().await.map_err(db)?;
        return Ok(passed);
    }
    let rules = store::import_rules(tx.conn()).await.map_err(db)?;
    // A rule can change between the catalog read and the transaction. Roll back
    // the cursor too if the pass can no longer decide every import.
    require_starter(&rules, starter)?;
    if !include_demand && rules.iter().any(|r| r.conditions.min_demand.is_some()) {
        return Err("An import rule now requires demand. Retry the import pass.".into());
    }
    let mut matched = Vec::new();
    for (event, copy) in &imports {
        let Some(file) = files.get(copy) else {
            continue;
        };
        for rule in &rules {
            if let Some(evidence) = matches(&rule.conditions, file, policy) {
                matched.push((rule, file, evidence, Some(*event)));
            }
        }
    }
    let paths: Vec<String> = matched
        .iter()
        .filter_map(|(_, f, ..)| f.path.clone())
        .collect();
    let claims = store::claims_of(tx.conn(), &paths).await.map_err(db)?;
    // A pass after one that was cut short reads its imports again. The claim of the same rule
    // and import is that pass's entry: its row is written already.
    let own: HashSet<(String, i64, Option<i64>)> = claims.iter().cloned().collect();
    matched.retain(|(rule, file, _, event)| {
        file.path
            .as_ref()
            .is_none_or(|p| !own.contains(&(p.clone(), rule.id, *event)))
    });
    let mut sent: HashSet<String> = claims.iter().map(|(path, ..)| path.clone()).collect();
    let entries = apply(
        &mut tx, pool, policy, engines, sync, outbox, None, &flows, matched, &mut sent, None,
    )
    .await?;
    passed.logged = entries.len();
    passed.sent = entries.iter().filter(|e| e.claimed).count();
    store::insert_log(tx.conn(), &entries).await.map_err(db)?;
    tx.commit().await.map_err(db)?;
    Ok(passed)
}

/// Count all matching copies, retaining at most the requested sample in catalog order.
pub async fn matching(
    pool: &PgPool,
    conditions: &RuleConditions,
    policy: &Policy,
    sample_limit: usize,
) -> Result<(usize, Vec<(RuleFile, String)>), sqlx::Error> {
    use futures::TryStreamExt;
    let mut rows = catalog_store::rule_file_rows(
        pool,
        None,
        0,
        i64::MAX,
        None,
        conditions.min_demand.is_some(),
    );
    let mut count = 0;
    let mut sample = Vec::new();
    while let Some(row) = rows.try_next().await? {
        let file = RuleFile::of(row);
        if let Some(why) = matches(conditions, &file, policy) {
            count += 1;
            if sample.len() < sample_limit {
                sample.push((file, why));
            }
        }
    }
    Ok((count, sample))
}

/// What a run on request did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RequestRun {
    /// Matching files counted at the start of this sweep.
    pub matched: usize,
    /// Decisions logged this time, at most [`REQUEST_DECISIONS`].
    pub logged: usize,
    /// Successful claims in this request, at most [`REQUEST_MAX`].
    pub sent: usize,
    /// Counts by display reason in this request.
    pub skipped: BTreeMap<String, usize>,
    pub held: BTreeMap<String, usize>,
    /// Estimated unexamined matches remaining in the sweep, before eligibility checks.
    pub left: usize,
}

// Keep arbitrary worker messages, paths, tag names and key details out of run summaries.
// The file log retains the individual decisions.
fn receipt_reason(entry: &NewLog) -> &'static str {
    match entry.detail.as_deref().unwrap_or_default() {
        PROTECTED => PROTECTED,
        reason if reason.starts_with("Protected by tag ") => "Protected by tag",
        "Processing result" => "Processing result",
        "Sent before" => "Sent before",
        "Sending" => "Sending",
        QUEUED_BEFORE => QUEUED_BEFORE,
        OPEN_RUN => OPEN_RUN,
        SOURCE_CHANGED => SOURCE_CHANGED,
        NOT_STARTED => NOT_STARTED,
        triggers::NEEDS_APPLY => triggers::NEEDS_APPLY,
        triggers::NOT_RECORDED => triggers::NOT_RECORDED,
        triggers::FLOW_MISSING => triggers::FLOW_MISSING,
        "No file path" => "No file path",
        "No TMDB id" => "No TMDB id",
        "Read-only" => "Read-only",
        reason if reason.starts_with("Not in the key's grants") => "Missing permission",
        "Service not configured" => "Service not configured",
        "Integration sync is off" => "Integration sync is off",
        _ => "Other",
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ManualProgress {
    version: i32,
    generation: u64,
    after_copy: i64,
    through: i64,
    matched: usize,
    remaining: usize,
    /// A library rule's own: when its round reached the last file, what it left out in this
    /// round by reason, and why it starts nothing now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ended: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    held: BTreeMap<String, usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    waits: Option<String>,
}

/// Where a library rule stands: its last pass, read for its page.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LibraryRound {
    /// Matches still to check in this round.
    pub left: usize,
    /// When the round reached the last file. `None` while it goes on.
    pub ended: Option<DateTime<Utc>>,
    /// Files that could not start in this round, by reason.
    pub held: BTreeMap<String, usize>,
    /// Why the rule starts nothing now.
    pub waits: Option<String>,
}

/// The marker a library rule keeps its place in.
pub fn library_marker(rule: i64) -> String {
    format!("library-rule-{rule}")
}

/// The round a marker's value tells of, for the version of the rule in force.
pub fn library_round(value: &Value, version: i32) -> Option<LibraryRound> {
    let p: ManualProgress = serde_json::from_value(value.clone()).ok()?;
    (p.version == version).then_some(LibraryRound {
        left: p.remaining,
        ended: p.ended,
        held: p.held,
        waits: p.waits,
    })
}

struct ManualBatch {
    files: Vec<(RuleFile, String)>,
    through: i64,
    matched: usize,
    remaining: usize,
}

/// Count a new sweep once, and take at most `most` files of it. Later batches resume at the saved copy, recheck current facts,
/// and stop as soon as one more unclaimed match proves that another batch exists.
async fn manual_batch(
    pool: &PgPool,
    rule: &RuleRow,
    policy: &Policy,
    resume: Option<&ManualProgress>,
    most: usize,
) -> Result<ManualBatch, sqlx::Error> {
    use futures::TryStreamExt;
    let through = match resume {
        Some(progress) => progress.through,
        None => {
            sqlx::query_scalar::<_, i64>("SELECT COALESCE(max(id), 0) FROM copies")
                .fetch_one(pool)
                .await?
        }
    };
    let mut batch = ManualBatch {
        files: Vec::new(),
        through,
        matched: resume.map_or(0, |p| p.matched),
        remaining: 0,
    };
    let mut after = resume.map_or(0, |p| p.after_copy);
    while after < through {
        let page: Vec<_> = catalog_store::rule_file_rows(
            pool,
            None,
            after,
            through,
            Some(256),
            rule.conditions.min_demand.is_some(),
        )
        .try_collect()
        .await?;
        let Some(last) = page.last() else { break };
        after = last.id;
        let found: Vec<_> = page
            .into_iter()
            .map(RuleFile::of)
            .filter_map(|file| matches(&rule.conditions, &file, policy).map(|why| (file, why)))
            .collect();
        if resume.is_none() {
            batch.matched += found.len();
        }
        let paths: Vec<_> = found.iter().filter_map(|(f, _)| f.path.clone()).collect();
        let claimed: HashSet<_> = store::sent_paths(pool, &paths).await?.into_iter().collect();
        for (file, why) in found {
            if file.path.as_ref().is_some_and(|p| claimed.contains(p)) {
                continue;
            }
            if batch.files.len() < most {
                batch.files.push((file, why));
            } else if let Some(progress) = resume {
                batch.remaining = progress.remaining.saturating_sub(batch.files.len()).max(1);
                return Ok(batch);
            } else {
                batch.remaining += 1;
            }
        }
    }
    Ok(batch)
}

#[derive(Debug, thiserror::Error)]
pub enum RequestRunError {
    #[error("The rule or its batch changed. Reload its current state before running again.")]
    Changed,
    #[error("Recent demand is below this rule's minimum. Retry this import when demand recovers.")]
    Demand,
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error("{0}")]
    Queue(String),
}

/// Retry one import decision without touching either cursor. A still-held
/// import leaves no new log row. A successful retry keeps the original
/// receipt and writes the new claim and run in the same transaction.
#[allow(clippy::too_many_arguments)]
pub async fn retry_import(
    pool: &PgPool,
    journal: &Journal,
    engines: &EngineSet,
    policy: &Policy,
    rule: &RuleRow,
    entry: i64,
    sync: bool,
    outbox: &Outbox,
    actor: &str,
    starter: &dyn Starter,
) -> Result<Option<String>, RequestRunError> {
    let (original, mut snapshot) = {
        let mut conn = pool.acquire().await?;
        let original = store::held_imports(&mut conn, rule, &[entry])
            .await?
            .pop()
            .ok_or(RequestRunError::Changed)?;
        let snapshot = catalog_store::lock_rule_copy(
            &mut conn,
            original.copy_id,
            rule.conditions.min_demand.is_some(),
        )
        .await?
        .ok_or(RequestRunError::Changed)?;
        (original, snapshot)
    };
    if snapshot.file.import_identity != original.import_identity
        || snapshot.file.title_id != original.title_id
        || snapshot.file.full_path().as_deref() != Some(original.path.as_str())
    {
        return Err(RequestRunError::Changed);
    }
    let file = RuleFile::of(snapshot.file.clone());
    // Demand is a live condition, not a property of the held file. Compare
    // stable facts below and test the current window in apply after locking.
    snapshot.file.demand = 0;
    if rule
        .conditions
        .min_demand
        .is_some_and(|min| file.demand < i64::from(min))
    {
        return Err(RequestRunError::Demand);
    }
    let evidence = matches(&rule.conditions, &file, policy).ok_or(RequestRunError::Changed)?;
    let Some(applied) = store::last_apply(pool, &rule.flow).await? else {
        return Ok(None);
    };
    let flows = flow_plans(pool, engines, sync, Some(starter), &[(rule, &file)]).await?;
    let Some(Ok(plan)) = flows.prepared.get(&(rule.flow.clone(), file.copy)) else {
        return Ok(None);
    };
    if plan.worker != applied.integration
        || plan.flow_key != rule.flow
        || plan.source_path != original.path
        || plan.source_size != file.size
        || plan.title_id != Some(file.title.id)
    {
        return Err(RequestRunError::Changed);
    }
    let Some(print) = plan.planned_print.as_deref() else {
        return Ok(None);
    };
    if runs::source_print(&original.path, file.size)
        .await
        .ok()
        .as_deref()
        != Some(print)
    {
        return Ok(None);
    }
    // The manager and the file probe are slow. Never hold the journal across
    // those reads and never accept a changed receipt, rule or copy afterwards.
    let mut tx = journal.begin(pool).await?;
    if !store::lock_enabled_version(tx.conn(), rule.id, rule.version).await?
        || !store::same_worker_apply(
            tx.conn(),
            &rule.flow,
            plan.flow_version,
            &plan.worker,
            applied.id,
        )
        .await?
        || store::held_imports(tx.conn(), rule, &[entry])
            .await?
            .as_slice()
            != std::slice::from_ref(&original)
        || catalog_store::lock_rule_copy(tx.conn(), file.copy, false)
            .await?
            .as_ref()
            != Some(&snapshot)
    {
        return Err(RequestRunError::Changed);
    }
    sqlx::query("LOCK TABLE processing_protections IN SHARE MODE")
        .execute(tx.conn())
        .await?;
    let mut entries = apply(
        &mut tx,
        pool,
        policy,
        engines,
        sync,
        outbox,
        Some(actor),
        &flows,
        vec![(rule, &file, evidence, Some(original.event_id))],
        &mut HashSet::new(),
        None,
    )
    .await
    .map_err(RequestRunError::Queue)?;
    let Some(run) = entries.pop().filter(|e| e.claimed).and_then(|e| e.run_id) else {
        return Ok(None);
    };
    tx.commit().await?;
    Ok(Some(run))
}

/// Check up to [`REQUEST_DECISIONS`] unclaimed matches and queue up to [`REQUEST_MAX`],
/// each decided and logged like an import. The caller checks that the rule is on. The sends go to
/// `outbox`. Without a starter ([`request_run_with`]) a rule on one of Singularr's flows queues
/// nothing.
#[allow(clippy::too_many_arguments)]
pub async fn request_run(
    pool: &PgPool,
    journal: &Journal,
    engines: &EngineSet,
    policy: &Policy,
    rule: &RuleRow,
    sync: bool,
    outbox: &Outbox,
    actor: &str,
) -> Result<RequestRun, RequestRunError> {
    request_run_with(
        pool, journal, engines, policy, rule, sync, outbox, actor, None,
    )
    .await
}

/// [`request_run`], with what starts the runs of a rule that names one of Singularr's flows.
#[allow(clippy::too_many_arguments)]
pub async fn request_run_with(
    pool: &PgPool,
    journal: &Journal,
    engines: &EngineSet,
    policy: &Policy,
    rule: &RuleRow,
    sync: bool,
    outbox: &Outbox,
    actor: &str,
    starter: Option<&dyn Starter>,
) -> Result<RequestRun, RequestRunError> {
    run_with(
        pool,
        journal,
        engines,
        policy,
        rule,
        sync,
        outbox,
        Some(actor),
        starter,
    )
    .await
}

/// Why a library rule can start nothing at all now, before any file is read: its flow or its
/// service is not ready, or Singularr may not act on it. `None`: it can.
async fn library_waits(
    engines: &EngineSet,
    rule: &RuleRow,
    sync: bool,
    starter: Option<&dyn Starter>,
) -> Option<String> {
    let access = if triggers::names_a_flow(rule) {
        let Some(starter) = starter else {
            return Some(NOT_STARTED.to_string());
        };
        match starter.ready(&rule.flow).await {
            Ok(ready) => engines
                .access
                .of(&ready.worker)
                .of(super::controller_acts::ENQUEUE),
            Err(why) => return Some(why),
        }
    } else if engines.processor(&rule.service).is_none() {
        return Some("Service not configured".to_string());
    } else {
        engines.access.of(&rule.service).of("send")
    };
    if access != Access::Act {
        return Some("Read-only".to_string());
    }
    (!sync).then(|| "Integration sync is off".to_string())
}

/// What one pass over the library rules did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LibraryPassed {
    /// Library rules that are on.
    pub rules: usize,
    /// Files queued or sent.
    pub queued: usize,
}

/// One pass over the library rules that are on: each starts as many files as it has room for. A
/// rule changed while its files were read starts nothing, and the next pass reads it again. One
/// rule that fails does not keep the others from their turn.
pub async fn library_pass(
    pool: &PgPool,
    journal: &Journal,
    engines: &EngineSet,
    policy: &Policy,
    sync: bool,
    outbox: &Outbox,
    starter: Option<&dyn Starter>,
) -> Result<LibraryPassed, String> {
    let rules = store::library_rules(pool)
        .await
        .map_err(|e| e.to_string())?;
    let mut passed = LibraryPassed {
        rules: rules.len(),
        ..LibraryPassed::default()
    };
    let mut failed = None;
    for rule in &rules {
        match run_with(
            pool, journal, engines, policy, rule, sync, outbox, None, starter,
        )
        .await
        {
            Ok(ran) => passed.queued += ran.sent,
            Err(RequestRunError::Changed) => {}
            Err(e) => {
                tracing::warn!(rule = rule.id, error = %e, "a library rule's pass failed");
                failed = Some(e.to_string());
            }
        }
    }
    match failed {
        Some(why) => Err(why),
        None => Ok(passed),
    }
}

/// The files a library rule may start now: what its limit leaves beside the ones still open.
async fn room(conn: &mut sqlx::PgConnection, rule: &RuleRow) -> Result<usize, sqlx::Error> {
    let most = i64::from(rule.at_once.unwrap_or(AT_ONCE as i32));
    let open = store::open_of_rule(conn, rule.id).await?;
    Ok(usize::try_from(most - open).unwrap_or(0))
}

/// One batch of a rule over the files the libraries hold. A rule on request takes up to
/// [`REQUEST_MAX`] and logs each decision. A library rule takes what its limit leaves, begins
/// again [`ROUND_REST`] after its last file (at once when somebody asks), logs what it starts, and
/// counts the files it could not start in its marker.
#[allow(clippy::too_many_arguments)]
async fn run_with(
    pool: &PgPool,
    journal: &Journal,
    engines: &EngineSet,
    policy: &Policy,
    rule: &RuleRow,
    sync: bool,
    outbox: &Outbox,
    actor: Option<&str>,
    starter: Option<&dyn Starter>,
) -> Result<RequestRun, RequestRunError> {
    let library = rule.run_on == ON_LIBRARY;
    let marker = if library {
        library_marker(rule.id)
    } else {
        format!("manual-rule-{}", rule.id)
    };
    let previous = crate::core::markers::get(pool, "processing", &marker).await?;
    let progress: Option<ManualProgress> = previous
        .as_ref()
        .and_then(|v| serde_json::from_value(v.clone()).ok());
    let current = progress.as_ref().filter(|p| p.version == rule.version);
    let resume = current.filter(|p| p.after_copy > 0);
    let mut most = REQUEST_DECISIONS;
    if library {
        if let Some(why) = library_waits(engines, rule, sync, starter).await {
            if current.and_then(|p| p.waits.as_ref()) != Some(&why) {
                let mut next = after(progress.as_ref(), rule);
                if let Some(p) = current {
                    next.after_copy = p.after_copy;
                    next.through = p.through;
                    next.matched = p.matched;
                    next.remaining = p.remaining;
                    next.held = p.held.clone();
                }
                next.waits = Some(why);
                let mut tx = journal.begin(pool).await?;
                if store::advance_manual_batch(
                    tx.conn(),
                    &marker,
                    previous.as_ref(),
                    &serde_json::json!(&next),
                )
                .await?
                {
                    tx.commit().await?;
                }
            }
            return Ok(RequestRun::default());
        }
        let resting = actor.is_none()
            && current
                .and_then(|p| p.ended)
                .is_some_and(|at| Utc::now() - at < ROUND_REST);
        let free = {
            let mut conn = pool.acquire().await?;
            room(&mut conn, rule).await?
        };
        if resting || free == 0 {
            return Ok(RequestRun {
                left: resume.map_or(0, |p| p.remaining),
                ..RequestRun::default()
            });
        }
        // Some of them may be protected or unreadable: look at more than there is room for.
        most = (free * 2).clamp(10, REQUEST_DECISIONS);
    }
    let batch = manual_batch(pool, rule, policy, resume, most).await?;
    // Reserve this generation as complete. If the scan or claim limit leaves work,
    // save the last actual decision under the same marker lock before commit.
    let mut next = after(progress.as_ref(), rule);
    next.through = batch.through;
    next.matched = batch.matched;

    let candidates: Vec<(&RuleRow, &RuleFile)> =
        batch.files.iter().map(|(f, _)| (rule, f)).collect();
    let flows = flow_plans(pool, engines, sync, starter, &candidates).await?;
    // The scan holds no write lock. Recheck the rule and claim the generation before queuing
    // anything. Its acts, cursor, file log and receipt either all commit or all roll back.
    let mut tx = journal.begin(pool).await?;
    if !store::lock_enabled_version(tx.conn(), rule.id, rule.version).await?
        || !store::advance_manual_batch(
            tx.conn(),
            &marker,
            previous.as_ref(),
            &serde_json::json!(&next),
        )
        .await?
    {
        return Err(RequestRunError::Changed);
    }
    // The rule's row is locked: no other pass of it can start a file between this count and the
    // commit.
    let claims = if library {
        room(tx.conn(), rule).await?
    } else {
        REQUEST_MAX
    };
    if claims == 0 {
        return Ok(RequestRun::default());
    }
    let taken = batch
        .files
        .iter()
        .map(|(f, why)| (rule, f, why.clone(), None))
        .collect();
    let entries = apply(
        &mut tx,
        pool,
        policy,
        engines,
        sync,
        outbox,
        actor,
        &flows,
        taken,
        &mut HashSet::new(),
        Some(claims),
    )
    .await
    .map_err(RequestRunError::Queue)?;
    let mut result = RequestRun {
        matched: batch.matched,
        logged: entries.len(),
        sent: entries.iter().filter(|e| e.claimed).count(),
        left: batch.remaining + (batch.files.len() - entries.len()),
        ..RequestRun::default()
    };
    for entry in &entries {
        let counts = match entry.outcome {
            "skipped" => &mut result.skipped,
            "held" => &mut result.held,
            _ => continue,
        };
        *counts.entry(receipt_reason(entry).to_string()).or_default() += 1;
    }
    if result.left > 0 {
        next.after_copy = batch.files[result.logged - 1].0.copy;
        next.remaining = result.left;
    }
    if library {
        next.held = resume.map(|p| p.held.clone()).unwrap_or_default();
        for (why, n) in &result.held {
            *next.held.entry(why.clone()).or_default() += n;
        }
        next.ended = (result.left == 0).then(Utc::now);
    }
    if library || result.left > 0 {
        crate::core::markers::put(tx.conn(), "processing", &marker, &serde_json::json!(next))
            .await?;
    }
    if !library {
        store::insert_log(tx.conn(), &entries).await?;
    }
    if !library || result.sent > 0 || actor.is_some() {
        tx.append_one(crate::core::journal::event(
            "processing_rule_ran",
            "rule",
            rule.id,
            &triggers::acting(rule, actor),
            serde_json::json!({
                "version": rule.version, "matched": result.matched, "logged": result.logged,
                "sent": result.sent, "left": result.left, "skipped": result.skipped, "held": result.held
            }),
        ))
        .await?;
    }
    tx.commit().await?;
    Ok(result)
}

/// The progress after `previous`, with nothing done in it.
fn after(previous: Option<&ManualProgress>, rule: &RuleRow) -> ManualProgress {
    ManualProgress {
        version: rule.version,
        generation: previous.map_or(1, |p| p.generation + 1),
        after_copy: 0,
        through: 0,
        matched: 0,
        remaining: 0,
        ended: None,
        held: BTreeMap::new(),
        waits: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use singularr_core::release::{AudioCodec, Resolution, VideoCodec};

    fn file(
        name: &str,
        size: i64,
        library: &str,
        tags: &[&str],
        run_time: Option<&str>,
    ) -> RuleFile {
        let media = run_time.map(|t| serde_json::json!({"runTime": t}));
        RuleFile::of(RuleFileRow {
            demand: 0,
            id: 1,
            import_identity: Value::Null,
            title_id: 7,
            title: "Title".to_string(),
            kind: "movie".to_string(),
            tmdb_id: Some(603),
            year: Some(1999),
            library_id: library.to_string(),
            folder: Some("/movies/Title (1999)".to_string()),
            relative_path: name.to_string(),
            size_bytes: size,
            held: serde_json::to_value(singularr_core::release::parse(name)).unwrap(),
            indexer_flags: None,
            media_info: media,
            languages: Vec::new(),
            original_language: None,
            tags: tags.iter().map(|t| t.to_string()).collect(),
        })
    }

    #[test]
    fn demand_requires_a_positive_count_or_an_omitted_condition() {
        use serde_json::json;
        for bad in [
            json!(null),
            json!(0),
            json!(-1),
            json!(1.5),
            json!(4294967296_u64),
            json!("1"),
        ] {
            assert!(serde_json::from_value::<RuleConditions>(json!({"minDemand":bad})).is_err());
        }
        let old: RuleConditions = serde_json::from_value(json!({"file":{}})).unwrap();
        assert!(old.is_empty());
        assert!(
            serde_json::to_value(old)
                .unwrap()
                .get("minDemand")
                .is_none()
        );
        let threshold: RuleConditions = serde_json::from_value(json!({"minDemand":1})).unwrap();
        assert!(!threshold.is_empty());
    }

    const H264: &str = "Movie (1999) [Bluray-1080p][DTS-HD MA 5.1][x264]-GRP.mkv";
    const HEVC: &str = "Movie (1999) [WEBDL-2160p][DV HDR10][EAC3 Atmos 5.1][HEVC]-FLUX.mkv";

    #[test]
    fn a_condition_set_is_held_against_known_files() {
        let policy = crate::policy::ActivePolicy::builtin().policy;
        let plain = file(H264, 20_000_000_000, "movies", &[], Some("2:00:00"));
        let uhd = file(HEVC, 9_000_000_000, "movies-4k", &["keep"], None);
        assert_eq!(
            plain.path.as_deref(),
            Some(format!("/movies/Title (1999)/{H264}").as_str())
        );
        // A codec and a resolution, in the policy's own words.
        let to_hevc = RuleConditions {
            file: Condition {
                video_codec: vec![VideoCodec::H264],
                resolution: vec![Resolution::R1080],
                ..Condition::default()
            },
            ..RuleConditions::default()
        };
        assert!(matches(&to_hevc, &plain, &policy).is_some());
        assert_eq!(matches(&to_hevc, &uhd, &policy), None);
        // Audio and a library; a title tag; dynamic range.
        let atmos = RuleConditions {
            file: Condition {
                audio_codec: vec![AudioCodec::Eac3],
                atmos: Some(true),
                ..Condition::default()
            },
            libraries: vec!["movies-4k".to_string()],
            ..RuleConditions::default()
        };
        let why = matches(&atmos, &uhd, &policy).unwrap();
        assert!(why.starts_with("library movies-4k"), "{why}");
        assert_eq!(matches(&atmos, &plain, &policy), None);
        let mut elsewhere = atmos.clone();
        elsewhere.libraries = vec!["movies".to_string()];
        assert_eq!(matches(&elsewhere, &uhd, &policy), None);
        let tagged = RuleConditions {
            file: serde_json::from_value(serde_json::json!({"title_tag": ["keep"], "sdr": false}))
                .unwrap(),
            ..RuleConditions::default()
        };
        assert!(matches(&tagged, &uhd, &policy).is_some());
        assert_eq!(matches(&tagged, &plain, &policy), None);
        // A release group, or a list of them; size.
        let groups = RuleConditions {
            file: serde_json::from_value(
                serde_json::json!({"group": ["flux", "NTb"], "min_size_gb": 5.0}),
            )
            .unwrap(),
            ..RuleConditions::default()
        };
        assert!(matches(&groups, &uhd, &policy).is_some());
        assert_eq!(matches(&groups, &plain, &policy), None);
        // Bitrate: 20 GB over two hours is about 22.2 Mbit/s; without a running time it is
        // not known, and nothing that asks for it matches.
        let heavy = RuleConditions {
            min_bitrate: Some(20.0),
            ..RuleConditions::default()
        };
        assert_eq!(
            matches(&heavy, &plain, &policy).as_deref(),
            Some("22.2 Mbit/s")
        );
        assert_eq!(matches(&heavy, &uhd, &policy), None);
        let light = RuleConditions {
            max_bitrate: Some(10.0),
            ..RuleConditions::default()
        };
        assert_eq!(matches(&light, &plain, &policy), None);
        // A trait of the policy, by its id: a named condition.
        let first = policy.traits.first().unwrap();
        let by_trait = RuleConditions {
            traits: vec![first.id.clone()],
            ..RuleConditions::default()
        };
        let carriers = [&plain, &uhd]
            .into_iter()
            .filter(|f| first.when.matches(&f.held, &f.ctx).is_some())
            .count();
        let matched = [&plain, &uhd]
            .into_iter()
            .filter(|f| matches(&by_trait, f, &policy).is_some())
            .count();
        assert_eq!(matched, carriers);
        // Nothing asked matches everything, and such a rule is refused when it is saved.
        assert!(RuleConditions::default().is_empty() && !to_hevc.is_empty());
        assert_eq!(
            matches(&RuleConditions::default(), &plain, &policy).as_deref(),
            Some("always")
        );
        // Running times as the managers write them.
        assert_eq!(seconds("1:43:34"), Some(6214));
        assert_eq!(seconds("43:34"), Some(2614));
        assert_eq!(seconds("soon"), None);
        assert_eq!(seconds("0:00"), None);
        // The language is strict: a field it does not know is refused.
        assert!(
            serde_json::from_value::<RuleConditions>(
                serde_json::json!({"file": {"codec": ["H264"]}})
            )
            .is_err()
        );
    }

    #[test]
    fn a_condition_on_tracks_asks_only_what_is_known() {
        use serde_json::json;
        let policy = crate::policy::ActivePolicy::builtin().policy;
        let of = |media: Value, original: Option<&str>| {
            let mut f = file(H264, 1, "movies", &[], None);
            f.dub_first = dub_first(Some(&media), original);
            f.extra_dubs = extra_dubs(Some(&media), original);
            f.audio = audio(Some(&media));
            f.unmarked_forced = media["unmarkedForced"].as_bool();
            f.image_subtitles = image_subtitles(Some(&media));
            f
        };
        let dub = |asked| RuleConditions {
            dub_first: Some(asked),
            ..RuleConditions::default()
        };
        let images = |asked| RuleConditions {
            image_subtitles: Some(asked),
            ..RuleConditions::default()
        };
        let extra = |asked| RuleConditions {
            extra_dubs: Some(asked),
            ..RuleConditions::default()
        };
        let forced = |asked| RuleConditions {
            unmarked_forced: Some(asked),
            ..RuleConditions::default()
        };
        let says = |c: &RuleConditions, f: &RuleFile| matches(c, f, &policy);
        // German plays first, English is there: a dub of an English title, not of a German one.
        let two = json!({"audioLanguages": "German/English", "defaultAudioLanguage": "German"});
        let english = of(two.clone(), Some("en"));
        assert_eq!(
            says(&dub(true), &english).as_deref(),
            Some("dub plays first")
        );
        assert_eq!(says(&dub(false), &english), None);
        let german = of(two.clone(), Some("German"));
        assert_eq!(says(&dub(true), &german), None);
        assert!(says(&dub(false), &german).is_some());
        // The original is not in the file: no flow can bring it back.
        let alone = json!({"audioLanguages": "German", "defaultAudioLanguage": "German"});
        assert_eq!(says(&dub(true), &of(alone, Some("English"))), None);
        // One Norwegian and one Chinese, as the managers name them.
        let nb = json!({"audioLanguages": "nob/eng", "defaultAudioLanguage": "nob"});
        assert_eq!(says(&dub(true), &of(nb, Some("no"))), None);
        // Not known: neither way.
        for f in [
            of(json!({"audioLanguages": "German/English"}), Some("English")),
            of(two, None),
            file(H264, 1, "movies", &[], None),
        ] {
            assert_eq!((says(&dub(true), &f), says(&dub(false), &f)), (None, None));
        }
        // The original plays first: another language beside it is an extra dub, a commentary in one
        // is none.
        let first = |main: &str| {
            let media = json!({"audioLanguages": "English/German", "mainAudioLanguages": main,
                               "defaultAudioLanguage": "English"});
            of(media, Some("en"))
        };
        assert_eq!(
            says(&extra(true), &first("English/German")).as_deref(),
            Some("extra dubs")
        );
        assert_eq!(says(&extra(true), &first("English")), None);
        assert!(says(&extra(false), &first("English")).is_some());
        let listed = json!({"audioLanguages": "English/und/German", "defaultAudioLanguage": "eng"});
        assert!(says(&extra(true), &of(listed.clone(), Some("English"))).is_some());
        assert!(says(&extra(true), &german).is_some());
        assert_eq!(says(&extra(true), &english), None);
        assert_eq!(says(&extra(false), &of(listed, None)), None);
        // One of the tracks is asked for, whichever plays first.
        let lossless = RuleConditions {
            any_audio: vec![AudioCodec::TrueHd, AudioCodec::DtsHdMa],
            ..RuleConditions::default()
        };
        assert!(!lossless.is_empty());
        let sound = |media: Value| says(&lossless, &of(media, None));
        let both = json!({"audioCodec": "eac3", "mainAudio": ["eac3", "truehd Atmos"]});
        assert_eq!(sound(both).as_deref(), Some("TrueHD audio"));
        assert_eq!(
            sound(json!({"audioCodec": "eac3", "mainAudio": ["eac3"]})),
            None
        );
        assert!(sound(json!({"audioCodec": "DTS-HD MA"})).is_some());
        assert_eq!(sound(json!({})), None);
        let marked = |unmarked: Value| of(json!({"unmarkedForced": unmarked}), None);
        assert_eq!(
            says(&forced(true), &marked(json!(true))).as_deref(),
            Some("unmarked forced subtitles")
        );
        assert_eq!(says(&forced(true), &marked(json!(false))), None);
        assert_eq!(says(&forced(false), &marked(Value::Null)), None);
        let tracks = |t: Value| of(json!({"subtitleTracks": t}), None);
        let pgs = tracks(json!([{"codec": "srt"}, {"codec": "pgs", "external": false}]));
        assert_eq!(
            says(&images(true), &pgs).as_deref(),
            Some("image subtitles")
        );
        assert_eq!(says(&images(false), &pgs), None);
        for none in [json!([]), json!([{"codec": "vobsub", "external": true}])] {
            let f = tracks(none);
            assert_eq!(says(&images(true), &f), None);
            assert!(says(&images(false), &f).is_some());
        }
        let unknown = file(H264, 1, "movies", &[], None);
        assert_eq!(says(&images(false), &unknown), None);
        // Old rules read and write as they did.
        let old: RuleConditions = serde_json::from_value(json!({"file": {}})).unwrap();
        assert!(old.is_empty());
        for (key, asked) in [
            ("dubFirst", dub(false)),
            ("extraDubs", extra(false)),
            ("unmarkedForced", forced(false)),
            ("imageSubtitles", images(false)),
        ] {
            assert!(!asked.is_empty(), "{key}");
            assert_eq!(serde_json::to_value(&asked).unwrap()[key], false);
            assert!(serde_json::to_value(&old).unwrap().get(key).is_none());
        }
    }

    #[test]
    fn an_on_rule_sends_only_what_it_may() {
        let rule = |enabled: bool| RuleRow {
            id: 1,
            name: "Convert".to_string(),
            enabled,
            run_on: ON_IMPORT.to_string(),
            at_once: None,
            conditions: RuleConditions::default(),
            service: "bridge".to_string(),
            flow: "hevc".to_string(),
            version: 1,
            created_at: Utc::now(),
            created_by: "user:owner".to_string(),
            updated_at: Utc::now(),
            updated_by: "user:owner".to_string(),
        };
        let plain = file(H264, 1, "movies", &[], None);
        let facts = Facts {
            processor: None,
            access: Access::Read,
            sync: true,
            sent_before: false,
            processed: false,
        };
        // Off: shadow, whatever else holds.
        assert_eq!(decide(&rule(false), &plain, facts), Decision::Shadow);
        // On, without its service.
        assert_eq!(
            decide(&rule(true), &plain, facts),
            Decision::Held("Service not configured".to_string())
        );
    }
}
