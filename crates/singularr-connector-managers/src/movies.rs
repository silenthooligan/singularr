//! Radarr as a library engine: movies, their files and their custom formats.
use super::*;
use singularr_sdk::kinds::{
    ImportEdit, ImportEvidence, ImportMovie, ImportRecovery, RecoveryReceipt, ResolvedLabels,
};
use std::collections::{BTreeMap, HashSet};

// A null or absent records array is not an empty sample. Reject the
// whole page when a missing row could hide a second grab or a failure.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImportPage {
    page: u32,
    page_size: u32,
    total_records: usize,
    records: Vec<Value>,
}

impl ImportPage {
    fn read(self, limit: u32) -> Option<Vec<HistoryEntry>> {
        if self.page != 1
            || self.page_size != limit
            || self.records.len() != self.total_records.min(limit as usize)
        {
            return None;
        }
        self.records
            .into_iter()
            .map(|row| {
                // The display parser tolerates a series id and mistyped optional
                // fields. Here neither may stand in for missing movie evidence.
                if !row["seriesId"].is_null()
                    || !row["movieId"].as_i64().is_some_and(|id| id > 0)
                    || (!row["downloadId"].is_null() && !row["downloadId"].is_string())
                    || (!row["data"].is_null() && !row["data"].is_object())
                {
                    return None;
                }
                let path = &row["data"]["importedPath"];
                if !path.is_null() && !path.as_str().is_some_and(|s| s.trim() == s) {
                    return None;
                }
                let entry = history_entry(serde_json::from_value(row).ok()?)?;
                if entry.id <= 0
                    || entry.event.trim().is_empty()
                    || entry.event.trim() != entry.event
                {
                    return None;
                }
                Some(entry)
            })
            .collect()
    }
}

/// Keep the same names for catalog use. Previews must also know about
/// missing ids, repeated ids and names that could refer to several ids.
#[derive(Default)]
struct Labels {
    names: HashMap<i64, String>,
    uncertain: HashSet<i64>,
}

impl Labels {
    fn read(rows: impl Iterator<Item = (i64, String)>, check: bool) -> Self {
        let mut labels = Self::default();
        let mut ids = HashMap::new();
        for (id, name) in rows {
            if check {
                if id <= 0
                    || name.is_empty()
                    || name.trim() != name
                    || name.chars().any(char::is_control)
                    || labels.names.contains_key(&id)
                {
                    labels.uncertain.insert(id);
                }
                if let Some(other) = ids.insert(name.to_ascii_lowercase(), id) {
                    labels.uncertain.extend([other, id]);
                }
            }
            labels.names.insert(id, name);
        }
        labels
    }

    fn known(&self, id: i64) -> bool {
        self.names.contains_key(&id) && !self.uncertain.contains(&id)
    }
}

pub struct Radarr {
    pub(super) client: ArrClient,
}

impl Radarr {
    pub fn new(client: ArrClient) -> Self {
        Radarr { client }
    }

    /// Fill in each file's custom formats and score. `titles` pairs a movie id with its file.
    /// `book` holds what earlier reads were told (`manager_file_formats`). Every movie with a file
    /// is asked about when the book is older than [`FORMATS_REFRESH`]. Otherwise only the movies
    /// whose file the book does not know or whose file changed. Returns what changed in the book.
    pub(super) async fn fill_formats(
        &self,
        titles: &mut [TitleFacts],
        book: &FormatBook,
        now: DateTime<Utc>,
    ) -> Result<FormatChanges, EngineError> {
        let key = |f: &FileFacts| {
            let added = f.date_added.map(|at| at.to_rfc3339()).unwrap_or_default();
            // A missing detail can use the movie summary. Revisit that
            // choice if the summary changes, or the cache predates flag
            // validation. Known names contain neither '?' nor commas.
            let flags = f
                .indexer_flags
                .as_ref()
                .map_or_else(|| "?".to_owned(), |names| names.join(","));
            format!("{}|{}|{added}|flags:{flags}", f.relative_path, f.size_bytes)
        };
        let stale = book.refreshed_at.is_none_or(|at| {
            chrono::Duration::from_std(FORMATS_REFRESH).is_ok_and(|refresh| now - at >= refresh)
        });
        // What the book knows of a file that is still as it was. A stale book knows nothing.
        let known = |f: &FileFacts| {
            book.files
                .get(&f.engine_file_id)
                .filter(|k| !stale && k.key == key(f))
        };
        let wanted: Vec<i64> = titles
            .iter()
            .filter(|t| t.files.iter().flatten().any(|f| known(f).is_none()))
            .map(|t| t.engine_title_id)
            .collect();
        let fetched = self.client.movie_files(&wanted).await?;
        let mut changes = FormatChanges {
            refreshed_at: stale.then_some(now),
            ..FormatChanges::default()
        };
        let mut retained = HashSet::new();
        for file in titles.iter_mut().flat_map(|t| t.files.iter_mut().flatten()) {
            let told = fetched.get(&file.engine_file_id).map(|raw| KnownFormats {
                key: key(file),
                formats: raw
                    .custom_formats
                    .iter()
                    .filter_map(|n| text(n.name.clone()))
                    .collect(),
                score: raw.custom_format_score,
                // A missing report can fall back to the movie summary.
                // A present but unreadable report must remain unknown.
                indexer_flags: if raw.indexer_flags.is_null() {
                    file.indexer_flags.clone()
                } else {
                    reported_flags(App::Radarr, &raw.indexer_flags)
                },
            });
            let entry = match told {
                Some(told) => {
                    if book.files.get(&file.engine_file_id) != Some(&told) {
                        changes.put.insert(file.engine_file_id, told.clone());
                    }
                    Some(told)
                }
                None => known(file).cloned(),
            };
            if let Some(entry) = entry {
                retained.insert(file.engine_file_id);
                file.arr_custom_formats = entry.formats;
                file.arr_score = entry.score;
                file.indexer_flags = entry.indexer_flags;
            }
        }
        // Keep only details that were fetched or still match this file.
        // If the manager omitted a changed file, its old entry must not
        // become usable again when the previous summary returns.
        changes.gone = book
            .files
            .keys()
            .copied()
            .filter(|id| !retained.contains(id))
            .collect();
        Ok(changes)
    }
}

#[async_trait]
impl LibraryEngine for Radarr {
    async fn companion_files(
        &self,
        title: i64,
    ) -> Result<Option<Vec<super::CompanionFile>>, EngineError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Extra {
            movie_id: i64,
            relative_path: Option<String>,
            extension: Option<String>,
            language_tags: Option<Vec<String>>,
            #[serde(rename = "type")]
            kind: Option<String>,
        }
        let extras: Vec<Extra> = self
            .client
            .get_limited(
                "companion files",
                &format!("/extrafile?movieId={title}"),
                1024 * 1024,
            )
            .await?;
        let mut files: Vec<_> = extras
            .into_iter()
            .filter(|row| row.movie_id == title)
            .filter_map(|row| {
                Some(super::CompanionFile {
                    relative_path: row.relative_path.filter(|name| !name.trim().is_empty())?,
                    kind: row.kind.unwrap_or_else(|| "other".into()),
                    extension: row.extension,
                    languages: row.language_tags.unwrap_or_default(),
                })
            })
            .collect();
        files.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
        Ok(Some(files))
    }

    async fn storage_roots(&self) -> Result<Vec<super::ReportedFolder>, EngineError> {
        self.client.storage_roots().await
    }

    async fn download_path_mappings(&self) -> Result<Vec<super::DownloadPathMapping>, EngineError> {
        self.client
            .storage_list("download path mappings", "/remotepathmapping")
            .await
    }

    async fn exclusions(&self) -> Result<Vec<super::Excluded>, EngineError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Raw {
            tmdb_id: Option<i64>,
            movie_title: Option<String>,
            movie_year: Option<i32>,
        }
        let raw: Vec<Raw> = self.client.get("import exclusions", "/exclusions").await?;
        Ok(raw
            .into_iter()
            .map(|x| super::Excluded {
                tmdb: x.tmdb_id,
                tvdb: None,
                title: x.movie_title.unwrap_or_default(),
                year: x.movie_year.filter(|y| *y > 1800),
            })
            .collect())
    }

    fn engine(&self) -> &EngineRef {
        &self.client.engine
    }

    async fn status(&self) -> Result<EngineInfo, EngineError> {
        self.client.status().await
    }

    async fn titles(&self) -> Result<Vec<TitleFacts>, EngineError> {
        Ok(self.titles_with(&FormatBook::default()).await?.0)
    }

    async fn titles_with(
        &self,
        book: &FormatBook,
    ) -> Result<(Vec<TitleFacts>, FormatChanges), EngineError> {
        self.titles_with_labels(book, None).await
    }

    async fn titles_with_labels(
        &self,
        book: &FormatBook,
        mut labels: Option<&mut BTreeMap<i64, ResolvedLabels>>,
    ) -> Result<(Vec<TitleFacts>, FormatChanges), EngineError> {
        let raw: Vec<RawTag> = self.client.get("tags", "/tag").await?;
        let tags = Labels::read(raw.into_iter().map(|t| (t.id, t.label)), labels.is_some());
        let raw: Vec<RawProfile> = self
            .client
            .get("quality profiles", "/qualityprofile")
            .await?;
        let profiles = Labels::read(raw.into_iter().map(|p| (p.id, p.name)), labels.is_some());
        let movies: Vec<RawMovie> = self.client.get("movies", "/movie").await?;
        let mut titles: Vec<TitleFacts> = movies
            .into_iter()
            .map(|m| {
                if let Some(known) = &mut labels {
                    known.insert(
                        m.id,
                        ResolvedLabels {
                            profile: m.quality_profile_id.is_some_and(|id| profiles.known(id)),
                            tags: m
                                .tags
                                .as_ref()
                                .is_some_and(|ids| ids.iter().all(|id| tags.known(*id))),
                        },
                    );
                }
                let profile = m
                    .quality_profile_id
                    .and_then(|id| profiles.names.get(&id).cloned());
                let files: Vec<FileFacts> = m
                    .movie_file
                    .map(|f| file_facts(f, App::Radarr))
                    .into_iter()
                    .collect();
                let ratings = m.ratings.unwrap_or_default();
                let collection_tmdb_id = m
                    .collection
                    .as_ref()
                    .and_then(|c| c.tmdb_id)
                    .filter(|n| *n > 0);
                let original_title = text(m.original_title).filter(|o| *o != m.title);
                let about = TitleAbout {
                    overview: text(m.overview),
                    genres: genres(m.genres),
                    runtime_minutes: m.runtime.filter(|n| *n > 0),
                    certification: text(m.certification),
                    studio: text(m.studio),
                    network: None,
                    collection: m
                        .collection
                        .and_then(|c| text(c.title).or_else(|| text(c.name))),
                    collection_tmdb_id,
                    original_title,
                    rating_sources: ratings.observations(m.tmdb_id, m.imdb_id.as_deref()),
                    rating: rating_value(ratings.tmdb),
                    imdb_rating: rating_value(ratings.imdb),
                    fanart_url: image(&m.images, "fanart"),
                    banner_url: image(&m.images, "banner"),
                    first_aired: None,
                    next_airing: None,
                    in_cinemas: date(&m.in_cinemas),
                    digital_release: date(&m.digital_release),
                };
                TitleFacts {
                    engine_title_id: m.id,
                    kind: TitleKind::Movie,
                    title: m.title,
                    sort_title: text(m.sort_title),
                    year: m.year.filter(|y| *y > 0),
                    tmdb_id: m.tmdb_id.filter(|n| *n > 0),
                    tvdb_id: None,
                    imdb_id: text(m.imdb_id),
                    original_language: m.original_language.and_then(|l| text(l.name)),
                    poster_url: image(&m.images, "poster"),
                    status: text(m.status),
                    path: text(m.path),
                    monitored: m.monitored,
                    // The lane is the policy's to give (`Policy::lane_for_arr`); the
                    // catalog fills it in.
                    lane: None,
                    profile,
                    tags: tag_names(m.tags.as_deref().unwrap_or_default(), &tags.names),
                    added_at: date(&m.added),
                    file_count: files.len() as i32,
                    size_bytes: m.size_on_disk.unwrap_or(0),
                    seasons: Vec::new(),
                    episode_count: None,
                    total_episode_count: None,
                    about,
                    files: Some(files),
                }
            })
            .collect();
        let changes = self.fill_formats(&mut titles, book, Utc::now()).await?;
        Ok((titles, changes))
    }

    async fn files(&self, _engine_title_id: i64) -> Result<Vec<FileFacts>, EngineError> {
        // A movie's file comes with the movie.
        Ok(Vec::new())
    }

    async fn title_files(&self, engine_title_id: i64) -> Result<Vec<FileFacts>, EngineError> {
        Ok(self
            .client
            .movie_files(&[engine_title_id])
            .await?
            .into_values()
            .map(|f| file_facts(f, App::Radarr))
            .collect())
    }

    async fn command(&self, id: i64) -> Result<Option<ManagerCommand>, EngineError> {
        self.client.command(id).await
    }

    async fn commands(&self) -> Result<Vec<ManagerCommand>, EngineError> {
        self.client.commands().await
    }

    async fn grab_records(&self, limit: u32) -> Result<Vec<HistoryEntry>, EngineError> {
        self.client.history_records(1, limit, "&eventType=1").await
    }

    async fn queue(&self) -> Result<Vec<QueueItem>, EngineError> {
        self.client.queue("includeUnknownMovieItems").await
    }

    async fn grabs(&self, page: u32, page_size: u32) -> Result<GrabPage, EngineError> {
        self.client.grabs(page, page_size).await
    }

    async fn parse(&self, name: &str) -> Result<ArrParse, EngineError> {
        self.client.parse(name).await
    }

    async fn naming(&self) -> Result<Option<ArrNaming>, EngineError> {
        self.client.naming().await.map(Some)
    }

    async fn named_formats(&self) -> Result<Option<Vec<String>>, EngineError> {
        self.client.named_formats().await.map(Some)
    }

    async fn calendar(
        &self,
        start: NaiveDate,
        end: NaiveDate,
    ) -> Result<Vec<CalendarEntry>, EngineError> {
        let movies: Vec<RawMovieDates> = self
            .client
            .get("calendar", &calendar_query(start, end, ""))
            .await?;
        Ok(movies
            .iter()
            .flat_map(|m| movie_releases(m, start, end))
            .collect())
    }

    async fn history_page(&self, page: u32, size: u32) -> Result<Vec<HistoryEntry>, EngineError> {
        self.client.history_records(page, size, "").await
    }

    async fn edit_import(
        &self,
        before: &ImportMovie,
        edit: &ImportEdit,
        check: &dyn SendCheck,
    ) -> Result<ManagerActed, EngineError> {
        self.submit_edit(before, edit, check).await
    }

    async fn import_edit_confirmed(
        &self,
        before: &ImportMovie,
        edit: &ImportEdit,
    ) -> Result<bool, EngineError> {
        self.verify_edit(before, edit).await
    }

    async fn recover_import(
        &self,
        source: &ImportEvidence,
        operation: ImportRecovery,
        check: &dyn SendCheck,
    ) -> Result<ManagerActed, EngineError> {
        self.submit_recovery(source, operation, check).await
    }

    async fn import_recovery_confirmed(
        &self,
        source: &ImportEvidence,
        operation: ImportRecovery,
    ) -> Result<Option<RecoveryReceipt>, EngineError> {
        self.verify_recovery(source, operation).await
    }

    async fn movie_recycle_bin(&self) -> Result<Option<bool>, EngineError> {
        // Require the field, even when its value is null. Do not expose a
        // location or any of the manager's other settings to the caller.
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Settings {
            recycle_bin: serde_json::Value,
            // Flattening makes Serde request a map. A positional array
            // cannot supply this field. Duplicate names still fail.
            #[serde(flatten)]
            _other: std::collections::BTreeMap<String, serde::de::IgnoredAny>,
        }
        let settings: Settings = self
            .client
            .get_limited("movie recycle bin", "/config/mediamanagement", 64 * 1024)
            .await?;
        Ok(match settings.recycle_bin {
            serde_json::Value::Null => Some(false),
            serde_json::Value::String(s) if s.trim().is_empty() => Some(false),
            serde_json::Value::String(s) if !s.chars().any(char::is_control) => Some(true),
            _ => None,
        })
    }

    async fn movie_import_history(
        &self,
        limit: u32,
    ) -> Result<Option<Vec<HistoryEntry>>, EngineError> {
        let limit = limit.clamp(1, PAGES_MAX);
        let page: ImportPage = self
            .client
            .get_limited(
                "movie import history",
                &format!("/history?page=1&pageSize={limit}&sortKey=date&sortDirection=descending"),
                8 * 1024 * 1024,
            )
            .await?;
        Ok(page.read(limit))
    }

    async fn wanted(&self, cutoff: bool, limit: u32) -> Result<WantedPage, EngineError> {
        let list = if cutoff { "cutoff" } else { "missing" };
        let raw: RawMoviePage = self
            .client
            .get(
                "wanted list",
                &format!(
                    "/wanted/{list}?page=1&pageSize={}&monitored=true",
                    limit.clamp(1, PAGES_MAX)
                ),
            )
            .await?;
        Ok(WantedPage {
            total: raw.total_records.unwrap_or(raw.records.len() as i64),
            entries: raw.records.into_iter().map(wanted_movie).collect(),
        })
    }

    /// A movie's releases. Radarr searches for movies alone.
    async fn releases(
        &self,
        scope: ReleaseScope,
    ) -> Result<Option<Vec<FoundRelease>>, EngineError> {
        match scope {
            ReleaseScope::Movie { .. } => self.client.releases(scope).await.map(Some),
            _ => Ok(None),
        }
    }

    async fn queue_entries(&self, download_id: &str) -> Result<Vec<QueueEntry>, EngineError> {
        self.client
            .queue_entries("includeUnknownMovieItems", download_id)
            .await
    }

    async fn import_offer(&self, download_id: &str) -> Result<Vec<ImportFile>, EngineError> {
        self.client.import_offer(download_id).await
    }

    async fn act(&self, act: &ManagerAct) -> Result<ManagerActed, EngineError> {
        self.client.act(act).await
    }

    async fn file_records(&self, title: i64) -> Result<Option<Vec<Value>>, EngineError> {
        self.client.file_records(title).await.map(Some)
    }

    async fn parse_record(&self, name: &str) -> Result<Option<Value>, EngineError> {
        self.client.parse_record(name).await.map(Some)
    }

    async fn monitoring_movies(
        &self,
    ) -> Result<Option<Vec<singularr_sdk::kinds::MovieWatch>>, EngineError> {
        self.client
            .get("movie monitoring", "/movie")
            .await
            .map(Some)
    }

    async fn profile_records(&self) -> Result<Option<Vec<Value>>, EngineError> {
        self.client
            .get("quality profiles", "/qualityprofile")
            .await
            .map(Some)
    }

    async fn movie_record(&self, movie: i64) -> Result<Option<Value>, EngineError> {
        self.client.title_record("movie", movie).await
    }
}
