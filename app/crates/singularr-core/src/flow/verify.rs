//! Verify at the hand-back (`.agent/topics/processing-pipelines.md`, section 5, rule 3): the
//! checks of a flow's Verify step other than its health check, which Singularr makes on its own
//! probe of the output against the plan's probe of the source. The node only decodes (the health
//! check). Each check gives its value, its bound and its verdict. A value that cannot be measured
//! fails its check, and so does a stored bound outside the range a save takes: a check never
//! passes for lack of a value. Pure functions: the probes are given, nothing is read here.
//!
//! - **Tracks agree** ([`tracks_agree`]): per kind (video, audio), the output holds the tracks
//!   the plan expects of the source's, and every video and audio track of the output ends within
//!   the step's tolerance of the output's longest one. A kind no step of the plan makes is copied:
//!   the output has as many tracks of it as the source. A kind a step makes may change in number,
//!   but the output keeps at least one when the source had one and adds none the source lacked.
//!   An audio language the source does not carry is refused, unless the source has an audio track
//!   with no language (a step may name it); the two forms of an ISO 639-2 code (`fre`, `fra`) and
//!   the two-letter form (`fr`) are one language. A track shorter past the tolerance passes when the
//!   source's own track of its kind was as short (the toolkit's rule, kept). The value is the
//!   largest shortfall of a track against the longest, in seconds or as a share of the longest,
//!   as the tolerance is written; the bound is the tolerance.
//! - **Planned audio languages** ([`checks_for_plan`]) must be present in the output
//!   when the source has a tagged track in the selected language. Older records may have
//!   declared lengths. New audio and primary video measurements count packet intervals.
//! - **Video coverage** ([`video_coverage`]): the output's video running time as a share of the
//!   source's, both read from the packet timeline of the main video track. The bound is the
//!   least share.
//! - **Size share** ([`size_share`]): the output's size as a share of the source's. The bound is
//!   the step's least and most shares.

use super::{Languages, SizeShare, StepKind, Tolerance, Tracks, Verify, languages, run, share};
use serde::{Deserialize, Serialize};

/// The most seconds a tolerance takes.
pub const MOST_TOLERANCE_SECONDS: f64 = 3600.0;
/// The largest size share a bound takes: ten times the source's size.
pub const MOST_SIZE_SHARE: f64 = 10.0;
/// A track short past the tolerance passes when it covers this share of the source's longest
/// track of its kind...
pub const INHERITED_COVER: f64 = 0.98;
/// ...and that source track covers this share of the source's longest track of any kind.
pub const INHERITED_FLOOR: f64 = 0.90;

/// The settings of a Verify step that Singularr checks at the hand-back. The node is given the
/// rest: the health check.
pub const AT_HANDBACK: [&str; 3] = ["tracks_agree", "video_coverage", "size"];

/// A tolerance a save takes: 0 to 3600 seconds, or a share above 0 and at most 1.
pub fn tolerance_holds(t: Tolerance) -> bool {
    match t {
        Tolerance::Seconds(s) => s.is_finite() && (0.0..=MOST_TOLERANCE_SECONDS).contains(&s),
        Tolerance::Share(s) => share(s),
    }
}

/// Size bounds a save takes: a least share, a most share or both, each above 0 and at most 10,
/// the least not above the most.
pub fn size_holds(s: SizeShare) -> bool {
    let ok = |v: Option<f64>| v.is_none_or(|v| v.is_finite() && v > 0.0 && v <= MOST_SIZE_SHARE);
    let ordered = match (s.min_share, s.max_share) {
        (Some(min), Some(max)) => min <= max,
        (None, None) => false,
        _ => true,
    };
    ok(s.min_share) && ok(s.max_share) && ordered
}

/// The kinds of track the checks compare.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackKind {
    Video,
    Audio,
}

impl TrackKind {
    pub const ALL: [TrackKind; 2] = [TrackKind::Video, TrackKind::Audio];

    pub fn word(self) -> &'static str {
        match self {
            TrackKind::Video => "video",
            TrackKind::Audio => "audio",
        }
    }

    /// One track of the kind, as a sentence starts with it.
    fn one(self) -> &'static str {
        match self {
            TrackKind::Video => "A video track",
            TrackKind::Audio => "An audio track",
        }
    }

    /// `n` tracks of the kind: `1 audio track`, `2 audio tracks`.
    fn count(self, n: usize) -> String {
        format!("{n} {} track{}", self.word(), if n == 1 { "" } else { "s" })
    }
}

/// A video or audio track as a probe reads it. A cover picture is no track.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Track {
    pub kind: TrackKind,
    /// Its language as tagged: an ISO 639-2 code in either form, or a two-letter one. `None`:
    /// untagged, or `und`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// The covered seconds, or the declared duration for older records and secondary video.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds: Option<f64>,
}

impl Track {
    fn length(&self) -> Option<f64> {
        self.seconds.filter(|s| s.is_finite() && *s > 0.0)
    }

    /// Its language: the tag as written, in lowercase, and the one language it names
    /// ([`one_language`]). `None`: untagged, or `und`.
    fn language(&self) -> Option<(String, String)> {
        let tag = self.language.as_deref()?.trim().to_ascii_lowercase();
        let one = one_language(&tag);
        (!one.is_empty() && one != "und").then_some((tag, one))
    }
}

/// One language however a tag writes it, compared without case: the bibliographic (`fre`) and
/// the terminology (`fra`) form of an ISO 639-2 code, which [`languages::LANGUAGES`] names alike,
/// and a two-letter tag (`fr`, `fr-CA`) from the ISO 639-1 table. The
/// language is the first code of the table with its name; a tag the table does not know is its
/// primary subtag.
fn one_language(tag: &str) -> String {
    let tag = tag.trim().to_ascii_lowercase();
    let primary = tag.split(['-', '_']).next().unwrap_or_default();
    let code = if primary.len() == 2 {
        languages::terminology(primary).unwrap_or(primary)
    } else {
        primary
    };
    let table = &languages::LANGUAGES;
    let Ok(at) = table.binary_search_by(|(c, _)| (*c).cmp(code)) else {
        return code.to_string();
    };
    let name = table[at].1;
    table
        .iter()
        .find(|(_, n)| *n == name)
        .map_or(code, |(c, _)| *c)
        .to_string()
}

/// Which kinds of track the plan makes: a step that makes video (video, choose by probe, quality
/// search) or audio. A kind no step makes is copied from the source.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Makes {
    pub video: bool,
    pub audio: bool,
}

impl Makes {
    pub fn of(kinds: impl IntoIterator<Item = StepKind>) -> Makes {
        let mut m = Makes::default();
        for k in kinds {
            match k {
                StepKind::Video | StepKind::ChooseByProbe | StepKind::QualitySearch => {
                    m.video = true
                }
                StepKind::Audio => m.audio = true,
                _ => {}
            }
        }
        m
    }

    fn makes(self, kind: TrackKind) -> bool {
        match kind {
            TrackKind::Video => self.video,
            TrackKind::Audio => self.audio,
        }
    }
}

/// A file as the checks read it. `None` for anything the probe could not give.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Probed {
    /// Its video and audio tracks.
    pub tracks: Option<Vec<Track>>,
    /// The main video track's running time, from its packet timeline.
    pub video_seconds: Option<f64>,
    /// Its size in bytes.
    pub bytes: Option<u64>,
}

/// The checks Singularr makes at the hand-back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Check {
    TracksAgree,
    VideoCoverage,
    Size,
}

impl Check {
    /// The setting it reads, as the flow writes it.
    pub fn id(self) -> &'static str {
        match self {
            Check::TracksAgree => "tracks_agree",
            Check::VideoCoverage => "video_coverage",
            Check::Size => "size",
        }
    }

    /// Why a run fails at the check when its value is past its bound, as the run's detail says
    /// it. A check with no value says why in its own detail.
    pub fn failed(self) -> &'static str {
        match self {
            Check::TracksAgree => "Output tracks differ from the plan",
            Check::VideoCoverage => "Output video covers less of the source than the flow allows",
            Check::Size => "Output size is outside the flow's bounds",
        }
    }
}

/// What a value and its bound count in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unit {
    Seconds,
    /// A share: 1 is the whole.
    Share,
}

/// The range a value passes in: at least, at most, or both.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Bound {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_least: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_most: Option<f64>,
}

/// One check of an output: its value, its bound and its verdict.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Measure {
    pub check: Check,
    /// What was measured. `None`: nothing could be, and the check fails.
    pub value: Option<f64>,
    pub unit: Unit,
    pub bound: Bound,
    pub ok: bool,
    /// What the verdict rests on, in a few words.
    pub detail: String,
}

impl Measure {
    /// Why a run fails at this check, as the run's detail says it.
    pub fn why(&self) -> &str {
        if self.value.is_some() {
            self.check.failed()
        } else {
            self.detail.as_str()
        }
    }

    fn failed(check: Check, unit: Unit, bound: Bound, value: Option<f64>, detail: &str) -> Measure {
        Measure {
            check,
            value,
            unit,
            bound,
            ok: false,
            detail: detail.to_string(),
        }
    }
}

/// Apply the file's resolved audio choices only where the owner asked for track checks.
/// The source must actually have a tagged track in each language we require. Unknown
/// source tags cannot prove a selection was available.
pub fn checks_for_plan(
    v: &Verify,
    source: &Probed,
    output: &Probed,
    steps: &[run::PlannedStep],
    original: Option<&str>,
) -> Vec<Measure> {
    let makes = Makes::of(steps.iter().map(|s| s.kind));
    let mut measures = checks(v, source, output, makes);
    if let Some(tracks) = measures
        .iter_mut()
        .find(|m| m.check == Check::TracksAgree && m.ok)
        && let Some(reason) = missing_language(
            source.tracks.as_deref().unwrap_or_default(),
            output.tracks.as_deref().unwrap_or_default(),
            steps,
            original,
        )
    {
        tracks.ok = false;
        tracks.detail = reason;
    }
    measures
}

fn missing_language(
    source: &[Track],
    output: &[Track],
    steps: &[run::PlannedStep],
    original: Option<&str>,
) -> Option<String> {
    let mut selected = std::collections::BTreeSet::new();
    for step in steps.iter().filter(|s| s.kind == StepKind::Audio) {
        let drops = step.settings.get("dubs").and_then(|d| d.as_str()) == Some(Tracks::Drop.id());
        if let Some(tag) = original.filter(|_| drops) {
            selected.insert(one_language(tag));
        }
        let Some(setting) = step.settings.get("languages") else {
            continue;
        };
        let Ok(choice) = serde_json::from_value::<Languages>(setting.clone()) else {
            return Some("The audio language selection could not be read".into());
        };
        if let Some(tag) = original {
            selected.insert(one_language(tag));
        }
        if let Languages::OriginalAnd(tags) = choice {
            if tags.is_empty() || super::check_languages(&tags, "original_and").is_err() {
                return Some("The audio language selection could not be read".into());
            }
            selected.extend(tags.iter().map(|tag| one_language(tag)));
        }
    }
    if selected.is_empty() {
        return None;
    }
    let audio = |tracks: &[Track]| {
        tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Audio)
            .filter_map(Track::language)
            .map(|(_, one)| one)
            .collect::<std::collections::BTreeSet<_>>()
    };
    let available = audio(source);
    let kept = audio(output);
    selected
        .intersection(&available)
        .find(|tag| !kept.contains(*tag))
        .map(|tag| format!("The output lacks the selected {tag} audio track"))
}

/// Every check the step sets, in the order the step lists them: tracks agree, video coverage,
/// size share. None for a step with only a health check.
pub fn checks(v: &Verify, source: &Probed, output: &Probed, makes: Makes) -> Vec<Measure> {
    let mut out = Vec::new();
    if let Some(t) = v.tracks_agree {
        out.push(tracks_agree(
            t,
            source.tracks.as_deref(),
            output.tracks.as_deref(),
            makes,
        ));
    }
    if let Some(s) = v.video_coverage {
        out.push(video_coverage(
            s,
            source.video_seconds,
            output.video_seconds,
        ));
    }
    if let Some(s) = v.size {
        out.push(size_share(s, source.bytes, output.bytes));
    }
    out
}

/// Tracks agree: the output's tracks against the source's and the step's tolerance (see the
/// module's notes).
pub fn tracks_agree(
    tolerance: Tolerance,
    source: Option<&[Track]>,
    output: Option<&[Track]>,
    makes: Makes,
) -> Measure {
    let (unit, limit) = match tolerance {
        Tolerance::Seconds(s) => (Unit::Seconds, s),
        Tolerance::Share(s) => (Unit::Share, s),
    };
    let bound = Bound {
        at_least: None,
        at_most: Some(limit).filter(|l| l.is_finite()),
    };
    let fail = |value: Option<f64>, detail: &str| {
        Measure::failed(Check::TracksAgree, unit, bound, value, detail)
    };
    if !tolerance_holds(tolerance) {
        return fail(None, "The flow's track tolerance is out of range");
    }
    let Some(source) = source else {
        return fail(None, "Source tracks not recorded");
    };
    let Some(output) = output else {
        return fail(None, "Output tracks could not be read");
    };
    // A missing time could hide the longest soundtrack and let a shorter one supply
    // the inherited allowance for the entire file.
    if source
        .iter()
        .any(|t| t.kind == TrackKind::Audio && t.length().is_none())
    {
        return fail(None, "Source audio timing could not be measured");
    }
    let mut lengths = Vec::with_capacity(output.len());
    for t in output {
        let Some(s) = t.length() else {
            return fail(
                None,
                &format!("{}'s length could not be read", t.kind.one()),
            );
        };
        lengths.push((t.kind, s));
    }
    let Some(longest) = lengths.iter().map(|(_, s)| *s).reduce(f64::max) else {
        return fail(None, "No video or audio track in the output");
    };
    let allowed = match tolerance {
        Tolerance::Seconds(s) => s,
        Tolerance::Share(s) => s * longest,
    };
    let source_longest = |kind: Option<TrackKind>| {
        source
            .iter()
            .filter(|t| kind.is_none_or(|k| t.kind == k))
            .filter_map(Track::length)
            .reduce(f64::max)
    };
    let all = source_longest(None);
    let inherited = |kind: TrackKind, s: f64| match (source_longest(Some(kind)), all) {
        (Some(r), Some(all)) => s >= r * INHERITED_COVER && r >= all * INHERITED_FLOOR,
        _ => false,
    };
    let mut worst: Option<(TrackKind, f64)> = None;
    for &(kind, s) in &lengths {
        let short = longest - s;
        if short > allowed && inherited(kind, s) {
            continue;
        }
        if worst.is_none_or(|(_, w)| short > w) {
            worst = Some((kind, short));
        }
    }
    let shortfall = worst.map_or(0.0, |(_, w)| w.max(0.0));
    let value = match tolerance {
        Tolerance::Seconds(_) => shortfall,
        Tolerance::Share(_) => shortfall / longest,
    };
    if let Some(why) = differs(source, output, makes) {
        return fail(Some(value), &why);
    }
    if let Some((kind, _)) = worst.filter(|_| shortfall > allowed) {
        return fail(
            Some(value),
            &format!("{} ends {shortfall:.2} s before the longest", kind.one()),
        );
    }
    Measure {
        check: Check::TracksAgree,
        value: Some(value),
        unit,
        bound,
        ok: true,
        detail: format!("{} tracks within {allowed:.2} s", lengths.len()),
    }
}

/// How the output's tracks differ from what the plan expects of the source's, per kind.
fn differs(source: &[Track], output: &[Track], makes: Makes) -> Option<String> {
    for kind in TrackKind::ALL {
        let src: Vec<&Track> = source.iter().filter(|t| t.kind == kind).collect();
        let out: Vec<&Track> = output.iter().filter(|t| t.kind == kind).collect();
        if src.is_empty() && !out.is_empty() {
            return Some(format!("{}; the source has none", kind.count(out.len())));
        }
        if !src.is_empty() && out.is_empty() {
            return Some(format!(
                "No {} track; the source has {}",
                kind.word(),
                src.len()
            ));
        }
        if !makes.makes(kind) && out.len() != src.len() {
            return Some(format!(
                "{}; the plan keeps the source's {}",
                kind.count(out.len()),
                src.len()
            ));
        }
        if kind == TrackKind::Audio && src.iter().all(|t| t.language().is_some()) {
            let known: Vec<String> = src
                .iter()
                .filter_map(|t| t.language())
                .map(|(_, one)| one)
                .collect();
            if let Some((tag, _)) = out
                .iter()
                .filter_map(|t| t.language())
                .find(|(_, one)| !known.contains(one))
            {
                return Some(format!(
                    "An audio track in {tag}; the source has none in it"
                ));
            }
        }
    }
    None
}

/// Video coverage: the output's video running time as a share of the source's, at least `least`.
pub fn video_coverage(least: f64, source: Option<f64>, output: Option<f64>) -> Measure {
    let bound = Bound {
        at_least: Some(least).filter(|l| l.is_finite()),
        at_most: None,
    };
    let fail = |value: Option<f64>, detail: &str| {
        Measure::failed(Check::VideoCoverage, Unit::Share, bound, value, detail)
    };
    if !share(least) {
        return fail(None, "The flow's video coverage is out of range");
    }
    let Some(source) = source.filter(|s| s.is_finite() && *s > 0.0) else {
        return fail(None, "Source running time not recorded");
    };
    let Some(output) = output.filter(|s| s.is_finite() && *s >= 0.0) else {
        return fail(None, "Output video could not be measured");
    };
    let value = output / source;
    Measure {
        check: Check::VideoCoverage,
        value: Some(value),
        unit: Unit::Share,
        bound,
        ok: value >= least,
        detail: format!("{output:.1} s of {source:.1} s"),
    }
}

/// Size share: the output's size as a share of the source's, within the step's bounds.
pub fn size_share(bounds: SizeShare, source: Option<u64>, output: Option<u64>) -> Measure {
    let bound = Bound {
        at_least: bounds.min_share.filter(|v| v.is_finite()),
        at_most: bounds.max_share.filter(|v| v.is_finite()),
    };
    let fail = |value: Option<f64>, detail: &str| {
        Measure::failed(Check::Size, Unit::Share, bound, value, detail)
    };
    if !size_holds(bounds) {
        return fail(None, "The flow's size bounds are out of range");
    }
    let Some(source) = source.filter(|b| *b > 0) else {
        return fail(None, "Source size not recorded");
    };
    let Some(output) = output.filter(|b| *b > 0) else {
        return fail(None, "Output is empty");
    };
    let value = output as f64 / source as f64;
    let ok = bounds.min_share.is_none_or(|min| value >= min)
        && bounds.max_share.is_none_or(|max| value <= max);
    Measure {
        check: Check::Size,
        value: Some(value),
        unit: Unit::Share,
        bound,
        ok,
        detail: format!("{:.1}% of the source's size", value * 100.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(kind: TrackKind, language: Option<&str>, seconds: f64) -> Track {
        Track {
            kind,
            language: language.map(str::to_string),
            seconds: Some(seconds),
        }
    }

    const V: TrackKind = TrackKind::Video;
    const A: TrackKind = TrackKind::Audio;
    const BOTH: Makes = Makes {
        video: true,
        audio: true,
    };

    fn source() -> Vec<Track> {
        vec![t(V, None, 60.0), t(A, Some("eng"), 60.0)]
    }

    fn agree(tolerance: Tolerance, source: &[Track], output: &[Track], makes: Makes) -> Measure {
        tracks_agree(tolerance, Some(source), Some(output), makes)
    }

    #[test]
    fn selected_audio_languages_must_survive_when_present_in_the_source() {
        use serde_json::json;
        let src = [
            t(V, None, 60.0),
            t(A, Some("en-US"), 60.0),
            t(A, Some("fre"), 60.0),
            t(A, None, 60.0),
        ];
        let en = [t(V, None, 60.0), t(A, Some("eng"), 60.0)];
        let fr = [t(V, None, 60.0), t(A, Some("fr-CA"), 60.0)];
        let both = [
            t(V, None, 60.0),
            t(A, Some("eng"), 60.0),
            t(A, Some("fra"), 60.0),
        ];
        let unknown = [t(V, None, 60.0), t(A, Some("und"), 60.0)];
        let verify = Verify {
            tracks_agree: Some(Tolerance::Seconds(0.5)),
            ..Default::default()
        };
        let check = |settings, original: Option<&str>, out: &[Track]| {
            let step = run::PlannedStep {
                index: 1,
                kind: StepKind::Audio,
                settings,
                verdict: None,
                note: None,
            };
            let probe = |tracks: &[Track]| Probed {
                tracks: Some(tracks.to_vec()),
                ..Default::default()
            };
            let c = checks_for_plan(&verify, &probe(&src), &probe(out), &[step], original);
            assert_eq!(c.len(), 1);
            c[0].clone()
        };
        let original = json!({"languages":"original"});
        let dual = json!({"languages":{"original_and":["fra","fre","eng","jpn"]}});
        assert!(check(original.clone(), Some("fra"), &fr).ok);
        assert!(!check(original.clone(), Some("fra"), &en).ok);
        assert!(!check(original.clone(), Some("en"), &unknown).ok);
        assert!(check(original.clone(), None, &en).ok);
        assert!(check(original, Some("ita"), &en).ok);
        assert!(check(dual.clone(), Some("en"), &both).ok);
        assert!(!check(dual.clone(), Some("en"), &fr).ok);
        assert!(!check(dual, None, &en).ok);
        assert!(check(json!({}), Some("fr"), &en).ok);
        assert!(!check(json!({"languages":42}), None, &en).ok);
        assert!(!check(json!({"languages":{"original_and":[]}}), None, &en).ok);
        assert!(!check(json!({"languages":{"original_and":["bogus"]}}), None, &en).ok);
        assert_eq!(missing_language(&src, &en, &[], Some("fr")), None);
        assert_eq!(missing_language(&unknown, &en, &[], None), None);
    }

    #[test]
    fn tracks_that_end_together_agree() {
        let out = vec![t(V, None, 60.0), t(A, Some("eng"), 59.8)];
        let m = agree(Tolerance::Seconds(0.5), &source(), &out, BOTH);
        assert!(m.ok, "{m:?}");
        assert_eq!(m.unit, Unit::Seconds);
        assert!((m.value.unwrap() - 0.2).abs() < 1e-9, "{m:?}");
        assert_eq!(m.bound.at_most, Some(0.5));
    }

    #[test]
    fn an_audio_track_short_past_the_tolerance_fails_with_its_value() {
        let out = vec![t(V, None, 60.0), t(A, Some("eng"), 58.0)];
        let m = agree(Tolerance::Seconds(0.5), &source(), &out, BOTH);
        assert!(!m.ok);
        assert!((m.value.unwrap() - 2.0).abs() < 1e-9, "{m:?}");
        assert_eq!(m.detail, "An audio track ends 2.00 s before the longest");
        // As a share of the longest track: 2 s of 60 s, past 2%.
        let m = agree(Tolerance::Share(0.02), &source(), &out, BOTH);
        assert!(!m.ok);
        assert_eq!(m.unit, Unit::Share);
        assert!((m.value.unwrap() - 2.0 / 60.0).abs() < 1e-9, "{m:?}");
        assert_eq!(m.bound.at_most, Some(0.02));
        // 5% passes it.
        assert!(agree(Tolerance::Share(0.05), &source(), &out, BOTH).ok);
    }

    #[test]
    fn a_track_the_source_had_as_short_passes() {
        let src = vec![t(V, None, 60.0), t(A, Some("eng"), 57.0)];
        let out = vec![t(V, None, 60.0), t(A, Some("eng"), 57.0)];
        let m = agree(Tolerance::Seconds(0.5), &src, &out, BOTH);
        assert!(m.ok, "{m:?}");
        // A source track far shorter than the source is no excuse.
        let src = vec![t(V, None, 60.0), t(A, Some("eng"), 30.0)];
        let out = vec![t(V, None, 60.0), t(A, Some("eng"), 30.0)];
        assert!(!agree(Tolerance::Seconds(0.5), &src, &out, BOTH).ok);
    }

    #[test]
    fn a_kind_no_step_makes_keeps_the_source_s_tracks() {
        let src = vec![
            t(V, None, 60.0),
            t(A, Some("eng"), 60.0),
            t(A, Some("fra"), 60.0),
        ];
        let out = vec![t(V, None, 60.0), t(A, Some("eng"), 60.0)];
        let video_only = Makes {
            video: true,
            audio: false,
        };
        let m = agree(Tolerance::Seconds(0.5), &src, &out, video_only);
        assert!(!m.ok);
        assert_eq!(m.detail, "1 audio track; the plan keeps the source's 2");
        // An audio step may drop one.
        assert!(agree(Tolerance::Seconds(0.5), &src, &out, BOTH).ok);
    }

    #[test]
    fn a_kind_the_source_had_does_not_vanish_and_none_is_added() {
        let out = vec![t(V, None, 60.0)];
        let m = agree(Tolerance::Seconds(0.5), &source(), &out, BOTH);
        assert!(!m.ok);
        assert_eq!(m.detail, "No audio track; the source has 1");
        let src = vec![t(V, None, 60.0)];
        let out = vec![t(V, None, 60.0), t(A, Some("eng"), 60.0)];
        assert!(!agree(Tolerance::Seconds(0.5), &src, &out, BOTH).ok);
    }

    #[test]
    fn an_audio_language_the_source_lacks_is_refused_unless_a_source_track_is_untagged() {
        let out = vec![t(V, None, 60.0), t(A, Some("deu"), 60.0)];
        let m = agree(Tolerance::Seconds(0.5), &source(), &out, BOTH);
        assert!(!m.ok);
        assert_eq!(m.detail, "An audio track in deu; the source has none in it");
        let src = vec![t(V, None, 60.0), t(A, Some("und"), 60.0)];
        assert!(agree(Tolerance::Seconds(0.5), &src, &out, BOTH).ok);
    }

    #[test]
    fn a_fra_source_with_a_fre_output_passes() {
        let src = vec![t(V, None, 60.0), t(A, Some("fra"), 60.0)];
        let out = vec![t(V, None, 60.0), t(A, Some("fre"), 60.0)];
        let m = agree(Tolerance::Seconds(0.5), &src, &out, BOTH);
        assert!(m.ok, "{m:?}");
    }

    #[test]
    fn a_ger_source_with_a_deu_output_passes() {
        let src = vec![t(V, None, 60.0), t(A, Some("ger"), 60.0)];
        let out = vec![t(V, None, 60.0), t(A, Some("deu"), 60.0)];
        let m = agree(Tolerance::Seconds(0.5), &src, &out, BOTH);
        assert!(m.ok, "{m:?}");
    }

    #[test]
    fn an_output_in_a_language_the_source_truly_lacks_still_fails() {
        // A French and German source: the output's French in the other form is the source's, its
        // Italian is not.
        let src = vec![
            t(V, None, 60.0),
            t(A, Some("fre"), 60.0),
            t(A, Some("ger"), 60.0),
        ];
        let out = vec![
            t(V, None, 60.0),
            t(A, Some("fra"), 60.0),
            t(A, Some("ita"), 60.0),
        ];
        let m = agree(Tolerance::Seconds(0.5), &src, &out, BOTH);
        assert!(!m.ok);
        assert_eq!(m.detail, "An audio track in ita; the source has none in it");
        // A two-letter tag of another language.
        let out = vec![t(V, None, 60.0), t(A, Some("ES"), 60.0)];
        let m = agree(Tolerance::Seconds(0.5), &src, &out, BOTH);
        assert!(!m.ok);
        assert_eq!(m.detail, "An audio track in es; the source has none in it");
    }

    #[test]
    fn every_form_of_a_language_is_one_language_and_two_languages_stay_two() {
        for (a, b) in [
            ("fre", "fra"),
            ("ger", "deu"),
            ("chi", "zho"),
            ("FRE", "fr"),
            ("de-DE", "ger"),
            ("zh_Hant", "chi"),
            (" Cze ", "ces"),
        ] {
            assert_eq!(one_language(a), one_language(b), "{a} and {b}");
        }
        assert_ne!(one_language("fre"), one_language("ger"));
        // The table's codes: the 20 languages with two forms fold to one each, and no others.
        let all: std::collections::BTreeSet<String> = languages::LANGUAGES
            .iter()
            .map(|(c, _)| one_language(c))
            .collect();
        assert_eq!(all.len(), languages::LANGUAGES.len() - 20);
        // A tag the table does not know is its own.
        assert_eq!(one_language("xx"), "xx");
        assert_eq!(one_language("UND"), "und");
    }

    #[test]
    fn missing_source_audio_time_cannot_excuse_a_shorter_output() {
        let mut src = vec![t(V, None, 100.0), t(A, Some("eng"), 100.0)];
        src[1].seconds = None;
        let mut out = vec![t(V, None, 100.0), t(A, Some("eng"), 100.0)];
        let limit = Tolerance::Seconds(0.1);
        assert!(!agree(limit, &src, &out, BOTH).ok);
        src.push(t(A, Some("fra"), 93.0));
        out[1].seconds = Some(93.0);
        let m = agree(limit, &src, &out, BOTH);
        assert!(!m.ok && m.value.is_none());
        assert_eq!(m.detail, "Source audio timing could not be measured");
    }

    #[test]
    fn the_source_and_the_plan_can_use_different_codes_for_welsh() {
        let mut src = source();
        src.push(t(A, Some("cy-GB"), 60.0));
        let step = run::PlannedStep {
            index: 0,
            kind: StepKind::Audio,
            settings: serde_json::json!({"languages":{"original_and":["wel"]}}),
            verdict: None,
            note: None,
        };
        let steps = [step];
        assert!(missing_language(&src, &source(), &steps, Some("eng")).is_some());
        let mut out = source();
        out.push(t(A, Some("cym"), 60.0));
        assert_eq!(missing_language(&src, &out, &steps, Some("eng")), None);
        assert_eq!(missing_language(&out, &src, &steps, Some("eng")), None);
        // Where the dubs go, the original's track must still be there.
        let mut dubs = steps;
        dubs[0].settings = serde_json::json!({"codec": "copy", "dubs": "drop"});
        assert_eq!(missing_language(&src, &source(), &dubs, Some("eng")), None);
        assert!(missing_language(&src, &source(), &dubs, Some("wel")).is_some());
        assert_eq!(missing_language(&src, &source(), &dubs, None), None);
        assert_eq!(one_language("CY"), one_language("wel"));
        let mut count = 0;
        for a in 'a'..='z' {
            for b in 'a'..='z' {
                if let Some(c) = languages::terminology(&format!("{a}{b}")) {
                    assert!(languages::is_code(c));
                    count += 1;
                }
            }
        }
        assert_eq!(count, 184);
    }

    #[test]
    fn nothing_measured_never_passes() {
        let tol = Tolerance::Seconds(0.5);
        let src = source();
        // No probe of the output, no tracks in it, a track without a length.
        for out in [
            None,
            Some(vec![]),
            Some(vec![
                t(V, None, 60.0),
                Track {
                    kind: A,
                    language: Some("eng".into()),
                    seconds: None,
                },
            ]),
        ] {
            let m = tracks_agree(tol, Some(&src[..]), out.as_deref(), BOTH);
            assert!(!m.ok && m.value.is_none(), "{m:?}");
        }
        // No record of the source.
        let out = source();
        assert!(!tracks_agree(tol, None, Some(&out[..]), BOTH).ok);
        assert!(!video_coverage(0.9, Some(60.0), None).ok);
        assert!(!video_coverage(0.9, None, Some(60.0)).ok);
        let size = SizeShare {
            min_share: None,
            max_share: Some(0.9),
        };
        // An empty output is no size share of 0 that passes a most share.
        let m = size_share(size, Some(1000), Some(0));
        assert!(!m.ok && m.value.is_none(), "{m:?}");
        assert!(!size_share(size, None, Some(10)).ok);
    }

    #[test]
    fn coverage_is_the_output_s_video_as_a_share_of_the_source_s() {
        let m = video_coverage(0.9, Some(60.0), Some(57.0));
        assert!(m.ok);
        assert!((m.value.unwrap() - 0.95).abs() < 1e-9);
        assert_eq!(m.bound.at_least, Some(0.9));
        let m = video_coverage(0.9, Some(60.0), Some(30.0));
        assert!(!m.ok);
        assert!((m.value.unwrap() - 0.5).abs() < 1e-9);
    }

    #[test]
    fn size_share_is_held_to_both_bounds() {
        let size = SizeShare {
            min_share: Some(0.2),
            max_share: Some(0.9),
        };
        let m = size_share(size, Some(1000), Some(500));
        assert!(m.ok);
        assert_eq!(m.value, Some(0.5));
        assert_eq!(
            m.bound,
            Bound {
                at_least: Some(0.2),
                at_most: Some(0.9)
            }
        );
        assert!(!size_share(size, Some(1000), Some(950)).ok);
        assert!(!size_share(size, Some(1000), Some(100)).ok);
    }

    /// A bound a save refuses, stored all the same, fails the check rather than passing it.
    #[test]
    fn a_stored_bound_out_of_range_fails_its_check() {
        let src = source();
        for tol in [
            Tolerance::Seconds(-1.0),
            Tolerance::Seconds(f64::NAN),
            Tolerance::Seconds(4000.0),
            Tolerance::Share(1.5),
            Tolerance::Share(0.0),
            Tolerance::Share(f64::INFINITY),
        ] {
            let m = agree(tol, &src, &src, BOTH);
            assert!(!m.ok && m.value.is_none(), "{tol:?}: {m:?}");
        }
        for least in [-0.5, 0.0, 1.5, f64::NAN] {
            assert!(!video_coverage(least, Some(60.0), Some(60.0)).ok, "{least}");
        }
        for (min, max) in [
            (Some(-1.0), None),
            (None, Some(f64::NAN)),
            (Some(0.9), Some(0.2)),
            (None, None),
            (None, Some(11.0)),
        ] {
            let size = SizeShare {
                min_share: min,
                max_share: max,
            };
            assert!(!size_share(size, Some(1000), Some(500)).ok, "{size:?}");
        }
    }

    #[test]
    fn makes_follows_the_plan_s_kinds() {
        assert_eq!(
            Makes::of([StepKind::Check, StepKind::Video, StepKind::Verify]),
            Makes {
                video: true,
                audio: false
            }
        );
        assert_eq!(
            Makes::of([StepKind::Audio, StepKind::Join]),
            Makes {
                video: false,
                audio: true
            }
        );
    }

    #[test]
    fn the_checks_are_the_step_s_own_in_its_order() {
        let v = Verify {
            health: Some(super::super::Health::Quick),
            tracks_agree: Some(Tolerance::Seconds(0.5)),
            video_coverage: Some(0.9),
            size: Some(SizeShare {
                min_share: None,
                max_share: Some(0.9),
            }),
        };
        let src = Probed {
            tracks: Some(source()),
            video_seconds: Some(60.0),
            bytes: Some(1000),
        };
        let out = Probed {
            tracks: Some(source()),
            video_seconds: Some(60.0),
            bytes: Some(400),
        };
        let all = checks(&v, &src, &out, BOTH);
        let ids: Vec<&str> = all.iter().map(|m| m.check.id()).collect();
        assert_eq!(ids, ["tracks_agree", "video_coverage", "size"]);
        assert!(all.iter().all(|m| m.ok), "{all:?}");
        let health_only = Verify {
            health: Some(super::super::Health::Quick),
            ..Verify::default()
        };
        assert!(checks(&health_only, &src, &out, BOTH).is_empty());
    }
}
