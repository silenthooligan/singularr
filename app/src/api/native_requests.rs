//! Requests fulfilled by Singularr (#66), the owner's side: Approve, Decline, Search again and
//! Retry of a portal request on a Native library, and the fulfillment that searches an approved
//! request at once and follows it to the media server's listing.
//!
//! - **The routes** are the owner's alone: `POST /api/v1/requests/intents/{id}/approve`,
//!   `/decline` (with its reason), `/search` (Search again) and `/retry` (the failed import
//!   examined again, else Search again). Each answers the request's state as both sides read it.
//! - **The fulfillment** ([`pass`], every 15 s and at once on `NOTIFY native_requests`): the
//!   requests of viewers set to automatic approval approved ([`approve_automatic`]), each open
//!   request's state read from its parts (`requests::native::reading`), then each request whose
//!   search is due searched through the automatic search (`native_auto::for_request`), as the
//!   fulfillment ([`FULFILLER`]), with the request's id on every search and grab. A request
//!   already listed by the media server is Available without a search.
//! - **A search asked for** stays asked for until its outcome is written: a request whose search
//!   is asked for and not taken yet is not read from its parts (its search says first what became
//!   of it), and a grab or an import that failed before its last search was taken is the past. A
//!   search that cannot start now (the fulfillment's runs all going on) is asked for again after
//!   [`RETRY_AFTER`], waking nothing; one taken with no outcome written (a restart, a failure) is
//!   taken again after [`SEARCH_STALE`].
//! - **Approval** reads the title's metadata record first ([`known`]): the catalog takes the
//!   title with the record's name, year and ids, and a season or an episode the record does not
//!   list is refused (422), as a monitoring choice is.

use super::config::conflict_of;
use super::native_auto::{self, RequestSearch};
use super::routes::{ApiJson, ApiPath, ApiQuery};
use super::state::AppState;
use crate::acquire::wanted::aired;
use crate::catalog::defined;
use crate::catalog::model::TitleKind;
use crate::core::auth::Caller;
use crate::core::error::{AppError, AppResult};
use crate::core::http::Problem;
use crate::core::schema::ProblemDoc;
use crate::requests::model::RequestIntent;
use crate::requests::native::{self, Decision, NativeRow, Part, Refusal};
use axum::{
    Extension, Json, Router,
    extract::State,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use chrono::Utc;
use futures::FutureExt;
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgListener;
use std::time::Duration;
use tokio::task::JoinHandle;
use utoipa::{OpenApi, ToSchema};

/// Who a request's own searches run as: the fulfillment, on the owner's behalf (the owner
/// approved the request, or set its viewer to automatic approval). Its journal entries name
/// the request.
pub const FULFILLER: &str = "requests";

/// Who writes a request's moves the fulfillment reads.
const ACTOR: &str = "requests:fulfillment";

/// How often the fulfillment runs when nothing wakes it.
const EVERY: Duration = Duration::from_secs(15);

/// The open requests one page reads, the searches a pass starts (as many runs as the fulfillment
/// may have going on), and the automatic approvals it makes.
const OPEN_PER_PAGE: i64 = 500;
const SEARCHES_PER_PASS: i64 = 10;
const AUTO_PER_PASS: i64 = 50;

/// How long a search that could not start waits before it is asked for again.
pub const RETRY_AFTER: Duration = Duration::from_secs(60);

/// How long after it was taken a search with no outcome written is taken again: one a restart or
/// a failure stopped. A request's run still going on in this process is joined, not run twice.
pub const SEARCH_STALE: Duration = Duration::from_secs(30 * 60);

fn fulfiller() -> Caller {
    Caller::Owner {
        email: FULFILLER.to_string(),
    }
}

/// What a pass did: the requests whose state moved, and the searches it started (each a task;
/// a caller that waits for them awaits the handles).
#[derive(Default)]
pub struct Passed {
    pub moved: usize,
    pub searches: Vec<JoinHandle<()>>,
}

/// A movie has one part without an episode. Resolve season records before
/// opening a transaction, including when Retry has to check the parts again.
type Episode = Option<(i32, i32)>;

async fn scopes(s: &AppState, row: &NativeRow) -> Option<Vec<Episode>> {
    if row.library_id.is_none() {
        return Some(Vec::new());
    }
    if row.kind != "show" {
        return Some(vec![None]);
    }
    let mut out = Vec::new();
    let records = s.metadata.records(&s.pool);
    let now = Utc::now();
    for season in &row.seasons {
        let numbers: Vec<i32> = match row.episode {
            Some(e) => vec![e],
            None => match records.season(row.tmdb_id, *season).await {
                Ok(record) => record
                    .episodes
                    .iter()
                    .filter(|e| e.number > 0 && aired(e.air_date.as_deref(), now))
                    .map(|e| e.number)
                    .collect(),
                Err(e) => {
                    tracing::warn!(request = row.intent_id, error = %e,
                        "a requested season's record could not be read: the request waits");
                    return None;
                }
            },
        };
        out.extend(numbers.into_iter().map(|number| Some((*season, number))));
    }
    Some(out)
}

async fn read_parts(
    conn: &mut sqlx::PgConnection,
    row: &NativeRow,
    scopes: &[Episode],
) -> Result<Vec<Part>, sqlx::Error> {
    let mut out = Vec::with_capacity(scopes.len());
    if let Some(library) = row.library_id.as_deref() {
        for episode in scopes {
            out.push(
                native::part(
                    &mut *conn,
                    library,
                    &row.kind,
                    row.tmdb_id,
                    *episode,
                    row.searched_at,
                    row.intent_id,
                )
                .await?,
            );
        }
    }
    Ok(out)
}

/// A missing season record leaves the request for the next pass.
async fn parts(s: &AppState, row: &NativeRow) -> AppResult<Option<Vec<Part>>> {
    let Some(scopes) = scopes(s, row).await else {
        return Ok(None);
    };
    let mut conn = s.pool.acquire().await?;
    Ok(Some(read_parts(&mut conn, row, &scopes).await?))
}

/// Read one request's state from its parts and write it when it moved. Returns whether it moved.
async fn settle_one(s: &AppState, row: &NativeRow) -> AppResult<bool> {
    let Some(parts) = parts(s, row).await? else {
        return Ok(false);
    };
    let (state, reason) = native::reading((&row.state, row.reason.as_deref()), &parts);
    Ok(native::settle(&s.pool, &s.journal, row, &state, reason.as_deref(), ACTOR).await?)
}

/// One pass of the fulfillment: the automatic approvals, every open request's state, then the
/// searches due.
pub async fn pass(s: &AppState) -> AppResult<Passed> {
    let mut passed = Passed {
        moved: approve_automatic(s).await?,
        ..Passed::default()
    };
    let through = native::open_end(&s.pool).await?;
    let mut after = 0;
    while after < through {
        let rows = native::open(&s.pool, after, through, OPEN_PER_PAGE).await?;
        let Some(last) = rows.last() else { break };
        after = last.intent_id;
        for row in rows {
            if settle_one(s, &row).await? {
                passed.moved += 1;
            }
        }
    }
    for row in native::take_due(&s.pool, SEARCHES_PER_PASS, SEARCH_STALE).await? {
        let s = s.clone();
        passed.searches.push(tokio::spawn(async move {
            if let Err(e) = search(&s, &row).await {
                tracing::warn!(request = row.intent_id, error = %e, "a request's search failed");
            }
        }));
    }
    Ok(passed)
}

/// A request's search, taken (`taken`, as the take read it), and what came of it on the request
/// ([`finish`]). A request moved on meanwhile (downloading, importing, available) is not
/// searched, nor one the media server lists in full: Available. A search that cannot start now
/// is asked for again after [`RETRY_AFTER`].
async fn search(s: &AppState, taken: &NativeRow) -> AppResult<()> {
    if !matches!(taken.state.as_str(), "approved" | "failed") {
        return finish(s, taken, None).await;
    }
    if let Some(parts) = parts(s, taken).await?
        && !parts.is_empty()
        && parts.iter().all(|p| *p == Part::Listed)
    {
        return finish(s, taken, None).await;
    }
    let library = match taken.library_id.as_deref() {
        Some(id) => {
            let mut conn = s.pool.acquire().await?;
            defined::read(&mut conn, id).await?
        }
        None => None,
    };
    let outcome = match library {
        None => Some(RequestSearch::Failed(
            "The library no longer exists".to_string(),
        )),
        Some(library) => {
            native_auto::for_request(
                s,
                &fulfiller(),
                library,
                taken.tmdb_id,
                taken.intent_id,
                &taken.seasons,
                taken.episode,
            )
            .await
        }
    };
    let Some(outcome) = outcome else {
        native::ask_again(&s.pool, taken.intent_id, RETRY_AFTER).await?;
        return Ok(());
    };
    finish(s, taken, Some(outcome)).await
}

/// A search's end on its request, with the ask it answered no longer asked for: the request read
/// again and from its parts since the search was taken, with what the search left (a release not
/// taken leaves its reason on the Approved request, a failure fails it with why, a grab is read
/// from its parts). A request moved on meanwhile keeps its state.
async fn finish(s: &AppState, taken: &NativeRow, outcome: Option<RequestSearch>) -> AppResult<()> {
    let now = {
        let mut conn = s.pool.acquire().await?;
        native::row(&mut conn, taken.intent_id).await?
    };
    let Some(now) = now else {
        return Ok(());
    };
    let (state, reason) = if matches!(now.state.as_str(), "approved" | "failed") {
        let stored = match outcome {
            Some(RequestSearch::NotTaken(why)) => {
                ("approved".to_string(), native::clean_reason(&why))
            }
            Some(RequestSearch::Failed(why)) => ("failed".to_string(), native::clean_reason(&why)),
            Some(RequestSearch::Sent) | None => (now.state.clone(), now.reason.clone()),
        };
        match parts(s, &now).await? {
            Some(parts) => native::reading((&stored.0, stored.1.as_deref()), &parts),
            None => stored,
        }
    } else {
        (now.state.clone(), now.reason.clone())
    };
    native::searched(
        &s.pool,
        &s.journal,
        &now,
        &state,
        reason.as_deref(),
        taken.search_asked_at,
        ACTOR,
    )
    .await?;
    Ok(())
}

/// What approval reads of a request's title before its transaction (TMDB may take seconds): the
/// record's name, year and ids, the seasons it lists, and for an episode request the episodes
/// its season lists.
async fn known(s: &AppState, intent: &RequestIntent) -> AppResult<native::Record> {
    let kind = if intent.kind == "show" {
        TitleKind::Show
    } else {
        TitleKind::Movie
    };
    let records = s.metadata.records(&s.pool);
    let record = records.title(kind, intent.tmdb_id).await?;
    let seasons: Vec<i32> = super::monitoring::listed_seasons(&record)
        .into_iter()
        .collect();
    let (scope, episode) = native::scope_of(intent);
    let episodes = match (kind, episode, scope.as_slice()) {
        (TitleKind::Show, Some(_), [season]) if seasons.contains(season) => {
            let listed = records.season(intent.tmdb_id, *season).await?;
            Some((*season, listed.episodes.iter().map(|e| e.number).collect()))
        }
        _ => None,
    };
    Ok(native::Record {
        title: super::monitoring::kept_title(&record.title, intent.tmdb_id),
        year: record.year,
        tvdb: record.tvdb,
        imdb: record.imdb.clone(),
        seasons,
        episodes,
    })
}

/// The requests of viewers set to automatic approval that wait for it ([`native::auto_due`]),
/// each approved as the owner's Approve approves it, its title's record read first. One the
/// record refuses (a season or an episode it does not list, too many seasons) is declined with
/// why; one whose record cannot be read now waits for the next pass. Returns how many were
/// decided.
pub async fn approve_automatic(s: &AppState) -> AppResult<usize> {
    let mut decided = 0;
    for id in native::auto_due(&s.pool, AUTO_PER_PASS).await? {
        let Some(intent) = native::intent(&s.pool, id).await? else {
            continue;
        };
        let record = match known(s, &intent).await {
            Ok(record) => record,
            Err(e) => {
                tracing::warn!(request = id, error = %e,
                    "a request's title record could not be read: its automatic approval waits");
                continue;
            }
        };
        let mut tx = s.journal.begin(&s.pool).await?;
        let d = match native::approve_in(&mut tx, id, native::AUTO, &record).await? {
            Decision::Refused(r @ (Refusal::NotListed(_) | Refusal::TooMany)) => {
                let (_, why) = r.words();
                native::decline_in(&mut tx, id, &why, native::AUTO).await?
            }
            d => d,
        };
        tx.commit().await?;
        decided += usize::from(matches!(d, Decision::Made(_)));
    }
    Ok(decided)
}

/// The fulfillment: a pass every [`EVERY`], and at once on each `NOTIFY native_requests` (an
/// approval, Search again). Stop it by aborting the handle.
pub fn spawn(s: AppState) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut listener = listen(&s).await;
        loop {
            match pass(&s).await {
                Ok(p) if p.moved > 0 || !p.searches.is_empty() => {
                    tracing::info!(
                        moved = p.moved,
                        searches = p.searches.len(),
                        "the requests' fulfillment ran"
                    );
                }
                Ok(_) => {}
                Err(e) => tracing::warn!(error = %e, "the requests' fulfillment did not run"),
            }
            match listener.as_mut() {
                Some(l) => match tokio::time::timeout(EVERY, l.recv()).await {
                    Ok(Ok(_)) => {
                        // The pass that runs next answers every wake-up so far: those that came
                        // during this pass are taken off, so they start no pass of their own.
                        if let Err(e) = drain(l).await {
                            tracing::warn!(error = %e, "the requests' listener broke off");
                            listener = None;
                        }
                    }
                    Err(_) => {}
                    Ok(Err(e)) => {
                        tracing::warn!(error = %e, "the requests' listener broke off");
                        listener = None;
                    }
                },
                None => {
                    tokio::time::sleep(EVERY).await;
                    listener = listen(&s).await;
                }
            }
        }
    })
}

/// The wake-ups already come, taken off without waiting.
async fn drain(l: &mut PgListener) -> Result<(), sqlx::Error> {
    while let Some(n) = l.try_recv().now_or_never() {
        if n?.is_none() {
            break;
        }
    }
    Ok(())
}

async fn listen(s: &AppState) -> Option<PgListener> {
    let mut l = PgListener::connect_with(&s.pool).await.ok()?;
    l.listen(native::CHANNEL).await.ok()?;
    Some(l)
}

/// What the owner may do with a request now.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct NativeActions {
    approve: bool,
    decline: bool,
    search_again: bool,
    retry: bool,
}

/// A Native request as both sides read it, with the owner's actions.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct NativeRequestView {
    intent_id: i64,
    /// `requested`, `approved`, `downloading`, `importing`, `available`, `declined` or `failed`.
    state: String,
    /// Why it was declined, or what holds or failed it.
    reason: Option<String>,
    /// The Native library its scope is monitored in.
    library: Option<String>,
    /// The movie edition the owner chose at approval, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    edition: Option<String>,
    actions: NativeActions,
}

async fn view(s: &AppState, id: i64) -> AppResult<Response> {
    let mut conn = s.pool.acquire().await?;
    let (state, reason) = native::state_of(&mut conn, id)
        .await?
        .ok_or_else(|| AppError::not_found("This request was not found."))?;
    let (library, edition) = native::row(&mut conn, id)
        .await?
        .map(|r| (r.library_id, r.approved_edition))
        .unwrap_or_default();
    let actions = NativeActions {
        approve: state == "requested",
        decline: state == "requested",
        search_again: matches!(state.as_str(), "approved" | "failed"),
        retry: state == "failed",
    };
    let body = NativeRequestView {
        intent_id: id,
        state,
        reason,
        library,
        edition,
        actions,
    };
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(body)).into_response())
}

fn refused(r: &Refusal) -> Response {
    let (title, why) = r.words();
    let code = match r {
        Refusal::NotFound => {
            return AppError::not_found("This request was not found.").into_response();
        }
        // What the title's record does not list, as a monitoring choice is refused.
        Refusal::NotListed(_) => "singularr.not_listed",
        Refusal::TooMany => "singularr.invalid",
        _ => return conflict_of(title, &why),
    };
    let mut p = Problem::new(StatusCode::UNPROCESSABLE_ENTITY, code, title);
    p.detail = Some(why);
    p.into_response()
}

/// What a decision answers: the request's view, or why it was refused.
async fn decided(s: &AppState, id: i64, d: Decision) -> AppResult<Response> {
    match d {
        Decision::Made(_) => view(s, id).await,
        Decision::Refused(r) => Ok(refused(&r)),
    }
}

#[derive(Deserialize, utoipa::IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query, rename_all = "camelCase")]
struct ApprovalQuery {
    /// A configured edition key for a movie. Omit for any edition.
    edition: Option<String>,
    /// The label shown to the owner. A changed label requires a new choice.
    #[serde(rename = "editionLabel")]
    edition_label: Option<String>,
}

/// Approve a Native request: its scope monitored in the Native library of its kind, the title
/// brought into the catalog with its metadata record's name, year and ids, and its search started
/// at once. A request the request rules have not read yet is read first. A season or an episode
/// the title's record does not list is refused, as is a request naming more than 100 seasons.
#[utoipa::path(post, path = "/api/v1/requests/intents/{id}/approve", tag = "requests",
    params(("id" = i64, Path, description = "The request: its portal intent"), ApprovalQuery),
    responses((status = 200, body = NativeRequestView), (status = 400, body = ProblemDoc), (status = 401, body = ProblemDoc),
        (status = 403, body = ProblemDoc), (status = 404, body = ProblemDoc),
        (status = 409, description = "Declined, decided already, not Native, or no Native library of its kind", body = ProblemDoc),
        (status = 422, description = "A season or an episode the title's record does not list, or more than 100 seasons", body = ProblemDoc),
        (status = 502, body = ProblemDoc)))]
async fn approve(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<i64>,
    ApiQuery(query): ApiQuery<ApprovalQuery>,
) -> AppResult<Response> {
    let Some(mut intent) = native::intent(&s.pool, id).await? else {
        return Ok(refused(&Refusal::NotFound));
    };
    // This route must not finish intake on a request for the Connected worker.
    if intent.seerr_user_id.is_some() {
        return Ok(refused(&Refusal::NotNative));
    }
    let edition = if let Some(key) = query.edition {
        if intent.kind != "movie" {
            return Err(AppError::bad_request("Only a movie can have an edition."));
        }
        let (editions, _) = crate::policy::load_editions(&s.config.editions_path)
            .map_err(|_| AppError::Internal("The edition list could not be read.".into()))?;
        let choice = editions.list.get(&key).ok_or_else(|| {
            AppError::bad_request("Choose an edition from the current movie edition list.")
        })?;
        if query.edition_label.as_deref() != Some(choice.label.as_str()) {
            return Err(AppError::bad_request(
                "The movie edition changed. Reopen the request and choose an edition again.",
            ));
        }
        Some(choice.label.clone())
    } else if query.edition_label.is_some() {
        return Err(AppError::bad_request(
            "Choose an edition from the current list.",
        ));
    } else {
        None
    };
    if intent.state == "new" {
        crate::requests::intents::process_one(&s.pool, &s.journal, &s.requests.rules, &intent)
            .await?;
        intent = native::intent(&s.pool, id)
            .await?
            .ok_or_else(|| AppError::not_found("This request was not found."))?;
    }
    // Only a request waiting for the owner reads its title's record (TMDB may take seconds, so
    // before the transaction); any other is refused as it stands.
    let waiting = {
        let mut conn = s.pool.acquire().await?;
        native::state_of(&mut conn, id).await?
    }
    .is_some_and(|(state, _)| state == "requested");
    let record = if waiting {
        known(&s, &intent).await?
    } else {
        native::Record::default()
    };
    let mut tx = s.journal.begin(&s.pool).await?;
    let d = native::approve_edition_in(&mut tx, id, &caller.actor(), &record, edition.as_deref())
        .await?;
    tx.commit().await?;
    decided(&s, id, d).await
}

/// The reason a request is declined with: both sides read it.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct DeclineBody {
    reason: String,
}

/// Decline a request waiting for the owner, with its reason, which the viewer reads too.
#[utoipa::path(post, path = "/api/v1/requests/intents/{id}/decline", tag = "requests",
    params(("id" = i64, Path, description = "The request: its portal intent")),
    request_body = DeclineBody,
    responses((status = 200, body = NativeRequestView), (status = 400, body = ProblemDoc),
        (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc),
        (status = 404, body = ProblemDoc), (status = 409, body = ProblemDoc)))]
async fn decline(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<i64>,
    ApiJson(body): ApiJson<DeclineBody>,
) -> AppResult<Response> {
    let reason = native::clean_reason(&body.reason)
        .ok_or_else(|| AppError::bad_request("Reason required"))?;
    let mut tx = s.journal.begin(&s.pool).await?;
    let d = native::decline_in(&mut tx, id, &reason, &caller.actor()).await?;
    tx.commit().await?;
    decided(&s, id, d).await
}

/// Search again: an approved or failed request is searched again at once, under the same
/// request.
#[utoipa::path(post, path = "/api/v1/requests/intents/{id}/search", tag = "requests",
    params(("id" = i64, Path, description = "The request: its portal intent")),
    responses((status = 200, body = NativeRequestView), (status = 401, body = ProblemDoc),
        (status = 403, body = ProblemDoc), (status = 404, body = ProblemDoc),
        (status = 409, body = ProblemDoc)))]
async fn search_again(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<i64>,
) -> AppResult<Response> {
    let mut tx = s.journal.begin(&s.pool).await?;
    let d = native::ask_search_in(&mut tx, id, &caller.actor()).await?;
    tx.commit().await?;
    decided(&s, id, d).await
}

/// Retry a failed request under the same request: its failed import examined again from the
/// start, else its search again.
#[utoipa::path(post, path = "/api/v1/requests/intents/{id}/retry", tag = "requests",
    params(("id" = i64, Path, description = "The request: its portal intent")),
    responses((status = 200, body = NativeRequestView), (status = 401, body = ProblemDoc),
        (status = 403, body = ProblemDoc), (status = 404, body = ProblemDoc),
        (status = 409, body = ProblemDoc)))]
async fn retry(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<i64>,
) -> AppResult<Response> {
    let row = {
        let mut conn = s.pool.acquire().await?;
        let Some(row) = native::row(&mut conn, id).await? else {
            // Intake can fail before a decision starts any work.
            if native::state_of(&mut conn, id).await?.is_some() {
                return Ok(conflict_of(
                    "Not retried",
                    "This request has no search or import to retry.",
                ));
            }
            return Err(AppError::not_found("This request was not found."));
        };
        row
    };
    let changed = || conflict_of("Not retried", "This request has changed. Check its status.");
    if row.state != "failed" {
        return Ok(changed());
    }
    let Some(scopes) = scopes(&s, &row).await else {
        return Ok(conflict_of(
            "Not retried",
            "The season could not be read. Try again.",
        ));
    };
    let current = {
        let mut conn = s.pool.acquire().await?;
        read_parts(&mut conn, &row, &scopes).await?
    };
    if let Some((_, Some(import))) = native::failure(&current) {
        let actor = caller.actor();
        return match crate::import::retry_request(&s.pool, &s.journal, import, &actor, &row).await?
        {
            crate::import::Asked::Done(_) => {
                settle_one(&s, &row).await?;
                view(&s, id).await
            }
            crate::import::Asked::Missing => view(&s, id).await,
            crate::import::Asked::Refused(why) | crate::import::Asked::Forbidden(why) => {
                Ok(conflict_of("Not retried", why))
            }
        };
    }
    // A previous Retry may already have reopened the import while the
    // request still reads Failed. Only Search again can override active work.
    if current
        .iter()
        .any(|p| matches!(p, Part::Downloading | Part::Importing(_)))
        || (!current.is_empty() && current.iter().all(|p| *p == Part::Listed))
    {
        return Ok(changed());
    }
    let mut tx = s.journal.begin(&s.pool).await?;
    if !native::lock_failed(tx.conn(), &row).await?
        || read_parts(tx.conn(), &row, &scopes).await? != current
    {
        return Ok(changed());
    }
    let d = native::ask_search_in(&mut tx, id, &caller.actor()).await?;
    tx.commit().await?;
    decided(&s, id, d).await
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/requests/intents/{id}/approve", post(approve))
        .route("/requests/intents/{id}/decline", post(decline))
        .route("/requests/intents/{id}/search", post(search_again))
        .route("/requests/intents/{id}/retry", post(retry))
}

#[derive(OpenApi)]
#[openapi(
    paths(approve, decline, search_again, retry),
    components(schemas(NativeRequestView, NativeActions, DeclineBody))
)]
struct NativeRequestsApi;

pub fn openapi() -> utoipa::openapi::OpenApi {
    NativeRequestsApi::openapi()
}
