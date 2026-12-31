use super::*;
use singularr_sdk::numbers::{Source, at_tmdb};

/// A PMS that omits GUIDs on allLeaves requires a separate HTTP read for each candidate.
const MAX_UNIDENTIFIED_DETAILS_PER_SHOW: usize = 8;

fn rows<'a>(plex: &Plex, body: &'a Value, field: &str) -> Result<&'a [Value], EngineError> {
    let container = &body["MediaContainer"];
    if let Some(rows) = container[field].as_array() {
        return Ok(rows);
    }
    if int(container, "size") == Some(0) && container[field].is_null() {
        return Ok(&[]);
    }
    Err(plex.incomplete())
}

pub(super) fn flag(row: &Value, field: &str) -> Option<bool> {
    row[field].as_bool().or_else(|| match int(row, field) {
        Some(0) => Some(false),
        Some(1) => Some(true),
        _ => None,
    })
}

pub(super) fn native_order(item: &Value) -> Option<(i64, i64)> {
    let season = int(item, "parentIndex")?;
    let episode = int(item, "index")?;
    (season >= 0 && episode > 0).then_some((season, episode))
}

fn show_guid(item: &Value, expected: i64) -> Option<bool> {
    let (provider, expected) = match Source::of(expected) {
        Source::Tmdb(id) => ("tmdb://", id),
        Source::Tvdb(id) => ("tvdb://", id),
        Source::Tvmaze(_) => return None,
    };
    let mut ids = list(item, "Guid")
        .iter()
        .filter_map(|g| g["id"].as_str()?.strip_prefix(provider));
    let first: i64 = ids.next()?.parse().ok()?;
    (first > 0 && ids.all(|id| id.parse::<i64>().ok() == Some(first))).then_some(first == expected)
}

/// None means the checked metadata contains no comparable episode GUID. Matching one
/// provider cannot outweigh a contradictory ID from another known provider.
fn episode_guids(item: &Value, expected: EpisodeIdentity) -> Option<bool> {
    let mut matched = false;
    for guid in list(item, "Guid").iter().filter_map(|g| g["id"].as_str()) {
        let Some((provider, id)) = guid.split_once("://") else {
            continue;
        };
        let wanted = match provider {
            "tmdb" => expected.tmdb_episode_id.and_then(at_tmdb),
            "tvdb" => expected.tvdb_episode_id,
            _ => None,
        };
        if let Some(wanted) = wanted {
            if id.parse::<i64>().ok() != Some(wanted) {
                return Some(false);
            }
            matched = true;
        }
    }
    matched.then_some(true)
}

impl Plex {
    fn incomplete(&self) -> EngineError {
        EngineError::Decode {
            engine: self.id.clone(),
            what: "episode availability",
            message: "The server returned incomplete library evidence.".into(),
        }
    }

    /// A complete filtered list. PMS may impose a smaller page than requested.
    async fn matching_metadata<T: PartialEq>(
        &self,
        path: &str,
        select: impl Fn(&Value) -> Option<T> + Sync,
    ) -> Result<std::collections::BTreeMap<String, T>, EngineError> {
        let mut keys = std::collections::BTreeMap::new();
        let mut start = 0_i64;
        let separator = if path.contains('?') { '&' } else { '?' };
        for _ in 0..MAX_PAGES {
            let body = self.get("episode availability", &format!("{path}{separator}X-Plex-Container-Start={start}&X-Plex-Container-Size={PAGE}")).await?;
            let container = &body["MediaContainer"];
            let batch = rows(self, &body, "Metadata")?;
            if int(container, "offset").is_some_and(|offset| offset != start)
                || int(container, "size").is_some_and(|n| n != batch.len() as i64)
            {
                return Err(self.incomplete());
            }
            for (item, selected) in batch.iter().filter_map(|item| Some((item, select(item)?))) {
                let id = text(item, "ratingKey")
                    .filter(|id| is_key(id))
                    .ok_or_else(|| self.incomplete())?;
                if keys.get(&id).is_some_and(|prior| prior != &selected) {
                    return Err(self.incomplete());
                }
                keys.insert(id, selected);
            }
            start += batch.len() as i64;
            if int(container, "totalSize").map_or(batch.len() < PAGE, |total| start >= total) {
                return Ok(keys);
            }
            if batch.is_empty() {
                return Err(self.incomplete());
            }
        }
        Err(self.incomplete())
    }

    pub(super) async fn available_episode(
        &self,
        identity: EpisodeIdentity,
    ) -> Result<bool, EngineError> {
        if !identity.valid() {
            return Err(self.incomplete());
        }
        let EpisodeIdentity {
            tmdb_id: tmdb,
            season,
            episode,
            ..
        } = identity;
        let libraries = self.get("sections", "/library/sections").await?;
        let mut incomplete = false;
        let mut unidentified_show = false;
        for library in rows(self, &libraries, "Directory")?
            .iter()
            .filter(|s| s["type"] == "show")
        {
            let library = text(library, "key")
                .filter(|id| is_key(id))
                .ok_or_else(|| self.incomplete())?;
            let path = format!("/library/sections/{library}/all?includeGuids=1&type={TYPE_SHOW}");
            let shows = self
                .matching_metadata(&path, |item| {
                    if item["type"] != "show" {
                        return None;
                    }
                    match show_guid(item, tmdb) {
                        Some(false) => None,
                        comparable => Some(comparable.is_some()),
                    }
                })
                .await?;
            for (show, identified) in shows {
                if !identified {
                    unidentified_show = true;
                    continue;
                }
                let path = format!("/library/metadata/{show}/allLeaves?includeGuids=1");
                let requested_order = Some((i64::from(season), i64::from(episode)));
                let episodes = self
                    .matching_metadata(&path, |row| {
                        if row["type"] != "episode"
                            || text(row, "grandparentRatingKey").as_deref() != Some(show.as_str())
                        {
                            return None;
                        }
                        let order = native_order(row);
                        match episode_guids(row, identity) {
                            Some(true) => Some((true, order)),
                            None => Some((false, order)),
                            Some(false) => None,
                        }
                    })
                    .await?;
                // Prefer leaves with affirmative episode IDs. Older PMS responses may
                // supply GUIDs only on the individual episode, which we always re-read.
                let mut episodes: Vec<_> = episodes.into_iter().collect();
                episodes.sort_by_key(|(_, (identified, order))| {
                    (!identified, *order != requested_order)
                });
                let mut fallback_reads = 0;
                for (key, (identified, order)) in episodes {
                    let Some(order) = order else {
                        incomplete = true;
                        continue;
                    };
                    if !identified {
                        if fallback_reads == MAX_UNIDENTIFIED_DETAILS_PER_SHOW {
                            incomplete = true;
                            break;
                        }
                        fallback_reads += 1;
                    }
                    let body = self
                        .get(
                            "episode media",
                            &format!(
                                "/library/metadata/{key}?checkFileAvailability=1&includeGuids=1"
                            ),
                        )
                        .await?;
                    let [item] = rows(self, &body, "Metadata")? else {
                        return Err(self.incomplete());
                    };
                    if text(item, "ratingKey").as_deref() != Some(key.as_str())
                        || item["type"] != "episode"
                        || text(item, "grandparentRatingKey").as_deref() != Some(show.as_str())
                        || native_order(item) != Some(order)
                    {
                        return Err(self.incomplete());
                    }
                    match episode_guids(item, identity) {
                        Some(true) => {}
                        Some(false) => {
                            incomplete |= identified;
                            continue;
                        }
                        None => {
                            incomplete = true;
                            continue;
                        }
                    }
                    if list(item, "Media").iter().any(|media| {
                        let parts = list(media, "Part");
                        !parts.is_empty()
                            && parts.iter().all(|p| {
                                match (flag(p, "exists"), flag(p, "accessible")) {
                                    (Some(false), _) | (_, Some(false)) => false,
                                    (Some(true), Some(true))
                                        if int(p, "size").is_some_and(|n| n > 0)
                                            && text(p, "key").is_some_and(|k| {
                                                k.starts_with("/library/parts/")
                                            }) =>
                                    {
                                        true
                                    }
                                    _ => {
                                        incomplete = true;
                                        false
                                    }
                                }
                            })
                    }) {
                        return Ok(true);
                    }
                }
            }
        }
        if incomplete || unidentified_show {
            Err(self.incomplete())
        } else {
            Ok(false)
        }
    }
}
