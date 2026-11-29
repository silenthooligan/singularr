use super::*;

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

fn flag(row: &Value, field: &str) -> Option<bool> {
    row[field].as_bool().or_else(|| match int(row, field) {
        Some(0) => Some(false),
        Some(1) => Some(true),
        _ => None,
    })
}

fn exact_episode(item: &Value, series: &str, season: i32, episode: i32) -> bool {
    item["type"] == "episode"
        && text(item, "grandparentRatingKey").as_deref() == Some(series)
        && int(item, "parentIndex") == Some(i64::from(season))
        && int(item, "index") == Some(i64::from(episode))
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
    async fn matching_metadata(
        &self,
        path: &str,
        matches: impl Fn(&Value) -> bool + Sync,
    ) -> Result<Vec<String>, EngineError> {
        let mut keys = Vec::new();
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
            for item in batch.iter().filter(|item| matches(item)) {
                let id = text(item, "ratingKey")
                    .filter(|id| is_key(id))
                    .ok_or_else(|| self.incomplete())?;
                if !keys.contains(&id) {
                    keys.push(id);
                }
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
        tmdb: i64,
        season: i32,
        episode: i32,
    ) -> Result<bool, EngineError> {
        if tmdb <= 0 || season < 0 || episode <= 0 {
            return Ok(false);
        }
        let libraries = self.get("sections", "/library/sections").await?;
        let guid = format!("tmdb://{tmdb}");
        let mut incomplete = false;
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
                    let mut ids = list(item, "Guid")
                        .iter()
                        .filter_map(|g| g["id"].as_str())
                        .filter(|s| s.starts_with("tmdb://"));
                    item["type"] == "show"
                        && ids.next() == Some(guid.as_str())
                        && ids.all(|id| id == guid)
                })
                .await?;
            for show in shows {
                let path = format!("/library/metadata/{show}/allLeaves");
                let episodes = self
                    .matching_metadata(&path, |row| exact_episode(row, &show, season, episode))
                    .await?;
                for key in episodes {
                    let body = self
                        .get(
                            "episode media",
                            &format!("/library/metadata/{key}?checkFileAvailability=1"),
                        )
                        .await?;
                    let [item] = rows(self, &body, "Metadata")? else {
                        return Err(self.incomplete());
                    };
                    if text(item, "ratingKey").as_deref() != Some(key.as_str())
                        || !exact_episode(item, &show, season, episode)
                    {
                        return Err(self.incomplete());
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
        if incomplete {
            Err(self.incomplete())
        } else {
            Ok(false)
        }
    }
}
