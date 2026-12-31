//! The native form (`.agent/topics/processing-pipelines.md`, sections 3, 5.1 and 10.1): a flow
//! whose steps Tdarr's own Community flow plugins make with fixed inputs, compiled into one Tdarr
//! flow per **variant**, so a stock Tdarr runs it with no step runner.
//!
//! - **The table.** [`nodes`] says which plugins and which inputs each step becomes; [`cannot`]
//!   says which setting of a step the native form cannot express, which keeps the step on the
//!   step runner ([`super::Step::runs`]). Every plugin a native graph holds is one of
//!   [`PLUGINS`], the fixed list of section 10.1.
//! - **The graph.** Input file, then ffmpeg command Start, each step's nodes in the order of the
//!   flow, Set container (the Container step's, else Matroska), Execute, the health check of a
//!   Verify step, and last Move to original directory: the output goes into the run folder,
//!   beside the queue file, never into a library. Checks are Singularr's, at the plan. Video,
//!   audio and subtitles are made by one ffmpeg command, so a native flow needs no join.
//! - **Variants.** A native graph holds its settings as plugin inputs, so the settings that
//!   differ by file (a video step's `by_height`, `by_kind` and `by_condition`) make one graph per
//!   distinct result: a variant. [`variants`] lists them, at most [`MOST_VARIANTS`]; the plan
//!   names a run's ([`variant_of`]). A flow of one variant keeps the ids it has always had.
//! - **Versions.** Each node's version is the one Tdarr's catalog holds for its plugin
//!   ([`Catalog`]); a plugin the catalog lacks refuses the compile, naming it.

use super::{
    AudioCodec, AudioDefault, BitDepth, Codec, CompatCodec, Container, DolbyVision, Flow,
    FlowError, Format, Health, Height, Scale, Step, Subtitles, TextTracks, Tracks, Video, fnv1a,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Every Community plugin a native graph is compiled from, as Tdarr names them (section 10.1).
/// A test holds every compiled node to the list. Never compiled: Custom JS Function, Run CLI,
/// Custom arguments, Web request, notifications, Replace original file, Delete file, Move or
/// Copy to directory, Go to flow.
pub const PLUGINS: [&str; 11] = [
    INPUT,
    START,
    ENCODER,
    RESOLUTION,
    TEN_BIT,
    REMOVE_STREAM,
    ENSURE_AUDIO,
    SET_CONTAINER,
    EXECUTE,
    HEALTH,
    MOVE,
];
pub const INPUT: &str = "inputFile";
pub const START: &str = "ffmpegCommandStart";
pub const ENCODER: &str = "ffmpegCommandSetVideoEncoder";
/// Tdarr spells this plugin's folder and name without the `i` of Video.
pub const RESOLUTION: &str = "ffmpegCommandSetVdeoResolution";
pub const TEN_BIT: &str = "ffmpegCommand10BitVideo";
pub const REMOVE_STREAM: &str = "ffmpegCommandRemoveStreamByProperty";
pub const ENSURE_AUDIO: &str = "ffmpegCommandEnsureAudioStream";
pub const SET_CONTAINER: &str = "ffmpegCommandSetContainer";
pub const EXECUTE: &str = "ffmpegCommandExecute";
pub const HEALTH: &str = "runHealthCheck";
pub const MOVE: &str = "moveToOriginalDirectory";

/// The extension of a native run's queue file: no container's, so the graph's output, moved
/// beside it as `<stem>.<container>`, never replaces it. Its library's container filter takes it.
pub const INPUT_EXTENSION: &str = "source";

/// The containers Tdarr's Set container gives generated timestamps (`-fflags +genpts`), by the
/// container Tdarr reads from the queue file's name. A source of one of them keeps its own name
/// in the queue (no output container is one of them), so Tdarr reads it; its library's container
/// filter takes them beside [`INPUT_EXTENSION`].
pub const GENPTS_CONTAINERS: [&str; 4] = ["ts", "avi", "mpg", "mpeg"];

/// The most variants a native flow makes (section 5.1).
pub const MOST_VARIANTS: usize = 8;
/// Why a flow with more is refused at save.
pub const TOO_MANY_VARIANTS: &str = "Too many variants: use the step runner";

/// The presets Tdarr's Set video encoder offers (x264's and x265's words), by codec. AV1 takes
/// none: the plugin's list is x264's and x265's.
pub fn presets(codec: Codec) -> &'static [&'static str] {
    const X26X: [&str; 9] = [
        "ultrafast",
        "superfast",
        "veryfast",
        "faster",
        "fast",
        "medium",
        "slow",
        "slower",
        "veryslow",
    ];
    match codec {
        Codec::Hevc | Codec::H264 => &X26X,
        Codec::Av1 | Codec::Copy => &[],
    }
}

/// Image subtitle codecs, as ffprobe names them: what `drop_bitmap` removes.
pub const IMAGE_SUBTITLES: &str = "hdmv_pgs_subtitle,dvd_subtitle,dvb_subtitle,xsub";
/// Text subtitle codecs, as ffprobe names them: what `keep_text = false` removes.
pub const TEXT_SUBTITLES: &str = "subrip,ass,ssa,mov_text,webvtt,text";
/// Lossless audio codecs, as ffprobe names them, and the DTS profile that is lossless: what
/// `lossless = "drop"` removes.
pub const LOSSLESS_AUDIO: &str = "truehd,mlp,flac,alac,pcm_s16le,pcm_s24le,pcm_s32le,pcm_bluray";
pub const LOSSLESS_DTS: &str = "DTS-HD MA";

/// Ensure audio stream's channel counts, by the layout a flow writes.
fn channels(layout: &str) -> Option<u32> {
    match layout {
        "1.0" => Some(1),
        "2.0" => Some(2),
        "5.1" => Some(6),
        "7.1" => Some(8),
        _ => None,
    }
}

/// The video setting, resolved for a file, that the native form cannot express: a cap, a
/// constant quantizer or a bitrate, Dolby Vision copied or dropped to its base layer, a preset
/// Tdarr's plugin does not offer for the codec, or 10 bit with H.264 (Tdarr's 10 bit plugin sets
/// the profile `main10`, which x264 does not take). `None`: Set video encoder makes it.
pub fn video_cannot(v: &Video) -> Option<&'static str> {
    if v.cap.is_some_and(|c| !c.is_empty()) {
        return Some("cap");
    }
    if v.quality
        .is_some_and(|q| q.qp.is_some() || q.vbr_kbps.is_some() || q.peak_kbps.is_some())
    {
        return Some("quality");
    }
    if matches!(
        v.dolby_vision,
        Some(DolbyVision::Copy | DolbyVision::DropRpu)
    ) {
        return Some("dolby_vision");
    }
    if let (Some(codec), Some(p)) = (v.codec, v.preset.as_deref())
        && !presets(codec).contains(&p)
    {
        return Some("preset");
    }
    if v.codec == Some(Codec::H264) && v.bit_depth == Some(BitDepth::Ten) {
        return Some("bit_depth");
    }
    None
}

/// The video setting, resolved for a height class, that the native form cannot express there:
/// [`video_cannot`], and a scale for any class but 2160p. Tdarr's Set video resolution scales
/// whenever the file's resolution label is not the target, up as well as down, while `scale`
/// only scales a larger picture down: a 2160p file is always larger than 1080p, a file of the
/// 1080p class or of no known height may be smaller.
pub fn video_cannot_at(height: Option<Height>, v: &Video) -> Option<&'static str> {
    video_cannot(v)
        .or_else(|| (v.scale.is_some() && height != Some(Height::P2160)).then_some("scale"))
}

/// The setting of a step, as written, that the native form cannot express; `None` when Tdarr's
/// plugins make the step with fixed inputs. A step that is Singularr's (a check, the checks of
/// the output) is never the reason. Video is held to every way its settings resolve.
pub fn cannot(step: &Step) -> Option<&'static str> {
    match step {
        Step::Check(_) | Step::Container(_) | Step::Verify(_) => None,
        Step::ChooseByProbe(_) => Some("probe"),
        Step::QualitySearch(_) => Some("quality_search"),
        Step::Video(v) => v
            .resolutions_by_height()
            .iter()
            .find_map(|(h, r)| video_cannot_at(*h, r)),
        Step::Audio(a) => {
            if a.codec == Some(AudioCodec::Opus) {
                Some("codec")
            } else if a.default == Some(AudioDefault::Original) {
                Some("default")
            } else if a.languages.is_some() {
                Some("languages")
            } else if a.commentary == Some(Tracks::Drop) {
                Some("commentary")
            } else if a.dubs == Some(Tracks::Drop) {
                Some("dubs")
            } else if a.asr == Some(true) {
                Some("asr")
            } else if a.never_above_source == Some(true) {
                Some("never_above_source")
            } else if !a.bitrates.is_empty() {
                Some("bitrates")
            } else if a
                .compat
                .as_ref()
                .is_some_and(|c| channels(&c.channels).is_none())
            {
                Some("compat")
            } else {
                None
            }
        }
        Step::Subtitles(s) => {
            if matches!(s.keep_text, Some(TextTracks::Languages(_))) {
                Some("keep_text")
            } else if s.flag_forced == Some(true) {
                Some("flag_forced")
            } else if s.retry_without == Some(true) {
                Some("retry_without")
            } else {
                None
            }
        }
    }
}

/// One node of a native graph: its plugin and its fixed inputs. Every input is a string, as
/// Tdarr's flow editor writes them.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Node {
    pub plugin: &'static str,
    pub inputs: Value,
}

fn node(plugin: &'static str, inputs: Value) -> Node {
    Node { plugin, inputs }
}

fn yes(b: bool) -> &'static str {
    if b { "true" } else { "false" }
}

/// Remove stream by property: the streams of the kind (`audio`, `subtitle`) whose property holds
/// one of the values go. Its `codecType` limits it to that kind, so a video stream whose property
/// held a value too is never removed.
fn remove(kind: &str, property: &str, values: &str) -> Node {
    node(
        REMOVE_STREAM,
        json!({"codecType": kind, "propertyToCheck": property, "valuesToRemove": values,
               "condition": "includes"}),
    )
}

/// The nodes of one step, its settings resolved for the variant (no override left): the table
/// of section 5.1, between ffmpeg command Start and Execute. A step that is Singularr's, or a
/// container (written once, before Execute), has none; so has video that is copied and audio
/// that is copied with no added track, which Start copies.
pub fn nodes(step: &Step) -> Vec<Node> {
    match step {
        Step::Check(_) | Step::Container(_) | Step::Verify(_) => Vec::new(),
        Step::ChooseByProbe(_) | Step::QualitySearch(_) => Vec::new(),
        Step::Video(v) => video_nodes(v),
        Step::Audio(a) => {
            let mut out = Vec::new();
            if a.lossless == Some(Tracks::Drop) {
                out.push(remove("audio", "codec_name", LOSSLESS_AUDIO));
                out.push(remove("audio", "profile", LOSSLESS_DTS));
            }
            if let Some(c) = &a.compat
                && let Some(n) = channels(&c.channels)
            {
                let encoder = match c.codec {
                    CompatCodec::Eac3 => "eac3",
                    CompatCodec::Ac3 => "ac3",
                    CompatCodec::Aac => "aac",
                };
                out.push(node(
                    ENSURE_AUDIO,
                    json!({"audioEncoder": encoder, "language": "en", "channels": n.to_string(),
                           "enableBitrate": "true", "bitrate": format!("{}k", c.kbps),
                           "enableSamplerate": "false", "samplerate": "48k"}),
                ));
            }
            out
        }
        Step::Subtitles(Subtitles {
            keep_text,
            drop_bitmap,
            ..
        }) => {
            let mut out = Vec::new();
            if *drop_bitmap == Some(true) {
                out.push(remove("subtitle", "codec_name", IMAGE_SUBTITLES));
            }
            if *keep_text == Some(TextTracks::None) {
                out.push(remove("subtitle", "codec_name", TEXT_SUBTITLES));
            }
            out
        }
    }
}

fn video_nodes(v: &Video) -> Vec<Node> {
    let Some(codec) = v.codec.filter(|c| *c != Codec::Copy) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if v.scale == Some(Scale::P1080) {
        out.push(node(RESOLUTION, json!({"targetResolution": "1080p"})));
    }
    let preset = v.preset.as_deref();
    let quality = v.quality.and_then(|q| q.cq);
    // On the node's CPU: with hardware encoding on, Tdarr's encoder writes the quality as a
    // constant quantizer (`-qp`) on a GPU node where the flow's is a constant rate factor, and
    // maps the preset to the GPU encoder's words or leaves it out.
    out.push(node(
        ENCODER,
        json!({"outputCodec": codec.id(),
               "ffmpegPresetEnabled": yes(preset.is_some()),
               "ffmpegPreset": preset.unwrap_or("fast"),
               "ffmpegQualityEnabled": yes(quality.is_some()),
               "ffmpegQuality": quality.unwrap_or(25).to_string(),
               "hardwareEncoding": "false", "hardwareType": "auto",
               "hardwareDecoding": "false", "forceEncoding": "true"}),
    ));
    if v.bit_depth == Some(BitDepth::Ten) {
        out.push(node(TEN_BIT, json!({})));
    }
    out
}

/// Set container: the Container step's format, else Matroska.
pub fn container_node(c: Option<&Container>) -> Node {
    let format = c.and_then(|c| c.format).unwrap_or(Format::Mkv);
    node(
        SET_CONTAINER,
        json!({"container": format.id(), "forceConform": "false"}),
    )
}

/// The health check of a Verify step: of the output, on the node's CPU.
pub fn health_node(h: Health) -> Node {
    node(HEALTH, json!({"type": h.id(), "gpuAcceleration": "none"}))
}

/// The input node: no access check that could pause the node.
pub fn input_node() -> Node {
    node(
        INPUT,
        json!({"fileAccessChecks": "false", "pauseNodeIfAccessChecksFail": "false"}),
    )
}

/// The nodes of one variant's graph, in order, for the flow's steps with the variant's video
/// settings: the whole table. `Err` for a flow the native form cannot make.
pub fn graph(flow: &Flow, video: Option<&Video>) -> Result<Vec<Node>, FlowError> {
    if let Some((i, field)) = flow
        .steps
        .iter()
        .enumerate()
        .find_map(|(i, s)| cannot(s).map(|f| (i, f)))
    {
        return Err(FlowError::At(
            super::Spot::in_step(i + 1, "", field),
            format!(
                "Step {}: `{field}` needs the step runner; Tdarr's own plugins cannot make it.",
                i + 1
            ),
        ));
    }
    let mut middle = Vec::new();
    for step in &flow.steps {
        let resolved = match (step, video) {
            (Step::Video(_), Some(v)) => Step::Video(v.clone()),
            (other, _) => other.clone(),
        };
        middle.extend(nodes(&resolved));
    }
    let container = flow.steps.iter().find_map(|s| match s {
        Step::Container(c) => Some(c),
        _ => None,
    });
    let changes = !middle.is_empty() || container.is_some();
    if !changes {
        return Err(FlowError::At(
            super::Spot::field("steps"),
            "A flow that changes nothing in the file checks it with the Check only destination."
                .to_string(),
        ));
    }
    let mut out = vec![input_node(), node(START, json!({}))];
    out.extend(middle);
    out.push(container_node(container));
    out.push(node(EXECUTE, json!({})));
    if let Some(h) = flow.verify().and_then(|v| v.health) {
        out.push(health_node(h));
    }
    out.push(node(MOVE, json!({})));
    Ok(out)
}

/// Tdarr's catalog of Community flow plugins, as the adapter reads it: Tdarr's version and each
/// plugin's version, by its name, with the inputs the plugin declares at that version.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Catalog {
    pub tdarr: String,
    pub plugins: BTreeMap<String, String>,
    /// Each plugin's inputs at its version, as Tdarr's catalog answers them:
    /// `[{name, type, inputUI: {options}}]`.
    #[serde(default)]
    pub inputs: BTreeMap<String, Value>,
}

/// What Apply answers for a plugin the catalog lacks.
pub fn needs_plugin(plugin: &str) -> String {
    format!("Needs the Tdarr plugin {plugin}")
}

impl Catalog {
    /// The version of a plugin, or why the compile is refused: "Needs the Tdarr plugin <id>".
    pub fn version(&self, plugin: &str) -> Result<&str, FlowError> {
        self.plugins
            .get(plugin)
            .map(String::as_str)
            .ok_or_else(|| FlowError::Invalid(needs_plugin(plugin)))
    }

    /// Hold a node's inputs to what its plugin declares at the version written, as the stock
    /// health form's check does: each input a name the plugin takes, of its type (a boolean
    /// `true` or `false`, a number that reads as one), and one of its options where it lists
    /// them. A plugin whose inputs the catalog does not hold is refused too: a Tdarr update that
    /// renames an input is never written with inputs it does not read.
    pub fn check_inputs(&self, n: &Node) -> Result<(), FlowError> {
        let version = self.version(n.plugin)?;
        let refused = |why: String| {
            FlowError::Invalid(format!(
                "Tdarr's plugin {} {version} {why}. Apply waits for a Singularr that writes this version.",
                n.plugin
            ))
        };
        let Some(declared) = self.inputs.get(n.plugin).and_then(Value::as_array) else {
            return Err(refused("declares no inputs in Tdarr's catalog".to_string()));
        };
        let Some(given) = n.inputs.as_object() else {
            return Ok(());
        };
        for (name, value) in given {
            let value = value.as_str().unwrap_or_default();
            let Some(input) = declared.iter().find(|i| i["name"] == name.as_str()) else {
                return Err(refused(format!("takes no input `{name}`")));
            };
            let typed = match input["type"].as_str() {
                Some("boolean") => matches!(value, "true" | "false"),
                Some("number") => value.parse::<f64>().is_ok(),
                Some("string") => true,
                _ => false,
            };
            let offered = input["inputUI"]["options"]
                .as_array()
                .filter(|o| !o.is_empty())
                .is_none_or(|options| {
                    options.iter().any(|o| match o {
                        Value::String(s) => s == value,
                        Value::Number(x) => value.parse::<f64>().ok() == x.as_f64(),
                        _ => false,
                    })
                });
            if !typed || !offered {
                return Err(refused(format!(
                    "does not take `{value}` for its input `{name}`"
                )));
            }
        }
        Ok(())
    }
}

/// A graph's nodes as a list of each plugin and its inputs, in order, versions left out: what
/// the native form writes for a variant, the same for the table's [`Node`]s and for a written
/// Tdarr flow ([`written_nodes`]).
pub fn graph_nodes(nodes: &[Node]) -> Vec<(String, Value)> {
    nodes
        .iter()
        .map(|n| (n.plugin.to_string(), n.inputs.clone()))
        .collect()
}

/// A written Tdarr flow's nodes as [`graph_nodes`] lists them.
pub fn written_nodes(flow: &Value) -> Vec<(String, Value)> {
    flow["flowPlugins"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|n| {
            (
                n["pluginName"].as_str().unwrap_or_default().to_string(),
                n["inputsDB"].clone(),
            )
        })
        .collect()
}

/// Every way a flow's video settings resolve for a file, once each, in a fixed order: for no
/// height and no kind, then each height and kind, each alone and with each override of
/// `by_condition` laid over it. `None` for a flow without a video step: one variant.
pub fn variants(flow: &Flow) -> Vec<Option<Video>> {
    let Some(v) = flow.steps.iter().find_map(|s| match s {
        Step::Video(v) => Some(v),
        _ => None,
    }) else {
        return vec![None];
    };
    let mut out: Vec<Option<Video>> = Vec::new();
    for r in v.resolutions() {
        let r = Some(r);
        if !out.contains(&r) {
            out.push(r);
        }
    }
    out
}

/// A variant's name in Tdarr's ids: `v` and eight hex digits of its settings (FNV-1a, a name and
/// not a seal), so a variant whose settings stay keeps its documents across saves.
pub fn variant_id(video: &Video) -> String {
    let text = serde_json::to_string(video).unwrap_or_default();
    format!("v{:08x}", fnv1a(text.as_bytes()))
}

/// A variant's name, exactly: `v` and eight lowercase hex digits ([`variant_id`]).
pub fn is_variant(name: &str) -> bool {
    name.len() == 9
        && name.starts_with('v')
        && name[1..]
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

/// A key's last part that reads as a variant's name: `-v` and eight hex digits. No key ends so,
/// so no flow's id is another flow's variant.
pub fn ends_like_a_variant(key: &str) -> bool {
    key.rsplit_once('-')
        .is_some_and(|(_, last)| is_variant(last))
}

/// The variants' names, in the order of [`variants`]: `[None]` for a flow of one, so its ids
/// stay the flow's own.
pub fn variant_names(all: &[Option<Video>]) -> Vec<Option<String>> {
    if all.len() < 2 {
        vec![None]
    } else {
        all.iter().map(|v| v.as_ref().map(variant_id)).collect()
    }
}

/// The variant a run's plan names: its video step's resolved settings, by [`variant_id`], when
/// the flow is native and has more than one. `None` for a flow of one variant, a flow the
/// native form cannot make, or a plan without video.
pub fn variant_of(flow: &Flow, video: Option<&Video>) -> Option<String> {
    if !flow.native() {
        return None;
    }
    let all = variants(flow);
    if all.len() < 2 {
        return None;
    }
    video.map(variant_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_never_reads_as_a_variant() {
        assert!(ends_like_a_variant("convert-v0123abcd"));
        for fine in [
            "convert",
            "convert-v1",
            "v0123abcd",
            "convert-v0123ABCD",
            "a-x0123abcd",
        ] {
            assert!(!ends_like_a_variant(fine), "{fine}");
        }
    }

    /// A variant's name is all of the remainder: a flow `a-b`'s variant is never one of `a`'s.
    #[test]
    fn a_variant_name_is_exactly_v_and_eight_hex_digits() {
        assert!(is_variant("v0123abcd"));
        for not in [
            "b-v0123abcd",
            "v0123abc",
            "v0123ABCD",
            "x0123abcd",
            "v0123abcde",
        ] {
            assert!(!is_variant(not), "{not}");
        }
    }

    #[test]
    fn a_missing_plugin_is_named() {
        let c = Catalog::default();
        assert_eq!(
            c.version(ENCODER).unwrap_err().to_string(),
            "Needs the Tdarr plugin ffmpegCommandSetVideoEncoder"
        );
    }
}
