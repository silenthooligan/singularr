//! The `/api/v1/titles/{id}/monitoring` routes: each Native library's monitoring choice for a
//! movie, a whole show, a season or an episode (GitHub #20), and the state each scope reads
//! (`acquire::wanted`). A change is Singularr's own (`acquire`, narrowed to `monitoring`), taken
//! from the owner's workspace alone when a browser sends it: it writes the choice and journals
//! it, and sends nothing. Monitoring a title the catalog does not hold brings it in, as the media
//! server's pass would. A choice, on or off, holds its title while its library is not archived;
//! Remove from library (`DELETE`, the same grant) takes one library's choices for the title, and
//! the title leaves the catalog only when nothing else holds it. No file is ever touched.

mod backlog;
mod editions;
mod files;
mod profile;
mod retention;
mod schedule;
mod series;
mod subtitle_search;
mod tags;
mod title_lists;
mod transfer;
use super::config::conflict_of;
use super::native_search::title_tags;
use super::routes::{ApiJson, ApiPath, ApiQuery};
use super::state::AppState;
use crate::acquire::wanted::{self, ARCHIVED, Chosen, NO_PROFILE, Reading, Wanted};
use crate::catalog::configuration::Mode;
use crate::catalog::cuts;
use crate::catalog::defined::{self, DefinedLibrary};
use crate::catalog::model::TitleKind;
use crate::catalog::own::{self, Own};
use crate::catalog::store::{self, Choice, Introduced, NewTitle, ServerTitleChange};
use crate::core::auth::Caller;
use crate::core::error::{AppError, AppResult};
use crate::core::http::Problem;
use crate::core::journal::{NewEvent, event};
use crate::core::schema::ProblemDoc;
use crate::metadata::record::{SeasonRecord, TitleRecord};
use crate::workflows::fulfillment::{kept_title, listed_seasons};
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Extension, Json, Router};
use backlog::NativeBacklog;
use chrono::{DateTime, Utc};
use editions::{EditionMonitoring, EditionOption};
use serde::{Deserialize, Serialize};
use serde_json::json;
use series::SeriesCalendar;
use singularr_core::decision::Holding;
use singularr_core::edition::EditionList;
use sqlx::PgPool;
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use utoipa::{IntoParams, OpenApi, ToSchema};

/// At most this many changes in one request: every episode of a long season.
const MAX_CHANGES: usize = 500;

/// Where the owner corrects a match the catalog's identities disagree on.
const CORRECT_MATCH: &str = "Correct the match in the media server or the manager.";

#[derive(Deserialize, IntoParams)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub(super) struct MonitoringQuery {
    /// One library by its id, an archived one too; else every active Native library of the
    /// title's kind.
    library: Option<String>,
    /// A season of a show whose episodes are listed.
    season: Option<i32>,
}

/// One change: its scope (no season for the movie or the whole show, the season alone for a
/// season) and the choice.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct MonitoringChange {
    #[serde(default)]
    season: Option<i32>,
    #[serde(default)]
    episode: Option<i32>,
    monitored: bool,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct MonitoringRequest {
    /// The Native library's id.
    library: String,
    /// Applied together, the broadest scope first: a whole show, then its seasons, then its
    /// episodes.
    changes: Vec<MonitoringChange>,
}

#[derive(Deserialize, IntoParams)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub(super) struct RemoveQuery {
    /// The library the title is removed from: a Native library, or one switched away from Native
    /// whose choices still hold the title.
    library: String,
}

/// A title's monitoring in each Native library of its kind.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct TitleMonitoring {
    /// `movie-603` or `show-1396`.
    title: String,
    /// The title's number in the catalog; null while the catalog does not hold it.
    title_id: Option<i64>,
    libraries: Vec<LibraryMonitoring>,
    /// The quality profiles a title of its kind can have of its own.
    profiles: Vec<ProfileChoice>,
    /// The editions a movie can be asked in. A library can want others, by name.
    #[serde(skip_serializing_if = "Option::is_none")]
    editions: Option<Vec<EditionOption>>,
}

/// A quality profile, by id and name.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct ProfileChoice {
    id: String,
    label: String,
}

/// The choices of one library for a title, and the state of each scope.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct LibraryMonitoring {
    id: String,
    name: String,
    revision: i64,
    /// The quality profile the title is judged by: its own in this library, else the library's.
    profile: Option<String>,
    /// The library's quality profile.
    library_profile: Option<String>,
    /// Whether `profile` is the title's own.
    own_profile: bool,
    /// The folder the title's new folder is made in, of its own; null for the library's first with
    /// room. Only the owner reads folders.
    #[serde(skip_serializing_if = "Option::is_none")]
    own_folder: Option<String>,
    /// The library's folders.
    #[serde(skip_serializing_if = "Option::is_none")]
    folders: Option<Vec<String>>,
    /// Why the library's states read as they do: `Library archived`, `Quality profile
    /// unavailable`; or why the choices read without states: `TMDB record unavailable`, `Edition
    /// list unavailable` (a removal's answer).
    reason: Option<String>,
    /// The movie's or the whole show's own choice.
    monitored: bool,
    /// Whether the library keeps the title: it is not archived and has a choice for the title, on
    /// or off, of any scope. It keeps it until Remove from library or its archiving.
    in_library: bool,
    /// Who made that choice, as the journal names them (a key that does not read the settings
    /// reads the owner as `user:Owner`, another key as `key:API key`), and when.
    #[serde(serialize_with = "singularr_platform::auth::serialize_optional_actor")]
    set_by: Option<String>,
    set_at: Option<DateTime<Utc>>,
    /// Null when it cannot be read: a season's record that TMDB does not give.
    state: Option<Wanted>,
    state_reason: Option<String>,
    /// A movie's editions there: those wanted, each with its state, and those held beside them.
    /// With none wanted, any edition will do.
    #[serde(skip_serializing_if = "Option::is_none")]
    editions: Option<Vec<EditionMonitoring>>,
    /// A show's seasons as its record lists them, the specials (0) first.
    #[serde(skip_serializing_if = "Option::is_none")]
    seasons: Option<Vec<SeasonMonitoring>>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct SeasonMonitoring {
    season: i32,
    name: Option<String>,
    /// The season's choice: its own, else the show's for a regular season.
    monitored: bool,
    state: Option<Wanted>,
    state_reason: Option<String>,
    /// Asked with `season`, or named by a change: its episodes.
    #[serde(skip_serializing_if = "Option::is_none")]
    episodes: Option<Vec<EpisodeMonitoring>>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct EpisodeMonitoring {
    episode: i32,
    title: Option<String>,
    air_date: Option<String>,
    /// The episode's choice: its own, else its season's.
    monitored: bool,
    state: Wanted,
    state_reason: Option<String>,
}

/// The title a path names: `movie-603`, `show-1396`.
fn title_of(id: &str) -> AppResult<(TitleKind, i64)> {
    let pick = || AppError::bad_request("Choose a movie or show by its TMDB ID.");
    let (k, n) = id.split_once('-').ok_or_else(pick)?;
    let kind = match k {
        "movie" => TitleKind::Movie,
        "show" => TitleKind::Show,
        _ => return Err(pick()),
    };
    let tmdb = n
        .parse::<i64>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| AppError::bad_request("Invalid TMDB ID."))?;
    Ok((kind, tmdb))
}

fn unprocessable(code: &str, title: &str, why: String) -> Response {
    let mut p = Problem::new(StatusCode::UNPROCESSABLE_ENTITY, code, title);
    p.detail = Some(why);
    p.into_response()
}

/// A season or an episode the title's record does not list.
fn not_listed(why: String) -> Response {
    unprocessable("singularr.not_listed", "Not listed", why)
}

/// A change no title of its kind can take.
fn invalid(why: &str) -> Response {
    unprocessable("singularr.invalid", "Invalid change", why.to_string())
}

/// What a request does with a library's choices for a title.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Asks {
    Read,
    Change,
    /// Remove from library: also in a library switched away from Native, whose choices still
    /// hold their titles.
    Remove,
}

/// Why a library takes no request for a title of this kind: another kind; not Native, except for
/// a removal; or, for a change or a removal, archived.
fn refused(library: &DefinedLibrary, kind: TitleKind, asks: Asks) -> Option<Response> {
    if asks != Asks::Read && library.archived {
        Some(conflict_of(ARCHIVED, "Choose an active library."))
    } else if library.definition.kind != kind.as_str() {
        Some(conflict_of(
            "Another media type",
            "Choose a Native library for this media type.",
        ))
    } else if asks != Asks::Remove && library.definition.choices.mode != Mode::Native {
        Some(conflict_of(
            "Not a Native library",
            "Choose a Native library for this media type.",
        ))
    } else {
        None
    }
}

/// What a request's changes cannot be, whatever the title's record lists.
fn shape(kind: TitleKind, changes: &[MonitoringChange]) -> Option<Response> {
    if changes.is_empty() || changes.len() > MAX_CHANGES {
        return Some(invalid("Send from 1 to 500 changes."));
    }
    let mut scopes = BTreeSet::new();
    for c in changes {
        let why = match (kind, c.season, c.episode) {
            (TitleKind::Movie, None, None) => None,
            (TitleKind::Movie, _, _) => Some("A movie has no seasons or episodes."),
            (TitleKind::Show, None, Some(_)) => Some("Name the season of the episode."),
            (TitleKind::Show, Some(s), _) if s < 0 => Some("Invalid season."),
            (TitleKind::Show, _, Some(e)) if e < 1 => Some("Invalid episode."),
            _ => None,
        };
        if let Some(why) = why {
            return Some(invalid(why));
        }
        if !scopes.insert((c.season, c.episode)) {
            return Some(invalid("Change each scope once."));
        }
    }
    None
}

/// Whether the owner asks, not a key.
fn owner(caller: &Caller) -> bool {
    caller.owner_only("A title's folder").is_ok()
}

/// A library's name: its display name, else its id.
fn library_name(library: &DefinedLibrary) -> String {
    library.name()
}

/// The edition list a title's files are read by. A change reads it before anything is written,
/// so a list that cannot be read refuses the change instead of failing its answer.
fn edition_list(s: &AppState) -> AppResult<EditionList> {
    crate::policy::load_editions(&s.config.editions_path)
        .map(|(editions, _)| editions.list)
        .map_err(|_| AppError::Internal("The edition list could not be read.".into()))
}

/// A title whose identities disagree in the catalog: which ids collide, and where the match is
/// corrected. Nothing is monitored.
fn conflicting(why: &str) -> Response {
    conflict_of("Conflicting titles", &format!("{why} {CORRECT_MATCH}"))
}

/// `title_removed` for a title that left the catalog when a Native library let it go: Remove from
/// library, or, with `archived`, the library's archiving.
pub(super) fn title_left(
    gone: &ServerTitleChange,
    library: &DefinedLibrary,
    actor: &str,
    archived: bool,
) -> NewEvent {
    let mut body = json!({
        "title_id": gone.id,
        "kind": gone.kind,
        "title": gone.title,
        "tmdb_id": gone.tmdb_id,
        "library": library.id,
        "library_name": library_name(library),
        "source": "monitoring",
        "gone_from_catalog": true,
    });
    if archived {
        body["archived"] = json!(true);
    }
    event("title_removed", "title", gone.id, actor, body)
}

/// The active Native libraries of a kind, by name.
async fn native_libraries(pool: &PgPool, kind: TitleKind) -> AppResult<Vec<DefinedLibrary>> {
    Ok(defined::active(pool)
        .await?
        .into_iter()
        .filter(|l| l.definition.kind == kind.as_str() && l.definition.choices.mode == Mode::Native)
        .map(|l| DefinedLibrary {
            id: l.id,
            revision: l.revision,
            archived: false,
            definition: l.definition,
        })
        .collect())
}

/// The seasons' records a request read, each once: `None` for one TMDB did not give.
type SeasonRecords = BTreeMap<i32, Option<SeasonRecord>>;

/// Why a library's choices read without states: TMDB has no record of the title, or did not
/// answer and nothing is stored.
const NO_RECORD: &str = "TMDB record unavailable";
/// Why a removal's answer reads without states: the edition list could not be read.
const NO_EDITIONS: &str = "Edition list unavailable";

/// What a view reads besides the libraries: the title's record and the edition list, else why
/// they were not read; the seasons named, with the records of those already read; and whether the
/// caller is the owner, who reads the folders too.
struct Reads<'a> {
    owner: bool,
    read: Result<(&'a TitleRecord, &'a EditionList), &'static str>,
    named: &'a BTreeSet<i32>,
    seasons: &'a mut SeasonRecords,
}

/// A title's profile and folder in one library as the answer gives them.
struct Settings {
    profile: Option<String>,
    library_profile: Option<String>,
    own_profile: bool,
    own_folder: Option<String>,
    folders: Option<Vec<String>>,
}

impl Settings {
    fn of(library: &DefinedLibrary, own: Option<&Own>, owner: bool) -> Settings {
        let definition = &library.definition;
        let mine = own.and_then(|o| o.profile.clone());
        Settings {
            own_profile: mine.is_some(),
            profile: mine.or_else(|| definition.choices.profile.clone()),
            library_profile: definition.choices.profile.clone(),
            own_folder: own
                .filter(|_| owner)
                .and_then(|o| o.folder(&definition.destinations))
                .map(crate::import::destination_path),
            folders: owner.then(|| {
                definition
                    .destinations
                    .iter()
                    .map(crate::import::destination_path)
                    .collect()
            }),
        }
    }
}

/// The title's choices and states in each library given, with the episodes of the seasons named.
async fn view(
    s: &AppState,
    kind: TitleKind,
    tmdb: i64,
    libraries: Vec<DefinedLibrary>,
    reads: Reads<'_>,
) -> AppResult<TitleMonitoring> {
    let Reads {
        owner,
        read,
        named,
        seasons,
    } = reads;
    let pool = &s.pool;
    let mut own: BTreeMap<String, Own> = BTreeMap::new();
    let ids = {
        let mut conn = pool.acquire().await?;
        for library in &libraries {
            let kept = own::of(&mut conn, &library.id, kind.as_str(), &[tmdb]).await?;
            own.extend(kept.into_iter().map(|o| (library.id.clone(), o)));
        }
        store::titles_by_tmdb(&mut conn, kind.as_str(), tmdb).await?
    };
    let settings = |library: &DefinedLibrary| Settings::of(library, own.get(&library.id), owner);
    let title_id = match ids.as_slice() {
        [id] => Some(*id),
        _ => None,
    };
    let mut answer = TitleMonitoring {
        title: format!("{}-{tmdb}", kind.as_str()),
        title_id,
        libraries: Vec::with_capacity(libraries.len()),
        profiles: profile::choices(s, kind),
        editions: match (kind, &read) {
            (TitleKind::Movie, Ok((_, list))) => Some(editions::options(list)),
            _ => None,
        },
    };
    if libraries.is_empty() {
        return Ok(answer);
    }
    let rows = store::monitoring_rows(pool, kind.as_str(), tmdb).await?;
    let (record, editions) = match read {
        Ok(read) => read,
        // Each library's choices without states, so the title can still be removed from it.
        Err(why) => {
            for library in libraries {
                let own: Vec<&store::MonitoringRow> =
                    rows.iter().filter(|r| r.library_id == library.id).collect();
                let chosen = Chosen::of(own.iter().copied());
                let title_row = own.iter().find(|r| r.season.is_none());
                let set = settings(&library);
                answer.libraries.push(LibraryMonitoring {
                    name: library_name(&library),
                    profile: set.profile,
                    library_profile: set.library_profile,
                    own_profile: set.own_profile,
                    own_folder: set.own_folder,
                    folders: set.folders,
                    reason: Some(if library.archived { ARCHIVED } else { why }.to_string()),
                    monitored: chosen.title == Some(true),
                    in_library: !library.archived && !own.is_empty(),
                    set_by: title_row.map(|r| r.set_by.clone()),
                    set_at: title_row.map(|r| r.set_at),
                    state: None,
                    state_reason: None,
                    editions: None,
                    seasons: None,
                    id: library.id,
                    revision: library.revision,
                });
            }
            return Ok(answer);
        }
    };
    let active = s.policy.current();
    let tags = match title_id {
        Some(id) => title_tags(pool, id).await?,
        None => Vec::new(),
    };
    let records = s.metadata.records(pool);
    let now = Utc::now();
    for library in libraries {
        let own: Vec<&store::MonitoringRow> =
            rows.iter().filter(|r| r.library_id == library.id).collect();
        let chosen = Chosen::of(own.iter().copied());
        let title_row = own.iter().find(|r| r.season.is_none());
        let set = settings(&library);
        let lane = set.profile.as_deref().and_then(|p| active.policy.lane(p));
        let reason = if library.archived {
            Some(ARCHIVED)
        } else if lane.is_none() {
            Some(NO_PROFILE)
        } else {
            None
        };
        // An archived library holds nothing: what it monitors reads with its reason.
        let mark = |r: Reading| {
            if library.archived && r.state != Wanted::Unmonitored {
                Reading {
                    reason: Some(ARCHIVED),
                    ..r
                }
            } else {
                r
            }
        };
        let mut cuts_there = None;
        let (state, season_views) = match kind {
            TitleKind::Movie => {
                let held = wanted::holding(pool, &library, title_id, None, editions, &tags).await?;
                let out = wanted::released(&record.dates, now);
                let on = chosen.title == Some(true);
                let wants = cuts::of(pool, &library.id, tmdb).await?;
                cuts_there = Some(editions::listed(&wants, &held, editions, |mine, cut| {
                    let lane = wanted::lane_of(cut, &active.policy, lane);
                    mark(wanted::movie_state(on, out, mine, &active.policy, lane))
                }));
                if let Some((key, minutes)) = cuts::unlike_listed(pool, &library.id, tmdb).await? {
                    let mut there = cuts_there.iter_mut().flatten();
                    if let Some(edition) = there.find(|e| e.key == key) {
                        edition.off_by = Some(minutes);
                    }
                }
                let parts = wanted::parts(&wants, &held);
                let r = wanted::movie_overall(on, out, &parts, &active.policy, lane);
                (Some(mark(r)), None)
            }
            TitleKind::Show => {
                let mut held = None;
                let mut list = Vec::new();
                let mut parts = Vec::new();
                let mut unread = false;
                for summary in record.seasons.iter().flatten() {
                    let n = summary.number;
                    let monitored = chosen.season(n);
                    let covered = chosen.touches(n);
                    let listing = named.contains(&n);
                    let mut line = SeasonMonitoring {
                        season: n,
                        name: summary.name.clone(),
                        monitored,
                        state: Some(Wanted::Unmonitored),
                        state_reason: None,
                        episodes: None,
                    };
                    if !covered && !listing {
                        list.push(line);
                        continue;
                    }
                    if let Entry::Vacant(slot) = seasons.entry(n) {
                        let read = match records.season(tmdb, n).await {
                            Ok(r) => Some(r),
                            Err(error) => {
                                tracing::debug!(%error, tmdb, season = n, "season record unread");
                                None
                            }
                        };
                        slot.insert(read);
                    }
                    let Some(season) = seasons.get(&n).and_then(Option::as_ref) else {
                        unread |= covered;
                        line.state = None;
                        list.push(line);
                        continue;
                    };
                    let show = match held.take() {
                        Some(h) => h,
                        None => {
                            wanted::show_holding(pool, &library, title_id, editions, &tags).await?
                        }
                    };
                    let mut readings = Vec::with_capacity(season.episodes.len());
                    let mut episodes = Vec::with_capacity(season.episodes.len());
                    for e in &season.episodes {
                        let monitored = chosen.episode(n, e.number);
                        let r = mark(wanted::episode_state(
                            monitored,
                            wanted::aired(e.air_date.as_deref(), now),
                            &show.episode(n, e.number),
                            &active.policy,
                            lane,
                        ));
                        readings.push(r);
                        episodes.push(EpisodeMonitoring {
                            episode: e.number,
                            title: e.title.clone(),
                            air_date: e.air_date.clone(),
                            monitored,
                            state: r.state,
                            state_reason: r.reason.map(str::to_string),
                        });
                    }
                    held = Some(show);
                    // A monitored season that lists no episode yet has nothing aired.
                    let r = wanted::overall(readings).unwrap_or_else(|| {
                        if monitored && season.episodes.is_empty() {
                            mark(Reading::of(Wanted::Unaired))
                        } else {
                            Reading::of(Wanted::Unmonitored)
                        }
                    });
                    parts.push(r);
                    line.state = Some(r.state);
                    line.state_reason = r.reason.map(str::to_string);
                    line.episodes = listing.then_some(episodes);
                    list.push(line);
                }
                let regular = record.seasons.iter().flatten().any(|s| s.number > 0);
                let state = match wanted::overall(parts) {
                    Some(r) => Some(r),
                    None if unread => None,
                    None if chosen.title == Some(true) && !regular => {
                        Some(mark(Reading::of(Wanted::Unaired)))
                    }
                    None => Some(Reading::of(Wanted::Unmonitored)),
                };
                (state, Some(list))
            }
        };
        answer.libraries.push(LibraryMonitoring {
            name: library_name(&library),
            id: library.id,
            revision: library.revision,
            profile: set.profile,
            library_profile: set.library_profile,
            own_profile: set.own_profile,
            own_folder: set.own_folder,
            folders: set.folders,
            reason: reason.map(str::to_string),
            monitored: chosen.title == Some(true),
            in_library: !library.archived && !own.is_empty(),
            set_by: title_row.map(|r| r.set_by.clone()),
            set_at: title_row.map(|r| r.set_at),
            state: state.map(|r| r.state),
            state_reason: state.and_then(|r| r.reason).map(str::to_string),
            editions: cuts_there,
            seasons: season_views,
        });
    }
    Ok(answer)
}

/// A title's monitoring: for each active Native library of its kind (with `library`, that one,
/// archived too), the choice and the state of the movie, or of the show and each season, and with
/// `season` that season's episodes. Nothing is sent: TMDB's records are read through the cache.
/// A title TMDB has no record of, or none while TMDB does not answer, reads each library's choice
/// without states (`TMDB record unavailable`), so it can still be removed from the library.
#[utoipa::path(get, path = "/api/v1/titles/{id}/monitoring", tag = "acquire",
    params(("id" = String, Path, description = "movie or show and TMDB ID"), MonitoringQuery),
    responses((status = 200, body = TitleMonitoring), (status = 400, body = ProblemDoc),
        (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc),
        (status = 404, description = "No such library", body = ProblemDoc),
        (status = 409, description = "The library is not a Native library of this kind", body = ProblemDoc),
        (status = 422, description = "A season the title's record does not list", body = ProblemDoc)))]
async fn monitoring_get(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
    ApiQuery(q): ApiQuery<MonitoringQuery>,
) -> AppResult<Response> {
    let (kind, tmdb) = title_of(&id)?;
    let libraries = match q.library.as_deref() {
        Some(id) => {
            let library = {
                let mut conn = s.pool.acquire().await?;
                defined::read(&mut conn, id).await?
            }
            .ok_or_else(|| AppError::not_found("This library does not exist."))?;
            if let Some(problem) = refused(&library, kind, Asks::Read) {
                return Ok(problem);
            }
            vec![library]
        }
        None => native_libraries(&s.pool, kind).await?,
    };
    // Without a Native library of its kind, the title has nothing to read.
    let record = if libraries.is_empty() {
        None
    } else {
        match s.metadata.records(&s.pool).title(kind, tmdb).await {
            Ok(record) => Some(record),
            Err(AppError::NotFound(_) | AppError::Upstream(_)) => None,
            Err(error) => return Err(error),
        }
    };
    if let Some(season) = q.season
        && record
            .as_ref()
            .is_some_and(|r| !listed_seasons(r).contains(&season))
    {
        return Ok(not_listed(format!(
            "Season {season} is not listed for this title."
        )));
    }
    let editions = record.as_ref().map(|_| edition_list(&s)).transpose()?;
    let named: BTreeSet<i32> = q.season.into_iter().collect();
    let reads = Reads {
        owner: owner(&caller),
        read: record.as_ref().zip(editions.as_ref()).ok_or(NO_RECORD),
        named: &named,
        seasons: &mut SeasonRecords::new(),
    };
    let answer = view(&s, kind, tmdb, libraries, reads).await?;
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(answer)).into_response())
}

/// Change a title's monitoring in one Native library: each change in one transaction, the
/// broadest scope first. A whole show's choice replaces its regular seasons' and their episodes'
/// choices, a season's its episodes'; an episode's changes that episode alone. One
/// `monitoring_changed` per change; the same request again writes and journals nothing.
/// Monitoring a title the catalog does not hold brings it in (`title_added`). Nothing is searched,
/// grabbed or sent to an integration.
#[utoipa::path(put, path = "/api/v1/titles/{id}/monitoring", tag = "acquire",
    params(("id" = String, Path, description = "movie or show and TMDB ID")),
    request_body = MonitoringRequest,
    responses((status = 200, description = "The library's choices and states now", body = TitleMonitoring),
        (status = 400, body = ProblemDoc), (status = 401, body = ProblemDoc),
        (status = 403, description = "A key without the change, or a change from another site", body = ProblemDoc),
        (status = 404, description = "No such library", body = ProblemDoc),
        (status = 409, description = "The library is archived, of another kind or not Native", body = ProblemDoc),
        (status = 422, description = "A scope the title's record does not list, or none a title of its kind has", body = ProblemDoc),
        (status = 502, body = ProblemDoc)))]
async fn monitoring_put(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
    ApiJson(body): ApiJson<MonitoringRequest>,
) -> AppResult<Response> {
    // Another site's page cannot make this change: `api::origin` refuses it first.
    let (kind, tmdb) = title_of(&id)?;
    if let Some(problem) = shape(kind, &body.changes) {
        return Ok(problem);
    }
    let library = {
        let mut conn = s.pool.acquire().await?;
        defined::read(&mut conn, &body.library).await?
    }
    .ok_or_else(|| AppError::not_found("This library does not exist."))?;
    if let Some(problem) = refused(&library, kind, Asks::Change) {
        return Ok(problem);
    }
    // Read before the journal is held: TMDB may take seconds.
    let records = s.metadata.records(&s.pool);
    let record = records.title(kind, tmdb).await?;
    let listed = listed_seasons(&record);
    let mut seasons = SeasonRecords::new();
    for c in &body.changes {
        let Some(season) = c.season else {
            continue;
        };
        if !listed.contains(&season) {
            return Ok(not_listed(format!(
                "Season {season} is not listed for this show."
            )));
        }
        let Some(episode) = c.episode else {
            continue;
        };
        if let Entry::Vacant(slot) = seasons.entry(season) {
            slot.insert(Some(records.checked_season(tmdb, season).await?.record));
        }
        let has = seasons
            .get(&season)
            .and_then(Option::as_ref)
            .is_some_and(|r| r.episodes.iter().any(|e| e.number == episode));
        if !has {
            return Ok(not_listed(format!(
                "Season {season} lists no episode {episode}."
            )));
        }
    }
    // Read before anything is written: the answer cannot fail on it after the commit.
    let editions = edition_list(&s)?;
    let title = kept_title(&record.title, tmdb);
    let mut changes: Vec<&MonitoringChange> = body.changes.iter().collect();
    changes.sort_by_key(|c| (c.season.is_some(), c.episode.is_some(), c.season, c.episode));
    let actor = caller.actor();
    let mut tx = s.journal.begin(&s.pool).await?;
    // A media server's pass waits: it cannot remove the title between its choice and its row.
    store::lock_inventory(tx.conn()).await?;
    let library = store::library_for_change(tx.conn(), &body.library)
        .await?
        .ok_or_else(|| AppError::not_found("This library does not exist."))?;
    if let Some(problem) = refused(&library, kind, Asks::Change) {
        return Ok(problem);
    }
    let ids = store::titles_by_tmdb(tx.conn(), kind.as_str(), tmdb).await?;
    if ids.len() > 1 {
        return Ok(conflicting(&format!(
            "{} titles in the catalog have TMDB ID {tmdb}.",
            ids.len()
        )));
    }
    let mut title_id = ids.first().copied();
    let name = library_name(&library);
    let mut events = Vec::new();
    if title_id.is_none() && changes.iter().any(|c| c.monitored) {
        let new = NewTitle {
            kind: kind.as_str(),
            tmdb,
            tvdb: record.tvdb,
            imdb: record.imdb.as_deref(),
            title: &title,
            year: record.year,
        };
        let Some(Introduced { id, added, filled }) =
            store::introduce_title(tx.conn(), &new).await?
        else {
            let why = store::identity_conflict(tx.conn(), &new).await?;
            return Ok(conflicting(&why));
        };
        title_id = Some(id);
        // The title found by its TVDB or IMDb id took the TMDB id: a change of the catalog's
        // title, journaled with it (the search index reads it again).
        if filled {
            events.push(event(
                "title_updated",
                "title",
                id,
                &actor,
                json!({
                    "title_id": id,
                    "kind": kind.as_str(),
                    "tmdb_id": tmdb,
                    "source": "monitoring",
                }),
            ));
        }
        if added {
            events.push(event(
                "title_added",
                "title",
                id,
                &actor,
                json!({
                    "title_id": id,
                    "kind": kind.as_str(),
                    "tmdb_id": tmdb,
                    "tvdb_id": record.tvdb,
                    "title": title,
                    "year": record.year,
                    "library": library.id,
                    "library_name": name,
                    "source": "monitoring",
                    "new_to_catalog": true,
                }),
            ));
        }
    }
    let subject = title_id.map_or_else(|| format!("{}-{tmdb}", kind.as_str()), |id| id.to_string());
    for c in &changes {
        let choice = Choice {
            library: &library.id,
            kind: kind.as_str(),
            tmdb,
            season: c.season,
            episode: c.episode,
            episode_tmdb_id: c.season.zip(c.episode).and_then(|(n, num)| {
                seasons
                    .get(&n)?
                    .as_ref()?
                    .episodes
                    .iter()
                    .find(|e| e.number == num)?
                    .tmdb_episode_id
            }),
            monitored: c.monitored,
        };
        let Some(made) = store::set_monitoring(tx.conn(), &choice, &actor).await? else {
            continue;
        };
        events.push(event(
            "monitoring_changed",
            "title",
            &subject,
            &actor,
            json!({
                "title_id": title_id,
                "kind": kind.as_str(),
                "tmdb_id": tmdb,
                "title": title,
                "library": library.id,
                "library_name": name,
                "season": c.season,
                "episode": c.episode,
                "episodes": c.episode.map(|e| vec![e]).unwrap_or_default(),
                "before": made.before,
                "after": c.monitored,
                "replaced": made.replaced,
            }),
        ));
    }
    if !events.is_empty() {
        tx.append(events).await?;
    }
    tx.commit().await?;
    let named: BTreeSet<i32> = body.changes.iter().filter_map(|c| c.season).collect();
    let reads = Reads {
        owner: owner(&caller),
        read: Ok((&record, &editions)),
        named: &named,
        seasons: &mut seasons,
    };
    let answer = view(&s, kind, tmdb, vec![library], reads).await?;
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(answer)).into_response())
}

/// Remove from library: every choice one library made for the title, on or off, of every scope,
/// in one transaction, journaled as one `monitoring_changed` with `removed`. The library is a
/// Native one, or one switched away from Native whose choices still hold their titles. The title
/// then leaves the catalog only when nothing else holds it: no media server row, no manager's
/// link, no other library's choice (`title_removed` with `source: "monitoring"`). No file is
/// touched, and nothing is sent. Removing it again writes and journals nothing. TMDB's record and
/// the edition list are not needed: without them the title is journaled by the catalog's name for
/// it, and the answer reads the library's choices without states.
#[utoipa::path(delete, path = "/api/v1/titles/{id}/monitoring", tag = "acquire",
    params(("id" = String, Path, description = "movie or show and TMDB ID"), RemoveQuery),
    responses((status = 200, description = "The library's choices and states now", body = TitleMonitoring),
        (status = 400, body = ProblemDoc), (status = 401, body = ProblemDoc),
        (status = 403, description = "A key without the change, or a change from another site", body = ProblemDoc),
        (status = 404, description = "No such library", body = ProblemDoc),
        (status = 409, description = "The library is archived or of another kind", body = ProblemDoc)))]
async fn monitoring_delete(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
    ApiQuery(q): ApiQuery<RemoveQuery>,
) -> AppResult<Response> {
    // Another site's page cannot remove it: `api::origin` refuses it first.
    let (kind, tmdb) = title_of(&id)?;
    let library = {
        let mut conn = s.pool.acquire().await?;
        defined::read(&mut conn, &q.library).await?
    }
    .ok_or_else(|| AppError::not_found("This library does not exist."))?;
    if let Some(problem) = refused(&library, kind, Asks::Remove) {
        return Ok(problem);
    }
    // Read before the journal is held, as a change reads them. A removal writes nothing from
    // either, so it goes on without them.
    let record = match s.metadata.records(&s.pool).title(kind, tmdb).await {
        Ok(record) => Some(record),
        Err(error) => {
            tracing::debug!(%error, tmdb, "title record unread for a removal");
            None
        }
    };
    let editions = edition_list(&s).ok();
    let actor = caller.actor();
    let mut tx = s.journal.begin(&s.pool).await?;
    store::lock_inventory(tx.conn()).await?;
    let library = store::library_for_change(tx.conn(), &q.library)
        .await?
        .ok_or_else(|| AppError::not_found("This library does not exist."))?;
    if let Some(problem) = refused(&library, kind, Asks::Remove) {
        return Ok(problem);
    }
    let removed = store::remove_choices(tx.conn(), &library.id, kind.as_str(), tmdb).await?;
    if !removed.is_empty() {
        let ids = store::titles_by_tmdb(tx.conn(), kind.as_str(), tmdb).await?;
        let title_id = match ids.as_slice() {
            [id] => Some(*id),
            _ => None,
        };
        let subject =
            title_id.map_or_else(|| format!("{}-{tmdb}", kind.as_str()), |id| id.to_string());
        let title = match (&record, title_id) {
            (Some(record), _) => kept_title(&record.title, tmdb),
            (None, Some(id)) => kept_title(
                &store::title_name(tx.conn(), id).await?.unwrap_or_default(),
                tmdb,
            ),
            (None, None) => format!("TMDB {tmdb}"),
        };
        let mut events = vec![event(
            "monitoring_changed",
            "title",
            &subject,
            &actor,
            json!({
                "title_id": title_id,
                "kind": kind.as_str(),
                "tmdb_id": tmdb,
                "title": title,
                "library": library.id,
                "library_name": library_name(&library),
                "removed": true,
                "choices": removed,
            }),
        )];
        for gone in store::remove_unheld_titles(tx.conn(), &ids).await? {
            events.push(title_left(&gone, &library, &actor, false));
        }
        // A list of the library must not bring back what was removed by hand.
        if crate::title_lists::store::in_use(tx.conn(), &library.id).await?
            && crate::title_lists::store::exclude(
                tx.conn(),
                kind.as_str(),
                tmdb,
                &title,
                record.as_ref().and_then(|r| r.year),
                &actor,
            )
            .await?
        {
            events.push(title_lists::decided(
                "title_excluded",
                kind,
                tmdb,
                &title,
                &actor,
            ));
        }
        tx.append(events).await?;
    }
    tx.commit().await?;
    let reads = Reads {
        owner: owner(&caller),
        read: match (&record, &editions) {
            (Some(record), Some(editions)) => Ok((record, editions)),
            (None, _) => Err(NO_RECORD),
            (Some(_), None) => Err(NO_EDITIONS),
        },
        named: &BTreeSet::new(),
        seasons: &mut SeasonRecords::new(),
    };
    let answer = view(&s, kind, tmdb, vec![library], reads).await?;
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(answer)).into_response())
}

/// The monitoring routes, relative to `/api/v1`.
pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/setup/monitoring-transfer",
            axum::routing::post(transfer::run),
        )
        .route("/acquire/series-backlog", get(series::calendar))
        .route("/acquire/backlog", get(backlog::backlog))
        .route("/acquire/schedules", get(schedule::schedules))
        .route(
            "/acquire/schedules/{library}",
            axum::routing::put(schedule::schedule_put),
        )
        .route(
            "/acquire/schedules/{library}/results",
            get(schedule::results),
        )
        .route(
            "/acquire/schedules/{library}/replacements",
            get(schedule::replacements),
        )
        .route(
            "/acquire/replacements/{act}/undo",
            axum::routing::post(schedule::replacement_undo),
        )
        .route("/acquire/libraries/{library}/files", get(files::read))
        .route(
            "/acquire/libraries/{library}/files/changes",
            get(files::list).post(files::change),
        )
        .route(
            "/acquire/file-changes/{id}/undo",
            axum::routing::post(files::undo),
        )
        .route(
            "/acquire/subtitles/{id}/remove",
            axum::routing::post(files::remove_subtitle),
        )
        .route(
            "/acquire/subtitles/schedules",
            get(subtitle_search::schedules),
        )
        .route(
            "/acquire/subtitles/schedules/{library}",
            axum::routing::put(subtitle_search::schedule_put),
        )
        .route(
            "/acquire/subtitles/schedules/{library}/results",
            get(subtitle_search::results),
        )
        .route(
            "/acquire/subtitles/search",
            axum::routing::post(subtitle_search::search),
        )
        .route(
            "/acquire/subtitles/take",
            axum::routing::post(subtitle_search::take),
        )
        .route(
            "/acquire/subtitles/make",
            axum::routing::post(subtitle_search::make),
        )
        .route(
            "/acquire/subtitles/translate",
            axum::routing::post(subtitle_search::translate),
        )
        .route("/acquire/retention", get(retention::libraries))
        .route(
            "/acquire/retention/{library}",
            axum::routing::put(retention::put),
        )
        .route("/acquire/retention/{library}/titles", get(retention::list))
        .route(
            "/acquire/retention/{library}/keep",
            axum::routing::post(retention::keep),
        )
        .route(
            "/acquire/retention/{library}/release",
            axum::routing::post(retention::release),
        )
        .route("/acquire/title-lists", get(title_lists::title_lists))
        .route(
            "/acquire/title-lists/{library}",
            axum::routing::put(title_lists::title_lists_put),
        )
        .route(
            "/acquire/title-lists/{library}/titles",
            get(title_lists::title_list_titles),
        )
        .route(
            "/acquire/title-exclusions",
            get(title_lists::title_exclusions),
        )
        .route(
            "/acquire/title-exclusions/import",
            axum::routing::post(title_lists::title_exclusions_import),
        )
        .route(
            "/acquire/title-exclusions/{id}",
            axum::routing::put(title_lists::title_exclude).delete(title_lists::title_allow),
        )
        .route(
            "/titles/{id}/profile",
            axum::routing::put(profile::title_profile_put),
        )
        .route(
            "/titles/{id}/monitoring/editions",
            axum::routing::put(editions::title_editions_put),
        )
        .route(
            "/titles/{id}/tags",
            get(tags::title_tags_get).put(tags::title_tags_put),
        )
        .route(
            "/titles/{id}/monitoring",
            get(monitoring_get)
                .put(monitoring_put)
                .delete(monitoring_delete),
        )
}

#[derive(OpenApi)]
#[openapi(
    paths(
        transfer::run,
        series::calendar,
        backlog::backlog,
        schedule::schedules,
        schedule::schedule_put,
        schedule::results,
        schedule::replacements,
        schedule::replacement_undo,
        files::read,
        files::change,
        files::list,
        files::undo,
        files::remove_subtitle,
        subtitle_search::schedules,
        subtitle_search::schedule_put,
        subtitle_search::results,
        subtitle_search::search,
        subtitle_search::take,
        subtitle_search::make,
        subtitle_search::translate,
        retention::libraries,
        retention::put,
        retention::list,
        retention::keep,
        retention::release,
        title_lists::title_lists,
        title_lists::title_lists_put,
        title_lists::title_list_titles,
        title_lists::title_exclusions,
        title_lists::title_exclude,
        title_lists::title_allow,
        title_lists::title_exclusions_import,
        profile::title_profile_put,
        editions::title_editions_put,
        tags::title_tags_get,
        tags::title_tags_put,
        monitoring_get,
        monitoring_put,
        monitoring_delete
    ),
    components(schemas(
        transfer::Transfer,
        NativeBacklog,
        schedule::SearchSchedules,
        schedule::ScheduleRequest,
        schedule::ScheduleResults,
        schedule::Replacements,
        crate::import::changes::LibraryFiles,
        crate::import::changes::FileChangeAsk,
        files::FileChangesQueued,
        files::FileChanges,
        subtitle_search::SubtitleSchedules,
        subtitle_search::SubtitleScheduleRequest,
        subtitle_search::SubtitleResults,
        subtitle_search::SubtitleSearch,
        subtitle_search::SubtitleOffers,
        subtitle_search::SubtitleTake,
        subtitle_search::SubtitleTaken,
        retention::RetentionLibraries,
        retention::RetentionRequest,
        retention::RetentionTitles,
        retention::RetentionScope,
        title_lists::TitleLists,
        title_lists::TitleListsRequest,
        title_lists::ListTitles,
        title_lists::TitleExclusions,
        title_lists::ExclusionsImport,
        title_lists::ExclusionsImported,
        SeriesCalendar,
        TitleMonitoring,
        LibraryMonitoring,
        SeasonMonitoring,
        EpisodeMonitoring,
        MonitoringRequest,
        MonitoringChange,
        Wanted
    ))
)]
struct MonitoringDoc;

pub fn openapi() -> utoipa::openapi::OpenApi {
    MonitoringDoc::openapi()
}
