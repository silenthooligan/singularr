//! A condition read in three values: it holds, it does not, or a fact it reads is unknown.
//!
//! [`Condition::matches`] scores: a fact the name does not state and the file probe does not
//! know never matches, and a `not` over such a fact holds. A decision must not lean on either
//! (review of 30 November, finding 8). [`Condition::truth`] says which facts were missing, so a
//! decision can refuse to let an unknown fact earn points or pass a rule that protects.
//!
//! Facts that only a name ever carries (the group, the service, an edition, a stated language,
//! the frame rate, a proper or repack, an upscale, a pattern over the name) are decided by the
//! name: a name that does not state them has none. Two facts are read as the rules define them:
//! a name with no HDR word is SDR, and a release that states no language is in the title's
//! original language (no dub); only a stated language against an original language nobody knows
//! is unknown. The other facts a file or an indexer could tell (resolution, video codec, audio
//! codec, Atmos, channels, size, source) are unknown when nothing states them.

use super::{Condition, EvalContext, contains_ci};
use crate::release::{HdrFormat, ParsedRelease};
use regex::RegexBuilder;
use serde::{Deserialize, Serialize};

/// A fact a condition reads that may be unknown for a release.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Fact {
    Source,
    Resolution,
    VideoCodec,
    AudioCodec,
    Atmos,
    Channels,
    Languages,
    Size,
}

impl Fact {
    /// The fact's name in the interface: `Video codec`.
    pub fn label(self) -> &'static str {
        match self {
            Fact::Source => "Source",
            Fact::Resolution => "Resolution",
            Fact::VideoCodec => "Video codec",
            Fact::AudioCodec => "Audio codec",
            Fact::Atmos => "Atmos",
            Fact::Channels => "Audio channels",
            Fact::Languages => "Languages",
            Fact::Size => "Size",
        }
    }

    /// The reason a release carries when this fact is unknown: `Video codec unknown`.
    pub fn unknown(self) -> String {
        format!("{} unknown", self.label())
    }

    /// The code of that reason: `unknown_video_codec`.
    pub fn code(self) -> &'static str {
        match self {
            Fact::Source => "unknown_source",
            Fact::Resolution => "unknown_resolution",
            Fact::VideoCodec => "unknown_video_codec",
            Fact::AudioCodec => "unknown_audio_codec",
            Fact::Atmos => "unknown_atmos",
            Fact::Channels => "unknown_channels",
            Fact::Languages => "unknown_languages",
            Fact::Size => "unknown_size",
        }
    }
}

/// What a condition says of a release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Truth {
    Yes,
    No,
    /// It depends on facts nobody stated, listed once each in order.
    Unknown(Vec<Fact>),
}

impl Truth {
    pub fn is_unknown(&self) -> bool {
        matches!(self, Truth::Unknown(_))
    }

    /// The facts it depends on, none when it is decided.
    pub fn facts(&self) -> &[Fact] {
        match self {
            Truth::Unknown(f) => f,
            _ => &[],
        }
    }
}

/// The parts of a condition, all of which must hold.
struct All {
    unknown: Vec<Fact>,
}

impl All {
    fn unknown(&mut self, facts: &[Fact]) {
        for f in facts {
            if !self.unknown.contains(f) {
                self.unknown.push(*f);
            }
        }
    }
    fn end(mut self) -> Truth {
        if self.unknown.is_empty() {
            Truth::Yes
        } else {
            self.unknown.sort();
            Truth::Unknown(self.unknown)
        }
    }
}

/// A decided part that does not hold: the whole condition does not.
macro_rules! no {
    ($e:expr) => {
        if !$e {
            return Truth::No;
        }
    };
}

impl Condition {
    /// The condition read in three values. Where every fact it reads is known it agrees with
    /// [`Condition::matches`]; where a fact is unknown it says which, through `any` and `not` too.
    pub fn truth(&self, r: &ParsedRelease, ctx: &EvalContext) -> Truth {
        let mut all = All {
            unknown: Vec::new(),
        };
        let media = ctx.media.as_ref();
        if let Some(guide) = &self.guide {
            no!(guide.matches(r, ctx));
        }
        if !self.any.is_empty() {
            let mut unknown: Vec<Fact> = Vec::new();
            let mut held = false;
            for c in &self.any {
                match c.truth(r, ctx) {
                    Truth::Yes => {
                        held = true;
                        break;
                    }
                    Truth::No => {}
                    Truth::Unknown(f) => unknown.extend(f),
                }
            }
            if !held {
                if unknown.is_empty() {
                    return Truth::No;
                }
                all.unknown(&unknown);
            }
        }
        if let Some(n) = &self.not {
            match n.truth(r, ctx) {
                Truth::Yes => return Truth::No,
                Truth::No => {}
                Truth::Unknown(f) => all.unknown(&f),
            }
        }
        if !self.group.is_empty() {
            no!(r
                .group
                .as_deref()
                .is_some_and(|g| contains_ci(&self.group, g)));
        }
        if !self.collective.is_empty() {
            no!(r
                .collective
                .as_deref()
                .is_some_and(|c| contains_ci(&self.collective, c)));
        }
        if let Some(pat) = &self.name {
            let Ok(re) = RegexBuilder::new(pat).case_insensitive(true).build() else {
                return Truth::No;
            };
            no!(re.is_match(&r.raw) || ctx.file_name.as_deref().is_some_and(|f| re.is_match(f)));
        }
        if !self.kind.is_empty() {
            no!(self.kind.contains(&r.kind));
        }
        if !self.source.is_empty() {
            match r.source {
                Some(s) => no!(self.source.contains(&s)),
                None => all.unknown(&[Fact::Source]),
            }
        }
        if !self.resolution.is_empty() {
            match r.resolution.or_else(|| media.and_then(|m| m.resolution)) {
                Some(x) => no!(self.resolution.contains(&x)),
                None => all.unknown(&[Fact::Resolution]),
            }
        }
        if !self.video_codec.is_empty() {
            match r.video_codec.or_else(|| media.and_then(|m| m.video_codec)) {
                Some(v) => no!(self.video_codec.contains(&v)),
                None => all.unknown(&[Fact::VideoCodec]),
            }
        }
        if !self.hdr.is_empty() || self.sdr.is_some() {
            // As the rules read it: a name with no HDR word is SDR. The probe of a file adds the
            // formats its name does not mention; a name that says SDR outright is believed.
            let probed: &[HdrFormat] = match media.and_then(|m| m.hdr.as_deref()) {
                Some(probed) if !r.sdr => probed,
                _ => &[],
            };
            if !self.hdr.is_empty() {
                no!(r.hdr.iter().chain(probed).any(|h| self.hdr.contains(h)));
            }
            if let Some(sdr) = self.sdr {
                no!((r.hdr.is_empty() && probed.is_empty()) == sdr);
            }
        }
        if !self.audio_codec.is_empty() {
            match r.audio_codec.or_else(|| media.and_then(|m| m.audio_codec)) {
                Some(a) => no!(self.audio_codec.contains(&a)),
                None => all.unknown(&[Fact::AudioCodec]),
            }
        }
        if let Some(want) = self.atmos {
            let named = r.audio_codec.is_some() || r.atmos;
            let has = if named {
                Some(r.atmos)
            } else {
                media.and_then(|m| m.atmos)
            };
            match has {
                Some(has) => no!(has == want),
                None => all.unknown(&[Fact::Atmos]),
            }
        }
        if !self.channels.is_empty() {
            match r
                .audio_channels
                .as_deref()
                .or_else(|| media.and_then(|m| m.audio_channels.as_deref()))
            {
                Some(c) => no!(self.channels.iter().any(|x| x == c)),
                None => all.unknown(&[Fact::Channels]),
            }
        }
        if !self.service.is_empty() {
            no!(r
                .service
                .as_deref()
                .is_some_and(|s| contains_ci(&self.service, s)));
        }
        if !self.edition.is_empty() {
            let named = r.editions.iter().any(|e| {
                self.edition
                    .iter()
                    .any(|want| match want.strip_prefix('*') {
                        Some(tail) => e.to_ascii_lowercase().ends_with(&tail.to_ascii_lowercase()),
                        None => want.eq_ignore_ascii_case(e),
                    })
            });
            no!(named);
        }
        if !self.language.is_empty() {
            no!(r.languages.iter().any(|l| contains_ci(&self.language, l)));
        }
        if let Some(want) = self.original_language {
            let stated = if r.languages.is_empty() {
                &ctx.languages
            } else {
                &r.languages
            };
            // As the rules read it: a release that states no language is no dub, and states
            // nothing of the original language either. A stated language is unknown only
            // against an original language nobody knows.
            if stated.is_empty() {
                return Truth::No;
            }
            match ctx.original_language.as_deref() {
                Some(original) => {
                    let has = contains_ci(stated, original) || contains_ci(stated, "Multi");
                    no!(has == want);
                }
                None => all.unknown(&[Fact::Languages]),
            }
        }
        if !self.title_tag.is_empty() {
            no!(ctx
                .title_tags
                .iter()
                .any(|t| contains_ci(&self.title_tag, t)));
        }
        if let Some(f) = self.min_fps {
            no!(r.fps.is_some_and(|x| x >= f));
        }
        if let Some(a) = self.ai_upscaled {
            no!(r.ai_upscaled == a);
        }
        if let Some(s) = self.sign_language {
            no!(r.sign_language == s);
        }
        if let Some(pre) = self.prerelease {
            match r.source {
                Some(s) => no!(s.is_prerelease() == pre),
                None => all.unknown(&[Fact::Source]),
            }
        }
        if let Some(pr) = self.proper_or_repack {
            no!((r.proper || r.repack) == pr);
        }
        if self.min_size_gb.is_some() || self.max_size_gb.is_some() {
            match ctx.size_bytes {
                Some(bytes) => {
                    let gb = bytes as f64 / 1_073_741_824.0;
                    if self.min_size_gb.is_some_and(|m| gb < m)
                        || self.max_size_gb.is_some_and(|m| gb > m)
                    {
                        return Truth::No;
                    }
                }
                None => all.unknown(&[Fact::Size]),
            }
        }
        all.end()
    }
}
