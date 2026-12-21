//! Shadow decisions for movie imports. The caller supplies existing evidence.
//! This module has no manager client or queue.

use std::collections::{BTreeMap, BTreeSet};

/// Runtime policy in the manager rules design, section 11. A short result
/// requires a runtime at least this long and a duration strictly below the cutoff.
pub const MINIMUM_MINUTES: u16 = 60;
pub const SHORT_PERCENT: u8 = 70;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Off,
    Shadow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Fact {
    ReleaseGroup,
    Edition,
}

#[derive(Clone, Debug)]
pub struct ProfileRoot {
    pub profile: String,
    pub root: String,
}

#[derive(Clone, Debug)]
pub struct TagRule {
    pub fact: Fact,
    pub value: String,
    pub tag: String,
}

#[derive(Clone, Debug)]
pub struct Settings {
    pub runtime: Mode,
    pub folder: Mode,
    pub release_tags: Mode,
    pub minimum_minutes: u16,
    pub short_percent: u8,
    pub profiles: Vec<ProfileRoot>,
    pub tags: Vec<TagRule>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            runtime: Mode::Off,
            folder: Mode::Off,
            release_tags: Mode::Off,
            minimum_minutes: MINIMUM_MINUTES,
            short_percent: SHORT_PERCENT,
            profiles: Vec::new(),
            tags: Vec::new(),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Invalid {
    pub field: &'static str,
    pub row: Option<usize>,
    pub reason: &'static str,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Origin {
    #[default]
    Unknown,
    NoGrab,
    Processed,
    Grab,
}

/// Only a measurement of the file itself can justify a proposed hold.
/// The manager's catalog may have an estimate or a stale value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DurationMs {
    Measured(u64),
    Reported(u64),
}

impl DurationMs {
    /// The manager reports H:MM:SS or MM:SS, sometimes with fractional seconds.
    pub fn from_manager(text: &str) -> Option<Self> {
        fn number(part: &str) -> Option<u64> {
            if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            part.parse().ok()
        }
        let (clock, fraction) = text
            .trim()
            .split_once('.')
            .map_or((text.trim(), None), |(s, f)| (s, Some(f)));
        let mut parts = clock.rsplit(':');
        let seconds = parts.next()?;
        let minutes = parts.next()?;
        let hours = parts.next();
        if parts.next().is_some()
            || seconds.len() != 2
            || number(seconds)? >= 60
            || (hours.is_some() && (minutes.len() != 2 || number(minutes)? >= 60))
        {
            return None;
        }
        let hours = number(hours.unwrap_or("0"))?;
        let seconds = hours
            .checked_mul(60)?
            .checked_add(number(minutes)?)?
            .checked_mul(60)?
            .checked_add(number(seconds)?)?;
        let millis = match fraction {
            None => 0,
            Some(f) if f.len() <= 7 => number(f)?.checked_mul(1000)? / 10_u64.pow(f.len() as u32),
            _ => return None,
        };
        let total = seconds.checked_mul(1000)?.checked_add(millis)?;
        (total > 0).then_some(Self::Reported(total))
    }
}

/// A file name and a manager can identify several editions. Partial evidence
/// can confirm a match, but only a complete set can rule one out.
#[derive(Default, Clone, Copy)]
pub struct Observed<'a> {
    pub names: &'a [&'a str],
    pub complete: bool,
}

impl<'a> Observed<'a> {
    pub fn known(names: &'a [&'a str]) -> Self {
        Self {
            names,
            complete: true,
        }
    }
}

/// None means unavailable. An empty known set confirms absence.
#[derive(Default)]
pub struct MovieImport<'a> {
    pub runtime_minutes: Option<u32>,
    pub duration_ms: Option<DurationMs>,
    pub origin: Origin,
    pub recycle_bin_confirmed: bool,
    pub profile: Option<&'a str>,
    pub folder: Option<&'a str>,
    pub tags: Option<&'a [String]>,
    pub release_groups: Observed<'a>,
    pub editions: Observed<'a>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Runtime {
    MissingRuntime,
    BelowMinimum,
    MissingDuration,
    LongEnough,
    ShortReportedByManager,
    ShortReportOnly(Origin),
    ShortWouldHold,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Folder {
    MissingProfile,
    Unmapped,
    UnknownPath,
    Inside,
    Outside { expected_root: String },
}

#[derive(Debug, PartialEq, Eq, Default)]
pub struct Tags {
    pub add: Vec<String>,
    pub remove: Vec<String>,
    pub unknown: Vec<String>,
}

/// Off rules are omitted. Even a proposed hold is evidence only.
#[derive(Debug, PartialEq, Eq, Default)]
pub struct Review {
    pub runtime: Option<Runtime>,
    pub folder: Option<Folder>,
    pub tags: Option<Tags>,
}

pub struct Rules {
    settings: Settings,
    roots: BTreeMap<String, String>,
    targets: BTreeMap<String, BTreeSet<(Fact, String)>>,
}

pub(crate) fn name(text: &str) -> bool {
    !text.is_empty() && text.trim() == text && !text.chars().any(char::is_control)
}

// These are manager paths, not paths to open on the Singularr server.
pub(crate) fn folder_path(path: &str) -> Option<&str> {
    let path = path.strip_suffix('/').unwrap_or(path);
    let rest = path.strip_prefix('/')?;
    if rest.split('/').any(|p| {
        !name(p) || matches!(p, "." | "..") || p.contains(['\\', ':', '|', '<', '>', '*', '?', '"'])
    }) {
        return None;
    }
    Some(path)
}

pub(crate) fn valid_tag(label: &str) -> bool {
    label
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
        && label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

impl Rules {
    pub(super) fn minimum_minutes(&self) -> u16 {
        self.settings.minimum_minutes
    }

    pub(super) fn short_percent(&self) -> u8 {
        self.settings.short_percent
    }

    pub fn new(settings: Settings) -> Result<Self, Invalid> {
        if settings.minimum_minutes == 0 {
            return Err(Invalid {
                field: "minimumMinutes",
                row: None,
                reason: "Choose a positive running time",
            });
        }
        if !(1..100).contains(&settings.short_percent) {
            return Err(Invalid {
                field: "shortPercent",
                row: None,
                reason: "Choose a percentage from 1 to 99",
            });
        }
        if settings.folder == Mode::Shadow && settings.profiles.is_empty() {
            return Err(Invalid {
                field: "profiles",
                row: None,
                reason: "Map at least one profile to a folder",
            });
        }
        if settings.release_tags == Mode::Shadow && settings.tags.is_empty() {
            return Err(Invalid {
                field: "tags",
                row: None,
                reason: "Map at least one release group or edition to a tag",
            });
        }
        let mut roots = BTreeMap::new();
        for (i, p) in settings.profiles.iter().enumerate() {
            let invalid = |reason| Invalid {
                field: "profiles",
                row: Some(i + 1),
                reason,
            };
            if !name(&p.profile) {
                return Err(invalid("Enter the profile name"));
            }
            let path =
                folder_path(&p.root).ok_or_else(|| invalid("Choose an absolute folder below /"))?;
            if roots
                .insert(p.profile.to_ascii_lowercase(), path.to_string())
                .is_some()
            {
                return Err(invalid("This profile already has a folder"));
            }
        }
        let mut targets: BTreeMap<String, BTreeSet<(Fact, String)>> = BTreeMap::new();
        for (i, t) in settings.tags.iter().enumerate() {
            let invalid = |reason| Invalid {
                field: "tags",
                row: Some(i + 1),
                reason,
            };
            if !name(&t.value) {
                return Err(invalid("Enter a release group or edition"));
            }
            if !valid_tag(&t.tag) {
                return Err(invalid(
                    "Start the tag with a letter or digit. Use letters, digits, hyphens or underscores",
                ));
            }
            let scope = targets.entry(t.tag.to_ascii_lowercase()).or_default();
            if !scope.insert((t.fact, t.value.to_ascii_lowercase())) {
                return Err(invalid("This tag already has that condition"));
            }
        }
        Ok(Self {
            settings,
            roots,
            targets,
        })
    }

    pub fn evaluate(&self, movie: &MovieImport<'_>) -> Review {
        Review {
            runtime: (self.settings.runtime == Mode::Shadow).then(|| self.runtime(movie)),
            folder: (self.settings.folder == Mode::Shadow).then(|| self.folder(movie)),
            tags: (self.settings.release_tags == Mode::Shadow).then(|| self.tags(movie)),
        }
    }

    fn runtime(&self, movie: &MovieImport<'_>) -> Runtime {
        let Some(minutes) = movie.runtime_minutes.filter(|m| *m > 0) else {
            return Runtime::MissingRuntime;
        };
        if minutes < u32::from(self.settings.minimum_minutes) {
            return Runtime::BelowMinimum;
        }
        let Some(DurationMs::Reported(ms) | DurationMs::Measured(ms)) = movie.duration_ms else {
            return Runtime::MissingDuration;
        };
        if ms == 0 {
            return Runtime::MissingDuration;
        }
        // 600 ms is one percent of a minute. Compare integers without rounding.
        let cutoff = u64::from(minutes) * 600 * u64::from(self.settings.short_percent);
        if ms >= cutoff {
            Runtime::LongEnough
        } else if matches!(movie.duration_ms, Some(DurationMs::Reported(_))) {
            Runtime::ShortReportedByManager
        } else if movie.origin == Origin::Grab && movie.recycle_bin_confirmed {
            Runtime::ShortWouldHold
        } else {
            Runtime::ShortReportOnly(movie.origin)
        }
    }

    fn folder(&self, movie: &MovieImport<'_>) -> Folder {
        let Some(profile) = movie.profile.filter(|p| name(p)) else {
            return Folder::MissingProfile;
        };
        let Some(root) = self.roots.get(&profile.to_ascii_lowercase()) else {
            return Folder::Unmapped;
        };
        let Some(path) = movie.folder.and_then(folder_path) else {
            return Folder::UnknownPath;
        };
        if path == root
            || path
                .strip_prefix(root.as_str())
                .is_some_and(|tail| tail.starts_with('/'))
        {
            Folder::Inside
        } else {
            Folder::Outside {
                expected_root: root.clone(),
            }
        }
    }

    fn tags(&self, movie: &MovieImport<'_>) -> Tags {
        let mut changes = Tags::default();
        for (tag, conditions) in &self.targets {
            let Some(tags) = movie.tags else {
                changes.unknown.push(tag.clone());
                continue;
            };
            let present = tags.iter().any(|held| held.eq_ignore_ascii_case(tag));
            let mut unknown = false;
            // A single tag may apply to several release groups or editions.
            let matched = conditions.iter().any(|(kind, expected)| {
                let actual = match kind {
                    Fact::ReleaseGroup => movie.release_groups,
                    Fact::Edition => movie.editions,
                };
                unknown |= !actual.complete || actual.names.iter().any(|v| !name(v));
                actual
                    .names
                    .iter()
                    .any(|v| v.eq_ignore_ascii_case(expected))
            });
            if matched {
                if !present {
                    changes.add.push(tag.clone());
                }
            } else if unknown {
                changes.unknown.push(tag.clone());
            } else if present {
                changes.remove.push(tag.clone());
            }
        }
        changes
    }
}

#[cfg(test)]
mod tests;
