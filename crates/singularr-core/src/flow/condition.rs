//! What a flow applies to, and what a check holds on: the processing rules' condition language.
//! A processing rule says what a file must be with the policy's condition
//! ([`policy::Condition`]: codec, resolution, source, HDR, audio, size, release group, title
//! tags, ...) plus the libraries it lies in. A flow condition is the same: `file` is the policy's
//! condition, and beside it are the libraries and managers, and the facts of a file that only
//! a probe gives (height, Dolby Vision profile, bitrates, container, audio languages).
//!
//! The processing rules' own wrapper (`RuleConditions`) lives in the app, beside the catalog
//! it reads. This one holds only what the core can evaluate with no IO: [`FileFacts`] carries
//! what the caller has read.

use crate::policy::{self, EvalContext};
use crate::release::ParsedRelease;
use serde::{Deserialize, Serialize};

/// Every part that is set must hold. An empty condition holds for every file.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Condition {
    /// What the file is, in the policy's condition language, as the policy writes it.
    #[serde(default, skip_serializing_if = "policy_is_empty")]
    pub file: policy::Condition,
    /// The libraries it lies in, by id. Empty: any.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub libraries: Vec<String>,
    /// The manager integrations whose file it is, by id. Empty: any.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub managers: Vec<String>,
    /// The video's height in pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<Range>,
    /// The video's Dolby Vision profile: one of these.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dolby_vision_profile: Vec<u8>,
    /// The video stream's bitrate in kbps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_kbps: Option<Range>,
    /// The file's bitrate in kbps: its size over its running time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitrate_kbps: Option<Range>,
    /// The container, as its extension writes it (`mkv`, `mp4`): one of these.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub container: Vec<String>,
    /// The audio tracks' languages, as their tags write them (`eng`): one of them is one of these.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub audio_languages: Vec<String>,
    /// The default audio track's language: one of these.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub default_audio_language: Vec<String>,
}

fn policy_is_empty(c: &policy::Condition) -> bool {
    *c == policy::Condition::default()
}

/// A number's bounds, each one included. Unset: no bound.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Range {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<u32>,
}

impl Range {
    pub fn holds(&self, v: u32) -> bool {
        self.min.is_none_or(|m| v >= m) && self.max.is_none_or(|m| v <= m)
    }
}

/// What is known of one file. A fact that is not known matches no condition that asks for it.
#[derive(Debug, Clone, Copy)]
pub struct FileFacts<'a> {
    /// Its name, read.
    pub release: &'a ParsedRelease,
    /// Its size, its title's tags and languages, what a probe found.
    pub ctx: &'a EvalContext,
    pub library: Option<&'a str>,
    pub manager: Option<&'a str>,
    pub height: Option<u32>,
    pub dolby_vision_profile: Option<u8>,
    pub video_kbps: Option<u32>,
    pub bitrate_kbps: Option<u32>,
    pub container: Option<&'a str>,
    pub audio_languages: &'a [String],
    pub default_audio_language: Option<&'a str>,
}

fn has(list: &[String], value: &str) -> bool {
    list.iter().any(|x| x.eq_ignore_ascii_case(value))
}

impl Condition {
    /// Nothing is asked of the file.
    pub fn is_empty(&self) -> bool {
        *self == Condition::default()
    }

    /// Whether the file meets the condition, and on what evidence. `None`: it does not.
    pub fn matches(&self, f: &FileFacts<'_>) -> Option<String> {
        let mut why: Vec<String> = Vec::new();
        if !self.libraries.is_empty() {
            let l = f.library.filter(|l| has(&self.libraries, l))?;
            why.push(format!("library {l}"));
        }
        if !self.managers.is_empty() {
            let m = f.manager.filter(|m| has(&self.managers, m))?;
            why.push(format!("manager {m}"));
        }
        if let Some(r) = self.height {
            let h = f.height.filter(|h| r.holds(*h))?;
            why.push(format!("height {h}"));
        }
        if !self.dolby_vision_profile.is_empty() {
            let p = f
                .dolby_vision_profile
                .filter(|p| self.dolby_vision_profile.contains(p))?;
            why.push(format!("Dolby Vision profile {p}"));
        }
        if let Some(r) = self.video_kbps {
            let v = f.video_kbps.filter(|v| r.holds(*v))?;
            why.push(format!("video {v} kbps"));
        }
        if let Some(r) = self.bitrate_kbps {
            let v = f.bitrate_kbps.filter(|v| r.holds(*v))?;
            why.push(format!("{v} kbps"));
        }
        if !self.container.is_empty() {
            let c = f.container.filter(|c| has(&self.container, c))?;
            why.push(format!("container {c}"));
        }
        if !self.audio_languages.is_empty() {
            let l = f
                .audio_languages
                .iter()
                .find(|l| has(&self.audio_languages, l))?;
            why.push(format!("audio {l}"));
        }
        if !self.default_audio_language.is_empty() {
            let l = f
                .default_audio_language
                .filter(|l| has(&self.default_audio_language, l))?;
            why.push(format!("default audio {l}"));
        }
        let said = self.file.matches(f.release, f.ctx)?;
        if said != "always" || why.is_empty() {
            why.push(said);
        }
        Some(why.join(", "))
    }
}
