//! Title-only rename preview. Read the catalog and saved conventions once.
//! No manager requests, path output, filesystem access or apply action.

use super::{PASS, PREVIEW_TURN, busy, facts_of, last_segment, render_name, save_failed};
use crate::api::routes::ApiPath;
use crate::api::state::AppState;
use crate::catalog::store::{self, RenameFile, ScannedFile};
use crate::core::error::AppError;
use crate::core::schema::ProblemDoc;
use crate::policy::saved;
use axum::Json;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use singularr_core::convention;
use singularr_core::profile::{Colon, NameKind};
use std::collections::{BTreeSet, HashMap};

/// All names in the same directory compete, including names on files the
/// owner did not select. The folder never goes into the response.
fn directory(
    library: &str,
    engine: &str,
    base: Option<&str>,
    path: &str,
) -> (String, String, String) {
    let path = path.replace('\\', "/");
    let parent = path.rsplit_once('/').map_or("", |(dir, _)| dir);
    let folder = base.unwrap_or("").replace('\\', "/");
    let dir = if folder.is_empty() || path.starts_with('/') || path.as_bytes().get(1) == Some(&b':')
    {
        parent.to_string()
    } else {
        format!("{}/{parent}", folder.trim_end_matches('/'))
    };
    // Two sections on one server can share a physical folder.
    let absolute =
        dir.starts_with('/') || dir.as_bytes().get(1) == Some(&b':') || path.starts_with('/');
    (
        if absolute {
            String::new()
        } else {
            library.to_string()
        },
        engine.to_string(),
        dir.trim_end_matches('/').to_lowercase(),
    )
}

struct Rule<'a> {
    kind: NameKind,
    template: &'a str,
    colon: Colon,
    needs_year: bool,
    needs_formats: bool,
    unknown: bool,
}

fn proposal(row: &RenameFile, rule: &Rule<'_>) -> Result<String, &'static str> {
    let kind = rule.kind;
    let f = &row.file;
    if !row.native && !row.managed {
        return Err("File owner unknown");
    }
    let current = last_segment(&f.relative_path);
    let Some((_, ext)) = current.rsplit_once('.') else {
        return Err("File extension missing");
    };
    let extension = ext.to_ascii_lowercase();
    if extension == "iso" || !crate::catalog::scan::VIDEO.contains(&extension.as_str()) {
        return Err("Unsupported file type");
    }
    if f.title.trim().is_empty() || (rule.needs_year && f.year.is_none()) {
        return Err("Title or year missing");
    }
    if rule.unknown {
        return Err("Unknown naming token");
    }
    if rule.needs_formats {
        // The stored matches do not say which formats the manager includes in names.
        return Err("Manager format settings required");
    }
    let mut facts = facts_of(f, &BTreeSet::new());
    if kind == NameKind::EpisodeFile && f.episode_numbers.len() > 1 {
        // The catalog title describes the first episode only.
        facts.episode_title = None;
    }
    let mut stem = render_name(kind, rule.template, rule.colon, &facts);
    if kind == NameKind::EpisodeFile {
        let (Some(season), Some(first)) = (f.season_number, f.episode_numbers.first()) else {
            return Err("Season or episode missing");
        };
        if f.episode_numbers.len() > 1 {
            let first_token = format!("S{season:02}E{first:02}");
            let mut all = first_token.clone();
            for number in &f.episode_numbers[1..] {
                all.push_str(&format!("E{number:02}"));
            }
            stem = stem.replacen(&first_token, &all, 1);
        }
        let parsed = singularr_core::release::parse(&stem);
        if parsed.season.map(i32::from) != Some(season)
            || !parsed
                .episodes
                .into_iter()
                .map(i32::from)
                .eq(f.episode_numbers.iter().copied())
        {
            return Err("Naming rule loses episode numbers");
        }
    }
    if matches!(stem.trim(), "" | "." | "..")
        || stem.contains(['/', '\\'])
        || stem.chars().any(char::is_control)
    {
        return Err("Invalid file name");
    }
    let name = format!("{stem}.{ext}");
    if name.len() > 255 {
        return Err("File name too long");
    }
    Ok(name)
}

fn items(
    files: &[RenameFile],
    scanned: &[ScannedFile],
    kind: NameKind,
    template: &str,
    colon: Colon,
    partial: bool,
) -> Vec<Value> {
    let rule = Rule {
        kind,
        template,
        colon,
        needs_year: convention::uses_token(template, "Year"),
        needs_formats: convention::uses_token(template, "Custom Formats"),
        unknown: !convention::unknown_tokens(template).is_empty(),
    };
    let mut existing = HashMap::new();
    let mut targets = HashMap::new();
    let mut proposed = Vec::with_capacity(files.len());
    for row in scanned {
        let dir = directory(&row.library_id, &row.engine, None, &row.path);
        let current = last_segment(&row.path);
        *existing
            .entry((dir, current.to_lowercase()))
            .or_insert(0usize) += 1;
    }
    for row in files {
        let dir = directory(
            &row.library_id,
            &row.engine,
            row.file.folder.as_deref(),
            &row.file.relative_path,
        );
        let current = last_segment(&row.file.relative_path);
        *existing
            .entry((dir.clone(), current.to_lowercase()))
            .or_insert(0usize) += 1;
        let result = proposal(row, &rule);
        if let Ok(name) = &result {
            *targets
                .entry((dir.clone(), name.to_lowercase()))
                .or_insert(0usize) += 1;
        }
        proposed.push((dir, current, result));
    }
    files.iter().zip(proposed).map(|(row, (dir, current, result))| {
        let f = &row.file;
        let (status, reason) = match &result {
            Err(reason) => ("skipped", *reason),
            Ok(name) if name == current => ("unchanged", "Already matches"),
            Ok(_) if partial => ("skipped", "Incomplete collision check"),
            Ok(name) => {
                let key = (dir, name.to_lowercase());
                let own = usize::from(name.to_lowercase() == current.to_lowercase());
                if existing.get(&key).copied().unwrap_or(0) > own {
                    ("conflict", "Name already in use")
                } else if targets[&key] > 1 {
                    ("conflict", "Same proposed name")
                } else {
                    ("changed", "Name differs")
                }
            }
        };
        json!({
            "copyId": f.copy_id,
            "season": f.season_number,
            "episodes": f.episode_numbers,
            "edition": f.edition_marked.then_some(&f.edition_label),
            "owner": if row.native { "Native" } else if row.managed { "Manager" } else { "Unknown" },
            "current": current,
            "proposed": result.ok(),
            "status": status,
            "reason": reason,
        })
    }).collect()
}

/// Compare a single title's catalog filenames with its saved local rule or the detailed
/// preset. Checks the first 2,000 physical files. A partial check cannot clear conflicts.
#[utoipa::path(get, path = "/api/v1/titles/{id}/rename-preview", tag = "policy",
    params(("id" = String, Path, description = "movie-{tmdb}, show-{tmdb} or title-{local id}")),
    responses((status = 200, description = "Rule source, checked count, partial flag and one row per file with basenames, ownership and collision status", body = Object),
        (status = 400, body = ProblemDoc), (status = 401, body = ProblemDoc),
        (status = 404, body = ProblemDoc), (status = 429, body = ProblemDoc)))]
pub(super) async fn preview(
    State(state): State<AppState>,
    ApiPath(id): ApiPath<String>,
) -> Result<Response, AppError> {
    let Ok(Ok(_turn)) =
        tokio::time::timeout(PREVIEW_TURN, state.pages.naming.previews.acquire()).await
    else {
        return Ok(busy());
    };
    let missing = || AppError::not_found("Title not found in the library.");
    let (media, n) = id.split_once('-').ok_or_else(missing)?;
    let number = n
        .parse::<i64>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(missing)?;
    let title_id = match media {
        "title" => number,
        "movie" | "show" => {
            let rows = store::title_links(&state.pool, &[number], &[]).await?;
            let mut hits = rows
                .iter()
                .filter(|r| r.kind == media && r.tmdb_id == Some(number));
            let title = hits.next().ok_or_else(missing)?;
            if hits.next().is_some() {
                return Err(AppError::bad_request("Multiple matching titles."));
            }
            title.id
        }
        _ => return Err(missing()),
    };
    let title = store::title(&state.pool, title_id)
        .await?
        .ok_or_else(missing)?;
    let kind = match title.kind.as_str() {
        "movie" => NameKind::MovieFile,
        "show" => NameKind::EpisodeFile,
        _ => return Err(missing()),
    };
    let latest = saved::latest(&state.pool).await.map_err(save_failed)?;
    let saved = latest
        .as_ref()
        .and_then(|s| s.model.naming.iter().find(|c| c.kind == kind));
    let template = saved.map_or_else(|| convention::PRESETS[0].template(kind), |c| &c.template);
    let colon = saved.map_or(Colon::Smart, |c| c.colon);
    let mut files = store::title_file_inventory(&state.pool, title_id, PASS + 1).await?;
    let mut scanned = if files.len() <= super::PART {
        store::scanned_files_of_title(&state.pool, title_id, PASS + 1 - files.len() as i64).await?
    } else {
        Vec::new()
    };
    let partial = files.len() + scanned.len() > super::PART;
    files.truncate(super::PART);
    scanned.truncate(super::PART - files.len());
    let mut rows = items(&files, &scanned, kind, template, colon, partial);
    rows.extend(scanned.iter().map(|row| {
        json!({
            "copyId": null,
            "untrackedId": row.id,
            "season": null,
            "episodes": [],
            "edition": row.edition,
            "owner": "Untracked",
            "current": last_segment(&row.path),
            "proposed": null,
            "status": "skipped",
            "reason": "No manager tracks this file",
        })
    }));
    Ok(Json(json!({
        "source": if saved.is_some() { "saved" } else { "detailed" },
        "partial": partial,
        "checked": rows.len(),
        "items": rows,
    }))
    .into_response())
}
