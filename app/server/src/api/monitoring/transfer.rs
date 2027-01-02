//! Owner-initiated monitoring transfer. Read external evidence before taking
//! local locks. The browser never supplies the values written to monitoring.
use super::*;
use crate::catalog::numbers;
use crate::core::hold;
use crate::policy::conventions::{self, Side, Unsettled};
use crate::policy::saved::{self, SaveError};
use serde_json::Value;
use sha2::{Digest, Sha256};
use singularr_sdk::kinds::LibraryEngine;
use sqlx::{PgConnection, types::Json as DbJson};

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Transfer {
    target: String,
    manager: Option<String>,
    #[serde(default)]
    titles: Vec<i64>,
    restore: Option<i64>,
    #[serde(default)]
    finalize: bool,
    confirm: Option<String>,
    #[serde(default)]
    importer_paused: bool,
    /// Instead of `importerPaused`: the manager keeps working while its choices are copied or taken
    /// back. Accepted only while the library's automatic search is off or on trial, so one of the
    /// two downloads.
    #[serde(default)]
    beside: bool,
    /// A review of the titles that can move: each other one is listed under `left` with the
    /// reason instead of refusing the batch.
    #[serde(default)]
    partial: bool,
    /// What the manager's quality profiles stand for here: its name for one and the id of the
    /// profile a title of it gets of its own. A name left out follows the library.
    #[serde(default)]
    profiles: BTreeMap<String, String>,
}

/// A title that stays with its manager, and why; or one that moves with something to know.
#[derive(Debug, Clone, Serialize, PartialEq)]
struct Remark {
    source: i64,
    title: String,
    reason: String,
}

/// No source's record proves to be the show's.
const UNKNOWN_SHOW: &str = "Not found on TMDB, TVDB or TVmaze";
/// One of them gave no answer, so nothing can be said of its number.
const UNHEARD_SHOW: &str = "TMDB, TVDB or TVmaze did not answer. Review it again.";
const SONARR: &str = "Sonarr";
const TMDB: &str = "TMDB";
/// The wait before a series is read once more after a service did not answer.
const AGAIN: std::time::Duration = std::time::Duration::from_secs(1);

/// Why a title's choices could not be read.
enum Stop {
    /// Its own evidence does not add up: this title stays, others can move.
    Title(String),
    /// This service did not answer for it, or not in full.
    Silent(&'static str),
    /// Nothing can be said of any title.
    Service(AppError),
}

impl From<AppError> for Stop {
    fn from(e: AppError) -> Self {
        Self::Service(e)
    }
}

fn stays(reason: impl Into<String>) -> Stop {
    Stop::Title(reason.into())
}

#[derive(Debug, Serialize, PartialEq, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
struct Item {
    source: i64,
    title: String,
    tmdb: Option<i64>,
    tvdb: Option<i64>,
    unique_match: bool,
    transferred: bool,
    /// The manager's quality profile, by name.
    profile: Option<String>,
    /// Its folder as the manager sees it: read here, never answered.
    #[serde(skip)]
    path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, sqlx::FromRow)]
struct Watch {
    tmdb: i64,
    season: Option<i32>,
    episode: Option<i32>,
    episode_id: Option<i64>,
    monitored: bool,
    stamp: Option<DateTime<Utc>>,
}

#[derive(sqlx::FromRow)]
struct Receipt {
    manager: String,
    titles: Vec<i64>,
    before_rows: DbJson<Vec<Watch>>,
    after_rows: DbJson<Vec<Watch>>,
    /// None of a move made before titles had a profile of their own: its undo leaves them.
    before_titles: Option<DbJson<Vec<Own>>>,
    after_titles: Option<DbJson<Vec<Own>>>,
}

async fn choices(conn: &mut PgConnection, target: &str, ids: &[i64]) -> AppResult<Vec<Watch>> {
    Ok(sqlx::query_as(
        "SELECT tmdb_id AS tmdb, season, episode, episode_tmdb_id AS episode_id,
           monitored, set_at AS stamp FROM native_monitoring WHERE library_id=$1 AND tmdb_id=ANY($2)
           ORDER BY tmdb_id,season NULLS FIRST,episode NULLS FIRST",
    )
    .bind(target)
    .bind(ids)
    .fetch_all(conn)
    .await?)
}

async fn items(
    conn: &mut PgConnection,
    target: &str,
    manager: &str,
    library: &str,
    kind: &str,
    ids: &[i64],
) -> AppResult<Vec<Item>> {
    Ok(sqlx::query_as(
        "WITH candidates AS (
         SELECT e.engine_title_id AS source,t.title,t.tmdb_id AS tmdb,t.tvdb_id AS tvdb,e.profile,e.path,
         count(*) OVER (PARTITION BY t.tmdb_id) AS matches
         FROM title_engines e JOIN titles t ON t.id=e.title_id
         WHERE e.engine=$2 AND e.library_id=$3 AND t.kind=$4
       ), counts AS (
         SELECT tmdb_id,count(*) AS found FROM titles WHERE kind=$4 GROUP BY tmdb_id
       )
       SELECT c.source,c.title,c.tmdb,c.tvdb,c.profile,c.path,
          coalesce(c.tmdb>0 AND c.source>0 AND c.matches=1 AND n.found=1,false) AS unique_match,
          EXISTS(SELECT FROM monitoring_transfers r WHERE r.target=$1 AND r.restored_at IS NULL AND r.finalized_at IS NULL
            AND c.tmdb=ANY(r.titles)) AS transferred
       FROM candidates c LEFT JOIN counts n ON n.tmdb_id=c.tmdb
       WHERE cardinality($5::bigint[])=0 OR c.source=ANY($5)
       ORDER BY source",
    )
    .bind(target)
    .bind(manager)
    .bind(library)
    .bind(kind)
    .bind(ids)
    .fetch_all(conn)
    .await?)
}

/// See to the numbers of these shows before they are read: Sonarr has none of some, and of a few
/// the wrong one ([`numbers`]). The shows a service did not answer for, by Sonarr's id: they keep
/// what they have, and stay.
async fn settled(s: &AppState, manager: &str, sources: &[i64]) -> AppResult<BTreeSet<i64>> {
    let ids: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT title_id,engine_title_id FROM title_engines
         WHERE engine=$1 AND engine_title_id=ANY($2) ORDER BY 1",
    )
    .bind(manager)
    .bind(sources)
    .fetch_all(&s.pool)
    .await?;
    let seen = ids
        .iter()
        .map(|(id, _)| numbers::verify(&s.pool, &s.journal, &s.metadata, *id));
    let mut unheard = BTreeSet::new();
    for ((id, source), done) in ids.iter().zip(futures::future::join_all(seen).await) {
        match done {
            Err(e @ (AppError::Db(_) | AppError::Internal(_))) => return Err(e),
            Err(e) => {
                tracing::warn!(title = id, error = %e, "a show's number could not be read");
                unheard.insert(*source);
            }
            Ok(_) => {}
        }
    }
    Ok(unheard)
}

/// A title as the page may show it.
fn named(item: &Item) -> String {
    if crate::acquire::explanation::safe(&json!(item.title)) {
        item.title.clone()
    } else {
        "Hidden".into()
    }
}

/// What a title brings from its manager: the quality profile the owner matched its manager's with,
/// where it is not the library's own, and the library folder its folder lies in, where that is not
/// the first. Every other title follows the library, and so does the folder of each where the
/// library keeps folders for its profiles.
fn brought(target: &DefinedLibrary, item: &Item, profiles: &BTreeMap<String, String>) -> Own {
    let definition = &target.definition;
    let profile = item
        .profile
        .as_ref()
        .and_then(|name| profiles.get(name))
        .filter(|id| Some(*id) != definition.choices.profile.as_ref());
    let followed = own::by_profile(&definition.destinations);
    let folder = item.path.as_deref().filter(|_| !followed).and_then(|path| {
        definition
            .destinations
            .iter()
            .enumerate()
            .filter(|(_, d)| {
                let folder = crate::import::destination_path(d);
                path.strip_prefix(folder.as_str())
                    .is_some_and(|below| below.starts_with('/'))
            })
            .max_by_key(|(_, d)| crate::import::destination_path(d).len())
            .filter(|(at, _)| *at > 0)
            .map(|(_, d)| d)
    });
    Own {
        tmdb: item.tmdb.unwrap_or_default(),
        profile: profile.cloned(),
        root: folder.map(|d| d.root.clone()),
        relative: folder.map(|d| d.relative.clone()),
    }
}

/// These titles' own settings as a change writes them: one for each title, empty where it has none.
fn each(ids: &[i64], own: &[Own]) -> Vec<Own> {
    ids.iter()
        .map(|id| {
            own.iter().find(|o| o.tmdb == *id).cloned().unwrap_or(Own {
                tmdb: *id,
                ..Own::default()
            })
        })
        .collect()
}

fn unknown() -> AppError {
    AppError::bad_request(
        "The manager did not confirm unique titles and complete monitoring choices. Refresh the catalog and check episode order.",
    )
}
fn offline(service: &str) -> AppError {
    AppError::Upstream(format!(
        "{service} gave no complete answer, so current monitoring could not be verified. Try again."
    ))
}

/// The naming conventions of the library's side could not be read or saved.
fn unnamed(s: &AppState, e: Unsettled) -> AppError {
    match e {
        Unsettled::Unanswered(id) => AppError::Upstream(format!(
            "{} did not say how it names files. Try again.",
            crate::api::panels::integration_name(&s.config, &id)
        )),
        Unsettled::Save(SaveError::Db(e)) => AppError::Db(e),
        Unsettled::Save(e) => AppError::Internal(e.to_string()),
    }
}

/// A read of `service` that failed: the log keeps why.
fn silent(service: &'static str, why: impl std::fmt::Display) -> Stop {
    tracing::warn!(service, error = %why, "current monitoring could not be read");
    Stop::Silent(service)
}
fn root(tmdb: i64, monitored: bool) -> Watch {
    Watch {
        tmdb,
        monitored,
        season: None,
        episode: None,
        episode_id: None,
        stamp: None,
    }
}

/// Radarr's own switch of each movie: `None` for one it does not list under the same id.
async fn movies(engine: &dyn LibraryEngine, selected: &[Item]) -> AppResult<Vec<Option<Watch>>> {
    let rows = engine
        .monitoring_movies()
        .await
        .map_err(|e| {
            tracing::warn!(error = %e, "Radarr's movies could not be read");
            offline("Radarr")
        })?
        .ok_or_else(|| offline("Radarr"))?;
    let mut seen = BTreeSet::new();
    let mut by_id: BTreeMap<i64, Vec<(i64, Option<bool>)>> = BTreeMap::new();
    let wanted: BTreeSet<_> = selected.iter().filter_map(|i| i.tmdb).collect();
    for r in rows {
        if !seen.insert(r.id) {
            return Err(unknown());
        }
        if let Some(tmdb) = r.tmdb_id.filter(|id| wanted.contains(id)) {
            by_id.entry(tmdb).or_default().push((r.id, r.monitored));
        }
    }
    Ok(selected
        .iter()
        .map(|i| {
            let tmdb = i.tmdb?;
            match by_id.get(&tmdb).map(Vec::as_slice) {
                Some([(source, Some(on))]) if *source == i.source => Some(root(tmdb, *on)),
                _ => None,
            }
        })
        .collect())
}

/// A season as Sonarr switches it: its own flag (with the series') and each episode's, by number,
/// with its TVDB id.
struct Season {
    on: bool,
    episodes: BTreeMap<i32, (bool, Option<i64>)>,
}

impl Season {
    /// Every episode follows the season.
    fn whole(&self) -> bool {
        self.episodes.values().all(|(on, _)| *on == self.on)
    }
}

/// What a show's own switches come to here, and what to know about it.
type SeriesPlan = (Vec<Watch>, Option<String>);

/// Sonarr's series switch gates the underlying episode flags. A season by itself cannot tell which
/// episodes the owner turned off, so every episode is read. Sonarr counts by TVDB and this catalog
/// by TMDB: the two have to agree only where a number decides something, a season switched unlike
/// the show or episodes switched one by one. What follows the show needs no proof.
async fn series(s: &AppState, engine: &dyn LibraryEngine, item: &Item) -> Result<SeriesPlan, Stop> {
    let tmdb = item.tmdb.ok_or_else(|| stays(UNKNOWN_SHOW))?;
    let show = engine
        .title_record(item.source)
        .await
        .map_err(|e| silent(SONARR, e))?
        .ok_or_else(|| stays("No longer in Sonarr"))?;
    if show["id"].as_i64() != Some(item.source)
        || item.tvdb.is_none_or(|v| v <= 0)
        || show["tvdbId"].as_i64() != item.tvdb
    {
        return Err(stays(
            "Sonarr has another TVDB ID for this show than the catalog",
        ));
    }
    let incomplete = || stays("Sonarr did not list its seasons and episodes in full");
    let on = show["monitored"].as_bool().ok_or_else(incomplete)?;
    // Unreported future-series behavior must never enable future searches.
    let future = on && show["monitorNewItems"].as_str() == Some("all");
    let mut seasons = BTreeMap::new();
    for row in show["seasons"].as_array().ok_or_else(incomplete)? {
        let n = row["seasonNumber"]
            .as_i64()
            .and_then(|v| i32::try_from(v).ok())
            .filter(|&v| v >= 0)
            .ok_or_else(incomplete)?;
        let season = Season {
            on: on && row["monitored"].as_bool().ok_or_else(incomplete)?,
            episodes: BTreeMap::new(),
        };
        if seasons.insert(n, season).is_some() {
            return Err(incomplete());
        }
    }
    let episodes = engine
        .monitoring_episodes(item.source)
        .await
        .map_err(|e| silent(SONARR, e))?
        .ok_or_else(incomplete)?;
    if episodes.is_empty() || seasons.is_empty() {
        return Err(incomplete());
    }
    let mut episode_ids = BTreeSet::new();
    let mut tvdb_ids = BTreeSet::new();
    for e in episodes {
        let season = seasons.get_mut(&e.season_number).ok_or_else(incomplete)?;
        if e.series_id != item.source
            || e.id <= 0
            || !episode_ids.insert(e.id)
            || e.episode_number <= 0
            || e.tvdb_id.is_some_and(|v| v <= 0 || !tvdb_ids.insert(v))
            || season
                .episodes
                .insert(e.episode_number, (on && e.monitored, e.tvdb_id))
                .is_some()
        {
            return Err(incomplete());
        }
    }
    let details = s
        .metadata
        .tmdb
        .get_json(&format!("/tv/{tmdb}?append_to_response=external_ids"))
        .await
        .map_err(|e| silent(TMDB, e))?
        .ok_or_else(|| stays("Not on TMDB"))?;
    let unread = || stays("TMDB did not list its seasons in full");
    if details["id"].as_i64() != Some(tmdb) {
        return Err(unread());
    }
    // TMDB need not name a TVDB series; Sonarr named this one itself. Another one is a conflict,
    // unless both name the same show at IMDb: TMDB's links to TVDB are the ones that go wrong.
    let imdb = |v: &Value| v.as_str().filter(|id| !id.is_empty()).map(str::to_string);
    let ours = imdb(&show["imdbId"]);
    if details["external_ids"]["tvdb_id"]
        .as_i64()
        .is_some_and(|id| Some(id) != item.tvdb)
        && (ours.is_none() || ours != imdb(&details["external_ids"]["imdb_id"]))
    {
        return Err(stays("TMDB links another TVDB series"));
    }
    let mut listed: BTreeMap<i32, usize> = BTreeMap::new();
    for entry in details["seasons"].as_array().ok_or_else(unread)? {
        let n = entry["season_number"]
            .as_i64()
            .and_then(|v| i32::try_from(v).ok())
            .ok_or_else(unread)?;
        let count = entry["episode_count"]
            .as_u64()
            .and_then(|v| usize::try_from(v).ok())
            .ok_or_else(unread)?;
        if listed.insert(n, count).is_some() {
            return Err(unread());
        }
    }
    // An empty record, or another show's under this number: nothing of it would be looked for.
    if listed.values().all(|count| *count == 0) {
        return Err(stays("TMDB lists no episodes of this show"));
    }
    let regular = |n: &&i32| **n > 0;
    let same_seasons = seasons
        .keys()
        .filter(regular)
        .eq(listed.keys().filter(regular));
    let mut plan = vec![root(tmdb, future)];
    let mut note = None;
    let mut unlisted = Vec::new();
    let mut used = BTreeSet::new();
    for (n, season) in seasons {
        let scope = |on: bool| Watch {
            season: Some(n),
            ..root(tmdb, on)
        };
        let counted = listed.get(&n).copied();
        // Specials follow no show: unmonitored until chosen.
        let follows = season.on == (future && n > 0);
        if season.whole() {
            match counted {
                Some(_) if follows || n == 0 => plan.push(scope(season.on)),
                Some(count) if same_seasons || count == season.episodes.len() => {
                    plan.push(scope(season.on));
                }
                None if follows => {
                    if season.on && !season.episodes.is_empty() {
                        unlisted.push(n.to_string());
                    }
                }
                _ => {
                    return Err(stays(format!("Season {n} differs between TVDB and TMDB")));
                }
            }
            continue;
        }
        match one_by_one(s, tmdb, n, &season, counted, &mut used).await? {
            Some(rows) => {
                plan.push(scope(season.on));
                plan.extend(rows);
            }
            None if n == 0 => {
                if counted.is_some() {
                    plan.push(scope(false));
                }
                note = Some("Specials stay off: TVDB and TMDB number them differently".to_string());
            }
            None => {
                return Err(stays(format!(
                    "Episodes of season {n} differ between TVDB and TMDB"
                )));
            }
        }
    }
    if !unlisted.is_empty() {
        let missing = format!("Not on TMDB yet: season {}", unlisted.join(", "));
        note = Some(note.map_or(missing.clone(), |n| format!("{n}. {missing}")));
    }
    Ok((plan, note))
}

/// The episodes of a season switched unlike it. Every episode of the season has to be the same one
/// in both listings, by number and by TVDB id; `None` when one is not.
async fn one_by_one(
    s: &AppState,
    tmdb: i64,
    n: i32,
    season: &Season,
    counted: Option<usize>,
    used: &mut BTreeSet<i64>,
) -> Result<Option<Vec<Watch>>, Stop> {
    // The season's own record can lag behind a fresh listing of the show.
    if counted != Some(season.episodes.len()) {
        return Ok(None);
    }
    let record = s
        .metadata
        .records(&s.pool)
        .checked_season(tmdb, n)
        .await
        .map_err(|e| match e {
            AppError::NotFound(_) => stays(format!("Season {n} differs between TVDB and TMDB")),
            e => silent(TMDB, e),
        })?
        .record;
    if record.episodes.len() != season.episodes.len() {
        return Ok(None);
    }
    let mut rows = Vec::new();
    let mut seen = BTreeSet::new();
    for e in record.episodes {
        let known = season.episodes.get(&e.number);
        let id = e.tmdb_episode_id.filter(|v| *v > 0 && used.insert(*v));
        let (Some((on, tvdb)), Some(id), true) = (known, id, seen.insert(e.number)) else {
            return Ok(None);
        };
        let path = format!("/tv/{tmdb}/season/{n}/episode/{}/external_ids", e.number);
        let result = s
            .metadata
            .tmdb
            .get_json(&path)
            .await
            .map_err(|e| silent(TMDB, e))?;
        let same = result.is_some_and(|r| {
            r["id"].as_i64() == Some(id) && tvdb.is_some() && r["tvdb_id"].as_i64() == *tvdb
        });
        if !same {
            return Ok(None);
        }
        if *on != season.on {
            rows.push(Watch {
                season: Some(n),
                episode: Some(e.number),
                episode_id: Some(id),
                ..root(tmdb, *on)
            });
        }
    }
    Ok(Some(rows))
}

fn answer(value: Value) -> Response {
    ([(header::CACHE_CONTROL, "private, no-store")], Json(value)).into_response()
}
fn changed() -> Response {
    conflict_of(
        "Monitoring changed",
        "Reload the library and review the current choices. No changes were made.",
    )
}

async fn inspect(
    s: &AppState,
    target: &DefinedLibrary,
    manager: Option<&str>,
) -> AppResult<Response> {
    let kind = &target.definition.kind;
    let engines: Vec<_> = s
        .engines
        .arrs
        .iter()
        .map(|e| e.engine())
        .filter(|e| e.kind.as_str() == kind)
        .collect();
    let names: Vec<_> = engines
        .iter()
        .map(|e| json!({"id":e.id,"library":e.library}))
        .collect();
    let mut conn = s.pool.acquire().await?;
    let receipts: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('id',id,'manager',manager,
        'count',cardinality(titles),'createdAt',created_at) FROM monitoring_transfers
        WHERE target=$1 AND restored_at IS NULL AND finalized_at IS NULL ORDER BY id DESC",
    )
    .bind(&target.id)
    .fetch_all(&mut *conn)
    .await?;
    let mut rows = Vec::new();
    let mut profiles = Vec::new();
    if let Some(id) = manager {
        let engine = engines.iter().find(|e| e.id == id).ok_or_else(unknown)?;
        rows = items(&mut conn, &target.id, id, &engine.library, kind, &[]).await?;
        for row in &mut rows {
            if !crate::acquire::explanation::safe(&json!(row.title)) {
                row.title = "Hidden".into();
            }
        }
        // Each quality profile the manager's titles have, most first, with the one that stands for it.
        let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
        for name in rows.iter().filter_map(|r| r.profile.as_deref()) {
            *counts.entry(name).or_default() += 1;
        }
        let active = s.policy.current();
        profiles = counts
            .into_iter()
            .map(|(name, count)| {
                let lane = active.policy.lane_for_arr(id, name).map(|l| &l.id);
                json!({"name":name,"count":count,"suggested":lane})
            })
            .collect();
        profiles.sort_by_key(|p| std::cmp::Reverse(p["count"].as_u64()));
    }
    let kind = if kind == "movie" {
        TitleKind::Movie
    } else {
        TitleKind::Show
    };
    Ok(answer(
        json!({"kind":kind.as_str(),"managers":names,"receipts":receipts,"items":rows,
        "profiles":profiles,"choices":super::profile::choices(s, kind),
        "profile":target.definition.choices.profile}),
    ))
}

/// The titles, by TMDB id, that the manager still downloads or imports, or that this library has an
/// open import of. A finished torrent that only seeds is no work: the manager's queue holds a
/// download until it was imported.
async fn busy(
    conn: &mut PgConnection,
    target: &DefinedLibrary,
    manager: &str,
    ids: &[i64],
) -> AppResult<BTreeSet<i64>> {
    let rows: Vec<i64> = sqlx::query_scalar(
        "SELECT t.tmdb_id FROM titles t
          WHERE t.kind=$1 AND t.tmdb_id=ANY($2) AND (
            EXISTS(SELECT FROM title_engines e JOIN download_claims c ON c.manager=e.engine
                   AND c.source='queue' AND c.engine_title_id=e.engine_title_id
                   WHERE e.title_id=t.id AND e.engine=$3)
            OR EXISTS(SELECT FROM downloads d WHERE d.title_id=t.id AND d.owner=$3
                   AND d.absent_since IS NULL AND d.progress<1)
            OR EXISTS(SELECT FROM native_imports i WHERE i.library_id=$4 AND i.kind=t.kind
                   AND i.tmdb_id=t.tmdb_id AND i.state<>ALL($5)))",
    )
    .bind(&target.definition.kind)
    .bind(ids)
    .bind(manager)
    .bind(&target.id)
    .bind(crate::import::model::CLOSED.as_slice())
    .fetch_all(conn)
    .await?;
    Ok(rows.into_iter().collect())
}

/// The titles, by TMDB id, that the destination has no file of: once moved, a monitored one of them
/// is searched as missing. Many of them mean the library reads another folder than the manager's.
async fn absent(conn: &mut PgConnection, target: &str, ids: &[i64]) -> AppResult<Vec<i64>> {
    Ok(sqlx::query_scalar(
        "SELECT w.id FROM unnest($2::bigint[]) AS w(id)
          WHERE NOT EXISTS (SELECT FROM defined_plex_titles p JOIN titles t ON t.id=p.title_id
                             WHERE p.id=$1 AND t.tmdb_id=w.id)
          ORDER BY w.id",
    )
    .bind(target)
    .bind(ids)
    .fetch_all(conn)
    .await?)
}

/// List sources, preview a batch, or confirm the exact reviewed changes. Only
/// saved local monitoring changes. No action is sent to a manager or downloader.
#[utoipa::path(post,path="/api/v1/setup/monitoring-transfer",tag="settings",request_body=Transfer,responses(
    (status=200,description="Local catalog, monitoring comparison or transfer receipt",body=Object),
    (status=400,body=ProblemDoc),(status=403,body=ProblemDoc),(status=409,body=ProblemDoc),(status=502,body=ProblemDoc)))]
pub(super) async fn run(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiJson(mut body): ApiJson<Transfer>,
) -> AppResult<Response> {
    caller.owner_only("Monitoring transfers")?;
    let target = {
        let mut conn = s.pool.acquire().await?;
        defined::read(&mut conn, &body.target)
            .await?
            .ok_or_else(|| AppError::not_found("Library unavailable."))?
    };
    let kind = target.definition.kind.as_str();
    if target.archived
        || !matches!(kind, "movie" | "show")
        || target.definition.choices.mode != Mode::Native
    {
        return Ok(conflict_of(
            "Choose a Singularr library",
            "Set up or switch the destination library first.",
        ));
    }
    if body.finalize && body.restore.is_none() {
        return Err(unknown());
    }
    if body.restore.is_none() && body.titles.is_empty() && body.confirm.is_none() {
        return inspect(&s, &target, body.manager.as_deref()).await;
    }
    let mut selected = Vec::new();
    let mut proposed = Vec::new();
    let (mut left, mut notes) = (Vec::new(), Vec::new());
    let mut source_library = String::new();
    if body.restore.is_some() {
        if body.manager.is_some() || !body.titles.is_empty() {
            return Err(unknown());
        }
    } else {
        if body.titles.is_empty() || body.titles.len() > if kind == "show" { 10 } else { 500 } {
            return Err(AppError::bad_request(
                "Choose up to 10 series or 500 movies.",
            ));
        }
        if body.partial && body.confirm.is_some() {
            return Err(unknown());
        }
        let manager = body.manager.as_deref().ok_or_else(unknown)?;
        let lanes = crate::api::library_configuration::native_lanes(
            &s,
            if kind == "movie" {
                TitleKind::Movie
            } else {
                TitleKind::Show
            },
        );
        if body
            .profiles
            .values()
            .any(|id| !lanes.iter().any(|(lane, _)| lane == id))
        {
            return Err(AppError::bad_request("Choose available quality profiles."));
        }
        let engine = s
            .engines
            .arrs
            .iter()
            .find(|e| e.engine().id == manager && e.engine().kind.as_str() == kind)
            .ok_or_else(unknown)?;
        source_library.clone_from(&engine.engine().library);
        let unheard = if kind == "show" && body.confirm.is_none() {
            settled(&s, manager, &body.titles).await?
        } else {
            BTreeSet::new()
        };
        let mut conn = s.pool.acquire().await?;
        selected = items(
            &mut conn,
            &target.id,
            manager,
            &source_library,
            kind,
            &body.titles,
        )
        .await?;
        if selected.len() != body.titles.len() {
            return Err(unknown());
        }
        let mut stay = |item: &Item, reason: String| {
            left.push(Remark {
                source: item.source,
                title: named(item),
                reason,
            });
        };
        if body.partial {
            let ids: Vec<_> = selected.iter().filter_map(|t| t.tmdb).collect();
            let busy = busy(&mut conn, &target, manager, &ids).await?;
            selected.retain(|t| {
                let reason = if t.transferred {
                    "Already moved"
                } else if unheard.contains(&t.source) {
                    UNHEARD_SHOW
                } else if t.tmdb.is_none_or(|id| id <= 0) {
                    if kind == "show" {
                        UNKNOWN_SHOW
                    } else {
                        "No TMDB ID in the catalog"
                    }
                } else if !t.unique_match {
                    "Another title has the same TMDB ID"
                } else if t.tmdb.is_some_and(|id| busy.contains(&id)) {
                    "Still downloading or importing"
                } else {
                    return true;
                };
                stay(t, reason.into());
                false
            });
        } else if selected.iter().any(|t| !t.unique_match || t.transferred) {
            return Err(unknown());
        }
        drop(conn);
        let mut readable = Vec::new();
        if kind == "movie" {
            let read = if selected.is_empty() {
                Vec::new()
            } else {
                movies(engine.as_ref(), &selected).await?
            };
            for (item, choice) in selected.into_iter().zip(read) {
                match choice {
                    Some(watch) => {
                        proposed.push(watch);
                        readable.push(item);
                    }
                    None if body.partial => {
                        stay(&item, "Not in Radarr under this TMDB ID".into());
                    }
                    None => return Err(unknown()),
                }
            }
        } else {
            let mut away = None;
            for item in selected {
                let mut read = series(&s, engine.as_ref(), &item).await;
                if matches!(read, Err(Stop::Silent(_))) {
                    tokio::time::sleep(AGAIN).await;
                    read = series(&s, engine.as_ref(), &item).await;
                }
                match read {
                    Ok((rows, note)) => {
                        proposed.extend(rows);
                        if let Some(reason) = note {
                            notes.push(Remark {
                                source: item.source,
                                title: named(&item),
                                reason,
                            });
                        }
                        readable.push(item);
                    }
                    Err(Stop::Title(reason)) if body.partial => stay(&item, reason),
                    Err(Stop::Title(_)) => return Err(unknown()),
                    // One series stays for the next review. A batch without an answer for any of
                    // them says that the service is away.
                    Err(Stop::Silent(service)) if body.partial => {
                        away = Some(service);
                        stay(&item, format!("{service} gave no complete answer"));
                    }
                    Err(Stop::Silent(service)) => return Err(offline(service)),
                    Err(Stop::Service(e)) => return Err(e),
                }
            }
            if let Some(service) = away
                && readable.is_empty()
            {
                return Err(offline(service));
            }
        }
        selected = readable;
        // From here on the batch is what can move: a confirmation names exactly these.
        body.titles = selected.iter().map(|t| t.source).collect();
        if selected.is_empty() {
            return Ok(answer(
                json!({"absent":[],"left":left,"notes":notes,"own":[],"titles":[],"sources":[],
                "target":target.id,"source":manager,"library":source_library}),
            ));
        }
        proposed.sort_by_key(|w| (w.tmdb, w.season, w.episode));
    }
    // What Singularr brings into this library from now on is named as the side's manager names
    // files: a confirmed move saves that before its first title moves (`policy::conventions`),
    // so the names do not change when the manager is disconnected later. A review says whose
    // naming it is and saves nothing; taking a move back leaves the naming as it is.
    let mut naming = None;
    if body.restore.is_none() {
        let side = Side::of(kind);
        let arrs = &s.engines.arrs;
        let now = conventions::look(&s.pool, arrs, side)
            .await
            .map_err(|e| unnamed(&s, e))?;
        naming = now
            .from
            .map(|id| crate::api::panels::integration_name(&s.config, &id));
        if body.confirm.is_some() && !now.adopt.is_empty() {
            let seed = || saved::imported(&s.policy.current().policy, &s.config, None);
            conventions::settle(&s.pool, &s.journal, arrs, side, &caller.actor(), &seed)
                .await
                .map_err(|e| unnamed(&s, e))?;
        }
    }
    let standard = edition_list(&s)?.default_edition().key.clone();
    let mut tx = s.journal.begin(&s.pool).await?;
    if let Some(h) = hold::held_locked(tx.conn()).await? {
        return Err(AppError::Held(h.refusal()));
    }
    store::lock_inventory(tx.conn()).await?;
    let Some(current) = store::library_for_change(tx.conn(), &body.target).await? else {
        return Ok(changed());
    };
    if current.archived || current.revision != target.revision {
        return Ok(changed());
    }
    // The titles' own profiles and folders, before and after; no `after` when they stay as they are.
    let (manager, ids, before, after, own_before, own_after) = if let Some(id) = body.restore {
        let Some(receipt) = sqlx::query_as::<_, Receipt>(
            "SELECT manager,titles,before_rows,after_rows,before_titles,after_titles FROM monitoring_transfers
            WHERE target=$1 AND kind=$2 AND id=$3 AND restored_at IS NULL AND finalized_at IS NULL FOR UPDATE",
        )
        .bind(&target.id)
        .bind(kind)
        .bind(id)
        .fetch_optional(tx.conn())
        .await?
        else {
            return Ok(changed());
        };
        let now = choices(tx.conn(), &target.id, &receipt.titles).await?;
        let own = own::of(tx.conn(), &target.id, kind, &receipt.titles).await?;
        if !body.finalize
            && (now != receipt.after_rows.0
                || receipt.after_titles.is_some_and(|written| own != written.0))
        {
            return Ok(changed());
        }
        let back = receipt
            .before_titles
            .filter(|_| !body.finalize)
            .map(|before| each(&receipt.titles, &before.0));
        let next = if body.finalize {
            now.clone()
        } else {
            receipt.before_rows.0
        };
        (receipt.manager, receipt.titles, now, next, own, back)
    } else {
        let manager = body.manager.ok_or_else(unknown)?;
        if selected
            != items(
                tx.conn(),
                &target.id,
                &manager,
                &source_library,
                kind,
                &body.titles,
            )
            .await?
        {
            return Ok(changed());
        }
        let ids: Vec<_> = selected.iter().filter_map(|t| t.tmdb).collect();
        let now = choices(tx.conn(), &target.id, &ids).await?;
        let own = own::of(tx.conn(), &target.id, kind, &ids).await?;
        let mut bring: Vec<Own> = selected
            .iter()
            .map(|item| brought(&target, item, &body.profiles))
            .collect();
        bring.sort_by_key(|o| o.tmdb);
        (manager, ids, now, proposed, own, Some(bring))
    };
    if !body.finalize && !busy(tx.conn(), &target, &manager, &ids).await?.is_empty() {
        return Ok(conflict_of(
            "Work still active",
            "Finish the downloads and imports of these titles first.",
        ));
    }
    // Even an empty library changes generation after an apply and restore.
    let last: i64 = sqlx::query_scalar(
        "SELECT coalesce(max(id),0) FROM monitoring_transfers WHERE target=$1 AND titles && $2",
    )
    .bind(&target.id)
    .bind(&ids)
    .fetch_one(tx.conn())
    .await?;
    let actor = caller.actor();
    let revision = hex::encode(Sha256::digest(
        json!([
            actor,
            kind,
            target.id,
            target.revision,
            manager,
            source_library,
            body.restore,
            body.finalize,
            last,
            body.titles,
            ids,
            selected,
            before,
            after,
            own_before,
            own_after
        ])
        .to_string(),
    ));
    let Some(confirm) = body.confirm else {
        let absent = absent(tx.conn(), &target.id, &ids).await?;
        tx.commit().await?;
        let own: Vec<_> = own_after
            .iter()
            .flatten()
            .filter(|o| !o.is_empty())
            .map(|o| {
                json!({"tmdb":o.tmdb,"profile":o.profile,
                    "folder":o.folder(&target.definition.destinations).map(crate::import::destination_path)})
            })
            .collect();
        return Ok(answer(
            json!({"absent":absent,"left":left,"notes":notes,"own":own,"naming":naming,"sources":body.titles,"before":before,"after":after,"revision":revision,"titles":ids,"destination":library_name(&target),"profile":target.definition.choices.profile,"source":manager,"library":source_library,"target":target.id}),
        ));
    };
    if revision != confirm || (!body.finalize && !body.importer_paused && !body.beside) {
        return Ok(changed());
    }
    if body.beside
        && !body.importer_paused
        && crate::acquire::schedule::read(tx.conn(), &target.id)
            .await?
            .is_some_and(|s| s.mode == crate::acquire::schedule::ON)
    {
        return Err(AppError::bad_request(
            "Automatic search of this library is on. Set it to Trial or Off first.",
        ));
    }
    if body.finalize {
        let id = body.restore.ok_or_else(unknown)?;
        sqlx::query("UPDATE monitoring_transfers SET finalized_at=now() WHERE id=$1")
            .bind(id)
            .execute(tx.conn())
            .await?;
        tx.append_one(event(
            "monitoring_finalized",
            "library",
            &target.id,
            &actor,
            json!({"receipt":id,"manager":manager,"titles":ids.len()}),
        ))
        .await?;
        tx.commit().await?;
        return Ok(answer(
            json!({"receipt":id,"finalized":true,"titles":ids.len(),"choices":before.len()}),
        ));
    }
    sqlx::query("DELETE FROM native_monitoring WHERE library_id=$1 AND tmdb_id=ANY($2)")
        .bind(&target.id)
        .bind(&ids)
        .execute(tx.conn())
        .await?;
    sqlx::query("INSERT INTO native_monitoring(library_id,kind,tmdb_id,season,episode,episode_tmdb_id,monitored,set_by)
      SELECT $1,$2,w.tmdb,w.season,w.episode,w.episode_id,w.monitored,$3 FROM jsonb_to_recordset($4)
      AS w(tmdb bigint,season int,episode int,episode_id bigint,monitored boolean)")
      .bind(&target.id).bind(kind).bind(&actor).bind(DbJson(&after)).execute(tx.conn()).await?;
    if kind == "movie" {
        // The editions chosen for a movie go with it when the move is taken back.
        sqlx::query(
            "DELETE FROM native_title_editions e WHERE e.library_id=$1 AND e.tmdb_id=ANY($2)
             AND NOT EXISTS (SELECT FROM native_monitoring m WHERE m.library_id=e.library_id
                             AND m.kind='movie' AND m.tmdb_id=e.tmdb_id)",
        )
        .bind(&target.id)
        .bind(&ids)
        .execute(tx.conn())
        .await?;
        if body.restore.is_none() {
            // A movie held in a named edition stays wanted in it, should its file be lost.
            cuts::brought(tx.conn(), &target.id, &manager, &ids, &standard, &actor).await?;
        }
    }
    if let Some(wanted) = &own_after {
        own::set(tx.conn(), &target.id, kind, wanted, &actor).await?;
    }
    let receipt: i64 = if let Some(id) = body.restore {
        sqlx::query("UPDATE monitoring_transfers SET restored_at=now() WHERE id=$1")
            .bind(id)
            .execute(tx.conn())
            .await?;
        id
    } else {
        let written = choices(tx.conn(), &target.id, &ids).await?;
        let own_written = own::of(tx.conn(), &target.id, kind, &ids).await?;
        sqlx::query_scalar(
            "INSERT INTO monitoring_transfers(target,kind,manager,titles,before_rows,after_rows,before_titles,after_titles)
        VALUES($1,$2,$3,$4,$5,$6,$7,$8) RETURNING id",
        )
        .bind(&target.id)
        .bind(kind)
        .bind(&manager)
        .bind(&ids)
        .bind(DbJson(&before))
        .bind(DbJson(&written))
        .bind(DbJson(&own_before))
        .bind(DbJson(&own_written))
        .fetch_one(tx.conn())
        .await?
    };
    let restored = body.restore.is_some();
    tx.append(vec![event("monitoring_transferred","library",&target.id,&actor,json!({
       "receipt":receipt,"manager":manager,"restored":restored,"titles":ids.len(),"choices":after.len()
    }))]).await?;
    // Another process may have recorded a grab while we waited for the
    // journal lock. Refuse the whole transaction, including its receipt.
    if !busy(tx.conn(), &target, &manager, &ids).await?.is_empty() {
        return Ok(conflict_of(
            "Work started",
            "Finish downloads and imports and review again.",
        ));
    }
    tx.commit().await?;
    Ok(answer(
        json!({"receipt":receipt,"restored":restored,"titles":ids.len(),"choices":after.len()}),
    ))
}
