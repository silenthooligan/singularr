//! When each Native library searches by itself, and what its searches came to. The owner's
//! alone: a schedule sends releases to a download client with nobody at the page.
use super::*;
use crate::acquire::schedule::{self, Settings};

const PAGE: i64 = 25;

/// The searches Native libraries make by themselves.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct SearchSchedules {
    libraries: Vec<LibrarySchedule>,
    /// The live sources set up: `direct` with an enabled indexer of its own, `prowlarr`.
    sources: Vec<&'static str>,
}

/// One library's schedule. Without a saved one it is off, with revision 0.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct LibrarySchedule {
    library: String,
    name: String,
    /// `movie` or `show`.
    kind: String,
    /// `off`; `trial`: decides and sends nothing; `on`.
    mode: String,
    /// Asked when the collected releases have nothing to take: `none`, `direct` or `prowlarr`.
    /// Requests and searches after a failed download use it in every mode.
    live_source: String,
    /// Live searches in any 24 hours.
    daily_limit: i32,
    /// The least hours before the live source is asked for the same title again. New releases
    /// are asked for sooner.
    repeat_hours: i32,
    revision: i64,
    changed_at: Option<DateTime<Utc>>,
    /// The last pass, and why it searched nothing.
    passed_at: Option<DateTime<Utc>>,
    problem: Option<String>,
    counts: ScheduleCounts,
}

#[derive(Default, Serialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
struct ScheduleCounts {
    /// Monitored titles, and those read so far.
    monitored: i64,
    read: i64,
    /// Movies or episodes missing now.
    missing: i64,
    /// Those the live source was never asked for.
    waiting: i64,
    /// What a trial would have taken.
    trial: i64,
    /// Releases sent in the last 7 days.
    taken: i64,
    /// Live searches in the last 24 hours.
    live: i64,
}

async fn counts(pool: &PgPool, library: &str, kind: &str) -> Result<ScheduleCounts, sqlx::Error> {
    sqlx::query_as(
        "SELECT (SELECT count(DISTINCT tmdb_id) FROM native_monitoring
                 WHERE library_id=$1 AND kind=$2) AS monitored,
            (SELECT count(*) FROM native_search_titles WHERE library_id=$1) AS read,
            count(*) FILTER (WHERE wanted) AS missing,
            count(*) FILTER (WHERE wanted AND live_at IS NULL) AS waiting,
            count(*) FILTER (WHERE wanted AND outcome='trial') AS trial,
            count(*) FILTER (WHERE outcome='taken' AND checked_at>now()-interval '7 days') AS taken,
            (SELECT count(*) FROM native_live_searches
             WHERE library_id=$1 AND asked_at>now()-interval '24 hours') AS live
         FROM native_search_checks WHERE library_id=$1",
    )
    .bind(library)
    .bind(kind)
    .fetch_one(pool)
    .await
}

async fn shown(pool: &PgPool, library: &DefinedLibrary) -> AppResult<LibrarySchedule> {
    let saved = {
        let mut conn = pool.acquire().await?;
        schedule::read(&mut conn, &library.id).await?
    };
    let counts = counts(pool, &library.id, &library.definition.kind).await?;
    let mut row = LibrarySchedule {
        library: library.id.clone(),
        name: backlog::label(library_name(library)),
        kind: library.definition.kind.clone(),
        mode: schedule::OFF.into(),
        live_source: schedule::NONE.into(),
        daily_limit: schedule::DAILY_LIMIT,
        repeat_hours: schedule::REPEAT_HOURS,
        revision: 0,
        changed_at: None,
        passed_at: None,
        problem: None,
        counts,
    };
    if let Some(s) = saved {
        row.mode = s.mode;
        row.live_source = s.live_source;
        row.daily_limit = s.daily_limit;
        row.repeat_hours = s.repeat_hours;
        row.revision = s.revision;
        row.changed_at = Some(s.changed_at);
        row.passed_at = s.passed_at;
        row.problem = s.problem.map(backlog::label);
    }
    Ok(row)
}

/// Each active Native library's schedule with its counts. Reading it searches nothing.
#[utoipa::path(get, path = "/api/v1/acquire/schedules", tag = "acquire",
    responses((status = 200, body = SearchSchedules), (status = 401, body = ProblemDoc),
        (status = 403, body = ProblemDoc)))]
pub(super) async fn schedules(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> AppResult<impl IntoResponse> {
    caller.owner_only("Search schedules")?;
    let mut libraries = Vec::new();
    for kind in [TitleKind::Movie, TitleKind::Show] {
        for library in native_libraries(&s.pool, kind).await? {
            libraries.push(shown(&s.pool, &library).await?);
        }
    }
    let mut sources = Vec::new();
    let direct: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT FROM native_indexers WHERE enabled)")
            .fetch_one(&s.pool)
            .await?;
    if direct {
        sources.push("direct");
    }
    if !s.engines.indexers.is_empty() {
        sources.push("prowlarr");
    }
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(SearchSchedules { libraries, sources }),
    ))
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ScheduleRequest {
    /// The revision the change was made over: 0 while none is saved.
    revision: i64,
    /// `off`, `trial` or `on`.
    mode: String,
    /// `none`, `direct` or `prowlarr`.
    live_source: String,
    /// 1 to 1000.
    daily_limit: i32,
    /// 6 to 2160.
    repeat_hours: i32,
}

/// Save a library's schedule. The next pass, within a minute, goes by it. Turned off, a search
/// going on sends nothing any more. Journaled as `search_schedule_changed`.
#[utoipa::path(put, path = "/api/v1/acquire/schedules/{library}", tag = "acquire",
    params(("library" = String, Path, description = "The Native library's id")),
    request_body = ScheduleRequest,
    responses((status = 200, body = LibrarySchedule), (status = 400, body = ProblemDoc),
        (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc),
        (status = 404, description = "No such library", body = ProblemDoc),
        (status = 409, description = "The library is archived or not Native, or the schedule changed since it was read", body = ProblemDoc)))]
pub(super) async fn schedule_put(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
    ApiJson(body): ApiJson<ScheduleRequest>,
) -> AppResult<Response> {
    caller.owner_only("Search schedules")?;
    let to = Settings {
        mode: body.mode,
        live_source: body.live_source,
        daily_limit: body.daily_limit,
        repeat_hours: body.repeat_hours,
    };
    if let Some(why) = to.refused() {
        return Err(AppError::bad_request(why));
    }
    let actor = caller.actor();
    let mut tx = s.journal.begin(&s.pool).await?;
    let library = defined::read(tx.conn(), &id)
        .await?
        .ok_or_else(|| AppError::not_found("This library does not exist."))?;
    let kind = if library.definition.kind == "show" {
        TitleKind::Show
    } else {
        TitleKind::Movie
    };
    // A library no longer Native keeps its schedule and can still turn it off.
    if let Some(problem) = refused(&library, kind, Asks::Change)
        && (library.archived || to.mode != schedule::OFF)
    {
        return Ok(problem);
    }
    let before = schedule::read(tx.conn(), &id).await?;
    let Some(saved) = schedule::save(tx.conn(), &id, body.revision, &to, &actor).await? else {
        return Ok(conflict_of(
            "Schedule changed",
            "Another change was saved first. Refresh and try again.",
        ));
    };
    let settings = |s: &schedule::Schedule| {
        json!({"mode": s.mode, "live_source": s.live_source, "daily_limit": s.daily_limit,
            "repeat_hours": s.repeat_hours})
    };
    tx.append_one(event(
        "search_schedule_changed",
        "library",
        &id,
        &actor,
        json!({"library": id, "library_name": library_name(&library),
            "before": before.as_ref().map(settings), "after": settings(&saved)}),
    ))
    .await?;
    tx.commit().await?;
    Ok(Json(shown(&s.pool, &library).await?).into_response())
}

#[derive(Deserialize, IntoParams)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub(super) struct ResultsQuery {
    page: Option<u32>,
    /// One outcome: `taken`, `trial`, `nothing`, `held`, `notSent` or `error`.
    outcome: Option<String>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct ScheduleResults {
    library: String,
    page: u32,
    more: bool,
    rows: Vec<ScheduleResult>,
}

/// What the last search of one movie or episode came to.
#[derive(Serialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
struct ScheduleResult {
    tmdb: i64,
    title: Option<String>,
    year: Option<i32>,
    season: Option<i32>,
    episode: Option<i32>,
    /// False once it is held or no longer monitored.
    wanted: bool,
    checked_at: DateTime<Utc>,
    /// `collected`, `direct` or `prowlarr`.
    source: Option<String>,
    /// `taken`; `trial`: would have been taken; `nothing`; `held`: not searched; `notSent`;
    /// `error`.
    outcome: String,
    reason: Option<String>,
    release: Option<String>,
    act: Option<i64>,
    /// When the live source was last asked for it.
    live_at: Option<DateTime<Utc>>,
    /// The earliest the live source is asked for it again, while it is missing and the schedule
    /// has a live source. The day's limit can make it later. None: its first turn is to come.
    live_again: Option<DateTime<Utc>>,
}

/// The last result of each movie or episode a library's schedule searched, the newest first.
#[utoipa::path(get, path = "/api/v1/acquire/schedules/{library}/results", tag = "acquire",
    params(("library" = String, Path, description = "The Native library's id"), ResultsQuery),
    responses((status = 200, body = ScheduleResults), (status = 400, body = ProblemDoc),
        (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc)))]
pub(super) async fn results(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
    ApiQuery(q): ApiQuery<ResultsQuery>,
) -> AppResult<impl IntoResponse> {
    caller.owner_only("Search schedules")?;
    let page = q.page.unwrap_or(1);
    let known = ["taken", "trial", "nothing", "held", "notSent", "error"];
    if page == 0 || q.outcome.as_deref().is_some_and(|o| !known.contains(&o)) {
        return Err(AppError::bad_request("Choose a page and one outcome."));
    }
    let mut rows: Vec<ScheduleResult> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT c.tmdb_id AS tmdb,t.title,t.year,c.season,c.episode,c.wanted,c.checked_at,c.source,
            c.outcome,c.reason,c.release,c.act_id AS act,c.live_at,
            CASE WHEN c.wanted AND s.mode<>'off' AND s.live_source<>'none' THEN {} END AS live_again
         FROM native_search_checks c JOIN native_search_schedules s USING (library_id)
         LEFT JOIN LATERAL (
             SELECT min(t.title) AS title,min(t.year) AS year FROM titles t
             WHERE t.tmdb_id=c.tmdb_id
               AND t.kind=(SELECT definition->>'kind' FROM defined_libraries WHERE id=$1)
             HAVING count(*)=1) t ON true
         WHERE c.library_id=$1 AND c.checked_at IS NOT NULL AND c.outcome IS NOT NULL
           AND ($2::text IS NULL OR c.outcome=$2)
         ORDER BY c.checked_at DESC,c.id DESC LIMIT $3 OFFSET $4",
        schedule::live_again("s.repeat_hours")
    )))
    .bind(&id)
    .bind(&q.outcome)
    .bind(PAGE + 1)
    .bind((i64::from(page) - 1) * PAGE)
    .fetch_all(&s.pool)
    .await?;
    let more = rows.len() > PAGE as usize;
    rows.truncate(PAGE as usize);
    for row in &mut rows {
        row.title = row.title.take().map(backlog::label);
        row.reason = row.reason.take().map(backlog::label);
        row.release = row.release.take().map(backlog::label);
    }
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(ScheduleResults {
            library: id,
            page,
            more,
            rows,
        }),
    ))
}
