//! The HTTP client both managers share: their reads, pages, interactive search and acts.
use super::*;

/// Queue items asked for per page, and the most pages read in one pass.
pub(super) const QUEUE_PAGE: u32 = 500;
pub(super) const QUEUE_MAX_PAGES: u32 = 10;
/// Movie ids per `/moviefile` call, and how long a file's formats are kept before every
/// file is asked about again (the arr's custom formats can change under an unchanged file).
pub(super) const MOVIEFILE_BATCH: usize = 100;
pub(super) const FORMATS_REFRESH: Duration = Duration::from_secs(6 * 3600);

#[derive(Clone)]
pub struct ArrClient {
    pub(super) engine: EngineRef,
    pub(super) base: String,
    pub(super) api_key: String,
    pub(super) out: Outbound,
}

impl ArrClient {
    /// `None` when the engine has no URL or no key.
    pub fn new(config: &ArrConfig, out: Outbound) -> Option<Self> {
        Some(ArrClient {
            engine: EngineRef {
                id: config.id.to_string(),
                library: config.library.to_string(),
                kind: match config.kind {
                    ArrKind::Radarr => TitleKind::Movie,
                    ArrKind::Sonarr => TitleKind::Show,
                },
            },
            base: config.url.clone()?,
            api_key: config.api_key.clone()?,
            out,
        })
    }

    pub(super) async fn get<T: DeserializeOwned>(
        &self,
        what: &'static str,
        path: &str,
    ) -> Result<T, EngineError> {
        self.get_limited(what, path, usize::MAX).await
    }

    /// A storage check needs only configuration. Bound deserialization independently of the
    /// network transport's general cap for larger endpoints such as the movie catalog.
    pub(super) async fn storage_list<T: DeserializeOwned>(
        &self,
        what: &'static str,
        path: &str,
    ) -> Result<Vec<T>, EngineError> {
        self.get_limited(what, path, 1024 * 1024).await
    }

    pub(super) async fn get_limited<T: DeserializeOwned>(
        &self,
        what: &'static str,
        path: &str,
        max_bytes: usize,
    ) -> Result<T, EngineError> {
        let url = format!("{}/api/v3{path}", self.base);
        let res = self
            .out
            .send(
                crate::core::outbound::OutRequest::get(&url)
                    .header("X-Api-Key", self.api_key.clone()),
            )
            .await?;
        crate::core::outbound::expect_ok(&url, &res)?;
        if res.body.len() > max_bytes {
            return Err(EngineError::Decode {
                engine: self.engine.id.clone(),
                what,
                message: "the response exceeds the size allowed for this check".into(),
            });
        }
        serde_json::from_slice(&res.body).map_err(|e| EngineError::Decode {
            engine: self.engine.id.clone(),
            what,
            message: e.to_string(),
        })
    }

    pub(super) async fn status(&self) -> Result<EngineInfo, EngineError> {
        let raw: RawStatus = self.get("system status", "/system/status").await?;
        Ok(EngineInfo {
            app: raw.app_name,
            version: raw.version,
        })
    }

    pub(super) async fn tags(&self) -> Result<HashMap<i64, String>, EngineError> {
        let raw: Vec<RawTag> = self.get("tags", "/tag").await?;
        Ok(raw.into_iter().map(|t| (t.id, t.label)).collect())
    }

    pub(super) async fn profiles(&self) -> Result<HashMap<i64, String>, EngineError> {
        let raw: Vec<RawProfile> = self.get("quality profiles", "/qualityprofile").await?;
        Ok(raw.into_iter().map(|p| (p.id, p.name)).collect())
    }

    /// Root folders as seen by this manager, including its own accessibility check.
    pub(super) async fn storage_roots(&self) -> Result<Vec<super::ReportedFolder>, EngineError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Root {
            path: String,
            accessible: Option<bool>,
            free_space: Option<i64>,
        }
        let roots: Vec<Root> = self.storage_list("root folders", "/rootfolder").await?;
        Ok(roots
            .into_iter()
            .map(|r| super::ReportedFolder {
                path: Some(r.path),
                accessible: r.accessible,
                available_bytes: r.free_space.and_then(|v| v.try_into().ok()),
            })
            .collect())
    }

    /// Every item of the queue as the manager writes it, page by page.
    pub(super) async fn queue_raw(
        &self,
        unknown_flag: &str,
    ) -> Result<Vec<RawQueueItem>, EngineError> {
        self.queue_pages(unknown_flag, false).await
    }

    pub(super) async fn queue_pages(
        &self,
        unknown_flag: &str,
        complete: bool,
    ) -> Result<Vec<RawQueueItem>, EngineError> {
        let mut items = Vec::new();
        let mut expected = None;
        let mut seen = std::collections::HashSet::new();
        for page in 1..=QUEUE_MAX_PAGES {
            let raw: RawQueuePage = self
                .get(
                    "queue",
                    &format!("/queue?page={page}&pageSize={QUEUE_PAGE}&{unknown_flag}=true"),
                )
                .await?;
            let got = raw.records.len();
            if complete && !raw.records.iter().all(|row| seen.insert(row.id)) {
                break;
            }
            items.extend(raw.records);
            if complete {
                let Some(total) = raw.total_records else {
                    break;
                };
                if expected
                    .replace(total)
                    .is_some_and(|previous| previous != total)
                    || total < items.len() as i64
                {
                    break;
                }
                if items.len() as i64 == total {
                    return Ok(items);
                }
                if got == 0 {
                    break;
                }
            } else if got == 0 || items.len() as i64 >= raw.total_records.unwrap_or(0) {
                return Ok(items);
            }
        }
        if complete {
            Err(EngineError::Decode {
                engine: self.engine.id.clone(),
                what: "episode import queue",
                message: "The queue changed or could not be read completely.".into(),
            })
        } else {
            Ok(items)
        }
    }

    pub(super) async fn queue(&self, unknown_flag: &str) -> Result<Vec<QueueItem>, EngineError> {
        Ok(self
            .queue_raw(unknown_flag)
            .await?
            .into_iter()
            .map(queue_item)
            .collect())
    }

    /// The queue entries of one download, read now.
    pub(super) async fn queue_entries(
        &self,
        unknown_flag: &str,
        download_id: &str,
    ) -> Result<Vec<QueueEntry>, EngineError> {
        let wanted = download_id.trim().to_ascii_uppercase();
        Ok(self
            .queue_raw(unknown_flag)
            .await?
            .into_iter()
            .filter_map(queue_entry)
            .filter(|e| e.download_id == wanted)
            .collect())
    }

    /// Which manager this is, by the kind of title it holds.
    pub(super) fn arr_kind(&self) -> ArrKind {
        match self.engine.kind {
            TitleKind::Movie => ArrKind::Radarr,
            TitleKind::Show => ArrKind::Sonarr,
        }
    }

    /// The interactive search. It asks every indexer, so it has a limit of its own.
    pub(super) async fn releases(
        &self,
        scope: ReleaseScope,
    ) -> Result<Vec<FoundRelease>, EngineError> {
        let query = match scope {
            ReleaseScope::Movie { movie } => format!("movieId={movie}"),
            ReleaseScope::Episode { episode } => format!("episodeId={episode}"),
            ReleaseScope::Season { series, season } => {
                format!("seriesId={series}&seasonNumber={season}")
            }
        };
        let url = format!("{}{RELEASE_PATH}?{query}", self.base);
        let res = self
            .out
            .send(
                OutRequest::get(&url)
                    .header("X-Api-Key", self.api_key.clone())
                    .timeout(SEARCH_TIMEOUT),
            )
            .await?;
        expect_ok(&url, &res)?;
        found_releases(
            &res.body,
            match self.arr_kind() {
                ArrKind::Radarr => App::Radarr,
                ArrKind::Sonarr => App::Sonarr,
            },
        )
        .map_err(|e| EngineError::Decode {
            engine: self.engine.id.clone(),
            what: "releases",
            message: e.to_string(),
        })
    }

    /// A series' episodes with their ids: one season's, or all.
    pub(super) async fn episodes(
        &self,
        series: i64,
        season: Option<i32>,
    ) -> Result<Vec<ManagerEpisode>, EngineError> {
        let mut path = format!("/episode?seriesId={series}");
        if let Some(season) = season {
            path.push_str(&format!("&seasonNumber={season}"));
        }
        let raw: Vec<RawEpisode> = self.get("episodes", &path).await?;
        Ok(raw
            .into_iter()
            .filter_map(|e| {
                Some(ManagerEpisode {
                    id: e.id?,
                    series_id: e.series_id,
                    tvdb_id: e.tvdb_id,
                    season: e.season_number?,
                    number: e.episode_number?,
                    has_file: e.has_file,
                    monitored: e.monitored,
                    file_id: e.episode_file_id.filter(|id| *id > 0),
                })
            })
            .collect())
    }

    /// What a manual import offers for one download, named by its id as the manager wrote it.
    pub(super) async fn import_offer(
        &self,
        download_id: &str,
    ) -> Result<Vec<ImportFile>, EngineError> {
        self.import_offer_for(download_id, None).await
    }
    pub(super) async fn import_offer_for(
        &self,
        download_id: &str,
        target: Option<&ManagerEpisode>,
    ) -> Result<Vec<ImportFile>, EngineError> {
        let raw: Vec<RawImport> = self
            .get(
                "manual import",
                &format!(
                    "/manualimport?downloadId={}",
                    encode_component(download_id.trim())
                ),
            )
            .await?;
        Ok(raw
            .into_iter()
            .filter_map(|raw| {
                let conflicting = target.is_some_and(|target| {
                    raw.episodes.iter().flatten().any(|e| {
                        e.id == target.id
                            && (e
                                .episode_number
                                .is_some_and(|number| number != target.number)
                                || e.tvdb_id.is_some_and(|id| Some(id) != target.tvdb_id))
                    })
                });
                let mut file = import_file(raw)?;
                if conflicting {
                    file.rejections
                        .push("Conflicting episode identity on the import offer.".into());
                }
                Some(file)
            })
            .collect())
    }

    /// One act, in the form [`calls`] declares. The manager answers a change it takes with
    /// 2xx, and one it cannot make (a release no longer in its cache, a queue item that is
    /// gone, a body it does not take) with 4xx and its words.
    pub(super) async fn act(&self, act: &ManagerAct) -> Result<ManagerActed, EngineError> {
        let Some((method, path, body)) = act_call(self.arr_kind(), act) else {
            return Ok(ManagerActed::NotOffered);
        };
        let url = format!("{}{path}", self.base);
        let req = OutRequest {
            method,
            url: url.clone(),
            headers: vec![("X-Api-Key".to_string(), self.api_key.clone())],
            body: body.map_or(Body::None, |b| Body::Json(b.to_string())),
            timeout: None,
            kind: crate::core::outbound::CallKind::Other,
        };
        let res = self.out.send(req).await?;
        if matches!(res.status, 400 | 404 | 409 | 422) {
            return Ok(ManagerActed::Refused(refusal_words(&res)));
        }
        expect_ok(&url, &res)?;
        // A command answers with itself; a grab with the release; a removal with nothing.
        let command = matches!(
            act,
            ManagerAct::SearchMovies { .. }
                | ManagerAct::SearchEpisodes { .. }
                | ManagerAct::SearchSeason { .. }
                | ManagerAct::SearchSeries { .. }
                | ManagerAct::Import { .. }
                | ManagerAct::ImportFile { .. }
                | ManagerAct::RescanMovie { .. }
                | ManagerAct::RescanSeries { .. }
        )
        .then(|| serde_json::from_slice::<Value>(&res.body).ok())
        .flatten()
        .and_then(|v| v.get("id").and_then(Value::as_i64));
        Ok(ManagerActed::Done { command })
    }

    /// One command the manager queued, read now. `None` for one it does not know: a 404.
    pub(super) async fn command(&self, id: i64) -> Result<Option<ManagerCommand>, EngineError> {
        let url = format!("{}{COMMAND_PATH}/{id}", self.base);
        let res = self
            .out
            .send(OutRequest::get(&url).header("X-Api-Key", self.api_key.clone()))
            .await?;
        if res.status == 404 {
            return Ok(None);
        }
        expect_ok(&url, &res)?;
        let raw: RawCommand =
            serde_json::from_slice(&res.body).map_err(|e| EngineError::Decode {
                engine: self.engine.id.clone(),
                what: "command",
                message: e.to_string(),
            })?;
        Ok(Some(manager_command(raw, id)))
    }

    /// The file records of a title as the manager writes them: a movie's (`/moviefile`), a
    /// series' (`/episodefile`).
    pub(super) async fn file_records(&self, title: i64) -> Result<Vec<Value>, EngineError> {
        let path = match self.arr_kind() {
            ArrKind::Radarr => format!("/moviefile?movieId={title}"),
            ArrKind::Sonarr => format!("/episodefile?seriesId={title}"),
        };
        self.get("file records", &path).await
    }

    /// The manager's parse of a name, as it writes it.
    pub(super) async fn parse_record(&self, name: &str) -> Result<Value, EngineError> {
        self.get("parse", &format!("/parse?title={}", encode_component(name)))
            .await
    }

    /// A single movie or series record. `None` for one it does not know: a 404.
    pub(super) async fn title_record(
        &self,
        resource: &'static str,
        id: i64,
    ) -> Result<Option<Value>, EngineError> {
        let url = format!("{}/api/v3/{resource}/{id}", self.base);
        let res = self
            .out
            .send(OutRequest::get(&url).header("X-Api-Key", self.api_key.clone()))
            .await?;
        if res.status == 404 {
            return Ok(None);
        }
        expect_ok(&url, &res)?;
        serde_json::from_slice(&res.body)
            .map(Some)
            .map_err(|e| EngineError::Decode {
                engine: self.engine.id.clone(),
                what: resource,
                message: e.to_string(),
            })
    }

    /// The commands the manager keeps now.
    pub(super) async fn commands(&self) -> Result<Vec<ManagerCommand>, EngineError> {
        let raw: Vec<RawCommand> = self.get("commands", "/command").await?;
        Ok(raw.into_iter().map(|c| manager_command(c, 0)).collect())
    }

    pub(super) async fn grabs(&self, page: u32, page_size: u32) -> Result<GrabPage, EngineError> {
        let raw: RawHistoryPage = self
            .get(
                "grab history",
                &format!(
                    "/history?page={page}&pageSize={page_size}&eventType=1&sortKey=date&sortDirection=descending"
                ),
            )
            .await?;
        Ok(GrabPage {
            records: raw.records.len(),
            total_records: raw.total_records.unwrap_or(0),
            record_ids: raw.records.iter().filter_map(|r| r.id).collect(),
            download_ids: raw
                .records
                .into_iter()
                .filter_map(|r| r.download_id)
                .map(|id| id.trim().to_ascii_uppercase())
                .filter(|id| !id.is_empty())
                .collect(),
        })
    }

    pub(super) async fn parse(&self, name: &str) -> Result<ArrParse, EngineError> {
        let raw: RawParse = self
            .get("parse", &format!("/parse?title={}", encode_component(name)))
            .await?;
        Ok(arr_parse(raw))
    }

    /// How the manager names files.
    pub(super) async fn naming(&self) -> Result<ArrNaming, EngineError> {
        let raw: RawNaming = self.get("naming", "/config/naming").await?;
        Ok(ArrNaming {
            rename: raw.rename_movies.or(raw.rename_episodes).unwrap_or(false),
            movie_folder: text(raw.movie_folder_format),
            movie_file: text(raw.standard_movie_format),
            series_folder: text(raw.series_folder_format),
            season_folder: text(raw.season_folder_format),
            episode_file: text(raw.standard_episode_format),
            colon: raw.colon_replacement_format.map(|v| match v {
                serde_json::Value::String(s) => s,
                other => other.to_string(),
            }),
        })
    }

    /// The custom formats the manager writes into names: those it includes when renaming.
    pub(super) async fn named_formats(&self) -> Result<Vec<String>, EngineError> {
        let formats: Vec<RawFormat> = self.get("custom formats", "/customformat").await?;
        Ok(formats
            .into_iter()
            .filter(|f| f.include_custom_format_when_renaming == Some(true))
            .map(|f| f.name)
            .filter(|n| !n.trim().is_empty())
            .collect())
    }

    /// The file records of these movies, by file id.
    pub(super) async fn movie_files(
        &self,
        movie_ids: &[i64],
    ) -> Result<HashMap<i64, RawFile>, EngineError> {
        let mut files = HashMap::new();
        for batch in movie_ids.chunks(MOVIEFILE_BATCH) {
            let query: Vec<String> = batch.iter().map(|id| format!("movieId={id}")).collect();
            let found: Vec<RawFile> = self
                .get("movie files", &format!("/moviefile?{}", query.join("&")))
                .await?;
            files.extend(found.into_iter().map(|f| (f.id, f)));
        }
        Ok(files)
    }

    /// The newest records of the history, every kind of event. `extra` adds the arr's own
    /// switches (`&includeEpisode=true` for Sonarr).
    pub(super) async fn history_records(
        &self,
        limit: u32,
        extra: &str,
    ) -> Result<Vec<HistoryEntry>, EngineError> {
        let raw: RawHistoryList = self
            .get(
                "history",
                &format!(
                    "/history?page=1&pageSize={}&sortKey=date&sortDirection=descending{extra}",
                    limit.clamp(1, PAGES_MAX)
                ),
            )
            .await?;
        Ok(raw.records.into_iter().filter_map(history_entry).collect())
    }
}

/// The most entries a list for the pages asks for in one call.
pub(super) const PAGES_MAX: u32 = 1000;

/// The calendar's days as the arrs take them: the first day, and the day after the last.
pub(super) fn calendar_query(start: NaiveDate, end: NaiveDate, extra: &str) -> String {
    let after = end.succ_opt().unwrap_or(end);
    format!(
        "/calendar?start={}&end={}&unmonitored=false{extra}",
        start.format("%Y-%m-%d"),
        after.format("%Y-%m-%d")
    )
}
