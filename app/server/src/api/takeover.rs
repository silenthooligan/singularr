//! The guide that takes a job over from the service that did it: what Radarr or Sonarr holds, how
//! Bazarr, Maintainerr and Cleanuparr are set and what they did lately, and how much of Tautulli's
//! history is copied. Reading changes nothing.
//!
//! One change is made in the service, once the owner allows it: its own work is turned off, and on
//! again on the way back. A pause keeps what was on before it is sent, so a lost answer loses
//! nothing.
mod scores;

use super::{routes::ApiPath, state::AppState};
use crate::core::{
    auth::Caller,
    config::Integration,
    error::{AppError, AppResult},
    hold,
    journal::event,
    schema::ProblemDoc,
};
use crate::engines::arr::{ArrClient, IndexerSwitch, Judging, Outline, PAUSE_SEARCH};
use crate::lifecycle::claims;
use crate::plays::service::WHOLE_AT;
use axum::{
    Extension, Json, Router,
    body::Bytes,
    extract::State,
    http::header,
    response::IntoResponse,
    routing::{get, post},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use singularr_core::guide::{self, App, import, service::ServiceProfiles};
use singularr_sdk::error::OutboundError;
use singularr_sdk::kinds::{EngineError, PlayHistory};
use singularr_sdk::upkeep::{Pausable, UpkeepAct, UpkeepPlan, Work};
use sqlx::types::Json as DbJson;
use utoipa::{OpenApi, ToSchema};

/// Something the service has, by name, and whether it is switched on there.
#[derive(Serialize, ToSchema)]
struct TakeoverItem {
    name: String,
    on: bool,
}

/// A root folder as the service sees it.
#[derive(Serialize, ToSchema)]
struct TakeoverFolder {
    path: String,
    accessible: Option<bool>,
}

/// A rule with points in one of the service's quality profiles that cannot come over.
#[derive(Serialize, ToSchema)]
struct TakeoverLeft {
    name: String,
    points: i64,
    reason: String,
}

/// One of the service's quality profiles, with the titles Singularr last read under it, and what
/// of it can come over.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct TakeoverProfile {
    name: String,
    titles: i64,
    /// The quality profile of Singularr that stands for it. Absent: none does.
    suggested: Option<String>,
    /// That one came from the service, with its rules.
    brought: bool,
    /// That one has the qualities, limits, rules and points this one has in the service now.
    exact: bool,
    /// Its custom formats with points and the words it refuses or needs, as far as Singularr has
    /// the like.
    rules: usize,
    left: Vec<TakeoverLeft>,
    /// Qualities it allows that Singularr does not have.
    qualities_left: Vec<String>,
    /// Why it cannot come over as a whole.
    problem: Option<String>,
}

/// What a connected Radarr or Sonarr holds, its titles as last read and the rest read from it now.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct TakeoverOutline {
    manager: String,
    name: String,
    /// `radarr` or `sonarr`.
    kind: String,
    /// Its movies or shows.
    titles: i64,
    /// The profiles its titles have, the most used first.
    profiles: Vec<TakeoverProfile>,
    folders: Vec<TakeoverFolder>,
    /// Whether it renames the files it imports.
    renames: bool,
    /// Titles its lists never add.
    exclusions: usize,
    /// Its indexers, and whether it asks each by itself.
    indexers: Vec<TakeoverItem>,
    clients: Vec<TakeoverItem>,
    lists: Vec<TakeoverItem>,
    notices: Vec<String>,
    formats: usize,
    /// Delay profiles beside the one every manager has.
    delays: usize,
    releases: usize,
    /// Downloads in its queue now.
    queue: i64,
    /// Whether it still searches by itself.
    searches: bool,
    /// When Singularr turned its searching off. Absent: it did not.
    paused_at: Option<DateTime<Utc>>,
    /// Whether Singularr may turn it off and on.
    may_pause: bool,
}

/// What Singularr turned off in a service, as it was set.
#[derive(Deserialize, Serialize)]
struct Kept {
    id: String,
    name: String,
    set: serde_json::Value,
}

impl Kept {
    fn of(w: &Work) -> Kept {
        Kept {
            id: w.id.clone(),
            name: w.name.clone(),
            set: w.set.clone(),
        }
    }

    fn work(self) -> Work {
        Work {
            id: self.id,
            name: self.name,
            on: false,
            also: None,
            set: self.set,
        }
    }
}

#[derive(sqlx::FromRow)]
struct Pause {
    kept: DbJson<Vec<Kept>>,
    paused_at: DateTime<Utc>,
}

pub(super) fn service<'a>(
    s: &'a AppState,
    id: &str,
) -> AppResult<(&'a Integration, &'a ArrClient)> {
    let i = s
        .config
        .integration(id)
        .filter(|i| matches!(i.kind.as_str(), "radarr" | "sonarr"));
    i.zip(s.engines.folder_clients.get(id))
        .ok_or_else(|| AppError::not_found("Connect this service first."))
}

pub(super) fn unread(name: &str) -> AppError {
    AppError::Upstream(format!(
        "{name} did not answer. Check its connection and try again."
    ))
}

/// A name as the page may show it: never an address, nor one that carries the service's own key.
fn shown(i: &Integration, name: String) -> String {
    let keyed = |key: &str| !key.is_empty() && name.contains(key);
    if crate::core::safe_label(&name) && !i.secret.as_deref().is_some_and(keyed) {
        name
    } else {
        "Name withheld".into()
    }
}

async fn paused(s: &AppState, id: &str) -> AppResult<Option<Pause>> {
    Ok(
        sqlx::query_as("SELECT kept, paused_at FROM service_pauses WHERE integration=$1")
            .bind(id)
            .fetch_optional(&s.pool)
            .await?,
    )
}

/// The service's quality profiles, read as Singularr would take them over.
pub(super) fn theirs(i: &Integration, judging: &Judging) -> ServiceProfiles {
    let app = if i.kind.as_str() == "sonarr" {
        App::Sonarr
    } else {
        App::Radarr
    };
    guide::service::read(app, &judging.formats, &judging.profiles, &judging.releases)
}

async fn read(s: &AppState, id: &str) -> AppResult<TakeoverOutline> {
    let (i, client) = service(s, id)?;
    let failed = |_| unread(&i.name);
    let Outline {
        renames,
        indexers,
        clients,
        lists,
        notices,
        judging,
        delays,
        queue,
    } = client.outline().await.map_err(failed)?;
    let folders = client.manager_roots().await.map_err(failed)?;
    let exclusions = match s.engines.arr(id) {
        Some(engine) => engine.exclusions().await.map_err(failed)?.len(),
        None => 0,
    };
    let item = |name: String, on: bool| TakeoverItem {
        name: shown(i, name),
        on,
    };
    let used: Vec<(Option<String>, i64)> = sqlx::query_as(
        "SELECT e.profile, count(*) FROM title_engines e JOIN titles t ON t.id = e.title_id
         WHERE e.engine = $1 AND t.kind = $2 GROUP BY 1 ORDER BY 2 DESC, 1",
    )
    .bind(id)
    .bind(if i.kind.as_str() == "radarr" {
        "movie"
    } else {
        "show"
    })
    .fetch_all(&s.pool)
    .await?;
    let titles = used.iter().map(|(_, n)| n).sum();
    let (formats, releases) = (judging.formats.len(), judging.releases.len());
    let held = theirs(i, &judging);
    let same = scores::exact(s, id, &held).await?;
    let mut theirs = held.profiles;
    let policy = s.policy.current();
    let profiles = used
        .into_iter()
        .filter_map(|(name, titles)| {
            let name = name?;
            let suggested = policy.policy.lane_for_arr(id, &name).map(|l| l.id.clone());
            let row = theirs
                .iter()
                .position(|p| p.name == name)
                .map(|at| theirs.swap_remove(at))
                .unwrap_or_default();
            let exact = same.contains(&name);
            Some(TakeoverProfile {
                brought: exact || suggested == Some(import::taken_id(id, &row.key)),
                exact,
                suggested,
                rules: row.rules,
                left: row
                    .left
                    .into_iter()
                    .map(|l| TakeoverLeft {
                        name: shown(i, l.name),
                        points: l.points,
                        reason: l.reason,
                    })
                    .collect(),
                qualities_left: row.qualities_left,
                problem: row.problem,
                name: shown(i, name),
                titles,
            })
        })
        .collect();
    Ok(TakeoverOutline {
        manager: id.to_owned(),
        name: i.name.clone(),
        kind: i.kind.as_str().to_owned(),
        titles,
        profiles,
        folders: folders
            .into_iter()
            .filter(|f| {
                i.secret
                    .as_deref()
                    .is_none_or(|k| k.is_empty() || !f.path.contains(k))
            })
            .map(|f| TakeoverFolder {
                path: f.path,
                accessible: f.accessible,
            })
            .collect(),
        renames,
        exclusions,
        searches: indexers.iter().any(IndexerSwitch::on),
        indexers: indexers
            .into_iter()
            .map(|x| item(x.name.clone(), x.on()))
            .collect(),
        clients: clients.into_iter().map(|x| item(x.name, x.on)).collect(),
        lists: lists.into_iter().map(|x| item(x.name, x.on)).collect(),
        notices: notices.into_iter().map(|n| shown(i, n)).collect(),
        formats,
        delays,
        releases,
        queue,
        paused_at: paused(s, id).await?.map(|p| p.paused_at),
        may_pause: i.workspace_key.is_none() && s.engines.access.allows(id, PAUSE_SEARCH),
    })
}

/// How many of its last acts are read.
const LATELY: u32 = 12;

/// A title of the catalog that the service never removes.
#[derive(Serialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
struct TakeoverKept {
    /// `movie` or `show`.
    kind: String,
    tmdb_id: i64,
    title: String,
    year: Option<i32>,
}

/// How much of Tautulli's history is copied. The copies stay when it is disconnected.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct TakeoverPlays {
    /// The plays Tautulli holds now.
    there: i64,
    /// Those of them that are here.
    here: i64,
    /// The oldest play copied from it.
    since: Option<DateTime<Utc>>,
    /// When its whole history was last read to the end. Absent: not yet.
    whole_at: Option<DateTime<Utc>>,
}

/// How a connected Bazarr, Maintainerr, Cleanuparr or Tautulli is set, and what it did lately, read
/// from it now.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct TakeoverPlan {
    service: String,
    name: String,
    /// `bazarr`, `maintainerr`, `cleanuparr` or `tautulli`.
    kind: String,
    plan: UpkeepPlan,
    /// Tautulli alone.
    plays: Option<TakeoverPlays>,
    /// What it did last, newest first. Absent: it did not say.
    lately: Option<Vec<UpkeepAct>>,
    /// The titles it never removes that the catalog holds.
    kept: Vec<TakeoverKept>,
    /// How many of them the catalog does not hold.
    kept_unknown: usize,
}

async fn copied_plays(s: &AppState, history: &dyn PlayHistory) -> AppResult<TakeoverPlays> {
    let name = s.config.integration(history.id()).map(|i| i.name.as_str());
    let there = history
        .plays(0, 1, None)
        .await
        .map_err(|_| unread(name.unwrap_or("Tautulli")))?
        .total;
    let (here, since) =
        sqlx::query_as("SELECT count(*),min(started_at) FROM plays WHERE tautulli_id IS NOT NULL")
            .fetch_one(&s.pool)
            .await?;
    let whole_at = claims::marked_at(&s.pool, history.id(), WHOLE_AT).await?;
    Ok(TakeoverPlays {
        there,
        here,
        since,
        whole_at,
    })
}

async fn planned(s: &AppState, id: &str) -> AppResult<TakeoverPlan> {
    let unknown = || AppError::not_found("Connect this service first.");
    let i = s.config.integration(id).ok_or_else(unknown)?;
    if let Some(history) = s.engines.play_history.as_ref().filter(|h| h.id() == id) {
        return Ok(TakeoverPlan {
            service: id.to_owned(),
            name: i.name.clone(),
            kind: i.kind.as_str().to_owned(),
            plan: UpkeepPlan::default(),
            plays: Some(copied_plays(s, &**history).await?),
            lately: None,
            kept: vec![],
            kept_unknown: 0,
        });
    }
    let service = s.engines.upkeep(id).ok_or_else(unknown)?;
    let (plan, lately) = tokio::join!(service.plan(), service.lately(LATELY));
    let plan = plan.map_err(|_| unread(&i.name))?;
    let there = plan.removals.as_ref().map_or(&[][..], |r| &r.kept);
    let (items, tmdb): (Vec<_>, Vec<_>) = there
        .iter()
        .map(|k| (k.server_item.clone(), k.tmdb))
        .unzip();
    let mut kept: Vec<TakeoverKept> = sqlx::query_as(
        "SELECT DISTINCT ON (k.n) t.kind,t.tmdb_id,t.title,t.year
         FROM unnest($1::text[],$2::bigint[]) WITH ORDINALITY k(item,tmdb,n)
         JOIN titles t ON t.tmdb_id IS NOT NULL
            AND (t.id IN (SELECT title_id FROM title_server WHERE rating_key=k.item)
                OR t.kind='movie' AND t.tmdb_id=k.tmdb)
         ORDER BY k.n,(t.kind='movie' AND t.tmdb_id=k.tmdb) DESC NULLS LAST",
    )
    .bind(&items)
    .bind(&tmdb)
    .fetch_all(&s.pool)
    .await?;
    let kept_unknown = there.len() - kept.len();
    // Two seasons of a show are one title to keep.
    let mut seen = std::collections::HashSet::new();
    kept.retain(|k| seen.insert((k.kind.clone(), k.tmdb_id)));
    Ok(TakeoverPlan {
        service: id.to_owned(),
        name: i.name.clone(),
        kind: i.kind.as_str().to_owned(),
        plan,
        plays: None,
        lately: lately.ok(),
        kept,
        kept_unknown,
    })
}

/// How a connected Bazarr, Maintainerr, Cleanuparr or Tautulli is set, and what it did lately. It is
/// read, not changed.
#[utoipa::path(get, path = "/api/v1/takeovers/{id}/plan", tag = "settings",
    params(("id" = String, Path, description = "The service's integration id")),
    responses((status = 200, body = TakeoverPlan), (status = 401, body = ProblemDoc),
        (status = 403, body = ProblemDoc), (status = 404, body = ProblemDoc),
        (status = 502, description = "The service does not answer", body = ProblemDoc)))]
async fn plan(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
) -> AppResult<impl IntoResponse> {
    caller.owner_only("Takeovers")?;
    let view = planned(&s, &id).await?;
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(view)))
}

fn answer(view: TakeoverOutline) -> impl IntoResponse {
    ([(header::CACHE_CONTROL, "private, no-store")], Json(view))
}

/// A connected service that does one of Singularr's jobs, and whether it does.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct TakeoverWorking {
    service: String,
    /// `bazarr`, `maintainerr` or `cleanuparr`.
    kind: String,
    /// It does its job by itself now. Absent: it does not answer.
    working: Option<bool>,
}

/// Which connected Bazarr, Maintainerr and Cleanuparr do their job by themselves, asked of each now.
#[utoipa::path(get, path = "/api/v1/takeovers", tag = "settings",
    responses((status = 200, body = [TakeoverWorking]), (status = 401, body = ProblemDoc),
        (status = 403, body = ProblemDoc)))]
async fn working(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> AppResult<impl IntoResponse> {
    caller.owner_only("Takeovers")?;
    let asked = s.engines.upkeeps.iter().filter_map(|service| {
        let i = s.config.integration(service.id())?;
        Some(async move {
            TakeoverWorking {
                service: i.id.clone(),
                kind: i.kind.as_str().to_owned(),
                working: service.working().await.ok(),
            }
        })
    });
    let said = futures::future::join_all(asked).await;
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(said)))
}

/// What a connected Radarr or Sonarr holds and still does by itself. It is read, not changed.
#[utoipa::path(get, path = "/api/v1/takeovers/{id}", tag = "settings",
    params(("id" = String, Path, description = "The service's integration id")),
    responses((status = 200, body = TakeoverOutline), (status = 401, body = ProblemDoc),
        (status = 403, body = ProblemDoc), (status = 404, body = ProblemDoc),
        (status = 502, description = "The service does not answer", body = ProblemDoc)))]
async fn outline(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
) -> AppResult<impl IntoResponse> {
    caller.owner_only("Takeovers")?;
    s.engines.access.refresh_actions(&s.pool, &id).await?;
    Ok(answer(read(&s, &id).await?))
}

/// A part of a service's own work.
#[derive(Serialize, ToSchema)]
struct TakeoverPart {
    /// Names it to `pause`.
    id: String,
    name: String,
    on: bool,
    /// What else stops or is lost when it is turned off.
    also: Option<String>,
}

/// What a service does by itself, and what of it Singularr turned off.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct TakeoverWork {
    service: String,
    /// The action Singularr needs to turn it off and on.
    action: &'static str,
    /// The owner allows that.
    may_pause: bool,
    /// An indexer it searches, a rule, a source, a cleaner, a person who may ask.
    parts: Vec<TakeoverPart>,
    /// When Singularr last turned some of it off. Absent: nothing is off by Singularr.
    paused_at: Option<DateTime<Utc>>,
    /// What Singularr turned off and has not turned on again, by name.
    kept: Vec<String>,
}

/// Which parts of its work to turn off. Without a body: every one that is on.
#[derive(Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct TakeoverPause {
    parts: Option<Vec<String>>,
}

/// The services whose own work Singularr can turn off.
fn pausable<'a>(s: &'a AppState, id: &str) -> AppResult<(&'a Integration, &'a dyn Pausable)> {
    let found: Option<&dyn Pausable> = if let Some(client) = s.engines.folder_clients.get(id) {
        Some(client)
    } else if let Some(upkeep) = s.engines.upkeep(id) {
        Some(&**upkeep)
    } else {
        let site = s.engines.request_sites.iter().find(|r| r.id() == id);
        site.and_then(|r| r.pausable())
    };
    s.config
        .integration(id)
        .zip(found)
        .ok_or_else(|| AppError::not_found("Connect this service first."))
}

async fn own_work(s: &AppState, id: &str) -> AppResult<TakeoverWork> {
    let (i, service) = pausable(s, id)?;
    let parts = service.work().await.map_err(|_| unread(&i.name))?;
    // What was refused, or turned on there since, is not off.
    let kept = paused(s, id).await?.and_then(|k| {
        let off: Vec<Kept> = k.kept.0;
        let off: Vec<String> = off
            .into_iter()
            .filter(|w| !parts.iter().any(|p| p.on && p.id == w.id))
            .map(|w| shown(i, w.name))
            .collect();
        (!off.is_empty()).then_some((k.paused_at, off))
    });
    Ok(TakeoverWork {
        service: id.to_owned(),
        action: service.action(),
        may_pause: i.workspace_key.is_none() && s.engines.access.allows(id, service.action()),
        parts: parts
            .into_iter()
            .map(|w| TakeoverPart {
                id: w.id,
                name: shown(i, w.name),
                on: w.on,
                also: w.also,
            })
            .collect(),
        paused_at: kept.as_ref().map(|(at, _)| *at),
        kept: kept.map(|(_, off)| off).unwrap_or_default(),
    })
}

fn said(view: TakeoverWork) -> impl IntoResponse {
    ([(header::CACHE_CONTROL, "private, no-store")], Json(view))
}

/// What a connected service does by itself, part by part, asked of it now, and what of it
/// Singularr turned off.
#[utoipa::path(get, path = "/api/v1/takeovers/{id}/work", tag = "settings",
    params(("id" = String, Path, description = "The service's integration id")),
    responses((status = 200, body = TakeoverWork), (status = 401, body = ProblemDoc),
        (status = 403, body = ProblemDoc), (status = 404, body = ProblemDoc),
        (status = 502, description = "The service does not answer", body = ProblemDoc)))]
async fn work(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
) -> AppResult<impl IntoResponse> {
    caller.owner_only("Takeovers")?;
    s.engines.access.refresh_actions(&s.pool, &id).await?;
    Ok(said(own_work(&s, &id).await?))
}

/// One change of a service at a time, while nothing is on hold and the owner allows it. The turn
/// is a transaction of its own, so no other writer waits for the service's answer, and it is over
/// before the answer leaves, whatever came of the change: the next one never finds it still held.
async fn in_turn(
    s: &AppState,
    i: &Integration,
    action: &str,
    change: impl Future<Output = AppResult<()>>,
) -> AppResult<()> {
    let mut turn = s.pool.begin().await?;
    let done = match admitted(&mut turn, s, i, action).await {
        Ok(()) => change.await,
        Err(e) => Err(e),
    };
    // It wrote nothing. A connection lost here gives the turn back by itself.
    turn.rollback().await.ok();
    done
}

async fn admitted(
    turn: &mut sqlx::PgConnection,
    s: &AppState,
    i: &Integration,
    action: &str,
) -> AppResult<()> {
    if !sqlx::query_scalar::<_, bool>("SELECT pg_try_advisory_xact_lock(hashtextextended($1,0))")
        .bind(format!("takeover:{}", i.id))
        .fetch_one(&mut *turn)
        .await?
    {
        return Err(AppError::bad_request(
            "Another change of this service is running. Try again in a moment.",
        ));
    }
    if let Some(h) = hold::held_locked(&mut *turn).await? {
        return Err(AppError::Held(h.refusal()));
    }
    s.engines.access.refresh_actions(&s.pool, &i.id).await?;
    if i.workspace_key.is_some() || !s.engines.access.allows(&i.id, action) {
        let asked = i.kind.manifest().actions.iter().find(|a| a.id == action);
        return Err(AppError::Forbidden(format!(
            "Give Singularr the permission in {} first: {}.",
            i.name,
            asked.map_or(action, |a| a.label)
        )));
    }
    Ok(())
}

fn names(list: &[String]) -> String {
    match list {
        [all @ .., last] if !all.is_empty() => format!("{} and {last}", all.join(", ")),
        _ => list.join(""),
    }
}

/// What a change that did not work out says. A refusal is the service's own; a call it lost may
/// have arrived.
fn undone(i: &Integration, e: &EngineError) -> AppError {
    match e {
        EngineError::NotSent { .. }
        | EngineError::Login { .. }
        | EngineError::Outbound(OutboundError::Status { .. }) => AppError::Upstream(format!(
            "{} did not take the change. Check its version and its key, and try again.",
            i.name
        )),
        _ => unread(&i.name),
    }
}

/// Turn off what the service does by itself: Radarr's and Sonarr's searching, Bazarr's sources,
/// Maintainerr's rules, Cleanuparr's cleaners, who may ask in Seerr. What was on is kept for the
/// way back.
#[utoipa::path(post, path = "/api/v1/takeovers/{id}/pause", tag = "settings",
    params(("id" = String, Path, description = "The service's integration id")),
    request_body = Option<TakeoverPause>,
    responses((status = 200, body = TakeoverWork), (status = 401, body = ProblemDoc),
        (status = 403, body = ProblemDoc), (status = 404, body = ProblemDoc),
        (status = 400, body = ProblemDoc),
        (status = 502, description = "The service does not answer, or still does it", body = ProblemDoc)))]
async fn pause(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
    body: Bytes,
) -> AppResult<impl IntoResponse> {
    caller.owner_only("Takeovers")?;
    let (i, service) = pausable(&s, &id)?;
    let asked: TakeoverPause = if body.is_empty() {
        TakeoverPause::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|_| AppError::bad_request("Name the parts to turn off."))?
    };
    in_turn(&s, i, service.action(), async {
        let on: Vec<Work> = service
            .work()
            .await
            .map_err(|_| unread(&i.name))?
            .into_iter()
            .filter(|w| w.on && asked.parts.as_ref().is_none_or(|p| p.contains(&w.id)))
            .collect();
        if on.is_empty() {
            return Ok(());
        }
        // Kept before it is sent: a lost answer never loses what was on. What was switched on in
        // the service since an earlier pause joins what that one kept.
        let mut tx = s.journal.begin(&s.pool).await?;
        sqlx::query(
            "INSERT INTO service_pauses (integration, kept, actor) VALUES ($1, $2, $3)
             ON CONFLICT (integration) DO UPDATE SET paused_at = now(), actor = EXCLUDED.actor,
                 kept = EXCLUDED.kept || (
                     SELECT coalesce(jsonb_agg(o), '[]') FROM jsonb_array_elements(service_pauses.kept) o
                     WHERE NOT EXISTS (SELECT FROM jsonb_array_elements(EXCLUDED.kept) n
                                       WHERE n->'id' = o->'id'))",
        )
        .bind(&id)
        .bind(DbJson(on.iter().map(Kept::of).collect::<Vec<_>>()))
        .bind(caller.actor())
        .execute(tx.conn())
        .await?;
        let parts: Vec<String> = on.iter().map(|w| shown(i, w.name.clone())).collect();
        tx.append_one(event(
            "service_work_paused",
            "integration",
            &id,
            &caller.actor(),
            serde_json::json!({ "parts": parts }),
        ))
        .await?;
        tx.commit().await?;
        let still = service.turn(&on, false).await.map_err(|e| undone(i, &e))?;
        if still.is_empty() {
            return Ok(());
        }
        let still: Vec<String> = still.into_iter().map(|n| shown(i, n)).collect();
        Err(AppError::Upstream(format!(
            "{} did not turn off {}. Check it there and try again.",
            i.name,
            names(&still)
        )))
    })
    .await?;
    Ok(said(own_work(&s, &id).await?))
}

/// Turn on again what the pause turned off, as it was set, where the service still has it.
#[utoipa::path(post, path = "/api/v1/takeovers/{id}/resume", tag = "settings",
    params(("id" = String, Path, description = "The service's integration id")),
    responses((status = 200, body = TakeoverWork), (status = 401, body = ProblemDoc),
        (status = 403, body = ProblemDoc), (status = 404, body = ProblemDoc),
        (status = 400, body = ProblemDoc),
        (status = 502, description = "The service does not answer", body = ProblemDoc)))]
async fn resume(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
) -> AppResult<impl IntoResponse> {
    caller.owner_only("Takeovers")?;
    let (i, service) = pausable(&s, &id)?;
    in_turn(&s, i, service.action(), async {
        let Some(kept) = paused(&s, &id).await? else {
            return Err(AppError::bad_request(format!(
                "Singularr did not turn anything off in {}. Turn it on there.",
                i.name
            )));
        };
        let kept: Vec<Work> = kept.kept.0.into_iter().map(Kept::work).collect();
        let off = service.turn(&kept, true).await.map_err(|e| undone(i, &e))?;
        if !off.is_empty() {
            let off: Vec<String> = off.into_iter().map(|n| shown(i, n)).collect();
            return Err(AppError::Upstream(format!(
                "{} did not turn {} on again. Check it there and try again.",
                i.name,
                names(&off)
            )));
        }
        let mut tx = s.journal.begin(&s.pool).await?;
        sqlx::query("DELETE FROM service_pauses WHERE integration=$1")
            .bind(&id)
            .execute(tx.conn())
            .await?;
        let parts: Vec<String> = kept.into_iter().map(|w| shown(i, w.name)).collect();
        tx.append_one(event(
            "service_work_resumed",
            "integration",
            &id,
            &caller.actor(),
            serde_json::json!({ "parts": parts }),
        ))
        .await?;
        tx.commit().await?;
        Ok(())
    })
    .await?;
    Ok(said(own_work(&s, &id).await?))
}

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/takeovers", get(working))
        .route("/takeovers/{id}", get(outline))
        .route("/takeovers/{id}/plan", get(plan))
        .route("/takeovers/{id}/scores", get(scores::scores))
        .route("/takeovers/{id}/work", get(work))
        .route("/takeovers/{id}/pause", post(pause))
        .route("/takeovers/{id}/resume", post(resume))
}

#[derive(OpenApi)]
#[openapi(
    paths(working, outline, plan, scores::scores, work, pause, resume),
    components(schemas(
        TakeoverOutline,
        scores::TakeoverScores,
        TakeoverItem,
        TakeoverLeft,
        TakeoverFolder,
        TakeoverPlan,
        TakeoverPlays,
        TakeoverWorking,
        TakeoverKept,
        TakeoverPart,
        TakeoverPause,
        TakeoverWork
    ))
)]
struct TakeoverApi;

pub(super) fn openapi() -> utoipa::openapi::OpenApi {
    TakeoverApi::openapi()
}
