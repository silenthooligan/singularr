//! The interactive search's releases and what a manual import offers.
use super::*;

/// A release as the interactive search answers it. Read leniently: a field of an unexpected
/// shape is no value.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RawRelease {
    #[serde(default)]
    pub(super) indexer_flags: Value,
    #[serde(default, deserialize_with = "lenient")]
    pub(super) info_hash: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub(super) guid: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub(super) indexer_id: Option<i64>,
    #[serde(default, deserialize_with = "lenient")]
    pub(super) indexer: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub(super) title: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub(super) protocol: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub(super) quality: Option<RawQuality>,
    #[serde(default, deserialize_with = "lenient")]
    pub(super) size: Option<i64>,
    #[serde(default, deserialize_with = "lenient")]
    pub(super) age: Option<i64>,
    #[serde(default, deserialize_with = "lenient")]
    pub(super) publish_date: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub(super) seeders: Option<i64>,
    #[serde(default, deserialize_with = "lenient")]
    pub(super) leechers: Option<i64>,
    #[serde(default, deserialize_with = "lenient")]
    pub(super) grabs: Option<i64>,
    #[serde(default, deserialize_with = "lenient")]
    pub(super) languages: Option<Vec<Named>>,
    #[serde(default, deserialize_with = "lenient")]
    pub(super) release_group: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub(super) edition: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub(super) season_number: Option<i32>,
    #[serde(default, deserialize_with = "lenient")]
    pub(super) mapped_season_number: Option<i32>,
    #[serde(default, deserialize_with = "lenient")]
    pub(super) episode_numbers: Option<Vec<i32>>,
    #[serde(default, deserialize_with = "lenient")]
    pub(super) mapped_episode_numbers: Option<Vec<i32>>,
    #[serde(default, deserialize_with = "lenient")]
    pub(super) full_season: Option<bool>,
    #[serde(default, deserialize_with = "lenient")]
    pub(super) custom_formats: Option<Vec<Named>>,
    #[serde(default, deserialize_with = "lenient")]
    pub(super) custom_format_score: Option<i32>,
    #[serde(default, deserialize_with = "lenient")]
    pub(super) approved: Option<bool>,
    #[serde(default, deserialize_with = "lenient")]
    pub(super) rejections: Option<Vec<Value>>,
    #[serde(default, deserialize_with = "lenient")]
    pub(super) temporarily_rejected: Option<bool>,
}

/// The words of a manager's rejections: each a text, or an object with its `reason`.
pub(super) fn rejection_words(list: Option<Vec<Value>>) -> Vec<String> {
    list.unwrap_or_default()
        .into_iter()
        .filter_map(|r| match r {
            Value::String(s) => text(Some(s)),
            other => text(
                other
                    .get("reason")
                    .and_then(Value::as_str)
                    .map(str::to_string),
            ),
        })
        .collect()
}

/// Decode the manager's bitmask or list of enum names at the connector boundary.
/// Keep malformed or unreported evidence unknown, including for negated rules.
pub(super) fn reported_flags(app: App, raw: &Value) -> Option<Vec<String>> {
    let flags = tables::indexer_flags(app);
    let bits = match raw {
        Value::Number(n) => {
            let bits = n.as_u64()?;
            // Match the all-or-unknown treatment of a list containing an
            // unfamiliar name. Truncating could satisfy a negated rule.
            let known = flags
                .iter()
                .fold(0_u64, |mask, (bit, _)| mask | *bit as u64);
            if bits & !known != 0 {
                return None;
            }
            bits
        }
        Value::Array(names) => {
            let mut bits = 0;
            for name in names {
                let name = name.as_str()?;
                let name = name.strip_prefix("G_").unwrap_or(name).replace('_', " ");
                let (bit, _) = flags
                    .iter()
                    .find(|(_, label)| label.eq_ignore_ascii_case(&name))?;
                bits |= *bit as u64;
            }
            bits
        }
        _ => return None,
    };
    Some(
        flags
            .iter()
            .filter(|(bit, _)| bits & *bit as u64 != 0)
            .map(|(_, label)| (*label).to_owned())
            .collect(),
    )
}

/// The releases of an interactive search's answer, each with the manager's word. A release
/// without a guid, an indexer or a name cannot be grabbed and is left out.
pub fn found_releases(answer: &[u8], app: App) -> Result<Vec<FoundRelease>, serde_json::Error> {
    let raw: Vec<RawRelease> = serde_json::from_slice(answer)?;
    Ok(raw
        .into_iter()
        .filter_map(|row| found_release(row, app))
        .collect())
}

/// A release with a guid, an indexer and a name; one without any of them cannot be grabbed and
/// is left out.
pub(super) fn found_release(raw: RawRelease, app: App) -> Option<FoundRelease> {
    let guid = text(raw.guid)?;
    let indexer_id = raw.indexer_id.filter(|n| *n > 0)?;
    let name = text(raw.title)?;
    let mapped_episodes = raw.mapped_episode_numbers.filter(|n| !n.is_empty());
    // Even within one season, scene episode numbers may differ from the mapped numbers.
    // A partial mapping is evidence for only the axis it actually supplies.
    let (season, episodes) = if raw.mapped_season_number.is_some() || mapped_episodes.is_some() {
        (
            raw.mapped_season_number,
            mapped_episodes.unwrap_or_default(),
        )
    } else {
        (raw.season_number, raw.episode_numbers.unwrap_or_default())
    };
    Some(FoundRelease {
        indexer_flags: reported_flags(app, &raw.indexer_flags),
        info_hash: text(raw.info_hash),
        guid,
        indexer_id,
        indexer: text(raw.indexer),
        name,
        protocol: text(raw.protocol),
        quality: quality_name(raw.quality),
        size: raw.size.filter(|n| *n > 0),
        age_days: raw.age.filter(|n| *n >= 0),
        published: date(&raw.publish_date),
        seeders: raw.seeders,
        leechers: raw.leechers,
        grabs: raw.grabs,
        languages: names(raw.languages.unwrap_or_default()),
        group: text(raw.release_group),
        edition: text(raw.edition),
        season,
        episodes,
        full_season: raw.full_season.unwrap_or(false),
        formats: names(raw.custom_formats.unwrap_or_default()),
        score: raw.custom_format_score,
        approved: raw.approved.unwrap_or(false),
        rejections: rejection_words(raw.rejections),
        temporarily_rejected: raw.temporarily_rejected.unwrap_or(false),
    })
}

/// A record that is named by its id alone, here.
#[derive(Deserialize)]
pub(super) struct RawId {
    pub(super) id: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ImportEpisode {
    pub(super) id: i64,
    pub(super) series_id: Option<i64>,
    pub(super) season_number: Option<i32>,
    pub(super) episode_number: Option<i32>,
    pub(super) tvdb_id: Option<i64>,
}

/// One file a manual import offers, as the manager writes it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RawImport {
    #[serde(default, deserialize_with = "lenient")]
    pub(super) path: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub(super) size: Option<i64>,
    #[serde(default, deserialize_with = "lenient")]
    pub(super) movie: Option<RawId>,
    #[serde(default, deserialize_with = "lenient")]
    pub(super) series: Option<RawId>,
    #[serde(default, deserialize_with = "lenient")]
    pub(super) season_number: Option<i32>,
    #[serde(default, deserialize_with = "lenient")]
    pub(super) episodes: Option<Vec<ImportEpisode>>,
    #[serde(default)]
    pub(super) quality: Option<Value>,
    #[serde(default)]
    pub(super) languages: Option<Value>,
    #[serde(default, deserialize_with = "lenient")]
    pub(super) release_group: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub(super) download_id: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub(super) indexer_flags: Option<i64>,
    #[serde(default, deserialize_with = "lenient")]
    pub(super) release_type: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub(super) rejections: Option<Vec<Value>>,
}

pub(super) fn import_file(raw: RawImport) -> Option<ImportFile> {
    let series = raw.series.as_ref().map(|s| s.id);
    let episodes = raw.episodes.unwrap_or_default();
    // A malformed multi-episode mapping must never be narrowed to one good id.
    let episode_ids = if raw.movie.is_none()
        && episodes.iter().all(|e| {
            e.id > 0
                && e.series_id.is_none_or(|id| Some(id) == series)
                && e.season_number
                    .is_none_or(|s| raw.season_number.is_none_or(|season| s == season))
        }) {
        episodes.into_iter().map(|e| e.id).collect()
    } else {
        Vec::new()
    };
    Some(ImportFile {
        path: text(raw.path)?,
        size: raw.size.filter(|n| *n > 0),
        title_id: raw.movie.or(raw.series).map(|t| t.id).filter(|id| *id > 0),
        episode_ids,
        season: raw.season_number,
        quality: raw.quality.filter(Value::is_object),
        languages: raw
            .languages
            .filter(Value::is_array)
            .unwrap_or_else(|| json!([])),
        release_group: text(raw.release_group),
        download_id: text(raw.download_id),
        indexer_flags: raw.indexer_flags.filter(|n| *n >= 0).unwrap_or(0),
        release_type: text(raw.release_type),
        rejections: rejection_words(raw.rejections),
    })
}

/// A queue item as one download's entry: one without a download id names no download.
pub(super) fn queue_entry(raw: RawQueueItem) -> Option<QueueEntry> {
    let messages = queue_messages(&raw);
    let written = text(raw.download_id)?;
    Some(QueueEntry {
        queue_id: raw.id,
        engine_title_id: raw.movie_id.or(raw.series_id).filter(|id| *id > 0),
        episode_id: raw.episode_id,
        status: text(raw.status),
        download_id: written.to_ascii_uppercase(),
        download_id_as_written: written,
        title: raw.title.unwrap_or_default(),
        protocol: text(raw.protocol),
        download_client: text(raw.download_client),
        post_import_category: raw.download_client_has_post_import_category == Some(true),
        tracked_state: text(raw.tracked_download_state),
        messages,
    })
}
