//! Flows: what processing does to a file, as a person edits it (`.agent/topics/processing-controller.md`,
//! sections 4 to 6).
//!
//! A [`Flow`] has a key, a name, what it applies to (a [`Condition`]), ordered [`Step`]s with
//! their settings, and an [`Output`]. It reads and writes as a TOML file ([`Flow::from_toml`],
//! [`Flow::to_toml`]); a round trip keeps every field. [`Flow::check`] holds it to the refusals
//! at save. [`Flow::resolve`] gives the settings one file gets by its height and kind, and
//! [`words::settings`] says them in words, one per key, for the pages and for the parity with
//! the worker flows a flow replaces. [`Flow::steps_hash`] names the order and kinds of the
//! steps, and whether the node places the output: the Tdarr graph of a toolkit flow depends on
//! nothing else. [`compile`] writes the Tdarr flow and libraries.
//!
//! A flow's text is held to how deep a flow nests before a parser reads it, and its conditions
//! to [`DEEPEST_CONDITION`] levels of `not` and `any` before it is read as a flow: the readers
//! of a condition call themselves once per level.

use crate::policy;
use crate::release::Resolution;
use serde::de::{self, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeMap;
use std::fmt;

pub mod compare;
pub mod compile;
mod condition;
pub mod languages;
pub mod name;
pub mod native;
pub mod run;
pub mod schema;
pub mod verify;
pub mod words;

#[cfg(test)]
mod tests;

pub use condition::{Condition, FileFacts, Range};

/// The longest key, name, reason, template, word or release group a flow takes.
const LONGEST: usize = 120;
/// The longest folder, pattern or `why` a flow takes.
const LONGEST_TEXT: usize = 400;
/// The most steps a flow takes.
const MOST_STEPS: usize = 32;
/// The most entries one list of a flow holds: roots, managers, schedule windows, replaced
/// folders, reasons, languages, release groups, a condition's words.
const MOST_ITEMS: usize = 64;
/// The deepest a condition nests `not` and `any`.
pub const DEEPEST_CONDITION: usize = 16;
/// What a flow's text may hold, outside strings and comments, before a parser reads it: open
/// brackets at once, dots in one key, and `not` or `any` keys in all.
const MOST_BRACKETS: usize = 32;
const MOST_DOTS: usize = 8;
const MOST_NESTING_KEYS: usize = 64;
/// The tokens a name template takes.
pub const NAME_TOKENS: [&str; 12] = [
    "title",
    "year",
    "edition",
    "quality",
    "audio",
    "video",
    "hdr",
    "group",
    "season",
    "episode",
    "episode_title",
    "name",
];
/// The word for the source's own release group in an output's `group` list.
pub const SOURCE_GROUP: &str = "source";
/// The presets a video setting names, as the encoders name them: NVENC's `p1` (fastest) to `p7`
/// (`ffmpeg -h encoder=hevc_nvenc`), and the x264 and x265 presets from `ultrafast` to `placebo`
/// (x265's documentation, Presets), which QSV takes from `veryfast` to `veryslow`.
pub const PRESETS: [&str; 17] = [
    "p1",
    "p2",
    "p3",
    "p4",
    "p5",
    "p6",
    "p7",
    "ultrafast",
    "superfast",
    "veryfast",
    "faster",
    "fast",
    "medium",
    "slow",
    "slower",
    "veryslow",
    "placebo",
];
/// The most `by_condition` overrides one video setting holds: a native flow makes eight
/// variants at most (`.agent/topics/processing-pipelines.md`, section 5.1).
pub const MOST_CONDITIONS: usize = 8;

/// Why a flow did not read or was not saved.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FlowError {
    /// The text is not a flow file: the TOML or one of its fields does not read.
    #[error("the flow file does not read: {0}")]
    Read(String),
    /// A field is wrong; the text names it.
    #[error("{0}")]
    Invalid(String),
    /// A field is wrong, and where it lies; the text names it.
    #[error("{1}")]
    At(Spot, String),
    /// One of the refusals at save.
    #[error("{0}")]
    Refused(Refusal),
}

impl FlowError {
    /// Where the problem lies, when it lies in one place.
    pub fn spot(&self) -> Option<Spot> {
        match self {
            FlowError::At(spot, _) => Some(spot.clone()),
            FlowError::Refused(r) => Some(r.spot()),
            FlowError::Read(_) | FlowError::Invalid(_) => None,
        }
    }

    /// A field problem with no place of its own is put at `spot`; a placed one stays where it
    /// is.
    fn at(self, spot: Spot) -> FlowError {
        match self {
            FlowError::Invalid(why) => FlowError::At(spot, why),
            other => other,
        }
    }

    /// A field problem of an override's settings is put in the override's column.
    fn over(self, column: String) -> FlowError {
        match self {
            FlowError::At(spot, why) if spot.over.is_none() => FlowError::At(
                Spot {
                    over: Some(column),
                    ..spot
                },
                why,
            ),
            other => other,
        }
    }
}

/// Where a problem of a flow lies, so a page shows it at its field: a step, the part of it that
/// holds the field, the column of an override, and the field. The field is named as the form of
/// the flow names it ([`schema`]): a setting's key (`quality`), the output's (`output.to`), or
/// the flow's own (`key`, `name`, `applies`, `steps`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Spot {
    /// The step, from 1. `None`: the flow's own field, or the output's.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step: Option<usize>,
    /// The part of a step its field sits in: a probe's `probe`, `under` or `over`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
    /// The column of the override its field sits in: `2160p`, `episode`, `episode 1080p`, or
    /// `condition 1` for the first of `by_condition`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub over: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
}

impl Spot {
    /// A field of the flow, or of its output (`output.to`).
    fn field(field: &str) -> Spot {
        Spot {
            field: Some(field.to_string()),
            ..Spot::default()
        }
    }

    /// A step, from 1.
    fn step(n: usize) -> Spot {
        Spot {
            step: Some(n),
            ..Spot::default()
        }
    }

    /// A field of a step, from 1, in a part of it: `video` or none is the step's own settings.
    fn in_step(n: usize, part: &str, field: &str) -> Spot {
        Spot {
            step: Some(n),
            part: (!part.is_empty() && part != "video").then(|| part.to_string()),
            over: None,
            field: Some(field.to_string()),
        }
    }
}

/// The refusals at save (`.agent/topics/processing-controller.md`, section 5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// A smart step on an installation where no node runs the toolkit. `step` counts from 1.
    SmartWithoutToolkit { step: usize, kind: StepKind },
    /// Video that is copied and scaled.
    CopyWithScale { step: usize },
    /// A quality search beside video settings that copy Dolby Vision.
    QualitySearchWithDolbyVisionCopy { step: usize },
    /// An output imported through a manager, on a flow that serves a folder library.
    ManagerForFolderLibrary,
    /// A step that runs in the step runner, on an installation where no node runs it: the flow
    /// saves as a draft, and Apply refuses it ([`Flow::draft`]). `step` counts from 1; `None`
    /// for a step the compiler adds (`join`).
    NeedsRunner { step: Option<usize>, kind: StepKind },
    /// An audio step confirms a language by speech, and neither the worker nor a connected service
    /// can.
    NeedsSpeech { step: usize },
    /// A launcher cannot add a compatibility track to copied audio.
    CopyWithCompat { step: usize },
    /// A flow the native form makes, whose video settings resolve more ways than
    /// [`native::MOST_VARIANTS`]: one Tdarr flow each is too many. `step` counts from 1.
    TooManyVariants { step: usize, count: usize },
}

/// What Apply of a draft answers, and what a step that needs the step runner reads where no node
/// runs it.
pub const NEEDS_RUNNER: &str = "Needs the step runner";

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::SmartWithoutToolkit { step, kind } => write!(
                f,
                "Step {step} ({}) needs the toolkit, and no Tdarr node runs it.",
                kind.label()
            ),
            Refusal::CopyWithScale { step } => {
                write!(f, "Step {step} copies the video, so it cannot scale it.")
            }
            Refusal::QualitySearchWithDolbyVisionCopy { step } => write!(
                f,
                "Step {step} searches the quality, and the video copies Dolby Vision."
            ),
            Refusal::ManagerForFolderLibrary => {
                f.write_str("The output goes to a manager, and the flow serves a folder library.")
            }
            Refusal::NeedsRunner { .. } => f.write_str(NEEDS_RUNNER),
            Refusal::NeedsSpeech { step } => write!(
                f,
                "Step {step}: a language confirmed by speech needs a connected Whisper service."
            ),
            Refusal::CopyWithCompat { step } => write!(
                f,
                "Step {step} copies audio. Remove the compatibility track or use native Tdarr plugins."
            ),
            Refusal::TooManyVariants { step, count } => write!(
                f,
                "{}. Step {step} makes {count} variants; a stock Tdarr takes {} at most.",
                native::TOO_MANY_VARIANTS,
                native::MOST_VARIANTS
            ),
        }
    }
}

impl Refusal {
    /// Where the refusal lies.
    pub fn spot(&self) -> Spot {
        match self {
            Refusal::SmartWithoutToolkit { step, .. }
            | Refusal::NeedsRunner {
                step: Some(step), ..
            }
            | Refusal::QualitySearchWithDolbyVisionCopy { step }
            | Refusal::TooManyVariants { step, .. } => Spot::step(*step),
            // A step the compiler adds follows from the steps: the flow's `steps`.
            Refusal::NeedsRunner { step: None, .. } => Spot::field("steps"),
            Refusal::NeedsSpeech { step } => Spot::in_step(*step, "", "asr"),
            Refusal::CopyWithCompat { step } => Spot::in_step(*step, "", "compat"),
            Refusal::CopyWithScale { step } => Spot {
                field: Some("scale".to_string()),
                ..Spot::step(*step)
            },
            Refusal::ManagerForFolderLibrary => Spot::field("output.to"),
        }
    }
}

fn invalid(why: impl Into<String>) -> FlowError {
    FlowError::Invalid(why.into())
}

/// A field problem, at the field of the flow or of its output it lies at.
fn invalid_at(field: &str, why: impl Into<String>) -> FlowError {
    FlowError::At(Spot::field(field), why.into())
}

/// A flow's key: lowercase letters, digits and hyphens, at most 48, starting and ending with a
/// letter or a digit. Tdarr's ids are made of it.
pub fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 48
        && key
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !key.starts_with('-')
        && !key.ends_with('-')
}

/// A queue root's id: lowercase letters and digits, at most 16. A library's id is the flow's
/// key and the root's id joined by a hyphen, so a root's id holds none: no two flows and roots
/// make the same library id.
pub fn valid_root_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 16
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
}

/// The two height classes settings can differ by: 2160p, and 1080p and below.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Height {
    #[serde(rename = "1080p")]
    P1080,
    #[serde(rename = "2160p")]
    P2160,
}

impl Height {
    pub const ALL: [Height; 2] = [Height::P1080, Height::P2160];

    pub fn label(self) -> &'static str {
        match self {
            Height::P1080 => "1080p",
            Height::P2160 => "2160p",
        }
    }

    /// The class of a picture: 2160p when it is wider than 2560 or taller than 1440, else 1080p
    /// and below. The width decides for a cropped picture: 3840x1600 is 2160p.
    pub fn of_frame(width: u32, height: u32) -> Height {
        if width > 2560 || height > 1440 {
            Height::P2160
        } else {
            Height::P1080
        }
    }

    /// The class of a resolution the policy reads from a name or a probe.
    pub fn of_resolution(r: Resolution) -> Height {
        if r == Resolution::R2160 {
            Height::P2160
        } else {
            Height::P1080
        }
    }
}

/// What a file is to its manager.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Movie,
    Episode,
}

impl Kind {
    pub const ALL: [Kind; 2] = [Kind::Movie, Kind::Episode];

    pub fn label(self) -> &'static str {
        match self {
            Kind::Movie => "movie",
            Kind::Episode => "episode",
        }
    }
}

/// A flow as a person edits it. Its JSON form (the API's, a saved version's) has these field
/// names; its file form is [`Flow::from_toml`]'s.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Flow {
    pub key: String,
    pub name: String,
    /// The files it fits. Empty: every file.
    #[serde(default, skip_serializing_if = "Condition::is_empty")]
    pub applies: Condition,
    /// The manager integrations whose files it takes, by id. `None`: every manager. Empty: no
    /// manager (a flow for folder libraries).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managers: Option<Vec<String>>,
    /// The queue roots it serves, by id. `None`: every root of the installation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roots: Option<Vec<String>>,
    /// The hours Tdarr may work its libraries. Empty: every hour.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub schedule: Vec<Window>,
    pub steps: Vec<Step>,
    pub output: Output,
    /// The worker libraries it takes over, by their folders. The parity compares the settings of
    /// their flows with this flow's.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replaces: Vec<Replaced>,
    /// Why a setting differs from the worker flows it replaces, by the setting's key
    /// ([`words::Setting`]): for every library it replaces, unless the library says its own.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub why: BTreeMap<String, String>,
}

/// A flow as its file holds it: `[flow]`, `[[step]]`, `[output]` and `[[replaces]]`.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    flow: Head,
    #[serde(default, rename = "step")]
    steps: Vec<Step>,
    output: Output,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    replaces: Vec<Replaced>,
}

/// The `[flow]` table of a flow file.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Head {
    key: String,
    name: String,
    #[serde(default, skip_serializing_if = "Condition::is_empty")]
    applies: Condition,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    managers: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    roots: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    schedule: Vec<Window>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    why: BTreeMap<String, String>,
}

/// An hour window of a schedule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Window {
    /// The days it holds on. Empty: every day.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub days: Vec<Day>,
    /// The first hour, 0 to 23.
    pub from: u8,
    /// The hour it ends at, 1 to 24. A window whose end is not after its start runs past
    /// midnight.
    pub to: u8,
}

impl Window {
    /// Whether the window holds the hour that starts at `hour` on `day`.
    pub fn holds(&self, day: Day, hour: u8) -> bool {
        if !self.days.is_empty() && !self.days.contains(&day) {
            return false;
        }
        if self.from < self.to {
            (self.from..self.to).contains(&hour)
        } else {
            hour >= self.from || hour < self.to
        }
    }
}

/// A day of the week.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Day {
    Sun,
    Mon,
    Tue,
    Wed,
    Thu,
    Fri,
    Sat,
}

impl Day {
    /// In Tdarr's order, which is its schedule's.
    pub const ALL: [Day; 7] = [
        Day::Sun,
        Day::Mon,
        Day::Tue,
        Day::Wed,
        Day::Thu,
        Day::Fri,
        Day::Sat,
    ];

    /// Tdarr's word for the day in a schedule's slot ids.
    pub fn tdarr(self) -> &'static str {
        match self {
            Day::Sun => "Sun",
            Day::Mon => "Mon",
            Day::Tue => "Tue",
            Day::Wed => "Wed",
            Day::Thu => "Thur",
            Day::Fri => "Fri",
            Day::Sat => "Sat",
        }
    }
}

/// A worker library a flow takes over.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Replaced {
    /// The library's folder.
    pub folder: String,
    /// What its files are, for the settings they get.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<Kind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<Height>,
    /// Why a setting differs from the worker flow's, by the setting's key ([`words::Setting`]).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub why: BTreeMap<String, String>,
}

/// One step of the catalog.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Step {
    Check(Box<Check>),
    Video(Video),
    ChooseByProbe(Box<ChooseByProbe>),
    QualitySearch(QualitySearch),
    Audio(Audio),
    Subtitles(Subtitles),
    Container(Container),
    Verify(Verify),
}

/// Where a step runs (`.agent/topics/processing-pipelines.md`, section 5): decisions and the
/// checks of the output are Singularr's, at the plan and at the hand-back; a transformation runs
/// on the node, in Tdarr's own plugins where they make it with fixed inputs, else in the step
/// runner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Runs {
    Singularr,
    Tdarr,
    Runner,
}

impl Runs {
    pub fn id(self) -> &'static str {
        match self {
            Runs::Singularr => "singularr",
            Runs::Tdarr => "tdarr",
            Runs::Runner => "runner",
        }
    }

    /// Its name on a page.
    pub fn label(self) -> &'static str {
        match self {
            Runs::Singularr => "Singularr",
            Runs::Tdarr => "Tdarr",
            Runs::Runner => "Step runner",
        }
    }
}

/// The kind of a step a run goes through: the catalog's, and the three the compiler adds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepKind {
    Check,
    Video,
    ChooseByProbe,
    QualitySearch,
    Audio,
    Subtitles,
    /// The output's container.
    Container,
    /// The compiler's: video, audio, subtitles, chapters and attachments into one file.
    Join,
    Verify,
    /// The compiler's: the output is left in the run folder and named in `result.json`.
    Result,
    /// The compiler's, after Result when the node places the output (`to = in_place` or
    /// `folder`): the output in the library file's place or in the folder, the source to the
    /// recycle folder.
    Place,
}

impl StepKind {
    /// The word in a flow file and in `run.json`.
    pub fn id(self) -> &'static str {
        match self {
            StepKind::Check => "check",
            StepKind::Video => "video",
            StepKind::ChooseByProbe => "choose_by_probe",
            StepKind::QualitySearch => "quality_search",
            StepKind::Audio => "audio",
            StepKind::Subtitles => "subtitles",
            StepKind::Container => "container",
            StepKind::Join => "join",
            StepKind::Verify => "verify",
            StepKind::Result => "result",
            StepKind::Place => "place",
        }
    }

    /// The name on a page and on Tdarr's node.
    pub fn label(self) -> &'static str {
        match self {
            StepKind::Check => "Check",
            StepKind::Video => "Video",
            StepKind::ChooseByProbe => "Choose by probe",
            StepKind::QualitySearch => "Quality search",
            StepKind::Audio => "Audio",
            StepKind::Subtitles => "Subtitles",
            StepKind::Container => "Container",
            StepKind::Join => "Join",
            StepKind::Verify => "Verify",
            StepKind::Result => "Result",
            StepKind::Place => "Place",
        }
    }

    /// A step of this kind makes a part of the output: video, audio or subtitles. `join` puts
    /// those parts together after the last of them, and `verify` checks them after that.
    pub fn makes(self) -> bool {
        matches!(
            self,
            StepKind::Video
                | StepKind::ChooseByProbe
                | StepKind::QualitySearch
                | StepKind::Audio
                | StepKind::Subtitles
        )
    }

    /// Where a step of a kind the compiler adds runs: `join` in the step runner, `result` on
    /// Tdarr (its graph leaves the output in the run folder), `place` in Singularr's placement
    /// worker. A kind of the catalog runs where its settings say ([`Step::runs`]); this is where
    /// it runs with none set.
    pub fn runs(self) -> Runs {
        match self {
            StepKind::Check | StepKind::Place => Runs::Singularr,
            StepKind::ChooseByProbe | StepKind::QualitySearch | StepKind::Join => Runs::Runner,
            StepKind::Video
            | StepKind::Audio
            | StepKind::Subtitles
            | StepKind::Container
            | StepKind::Result => Runs::Tdarr,
            StepKind::Verify => Runs::Singularr,
        }
    }
}

/// Stop or skip the file when a condition holds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Check {
    pub when: Condition,
    pub then: Then,
    /// Why, in a few words: the run's reason when the check holds.
    pub reason: String,
}

/// What a check that holds does: the run closes Not needed, or fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Then {
    Skip,
    Stop,
}

impl Then {
    pub fn id(self) -> &'static str {
        match self {
            Then::Skip => "skip",
            Then::Stop => "stop",
        }
    }
}

/// Video settings. Every field is optional, so the same shape is a step, an override in
/// `by_height`, `by_kind` or `by_condition`, and each of a probe's two settings: a field an
/// override sets replaces the one below it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Video {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codec: Option<Codec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality: Option<Quality>,
    /// The ceiling on the video bitrate. An empty cap is none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cap: Option<Cap>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bit_depth: Option<BitDepth>,
    /// The encoder's preset, one of [`PRESETS`] (`p7`). A stored flow may hold another word: it
    /// reads, and the checks at save refuse it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    /// Scale a larger picture down to this. `None`: the source's size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<Scale>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hdr: Option<Hdr>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dolby_vision: Option<DolbyVision>,
    /// Settings for 2160p and for 1080p and below, laid over these.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by_height: Option<Box<ByHeight>>,
    /// Settings for movies and for episodes, laid over these and `by_height`. Each may hold a
    /// `by_height` of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by_kind: Option<Box<ByKind>>,
    /// Settings for the files a condition holds for, each with its `when`, laid over every other:
    /// the first that holds for a file is its. The plan decides, with the file's facts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub by_condition: Vec<Video>,
    /// The files an override of `by_condition` is for. Set there alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<Box<Condition>>,
}

/// Video settings by height class.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ByHeight {
    #[serde(rename = "1080p", default, skip_serializing_if = "Option::is_none")]
    pub p1080: Option<Video>,
    #[serde(rename = "2160p", default, skip_serializing_if = "Option::is_none")]
    pub p2160: Option<Video>,
}

impl ByHeight {
    pub fn of(&self, h: Height) -> Option<&Video> {
        match h {
            Height::P1080 => self.p1080.as_ref(),
            Height::P2160 => self.p2160.as_ref(),
        }
    }
}

/// Video settings by kind.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ByKind {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub movie: Option<Video>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub episode: Option<Video>,
}

impl ByKind {
    pub fn of(&self, k: Kind) -> Option<&Video> {
        match k {
            Kind::Movie => self.movie.as_ref(),
            Kind::Episode => self.episode.as_ref(),
        }
    }
}

/// The video codec a step makes. `copy` keeps the source's video. The encoder follows the
/// node: NVENC, QSV, VAAPI or software.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Codec {
    Hevc,
    Av1,
    H264,
    Copy,
}

impl Codec {
    pub fn id(self) -> &'static str {
        match self {
            Codec::Hevc => "hevc",
            Codec::Av1 => "av1",
            Codec::H264 => "h264",
            Codec::Copy => "copy",
        }
    }
}

/// The quality of an encode: a constant quality, a constant quantizer, or a bitrate with its
/// peak. Exactly one of the three forms.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Quality {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cq: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qp: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vbr_kbps: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_kbps: Option<u32>,
}

/// The ceiling on the video bitrate: a share of the source's video bitrate, a bitrate, or both
/// (the lower holds).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cap {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub of_source: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_kbps: Option<u32>,
}

impl Cap {
    pub fn is_empty(&self) -> bool {
        self.of_source.is_none() && self.max_kbps.is_none()
    }
}

/// The bit depth of the video made: the source's, or 10. Written `"source"` or `10`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BitDepth {
    Source,
    Ten,
}

impl BitDepth {
    pub fn id(self) -> &'static str {
        match self {
            BitDepth::Source => "source",
            BitDepth::Ten => "10",
        }
    }
}

impl Serialize for BitDepth {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            BitDepth::Source => s.serialize_str("source"),
            BitDepth::Ten => s.serialize_u8(10),
        }
    }
}

impl<'de> Deserialize<'de> for BitDepth {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl Visitor<'_> for V {
            type Value = BitDepth;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("`source` or 10")
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<BitDepth, E> {
                match v {
                    "source" => Ok(BitDepth::Source),
                    "10" => Ok(BitDepth::Ten),
                    _ => Err(E::invalid_value(de::Unexpected::Str(v), &self)),
                }
            }
            fn visit_i64<E: de::Error>(self, v: i64) -> Result<BitDepth, E> {
                if v == 10 {
                    Ok(BitDepth::Ten)
                } else {
                    Err(E::invalid_value(de::Unexpected::Signed(v), &self))
                }
            }
            fn visit_u64<E: de::Error>(self, v: u64) -> Result<BitDepth, E> {
                if v == 10 {
                    Ok(BitDepth::Ten)
                } else {
                    Err(E::invalid_value(de::Unexpected::Unsigned(v), &self))
                }
            }
        }
        d.deserialize_any(V)
    }
}

/// The picture size a larger picture is scaled down to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Scale {
    #[serde(rename = "1080p")]
    P1080,
}

/// What happens to HDR: it is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Hdr {
    #[serde(rename = "keep")]
    Keep,
}

/// What happens to a Dolby Vision source: its video is copied, its RPU is dropped (the HDR10
/// base layer stays), or the run stops.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DolbyVision {
    Copy,
    DropRpu,
    Stop,
}

impl DolbyVision {
    pub fn id(self) -> &'static str {
        match self {
            DolbyVision::Copy => "copy",
            DolbyVision::DropRpu => "drop_rpu",
            DolbyVision::Stop => "stop",
        }
    }
}

/// A probe encode picks one of two video settings: `under` when the probe's peak bitrate is at
/// or under the threshold, else `over`. A file `over_when` holds for takes `over` with no probe.
/// The words a flow writes are `under`, `over` and `over_when`; `clean`, `grainy` and
/// `grainy_when`, the words before them, still read, and `run.json` (schema 2) keeps them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChooseByProbe {
    /// The probe's encode: a codec and a quality.
    pub probe: Video,
    /// Required, with no default: it depends on the library. A flow without it reads as 0, which
    /// the checks at save refuse at its field.
    #[serde(default)]
    pub threshold_kbps: u32,
    /// The settings at or under the threshold.
    #[serde(rename = "under", alias = "clean")]
    pub clean: Video,
    /// The settings over it.
    #[serde(rename = "over", alias = "grainy")]
    pub grainy: Video,
    /// The files that take the `over` settings without a probe.
    #[serde(
        rename = "over_when",
        alias = "grainy_when",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub grainy_when: Option<Condition>,
}

/// A search for the quality that meets a VMAF target, over a ladder of constant qualities.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QualitySearch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vmaf_pooled: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vmaf_sample: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cambi_rise: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ladder: Option<Ladder>,
}

/// The constant qualities a search tries: from, to, and where it starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ladder {
    pub from: u8,
    pub to: u8,
    pub start: u8,
}

/// Audio settings.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Audio {
    /// Which track is the default: the original language's, or the source's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<AudioDefault>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub languages: Option<Languages>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codec: Option<AudioCodec>,
    /// The target bitrate in kbps by channel layout (`2.0`, `5.1`, `7.1`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub bitrates: BTreeMap<String, u32>,
    /// A compatibility track beside the target one. `None`: no such track.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compat: Option<Compat>,
    /// A track already in the target codec and layout passes as it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pass_target: Option<bool>,
    /// A track is never made at a higher bitrate than its source's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub never_above_source: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commentary: Option<Tracks>,
    /// The tracks in other languages beside the original one, where the audio is copied. A track
    /// whose language is not named stays, and so does every track of a file without the original.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dubs: Option<Tracks>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lossless: Option<Tracks>,
    /// The language of a track is confirmed by speech.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asr: Option<bool>,
}

/// Which audio track is the default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioDefault {
    Original,
    Keep,
}

/// The audio languages kept: the original's, or the original's and these. Written
/// `"original"` or `{ original_and = ["eng"] }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Languages {
    Original,
    OriginalAnd(Vec<String>),
}

impl Serialize for Languages {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Languages::Original => s.serialize_str("original"),
            Languages::OriginalAnd(list) => OriginalAnd {
                original_and: list.clone(),
            }
            .serialize(s),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct OriginalAnd {
    original_and: Vec<String>,
}

impl<'de> Deserialize<'de> for Languages {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Languages;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("`original` or `{ original_and = [languages] }`")
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Languages, E> {
                if v == "original" {
                    Ok(Languages::Original)
                } else {
                    Err(E::invalid_value(de::Unexpected::Str(v), &self))
                }
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Languages, A::Error> {
                let and = OriginalAnd::deserialize(de::value::MapAccessDeserializer::new(map))?;
                Ok(Languages::OriginalAnd(and.original_and))
            }
        }
        d.deserialize_any(V)
    }
}

/// The audio codec a step makes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioCodec {
    Opus,
    Copy,
}

impl AudioCodec {
    pub fn id(self) -> &'static str {
        match self {
            AudioCodec::Opus => "opus",
            AudioCodec::Copy => "copy",
        }
    }
}

/// A compatibility track: its codec, its channel layout (`5.1`) and its bitrate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Compat {
    pub codec: CompatCodec,
    pub channels: String,
    pub kbps: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompatCodec {
    Eac3,
    Ac3,
    Aac,
}

impl CompatCodec {
    pub fn id(self) -> &'static str {
        match self {
            CompatCodec::Eac3 => "eac3",
            CompatCodec::Ac3 => "ac3",
            CompatCodec::Aac => "aac",
        }
    }
}

/// Whether tracks of a sort are kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tracks {
    Drop,
    Keep,
}

impl Tracks {
    pub fn id(self) -> &'static str {
        match self {
            Tracks::Drop => "drop",
            Tracks::Keep => "keep",
        }
    }
}

/// Subtitle settings.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Subtitles {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_text: Option<TextTracks>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drop_bitmap: Option<bool>,
    /// A track that holds only the lines in another language is flagged forced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flag_forced: Option<bool>,
    /// When a mux stalls, it is tried again without subtitles.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_without: Option<bool>,
}

/// The text subtitle tracks kept: all, none, or those in these languages. Written `true`,
/// `false` or a list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextTracks {
    All,
    None,
    Languages(Vec<String>),
}

impl Serialize for TextTracks {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            TextTracks::All => s.serialize_bool(true),
            TextTracks::None => s.serialize_bool(false),
            TextTracks::Languages(list) => list.serialize(s),
        }
    }
}

impl<'de> Deserialize<'de> for TextTracks {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = TextTracks;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("true, false or a list of languages")
            }
            fn visit_bool<E: de::Error>(self, v: bool) -> Result<TextTracks, E> {
                Ok(if v { TextTracks::All } else { TextTracks::None })
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<TextTracks, A::Error> {
                let mut out = Vec::new();
                while let Some(language) = seq.next_element::<String>()? {
                    out.push(language);
                }
                Ok(TextTracks::Languages(out))
            }
        }
        d.deserialize_any(V)
    }
}

/// The output's container. Matroska is written with a 1 ms timestamp scale, the format's own
/// default and the one the step runner's join writes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Container {
    /// `None`: Matroska.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<Format>,
}

/// A container format, as its extension writes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    Mkv,
    Mp4,
}

impl Format {
    pub fn id(self) -> &'static str {
        match self {
            Format::Mkv => "mkv",
            Format::Mp4 => "mp4",
        }
    }
}

/// The checks of what was made. The node decodes the output (its health check); Singularr makes
/// the others at the hand-back, on its own probe of the output ([`verify`]).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Verify {
    /// The health check of the output, which the node runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health: Option<Health>,
    /// How far the output's audio and video tracks may differ in length.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracks_agree: Option<Tolerance>,
    /// The share of the source's running time the output's video covers at least.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_coverage: Option<f64>,
    /// The output's size as a share of the source's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<SizeShare>,
}

/// How far two tracks may differ in length: seconds, or a share of the longest track. Written as
/// a number of seconds, or `{ share = 0.02 }`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Tolerance {
    Seconds(f64),
    Share(f64),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ShareOf {
    share: f64,
}

impl Serialize for Tolerance {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Tolerance::Seconds(n) => s.serialize_f64(*n),
            Tolerance::Share(v) => ShareOf { share: *v }.serialize(s),
        }
    }
}

impl<'de> Deserialize<'de> for Tolerance {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Tolerance;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("seconds, or `{ share = ... }` of the longest track")
            }
            fn visit_f64<E: de::Error>(self, v: f64) -> Result<Tolerance, E> {
                Ok(Tolerance::Seconds(v))
            }
            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Tolerance, E> {
                Ok(Tolerance::Seconds(v as f64))
            }
            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Tolerance, E> {
                Ok(Tolerance::Seconds(v as f64))
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Tolerance, A::Error> {
                let s = ShareOf::deserialize(de::value::MapAccessDeserializer::new(map))?;
                Ok(Tolerance::Share(s.share))
            }
        }
        d.deserialize_any(V)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Health {
    Quick,
    Thorough,
}

impl Health {
    pub fn id(self) -> &'static str {
        match self {
            Health::Quick => "quick",
            Health::Thorough => "thorough",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SizeShare {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_share: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_share: Option<f64>,
}

/// The output: its name, its release group, where it goes and what must follow.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Output {
    /// The output's name. `None`: the source's own name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<Name>,
    /// The release group, in order: the first one the manager scores at least as high as the
    /// source, else the last one. Empty: no group.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub group: Vec<Group>,
    pub to: To,
    /// The folder of `to = folder`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// With `to = folder`: the source is moved to the recycle folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remove_source: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub after: Vec<After>,
    /// With `to = manager`. `None`: move.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub import_mode: Option<ImportMode>,
}

/// An output's name: one template, or one per kind. Written as a string, or
/// `{ movie = "...", episode = "..." }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Name {
    One(String),
    ByKind {
        movie: Option<String>,
        episode: Option<String>,
    },
}

impl Name {
    /// The template for a file of this kind; the one template whatever the kind.
    pub fn for_kind(&self, kind: Option<Kind>) -> Option<&str> {
        match (self, kind) {
            (Name::One(t), _) => Some(t),
            (Name::ByKind { movie, .. }, Some(Kind::Movie)) => movie.as_deref(),
            (Name::ByKind { episode, .. }, Some(Kind::Episode)) => episode.as_deref(),
            (Name::ByKind { .. }, None) => None,
        }
    }

    fn templates(&self) -> Vec<&str> {
        match self {
            Name::One(t) => vec![t.as_str()],
            Name::ByKind { movie, episode } => movie
                .iter()
                .chain(episode.iter())
                .map(String::as_str)
                .collect(),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct NameByKind {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    movie: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    episode: Option<String>,
}

impl Serialize for Name {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Name::One(t) => s.serialize_str(t),
            Name::ByKind { movie, episode } => NameByKind {
                movie: movie.clone(),
                episode: episode.clone(),
            }
            .serialize(s),
        }
    }
}

impl<'de> Deserialize<'de> for Name {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Name;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a name template, or one per kind (`movie`, `episode`)")
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Name, E> {
                Ok(Name::One(v.to_string()))
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Name, A::Error> {
                let n = NameByKind::deserialize(de::value::MapAccessDeserializer::new(map))?;
                Ok(Name::ByKind {
                    movie: n.movie,
                    episode: n.episode,
                })
            }
        }
        d.deserialize_any(V)
    }
}

/// One entry of an output's `group` list. Written as a string (`"source"` or a release group),
/// or `{ group = "...", when = {...} }` for a group that only files the condition matches get.
#[derive(Debug, Clone, PartialEq)]
pub enum Group {
    /// The source's own release group.
    Source,
    /// A release group.
    Fixed(String),
    /// A release group for the files a condition matches.
    When { group: String, when: Box<Condition> },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct GroupWhen {
    group: String,
    when: Condition,
}

impl Serialize for Group {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Group::Source => s.serialize_str(SOURCE_GROUP),
            Group::Fixed(g) => s.serialize_str(g),
            Group::When { group, when } => GroupWhen {
                group: group.clone(),
                when: (**when).clone(),
            }
            .serialize(s),
        }
    }
}

impl<'de> Deserialize<'de> for Group {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Group;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("`source`, a release group, or `{ group, when }`")
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Group, E> {
                Ok(if v == SOURCE_GROUP {
                    Group::Source
                } else {
                    Group::Fixed(v.to_string())
                })
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Group, A::Error> {
                let g = GroupWhen::deserialize(de::value::MapAccessDeserializer::new(map))?;
                Ok(Group::When {
                    group: g.group,
                    when: Box::new(g.when),
                })
            }
        }
        d.deserialize_any(V)
    }
}

/// Where the output goes: imported through the title's manager in place of the source, swapped
/// in place by the node (the source to the recycle folder), or moved into a folder by the node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum To {
    /// Verify the source with Tdarr and leave its contents unchanged.
    CheckOnly,
    Manager,
    InPlace,
    Folder,
}

impl To {
    pub fn id(self) -> &'static str {
        match self {
            To::CheckOnly => "check_only",
            To::Manager => "manager",
            To::InPlace => "in_place",
            To::Folder => "folder",
        }
    }
}

/// What follows a confirmed import: the movie's quality profile is set, and Radarr moves the movie
/// to the profile's root folder (the controller file's `profile_roots`; the movie stays where it
/// is when the file names none). In a library Singularr manages that folder is where the movie's
/// later imports go; its files stay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct After {
    pub profile: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportMode {
    Move,
    Copy,
}

impl ImportMode {
    pub fn id(self) -> &'static str {
        match self {
            ImportMode::Move => "move",
            ImportMode::Copy => "copy",
        }
    }
}

/// One step a run goes through, as the toolkit numbers them: `index` counts from 0, in the
/// order of `run.json`'s `steps`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunStep {
    pub index: usize,
    pub kind: StepKind,
    /// The flow's own step it is, by position. `None` for `join` and `result`.
    pub step: Option<usize>,
}

/// What a worker can execute. The compiler's choice of toolkit or native plugins is separate.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum StepRunner {
    #[default]
    Unavailable,
    Steps,
    WithSpeech,
}

impl StepRunner {
    pub fn available(self) -> bool {
        self != Self::Unavailable
    }

    pub fn speech(self) -> bool {
        self == Self::WithSpeech
    }
}

/// What the installation offers a flow, for the checks at save.
#[derive(Debug, Clone, Copy, Default)]
pub struct Installation<'a> {
    /// The compiler uses the toolkit form for conversions.
    pub toolkit: bool,
    /// Step execution and optional speech recognition on the selected worker.
    pub runner: StepRunner,
    /// A speech service is connected: what is said in a track is named before a run is handed over.
    pub speech: bool,
    /// The queue roots, each with the folders it holds already. A flow may name these alone, and
    /// its key may name none of the folders of a root it serves. An empty list is not checked.
    pub roots: &'a [compile::Root],
    /// The ids of the folder libraries (paths no manager tracks).
    pub folder_libraries: &'a [String],
}

impl Step {
    pub fn kind(&self) -> StepKind {
        match self {
            Step::Check(_) => StepKind::Check,
            Step::Video(_) => StepKind::Video,
            Step::ChooseByProbe(_) => StepKind::ChooseByProbe,
            Step::QualitySearch(_) => StepKind::QualitySearch,
            Step::Audio(_) => StepKind::Audio,
            Step::Subtitles(_) => StepKind::Subtitles,
            Step::Container(_) => StepKind::Container,
            Step::Verify(_) => StepKind::Verify,
        }
    }

    /// Where the step runs, by its settings (`.agent/topics/processing-pipelines.md`, sections
    /// 4 and 5): on Tdarr where its own plugins make it with fixed inputs ([`native::cannot`]),
    /// else in the step runner. A check and the checks of the output are Singularr's. Video runs
    /// on Tdarr unless a setting of it, for any height, kind or condition, caps the bitrate,
    /// takes a constant quantizer or a bitrate, copies or drops Dolby Vision's RPU, or names a
    /// preset Tdarr's encoder does not offer for its codec (a file Dolby Vision stops is stopped
    /// at the plan). Audio runs on Tdarr when it copies, adds one compatibility track and drops
    /// lossless tracks by codec; encoding, the original language's default, the languages kept,
    /// dropping commentary, a source bitrate limit and a language by speech run in the step
    /// runner. Subtitles run on Tdarr to drop tracks by codec, in the step runner for languages,
    /// a forced flag and a retry without them. Verify decodes on Tdarr (its health check); its
    /// other checks are Singularr's at the hand-back. A probe and a quality search run in the
    /// step runner; the container on Tdarr.
    pub fn runs(&self) -> Runs {
        match self {
            Step::Check(_) => Runs::Singularr,
            Step::Video(_)
            | Step::Audio(_)
            | Step::Subtitles(_)
            | Step::ChooseByProbe(_)
            | Step::QualitySearch(_) => {
                if native::cannot(self).is_some() {
                    Runs::Runner
                } else {
                    Runs::Tdarr
                }
            }
            Step::Container(_) => Runs::Tdarr,
            Step::Verify(v) => {
                if v.health.is_some() {
                    Runs::Tdarr
                } else {
                    Runs::Singularr
                }
            }
        }
    }

    /// The step needs the toolkit on the node: Tdarr's own plugins cannot make it. A check can
    /// always be built from them. Video can unless it caps by the source's bitrate, handles
    /// Dolby Vision by dropping the RPU or stopping, or differs by height or kind. Audio can
    /// copy, or make one codec at its bitrates. Subtitles can drop image tracks. Verify never
    /// needs it: the node runs only its health check, and Singularr its other checks at the
    /// hand-back.
    pub fn is_smart(&self) -> bool {
        match self {
            Step::Check(_) => false,
            Step::Video(v) => {
                v.cap.is_some_and(|c| c.of_source.is_some())
                    || matches!(
                        v.dolby_vision,
                        Some(DolbyVision::DropRpu | DolbyVision::Stop)
                    )
                    || v.by_height.is_some()
                    || v.by_kind.is_some()
            }
            Step::ChooseByProbe(_) | Step::QualitySearch(_) => true,
            Step::Audio(a) => {
                a.default.is_some()
                    || a.languages.is_some()
                    || a.compat.is_some()
                    || a.pass_target.is_some()
                    || a.never_above_source.is_some()
                    || a.commentary.is_some()
                    || a.dubs.is_some()
                    || a.lossless.is_some()
                    || a.asr.is_some()
            }
            Step::Subtitles(s) => {
                s.keep_text.is_some() || s.flag_forced.is_some() || s.retry_without.is_some()
            }
            Step::Container(_) | Step::Verify(_) => false,
        }
    }

    /// The step's video settings as written: a video step's own, a probe's `under` and `over`
    /// (its probe encode takes no override).
    pub fn video_settings(&self) -> Vec<&Video> {
        match self {
            Step::Video(v) => vec![v],
            Step::ChooseByProbe(p) => vec![&p.clean, &p.grainy],
            _ => Vec::new(),
        }
    }

    /// This step with its video settings resolved for a file of this height and kind.
    pub fn resolve(&self, height: Option<Height>, kind: Option<Kind>) -> Step {
        match self {
            Step::Video(v) => Step::Video(v.resolve(height, kind)),
            Step::ChooseByProbe(p) => Step::ChooseByProbe(Box::new(ChooseByProbe {
                probe: p.probe.resolve(height, kind),
                threshold_kbps: p.threshold_kbps,
                clean: p.clean.resolve(height, kind),
                grainy: p.grainy.resolve(height, kind),
                grainy_when: p.grainy_when.clone(),
            })),
            other => other.clone(),
        }
    }

    /// This step with its video settings resolved for a file: by its height and kind, then the
    /// first override of `by_condition` that holds for its facts. With each video setting's
    /// override taken, from 0, in the order of the step's settings (a probe's `under`, then
    /// `over`).
    pub fn resolve_file(
        &self,
        height: Option<Height>,
        kind: Option<Kind>,
        file: &FileFacts<'_>,
    ) -> (Step, Vec<Option<usize>>) {
        match self {
            Step::Video(v) => {
                let (out, taken) = v.resolve_file(height, kind, file);
                (Step::Video(out), vec![taken])
            }
            Step::ChooseByProbe(p) => {
                let (under, a) = p.clean.resolve_file(height, kind, file);
                let (over, b) = p.grainy.resolve_file(height, kind, file);
                let step = Step::ChooseByProbe(Box::new(ChooseByProbe {
                    probe: p.probe.resolve(height, kind),
                    threshold_kbps: p.threshold_kbps,
                    clean: under,
                    grainy: over,
                    grainy_when: p.grainy_when.clone(),
                }));
                (step, vec![a, b])
            }
            other => (other.clone(), Vec::new()),
        }
    }
}

impl Video {
    /// These settings with the ones `over` sets laid over them. `over`'s own `by_height` and
    /// `by_kind` are not taken.
    pub fn lay(&mut self, over: &Video) {
        if over.codec.is_some() {
            self.codec = over.codec;
        }
        if over.quality.is_some() {
            self.quality = over.quality;
        }
        if over.cap.is_some() {
            self.cap = over.cap;
        }
        if over.bit_depth.is_some() {
            self.bit_depth = over.bit_depth;
        }
        if over.preset.is_some() {
            self.preset.clone_from(&over.preset);
        }
        if over.scale.is_some() {
            self.scale = over.scale;
        }
        if over.hdr.is_some() {
            self.hdr = over.hdr;
        }
        if over.dolby_vision.is_some() {
            self.dolby_vision = over.dolby_vision;
        }
    }

    /// The settings a file of this height and kind gets: these, then `by_height`, then
    /// `by_kind`, then that kind's `by_height`. The answer has no `by_height` or `by_kind`.
    pub fn resolve(&self, height: Option<Height>, kind: Option<Kind>) -> Video {
        let mut out = Video {
            by_height: None,
            by_kind: None,
            by_condition: Vec::new(),
            when: None,
            ..self.clone()
        };
        if let (Some(h), Some(by)) = (height, self.by_height.as_deref())
            && let Some(over) = by.of(h)
        {
            out.lay(over);
        }
        if let (Some(k), Some(by)) = (kind, self.by_kind.as_deref())
            && let Some(over) = by.of(k)
        {
            out.lay(over);
            if let (Some(h), Some(by)) = (height, over.by_height.as_deref())
                && let Some(over) = by.of(h)
            {
                out.lay(over);
            }
        }
        out
    }

    /// The settings a file gets: [`Video::resolve`], then the first override of `by_condition`
    /// whose `when` holds for the file, and which one it was, from 0.
    pub fn resolve_file(
        &self,
        height: Option<Height>,
        kind: Option<Kind>,
        file: &FileFacts<'_>,
    ) -> (Video, Option<usize>) {
        let mut out = self.resolve(height, kind);
        let taken = self
            .by_condition
            .iter()
            .position(|o| o.when.as_ref().is_some_and(|w| w.matches(file).is_some()));
        if let Some(i) = taken {
            out.lay(&self.by_condition[i]);
        }
        (out, taken)
    }

    /// Every way this setting resolves: for no height and no kind, and for each height and kind,
    /// each alone and with each override of `by_condition` laid over it.
    fn resolutions(&self) -> Vec<Video> {
        self.resolutions_by_height()
            .into_iter()
            .map(|(_, v)| v)
            .collect()
    }

    /// [`Self::resolutions`], each with the height class it is resolved for (`None`: a file whose
    /// height is not known).
    pub(crate) fn resolutions_by_height(&self) -> Vec<(Option<Height>, Video)> {
        let heights = [None, Some(Height::P1080), Some(Height::P2160)];
        let kinds = [None, Some(Kind::Movie), Some(Kind::Episode)];
        let mut out = Vec::new();
        for h in heights {
            for k in kinds {
                let base = self.resolve(h, k);
                for o in &self.by_condition {
                    let mut laid = base.clone();
                    laid.lay(o);
                    out.push((h, laid));
                }
                out.push((h, base));
            }
        }
        out
    }

    /// These settings and every override's, as they are written: `by_height`'s, `by_kind`'s, a
    /// kind's `by_height` and `by_condition`'s.
    pub fn overrides(&self) -> Vec<&Video> {
        let mut out = vec![self];
        if let Some(by) = self.by_height.as_deref() {
            out.extend(by.p1080.iter().chain(by.p2160.iter()));
        }
        if let Some(by) = self.by_kind.as_deref() {
            for o in by.movie.iter().chain(by.episode.iter()) {
                out.push(o);
                if let Some(inner) = o.by_height.as_deref() {
                    out.extend(inner.p1080.iter().chain(inner.p2160.iter()));
                }
            }
        }
        out.extend(self.by_condition.iter());
        out
    }
}

impl Flow {
    /// Read a flow file. Its text is held to how deep a flow nests ([`shallow`]) before a
    /// parser reads it, and its conditions to [`DEEPEST_CONDITION`] before it is read as a flow.
    pub fn from_toml(text: &str) -> Result<Flow, FlowError> {
        shallow(text)?;
        let tree: toml::Table = toml::from_str(text).map_err(|e| FlowError::Read(e.to_string()))?;
        too_deep(nesting_of_toml(&tree))?;
        let file: File = toml::from_str(text).map_err(|e| FlowError::Read(e.to_string()))?;
        Ok(Flow {
            key: file.flow.key,
            name: file.flow.name,
            applies: file.flow.applies,
            managers: file.flow.managers,
            roots: file.flow.roots,
            schedule: file.flow.schedule,
            steps: file.steps,
            output: file.output,
            replaces: file.replaces,
            why: file.flow.why,
        })
    }

    /// Read a flow in its JSON form, as `PUT` sends it and a version holds it. Its conditions
    /// are held to [`DEEPEST_CONDITION`] before it is read as a flow; the JSON parser stops at
    /// 128 levels of its own.
    pub fn from_json(value: serde_json::Value) -> Result<Flow, FlowError> {
        too_deep(nesting_of_json(&value))?;
        serde_json::from_value(value).map_err(|e| FlowError::Read(e.to_string()))
    }

    /// The flow in its file form.
    pub fn to_toml(&self) -> Result<String, FlowError> {
        let file = File {
            flow: Head {
                key: self.key.clone(),
                name: self.name.clone(),
                applies: self.applies.clone(),
                managers: self.managers.clone(),
                roots: self.roots.clone(),
                schedule: self.schedule.clone(),
                why: self.why.clone(),
            },
            steps: self.steps.clone(),
            output: self.output.clone(),
            replaces: self.replaces.clone(),
        };
        toml::to_string(&file).map_err(|e| invalid(format!("the flow does not write: {e}")))
    }

    /// The steps with their video settings resolved for a file of this height and kind.
    pub fn resolve(&self, height: Option<Height>, kind: Option<Kind>) -> Vec<Step> {
        self.steps.iter().map(|s| s.resolve(height, kind)).collect()
    }

    /// Video and audio are made by steps of their own, so `join` puts them in one file. A step of
    /// the step runner makes a part, never a whole file: `join` puts it with what the source has.
    pub fn joins(&self) -> bool {
        self.makes_both() || (!self.native() && self.steps.iter().any(|s| s.kind().makes()))
    }

    /// Steps of their own make the video and the audio.
    fn makes_both(&self) -> bool {
        let video = self
            .steps
            .iter()
            .any(|s| matches!(s, Step::Video(_) | Step::ChooseByProbe(_)));
        let audio = self.steps.iter().any(|s| matches!(s, Step::Audio(_)));
        video && audio
    }

    /// The processing node ends at Result. Placement belongs to Singularr's scoped writer.
    pub fn run_steps(&self) -> Vec<RunStep> {
        let mut kinds: Vec<(StepKind, Option<usize>)> = self
            .steps
            .iter()
            .enumerate()
            .map(|(i, s)| (s.kind(), Some(i)))
            .collect();
        if self.joins() {
            let at = kinds
                .iter()
                .rposition(|(k, _)| k.makes())
                .map_or(kinds.len(), |i| i + 1);
            kinds.insert(at, (StepKind::Join, None));
        }
        if self.output.to != To::CheckOnly {
            kinds.push((StepKind::Result, None));
        }
        kinds
            .into_iter()
            .enumerate()
            .map(|(index, (kind, step))| RunStep { index, kind, step })
            .collect()
    }

    /// What the flow's Tdarr graph depends on, hashed: the order and kinds of its steps, and
    /// the graph revision (the graph's `join` and `result` follow from the kinds, but for the
    /// `join` of a flow that makes one part, which is counted: its settings decide it). Eight hex digits (FNV-1a, a change marker and not a seal). A change of any
    /// toolkit setting leaves it as it is. A stock health mode is a compiled plugin input.
    pub fn steps_hash(&self) -> String {
        if let Ok(health) = self.stock_health() {
            return format!(
                "{:08x}",
                fnv1a(format!("stock-health-v1:{}", health.id()).as_bytes())
            );
        }
        let mut kinds: Vec<&str> = self.steps.iter().map(|s| s.kind().id()).collect();
        if self.joins() && !self.makes_both() {
            kinds.push(StepKind::Join.id());
        }
        format!("{:08x}", fnv1a(kinds.join(",").as_bytes()))
    }

    /// The verified Community flow supported by the stock compiler.
    pub fn stock_health(&self) -> Result<Health, FlowError> {
        if self.output.to != To::CheckOnly {
            return Err(invalid_at(
                "output.to",
                "Stock Tdarr currently supports Check only. Conversions require a toolkit launcher.",
            ));
        }
        let [Step::Verify(v)] = self.steps.as_slice() else {
            return Err(invalid_at(
                "steps",
                "Check only takes one Verify step with a quick or thorough health check.",
            ));
        };
        if v.tracks_agree.is_some() || v.video_coverage.is_some() || v.size.is_some() {
            return Err(invalid_at(
                "steps",
                "The stock health check supports only the Health setting.",
            ));
        }
        v.health
            .ok_or_else(|| invalid_at("steps", "Choose a quick or thorough health check."))
    }

    /// The flow's verify step, when it has one.
    pub fn verify(&self) -> Option<&Verify> {
        self.steps.iter().find_map(|s| match s {
            Step::Verify(v) => Some(v),
            _ => None,
        })
    }

    /// The queue roots it serves, of the installation's.
    pub fn served_roots<'a>(&self, roots: &'a [String]) -> Vec<&'a String> {
        match &self.roots {
            None => roots.iter().collect(),
            Some(named) => roots.iter().filter(|r| named.contains(r)).collect(),
        }
    }

    /// Hold the flow to what a save takes: every field in its range, then the refusals of
    /// section 5. The first problem found is the answer.
    pub fn check(&self, at: &Installation<'_>) -> Result<(), FlowError> {
        self.check_fields(at)?;
        self.check_refusals(at).map_err(FlowError::Refused)
    }

    /// Hold the flow to what a save takes on this installation: [`Flow::check`], but for a step
    /// that needs the step runner where no node runs it. That flow saves as a draft
    /// ([`Flow::draft`]), which Apply refuses.
    pub fn check_save(&self, at: &Installation<'_>) -> Result<(), FlowError> {
        self.check_fields(at)?;
        self.check_kept(at).map_err(FlowError::Refused)
    }

    /// The first step a run goes through ([`Flow::run_steps`]) that runs in the step runner,
    /// with its kind: one of the flow's own, from 1, or `None` for a step the compiler adds.
    /// The added steps count: `join`, where video and audio are made by steps of their own,
    /// runs in the step runner even when every step of the flow runs on Tdarr.
    pub fn needs_runner(&self) -> Option<(Option<usize>, StepKind)> {
        self.run_steps().into_iter().find_map(|r| {
            let runs = match r.step.and_then(|i| self.steps.get(i)) {
                Some(own) => own.runs(),
                None => r.kind.runs(),
            };
            (runs == Runs::Runner).then_some((r.step.map(|i| i + 1), r.kind))
        })
    }

    /// Apply refuses a stored flow that confirms a language by speech when nothing does. Other steps that
    /// need a missing runner save as drafts with [`NEEDS_RUNNER`]. A flow every step of
    /// which runs on Tdarr or in Singularr is no draft: the native form makes it, video, audio
    /// and subtitles in one ffmpeg command, so its parts need no join.
    pub fn draft(&self, at: &Installation<'_>) -> Option<Refusal> {
        if let Some(problem) = self.launcher_audio_refusal(at) {
            return Some(problem);
        }
        if let Some(problem) = self.speech_refusal(at) {
            return Some(problem);
        }
        if at.runner.available() || (!at.toolkit && self.native()) {
            return None;
        }
        self.needs_runner()
            .map(|(step, kind)| Refusal::NeedsRunner { step, kind })
    }

    fn launcher_audio_refusal(&self, at: &Installation<'_>) -> Option<Refusal> {
        if !at.toolkit {
            return None;
        }
        self.steps
            .iter()
            .position(|step| {
                matches!(step, Step::Audio(a)
            if a.codec == Some(AudioCodec::Copy) && a.compat.is_some())
            })
            .map(|i| Refusal::CopyWithCompat { step: i + 1 })
    }

    fn speech_refusal(&self, at: &Installation<'_>) -> Option<Refusal> {
        if at.runner.speech() || at.speech {
            return None;
        }
        self.steps
            .iter()
            .position(|s| matches!(s, Step::Audio(a) if a.asr == Some(true)))
            .map(|i| Refusal::NeedsSpeech { step: i + 1 })
    }

    /// Every step of the flow runs on Tdarr's own plugins or in Singularr
    /// ([`native::cannot`]): the native form compiles it, one Tdarr flow per variant. A flow to
    /// Check only is the stock health check's.
    pub fn native(&self) -> bool {
        self.output.to != To::CheckOnly && self.steps.iter().all(|s| s.runs() != Runs::Runner)
    }

    fn check_fields(&self, at: &Installation<'_>) -> Result<(), FlowError> {
        if !valid_key(&self.key) {
            return Err(invalid_at(
                "key",
                format!(
                    "`key` is lowercase letters, digits and hyphens, at most 48, not `{}`.",
                    self.key
                ),
            ));
        }
        // A variant's Tdarr ids end in `-v` and eight hex digits: no key does, so no flow's ids
        // are another flow's variant's.
        if native::ends_like_a_variant(&self.key) {
            return Err(invalid_at(
                "key",
                format!(
                    "Choose another key. The ending of `{}` is reserved for worker variants. Use a key without -v followed by eight hexadecimal digits at the end.",
                    self.key
                ),
            ));
        }
        let name = self.name.trim();
        if name.is_empty() || name.chars().count() > LONGEST || name != self.name {
            return Err(invalid_at(
                "name",
                "`name` is 1 to 120 characters, with no space at either end.",
            ));
        }
        check_condition(&self.applies, "applies").map_err(|e| e.at(Spot::field("applies")))?;
        if let Some(managers) = &self.managers {
            check_words(managers, "managers").map_err(|e| e.at(Spot::field("managers")))?;
        }
        if let Some(roots) = &self.roots {
            if roots.is_empty() || roots.len() > MOST_ITEMS {
                return Err(invalid_at(
                    "roots",
                    format!("`roots` names 1 to {MOST_ITEMS} queue roots."),
                ));
            }
            for (i, r) in roots.iter().enumerate() {
                if roots[..i].contains(r) {
                    return Err(invalid_at("roots", format!("`roots` names `{r}` twice.")));
                }
                if !at.roots.is_empty() && !at.roots.iter().any(|x| &x.id == r) {
                    return Err(invalid_at(
                        "roots",
                        format!(
                            "`roots` names `{r}`, which is not a queue root of the installation."
                        ),
                    ));
                }
            }
        }
        // A flow's libraries watch `<root>/<key>`: never a folder a root it serves holds already.
        for root in at.roots.iter().filter(|r| {
            self.roots
                .as_ref()
                .is_none_or(|named| named.contains(&r.id))
        }) {
            if root.reserved.contains(&self.key) {
                return Err(invalid_at(
                    "key",
                    format!(
                        "`key` names `{}`, a folder the queue root `{}` holds already.",
                        self.key, root.id
                    ),
                ));
            }
        }
        if self.schedule.len() > MOST_ITEMS {
            return Err(invalid_at(
                "schedule",
                format!("A schedule has {MOST_ITEMS} windows at most."),
            ));
        }
        for w in &self.schedule {
            if w.from > 23 || w.to == 0 || w.to > 24 || w.from == w.to {
                return Err(invalid_at(
                    "schedule",
                    "A schedule window runs from an hour 0 to 23 to a different hour 1 to 24.",
                ));
            }
            for (i, d) in w.days.iter().enumerate() {
                if w.days[..i].contains(d) {
                    return Err(invalid_at(
                        "schedule",
                        "A schedule window names a day twice.",
                    ));
                }
            }
        }
        if self.steps.is_empty() || self.steps.len() > MOST_STEPS {
            return Err(invalid_at(
                "steps",
                format!(
                    "A flow has 1 to {MOST_STEPS} steps, not {}.",
                    self.steps.len()
                ),
            ));
        }
        let mut seen: Vec<StepKind> = Vec::new();
        for (i, step) in self.steps.iter().enumerate() {
            let n = i + 1;
            let kind = step.kind();
            if kind != StepKind::Check && seen.contains(&kind) {
                return Err(FlowError::At(
                    Spot::step(n),
                    format!("Step {n}: a flow has one {} step at most.", kind.id()),
                ));
            }
            seen.push(kind);
            check_step(step, n).map_err(|e| e.at(Spot::step(n)))?;
        }
        if seen.contains(&StepKind::Video) && seen.contains(&StepKind::ChooseByProbe) {
            return Err(invalid_at(
                "steps",
                "A flow has a video step or a choose_by_probe step, not both.",
            ));
        }
        // Verify checks what the steps before it made, and `join` follows the last of those.
        if let Some(v) = self.steps.iter().position(|s| s.kind() == StepKind::Verify)
            && let Some(after) = self.steps[v + 1..]
                .iter()
                .find(|s| s.kind().makes() || s.kind() == StepKind::Container)
        {
            return Err(FlowError::At(
                Spot::step(v + 1),
                format!(
                    "Step {}: verify follows every step that makes video, audio or subtitles, and a {} step comes after it.",
                    v + 1,
                    after.kind().id()
                ),
            ));
        }
        // The container holds what the steps before it made.
        if let Some(c) = self
            .steps
            .iter()
            .position(|s| s.kind() == StepKind::Container)
        {
            if let Some(after) = self.steps[c + 1..].iter().find(|s| s.kind().makes()) {
                return Err(FlowError::At(
                    Spot::step(c + 1),
                    format!(
                        "Step {}: container follows every step that makes video, audio or subtitles, and a {} step comes after it.",
                        c + 1,
                        after.kind().id()
                    ),
                ));
            }
            // MP4 holds no image subtitles (PGS, VobSub): the flow drops them first.
            let drops_images = self
                .steps
                .iter()
                .any(|s| matches!(s, Step::Subtitles(t) if t.drop_bitmap == Some(true)));
            if let Step::Container(Container {
                format: Some(Format::Mp4),
            }) = &self.steps[c]
                && !drops_images
            {
                return Err(FlowError::At(
                    Spot::in_step(c + 1, "", "format"),
                    format!(
                        "Step {}: MP4 holds no image subtitles. Drop them in a subtitles step first.",
                        c + 1
                    ),
                ));
            }
        }
        if let Some(problem) = self.speech_refusal(at) {
            return Err(FlowError::At(problem.spot(), problem.to_string()));
        }
        if self.output.to == To::CheckOnly {
            self.stock_health()?;
            if self.output.name.is_some() || !self.output.group.is_empty() {
                return Err(invalid_at(
                    "output",
                    "Check only keeps the original file and name.",
                ));
            }
        }
        check_output(&self.output).map_err(|e| e.at(Spot::field("output")))?;
        if self.replaces.len() > MOST_ITEMS {
            return Err(invalid_at(
                "replaces",
                format!("`replaces` holds {MOST_ITEMS} folders at most."),
            ));
        }
        for (i, r) in self.replaces.iter().enumerate() {
            if !r.folder.starts_with('/')
                || r.folder.trim() != r.folder
                || r.folder.chars().count() > LONGEST_TEXT
            {
                return Err(invalid_at(
                    "replaces",
                    format!(
                        "`replaces` holds a folder that is no absolute path: `{}`.",
                        r.folder
                    ),
                ));
            }
            if self.replaces[..i].iter().any(|o| o.folder == r.folder) {
                return Err(invalid_at(
                    "replaces",
                    format!("`replaces` holds the folder `{}` twice.", r.folder),
                ));
            }
            check_why(&r.why, "A `why` in `replaces`")
                .map_err(|e| e.at(Spot::field("replaces")))?;
        }
        check_why(&self.why, "A `why`").map_err(|e| e.at(Spot::field("why")))
    }

    fn check_refusals(&self, at: &Installation<'_>) -> Result<(), Refusal> {
        if at.toolkit
            && let Some(problem) = self.draft(at)
        {
            return Err(problem);
        }
        if !at.runner.available()
            && let Some((i, s)) = self.steps.iter().enumerate().find(|(_, s)| s.is_smart())
        {
            return Err(Refusal::SmartWithoutToolkit {
                step: i + 1,
                kind: s.kind(),
            });
        }
        self.check_kept(at)
    }

    /// The refusals at save but the toolkit's.
    fn check_kept(&self, at: &Installation<'_>) -> Result<(), Refusal> {
        if let Some(problem) = self.launcher_audio_refusal(at) {
            return Err(problem);
        }
        let mut dolby_vision_copied = false;
        for (i, step) in self.steps.iter().enumerate() {
            for v in step.video_settings() {
                for r in v.resolutions() {
                    if r.codec == Some(Codec::Copy) && r.scale.is_some() {
                        return Err(Refusal::CopyWithScale { step: i + 1 });
                    }
                    if r.dolby_vision == Some(DolbyVision::Copy) {
                        dolby_vision_copied = true;
                    }
                }
            }
        }
        if dolby_vision_copied
            && let Some(i) = self
                .steps
                .iter()
                .position(|s| matches!(s, Step::QualitySearch(_)))
        {
            return Err(Refusal::QualitySearchWithDolbyVisionCopy { step: i + 1 });
        }
        let takes_folders = self.managers.as_ref().is_some_and(Vec::is_empty)
            || self.applies.libraries.iter().any(|l| {
                at.folder_libraries
                    .iter()
                    .any(|id| id.eq_ignore_ascii_case(l))
            });
        if self.output.to == To::Manager && takes_folders {
            return Err(Refusal::ManagerForFolderLibrary);
        }
        // Where the native form makes the flow, each distinct result of its video overrides is a
        // Tdarr flow of its own (`.agent/topics/processing-pipelines.md`, section 5.1).
        if !at.toolkit && self.native() {
            let count = native::variants(self).len();
            if count > native::MOST_VARIANTS {
                let step = self
                    .steps
                    .iter()
                    .position(|s| matches!(s, Step::Video(_)))
                    .map_or(1, |i| i + 1);
                return Err(Refusal::TooManyVariants { step, count });
            }
        }
        Ok(())
    }
}

/// A list of words: at most [`MOST_ITEMS`], each 1 to [`LONGEST`] characters with no control
/// character.
fn check_words(list: &[String], at: &str) -> Result<(), FlowError> {
    if list.len() > MOST_ITEMS {
        return Err(invalid(format!(
            "`{at}` holds {MOST_ITEMS} entries at most."
        )));
    }
    if list.iter().any(|w| {
        w.trim().is_empty() || w.chars().count() > LONGEST || w.chars().any(char::is_control)
    }) {
        return Err(invalid(format!(
            "`{at}` holds words of 1 to {LONGEST} characters."
        )));
    }
    Ok(())
}

/// A list of languages: [`check_words`], each an ISO 639-2 code of [`languages::LANGUAGES`].
fn check_languages(list: &[String], at: &str) -> Result<(), FlowError> {
    check_words(list, at)?;
    match list.iter().find(|w| !languages::is_code(w)) {
        Some(w) => Err(invalid(format!(
            "`{at}` holds ISO 639-2 language codes such as eng, not `{}`.",
            w.escape_debug()
        ))),
        None => Ok(()),
    }
}

/// Reasons by setting: at most [`MOST_ITEMS`], each naming a setting and saying why in words.
fn check_why(why: &BTreeMap<String, String>, what: &str) -> Result<(), FlowError> {
    let fine = why.len() <= MOST_ITEMS
        && why.iter().all(|(k, v)| {
            !k.trim().is_empty()
                && k.chars().count() <= LONGEST
                && !v.trim().is_empty()
                && v.chars().count() <= LONGEST_TEXT
        });
    if fine {
        Ok(())
    } else {
        Err(invalid(format!(
            "{what} names a setting and says why in words, {MOST_ITEMS} at most."
        )))
    }
}

/// A key that nests a condition: `not` and `any`.
fn nests(key: &str) -> bool {
    key == "not" || key == "any"
}

/// The most `not` and `any` keys on one path from the top of a parsed flow file.
fn nesting_of_toml(tree: &toml::Table) -> usize {
    let mut stack: Vec<(&toml::Value, usize)> = tree
        .iter()
        .map(|(k, v)| (v, usize::from(nests(k))))
        .collect();
    let mut deepest = 0;
    while let Some((v, depth)) = stack.pop() {
        deepest = deepest.max(depth);
        match v {
            toml::Value::Table(t) => {
                stack.extend(t.iter().map(|(k, v)| (v, depth + usize::from(nests(k)))));
            }
            toml::Value::Array(a) => stack.extend(a.iter().map(|v| (v, depth))),
            _ => {}
        }
    }
    deepest
}

/// The most `not` and `any` keys on one path from the top of a flow's JSON form.
fn nesting_of_json(value: &serde_json::Value) -> usize {
    let mut stack: Vec<(&serde_json::Value, usize)> = vec![(value, 0)];
    let mut deepest = 0;
    while let Some((v, depth)) = stack.pop() {
        deepest = deepest.max(depth);
        match v {
            serde_json::Value::Object(map) => {
                stack.extend(map.iter().map(|(k, v)| (v, depth + usize::from(nests(k)))));
            }
            serde_json::Value::Array(list) => stack.extend(list.iter().map(|v| (v, depth))),
            _ => {}
        }
    }
    deepest
}

fn too_deep(depth: usize) -> Result<(), FlowError> {
    if depth > DEEPEST_CONDITION {
        Err(invalid(format!(
            "A condition nests `not` and `any` {depth} deep, deeper than {DEEPEST_CONDITION}."
        )))
    } else {
        Ok(())
    }
}

/// Refuse a flow file nested deeper than a flow is, before any parser reads it. The parsers and
/// the readers of a condition call themselves once per level, and TOML's dotted keys inside
/// inline tables build thousands of levels from a few kilobytes. Outside strings and comments
/// it allows [`MOST_BRACKETS`] open brackets at once, [`MOST_DOTS`] dots in one key and
/// [`MOST_NESTING_KEYS`] `not` or `any` keys in all.
fn shallow(text: &str) -> Result<(), FlowError> {
    /// The word read so far ends: a `not` or `any` counts. False once there are too many.
    fn end_word(word: &mut Vec<u8>, keys: &mut usize) -> bool {
        if word.as_slice() == b"not" || word.as_slice() == b"any" {
            *keys += 1;
        }
        word.clear();
        *keys <= MOST_NESTING_KEYS
    }
    let refuse = || FlowError::Read("the flow file nests deeper than a flow does".to_string());
    // Every byte TOML gives a meaning is ASCII, and no byte of a longer UTF-8 character is.
    let b = text.as_bytes();
    let (mut i, mut open, mut dots, mut keys) = (0usize, 0usize, 0usize, 0usize);
    let mut word: Vec<u8> = Vec::new();
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_alphanumeric() || c == b'_' || c == b'-' {
            word.push(c);
            i += 1;
            continue;
        }
        if !end_word(&mut word, &mut keys) {
            return Err(refuse());
        }
        match c {
            b'#' => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            b'"' | b'\'' => {
                let triple = b[i..].starts_with(&[c, c, c]);
                let mut content: Vec<u8> = Vec::new();
                if triple {
                    i += 3;
                    while i < b.len() && !b[i..].starts_with(&[c, c, c]) {
                        if c == b'"' && b[i] == b'\\' {
                            i += 1;
                        }
                        i += 1;
                    }
                    i += 3;
                } else {
                    i += 1;
                    while i < b.len() && b[i] != c && b[i] != b'\n' {
                        if c == b'"' && b[i] == b'\\' {
                            i += 1;
                        }
                        if let Some(x) = b.get(i) {
                            content.push(*x);
                        }
                        i += 1;
                    }
                    i += 1;
                }
                // A quoted key: `"not" = ...`.
                let mut j = i;
                while b.get(j).is_some_and(|x| *x == b' ' || *x == b'\t') {
                    j += 1;
                }
                if (content.as_slice() == b"not" || content.as_slice() == b"any")
                    && b.get(j).is_some_and(|x| matches!(*x, b'=' | b'.' | b']'))
                {
                    keys += 1;
                    if keys > MOST_NESTING_KEYS {
                        return Err(refuse());
                    }
                }
                continue;
            }
            b'{' | b'[' => {
                open += 1;
                dots = 0;
                if open > MOST_BRACKETS {
                    return Err(refuse());
                }
            }
            b'}' | b']' => {
                open = open.saturating_sub(1);
                dots = 0;
            }
            b'=' | b',' | b'\n' => dots = 0,
            b'.' => {
                dots += 1;
                if dots > MOST_DOTS {
                    return Err(refuse());
                }
            }
            _ => {}
        }
        i += 1;
    }
    if end_word(&mut word, &mut keys) {
        Ok(())
    } else {
        Err(refuse())
    }
}

/// FNV-1a, 32 bits.
fn fnv1a(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0x811c_9dc5_u32, |h, b| {
        (h ^ u32::from(*b)).wrapping_mul(0x0100_0193)
    })
}

fn check_condition(c: &Condition, at: &str) -> Result<(), FlowError> {
    for range in [c.height, c.video_kbps, c.bitrate_kbps]
        .into_iter()
        .flatten()
    {
        if let (Some(min), Some(max)) = (range.min, range.max)
            && min > max
        {
            return Err(invalid(format!(
                "`{at}` holds a range whose min is above its max."
            )));
        }
    }
    for (list, what) in [
        (&c.libraries, "libraries"),
        (&c.managers, "managers"),
        (&c.container, "container"),
    ] {
        check_words(list, &format!("{at}.{what}"))?;
    }
    for (list, what) in [
        (&c.audio_languages, "audio_languages"),
        (&c.default_audio_language, "default_audio_language"),
    ] {
        check_languages(list, &format!("{at}.{what}"))?;
    }
    if c.dolby_vision_profile.len() > MOST_ITEMS {
        return Err(invalid(format!(
            "`{at}.dolby_vision_profile` holds {MOST_ITEMS} profiles at most."
        )));
    }
    check_policy(&c.file, &format!("{at}.file"), 0)
}

/// The policy's part of a condition: its name pattern reads, its sizes are 0 GiB or more and in
/// order, its lists are short, and its `not` and `any` nest [`DEEPEST_CONDITION`] deep at most.
fn check_policy(c: &policy::Condition, at: &str, depth: usize) -> Result<(), FlowError> {
    if depth > DEEPEST_CONDITION {
        return Err(invalid(format!(
            "`{at}` nests `not` and `any` deeper than {DEEPEST_CONDITION}."
        )));
    }
    if let Some(pattern) = &c.name {
        if pattern.is_empty() || pattern.chars().count() > LONGEST_TEXT {
            return Err(invalid(format!(
                "`{at}.name` is a pattern of 1 to {LONGEST_TEXT} characters."
            )));
        }
        if let Err(e) = regex::RegexBuilder::new(pattern)
            .case_insensitive(true)
            .build()
        {
            return Err(invalid(format!(
                "`{at}.name` is a pattern that does not read: {e}"
            )));
        }
    }
    for size in [c.min_size_gb, c.max_size_gb].into_iter().flatten() {
        if !size.is_finite() || size < 0.0 {
            return Err(invalid(format!(
                "`{at}` holds a size that is not 0 GiB or more."
            )));
        }
    }
    if let (Some(min), Some(max)) = (c.min_size_gb, c.max_size_gb)
        && min > max
    {
        return Err(invalid(format!(
            "`{at}` holds a min_size_gb above its max_size_gb."
        )));
    }
    for (list, what) in [
        (&c.group, "group"),
        (&c.collective, "collective"),
        (&c.channels, "channels"),
        (&c.service, "service"),
        (&c.edition, "edition"),
        (&c.language, "language"),
        (&c.title_tag, "title_tag"),
    ] {
        check_words(list, &format!("{at}.{what}"))?;
    }
    let lengths = [
        c.any.len(),
        c.kind.len(),
        c.source.len(),
        c.resolution.len(),
        c.video_codec.len(),
        c.hdr.len(),
        c.audio_codec.len(),
    ];
    if lengths.iter().any(|n| *n > MOST_ITEMS) {
        return Err(invalid(format!(
            "`{at}` holds a list of more than {MOST_ITEMS}."
        )));
    }
    for a in &c.any {
        check_policy(a, at, depth + 1)?;
    }
    if let Some(n) = &c.not {
        check_policy(n, at, depth + 1)?;
    }
    Ok(())
}

fn share(v: f64) -> bool {
    v.is_finite() && v > 0.0 && v <= 1.0
}

/// A channel layout as a release name writes it: `2.0`, `5.1`, `7.1`.
fn layout(text: &str) -> bool {
    let Some((main, lfe)) = text.split_once('.') else {
        return false;
    };
    matches!(main, "1" | "2" | "3" | "4" | "5" | "6" | "7") && matches!(lfe, "0" | "1")
}

/// Video settings: `top` for a step's own and a probe's two, which name a codec.
fn check_video(v: &Video, n: usize, what: &str, top: bool) -> Result<(), FlowError> {
    let at = |field: &str, why: &str| {
        FlowError::At(
            Spot::in_step(n, what, field),
            format!("Step {n}, {what}: {why}"),
        )
    };
    if top && v.codec.is_none() {
        return Err(at("codec", "`codec` is hevc, av1, h264 or copy."));
    }
    if let Some(q) = v.quality {
        let forms = [
            q.cq.is_some(),
            q.qp.is_some(),
            q.vbr_kbps.is_some() || q.peak_kbps.is_some(),
        ];
        if forms.iter().filter(|f| **f).count() != 1 {
            return Err(at(
                "quality",
                "`quality` is one of { cq }, { qp } or { vbr_kbps, peak_kbps }.",
            ));
        }
        if q.cq.is_some_and(|c| c > 63) {
            return Err(at("quality", "`cq` is 0 to 63."));
        }
        if q.vbr_kbps.is_some() || q.peak_kbps.is_some() {
            match (q.vbr_kbps, q.peak_kbps) {
                (Some(vbr), Some(peak)) if vbr > 0 && peak >= vbr => {}
                _ => {
                    return Err(at(
                        "quality",
                        "`vbr_kbps` and `peak_kbps` are both set, and the peak is not below the bitrate.",
                    ));
                }
            }
        }
    }
    if let Some(c) = v.cap {
        if c.of_source.is_some_and(|s| !share(s)) {
            return Err(at("cap", "`of_source` is a share above 0, at most 1."));
        }
        if c.max_kbps == Some(0) {
            return Err(at("cap", "`max_kbps` is above 0."));
        }
    }
    if v.preset
        .as_ref()
        .is_some_and(|p| !PRESETS.contains(&p.as_str()))
    {
        return Err(at(
            "preset",
            "`preset` is one of the encoder's presets: p1 to p7, or ultrafast to placebo.",
        ));
    }
    if v.when.is_some() {
        return Err(at(
            "by_condition",
            "`when` belongs to an override of `by_condition`.",
        ));
    }
    if !v.by_condition.is_empty() {
        if !top {
            return Err(at(
                "by_condition",
                "`by_condition` sits on a step's own settings.",
            ));
        }
        if v.by_condition.len() > MOST_CONDITIONS {
            return Err(at(
                "by_condition",
                &format!("`by_condition` holds {MOST_CONDITIONS} overrides at most."),
            ));
        }
        for (i, o) in v.by_condition.iter().enumerate() {
            let column = format!("condition {}", i + 1);
            let in_column = |field: &str, why: &str| {
                FlowError::At(
                    Spot {
                        over: Some(column.clone()),
                        ..Spot::in_step(n, what, field)
                    },
                    format!("Step {n}, {what}: {why}"),
                )
            };
            let Some(when) = o.when.as_ref().filter(|w| !w.is_empty()) else {
                return Err(in_column(
                    "when",
                    "an override of `by_condition` needs a condition in `when`.",
                ));
            };
            check_condition(when, "when").map_err(|e| match e {
                FlowError::Invalid(why) => in_column("when", &why),
                other => other,
            })?;
            if o.by_height.is_some() || o.by_kind.is_some() || !o.by_condition.is_empty() {
                return Err(in_column(
                    "by_condition",
                    "an override of `by_condition` holds settings, nothing deeper.",
                ));
            }
            let own = Video {
                when: None,
                ..o.clone()
            };
            check_video(&own, n, what, false).map_err(|e| e.over(column.clone()))?;
        }
    }
    if let Some(by) = v.by_height.as_deref() {
        if !top {
            return Err(at(
                "by_height",
                "`by_height` holds settings, not another `by_height`.",
            ));
        }
        for (label, over) in [("1080p", &by.p1080), ("2160p", &by.p2160)] {
            if let Some(o) = over {
                if o.by_height.is_some() || o.by_kind.is_some() {
                    return Err(at(
                        "by_height",
                        &format!(
                            "`by_height.{label}` holds settings, not `by_height` or `by_kind`."
                        ),
                    ));
                }
                check_video(o, n, what, false).map_err(|e| e.over(label.to_string()))?;
            }
        }
    }
    if let Some(by) = v.by_kind.as_deref() {
        if !top {
            return Err(at("by_kind", "`by_kind` sits on a step's own settings."));
        }
        for (label, over) in [("movie", &by.movie), ("episode", &by.episode)] {
            if let Some(o) = over {
                if o.by_kind.is_some() {
                    return Err(at(
                        "by_kind",
                        &format!(
                            "`by_kind.{label}` holds settings and a `by_height`, not `by_kind`."
                        ),
                    ));
                }
                let own = Video {
                    by_height: None,
                    ..o.clone()
                };
                check_video(&own, n, what, false).map_err(|e| e.over(label.to_string()))?;
                if let Some(inner) = o.by_height.as_deref() {
                    for (height, o) in [("1080p", &inner.p1080), ("2160p", &inner.p2160)] {
                        let Some(o) = o else {
                            continue;
                        };
                        if o.by_height.is_some() || o.by_kind.is_some() {
                            return Err(at(
                                "by_kind",
                                "`by_kind` holds a `by_height` of settings, nothing deeper.",
                            ));
                        }
                        check_video(o, n, what, false)
                            .map_err(|e| e.over(format!("{label} {height}")))?;
                    }
                }
            }
        }
    }
    Ok(())
}

/// Copied video takes no quality, cap or preset, for a file of any height and kind.
fn copy_takes_nothing(v: &Video, n: usize, what: &str) -> Result<(), FlowError> {
    let set = v.resolutions().into_iter().any(|r| {
        r.codec == Some(Codec::Copy)
            && (r.quality.is_some() || r.cap.is_some() || r.preset.is_some())
    });
    if set {
        Err(FlowError::At(
            Spot::in_step(n, what, "codec"),
            format!(
                "Step {n}: video that is copied takes no quality, cap or preset, for any height or kind."
            ),
        ))
    } else {
        Ok(())
    }
}

fn check_step(step: &Step, n: usize) -> Result<(), FlowError> {
    // A problem at a field of the step's own settings; with no field, at the step.
    let at = |field: &str, why: &str| {
        let spot = if field.is_empty() {
            Spot::step(n)
        } else {
            Spot::in_step(n, "", field)
        };
        FlowError::At(spot, format!("Step {n}: {why}"))
    };
    let placed = |field: &'static str| move |e: FlowError| e.at(Spot::in_step(n, "", field));
    match step {
        Step::Check(c) => {
            if c.when.is_empty() {
                return Err(at("when", "a check needs a condition in `when`."));
            }
            check_condition(&c.when, "when").map_err(placed("when"))?;
            let reason = c.reason.trim();
            if reason.is_empty() || reason.chars().count() > LONGEST {
                return Err(at("reason", "`reason` is 1 to 120 characters."));
            }
        }
        Step::Video(v) => {
            check_video(v, n, "video", true)?;
            copy_takes_nothing(v, n, "video")?;
        }
        Step::ChooseByProbe(p) => {
            let probe = &p.probe;
            let in_probe = |field: &str, why: &str| {
                FlowError::At(Spot::in_step(n, "probe", field), format!("Step {n}: {why}"))
            };
            if matches!(probe.codec, None | Some(Codec::Copy)) {
                return Err(in_probe(
                    "codec",
                    "`probe` names a codec to encode and a quality.",
                ));
            }
            if probe.quality.is_none() {
                return Err(in_probe(
                    "quality",
                    "`probe` names a codec to encode and a quality.",
                ));
            }
            let only = Video {
                codec: probe.codec,
                quality: probe.quality,
                ..Video::default()
            };
            if *probe != only {
                return Err(FlowError::At(
                    Spot {
                        part: Some("probe".to_string()),
                        ..Spot::step(n)
                    },
                    format!("Step {n}: `probe` takes a codec and a quality alone."),
                ));
            }
            check_video(probe, n, "probe", true)?;
            if p.threshold_kbps == 0 {
                return Err(at(
                    "threshold_kbps",
                    "`threshold_kbps` is required, above 0: it depends on the library.",
                ));
            }
            check_video(&p.clean, n, "under", true)?;
            check_video(&p.grainy, n, "over", true)?;
            copy_takes_nothing(&p.clean, n, "under")?;
            copy_takes_nothing(&p.grainy, n, "over")?;
            if let Some(when) = &p.grainy_when {
                if when.is_empty() {
                    return Err(at("over_when", "`over_when` needs a condition."));
                }
                check_condition(when, "over_when").map_err(placed("over_when"))?;
            }
        }
        Step::QualitySearch(q) => {
            for (field, v) in [
                ("vmaf_pooled", q.vmaf_pooled),
                ("vmaf_sample", q.vmaf_sample),
            ] {
                if v.is_some_and(|v| !v.is_finite() || !(0.0..=100.0).contains(&v)) {
                    return Err(at(field, &format!("`{field}` is 0 to 100.")));
                }
            }
            if q.cambi_rise.is_some_and(|v| !v.is_finite() || v < 0.0) {
                return Err(at("cambi_rise", "`cambi_rise` is 0 or more."));
            }
            if let Some(l) = q.ladder {
                let (low, high) = (l.from.min(l.to), l.from.max(l.to));
                if !(low..=high).contains(&l.start) || high > 63 {
                    return Err(at(
                        "ladder",
                        "`ladder` runs from one quality to another up to 63, and starts between them.",
                    ));
                }
            }
            if *q == QualitySearch::default() {
                return Err(at("", "a quality search needs a VMAF target or a ladder."));
            }
        }
        Step::Audio(a) => {
            let Some(codec) = a.codec else {
                return Err(at("codec", "`codec` is opus or copy."));
            };
            // Copied audio may add one compatibility track (Ensure audio stream on Tdarr).
            if codec == AudioCodec::Copy && !a.bitrates.is_empty() {
                return Err(at("codec", "audio that is copied takes no bitrates."));
            }
            // The languages kept say it all: an encode keeps the original's alone without them.
            if a.dubs.is_some() && (codec != AudioCodec::Copy || a.languages.is_some()) {
                return Err(at(
                    "dubs",
                    "`dubs` goes with copied audio that names no `languages`.",
                ));
            }
            if a.bitrates.len() > MOST_ITEMS {
                return Err(at(
                    "bitrates",
                    &format!("`bitrates` holds {MOST_ITEMS} layouts at most."),
                ));
            }
            for (l, kbps) in &a.bitrates {
                if !layout(l) || *kbps == 0 || *kbps > 1536 {
                    return Err(at(
                        "bitrates",
                        &format!(
                            "`bitrates` maps a layout such as 5.1 to 1 to 1536 kbps, not `{l}` = {kbps}."
                        ),
                    ));
                }
            }
            if let Some(c) = &a.compat
                && (!layout(&c.channels) || c.kbps == 0 || c.kbps > 1536)
            {
                return Err(at(
                    "compat",
                    "`compat` names a codec, a layout such as 5.1 and 1 to 1536 kbps.",
                ));
            }
            if let Some(Languages::OriginalAnd(list)) = &a.languages {
                if list.is_empty() {
                    return Err(at(
                        "languages",
                        "`original_and` lists one language or more.",
                    ));
                }
                check_languages(list, "original_and").map_err(placed("languages"))?;
            }
        }
        Step::Subtitles(s) => {
            if *s == Subtitles::default() {
                return Err(at("", "a subtitles step needs a setting."));
            }
            if let Some(TextTracks::Languages(list)) = &s.keep_text {
                if list.is_empty() {
                    return Err(at(
                        "keep_text",
                        "`keep_text` is true, false or a list of languages.",
                    ));
                }
                check_languages(list, "keep_text").map_err(placed("keep_text"))?;
            }
        }
        // Matroska or MP4, as the model reads it: nothing to hold.
        Step::Container(_) => {}
        Step::Verify(v) => {
            if *v == Verify::default() {
                return Err(at("", "a verify step needs a check."));
            }
            match v.tracks_agree {
                Some(t @ Tolerance::Seconds(_)) if !verify::tolerance_holds(t) => {
                    return Err(at(
                        "tracks_agree",
                        "`tracks_agree` is 0 to 3600 seconds, or { share } of the longest track.",
                    ));
                }
                Some(t @ Tolerance::Share(_)) if !verify::tolerance_holds(t) => {
                    return Err(at(
                        "tracks_agree",
                        "`tracks_agree.share` is a share above 0, at most 1.",
                    ));
                }
                _ => {}
            }
            if v.video_coverage.is_some_and(|s| !share(s)) {
                return Err(at(
                    "video_coverage",
                    "`video_coverage` is a share above 0, at most 1.",
                ));
            }
            if let Some(size) = v.size
                && !verify::size_holds(size)
            {
                return Err(at(
                    "size",
                    "`size` holds a min_share, a max_share or both, above 0 and at most 10.",
                ));
            }
        }
    }
    Ok(())
}

/// The tokens of a template, or why it does not read.
pub fn template_tokens(template: &str) -> Result<Vec<&str>, String> {
    let mut out = Vec::new();
    let mut rest = template;
    while let Some(open) = rest.find(['{', '}']) {
        if rest[open..].starts_with('}') {
            return Err("a `}` closes nothing".to_string());
        }
        let after = &rest[open + 1..];
        let Some(close) = after.find(['{', '}']) else {
            return Err("a `{` is not closed".to_string());
        };
        if after[close..].starts_with('{') {
            return Err("a `{` opens inside a token".to_string());
        }
        let token = &after[..close];
        if !NAME_TOKENS.contains(&token) {
            return Err(format!("`{{{token}}}` is not a token"));
        }
        out.push(token);
        rest = &after[close + 1..];
    }
    Ok(out)
}

/// A template's own text: what is left of it without its tokens.
pub fn template_text(template: &str) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        match rest[open..].find('}') {
            Some(close) => rest = &rest[open + close + 1..],
            None => {
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

fn check_output(o: &Output) -> Result<(), FlowError> {
    if let Some(name) = &o.name {
        let templates = name.templates();
        if templates.is_empty() {
            return Err(invalid_at(
                "output.name",
                "`name` holds a template for movies, episodes or both.",
            ));
        }
        for t in templates {
            if t.trim().is_empty() || t.chars().count() > LONGEST {
                return Err(invalid_at(
                    "output.name",
                    "A name template is 1 to 120 characters.",
                ));
            }
            // Its text goes into a file's name, as a release group does: no control character.
            if t.chars().any(char::is_control) {
                return Err(invalid_at(
                    "output.name",
                    "A name template holds no control character, a newline among them.",
                ));
            }
            template_tokens(t)
                .map_err(|why| invalid_at("output.name", format!("The name template: {why}.")))?;
            // Its own text is in every name it makes: a name holds no folder and is not hidden.
            if template_text(t).contains(['/', '\\']) || t.trim_start().starts_with('.') {
                return Err(invalid_at(
                    "output.name",
                    "A name template's text holds no `/` or `\\` and does not start with `.`.",
                ));
            }
        }
    }
    if o.group.len() > MOST_ITEMS {
        return Err(invalid_at(
            "output.group",
            format!("`group` and `after` hold {MOST_ITEMS} entries at most."),
        ));
    }
    if o.after.len() > MOST_ITEMS {
        return Err(invalid_at(
            "output.after",
            format!("`group` and `after` hold {MOST_ITEMS} entries at most."),
        ));
    }
    for g in &o.group {
        let word = match g {
            Group::Source => continue,
            Group::Fixed(g) => g,
            Group::When { group, when } => {
                if when.is_empty() {
                    return Err(invalid_at(
                        "output.group",
                        "A `group` with `when` needs a condition.",
                    ));
                }
                check_condition(when, "group").map_err(|e| e.at(Spot::field("output.group")))?;
                group
            }
        };
        // A release group goes into a file's name: no space, path separator or control
        // character.
        if word.is_empty()
            || word.chars().count() > LONGEST
            || word
                .chars()
                .any(|c| c.is_whitespace() || c.is_control() || c == '/' || c == '\\')
            || word == SOURCE_GROUP
        {
            return Err(invalid_at(
                "output.group",
                format!("`group` holds release groups and `source`, not `{word}`."),
            ));
        }
    }
    let folder_only = o.folder.is_some() || o.remove_source.is_some();
    match o.to {
        To::Folder => match &o.folder {
            Some(f) if f.starts_with('/') && f.chars().count() <= LONGEST_TEXT => {}
            _ => {
                return Err(invalid_at(
                    "output.folder",
                    "`to = folder` takes a `folder`, an absolute path.",
                ));
            }
        },
        _ if folder_only => {
            return Err(invalid_at(
                "output.to",
                "`folder` and `remove_source` go with `to = folder`.",
            ));
        }
        _ => {}
    }
    if o.to != To::Manager && (o.import_mode.is_some() || !o.after.is_empty()) {
        return Err(invalid_at(
            "output.to",
            "`import_mode` and `after` go with `to = manager`.",
        ));
    }
    if o.after
        .iter()
        .any(|a| a.profile.trim().is_empty() || a.profile.chars().count() > LONGEST)
    {
        return Err(invalid_at(
            "output.after",
            "`after` names a quality profile.",
        ));
    }
    Ok(())
}
