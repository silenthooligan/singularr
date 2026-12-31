//! Prepare one queued Sonarr file, and verify one imported episode using native identities.

use super::service::AcquireError;
use crate::catalog::model::TitleKind;
use crate::engines::service::EngineSet;
use crate::engines::{
    EngineError, EpisodeIdentity, ImportFile, ImportMode, LibraryEngine, ManagerEpisode,
    QueueEntry, arr,
};
use chrono::{DateTime, Utc};
use std::collections::BTreeMap;

#[cfg(test)]
mod tests;

#[derive(Clone, Debug, PartialEq)]
pub struct EpisodeCandidate {
    pub manager: String,
    pub manager_name: String,
    pub download_id: String,
    pub display_name: String,
    pub series_id: i64,
    pub episode_id: i64,
    pub file: ImportFile,
    pub mode: ImportMode,
}

fn unique_episode(
    rows: &[ManagerEpisode],
    series: i64,
    identity: EpisodeIdentity,
) -> Option<&ManagerEpisode> {
    let tvdb = identity.tvdb_episode_id?;
    let mut matching = rows.iter().filter(|row| row.tvdb_id == Some(tvdb));
    let row = matching.next()?;
    (matching.next().is_none()
        && row.series_id == Some(series)
        && row.season >= 0
        && row.number > 0
        && row.id > 0
        && rows.iter().filter(|other| other.id == row.id).count() == 1)
        .then_some(row)
}

fn exact_file(
    offer: Vec<ImportFile>,
    entry: &QueueEntry,
    series: i64,
    row: &ManagerEpisode,
) -> Option<ImportFile> {
    // A download-scoped offer must not identify another download or series. A separate
    // neighboring file is fine; conflicting mappings of the very same path are not.
    if offer.iter().any(|f| {
        f.download_id
            .as_deref()
            .is_some_and(|id| id != entry.download_id_as_written)
            || f.title_id.is_some_and(|id| id != series)
    }) {
        return None;
    }
    let mut mentions = offer.iter().filter(|f| f.episode_ids.contains(&row.id));
    let file = mentions.next()?;
    let name = file.path.rsplit(['/', '\\']).next()?;
    if mentions.next().is_some()
        || offer.iter().filter(|f| f.path == file.path).count() != 1
        || file.title_id != Some(series)
        || file.season != Some(row.season)
        || file.episode_ids.as_slice() != [row.id]
        || file.download_id.as_deref() != Some(entry.download_id_as_written.as_str())
        || file.size.unwrap_or(0) <= 0
        || !crate::catalog::scan::is_movie_file(name)
        || !file.rejections.is_empty()
        || file.quality.as_ref()?.get("quality")?.get("id")?.as_i64()? <= 0
        || file
            .release_type
            .as_deref()
            .is_some_and(|ty| ty != "singleEpisode")
    {
        return None;
    }
    Some(file.clone())
}

async fn on_manager(
    engine: &dyn LibraryEngine,
    identity: EpisodeIdentity,
    wanted_download: Option<&str>,
) -> Result<Vec<EpisodeCandidate>, EngineError> {
    let mut found = Vec::new();
    if !identity.valid()
        || identity.tvdb_episode_id.is_none()
        || engine.engine().kind != TitleKind::Show
    {
        return Ok(found);
    }
    let ids = engine.series_for_tmdb(identity.tmdb_id).await?;
    let [series] = ids.as_slice() else {
        return Ok(found);
    };
    // The same episode can belong to another season in Sonarr's episode order.
    let rows = engine.episodes(*series, None).await?;
    let Some(row) = unique_episode(&rows, *series, identity) else {
        return Ok(found);
    };
    if *series <= 0 || row.has_file || row.file_id.is_some() {
        return Ok(found);
    }
    let entries = engine.episode_queue().await?;
    let mut by_download: BTreeMap<String, Vec<QueueEntry>> = BTreeMap::new();
    for entry in entries {
        by_download
            .entry(entry.download_id.clone())
            .or_default()
            .push(entry);
    }
    for group in by_download.values() {
        let [entry] = group.as_slice() else {
            continue;
        };
        if entry.engine_title_id != Some(*series)
            || entry.episode_id != Some(row.id)
            || entry.status.as_deref() != Some("completed")
            || !matches!(
                entry.tracked_state.as_deref(),
                Some("importPending" | "importBlocked")
            )
            || entry.queue_id <= 0
            || entry.download_id_as_written.is_empty()
            || wanted_download.is_some_and(|id| id != entry.download_id_as_written)
        {
            continue;
        }
        let offer = engine
            .episode_import_offer(&entry.download_id_as_written, row)
            .await?;
        if let Some(file) = exact_file(offer, entry, *series, row) {
            found.push(EpisodeCandidate {
                manager: engine.engine().id.clone(),
                manager_name: engine.engine().id.clone(),
                display_name: entry.title.clone(),
                download_id: entry.download_id_as_written.clone(),
                series_id: *series,
                episode_id: row.id,
                file,
                mode: arr::import_mode(entry),
            });
        }
    }
    Ok(found)
}

fn upstream(error: EngineError) -> AcquireError {
    tracing::warn!(%error, "Sonarr could not verify an episode import");
    AcquireError::Upstream("Sonarr could not verify the episode import.".into())
}

pub async fn candidates(
    engines: &EngineSet,
    identity: EpisodeIdentity,
) -> Result<Vec<EpisodeCandidate>, AcquireError> {
    let mut found = Vec::new();
    for engine in &engines.arrs {
        found.extend(
            on_manager(engine.as_ref(), identity, None)
                .await
                .map_err(upstream)?,
        );
    }
    Ok(found)
}

pub async fn candidate(
    engines: &EngineSet,
    manager: &str,
    download_id: &str,
    identity: EpisodeIdentity,
) -> Result<Option<EpisodeCandidate>, AcquireError> {
    let Some(engine) = engines.arr(manager) else {
        return Ok(None);
    };
    let mut found = on_manager(engine.as_ref(), identity, Some(download_id))
        .await
        .map_err(upstream)?;
    Ok(found.pop())
}

#[derive(Clone, Copy, Debug)]
pub struct NativeEpisode {
    pub identity: EpisodeIdentity,
    pub series_id: i64,
    pub episode_id: i64,
}

/// The held file must belong to this exact episode and its native import event must
/// identify the selected download and source file.
pub async fn imported(
    engine: &dyn LibraryEngine,
    scope: NativeEpisode,
    since: DateTime<Utc>,
    download_id: &str,
    source_path: &str,
) -> Result<Option<String>, EngineError> {
    let NativeEpisode {
        identity,
        series_id: series,
        episode_id,
    } = scope;
    if !identity.valid()
        || identity.tvdb_episode_id.is_none()
        || series <= 0
        || episode_id <= 0
        || engine.engine().kind != TitleKind::Show
        || engine.series_for_tmdb(identity.tmdb_id).await? != [series]
    {
        return Ok(None);
    }
    let rows = engine.episodes(series, None).await?;
    let Some(row) = unique_episode(&rows, series, identity) else {
        return Ok(None);
    };
    let Some(file_id) = row
        .file_id
        .filter(|id| *id > 0 && row.id == episode_id && row.has_file)
    else {
        return Ok(None);
    };
    if rows.iter().filter(|r| r.file_id == Some(file_id)).count() != 1 {
        return Ok(None);
    }
    let Some(records) = engine.file_records(series).await? else {
        return Ok(None);
    };
    let mut files = records.iter().filter(|f| f["id"].as_i64() == Some(file_id));
    let Some(file) = files.next() else {
        return Ok(None);
    };
    // Stock Sonarr serializes these UTC timestamps to whole seconds. Compare the
    // timestamps at their common precision, after matching the native identities.
    let sent_second = since.timestamp();
    let added = file["dateAdded"]
        .as_str()
        .and_then(|date| date.parse::<DateTime<Utc>>().ok());
    if files.next().is_some()
        || file["seriesId"].as_i64() != Some(series)
        || file["seasonNumber"].as_i64() != Some(i64::from(row.season))
        || added.is_none_or(|at| at.timestamp() < sent_second)
        || file["size"].as_i64().unwrap_or(0) <= 0
    {
        return Ok(None);
    }
    let history = engine
        .episode_import_history(episode_id, download_id)
        .await?;
    if !history.iter().any(|h| {
        let data = &h["data"];
        let native_file = data.get("fileId").or_else(|| data.get("FileId"));
        let dropped = data.get("droppedPath").or_else(|| data.get("DroppedPath"));
        h["eventType"] == "downloadFolderImported"
            && h["downloadId"] == download_id
            && h["seriesId"].as_i64() == Some(series)
            && h["episodeId"].as_i64() == Some(episode_id)
            && h["date"]
                .as_str()
                .and_then(|s| s.parse::<DateTime<Utc>>().ok())
                .is_some_and(|at| at.timestamp() >= sent_second)
            && native_file.and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse().ok()))
                == Some(file_id)
            && dropped.and_then(|v| v.as_str()) == Some(source_path)
    }) {
        return Ok(None);
    }
    Ok(file["relativePath"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string))
}
