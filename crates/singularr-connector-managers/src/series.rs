//! Sonarr as a library engine: series, their episodes and episode files.
use super::*;

pub struct Sonarr(pub ArrClient);

#[async_trait]
impl LibraryEngine for Sonarr {
    async fn storage_roots(&self) -> Result<Vec<super::ReportedFolder>, EngineError> {
        self.0.storage_roots().await
    }

    async fn download_path_mappings(&self) -> Result<Vec<super::DownloadPathMapping>, EngineError> {
        self.0
            .storage_list("download path mappings", "/remotepathmapping")
            .await
    }

    async fn exclusions(&self) -> Result<Vec<super::Excluded>, EngineError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Raw {
            tvdb_id: Option<i64>,
            title: Option<String>,
        }
        let raw: Vec<Raw> = self
            .0
            .get("import exclusions", "/importlistexclusion")
            .await?;
        Ok(raw
            .into_iter()
            .map(|x| super::Excluded {
                tmdb: None,
                tvdb: x.tvdb_id,
                title: x.title.unwrap_or_default(),
                year: None,
            })
            .collect())
    }

    fn engine(&self) -> &EngineRef {
        &self.0.engine
    }

    async fn status(&self) -> Result<EngineInfo, EngineError> {
        self.0.status().await
    }

    async fn titles(&self) -> Result<Vec<TitleFacts>, EngineError> {
        let tags = self.0.tags().await?;
        let profiles = self.0.profiles().await?;
        let series: Vec<RawSeries> = self.0.get("series", "/series").await?;
        Ok(series
            .into_iter()
            .map(|s| {
                let profile = s
                    .quality_profile_id
                    .and_then(|id| profiles.get(&id).cloned());
                let stats = s.statistics.unwrap_or_default();
                let about = TitleAbout {
                    overview: text(s.overview),
                    genres: genres(s.genres),
                    runtime_minutes: s.runtime.filter(|n| *n > 0),
                    certification: text(s.certification),
                    studio: None,
                    network: text(s.network),
                    collection: None,
                    collection_tmdb_id: None,
                    original_title: None,
                    rating_sources: Vec::new(), // Sonarr gives the series score without its publisher.
                    rating: rating_value(s.ratings),
                    imdb_rating: None,
                    fanart_url: image(&s.images, "fanart"),
                    banner_url: image(&s.images, "banner"),
                    first_aired: date(&s.first_aired),
                    next_airing: date(&s.next_airing),
                    in_cinemas: None,
                    digital_release: None,
                };
                TitleFacts {
                    engine_title_id: s.id,
                    kind: TitleKind::Show,
                    title: s.title,
                    sort_title: text(s.sort_title),
                    year: s.year.filter(|y| *y > 0),
                    tmdb_id: s.tmdb_id.filter(|n| *n > 0),
                    tvdb_id: s.tvdb_id.filter(|n| *n > 0),
                    imdb_id: text(s.imdb_id),
                    original_language: s.original_language.and_then(|l| text(l.name)),
                    poster_url: image(&s.images, "poster"),
                    status: text(s.status),
                    path: text(s.path),
                    monitored: s.monitored,
                    lane: None,
                    profile,
                    tags: tag_names(&s.tags, &tags),
                    added_at: date(&s.added),
                    file_count: stats.episode_file_count.unwrap_or(0),
                    size_bytes: stats.size_on_disk.unwrap_or(0),
                    seasons: s
                        .seasons
                        .into_iter()
                        .map(|season| {
                            let st = season.statistics.unwrap_or_default();
                            SeasonFacts {
                                season_number: season.season_number,
                                monitored: season.monitored,
                                episode_count: st.episode_count.unwrap_or(0),
                                total_episode_count: st.total_episode_count.unwrap_or(0),
                                episode_file_count: st.episode_file_count.unwrap_or(0),
                                size_bytes: st.size_on_disk.unwrap_or(0),
                            }
                        })
                        .collect(),
                    episode_count: stats.episode_count,
                    total_episode_count: stats.total_episode_count,
                    about,
                    files: None,
                }
            })
            .collect())
    }

    async fn files(&self, engine_title_id: i64) -> Result<Vec<FileFacts>, EngineError> {
        let files: Vec<RawFile> = self
            .0
            .get(
                "episode files",
                &format!("/episodefile?seriesId={engine_title_id}"),
            )
            .await?;
        Ok(files
            .into_iter()
            .map(|f| file_facts(f, App::Sonarr))
            .collect())
    }

    async fn queue(&self) -> Result<Vec<QueueItem>, EngineError> {
        self.0.queue("includeUnknownSeriesItems").await
    }

    async fn series_for_tmdb(&self, tmdb_id: i64) -> Result<Vec<i64>, EngineError> {
        let rows: Vec<RawSeries> = self.0.get("series", "/series").await?;
        Ok(rows
            .into_iter()
            .filter(|row| row.tmdb_id == Some(tmdb_id))
            .map(|row| row.id)
            .collect())
    }

    async fn episode_import_offer(
        &self,
        download_id: &str,
        episode: &ManagerEpisode,
    ) -> Result<Vec<ImportFile>, EngineError> {
        self.0.import_offer_for(download_id, Some(episode)).await
    }

    async fn episode_queue(&self) -> Result<Vec<QueueEntry>, EngineError> {
        Ok(self
            .0
            .queue_pages("includeUnknownSeriesItems", true)
            .await?
            .into_iter()
            .filter_map(queue_entry)
            .collect())
    }

    async fn episode_import_history(
        &self,
        episode_id: i64,
        download_id: &str,
    ) -> Result<Vec<Value>, EngineError> {
        #[derive(Deserialize)]
        struct HistoryPage {
            records: Vec<Value>,
        }
        let page: HistoryPage = self.0.get("episode import history", &format!("/history?page=1&pageSize=10&sortKey=date&sortDirection=descending&eventType=3&episodeId={episode_id}&downloadId={}",encode_component(download_id))).await?;
        Ok(page.records)
    }

    async fn title_files(&self, engine_title_id: i64) -> Result<Vec<FileFacts>, EngineError> {
        self.files(engine_title_id).await
    }

    async fn command(&self, id: i64) -> Result<Option<ManagerCommand>, EngineError> {
        self.0.command(id).await
    }

    async fn commands(&self) -> Result<Vec<ManagerCommand>, EngineError> {
        self.0.commands().await
    }

    async fn grab_records(&self, limit: u32) -> Result<Vec<HistoryEntry>, EngineError> {
        self.0
            .history_records(1, limit, "&includeEpisode=true&eventType=1")
            .await
    }

    async fn grabs(&self, page: u32, page_size: u32) -> Result<GrabPage, EngineError> {
        self.0.grabs(page, page_size).await
    }

    async fn parse(&self, name: &str) -> Result<ArrParse, EngineError> {
        self.0.parse(name).await
    }

    async fn naming(&self) -> Result<Option<ArrNaming>, EngineError> {
        self.0.naming().await.map(Some)
    }

    async fn named_formats(&self) -> Result<Option<Vec<String>>, EngineError> {
        self.0.named_formats().await.map(Some)
    }

    async fn calendar(
        &self,
        start: NaiveDate,
        end: NaiveDate,
    ) -> Result<Vec<CalendarEntry>, EngineError> {
        let episodes: Vec<RawEpisode> = self
            .0
            .get(
                "calendar",
                &calendar_query(start, end, "&includeSeries=false&includeEpisodeFile=false"),
            )
            .await?;
        Ok(episodes
            .iter()
            .filter_map(|e| {
                let airs_at = date(&e.air_date_utc);
                // The day the network gives, else the day of the air time.
                let d = day(&e.air_date).or_else(|| airs_at.map(|a| a.date_naive()))?;
                (d >= start && d <= end).then(|| CalendarEntry {
                    engine_title_id: e.series_id.filter(|id| *id > 0).unwrap_or_default(),
                    episode: episode_ref(e),
                    release: None,
                    date: d,
                    airs_at,
                    has_file: e.has_file,
                    monitored: e.monitored,
                })
            })
            .filter(|c| c.engine_title_id > 0)
            .collect())
    }

    async fn history_page(&self, page: u32, size: u32) -> Result<Vec<HistoryEntry>, EngineError> {
        self.0
            .history_records(page, size, "&includeEpisode=true")
            .await
    }

    async fn wanted(&self, cutoff: bool, limit: u32) -> Result<WantedPage, EngineError> {
        let path = if cutoff {
            "/wanted/cutoff?page=1&pageSize={n}&monitored=true&includeSeries=false&includeEpisodeFile=true"
        } else {
            "/wanted/missing?page=1&pageSize={n}&monitored=true&includeSeries=false"
        };
        let raw: RawEpisodePage = self
            .0
            .get(
                "wanted list",
                &path.replace("{n}", &limit.clamp(1, PAGES_MAX).to_string()),
            )
            .await?;
        Ok(WantedPage {
            total: raw.total_records.unwrap_or(raw.records.len() as i64),
            entries: raw.records.into_iter().filter_map(wanted_episode).collect(),
        })
    }

    /// An episode's or a season's releases. Sonarr searches for no movie.
    async fn releases(
        &self,
        scope: ReleaseScope,
    ) -> Result<Option<Vec<FoundRelease>>, EngineError> {
        match scope {
            ReleaseScope::Movie { .. } => Ok(None),
            _ => self.0.releases(scope).await.map(Some),
        }
    }

    async fn episodes(
        &self,
        series: i64,
        season: Option<i32>,
    ) -> Result<Vec<ManagerEpisode>, EngineError> {
        self.0.episodes(series, season).await
    }

    async fn queue_entries(&self, download_id: &str) -> Result<Vec<QueueEntry>, EngineError> {
        self.0
            .queue_entries("includeUnknownSeriesItems", download_id)
            .await
    }

    async fn import_offer(&self, download_id: &str) -> Result<Vec<ImportFile>, EngineError> {
        self.0.import_offer(download_id).await
    }

    async fn act(&self, act: &ManagerAct) -> Result<ManagerActed, EngineError> {
        self.0.act(act).await
    }

    async fn file_records(&self, title: i64) -> Result<Option<Vec<Value>>, EngineError> {
        self.0.file_records(title).await.map(Some)
    }

    async fn parse_record(&self, name: &str) -> Result<Option<Value>, EngineError> {
        self.0.parse_record(name).await.map(Some)
    }

    async fn title_record(&self, series: i64) -> Result<Option<Value>, EngineError> {
        self.0.title_record("series", series).await
    }

    async fn monitoring_episodes(
        &self,
        series: i64,
    ) -> Result<Option<Vec<singularr_sdk::kinds::EpisodeWatch>>, EngineError> {
        self.0
            .get("episode monitoring", &format!("/episode?seriesId={series}"))
            .await
            .map(Some)
    }

    async fn profile_records(&self) -> Result<Option<Vec<Value>>, EngineError> {
        self.0
            .get("quality profiles", "/qualityprofile")
            .await
            .map(Some)
    }
}
