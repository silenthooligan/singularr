//! What is asked of a manager: an interactive search (a read, but it asks every indexer), a
//! grab, a search command, an import of a refused download as it is, a removal from the queue.
//! Every one but the interactive search is an act of the outbox (`acts`). It is refused here
//! before anything is enqueued while the manager's access is `read`. Its delivery checks the
//! access again when it sends (`core::outbound` holds the line on the way out). A second search
//! of a title is refused while the first is asked.

use super::acts;
use super::model::{
    ActAnswer, ManagerScore, MovieImportOption, ProfileRef, ReleaseList, SearchManager,
    SearchScope, SearchTitle,
};
use super::verdict::{Held, Judge, counts};
use crate::catalog::model::{CopyQuery, TitleKind};
use crate::catalog::store::{self as catalog_store, CopyRow};
use crate::core::auth::Caller;
use crate::core::config::Config;
use crate::core::model::{Area, Need, Paging};
use crate::core::outbox::NewAct;
use crate::engines::ImportMode;
use crate::engines::access::read_only_words;
use crate::engines::arr::{self, SEARCH_MAX};
use crate::engines::service::{EngineSet, SearchHold};
use crate::engines::{EngineError, ImportFile, LibraryEngine, ManagerAct, ReleaseScope};
use crate::lifecycle::model::Download;
use crate::lifecycle::store as downloads_store;
use crate::policy::{ActivePolicy, first_lane_of_arr, held_context};
use chrono::Utc;
use serde_json::Value;
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

/// The most titles and episodes one search from the wanted list names.
pub const SEARCH_MANY_MAX: usize = 50;

/// Why an ask was not made, or did not go through.
#[derive(Debug, thiserror::Error)]
pub enum AcquireError {
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    MissingProfile(String),
    #[error("{0}")]
    BadRequest(String),
    /// The manager's access is `read`: nothing was sent.
    #[error("{0}")]
    NotAllowed(String),
    /// The caller is a key whose grants leave the act out: nothing was asked.
    #[error("{0}")]
    Forbidden(String),
    /// Another search of the title runs now.
    #[error("{0}")]
    Busy(String),
    #[error("{0}")]
    NotOffered(String),
    /// The manager said no, in its words.
    #[error("{0}")]
    Refused(String),
    #[error("{0}")]
    Upstream(String),
    #[error(transparent)]
    Db(#[from] sqlx::Error),
}

use AcquireError::{BadRequest, Busy, NotFound, NotOffered, Upstream};

/// The title an ask is for, with the manager that holds it and what its releases are judged
/// with.
#[derive(Debug, Clone)]
pub struct Target {
    pub title_id: i64,
    selected_copy: Option<CopyRow>,
    pub card: SearchTitle,
    pub tmdb_id: Option<i64>,
    /// The manager's integration id, and its own id of the title.
    pub manager: String,
    pub engine_title_id: i64,
    pub library: String,
    pub lane: Option<String>,
    pub manager_profile: Option<String>,
    pub tags: Vec<String>,
    pub original_language: Option<String>,
}

pub(crate) fn releases_key(title: i64, manager: &str, remote: i64, copy: i64) -> String {
    format!("{title}:{manager}:{remote}:{copy}")
}

impl Target {
    fn releases_key(&self) -> String {
        releases_key(
            self.title_id,
            &self.manager,
            self.engine_title_id,
            self.selected_copy.as_ref().map_or(0, |c| c.id),
        )
    }

    fn check_scope(&self, season: Option<i32>, episodes: &[i32]) -> Result<(), AcquireError> {
        if let Some(c) = &self.selected_copy
            && !self.is_movie()
            && (episodes.is_empty()
                || season.is_none()
                || season != c.season_number
                || !episodes.iter().all(|e| c.episode_numbers.contains(e)))
        {
            return Err(BadRequest(
                "The selected file does not cover this scope.".to_string(),
            ));
        }
        Ok(())
    }

    fn is_movie(&self) -> bool {
        self.card.kind == TitleKind::Movie.as_str()
    }
}

/// One entry of a search from the wanted list: a movie, or one episode of a show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WantedItem {
    /// The title's id: `movie-603`, `show-1396`, or its catalog number.
    pub title: String,
    pub season: Option<i32>,
    pub episode: Option<i32>,
}

/// The key a title is held and kept under while it is searched.
fn key(title_id: i64) -> String {
    format!("title:{title_id}")
}

fn file_name(path: &str) -> String {
    path.rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .to_string()
}

/// A file held now, from the catalog's row of it.
fn held_of(row: CopyRow, tags: &[String]) -> Held {
    let ctx = held_context(
        &row.relative_path,
        row.size_bytes,
        tags,
        row.original_language.as_deref(),
        &row.languages,
        row.media_info.as_ref(),
        row.indexer_flags.as_deref(),
    );
    Held {
        copy_id: row.id,
        file: file_name(&row.relative_path),
        release: row.release_name.clone(),
        season: row.season_number,
        episodes: row.episode_numbers.clone(),
        size: row.size_bytes,
        edition: row.edition_label.clone(),
        parsed: row.held(),
        ctx,
        manager: ManagerScore {
            quality: row.arr_quality.clone(),
            score: row.arr_score,
            formats: row.arr_custom_formats.clone(),
        },
    }
}

/// The files of a download to import as they are: those the manager matched to a title (a
/// movie, or a show's episodes) and gave a quality, never a sample. A movie takes one
/// file only after it is selected. A file without the download's id gets it as the manager wrote it.
pub fn files_to_import(
    kind: TitleKind,
    download_id: &str,
    offer: Vec<ImportFile>,
) -> Vec<ImportFile> {
    let mut usable: Vec<ImportFile> = offer
        .into_iter()
        .filter(|f| f.title_id.is_some() && f.quality.is_some())
        .filter(|f| kind == TitleKind::Movie || !f.episode_ids.is_empty())
        .filter(|f| {
            !f.rejections
                .iter()
                .any(|r| r.to_ascii_lowercase().contains("sample"))
        })
        .map(|mut f| {
            if f.download_id.is_none() {
                f.download_id = Some(download_id.trim().to_string());
            }
            f
        })
        .collect();
    if kind == TitleKind::Movie {
        usable.sort_by(|a, b| a.path.cmp(&b.path));
    }
    usable
}

struct ImportOffer {
    d: Download,
    owner: String,
    files: Vec<ImportFile>,
    options: Vec<MovieImportOption>,
    kind: TitleKind,
    mode: ImportMode,
}

/// An ask of a manager, ready for the outbox: its act and the answer the route gives once the
/// manager took it. The act's id and the command come from the act.
#[derive(Debug, Clone)]
pub struct Ask {
    pub act: NewAct,
    pub answer: ActAnswer,
}

/// What every ask is made with.
pub struct Asker<'a> {
    pub pool: &'a PgPool,
    pub engines: &'a EngineSet,
    pub config: &'a Config,
    pub policy: &'a Arc<ActivePolicy>,
    /// Who asks: the owner, or a key whose grants cover each act it asks.
    pub caller: &'a Caller,
    /// Who asks, as the journal names actors: `user:<address>`, `key:<id>:<name>`.
    pub actor: &'a str,
}

impl<'a> Asker<'a> {
    fn name(&self, id: &str) -> String {
        self.config
            .integration(id)
            .map(|i| i.name.clone())
            .unwrap_or_else(|| id.to_string())
    }

    fn manager(&self, id: &str) -> Result<&Arc<dyn LibraryEngine>, AcquireError> {
        self.engines
            .arr(id)
            .ok_or_else(|| NotFound(format!("{} is not configured.", self.name(id))))
    }

    /// Nothing is asked of a manager for a key whose grants leave the act out (`acquire`, whole or
    /// narrowed to the manager's action), nor by anyone while the act's action is read.
    fn may_act(&self, id: &str, action: &str) -> Result<(), AcquireError> {
        if let Err(e) = self.caller.may(Need::act(Area::Acquire, id, action)) {
            return Err(AcquireError::Forbidden(e.to_string()));
        }
        if self.engines.access.allows(id, action) {
            Ok(())
        } else {
            Err(AcquireError::NotAllowed(self.read_only(id, action)))
        }
    }

    /// A refused act on a manager, in words: `Remove a download is read-only on Radarr.`
    fn read_only(&self, id: &str, action: &str) -> String {
        read_only_words(self.engines.access.of(id).label(action), &self.name(id))
    }

    /// A manager that could not be read: one sentence. The error goes to the log: it may name a
    /// host, a status or a path.
    fn upstream(&self, id: &str) -> impl Fn(EngineError) -> AcquireError {
        let name = self.name(id);
        move |e| {
            tracing::warn!(manager = %name, error = %e, "the manager could not be read");
            Upstream(format!("Could not reach {name}."))
        }
    }

    fn busy(&self, title: &str) -> AcquireError {
        Busy(format!("A search of {title} is running."))
    }

    /// The title of an id (`movie-603`, `show-1396`, or a catalog number) and the first
    /// configured manager that holds it.
    pub async fn target(&self, id: &str, copy_id: Option<i64>) -> Result<Target, AcquireError> {
        let id = id.trim();
        let unknown = || NotFound(format!("There is no title `{id}` in the library."));
        let title_id = match id.parse::<i64>() {
            Ok(n) if n > 0 => n,
            _ => {
                let (kind, tmdb) = id
                    .split_once('-')
                    .and_then(|(k, n)| Some((k, n.parse::<i64>().ok().filter(|n| *n > 0)?)))
                    .filter(|(k, _)| matches!(*k, "movie" | "show"))
                    .ok_or_else(|| {
                        BadRequest(format!(
                            "`{id}` is not a title id such as movie-603 or show-1396."
                        ))
                    })?;
                catalog_store::title_links(self.pool, &[tmdb], &[])
                    .await?
                    .into_iter()
                    .find(|l| l.kind == kind && l.tmdb_id == Some(tmdb))
                    .map(|l| l.id)
                    .ok_or_else(unknown)?
            }
        };
        let row = catalog_store::title(self.pool, title_id)
            .await?
            .ok_or_else(unknown)?;
        let selected_copy = match copy_id {
            Some(copy) => Some(
                catalog_store::copy(self.pool, copy)
                    .await?
                    .filter(|c| c.title_id == title_id)
                    .ok_or_else(|| NotFound("This title does not hold that file.".to_string()))?,
            ),
            None => None,
        };
        let facts = catalog_store::title_engines(self.pool, title_id)
            .await?
            .into_iter()
            .find(|e| {
                self.engines.arr(&e.engine).is_some()
                    && selected_copy.as_ref().is_none_or(|c| {
                        c.engine == e.engine
                            && c.engine_title_id == e.engine_title_id
                            && c.library_id == e.library
                    })
            })
            .ok_or_else(|| NotFound(format!("No manager holds {}.", row.title)))?;
        Ok(Target {
            selected_copy,
            title_id,
            card: SearchTitle {
                id: row.tmdb_id.map(|t| format!("{}-{t}", row.kind)),
                kind: row.kind.clone(),
                title: row.title.clone(),
                year: row.year,
            },
            tmdb_id: row.tmdb_id,
            manager: facts.engine,
            engine_title_id: facts.engine_title_id,
            library: facts.library,
            lane: facts.lane,
            manager_profile: facts.profile,
            tags: facts.tags,
            original_language: row.original_language,
        })
    }

    fn manager_view(&self, id: &str) -> SearchManager {
        SearchManager {
            can_grab: self.may_act(id, acts::GRAB).is_ok(),
            id: id.to_string(),
            name: self.name(id),
            access: self.engines.access.of(id).access.as_str().to_string(),
        }
    }

    /// The manager's ids of a season's episodes, by their numbers.
    async fn episode_ids(
        &self,
        engine: &Arc<dyn LibraryEngine>,
        t: &Target,
        season: i32,
        numbers: &[i32],
    ) -> Result<Vec<i64>, AcquireError> {
        let name = self.name(&t.manager);
        let listed = engine
            .episodes(t.engine_title_id, Some(season))
            .await
            .map_err(self.upstream(&t.manager))?;
        numbers
            .iter()
            .map(|n| {
                listed
                    .iter()
                    .find(|e| e.season == season && e.number == *n)
                    .map(|e| e.id)
                    .ok_or_else(|| {
                        NotFound(format!(
                            "{name} has no episode S{season:02}E{n:02} of {}.",
                            t.card.title
                        ))
                    })
            })
            .collect()
    }

    /// The files held now for what is searched: the manager's files of the movie, of the
    /// season, or of the one episode.
    async fn held(
        &self,
        t: &Target,
        season: Option<i32>,
        episode: Option<i32>,
    ) -> Result<Vec<Held>, AcquireError> {
        if let Some(c) = &t.selected_copy {
            return Ok(vec![held_of(c.clone(), &t.tags)]);
        }
        let q = CopyQuery {
            library: Some(t.library.clone()),
            season,
            page: None,
            per_page: None,
        };
        let mut held = Vec::new();
        let mut page = 1;
        loop {
            let paging = Paging::new(Some(page), Some(200));
            let (rows, total) =
                catalog_store::title_copies(self.pool, t.title_id, &q, paging).await?;
            let end = paging.offset() + rows.len() as i64;
            let empty = rows.is_empty();
            held.extend(
                rows.into_iter()
                    .filter(|r| r.engine == t.manager && r.engine_title_id == t.engine_title_id)
                    .filter(|r| episode.is_none_or(|e| r.episode_numbers.contains(&e)))
                    .map(|r| held_of(r, &t.tags)),
            );
            if empty || end >= total {
                break;
            }
            page += 1;
        }
        Ok(held)
    }

    /// The interactive search: every release the manager's indexers offer for the movie, a
    /// season or one episode, each with Singularr's verdict beside the manager's, and the files
    /// held now. It is a read and passes under read access; what it found is kept for a grab.
    pub async fn releases(
        &self,
        t: &Target,
        season: Option<i32>,
        episode: Option<i32>,
    ) -> Result<ReleaseList, AcquireError> {
        let engine = self.manager(&t.manager)?;
        let name = self.name(&t.manager);
        t.check_scope(season, episode.as_slice())?;
        if t.is_movie() && (season.is_some() || episode.is_some()) {
            return Err(BadRequest("A movie has no seasons.".to_string()));
        }
        if !t.is_movie() && season.is_none() {
            return Err(BadRequest("`season` is needed for a show.".to_string()));
        }
        let policy = &self.policy.policy;
        let lane_id = t
            .lane
            .clone()
            .or_else(|| first_lane_of_arr(policy, &t.manager));
        let lane = lane_id
            .as_deref()
            .and_then(|l| policy.lane(l))
            .ok_or_else(|| {
                AcquireError::MissingProfile(format!(
                    "No active local profile for {name} ({}). Match its profile in Rules, sync titles and try again.",
                    t.manager
                ))
            })?;
        let _hold = self
            .engines
            .searches
            .hold(&[key(t.title_id)])
            .ok_or_else(|| self.busy(&t.card.title))?;
        let scope = match (season, episode) {
            (Some(season), Some(number)) => ReleaseScope::Episode {
                episode: self.episode_ids(engine, t, season, &[number]).await?[0],
            },
            (Some(season), None) => ReleaseScope::Season {
                series: t.engine_title_id,
                season,
            },
            _ => ReleaseScope::Movie {
                movie: t.engine_title_id,
            },
        };
        let started = Instant::now();
        let found = match engine.releases(scope).await {
            Ok(Some(found)) => found,
            Ok(None) => {
                return Err(NotOffered(format!(
                    "Interactive search not supported by {name}."
                )));
            }
            Err(e) => {
                tracing::warn!(manager = %name, error = %e, "the manager's search could not be read");
                return Err(Upstream(format!("Could not reach {name}.")));
            }
        };
        let took = i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX);
        let held = self.held(t, season, episode).await?;
        let editions = crate::policy::load_editions(&self.config.editions_path)
            .map_err(|e| BadRequest(e.to_string()))?
            .0;
        let judge = Judge {
            editions: &editions.list,
            policy,
            lane,
            tags: &t.tags,
            original_language: t.original_language.as_deref(),
            held: &held,
            season,
            episode,
        };
        let releases = judge.all(&found);
        self.engines
            .searches
            .keep_scope(&t.releases_key(), (season, episode), found);
        Ok(ReleaseList {
            title: t.card.clone(),
            manager: self.manager_view(&t.manager),
            scope: SearchScope { season, episode },
            searched: Utc::now(),
            took,
            profile: Some(ProfileRef {
                id: lane.id.clone(),
                label: lane.label.clone(),
                manager_profile: t.manager_profile.clone(),
                fallback: t.lane.is_none(),
                mapping_current: t
                    .manager_profile
                    .as_deref()
                    .and_then(|name| policy.lane_for_arr(&t.manager, name))
                    .is_some_and(|mapped| mapped.id == lane.id),
                min_score: lane.min_score,
                cutoff: (lane.cutoff_score != i32::MAX).then_some(lane.cutoff_score),
            }),
            held: held.iter().map(|h| judge.held_view(h)).collect(),
            counts: counts(&releases),
            releases,
        })
    }

    /// The title an act is for, as its request keeps it.
    fn title_value(t: &Target) -> Value {
        acts::title_json(
            t.title_id,
            &t.card.kind,
            t.tmdb_id,
            &t.card.title,
            t.card.year,
        )
    }

    /// A grab of a release the last search of the title found, ready for the outbox. `again`: a
    /// grab of it on purpose, although one went through lately.
    pub fn grab(
        &self,
        t: &Target,
        guid: &str,
        indexer_id: i64,
        again: bool,
    ) -> Result<Ask, AcquireError> {
        self.may_act(&t.manager, acts::GRAB)?;
        self.manager(&t.manager)?;
        let release = self
            .engines
            .searches
            .found(&t.releases_key(), guid, indexer_id)
            .ok_or_else(|| NotFound("Not in the last search of this title.".to_string()))?;
        let name = self.name(&t.manager);
        Ok(Ask {
            act: acts::grab(
                &t.manager,
                &name,
                Self::title_value(t),
                t.engine_title_id,
                &release,
                self.actor,
                again,
            ),
            answer: ActAnswer {
                act: acts::GRAB.to_string(),
                manager: t.manager.clone(),
                title: Some(t.card.clone()),
                detail: release.name,
                command: None,
                act_id: 0,
                state: String::new(),
                earlier: false,
                confirmed_at: None,
            },
        })
    }

    /// A search for the title, ready for the outbox: a movie, a whole show, a season or episodes
    /// of a season. The hold that comes with it keeps a second search of the title out while it
    /// is asked.
    pub async fn search(
        &self,
        t: &Target,
        season: Option<i32>,
        episodes: &[i32],
    ) -> Result<(Ask, SearchHold<'a>), AcquireError> {
        self.may_act(&t.manager, acts::SEARCH)?;
        let engine = self.manager(&t.manager)?;
        t.check_scope(season, episodes)?;
        if episodes.len() > SEARCH_MAX {
            return Err(BadRequest(format!(
                "At most {SEARCH_MAX} episodes are searched at once."
            )));
        }
        let hold = self
            .engines
            .searches
            .hold(&[key(t.title_id)])
            .ok_or_else(|| self.busy(&t.card.title))?;
        let call = if t.is_movie() {
            if season.is_some() || !episodes.is_empty() {
                return Err(BadRequest("A movie has no seasons.".to_string()));
            }
            ManagerAct::SearchMovies {
                movies: vec![t.engine_title_id],
            }
        } else {
            match (season, episodes.is_empty()) {
                (None, true) => ManagerAct::SearchSeries {
                    series: t.engine_title_id,
                },
                (None, false) => {
                    return Err(BadRequest("`episodes` needs their `season`.".to_string()));
                }
                (Some(season), true) => ManagerAct::SearchSeason {
                    series: t.engine_title_id,
                    season,
                },
                (Some(season), false) => ManagerAct::SearchEpisodes {
                    episodes: self.episode_ids(engine, t, season, episodes).await?,
                },
            }
        };
        let name = self.name(&t.manager);
        let command = arr::command_name(&call).unwrap_or("search");
        let ask = Ask {
            act: acts::search(
                &t.manager,
                &name,
                &call,
                acts::Searched {
                    title: Some(Self::title_value(t)),
                    season,
                    episodes: episodes.to_vec(),
                    titles: Vec::new(),
                },
                self.actor,
            ),
            answer: ActAnswer {
                act: acts::SEARCH.to_string(),
                manager: t.manager.clone(),
                title: Some(t.card.clone()),
                detail: command.to_string(),
                command: None,
                act_id: 0,
                state: String::new(),
                earlier: false,
                confirmed_at: None,
            },
        };
        Ok((ask, hold))
    }

    /// The download behind a queue row, and the manager that owns it, once the act's action has
    /// write access on that manager.
    async fn owned(&self, hash: &str, action: &str) -> Result<(Download, String), AcquireError> {
        let d = downloads_store::one(self.pool, hash)
            .await?
            .ok_or_else(|| NotFound("There is no such download in the queue.".to_string()))?;
        let owner = d
            .owner
            .clone()
            .filter(|o| self.engines.arr(o).is_some())
            .ok_or_else(|| NotFound("No manager owns this download.".to_string()))?;
        self.may_act(&owner, action)?;
        Ok((d, owner))
    }

    /// The title of a download, as the answer names it and as an act's request keeps it.
    async fn title_of(
        &self,
        title_id: Option<i64>,
    ) -> Result<(Option<SearchTitle>, Option<Value>), AcquireError> {
        let Some(id) = title_id else {
            return Ok((None, None));
        };
        Ok(match catalog_store::title(self.pool, id).await? {
            Some(row) => (
                Some(SearchTitle {
                    id: row.tmdb_id.map(|t| format!("{}-{t}", row.kind)),
                    kind: row.kind.clone(),
                    title: row.title.clone(),
                    year: row.year,
                }),
                Some(acts::title_json(
                    id,
                    &row.kind,
                    row.tmdb_id,
                    &row.title,
                    row.year,
                )),
            ),
            None => (None, None),
        })
    }

    /// An import of a download the manager refused, as it is, ready for the outbox: the files
    /// its manual import offers, in the import mode its download client allows. The manager is
    /// asked by the download id its queue entry carries, in the manager's own case: its lookups
    /// match the id exactly.
    async fn import_offer(&self, hash: &str) -> Result<ImportOffer, AcquireError> {
        let (d, owner) = self.owned(hash, acts::IMPORT).await?;
        let engine = self.manager(&owner)?;
        let name = self.name(&owner);
        let entries = engine
            .queue_entries(&d.hash)
            .await
            .map_err(self.upstream(&owner))?;
        let entry = entries
            .first()
            .ok_or_else(|| NotFound(format!("Not in the queue of {name}.")))?;
        let written = &entry.download_id_as_written;
        let offer = engine
            .import_offer(written)
            .await
            .map_err(self.upstream(&owner))?;
        let kind = engine.engine().kind;
        let mut files = files_to_import(kind, written, offer);
        if kind == TitleKind::Movie {
            if let Some(id) = entry.engine_title_id {
                files.retain(|f| f.title_id == Some(id));
            }
            files.retain(|f| f.download_id.as_deref() == Some(written));
        }
        if files.is_empty() {
            return Err(NotOffered(format!(
                "No file of this download for {name} to import."
            )));
        }
        let mut options = Vec::new();
        if kind == TitleKind::Movie {
            let editions = crate::policy::load_editions(&self.config.editions_path)
                .map_err(|e| BadRequest(e.to_string()))?
                .0;
            let mut naming_enabled = None;
            let mut holdings = std::collections::BTreeMap::new();
            for file in &files {
                let title = file
                    .title_id
                    .ok_or_else(|| NotOffered("The manager did not identify this movie.".into()))?;
                if let std::collections::btree_map::Entry::Vacant(entry) = holdings.entry(title) {
                    if !self.config.movie_folders.roots.is_empty() {
                        let catalog_id: Option<i64> = sqlx::query_scalar("SELECT title_id FROM title_engines WHERE engine=$1 AND engine_title_id=$2")
                            .bind(&owner).bind(title).fetch_optional(self.pool).await?;
                        if let Some(id) = catalog_id {
                            crate::catalog::edition_tags::refresh(
                                self.pool,
                                id,
                                &self.config.movie_folders.roots,
                                self.policy,
                                &self.config.editions_path,
                            )
                            .await?;
                        }
                    }
                    let rows = acts::movie_holdings(self.pool, engine.as_ref(), &owner, title)
                        .await
                        .map_err(NotOffered)?;
                    entry.insert(rows);
                }
                let held = &holdings[&title];
                let name = file_name(&file.path);
                let edition = editions.list.read_file(&name);
                let blocked = held.iter().find(|h| h.key != edition.key);
                let selection = acts::movie_file_selection(&owner, written, file, held);
                if edition.marked && naming_enabled.is_none() {
                    let config = engine.naming().await.map_err(self.upstream(&owner))?;
                    naming_enabled = Some(config.is_some_and(|c| {
                        c.rename
                            && c.movie_file.is_some_and(|s| {
                                s.to_ascii_lowercase().contains("{edition-{edition tags}}")
                            })
                    }));
                }
                let unavailable_reason = blocked.map(|h| {
                    format!(
                        "{} tracks another edition ({}). This import could replace it.",
                        self.name(&owner),
                        h.label
                    )
                }).or_else(|| (edition.marked && naming_enabled == Some(false)).then(||
                    "Enable Rename Movies in Radarr and include {edition-{Edition Tags}} in Standard Movie Format.".into()));
                options.push(MovieImportOption {
                    selection,
                    file_name: name,
                    size_bytes: file.size,
                    edition: if edition.marked {
                        edition.label
                    } else {
                        "Unspecified".into()
                    },
                    replaces: held.first().map(|h| {
                        if h.marked {
                            h.label.clone()
                        } else {
                            "Unspecified edition".into()
                        }
                    }),
                    unavailable_reason,
                });
            }
        }
        Ok(ImportOffer {
            d,
            owner,
            files,
            options,
            kind,
            mode: arr::import_mode(entry),
        })
    }

    pub async fn movie_import_options(
        &self,
        hash: &str,
    ) -> Result<Vec<MovieImportOption>, AcquireError> {
        let offer = self.import_offer(hash).await?;
        if offer.kind != TitleKind::Movie {
            return Err(BadRequest(
                "File selection applies to movie downloads.".into(),
            ));
        }
        Ok(offer.options)
    }

    pub async fn import(&self, hash: &str, selection: Option<&str>) -> Result<Ask, AcquireError> {
        let ImportOffer {
            d,
            owner,
            mut files,
            options,
            kind,
            mode,
        } = self.import_offer(hash).await?;
        let name = self.name(&owner);
        let mut chosen = None;
        if kind == TitleKind::Movie {
            let index = match selection {
                Some(token) => options
                    .iter()
                    .position(|o| o.selection == token)
                    .ok_or_else(|| {
                        NotOffered("The import choices changed. Review the files again.".into())
                    })?,
                None if options.len() == 1 => 0,
                None => {
                    return Err(NotOffered(
                        "Choose the movie file and edition to import.".into(),
                    ));
                }
            };
            if let Some(reason) = &options[index].unavailable_reason {
                return Err(NotOffered(reason.clone()));
            }
            chosen = Some(&options[index]);
            files = vec![files.swap_remove(index)];
        } else if selection.is_some() {
            return Err(BadRequest(
                "File selection applies to movie downloads.".into(),
            ));
        }
        let (card, title) = self.title_of(d.title_id).await?;
        Ok(Ask {
            act: {
                let mut act = acts::import(
                    &owner,
                    &name,
                    title,
                    acts::DownloadRef {
                        hash: &d.hash,
                        name: &d.name,
                    },
                    &files,
                    mode,
                    self.actor,
                );
                act.ask = Some(acts::import_ask(hash, selection));
                if let Some(opt) = chosen {
                    act.request["edition"] = serde_json::json!(opt.edition);
                    act.request["movie_selection"] = serde_json::json!(opt.selection);
                }
                act
            },
            answer: ActAnswer {
                act: acts::IMPORT.to_string(),
                manager: owner,
                title: card,
                detail: d.name,
                command: None,
                act_id: 0,
                state: String::new(),
                earlier: false,
                confirmed_at: None,
            },
        })
    }

    /// A removal of a download from its manager's queue and the download client, ready for the
    /// outbox. With `blocklist` its release is not grabbed again.
    pub async fn remove(
        &self,
        hash: &str,
        blocklist: bool,
        expected: Option<&str>,
    ) -> Result<Ask, AcquireError> {
        let (d, owner) = self.owned(hash, acts::REMOVE).await?;
        let instance = d.instance();
        if expected.is_some_and(|copy| copy != instance) {
            return Err(NotOffered(
                "This download changed. Check the queue again.".into(),
            ));
        }
        let engine = self.manager(&owner)?;
        let name = self.name(&owner);
        let entries = engine
            .queue_entries(&d.hash)
            .await
            .map_err(self.upstream(&owner))?;
        let entry = entries
            .first()
            .ok_or_else(|| NotFound(format!("Not in the queue of {name}.")))?;
        let (card, title) = self.title_of(d.title_id).await?;
        let mut act = acts::remove(
            &owner,
            &name,
            title,
            acts::DownloadRef {
                hash: &d.hash,
                name: &d.name,
            },
            entry.queue_id,
            blocklist,
            self.actor,
        );
        // Record the copy even on legacy calls. Only callers supplying a precondition
        // include it in the idempotency ask. Neither field goes to the manager.
        act.request["instance"] = instance.into();
        act.ask = Some(acts::remove_ask(&d.hash, blocklist, expected));
        Ok(Ask {
            act,
            answer: ActAnswer {
                act: acts::REMOVE.to_string(),
                manager: owner,
                title: card,
                detail: d.name,
                command: None,
                act_id: 0,
                state: String::new(),
                earlier: false,
                confirmed_at: None,
            },
        })
    }

    /// A search for titles of the wanted list, ready for the outbox: movies and single episodes
    /// of shows. One act per manager. Every manager may act before anything is asked. The hold
    /// keeps a second search of the titles out while they are asked.
    pub async fn search_many(
        &self,
        items: &[WantedItem],
    ) -> Result<(Vec<Ask>, SearchHold<'a>), AcquireError> {
        if items.is_empty() || items.len() > SEARCH_MANY_MAX {
            return Err(BadRequest(format!(
                "`items` holds 1 to {SEARCH_MANY_MAX} titles or episodes."
            )));
        }
        let mut wanted: Vec<(Target, Option<(i32, i32)>)> = Vec::new();
        for item in items {
            let t = self.target(&item.title, None).await?;
            let episode = match (t.is_movie(), item.season, item.episode) {
                (true, None, None) => None,
                (true, _, _) => return Err(BadRequest("A movie has no seasons.".to_string())),
                (false, Some(s), Some(e)) => Some((s, e)),
                (false, _, _) => {
                    return Err(BadRequest(format!(
                        "A show is searched by its episodes here: `season` and `episode` of {}.",
                        t.card.title
                    )));
                }
            };
            wanted.push((t, episode));
        }
        for (t, _) in &wanted {
            self.may_act(&t.manager, acts::SEARCH)?;
        }
        let mut keys: Vec<String> = wanted.iter().map(|(t, _)| key(t.title_id)).collect();
        keys.sort();
        keys.dedup();
        let hold = self
            .engines
            .searches
            .hold(&keys)
            .ok_or_else(|| Busy("A search of one of these titles is running.".to_string()))?;
        // By manager, in the order each was first named.
        let mut managers: Vec<String> = Vec::new();
        for (t, _) in &wanted {
            if !managers.contains(&t.manager) {
                managers.push(t.manager.clone());
            }
        }
        let mut asks = Vec::new();
        for manager in managers {
            let engine = self.manager(&manager)?;
            let name = self.name(&manager);
            let mine: Vec<&(Target, Option<(i32, i32)>)> = wanted
                .iter()
                .filter(|(t, _)| t.manager == manager)
                .collect();
            let labels: Vec<String> = mine
                .iter()
                .map(|(t, e)| match e {
                    Some((s, n)) => format!("{} S{s:02}E{n:02}", t.card.title),
                    None => t.card.title.clone(),
                })
                .collect();
            let call = if engine.engine().kind == TitleKind::Movie {
                let mut movies: Vec<i64> = mine.iter().map(|(t, _)| t.engine_title_id).collect();
                movies.sort_unstable();
                movies.dedup();
                ManagerAct::SearchMovies { movies }
            } else {
                // One read of each season's episodes.
                let mut by_season: BTreeMap<(i64, i32), (&Target, Vec<i32>)> = BTreeMap::new();
                for (t, e) in &mine {
                    if let Some((s, n)) = e {
                        by_season
                            .entry((t.engine_title_id, *s))
                            .or_insert((t, Vec::new()))
                            .1
                            .push(*n);
                    }
                }
                let mut episodes = Vec::new();
                for ((_, season), (t, numbers)) in &by_season {
                    episodes.extend(self.episode_ids(engine, t, *season, numbers).await?);
                }
                episodes.sort_unstable();
                episodes.dedup();
                ManagerAct::SearchEpisodes { episodes }
            };
            let command = arr::command_name(&call).unwrap_or("search");
            let mut act = acts::search(
                &manager,
                &name,
                &call,
                acts::Searched {
                    titles: labels,
                    ..acts::Searched::default()
                },
                self.actor,
            );
            act.ask = Some(acts::wanted_ask(items));
            asks.push(Ask {
                act,
                answer: ActAnswer {
                    act: acts::SEARCH.to_string(),
                    manager: manager.clone(),
                    title: None,
                    detail: command.to_string(),
                    command: None,
                    act_id: 0,
                    state: String::new(),
                    earlier: false,
                    confirmed_at: None,
                },
            });
        }
        Ok((asks, hold))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The import override builds its files from what the manual import offered for the
    /// refused download of 24 Nov: its one file, the movie Radarr matched, its quality as Radarr
    /// read it.
    #[test]
    fn the_import_takes_the_file_the_manual_import_offers() {
        let offer: Vec<serde_json::Value> = serde_json::from_str(include_str!(
            "../../tests/fixtures/radarr_manualimport.json"
        ))
        .unwrap();
        assert_eq!(offer.len(), 1);
        let hash = "147E6690379BCAC2718AAA6A0D4089BFED6737B2";
        let file = ImportFile {
            path: offer[0]["path"].as_str().unwrap().to_string(),
            size: offer[0]["size"].as_i64(),
            title_id: offer[0]["movie"]["id"].as_i64(),
            episode_ids: Vec::new(),
            season: None,
            quality: Some(offer[0]["quality"].clone()),
            languages: offer[0]["languages"].clone(),
            release_group: None,
            download_id: None,
            indexer_flags: 1,
            release_type: None,
            rejections: vec![
                offer[0]["rejections"][0]["reason"]
                    .as_str()
                    .unwrap()
                    .to_string(),
            ],
        };
        let sample = ImportFile {
            path: "/downloads/x/Sample/sample.mkv".to_string(),
            size: Some(9_000_000_000_000),
            rejections: vec!["Sample".to_string()],
            ..file.clone()
        };
        let small = ImportFile {
            path: "/downloads/x/extra.mkv".to_string(),
            size: Some(10),
            ..file.clone()
        };
        let unmatched = ImportFile {
            title_id: None,
            ..file.clone()
        };
        let picked = files_to_import(
            TitleKind::Movie,
            hash,
            vec![small, sample, file.clone(), unmatched],
        );
        assert_eq!(picked.len(), 2);
        assert_eq!(picked[0].path, "/downloads/The Devil Wears Prada.mkv");
        assert_eq!(picked[0].download_id.as_deref(), Some(hash));
        assert_eq!(picked[0].title_id, Some(4806));
        // A usenet id keeps the case its manager wrote it in.
        let usenet = files_to_import(
            TitleKind::Movie,
            " SABnzbd_nzo_x7f3k2ab ",
            vec![file.clone()],
        );
        assert_eq!(
            usenet[0].download_id.as_deref(),
            Some("SABnzbd_nzo_x7f3k2ab")
        );
        // A show takes every file that names its episodes.
        let episode = ImportFile {
            episode_ids: vec![16846],
            ..file.clone()
        };
        let shows = files_to_import(TitleKind::Show, hash, vec![episode.clone(), file, episode]);
        assert_eq!(shows.len(), 2);
    }

    #[test]
    fn a_title_is_held_and_kept_by_its_catalog_number() {
        assert_eq!(key(12), "title:12");
        assert_eq!(file_name("/a/b/c.mkv"), "c.mkv");
        assert_eq!(file_name("c.mkv"), "c.mkv");
    }
}
