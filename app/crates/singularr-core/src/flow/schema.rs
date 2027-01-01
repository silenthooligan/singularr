//! A flow's form, described from the model: what a page needs to draw the editor of every flow
//! with no list of settings of its own (`GET /api/v1/processing/flows/schema`). Each step kind
//! with its settings, each setting with its type, its range or its choices, its unit and its
//! words, and whether it differs by height and kind; the columns it differs by; the steps the
//! compiler adds; the fields of a condition; the output's settings and the flow's own; the
//! languages a setting names. Each kind says where its steps run (Singularr, Tdarr or the step
//! runner) and which of its settings move a step elsewhere, as [`super::Step::runs`] decides.
//!
//! A setting's `key` is its member in the flow's JSON form, under what holds it, so a form reads
//! and writes a flow as `PUT` takes it. A choice's value is the model's own value as it
//! serializes. The tests hold the description to the model: every member a flow can have is
//! described, every new step passes the checks at save, and every choice reads back as a value
//! of the model.
//!
//! The types of a setting (`type`):
//!
//! - `choice`: one of `choices` (their `value` is any JSON value: a word, a number, `true`).
//! - `choices`: a list of values of `choices`.
//! - `number`: a number from `min` to `max`, whole when `step` is 1, in `unit`.
//! - `share`: a share of something, from `min` to `max` (a page shows it as a percentage).
//! - `text`: a string of `max` characters at most; `pattern` is a JavaScript pattern it matches.
//! - `words`: a list of strings, each of `max` characters at most.
//! - `one_of`: one of `forms`. A form with a `value` is that value; a `bare` form is the value of
//!   its one field alone; any other form is an object of its fields.
//! - `parts`: an object of the fields in `fields`, each one optional unless `required`. An
//!   object with none of them is the setting unset.
//! - `map`: an object from the keys in `choices` to a value of the one field in `fields`.
//! - `list`: a list of objects of the fields in `fields`.
//! - `condition`: a condition, whose fields are the schema's `condition`.
//! - `template`: a name template of the schema's `tokens`.
//! - `groups`: an output's release groups: `source`, a release group, or one with a condition
//!   (`{group, when}`).
//! - `range`: an object with a `min` and a `max`, either optional, in `unit`.
//! - `flag`: `true` or `false`, worded by `choices`.

use super::{
    AudioCodec, AudioDefault, BitDepth, Codec, CompatCodec, DolbyVision, Format, Hdr, Health,
    Height, ImportMode, Kind, NAME_TOKENS, PRESETS, Runs, Scale, StepKind, Then, To, Tracks,
    languages::LANGUAGES,
};
use crate::release::{self, HdrFormat, MediaKind, Resolution, Source, VideoCodec};
use serde::Serialize;
use serde_json::{Value, json};
use std::sync::LazyLock;

/// The same files an owner can import. The server never reads a template from an installation.
static TEMPLATES: LazyLock<Vec<super::Flow>> = LazyLock::new(|| {
    [
        include_str!("../../../../rules/flows/health-quick.toml"),
        include_str!("../../../../rules/flows/convert-hevc.toml"),
        include_str!("../../../../rules/flows/convert-av1.toml"),
        include_str!("../../../../rules/flows/downscale-1080p.toml"),
        include_str!("../../../../rules/flows/remove-image-subtitles.toml"),
    ]
    .into_iter()
    .map(|text| super::Flow::from_toml(text).expect("shipped flow template"))
    .collect()
});

/// The form of every flow.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Schema {
    /// Starting points in New flow, in display order. Saving a copy gives it its own key.
    pub templates: &'static [super::Flow],
    /// The flow's own settings: its key and its name.
    pub flow: Vec<Field>,
    /// What it applies to, beside the condition: the managers whose files it takes and the queue
    /// roots it serves.
    pub applies: Vec<Field>,
    /// The step kinds a person adds, in the catalog's order.
    pub steps: Vec<StepForm>,
    /// The steps the compiler adds, which nobody edits.
    pub added: Vec<AddedStep>,
    /// The columns a setting of a group with `columns` differs by.
    pub columns: Vec<Column>,
    /// The output's settings.
    pub output: Vec<Field>,
    /// The fields of a condition: what a flow applies to, what a check holds on, the files that
    /// take a probe's `over` settings, the files a release group is for, the files an override
    /// of `by_condition` is for.
    pub condition: Vec<Field>,
    /// The tokens a name template takes, each written `{token}`.
    pub tokens: Vec<&'static str>,
    /// The languages a setting with `from: "languages"` names: ISO 639-2 codes, each with its
    /// English name.
    pub languages: Vec<Choice>,
}

/// One kind of step.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StepForm {
    /// Its word in a flow: `video`.
    pub kind: &'static str,
    pub label: &'static str,
    /// The most a flow holds of it. `None`: any number.
    pub most: Option<usize>,
    /// The part of the output it makes: `video`, `audio` or `subtitles`. `None` for a check.
    pub makes: Option<&'static str>,
    /// Where a step of the kind runs while none of `moves` holds.
    pub runs: Runs,
    /// The settings that move a step of the kind elsewhere: the first that holds says where it
    /// runs.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub moves: Vec<Move>,
    /// A new step of the kind: settings that pass the checks at save, but for a `required`
    /// setting with no default, which a person sets (the probe's threshold).
    pub start: Value,
    /// Its settings, in groups: one for most kinds; the probe's, the `under` and the `over`
    /// settings for a probe.
    pub groups: Vec<Group>,
    /// The settings its line in a list of steps shows.
    pub summary: Vec<&'static str>,
}

/// A setting that moves a step elsewhere. It holds where the setting is one of `values`, or,
/// with no `values`, where it is set to anything but one of `except`. For a group with columns
/// it holds where any column or override of `by_condition` sets it so, but in a column of the
/// height `not_at_height`; with `with`, only where that other setting is one of its values too.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Move {
    /// Where the setting sits in the step's settings: `["cap", "of_source"]`.
    pub path: Vec<&'static str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub except: Vec<Value>,
    /// A column of this height never holds it: there the setting is made where the kind runs
    /// (a scale set for 2160p files alone, [`super::native::video_cannot_at`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub not_at_height: Option<&'static str>,
    /// This other setting must also match after the height, kind, kind at that height and
    /// condition have been applied in order (10 bit with H.264).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub with: Option<With>,
    /// Where the step then runs.
    pub runs: Runs,
}

/// Settings that sit together in a step.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Group {
    /// Where they sit in the step: the step itself (empty), or a member of it (`under`).
    pub at: &'static str,
    /// The group's words. `None` for a step's own settings.
    pub label: Option<&'static str>,
    /// They differ by height and kind: each of the schema's `columns` may set them again. They
    /// differ by condition too: each override of `by_condition` (a list, at most
    /// [`super::MOST_CONDITIONS`]) holds a condition in `when` and settings of the group, and
    /// the first whose condition holds for a file is laid over every other column.
    pub columns: bool,
    pub fields: Vec<Field>,
}

/// A column a setting differs by: the files of a height, of a kind, or of both.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Column {
    /// `1080p`, `movie`, `episode 2160p`.
    pub id: String,
    pub label: String,
    pub height: Option<&'static str>,
    pub kind: Option<&'static str>,
    /// Where its settings sit, below the settings it differs from: `["by_kind", "episode",
    /// "by_height", "1080p"]`.
    pub path: Vec<&'static str>,
    /// Shown on every group with `columns`. The others are shown where they hold a setting.
    pub always: bool,
}

/// A step the compiler adds to a flow's steps.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AddedStep {
    pub kind: &'static str,
    pub label: &'static str,
    /// When it is added, in a few words.
    pub when: &'static str,
    pub runs: Runs,
}

/// One setting, or one field of a condition.
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct Field {
    /// Its member in the JSON form, under what holds it. A condition's field is a path:
    /// `file.video_codec`, `height`.
    pub key: &'static str,
    pub label: &'static str,
    /// How it is edited (the module's list).
    #[serde(rename = "type")]
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<Choice>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pattern: Option<&'static str>,
    /// The fields of a `parts`, `map` or `list` value.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<Field>,
    /// The forms of a `one_of` value.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub forms: Vec<Form>,
    /// What holds it needs it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub required: bool,
    /// A condition's field that can be negated: written under `file.not` for "is not".
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub negate: bool,
    /// Its choices are the installation's, which the page has (`libraries`, `managers` or
    /// `roots`), or the schema's own `languages`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<&'static str>,
    /// It is set only while another setting holds one of these values: `{key, values}`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub with: Option<With>,
    /// What it takes when it is not set, in words: `Move`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unset: Option<&'static str>,
    /// One line about it, where the control needs it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub help: Option<&'static str>,
}

/// A value a setting takes, with its words.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Choice {
    pub value: Value,
    pub label: String,
}

/// One form of a `one_of` setting.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Form {
    pub id: &'static str,
    pub label: &'static str,
    /// The form is this value.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
    /// The form is the value of its one field alone.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub bare: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<Field>,
}

/// The setting another one depends on, and the values it shows with.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct With {
    pub key: &'static str,
    pub values: Vec<Value>,
}

/// A model value as it serializes in a flow.
fn value<T: Serialize>(v: T) -> Value {
    serde_json::to_value(v).unwrap_or_default()
}

fn choice<T: Serialize>(v: T, label: impl Into<String>) -> Choice {
    Choice {
        value: value(v),
        label: label.into(),
    }
}

fn field(key: &'static str, label: &'static str, kind: &'static str) -> Field {
    Field {
        key,
        label,
        kind,
        ..Field::default()
    }
}

fn pick(key: &'static str, label: &'static str, choices: Vec<Choice>) -> Field {
    Field {
        choices,
        ..field(key, label, "choice")
    }
}

fn number(key: &'static str, label: &'static str, min: f64, max: Option<f64>, step: f64) -> Field {
    Field {
        min: Some(min),
        max,
        step: Some(step),
        ..field(key, label, "number")
    }
}

fn kbps(key: &'static str, label: &'static str) -> Field {
    Field {
        unit: Some("kbps"),
        ..number(key, label, 1.0, Some(f64::from(u32::MAX)), 1.0)
    }
}

/// A share above 0 and at most `max`.
fn share(key: &'static str, label: &'static str, max: f64) -> Field {
    Field {
        min: Some(0.0),
        max: Some(max),
        step: Some(0.01),
        ..field(key, label, "share")
    }
}

/// A setting that moves a step to the step runner when it is one of these values.
fn to_runner(path: Vec<&'static str>, values: Vec<Value>) -> Move {
    Move {
        path,
        values,
        except: Vec::new(),
        not_at_height: None,
        with: None,
        runs: Runs::Runner,
    }
}

/// A setting that moves a step when it is set to anything but these.
fn set_but(path: Vec<&'static str>, except: Vec<Value>, runs: Runs) -> Move {
    Move {
        path,
        values: Vec::new(),
        except,
        not_at_height: None,
        with: None,
        runs,
    }
}

/// A list of languages of the schema's `languages`.
fn language_list(key: &'static str, label: &'static str) -> Field {
    Field {
        from: Some("languages"),
        help: Some("ISO 639-2 codes: eng"),
        ..words(key, label)
    }
}

fn yes_no(key: &'static str, label: &'static str) -> Field {
    pick(key, label, vec![choice(true, "Yes"), choice(false, "No")])
}

fn required(f: Field) -> Field {
    Field {
        required: true,
        ..f
    }
}

fn help(f: Field, words: &'static str) -> Field {
    Field {
        help: Some(words),
        ..f
    }
}

/// A list of words, each at most 120 characters (the flow's longest word).
fn words(key: &'static str, label: &'static str) -> Field {
    Field {
        max: Some(120.0),
        ..field(key, label, "words")
    }
}

fn codec_label(c: Codec) -> &'static str {
    match c {
        Codec::Hevc => "HEVC",
        Codec::Av1 => "AV1",
        Codec::H264 => "H.264",
        Codec::Copy => "Copy",
    }
}

fn dolby_vision_label(d: DolbyVision) -> &'static str {
    match d {
        DolbyVision::Copy => "Copy",
        DolbyVision::DropRpu => "Drop RPU",
        DolbyVision::Stop => "Stop",
    }
}

/// The quality of an encode: a constant quality, a constant quantizer or a bitrate with its peak.
fn quality() -> Field {
    Field {
        forms: vec![
            Form {
                id: "cq",
                label: "CQ",
                value: None,
                bare: false,
                fields: vec![required(number("cq", "CQ", 0.0, Some(63.0), 1.0))],
            },
            Form {
                id: "qp",
                label: "QP",
                value: None,
                bare: false,
                fields: vec![required(number(
                    "qp",
                    "QP",
                    0.0,
                    Some(f64::from(u8::MAX)),
                    1.0,
                ))],
            },
            Form {
                id: "vbr",
                label: "Bitrate",
                value: None,
                bare: false,
                fields: vec![
                    required(kbps("vbr_kbps", "Bitrate")),
                    required(help(kbps("peak_kbps", "Peak"), "At least the bitrate")),
                ],
            },
        ],
        ..field("quality", "Quality", "one_of")
    }
}

/// Video settings: a step's own, an override's, and each of a probe's two.
fn video_fields(top: bool) -> Vec<Field> {
    let codec = pick(
        "codec",
        "Codec",
        [Codec::Hevc, Codec::Av1, Codec::H264, Codec::Copy]
            .into_iter()
            .map(|c| choice(c, codec_label(c)))
            .collect(),
    );
    vec![
        if top { required(codec) } else { codec },
        quality(),
        Field {
            fields: vec![
                Field {
                    unit: Some("of source"),
                    help: Some("Share of the source's video bitrate"),
                    ..share("of_source", "Of source", 1.0)
                },
                kbps("max_kbps", "At most"),
            ],
            help: Some("The lower of the two holds"),
            ..field("cap", "Cap", "parts")
        },
        pick(
            "bit_depth",
            "Bit depth",
            vec![
                choice(BitDepth::Source, "Source"),
                choice(BitDepth::Ten, "10 bit"),
            ],
        ),
        Field {
            unset: Some("The encoder's own"),
            help: Some("p1 to p7 for NVENC; ultrafast to placebo for x264 and x265"),
            ..pick(
                "preset",
                "Preset",
                PRESETS.into_iter().map(|p| choice(p, p)).collect(),
            )
        },
        Field {
            unset: Some("Source size"),
            ..pick("scale", "Scale", vec![choice(Scale::P1080, "1080p")])
        },
        pick("hdr", "HDR", vec![choice(Hdr::Keep, "Keep")]),
        pick(
            "dolby_vision",
            "Dolby Vision",
            [DolbyVision::Copy, DolbyVision::DropRpu, DolbyVision::Stop]
                .into_iter()
                .map(|d| choice(d, dolby_vision_label(d)))
                .collect(),
        ),
    ]
}

/// The channel layouts a bitrate or a compatibility track names: `1.0` to `7.1`.
fn layouts() -> Vec<Choice> {
    (1..=7)
        .flat_map(|main| (0..=1).map(move |lfe| format!("{main}.{lfe}")))
        .map(|l| Choice {
            value: Value::String(l.clone()),
            label: l,
        })
        .collect()
}

fn tracks(key: &'static str, label: &'static str) -> Field {
    pick(
        key,
        label,
        vec![choice(Tracks::Drop, "Drop"), choice(Tracks::Keep, "Keep")],
    )
}

fn check_form() -> StepForm {
    StepForm {
        kind: StepKind::Check.id(),
        label: StepKind::Check.label(),
        most: None,
        makes: None,
        runs: Runs::Singularr,
        moves: Vec::new(),
        start: json!({"kind": "check", "when": {"file": {"max_size_gb": 0.048828125}},
                      "then": "skip", "reason": "At most 50 MiB"}),
        groups: vec![Group {
            at: "",
            label: None,
            columns: false,
            fields: vec![
                required(field("when", "Condition", "condition")),
                required(help(
                    pick(
                        "then",
                        "Outcome",
                        vec![choice(Then::Skip, "Skip"), choice(Then::Stop, "Stop")],
                    ),
                    "Skip closes the run not needed; stop fails it",
                )),
                required(Field {
                    max: Some(120.0),
                    help: Some("The run's reason when the check holds"),
                    ..field("reason", "Reason", "text")
                }),
            ],
        }],
        summary: vec!["reason"],
    }
}

fn video_form() -> StepForm {
    StepForm {
        kind: StepKind::Video.id(),
        label: StepKind::Video.label(),
        most: Some(1),
        makes: Some("video"),
        runs: Runs::Tdarr,
        moves: video_moves(),
        start: json!({"kind": "video", "codec": "hevc", "quality": {"cq": 23}}),
        groups: vec![Group {
            at: "",
            label: None,
            columns: true,
            fields: video_fields(true),
        }],
        summary: vec!["codec", "quality"],
    }
}

/// What moves video to the step runner: a cap that is a share of the source's bitrate, Dolby
/// Vision copied or dropped to its base layer, and what Tdarr's Set video encoder takes no input
/// for (`super::native::video_cannot_at`): a cap of a bitrate, a constant quantizer, a bitrate,
/// a preset outside x264's and x265's words (AV1 takes none there), a scale but for 2160p files
/// alone (Tdarr's Set video resolution scales up as well as down), and 10 bit with H.264.
fn video_moves() -> Vec<Move> {
    let mut native = super::PRESETS.to_vec();
    native.retain(|p| !super::native::presets(super::Codec::Hevc).contains(p));
    vec![
        set_but(vec!["cap", "of_source"], Vec::new(), Runs::Runner),
        to_runner(
            vec!["dolby_vision"],
            vec![value(DolbyVision::Copy), value(DolbyVision::DropRpu)],
        ),
        set_but(vec!["cap", "max_kbps"], Vec::new(), Runs::Runner),
        set_but(vec!["quality", "qp"], Vec::new(), Runs::Runner),
        set_but(vec!["quality", "vbr_kbps"], Vec::new(), Runs::Runner),
        to_runner(vec!["preset"], native.into_iter().map(value).collect()),
        Move {
            with: Some(With {
                key: "codec",
                values: vec![value(Codec::Av1)],
            }),
            ..set_but(vec!["preset"], Vec::new(), Runs::Runner)
        },
        Move {
            not_at_height: Some(Height::P2160.label()),
            ..to_runner(vec!["scale"], vec![value(Scale::P1080)])
        },
        Move {
            with: Some(With {
                key: "codec",
                values: vec![value(Codec::H264)],
            }),
            ..to_runner(vec!["bit_depth"], vec![value(BitDepth::Ten)])
        },
    ]
}

fn probe_form() -> StepForm {
    let probe_codec = pick(
        "codec",
        "Codec",
        [Codec::Hevc, Codec::Av1, Codec::H264]
            .into_iter()
            .map(|c| choice(c, codec_label(c)))
            .collect(),
    );
    StepForm {
        kind: StepKind::ChooseByProbe.id(),
        label: StepKind::ChooseByProbe.label(),
        most: Some(1),
        makes: Some("video"),
        runs: Runs::Runner,
        moves: Vec::new(),
        start: json!({"kind": "choose_by_probe",
                      "probe": {"codec": "hevc", "quality": {"cq": 20}},
                      "under": {"codec": "hevc", "quality": {"cq": 20}},
                      "over": {"codec": "hevc", "quality": {"vbr_kbps": 10000, "peak_kbps": 14000}}}),
        groups: vec![
            Group {
                at: "",
                label: None,
                columns: false,
                fields: vec![
                    required(help(
                        kbps("threshold_kbps", "Threshold"),
                        "The probe's peak at or under it takes the under settings; it depends on the library",
                    )),
                    help(
                        field("over_when", "Over when", "condition"),
                        "These files take the over settings with no probe",
                    ),
                ],
            },
            Group {
                at: "probe",
                label: Some("Probe"),
                columns: false,
                fields: vec![required(probe_codec), required(quality())],
            },
            Group {
                at: "under",
                label: Some("Under the threshold"),
                columns: true,
                fields: video_fields(true),
            },
            Group {
                at: "over",
                label: Some("Over the threshold"),
                columns: true,
                fields: video_fields(true),
            },
        ],
        summary: vec!["threshold_kbps"],
    }
}

fn quality_search_form() -> StepForm {
    let vmaf = |key, label| number(key, label, 0.0, Some(100.0), 0.1);
    StepForm {
        kind: StepKind::QualitySearch.id(),
        label: StepKind::QualitySearch.label(),
        most: Some(1),
        makes: Some("video"),
        runs: Runs::Runner,
        moves: Vec::new(),
        start: json!({"kind": "quality_search", "vmaf_pooled": 95.0,
                      "ladder": {"from": 18, "to": 30, "start": 23}}),
        groups: vec![Group {
            at: "",
            label: None,
            columns: false,
            fields: vec![
                vmaf("vmaf_pooled", "VMAF pooled"),
                vmaf("vmaf_sample", "VMAF sample"),
                number("cambi_rise", "CAMBI rise", 0.0, None, 0.1),
                Field {
                    fields: vec![
                        required(number("from", "From", 0.0, Some(63.0), 1.0)),
                        required(number("to", "To", 0.0, Some(63.0), 1.0)),
                        required(help(
                            number("start", "Start", 0.0, Some(63.0), 1.0),
                            "Between from and to",
                        )),
                    ],
                    ..field("ladder", "Ladder", "parts")
                },
            ],
        }],
        summary: vec!["vmaf_pooled"],
    }
}

fn audio_form() -> StepForm {
    StepForm {
        kind: StepKind::Audio.id(),
        label: StepKind::Audio.label(),
        most: Some(1),
        makes: Some("audio"),
        runs: Runs::Tdarr,
        moves: vec![
            to_runner(vec!["codec"], vec![value(AudioCodec::Opus)]),
            to_runner(vec!["default"], vec![value(AudioDefault::Original)]),
            set_but(vec!["languages"], Vec::new(), Runs::Runner),
            to_runner(vec!["commentary"], vec![value(Tracks::Drop)]),
            to_runner(vec!["dubs"], vec![value(Tracks::Drop)]),
            to_runner(vec!["asr"], vec![json!(true)]),
            to_runner(vec!["never_above_source"], vec![json!(true)]),
        ],
        start: json!({"kind": "audio", "codec": "opus"}),
        groups: vec![Group {
            at: "",
            label: None,
            columns: false,
            fields: vec![
                required(pick(
                    "codec",
                    "Codec",
                    vec![
                        choice(AudioCodec::Opus, "Opus"),
                        choice(AudioCodec::Copy, "Copy"),
                    ],
                )),
                pick(
                    "default",
                    "Default track",
                    vec![
                        choice(AudioDefault::Original, "Original language"),
                        choice(AudioDefault::Keep, "As the source"),
                    ],
                ),
                Field {
                    forms: vec![
                        Form {
                            id: "original",
                            label: "Original",
                            value: Some(json!("original")),
                            bare: false,
                            fields: Vec::new(),
                        },
                        Form {
                            id: "original_and",
                            label: "Original and",
                            value: None,
                            bare: false,
                            fields: vec![required(language_list("original_and", "Languages"))],
                        },
                    ],
                    ..field("languages", "Languages", "one_of")
                },
                Field {
                    choices: layouts(),
                    fields: vec![number("kbps", "Bitrate", 1.0, Some(1536.0), 1.0)],
                    unit: Some("kbps"),
                    ..field("bitrates", "Bitrates", "map")
                },
                Field {
                    fields: vec![
                        required(pick(
                            "codec",
                            "Codec",
                            vec![
                                choice(CompatCodec::Eac3, "EAC3"),
                                choice(CompatCodec::Ac3, "AC3"),
                                choice(CompatCodec::Aac, "AAC"),
                            ],
                        )),
                        required(Field {
                            choices: layouts(),
                            ..field("channels", "Channels", "choice")
                        }),
                        required(Field {
                            unit: Some("kbps"),
                            ..number("kbps", "Bitrate", 1.0, Some(1536.0), 1.0)
                        }),
                    ],
                    help: Some(
                        "A second track beside the target one. On Tdarr's own plugins it is made from English audio, else from untagged audio; a file with neither gets none, and its plan says so",
                    ),
                    ..field("compat", "Compatibility track", "parts")
                },
                help(
                    yes_no("pass_target", "Target passthrough"),
                    "A track already in the target codec and layout passes",
                ),
                help(
                    yes_no("never_above_source", "Source bitrate limit"),
                    "Never above the source track's bitrate",
                ),
                tracks("commentary", "Commentary"),
                help(
                    tracks("dubs", "Dubs"),
                    "Copied audio in other languages beside the original one",
                ),
                tracks("lossless", "Lossless"),
                help(
                    yes_no("asr", "Language by speech"),
                    "Confirms a track's language from its speech",
                ),
            ],
        }],
        summary: vec!["codec"],
    }
}

fn subtitles_form() -> StepForm {
    StepForm {
        kind: StepKind::Subtitles.id(),
        label: StepKind::Subtitles.label(),
        most: Some(1),
        makes: Some("subtitles"),
        runs: Runs::Tdarr,
        moves: vec![
            set_but(
                vec!["keep_text"],
                vec![json!(true), json!(false)],
                Runs::Runner,
            ),
            to_runner(vec!["flag_forced"], vec![json!(true)]),
            to_runner(vec!["retry_without"], vec![json!(true)]),
        ],
        start: json!({"kind": "subtitles", "drop_bitmap": true}),
        groups: vec![Group {
            at: "",
            label: None,
            columns: false,
            fields: vec![
                Field {
                    forms: vec![
                        Form {
                            id: "all",
                            label: "All",
                            value: Some(json!(true)),
                            bare: false,
                            fields: Vec::new(),
                        },
                        Form {
                            id: "none",
                            label: "None",
                            value: Some(json!(false)),
                            bare: false,
                            fields: Vec::new(),
                        },
                        Form {
                            id: "languages",
                            label: "These languages",
                            value: None,
                            bare: true,
                            fields: vec![required(language_list("languages", "Languages"))],
                        },
                    ],
                    ..field("keep_text", "Text subtitles", "one_of")
                },
                yes_no("drop_bitmap", "Drop image subtitles"),
                help(
                    yes_no("flag_forced", "Flag forced"),
                    "A track of only foreign lines is flagged forced",
                ),
                help(
                    yes_no("retry_without", "Retry without subtitles"),
                    "When a mux stalls",
                ),
            ],
        }],
        summary: vec!["keep_text"],
    }
}

fn container_form() -> StepForm {
    StepForm {
        kind: StepKind::Container.id(),
        label: StepKind::Container.label(),
        most: Some(1),
        makes: None,
        runs: Runs::Tdarr,
        moves: Vec::new(),
        start: json!({"kind": "container"}),
        groups: vec![Group {
            at: "",
            label: None,
            columns: false,
            fields: vec![Field {
                unset: Some("Matroska"),
                help: Some("Matroska is written with a 1 ms timestamp scale"),
                ..pick(
                    "format",
                    "Format",
                    vec![choice(Format::Mkv, "Matroska"), choice(Format::Mp4, "MP4")],
                )
            }],
        }],
        summary: vec!["format"],
    }
}

fn verify_form() -> StepForm {
    StepForm {
        kind: StepKind::Verify.id(),
        label: StepKind::Verify.label(),
        most: Some(1),
        makes: None,
        // Its health check decodes on Tdarr; its other checks are Singularr's at the hand-back.
        runs: Runs::Singularr,
        moves: vec![set_but(vec!["health"], Vec::new(), Runs::Tdarr)],
        start: json!({"kind": "verify", "health": "quick"}),
        groups: vec![Group {
            at: "",
            label: None,
            columns: false,
            fields: vec![
                pick(
                    "health",
                    "Health check",
                    vec![
                        choice(Health::Quick, "Quick"),
                        choice(Health::Thorough, "Thorough"),
                    ],
                ),
                Field {
                    forms: vec![
                        Form {
                            id: "seconds",
                            label: "Seconds",
                            value: None,
                            bare: true,
                            fields: vec![required(Field {
                                unit: Some("s"),
                                ..number("seconds", "Seconds", 0.0, Some(3600.0), 0.1)
                            })],
                        },
                        Form {
                            id: "share",
                            label: "Share",
                            value: None,
                            bare: false,
                            fields: vec![required(Field {
                                unit: Some("of the longest track"),
                                ..share("share", "Share", 1.0)
                            })],
                        },
                    ],
                    help: Some("How far audio and video may differ in length"),
                    ..field("tracks_agree", "Track tolerance", "one_of")
                },
                Field {
                    unit: Some("of source"),
                    help: Some("Share of the source's running time"),
                    ..share("video_coverage", "Video coverage", 1.0)
                },
                Field {
                    fields: vec![
                        share("min_share", "At least", 10.0),
                        share("max_share", "At most", 10.0),
                    ],
                    help: Some("The output's size against the source's"),
                    ..field("size", "Size", "parts")
                },
            ],
        }],
        summary: vec!["health"],
    }
}

/// The columns a setting differs by: each height, each kind, and each kind at each height. A
/// file takes the settings of every column that holds it, in this order: the height's, the
/// kind's, the kind's at its height.
fn columns() -> Vec<Column> {
    let mut out: Vec<Column> = Height::ALL
        .into_iter()
        .map(|h| Column {
            id: h.label().to_string(),
            label: h.label().to_string(),
            height: Some(h.label()),
            kind: None,
            path: vec!["by_height", h.label()],
            always: true,
        })
        .collect();
    for k in Kind::ALL {
        out.push(Column {
            id: k.label().to_string(),
            label: capital(k.label()),
            height: None,
            kind: Some(k.label()),
            path: vec!["by_kind", k.label()],
            always: true,
        });
    }
    for k in Kind::ALL {
        for h in Height::ALL {
            out.push(Column {
                id: format!("{} {}", k.label(), h.label()),
                label: format!("{} {}", capital(k.label()), h.label()),
                height: Some(h.label()),
                kind: Some(k.label()),
                path: vec!["by_kind", k.label(), "by_height", h.label()],
                always: false,
            });
        }
    }
    out
}

fn capital(word: &str) -> String {
    let mut c = word.chars();
    match c.next() {
        Some(first) => first.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

fn template(key: &'static str, label: &'static str) -> Field {
    Field {
        max: Some(120.0),
        ..field(key, label, "template")
    }
}

fn output() -> Vec<Field> {
    let manager = || With {
        key: "to",
        values: vec![value(To::Manager)],
    };
    vec![
        Field {
            forms: vec![
                Form {
                    id: "one",
                    label: "One name",
                    value: None,
                    bare: true,
                    fields: vec![required(template("name", "Name"))],
                },
                Form {
                    id: "by_kind",
                    label: "By kind",
                    value: None,
                    bare: false,
                    fields: vec![template("movie", "Movies"), template("episode", "Episodes")],
                },
            ],
            unset: Some("The source's name"),
            ..field("name", "Name", "one_of")
        },
        Field {
            help: Some("The first the manager scores as high as the source"),
            ..field("group", "Release group", "groups")
        },
        required(pick(
            "to",
            "Destination",
            vec![
                choice(To::Manager, "Manager"),
                choice(To::InPlace, "In place"),
                choice(To::Folder, "Folder"),
                choice(To::CheckOnly, "Check only (stock Tdarr)"),
            ],
        )),
        Field {
            max: Some(400.0),
            pattern: Some("^/"),
            required: true,
            with: Some(With {
                key: "to",
                values: vec![value(To::Folder)],
            }),
            ..field("folder", "Folder", "text")
        },
        Field {
            with: Some(With {
                key: "to",
                values: vec![value(To::Folder)],
            }),
            ..yes_no("remove_source", "Remove source")
        },
        Field {
            with: Some(manager()),
            unset: Some("Move"),
            ..pick(
                "import_mode",
                "Import mode",
                vec![
                    choice(ImportMode::Move, "Move"),
                    choice(ImportMode::Copy, "Copy"),
                ],
            )
        },
        Field {
            fields: vec![required(Field {
                max: Some(120.0),
                ..field("profile", "Quality profile", "text")
            })],
            with: Some(manager()),
            help: Some("The movie's quality profile and its folder, once imported"),
            ..field("after", "After import", "list")
        },
    ]
}

fn video_codec_label(c: VideoCodec) -> &'static str {
    match c {
        VideoCodec::H264 => "H.264",
        VideoCodec::H265 => "HEVC",
        VideoCodec::Av1 => "AV1",
        VideoCodec::Vc1 => "VC-1",
        VideoCodec::Mpeg2 => "MPEG-2",
        VideoCodec::Xvid => "XviD",
        VideoCodec::Vp9 => "VP9",
    }
}

fn source_label(s: Source) -> &'static str {
    match s {
        Source::Workprint => "Workprint",
        Source::Cam => "CAM",
        Source::Telesync => "Telesync",
        Source::Telecine => "Telecine",
        Source::Screener => "Screener",
        Source::Dvd => "DVD",
        Source::Tv => "TV",
        Source::WebRip => "WEBRip",
        Source::WebDl => "WEB-DL",
        Source::BluRay => "Blu-ray",
        Source::Remux => "Remux",
        Source::Disc => "Disc",
    }
}

fn hdr_label(h: HdrFormat) -> &'static str {
    match h {
        HdrFormat::DolbyVision => "DV",
        HdrFormat::Hdr10 => "HDR10",
        HdrFormat::Hdr10Plus => "HDR10+",
        HdrFormat::Hlg => "HLG",
        HdrFormat::Pq => "PQ",
        HdrFormat::Hdr => "HDR",
    }
}

fn audio_label(a: release::AudioCodec) -> &'static str {
    use release::AudioCodec as A;
    match a {
        A::TrueHd => "TrueHD",
        A::DtsX => "DTS:X",
        A::DtsHdMa => "DTS-HD MA",
        A::DtsHdHra => "DTS-HD HRA",
        A::Dts => "DTS",
        A::Flac => "FLAC",
        A::Pcm => "PCM",
        A::Eac3 => "EAC3",
        A::Ac3 => "AC3",
        A::Aac => "AAC",
        A::Opus => "Opus",
        A::Mp3 => "MP3",
    }
}

fn kind_label(k: MediaKind) -> &'static str {
    match k {
        MediaKind::Movie => "Movie",
        MediaKind::Episode => "Episode",
        MediaKind::SeasonPack => "Season pack",
        MediaKind::Unknown => "Unknown",
    }
}

/// A condition's field that a list of values of the policy answers, "is" or "is not".
fn either(key: &'static str, label: &'static str, choices: Vec<Choice>) -> Field {
    Field {
        choices,
        negate: true,
        ..field(key, label, "choices")
    }
}

fn either_words(key: &'static str, label: &'static str) -> Field {
    Field {
        negate: true,
        ..words(key, label)
    }
}

fn flag(key: &'static str, label: &'static str, yes: &str, no: &str) -> Field {
    Field {
        choices: vec![choice(true, yes), choice(false, no)],
        ..field(key, label, "flag")
    }
}

fn range(key: &'static str, label: &'static str, unit: &'static str) -> Field {
    Field {
        min: Some(0.0),
        max: Some(f64::from(u32::MAX)),
        step: Some(1.0),
        unit: Some(unit),
        ..field(key, label, "range")
    }
}

/// The fields of a condition: the policy's, under `file`, then the facts a probe or the catalog
/// gives.
fn condition() -> Vec<Field> {
    vec![
        either(
            "file.video_codec",
            "Video codec",
            [
                VideoCodec::H264,
                VideoCodec::H265,
                VideoCodec::Av1,
                VideoCodec::Vc1,
                VideoCodec::Mpeg2,
                VideoCodec::Xvid,
                VideoCodec::Vp9,
            ]
            .into_iter()
            .map(|c| choice(c, video_codec_label(c)))
            .collect(),
        ),
        either(
            "file.resolution",
            "Resolution",
            [
                Resolution::R480,
                Resolution::R576,
                Resolution::R720,
                Resolution::R1080,
                Resolution::R1440,
                Resolution::R2160,
            ]
            .into_iter()
            .map(|r| choice(r, r.label()))
            .collect(),
        ),
        range("height", "Height", "px"),
        either(
            "file.source",
            "Source",
            [
                Source::Remux,
                Source::BluRay,
                Source::WebDl,
                Source::WebRip,
                Source::Tv,
                Source::Dvd,
                Source::Disc,
                Source::Screener,
                Source::Telecine,
                Source::Telesync,
                Source::Cam,
                Source::Workprint,
            ]
            .into_iter()
            .map(|s| choice(s, source_label(s)))
            .collect(),
        ),
        either(
            "file.hdr",
            "Dynamic range",
            [
                HdrFormat::DolbyVision,
                HdrFormat::Hdr10Plus,
                HdrFormat::Hdr10,
                HdrFormat::Hlg,
                HdrFormat::Pq,
                HdrFormat::Hdr,
            ]
            .into_iter()
            .map(|h| choice(h, hdr_label(h)))
            .collect(),
        ),
        flag("file.sdr", "SDR", "SDR", "Not SDR"),
        Field {
            choices: [4u8, 5, 7, 8, 9, 10]
                .into_iter()
                .map(|p| choice(p, p.to_string()))
                .collect(),
            ..field("dolby_vision_profile", "Dolby Vision profile", "choices")
        },
        range("video_kbps", "Video bitrate", "kbps"),
        range("bitrate_kbps", "Bitrate", "kbps"),
        either(
            "file.audio_codec",
            "Audio codec",
            [
                release::AudioCodec::TrueHd,
                release::AudioCodec::DtsX,
                release::AudioCodec::DtsHdMa,
                release::AudioCodec::DtsHdHra,
                release::AudioCodec::Dts,
                release::AudioCodec::Flac,
                release::AudioCodec::Pcm,
                release::AudioCodec::Eac3,
                release::AudioCodec::Ac3,
                release::AudioCodec::Aac,
                release::AudioCodec::Opus,
                release::AudioCodec::Mp3,
            ]
            .into_iter()
            .map(|a| choice(a, audio_label(a)))
            .collect(),
        ),
        flag("file.atmos", "Atmos", "Atmos", "Not Atmos"),
        Field {
            choices: layouts(),
            negate: true,
            ..field("file.channels", "Channels", "choices")
        },
        language_list("audio_languages", "Audio language"),
        language_list("default_audio_language", "Default audio language"),
        flag(
            "file.original_language",
            "Original language",
            "In the original language",
            "Not in the original language",
        ),
        either(
            "file.kind",
            "Kind",
            [
                MediaKind::Movie,
                MediaKind::Episode,
                MediaKind::SeasonPack,
                MediaKind::Unknown,
            ]
            .into_iter()
            .map(|k| choice(k, kind_label(k)))
            .collect(),
        ),
        either_words("file.group", "Release group"),
        either_words("file.collective", "Collective"),
        either_words("file.service", "Streaming service"),
        either_words("file.edition", "Edition"),
        either_words("file.language", "Language in the name"),
        either_words("file.title_tag", "Tag"),
        Field {
            max: Some(400.0),
            help: Some("A pattern over the file's name, any case"),
            ..field("file.name", "Name", "text")
        },
        help(words("container", "Container"), "As its extension: mkv"),
        Field {
            unit: Some("GiB"),
            ..number("file.min_size_gb", "Size at least", 0.0, None, 0.001)
        },
        Field {
            unit: Some("GiB"),
            ..number("file.max_size_gb", "Size at most", 0.0, None, 0.001)
        },
        Field {
            unit: Some("fps"),
            ..number(
                "file.min_fps",
                "Frame rate at least",
                0.0,
                Some(f64::from(u16::MAX)),
                1.0,
            )
        },
        flag(
            "file.ai_upscaled",
            "AI upscaled",
            "AI upscaled",
            "Not AI upscaled",
        ),
        flag(
            "file.sign_language",
            "Sign language version",
            "Sign language version",
            "Not a sign language version",
        ),
        flag(
            "file.prerelease",
            "Prerelease",
            "Prerelease",
            "Not prerelease",
        ),
        flag(
            "file.proper_or_repack",
            "Proper or repack",
            "Proper or repack",
            "Not a proper or repack",
        ),
        Field {
            from: Some("libraries"),
            ..words("libraries", "Library")
        },
        Field {
            from: Some("managers"),
            ..words("managers", "Manager")
        },
    ]
}

/// The form of every flow.
pub fn schema() -> Schema {
    Schema {
        templates: &TEMPLATES,
        flow: vec![
            required(Field {
                max: Some(48.0),
                pattern: Some("^[a-z0-9](?:[a-z0-9-]*[a-z0-9])?$"),
                help: Some("Lowercase letters, digits and hyphens"),
                ..field("key", "Key", "text")
            }),
            required(Field {
                max: Some(120.0),
                ..field("name", "Name", "text")
            }),
        ],
        applies: vec![
            Field {
                from: Some("managers"),
                unset: Some("Every manager"),
                help: Some("The managers whose files it takes"),
                ..words("managers", "Managers")
            },
            Field {
                from: Some("roots"),
                unset: Some("Every queue root"),
                ..words("roots", "Queue roots")
            },
        ],
        steps: vec![
            check_form(),
            video_form(),
            probe_form(),
            quality_search_form(),
            audio_form(),
            subtitles_form(),
            container_form(),
            verify_form(),
        ],
        added: vec![
            AddedStep {
                kind: StepKind::Join.id(),
                label: StepKind::Join.label(),
                when: "Video and audio made apart",
                runs: StepKind::Join.runs(),
            },
            AddedStep {
                kind: StepKind::Result.id(),
                label: StepKind::Result.label(),
                when: "Every flow",
                runs: StepKind::Result.runs(),
            },
        ],
        columns: columns(),
        output: output(),
        condition: condition(),
        tokens: NAME_TOKENS.to_vec(),
        languages: LANGUAGES
            .iter()
            .map(|(code, name)| choice(code, *name))
            .collect(),
    }
}
