//! The managers' records turned into the catalog's facts and the pages' entries.
use super::*;

// Conversions ------------------------------------------------------------------------------------

pub(super) fn text(v: Option<String>) -> Option<String> {
    v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// An arr timestamp. The arrs write `0001-01-01T00:00:00Z` for "never", which is no date.
pub(super) fn date(v: &Option<String>) -> Option<DateTime<Utc>> {
    let parsed = DateTime::parse_from_rfc3339(v.as_deref()?.trim()).ok()?;
    (parsed.year() > 1900).then(|| parsed.with_timezone(&Utc))
}

pub(super) fn names(list: Vec<Named>) -> Vec<String> {
    list.into_iter().filter_map(|n| text(n.name)).collect()
}

/// The remote address of a title's image of one kind: `poster` or `fanart`.
pub(super) fn image(images: &[RawImage], cover: &str) -> Option<String> {
    images
        .iter()
        .find(|i| {
            i.cover_type
                .as_deref()
                .is_some_and(|c| c.eq_ignore_ascii_case(cover))
        })
        .and_then(|i| text(i.remote_url.clone()))
}

pub(super) fn genres(list: Option<Vec<String>>) -> Vec<String> {
    list.unwrap_or_default()
        .into_iter()
        .filter_map(|g| text(Some(g)))
        .collect()
}

/// A rating on the 0 to 10 scale, to one decimal. 0 is "not rated".
pub(super) fn rating_value(rating: Option<RawRating>) -> Option<f64> {
    let value = rating?.value?;
    (value > 0.0 && value <= 10.0).then(|| (value * 10.0).round() / 10.0)
}

impl RawMovieRatings {
    pub(super) fn observations(&self, tmdb: Option<i64>, imdb: Option<&str>) -> Vec<RatingSource> {
        let tmdb = tmdb.filter(|id| *id > 0);
        let imdb = imdb.filter(|id| {
            id.strip_prefix("tt").is_some_and(|digits| {
                !digits.is_empty()
                    && digits.len() <= 12
                    && digits.bytes().all(|b| b.is_ascii_digit())
            })
        });
        [
            (
                "tmdb",
                &self.tmdb,
                tmdb.map(|id| format!("https://www.themoviedb.org/movie/{id}")),
            ),
            (
                "imdb",
                &self.imdb,
                imdb.map(|id| format!("https://www.imdb.com/title/{id}/")),
            ),
            (
                "trakt",
                &self.trakt,
                tmdb.map(|id| format!("https://trakt.tv/search/tmdb/{id}?id_type=movie")),
            ),
            ("metacritic", &self.metacritic, None),
            ("rtCritics", &self.rotten_tomatoes, None),
        ]
        .into_iter()
        .filter_map(|(source, raw, url)| {
            let raw = raw.as_ref()?;
            if raw.value == Some(0.0) && raw.votes.unwrap_or_default() <= 0 {
                return None;
            }
            RatingSource::new(source, "radarr", raw.value, raw.votes, url)
        })
        .collect()
    }
}

pub(super) fn tag_names(ids: &[i64], tags: &HashMap<i64, String>) -> Vec<String> {
    let mut names: Vec<String> = ids.iter().filter_map(|id| tags.get(id).cloned()).collect();
    names.sort();
    names
}

/// The episode title of a library file name: the part after `SxxEyy - ` and before the
/// first bracket.
pub(super) fn episode_name(file_name: &str) -> Option<String> {
    let mut parts = file_name.splitn(3, " - ");
    let (_, _, rest) = (parts.next()?, parts.next()?, parts.next()?);
    let name = rest.split('[').next()?.trim();
    let name = name
        .rsplit_once('.')
        .filter(|(_, ext)| ext.len() <= 4 && !ext.contains(' '))
        .map_or(name, |(n, _)| n);
    (!name.is_empty()).then(|| name.to_string())
}

pub(super) fn file_facts(raw: RawFile, app: App) -> FileFacts {
    let relative_path = text(raw.relative_path)
        .or_else(|| text(raw.path))
        .unwrap_or_default();
    let file_name = relative_path.rsplit(['/', '\\']).next().unwrap_or_default();
    let lib = parse_library_name(file_name);
    let scene_name = text(raw.scene_name);
    // The library name states season and episodes; a file that was never renamed falls
    // back to what the release parser reads from its scene name.
    let (season, episodes) = if lib.episodes.is_empty() {
        let parsed = singularr_core::release::parse(scene_name.as_deref().unwrap_or(file_name));
        (parsed.season, parsed.episodes)
    } else {
        (lib.season, lib.episodes)
    };
    let (quality, revision) = match raw.quality {
        Some(q) => (q.quality, q.revision),
        None => (None, None),
    };
    FileFacts {
        indexer_flags: reported_flags(app, &raw.indexer_flags),
        engine_file_id: raw.id,
        season_number: raw.season_number.or(season.map(i32::from)),
        episode_numbers: episodes.into_iter().map(i32::from).collect(),
        episode_name: raw.season_number.and_then(|_| episode_name(file_name)),
        relative_path,
        scene_name,
        original_path: text(raw.original_file_path),
        size_bytes: raw.size.unwrap_or(0),
        date_added: date(&raw.date_added),
        // A revision above 1 is what the arrs call a proper.
        arr_proper: revision.as_ref().and_then(|r| r.version).unwrap_or(1) > 1,
        arr_repack: revision.as_ref().and_then(|r| r.is_repack).unwrap_or(false),
        arr_quality: quality.and_then(|q| text(q.name)),
        arr_group: text(raw.release_group),
        arr_edition: if app == App::Radarr {
            Some(raw.edition.unwrap_or_default().trim().to_string())
        } else {
            None
        },
        arr_custom_formats: names(raw.custom_formats),
        arr_score: raw.custom_format_score,
        languages: names(raw.languages),
        recorded_languages: vec![],
        media_info: raw.media_info,
    }
}

/// What a queue item says of itself: each line of its status messages once (a message without
/// lines is its title), then its error.
pub(super) fn queue_messages(raw: &RawQueueItem) -> Vec<String> {
    let mut messages = Vec::new();
    for m in &raw.status_messages {
        let title = text(m.title.clone());
        if m.messages.is_empty() {
            messages.extend(title);
        } else {
            for line in &m.messages {
                let line = line.trim().to_string();
                if !line.is_empty() && !messages.contains(&line) {
                    messages.push(line);
                }
            }
        }
    }
    if let Some(e) = text(raw.error_message.clone())
        && !messages.contains(&e)
    {
        messages.push(e);
    }
    messages
}

pub(super) fn queue_item(raw: RawQueueItem) -> QueueItem {
    let messages = queue_messages(&raw);
    QueueItem {
        queue_id: raw.id,
        engine_title_id: raw.movie_id.or(raw.series_id).filter(|id| *id > 0),
        title: raw.title.unwrap_or_default(),
        download_id: text(raw.download_id).map(|id| id.to_ascii_uppercase()),
        status: text(raw.status),
        tracked_state: text(raw.tracked_download_state),
        tracked_status: text(raw.tracked_download_status),
        messages,
        indexer: text(raw.indexer),
    }
}

/// A day the arrs write as `2026-11-24` or as a timestamp.
pub(super) fn day(v: &Option<String>) -> Option<NaiveDate> {
    let t = v.as_deref()?.trim();
    NaiveDate::parse_from_str(t.get(..10)?, "%Y-%m-%d")
        .ok()
        .filter(|d| d.year() > 1900)
}

pub(super) fn quality_name(q: Option<RawQuality>) -> Option<String> {
    q.and_then(|q| q.quality).and_then(|q| text(q.name))
}

pub(super) fn episode_ref(e: &RawEpisode) -> Option<EpisodeRef> {
    Some(EpisodeRef {
        season: e.season_number?,
        number: e.episode_number?,
        title: text(e.title.clone()),
    })
}

pub(super) fn history_entry(raw: RawHistoryItem) -> Option<HistoryEntry> {
    let at = date(&raw.date)?;
    let data = raw.data.unwrap_or_default();
    // The details are text; a number is read as its digits.
    let field = |key: &str| match data.get(key) {
        Some(serde_json::Value::String(s)) => text(Some(s.clone())),
        Some(serde_json::Value::Number(n)) => Some(n.to_string()),
        _ => None,
    };
    Some(HistoryEntry {
        download_id: text(raw.download_id),
        release_guid: field("guid"),
        id: raw.id,
        engine_title_id: raw.movie_id.or(raw.series_id).filter(|id| *id > 0),
        episode: raw.episode.as_ref().and_then(episode_ref),
        event: raw.event_type.unwrap_or_default(),
        at,
        source_title: text(raw.source_title),
        quality: quality_name(raw.quality),
        group: field("releaseGroup"),
        size: field("size")
            .and_then(|s| s.parse::<i64>().ok())
            .filter(|n| *n > 0),
        indexer: field("indexer"),
        reason: field("reason").or_else(|| field("message")),
        imported_path: field("importedPath"),
        file_id: field("fileId")
            .and_then(|s| s.parse::<i64>().ok())
            .filter(|n| *n > 0),
        source_file: field("droppedPath")
            .and_then(|p| text(p.rsplit(['/', '\\']).next().map(str::to_string))),
    })
}

/// A movie's releases in the calendar's days: one entry per release that falls in them.
pub(super) fn movie_releases(
    m: &RawMovieDates,
    start: NaiveDate,
    end: NaiveDate,
) -> Vec<CalendarEntry> {
    [
        ("theaters", &m.in_cinemas),
        ("digital", &m.digital_release),
        ("physical", &m.physical_release),
    ]
    .into_iter()
    .filter_map(|(release, at)| {
        let d = day(at)?;
        (d >= start && d <= end).then_some(CalendarEntry {
            engine_title_id: m.id,
            episode: None,
            release: Some(release),
            date: d,
            airs_at: None,
            has_file: m.has_file,
            monitored: m.monitored,
        })
    })
    .collect()
}

/// When a movie came out for a home library: its release date, else the earlier of the
/// digital and the physical release, else the theaters.
pub(super) fn movie_released(m: &RawMovieDates) -> Option<DateTime<Utc>> {
    date(&m.release_date)
        .or_else(
            || match (date(&m.digital_release), date(&m.physical_release)) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            },
        )
        .or_else(|| date(&m.in_cinemas))
}

pub(super) fn wanted_movie(m: RawMovieDates) -> WantedEntry {
    WantedEntry {
        id: m.id,
        engine_title_id: m.id,
        episode: None,
        released: movie_released(&m),
        monitored: m.monitored,
        have: m.movie_file.and_then(|f| quality_name(f.quality)),
        last_search: date(&m.last_search_time),
    }
}

pub(super) fn wanted_episode(e: RawEpisode) -> Option<WantedEntry> {
    Some(WantedEntry {
        id: e.id?,
        engine_title_id: e.series_id.filter(|id| *id > 0)?,
        episode: episode_ref(&e),
        released: date(&e.air_date_utc),
        monitored: e.monitored,
        have: e.episode_file.and_then(|f| quality_name(f.quality)),
        last_search: date(&e.last_search_time),
    })
}

pub(super) fn arr_parse(raw: RawParse) -> ArrParse {
    let matched_title = raw
        .movie
        .and_then(|m| text(m.title))
        .or(raw.series.and_then(|s| text(s.title)));
    let is_movie = raw.parsed_movie_info.is_some();
    let info = raw
        .parsed_movie_info
        .or(raw.parsed_episode_info)
        .unwrap_or_default();
    ArrParse {
        title: info
            .movie_titles
            .into_iter()
            .next()
            .or(text(info.series_title)),
        year: info.year.filter(|y| *y > 0),
        season: if is_movie { None } else { info.season_number },
        episodes: info.episode_numbers,
        quality: info
            .quality
            .and_then(|q| q.quality)
            .and_then(|q| text(q.name)),
        group: text(info.release_group),
        edition: if is_movie {
            Some(info.edition.unwrap_or_default())
        } else {
            None
        },
        languages: names(info.languages),
        custom_formats: names(raw.custom_formats),
        score: raw.custom_format_score,
        matched_title,
    }
}
