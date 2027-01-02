//! The guide that takes a job over from the service that did it: what Radarr or Sonarr holds and
//! still does by itself, and its own searching turned off, and on again on the way back. Reading
//! changes nothing. A pause keeps what was on before it is sent, so a lost answer loses nothing.
//!
//! Bazarr, Maintainerr and Cleanuparr are only read: how each is set, and what it did lately. Of
//! Tautulli, how much of its history is copied.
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
    extract::State,
    http::header,
    response::IntoResponse,
    routing::{get, post},
};
use chrono::{DateTime, Utc};
use serde::Serialize;
use singularr_core::guide::{self, App, import, service::ServiceProfiles};
use singularr_sdk::kinds::PlayHistory;
use singularr_sdk::upkeep::{UpkeepAct, UpkeepPlan};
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

#[derive(sqlx::FromRow)]
struct Pause {
    indexers: DbJson<Vec<IndexerSwitch>>,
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
        sqlx::query_as("SELECT indexers, paused_at FROM service_pauses WHERE integration=$1")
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
    let mut theirs = theirs(i, &judging).profiles;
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
            Some(TakeoverProfile {
                brought: suggested == Some(import::taken_id(id, &row.key)),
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

/// One change of a service at a time, while nothing is on hold and the owner allows it. The turn
/// is a transaction of its own, so no other writer waits for the service's answer, and it is over
/// before the answer leaves, whatever came of the change: the next one never finds it still held.
async fn in_turn(
    s: &AppState,
    id: &str,
    i: &Integration,
    change: impl Future<Output = AppResult<()>>,
) -> AppResult<()> {
    let mut turn = s.pool.begin().await?;
    let done = match admitted(&mut turn, s, id, i).await {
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
    id: &str,
    i: &Integration,
) -> AppResult<()> {
    if !sqlx::query_scalar::<_, bool>("SELECT pg_try_advisory_xact_lock(hashtextextended($1,0))")
        .bind(format!("takeover:{id}"))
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
    s.engines.access.refresh_actions(&s.pool, id).await?;
    if i.workspace_key.is_some() || !s.engines.access.allows(id, PAUSE_SEARCH) {
        return Err(AppError::Forbidden(format!(
            "Allow Singularr to turn {}'s own searching off and on first.",
            i.name
        )));
    }
    Ok(())
}

/// Turn off the service's own searching: new releases and automatic searches, on every indexer.
/// What it is downloading it finishes. What was on is kept for the way back.
#[utoipa::path(post, path = "/api/v1/takeovers/{id}/pause", tag = "settings",
    params(("id" = String, Path, description = "The service's integration id")),
    responses((status = 200, body = TakeoverOutline), (status = 401, body = ProblemDoc),
        (status = 403, body = ProblemDoc), (status = 404, body = ProblemDoc),
        (status = 400, body = ProblemDoc),
        (status = 502, description = "The service does not answer, or still searches", body = ProblemDoc)))]
async fn pause(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
) -> AppResult<impl IntoResponse> {
    caller.owner_only("Takeovers")?;
    let (i, client) = service(&s, &id)?;
    in_turn(&s, &id, i, async {
        let on: Vec<IndexerSwitch> = client
            .indexer_switches()
            .await
            .map_err(|_| unread(&i.name))?
            .into_iter()
            .filter(IndexerSwitch::on)
            .collect();
        if !on.is_empty() {
            // Kept before it is sent: a lost answer never loses what was on. An indexer
            // switched on in the service since an earlier pause joins what that one kept.
            let mut tx = s.journal.begin(&s.pool).await?;
            sqlx::query(
                "INSERT INTO service_pauses (integration, indexers, actor) VALUES ($1, $2, $3)
                 ON CONFLICT (integration) DO UPDATE SET paused_at = now(), actor = EXCLUDED.actor,
                     indexers = EXCLUDED.indexers || (
                         SELECT coalesce(jsonb_agg(o), '[]') FROM jsonb_array_elements(service_pauses.indexers) o
                         WHERE NOT EXISTS (SELECT FROM jsonb_array_elements(EXCLUDED.indexers) n
                                           WHERE n->'id' = o->'id'))",
            )
            .bind(&id)
            .bind(DbJson(&on))
            .bind(caller.actor())
            .execute(tx.conn())
            .await?;
            tx.append_one(event(
                "service_search_paused",
                "integration",
                &id,
                &caller.actor(),
                serde_json::json!({"indexers": on.len()}),
            ))
            .await?;
            tx.commit().await?;
            let off: Vec<_> = on
                .into_iter()
                .map(|x| IndexerSwitch {
                    rss: false,
                    search: false,
                    ..x
                })
                .collect();
            let now = client
                .switch_indexers(&off)
                .await
                .map_err(|_| unread(&i.name))?;
            if now.iter().any(IndexerSwitch::on) {
                return Err(AppError::Upstream(format!(
                    "{} still searches by itself. Check its indexers and try again.",
                    i.name
                )));
            }
        }
        Ok(())
    })
    .await?;
    Ok(answer(read(&s, &id).await?))
}

/// Turn on again what the pause turned off, on each indexer the service still has.
#[utoipa::path(post, path = "/api/v1/takeovers/{id}/resume", tag = "settings",
    params(("id" = String, Path, description = "The service's integration id")),
    responses((status = 200, body = TakeoverOutline), (status = 401, body = ProblemDoc),
        (status = 403, body = ProblemDoc), (status = 404, body = ProblemDoc),
        (status = 400, body = ProblemDoc),
        (status = 502, description = "The service does not answer", body = ProblemDoc)))]
async fn resume(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
) -> AppResult<impl IntoResponse> {
    caller.owner_only("Takeovers")?;
    let (i, client) = service(&s, &id)?;
    in_turn(&s, &id, i, async {
        let Some(kept) = paused(&s, &id).await? else {
            return Err(AppError::bad_request(format!(
                "Singularr did not turn {}'s searching off. Turn it on there.",
                i.name
            )));
        };
        let now = client
            .switch_indexers(&kept.indexers)
            .await
            .map_err(|_| unread(&i.name))?;
        let back = |w: &IndexerSwitch| {
            now.iter()
                .find(|n| n.id == w.id)
                .is_none_or(|n| (n.rss, n.search) == (w.rss, w.search))
        };
        if !kept.indexers.iter().all(back) {
            return Err(AppError::Upstream(format!(
                "{} did not turn all of its searching on again. Check its indexers and try again.",
                i.name
            )));
        }
        let mut tx = s.journal.begin(&s.pool).await?;
        sqlx::query("DELETE FROM service_pauses WHERE integration=$1")
            .bind(&id)
            .execute(tx.conn())
            .await?;
        tx.append_one(event(
            "service_search_resumed",
            "integration",
            &id,
            &caller.actor(),
            serde_json::json!({"indexers": kept.indexers.len()}),
        ))
        .await?;
        tx.commit().await?;
        Ok(())
    })
    .await?;
    Ok(answer(read(&s, &id).await?))
}

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/takeovers", get(working))
        .route("/takeovers/{id}", get(outline))
        .route("/takeovers/{id}/plan", get(plan))
        .route("/takeovers/{id}/pause", post(pause))
        .route("/takeovers/{id}/resume", post(resume))
}

#[derive(OpenApi)]
#[openapi(
    paths(working, outline, plan, pause, resume),
    components(schemas(
        TakeoverOutline,
        TakeoverItem,
        TakeoverLeft,
        TakeoverFolder,
        TakeoverPlan,
        TakeoverPlays,
        TakeoverWorking,
        TakeoverKept
    ))
)]
struct TakeoverApi;

pub(super) fn openapi() -> utoipa::openapi::OpenApi {
    TakeoverApi::openapi()
}
