use super::{
    App,
    item::{CustomFormat, Test},
    tables,
};
use crate::{
    policy::EvalContext,
    release::{MediaKind, ParsedRelease, Source},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    sync::{Arc, OnceLock},
};

/// A guide format is an AND across implementation groups. Within one group,
/// every required specification must pass, or any optional one when none is required.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GuideMatch {
    pub app: App,
    pub groups: Vec<SpecificationGroup>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SpecificationGroup {
    pub required: bool,
    pub tests: Vec<GuideTest>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GuideTest {
    pub test: Test,
    pub negate: bool,
    #[serde(skip)]
    compiled: Arc<OnceLock<Result<fancy_regex::Regex, String>>>,
}

impl PartialEq for GuideTest {
    fn eq(&self, other: &Self) -> bool {
        self.test == other.test && self.negate == other.negate
    }
}

impl GuideTest {
    fn regex(&self, text: &str) -> Result<&fancy_regex::Regex, String> {
        self.compiled
            .get_or_init(|| {
                if text.len() > 8192 {
                    return Err("Pattern is too long".into());
                }
                // .NET treats a bracket within a class, and ] at the start, as literals.
                let mut pattern = String::new();
                let mut in_class = false;
                let mut first = false;
                let mut escaped = false;
                for c in text.chars() {
                    if escaped {
                        escaped = false;
                        first = false;
                    } else if c == '\\' {
                        escaped = true;
                    } else if c == '[' && !in_class {
                        in_class = true;
                        first = true;
                    } else if in_class && (c == '[' || (first && c == ']')) {
                        pattern.push('\\');
                        first = false;
                    } else if in_class && c == ']' {
                        in_class = false;
                        first = false;
                    } else if !(first && c == '^') {
                        first = false;
                    }
                    pattern.push(c);
                }
                fancy_regex::RegexBuilder::new(&pattern)
                    .case_insensitive(true)
                    .backtrack_limit(100_000)
                    .build()
                    .map_err(|e| e.to_string())
            })
            .as_ref()
            .map_err(Clone::clone)
    }

    fn check(&self, app: App) -> Result<(), String> {
        match &self.test {
            Test::ReleaseTitle(p) | Test::ReleaseGroup(p) | Test::Edition(p) => {
                self.regex(p)?;
            }
            Test::IndexerFlag(n) if tables::indexer_flag(app, *n).is_none() => {
                return Err(format!("Unknown indexer flag {n}"));
            }
            Test::Source(n) if tables::source(app, *n).is_none() => {
                return Err(format!("Unknown source {n}"));
            }
            Test::Resolution(n) if tables::resolution(*n).is_none() => {
                return Err(format!("Unknown resolution {n}"));
            }
            Test::QualityModifier(n) if tables::modifier(*n).is_none() => {
                return Err(format!("Unknown modifier {n}"));
            }
            Test::ReleaseType(n) if tables::release_type(*n).is_none() => {
                return Err(format!("Unknown release type {n}"));
            }
            Test::Language { value, .. } if tables::language(app, *value).is_none() => {
                return Err(format!("Unknown language {value}"));
            }
            _ => {}
        }
        Ok(())
    }

    fn passes(&self, app: App, r: &ParsedRelease, ctx: &EvalContext) -> Option<bool> {
        let is_match = |p: &str, text: &str| self.regex(p).ok()?.is_match(text).ok();
        let matched = match &self.test {
            // A held file matches by its release name or the name it has now.
            Test::ReleaseTitle(p) => {
                let raw = r.raw.trim();
                if let Some(file) = &ctx.file_name {
                    is_match(p, raw)? || is_match(p, file)?
                } else if app == App::Radarr
                    && let Some(note) = r.notes.iter().find(|n| n.field == "title")
                    && let Some((before, after)) = raw.split_at_checked(note.at)
                    && let Some(rest) = after.strip_prefix(&note.token)
                {
                    let title = if raw.contains('.') {
                        "A.Movie"
                    } else {
                        "A Movie"
                    };
                    is_match(p, &format!("{before}{title}{rest}"))?
                } else {
                    is_match(p, raw)?
                }
            }
            Test::ReleaseGroup(p) => is_match(p, r.group.as_deref().unwrap_or(""))?,
            Test::Edition(p) => {
                let mut found = false;
                for edition in &r.editions {
                    if is_match(p, edition)? {
                        found = true;
                        break;
                    }
                }
                found
            }
            Test::Source(value) => *value == source_number(app, r.source),
            Test::QualityModifier(value) => {
                *value
                    == match r.source {
                        Some(Source::Remux) => 5,
                        Some(Source::Disc) => 4,
                        Some(Source::Screener) => 2,
                        _ => 0,
                    }
            }
            Test::Resolution(value) => {
                let resolution = r
                    .resolution
                    .or_else(|| ctx.media.as_ref().and_then(|m| m.resolution));
                resolution
                    .and_then(|s| s.label().trim_end_matches('p').parse::<i64>().ok())
                    .filter(|n| *n != 1440)
                    .unwrap_or(0)
                    == *value
            }
            Test::ReleaseType(value) => {
                *value
                    == match r.kind {
                        MediaKind::SeasonPack => 3,
                        MediaKind::Episode if r.episodes.len() > 1 => 2,
                        MediaKind::Episode => 1,
                        _ => 0,
                    }
            }
            Test::Language { value, except } => {
                let langs: &[String] = if !r.languages.is_empty() {
                    &r.languages
                } else if !ctx.languages.is_empty() {
                    &ctx.languages
                } else {
                    ctx.original_language.as_slice()
                };
                let original = ctx.original_language.as_deref();
                let wanted = match *value {
                    -2 => original,
                    n => tables::language(app, n),
                };
                let is = |l: &String| wanted.is_some_and(|w| l.eq_ignore_ascii_case(w));
                if *except {
                    // Any language besides this one. "Multi" names none.
                    langs.iter().any(|l| l != "Multi" && !is(l))
                } else {
                    *value == -1
                        || langs.iter().any(is)
                        || *value == -2 && (langs.is_empty() || langs.iter().any(|l| l == "Multi"))
                }
            }
            Test::Size { min, max } => ctx.size_bytes.is_some_and(|v| {
                let gb = v as f64 / 1_073_741_824.0;
                gb >= *min && (*max == 0.0 || gb <= *max)
            }),
            Test::Year { min, max } => r
                .year
                .is_some_and(|v| i64::from(v) >= *min && (*max == 0 || i64::from(v) <= *max)),
            Test::IndexerFlag(n) => {
                let flag = tables::indexer_flag(app, *n)?;
                ctx.indexer_flags.as_ref()?.iter().any(|s| s == flag)
            }
        };
        Some(matched != self.negate)
    }
}

fn source_number(app: App, source: Option<Source>) -> i64 {
    use Source::*;
    match (app, source) {
        (App::Radarr, Some(Workprint)) => 4,
        (App::Radarr, Some(Cam)) => 1,
        (App::Radarr, Some(Telesync)) => 2,
        (App::Radarr, Some(Telecine)) => 3,
        (_, Some(Dvd)) | (App::Radarr, Some(Screener)) => 5,
        (App::Radarr, Some(Tv)) => 6,
        (App::Sonarr, Some(Tv)) => 1,
        (App::Radarr, Some(WebDl)) => 7,
        (App::Sonarr, Some(WebDl)) => 3,
        (App::Radarr, Some(WebRip)) => 8,
        (App::Sonarr, Some(WebRip)) => 4,
        (App::Radarr, Some(BluRay | Remux | Disc)) => 9,
        (App::Sonarr, Some(BluRay)) => 6,
        (App::Sonarr, Some(Remux)) => 7,
        _ => 0,
    }
}

impl GuideMatch {
    pub fn missing_language(app: App, name: &str) -> Option<Self> {
        let value = tables::language_id(app, name)?;
        Some(Self {
            app,
            groups: vec![SpecificationGroup {
                required: true,
                tests: vec![GuideTest {
                    test: Test::Language {
                        value,
                        except: false,
                    },
                    negate: true,
                    compiled: Default::default(),
                }],
            }],
        })
    }

    pub fn from_format(app: App, f: &CustomFormat) -> Result<Self, String> {
        let mut grouped = BTreeMap::new();
        for s in &f.specifications {
            grouped
                .entry(s.test.kind())
                .or_insert_with(Vec::new)
                .push(s);
        }
        let groups = grouped
            .into_values()
            .map(|specs| {
                let required = specs.iter().any(|s| s.required);
                SpecificationGroup {
                    required,
                    tests: specs
                        .into_iter()
                        .filter(|s| !required || s.required)
                        .map(|s| GuideTest {
                            test: s.test.clone(),
                            negate: s.negate,
                            compiled: Default::default(),
                        })
                        .collect(),
                }
            })
            .collect();
        let result = Self { app, groups };
        result.validate()?;
        Ok(result)
    }
    pub fn validate(&self) -> Result<(), String> {
        if self.groups.is_empty() || self.groups.iter().any(|g| g.tests.is_empty()) {
            return Err("Empty guide specification".into());
        }
        for g in &self.groups {
            for s in &g.tests {
                s.check(self.app)?;
            }
        }
        Ok(())
    }
    pub fn matches(&self, r: &ParsedRelease, ctx: &EvalContext) -> bool {
        self.groups.iter().all(|g| {
            if g.required {
                g.tests
                    .iter()
                    .all(|s| s.passes(self.app, r, ctx) == Some(true))
            } else {
                g.tests
                    .iter()
                    .any(|s| s.passes(self.app, r, ctx) == Some(true))
            }
        })
    }
}
