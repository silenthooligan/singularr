//! The owner's preview settings for Radarr movie imports. Every check starts off.
//! Adding a mapping enables its check. Removing the last mapping turns it off.
use super::manager_rules::{Fact, Mode, ProfileRoot, Rules, Settings, TagRule};
pub use super::manager_rules::{MINIMUM_MINUTES, SHORT_PERCENT};
pub(crate) mod observations;
use serde_json::Value;
use singularr_sdk::kinds::ResolvedLabels;
use std::collections::BTreeMap;

pub(crate) struct Checks {
    pub rules: Rules,
    pub labels: BTreeMap<i64, ResolvedLabels>,
}

pub const RUNTIME: &str = "integrations.movieImports.runtime";
pub const MINIMUM: &str = "integrations.movieImports.minimumMinutes";
pub const PERCENT: &str = "integrations.movieImports.shortPercent";
pub const PROFILES: &str = "integrations.movieImports.profiles";
pub const GROUPS: &str = "integrations.movieImports.groups";
pub const EDITIONS: &str = "integrations.movieImports.editions";
pub const APPROVAL: &str = "integrations.movieImports.approval4k";
pub const FIELDS: [&str; 7] = [
    RUNTIME, MINIMUM, PERCENT, PROFILES, GROUPS, EDITIONS, APPROVAL,
];

/// One explicit destination, independent of rules for already imported files.
/// The manager's path is a comparison value only. Never open it on this host.
pub(crate) struct ApprovalTarget {
    pub manager: String,
    pub library: String,
    pub profile: String,
    pub root: String,
}

pub(crate) fn approval_target(
    config: &crate::core::config::Config,
    value: &Value,
) -> Result<Option<ApprovalTarget>, String> {
    use super::manager_rules::{folder_path, name};
    use crate::core::config::ArrKind;
    let rows = value.as_array().ok_or("List of rows expected")?;
    if rows.is_empty() {
        return Ok(None);
    }
    let [row] = rows.as_slice() else {
        return Err("Choose one destination for 4K movies".into());
    };
    let manager = config
        .arrs
        .iter()
        .find(|m| {
            m.kind == ArrKind::Radarr
                && m.configured()
                && Some(m.id.as_str()) == row["manager"].as_str()
        })
        .ok_or("Row 1: Enter the ID of a configured Radarr integration")?;
    let profile = row["profile"]
        .as_str()
        .filter(|p| name(p))
        .ok_or("Row 1: Enter the quality profile name")?;
    let root = row["root"]
        .as_str()
        .and_then(folder_path)
        .ok_or("Row 1: Choose an absolute folder below /")?;
    Ok(Some(ApprovalTarget {
        manager: manager.id.clone(),
        library: manager.library.clone(),
        profile: profile.into(),
        root: root.into(),
    }))
}

fn mappings(settings: &mut Settings, key: &str, value: &Value) -> Result<(), String> {
    let rows = value.as_array().ok_or("List of rows expected")?;
    for (i, row) in rows.iter().enumerate() {
        let name = |column: &str| {
            row[column]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("Row {} needs a {column}", i + 1))
        };
        match key {
            PROFILES => settings.profiles.push(ProfileRoot {
                profile: name("profile")?,
                root: name("root")?,
            }),
            GROUPS | EDITIONS => {
                let (fact, column) = if key == GROUPS {
                    (Fact::ReleaseGroup, "group")
                } else {
                    (Fact::Edition, "edition")
                };
                settings.tags.push(TagRule {
                    fact,
                    value: name(column)?,
                    tag: name("tag")?,
                });
            }
            _ => return Err("Unknown movie check".to_string()),
        }
    }
    Ok(())
}

/// Check the submitted field alone so row numbers point into that table.
pub fn refuse(key: &str, value: &Value) -> Option<String> {
    let mut settings = Settings::default();
    if let Err(reason) = mappings(&mut settings, key, value) {
        return Some(reason);
    }
    Rules::new(settings).err().map(|e| match e.row {
        Some(row) => format!("Row {row}: {}", e.reason),
        None => e.reason.to_string(),
    })
}

pub fn configured(saved: &crate::settings::Settings) -> Option<Rules> {
    let mut settings = Settings {
        minimum_minutes: u16::try_from(saved.value(MINIMUM).as_u64()?).ok()?,
        short_percent: u8::try_from(saved.value(PERCENT).as_u64()?).ok()?,
        ..Settings::default()
    };
    if saved.value(RUNTIME).as_bool()? {
        settings.runtime = Mode::Shadow;
    }
    for key in [PROFILES, GROUPS, EDITIONS] {
        mappings(&mut settings, key, &saved.value(key)).ok()?;
    }
    if !settings.profiles.is_empty() {
        settings.folder = Mode::Shadow;
    }
    if !settings.tags.is_empty() {
        settings.release_tags = Mode::Shadow;
    }
    if settings.runtime == Mode::Off
        && settings.folder == Mode::Off
        && settings.release_tags == Mode::Off
    {
        return None;
    }
    Rules::new(settings).ok()
}

/// Bind the preview to the recorded catalog facts without adding a folder to the Journal.
pub(crate) fn source_id(folder: &str, name: &str, size: i64, title: i64, file: i64) -> String {
    super::ingest::hash_json(&(folder, name, size, title, file))
}

/// Compare only facts already on this sync. Keep the manager's clock separate
/// from a measured duration. A parsed name can supply positive matches, but an
/// incomplete record cannot justify removing tags.
pub(crate) fn preview(
    checks: &Checks,
    title: &super::ingest::TitleFacts,
    file: &super::ingest::FileFacts,
    assessment: &super::ingest::Assessment,
) -> Value {
    use super::manager_rules::{DurationMs, Folder, MovieImport, Observed, Origin, Runtime};
    use serde_json::json;

    let rules = &checks.rules;
    let labels = checks
        .labels
        .get(&title.engine_title_id)
        .copied()
        .unwrap_or_default();
    let group = assessment.held.group.as_deref();
    let groups: Vec<&str> = group.into_iter().collect();
    // Keep exact manager wording, even when parsing recognizes a part of
    // the name. Never treat the unmarked default edition as a match.
    let mut editions = Vec::new();
    for name in file
        .arr_edition
        .as_deref()
        .into_iter()
        .chain(assessment.held.editions.iter().map(String::as_str))
        .chain(
            assessment
                .edition
                .marked
                .then_some(assessment.edition.label.as_str()),
        )
    {
        if !name.trim().is_empty() && !editions.iter().any(|e: &&str| e.eq_ignore_ascii_case(name))
        {
            editions.push(name);
        }
    }
    let minutes = title
        .about
        .runtime_minutes
        .and_then(|n| u32::try_from(n).ok())
        .filter(|n| *n > 0);
    let duration = file
        .media_info
        .as_ref()
        .and_then(|info| info.get("runTime"))
        .and_then(Value::as_str)
        .and_then(DurationMs::from_manager);
    let observed = MovieImport {
        runtime_minutes: minutes,
        duration_ms: duration,
        origin: Origin::Unknown,
        recycle_bin_confirmed: false,
        profile: title.profile.as_deref().filter(|_| labels.profile),
        folder: title.path.as_deref(),
        tags: (labels.tags
            && title
                .tags
                .iter()
                .all(|tag| super::manager_rules::valid_tag(tag)))
        .then_some(title.tags.as_slice()),
        release_groups: Observed {
            names: &groups,
            complete: file
                .arr_group
                .as_deref()
                .is_some_and(|g| !g.trim().is_empty()),
        },
        editions: Observed {
            names: &editions,
            complete: false,
        },
    };
    let review = rules.evaluate(&observed);
    let mut result = json!({ "mode": "shadow" });
    if let Some(runtime) = review.runtime {
        let outcome = match runtime {
            Runtime::MissingRuntime => "missingRuntime",
            Runtime::BelowMinimum => "belowMinimum",
            Runtime::MissingDuration => "missingDuration",
            Runtime::LongEnough => "longEnough",
            Runtime::ShortReportedByManager => "shortReported",
            Runtime::ShortReportOnly(_) | Runtime::ShortWouldHold => "short",
        };
        let ms = duration.map(|d| match d {
            DurationMs::Measured(ms) | DurationMs::Reported(ms) => ms,
        });
        result["runtime"] = json!({
            "sourceId": title.path.as_deref().map(|folder| source_id(folder, &file.relative_path, file.size_bytes, title.engine_title_id, file.engine_file_id)),
            "outcome": outcome, "movieMinutes": minutes, "reportedMs": ms,
            "minimumMinutes": rules.minimum_minutes(), "shortPercent": rules.short_percent(),
        });
    }
    if let Some(folder) = review.folder {
        let (outcome, root) = match folder {
            Folder::MissingProfile => ("missingProfile", None),
            Folder::Unmapped => ("unmapped", None),
            Folder::UnknownPath => ("unknownPath", None),
            Folder::Inside => ("inside", None),
            Folder::Outside { expected_root } => ("outside", Some(expected_root)),
        };
        result["folder"] = json!({
            "outcome": outcome, "profile": observed.profile, "expectedRoot": root,
        });
    }
    if let Some(tags) = review.tags {
        result["tags"] = json!({
            "group": group, "editions": editions,
            "add": tags.add, "remove": tags.remove, "unknown": tags.unknown,
        });
    }
    result
}
