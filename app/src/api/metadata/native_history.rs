//! The lines of a title's history that stand for its Native grabs and imports (GitHub #20), each
//! with the library setup it used as the grab and the import recorded it.

use super::HISTORY_MAX;
use crate::api::state::AppState;
use crate::catalog::model::TitleKind;
use crate::core::error::AppResult;
use crate::metadata::record::{EpisodeRef, HistoryItem, NativeUse};
use std::collections::{HashMap, HashSet};

/// The library since a grab or an import used it, in words: archived, or changed to a later
/// revision. None while it is as used.
fn library_since(revision: i64, current: Option<i64>, archived: bool) -> Option<String> {
    if archived {
        return Some(crate::import::ARCHIVED.to_string());
    }
    current
        .filter(|now| *now > revision)
        .map(|now| format!("Library changed: revision {now} now"))
}

/// The first episode a grab or an import is for.
fn first_episode(season: Option<i32>, episodes: &[i32]) -> Option<EpisodeRef> {
    Some(EpisodeRef {
        season: season?,
        number: *episodes.first()?,
    })
}

/// A title's Native grabs and imports as lines of its history (GitHub #20), each with the library
/// setup it used as the grab and the import recorded it: the library and its name at that
/// revision, the revision, the quality profile and where it goes; with the library since, and Use
/// current settings on an import held under an earlier revision. Also the downloads the grabs
/// name: their lines stand for the journal's of the same downloads.
pub(super) async fn native_history(
    state: &AppState,
    kind: TitleKind,
    tmdb: i64,
) -> AppResult<(Vec<HistoryItem>, HashSet<(String, String)>)> {
    let pool = &state.pool;
    let limit = i64::from(HISTORY_MAX);
    let grabs = crate::acquire::grabs::store::of_title(pool, kind.as_str(), tmdb, limit).await?;
    let imports = crate::import::store::of_title(pool, kind.as_str(), tmdb, limit).await?;
    if grabs.is_empty() && imports.is_empty() {
        return Ok((Vec::new(), HashSet::new()));
    }
    let imports = crate::import::views(pool, &imports).await?;
    let used: Vec<(String, i64)> = grabs
        .iter()
        .map(|g| (g.library_id.clone(), g.library_revision))
        .collect();
    let since = crate::import::store::libraries(pool, &used).await?;
    // Each library's folders at each revision used.
    let mut folders: HashMap<(String, i64), Vec<String>> = HashMap::new();
    let mut conn = pool.acquire().await?;
    for key in used.into_iter().chain(
        imports
            .iter()
            .map(|i| (i.library.id.clone(), i.library.revision)),
    ) {
        if folders.contains_key(&key) {
            continue;
        }
        let at = crate::catalog::defined::at(&mut conn, &key.0, key.1).await?;
        let paths: Vec<String> = at
            .map(|l| {
                l.definition
                    .destinations
                    .iter()
                    .map(crate::import::destination_path)
                    .collect()
            })
            .unwrap_or_default();
        folders.insert(key, paths);
    }
    drop(conn);
    let active = state.policy.current();
    let profile = |id: &str| {
        active
            .policy
            .lane(id)
            .map_or_else(|| id.to_string(), |l| l.label.clone())
    };
    let mut lines = Vec::with_capacity(grabs.len() + imports.len());
    for g in &grabs {
        let now = since
            .iter()
            .find(|l| l.id == g.library_id && l.revision == g.library_revision);
        let current = now.and_then(|l| l.current);
        let archived = now.and_then(|l| l.archived).unwrap_or(false);
        let event = match g.state.as_str() {
            "failed" => "failed",
            "cancelled" => "canceled",
            "sent" | "confirmed" => "grabbed",
            "unknown" => "unconfirmed",
            _ => "pending",
        };
        lines.push(HistoryItem {
            at: g.created_at,
            event: event.to_string(),
            episode: first_episode(g.season, &g.episodes),
            quality: None,
            from: None,
            group: None,
            source: None,
            detail: Some(g.release.clone()),
            native: Some(NativeUse {
                kind: "grab".to_string(),
                id: g.act_id,
                library: g.library_id.clone(),
                library_name: g.library_name.clone(),
                revision: g.library_revision,
                current,
                profile: profile(&g.profile),
                destination: folders
                    .get(&(g.library_id.clone(), g.library_revision))
                    .cloned()
                    .unwrap_or_default(),
                changed: library_since(g.library_revision, current, archived),
                actions: Vec::new(),
            }),
        });
    }
    for i in &imports {
        let mut destination: Vec<String> = Vec::new();
        for f in i
            .files
            .iter()
            .filter(|f| !matches!(f.state.as_str(), "skipped" | "not_needed"))
        {
            if let Some(path) = f.destination.as_deref() {
                let folder = path.rsplit_once('/').map_or(path, |(dir, _)| dir);
                if !destination.iter().any(|d| d == folder) {
                    destination.push(folder.to_string());
                }
            }
        }
        if destination.is_empty() {
            destination = folders
                .get(&(i.library.id.clone(), i.library.revision))
                .cloned()
                .unwrap_or_default();
        }
        let l = &i.library;
        lines.push(HistoryItem {
            at: i.closed_at.unwrap_or(i.created_at),
            event: i.status.to_ascii_lowercase(),
            episode: first_episode(i.season, &i.episodes),
            quality: None,
            from: None,
            group: None,
            source: None,
            detail: Some(i.release.clone()),
            native: Some(NativeUse {
                kind: "import".to_string(),
                id: i.id,
                library: l.id.clone(),
                library_name: l.name.clone(),
                revision: l.revision,
                current: l.current,
                profile: profile(&i.profile),
                destination,
                changed: library_since(l.revision, l.current, l.archived),
                actions: i
                    .actions
                    .iter()
                    .filter(|a| *a == "use-current")
                    .cloned()
                    .collect(),
            }),
        });
    }
    let named = grabs
        .iter()
        .filter_map(|g| {
            Some((
                g.client.clone(),
                g.download_id.as_deref()?.to_ascii_lowercase(),
            ))
        })
        .collect();
    Ok((lines, named))
}
