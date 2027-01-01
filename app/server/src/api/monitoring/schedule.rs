//! When each Native library searches by itself, what its searches came to, whether it replaces
//! files by itself, and the originals it keeps. The owner's alone: a schedule sends releases to a
//! download client, and replaces files, with nobody at the page.
use super::*;
use crate::acquire::schedule::{self, Settings};
use crate::core::config::IntegrationType;
use crate::engines::access::{DELETE_FILES, PLACE, PLACEMENT, REPLACE_IMPORT};
use crate::import::replacements::{self as replaced, GOES_AT, MADE};

const PAGE: i64 = 25;

/// The searches Native libraries make by themselves.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct SearchSchedules {
    libraries: Vec<LibrarySchedule>,
    /// The live sources set up: `direct` with an enabled indexer of its own, `prowlarr`,
    /// `jackett`.
    sources: Vec<&'static str>,
    /// Both placement actions, place and replace-import, are on. Without them nothing is replaced,
    /// brought back or removed.
    can_replace: bool,
    /// The placement worker may delete library files, and remove them after their days.
    can_delete: bool,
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
    /// Asked when the collected releases have nothing to take: `none`, `direct`,
    /// `prowlarr` or `jackett`.
    /// Requests and searches after a failed download use it in every mode.
    live_source: String,
    /// Live searches in any 24 hours.
    daily_limit: i32,
    /// The least hours before the live source is asked for the same title again. New releases
    /// are asked for sooner.
    repeat_hours: i32,
    /// Also search for what is held below its quality target.
    upgrades: bool,
    /// `ask`: a better file waits for the owner; `auto`: it replaces the original.
    replace_mode: String,
    /// Files replaced without asking in any 24 hours.
    replace_limit: i32,
    /// Days a replaced or deleted file is kept. None: it is never removed.
    keep_days: Option<i32>,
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
    /// Those that could not be read: nothing of them is searched.
    unread: i64,
    /// Movies or episodes missing now.
    missing: i64,
    /// Those the live source was never asked for.
    waiting: i64,
    /// What a trial would have taken, and how much of it in place of a file the library has.
    trial: i64,
    replacing: i64,
    /// Releases sent in the last 7 days.
    taken: i64,
    /// Live searches in the last 24 hours.
    live: i64,
    /// Movies or episodes held below their target, while the schedule covers upgrades.
    upgrades: i64,
    /// Better files that wait: for the owner, or for the day's limit.
    held: i64,
    /// Files replaced without asking in the last 24 hours.
    replaced: i64,
    /// Replaced files still kept, and their size.
    kept: i64,
    kept_bytes: i64,
    /// Deletions whose files are still kept, and their size.
    deleted: i64,
    deleted_bytes: i64,
}

/// A deletion whose files can still come back.
const DELETED: &str =
    "action='delete' AND done_at IS NOT NULL AND undone_at IS NULL AND purged_at IS NULL";

async fn counts(pool: &PgPool, library: &str, kind: &str) -> Result<ScheduleCounts, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT (SELECT count(DISTINCT tmdb_id) FROM native_monitoring
                 WHERE library_id=$1 AND kind=$2) AS monitored,
            (SELECT count(*) FROM native_search_titles WHERE library_id=$1) AS read,
            (SELECT count(*) FROM native_search_titles
             WHERE library_id=$1 AND problem IS NOT NULL) AS unread,
            count(*) FILTER (WHERE wanted AND NOT upgrade AND {out}) AS missing,
            count(*) FILTER (WHERE wanted AND upgrade) AS upgrades,
            count(*) FILTER (WHERE wanted AND live_at IS NULL AND {out} AND {asked}) AS waiting,
            count(*) FILTER (WHERE wanted AND outcome='trial') AS trial,
            count(*) FILTER (WHERE wanted AND upgrade AND outcome='trial') AS replacing,
            count(*) FILTER (WHERE outcome='taken' AND checked_at>now()-interval '7 days') AS taken,
            (SELECT count(*) FROM native_live_searches
             WHERE library_id=$1 AND asked_at>now()-interval '24 hours') AS live,
            (SELECT count(*) FROM native_imports
             WHERE library_id=$1 AND state='decided'
               AND wait_class IN ('upgrade_held','other_length')) AS held,
            (SELECT count(*) FROM ({MADE}) m) AS replaced,
            (SELECT count(*) FROM native_replacements
             WHERE library_id=$1 AND released_at IS NULL) AS kept,
            (SELECT coalesce(sum(CASE WHEN undone_at IS NULL THEN original_bytes ELSE bytes END),0)
             ::bigint FROM native_replacements WHERE library_id=$1 AND released_at IS NULL) AS kept_bytes,
            (SELECT count(*) FROM native_file_changes
             WHERE library_id=$1 AND {DELETED}) AS deleted,
            (SELECT coalesce(sum(bytes),0)::bigint FROM native_file_changes
             WHERE library_id=$1 AND {DELETED}) AS deleted_bytes
         FROM native_search_checks WHERE library_id=$1",
        out = schedule::is_out(),
        asked = schedule::ASKED_FOR
    )))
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
        upgrades: false,
        replace_mode: schedule::ASK.into(),
        replace_limit: schedule::REPLACE_LIMIT,
        keep_days: None,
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
        row.upgrades = s.upgrades;
        row.replace_mode = s.replace_mode;
        row.replace_limit = s.replace_limit;
        row.keep_days = s.keep_days;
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
pub(super) async fn schedules(State(s): State<AppState>) -> AppResult<impl IntoResponse> {
    let mut libraries = Vec::new();
    for kind in [TitleKind::Movie, TitleKind::Show] {
        for library in native_libraries(&s.pool, kind).await? {
            libraries.push(shown(&s.pool, &library).await?);
        }
    }
    let mut sources = Vec::new();
    let direct: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM native_indexers WHERE enabled AND connector IS NULL)",
    )
    .fetch_one(&s.pool)
    .await?;
    if direct {
        sources.push("direct");
    }
    for kind in IntegrationType::ALL {
        let word = kind.as_str();
        if s.engines.indexers.iter().any(|i| i.manager() == Some(word)) {
            sources.push(word);
        }
    }
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(SearchSchedules {
            libraries,
            sources,
            can_replace: s.engines.access.allows(PLACEMENT, PLACE)
                && s.engines.access.allows(PLACEMENT, REPLACE_IMPORT),
            can_delete: s.engines.access.allows(PLACEMENT, DELETE_FILES),
        }),
    ))
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ScheduleRequest {
    /// The revision the change was made over: 0 while none is saved.
    revision: i64,
    /// `off`, `trial` or `on`.
    mode: String,
    /// `none`, `direct`, `prowlarr` or `jackett`.
    live_source: String,
    /// 1 to 1000.
    daily_limit: i32,
    /// 6 to 2160.
    repeat_hours: i32,
    /// Search for better files too. Left out: as saved, off without one.
    #[serde(default)]
    upgrades: Option<bool>,
    /// `ask` or `auto`. Left out: as saved, `ask` without one.
    #[serde(default)]
    replace_mode: Option<String>,
    /// 1 to 200. Left out: as saved.
    #[serde(default)]
    replace_limit: Option<i32>,
    /// 1 to 365, or 0 to keep every replaced or deleted file. Left out: as saved.
    #[serde(default)]
    keep_days: Option<i32>,
}

/// Save a library's schedule. The next pass, within a minute, goes by it. Turned off, a search
/// going on sends nothing any more; back to `ask`, a replacement not yet with the placement worker
/// waits for the owner. A new `keepDays` counts from now for the originals kept already. Journaled
/// as `search_schedule_changed`.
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
    let actor = caller.actor();
    let mut tx = s.journal.begin(&s.pool).await?;
    let before = schedule::read(tx.conn(), &id).await?;
    let saved = before.as_ref();
    let to = Settings {
        mode: body.mode,
        live_source: body.live_source,
        daily_limit: body.daily_limit,
        repeat_hours: body.repeat_hours,
        upgrades: body
            .upgrades
            .unwrap_or_else(|| saved.is_some_and(|b| b.upgrades)),
        replace_mode: body.replace_mode.unwrap_or_else(|| {
            saved.map_or_else(|| schedule::ASK.into(), |b| b.replace_mode.clone())
        }),
        replace_limit: body
            .replace_limit
            .unwrap_or_else(|| saved.map_or(schedule::REPLACE_LIMIT, |b| b.replace_limit)),
        keep_days: match body.keep_days {
            None => saved.and_then(|b| b.keep_days),
            Some(0) => None,
            days => days,
        },
    };
    if let Some(why) = to.refused() {
        return Err(AppError::bad_request(why));
    }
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
        && (library.archived || to.mode != schedule::OFF || to.replace_mode != schedule::ASK)
    {
        return Ok(problem);
    }
    let Some(saved) = schedule::save(tx.conn(), &id, body.revision, &to, &actor).await? else {
        return Ok(conflict_of(
            "Schedule changed",
            "Another change was saved first. Refresh and try again.",
        ));
    };
    let settings = |s: &schedule::Schedule| {
        json!({"mode": s.mode, "live_source": s.live_source, "daily_limit": s.daily_limit,
            "repeat_hours": s.repeat_hours, "upgrades": s.upgrades,
            "replace_mode": s.replace_mode, "replace_limit": s.replace_limit,
            "keep_days": s.keep_days})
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
    /// One outcome: `taken`, `trial`, `nothing`, `held`, `notSent` or `error`; or `unread`, the
    /// titles that could not be read.
    outcome: Option<String>,
    /// Only searches for a better file than the one held (true), or for what was missing (false).
    upgrade: Option<bool>,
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
    /// The movie's edition searched for. None: any.
    edition: Option<String>,
    /// False once it is held at its target or no longer monitored.
    wanted: bool,
    /// Held below its target: the search was for a better file.
    upgrade: bool,
    /// The files the library has of it, for such a search: what a better one takes the place of.
    files: Vec<String>,
    checked_at: DateTime<Utc>,
    /// `collected`, `direct`, `prowlarr` or `jackett`.
    source: Option<String>,
    /// `taken`; `trial`: would have been taken; `nothing`; `held`: not searched; `notSent`;
    /// `error`; `unread`: the title could not be read, and nothing of it is searched.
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

/// The outcome that asks for the titles that could not be read.
const UNREAD: &str = "unread";

/// The last result of each movie or episode a library's schedule searched, the newest first, or
/// the titles that could not be read.
#[utoipa::path(get, path = "/api/v1/acquire/schedules/{library}/results", tag = "acquire",
    params(("library" = String, Path, description = "The Native library's id"), ResultsQuery),
    responses((status = 200, body = ScheduleResults), (status = 400, body = ProblemDoc),
        (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc)))]
pub(super) async fn results(
    State(s): State<AppState>,
    ApiPath(id): ApiPath<String>,
    ApiQuery(q): ApiQuery<ResultsQuery>,
) -> AppResult<impl IntoResponse> {
    let page = q.page.unwrap_or(1);
    let known = [
        "taken", "trial", "nothing", "held", "notSent", "error", UNREAD,
    ];
    if page == 0 || q.outcome.as_deref().is_some_and(|o| !known.contains(&o)) {
        return Err(AppError::bad_request("Choose a page and one outcome."));
    }
    let from = if q.outcome.as_deref() == Some(UNREAD) {
        // Laid out as a check that has never searched.
        "(SELECT library_id,tmdb_id,NULL::integer AS season,NULL::integer AS episode,
                 NULL::text AS edition,NULL::text AS edition_label,true AS wanted,false AS upgrade,read_at AS checked_at,
                 NULL::text AS source,'unread'::text AS outcome,problem AS reason,
                 NULL::text AS release,NULL::bigint AS act_id,NULL::timestamptz AS live_at,
                 NULL::timestamptz AS hold_until,NULL::date AS out_on,tmdb_id AS id
          FROM native_search_titles WHERE problem IS NOT NULL)"
    } else {
        "native_search_checks"
    };
    let mut rows: Vec<ScheduleResult> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT c.tmdb_id AS tmdb,t.title,t.year,c.season,c.episode,c.edition_label AS edition,c.wanted,c.upgrade,
            coalesce(f.files,'{{}}') AS files,c.checked_at,c.source,
            c.outcome,c.reason,c.release,c.act_id AS act,c.live_at,
            CASE WHEN c.wanted AND c.outcome<>'unread' AND s.mode<>'off' AND s.live_source<>'none'
                 THEN {} END AS live_again
         FROM {from} c JOIN native_search_schedules s USING (library_id)
         LEFT JOIN LATERAL (
             SELECT min(t.title) AS title,min(t.year) AS year FROM titles t
             WHERE t.tmdb_id=c.tmdb_id
               AND t.kind=(SELECT definition->>'kind' FROM defined_libraries WHERE id=$1)
             HAVING count(*)=1) t ON true
         LEFT JOIN LATERAL (
             SELECT array_agg(DISTINCT regexp_replace(x.relative_path,'^.*[/\\\\]','')) AS files
             FROM titles h JOIN copies x ON x.title_id=h.id
             JOIN defined_plex_sections d ON d.library=x.library_id AND d.id=c.library_id
             WHERE c.upgrade AND h.tmdb_id=c.tmdb_id AND h.kind=d.kind
               AND (c.episode IS NULL OR (x.season_number=c.season
                                          AND c.episode=ANY(x.episode_numbers)))
               AND (c.edition IS NULL OR x.edition_key=c.edition
                    OR lower(x.edition_label)=lower(c.edition_label))) f ON true
         WHERE c.library_id=$1 AND c.checked_at IS NOT NULL AND c.outcome IS NOT NULL
           AND ($2::text IS NULL OR c.outcome=$2) AND ($5::boolean IS NULL OR c.upgrade=$5)
         ORDER BY c.checked_at DESC,c.id DESC LIMIT $3 OFFSET $4",
        schedule::live_again("s.repeat_hours")
    )))
    .bind(&id)
    .bind(&q.outcome)
    .bind(PAGE + 1)
    .bind((i64::from(page) - 1) * PAGE)
    .bind(q.upgrade)
    .fetch_all(&s.pool)
    .await?;
    let more = rows.len() > PAGE as usize;
    rows.truncate(PAGE as usize);
    for row in &mut rows {
        row.files = std::mem::take(&mut row.files)
            .into_iter()
            .map(backlog::label)
            .collect();
        row.title = row.title.take().map(backlog::label);
        row.edition = row.edition.take().map(backlog::label);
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

#[derive(Deserialize, IntoParams)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub(super) struct ReplacementsQuery {
    page: Option<u32>,
    /// Only those whose replaced file is still kept.
    kept: Option<bool>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct Replacements {
    library: String,
    page: u32,
    more: bool,
    rows: Vec<Replacement>,
}

/// One file that replaced another, and what became of the original.
#[derive(Serialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
struct Replacement {
    /// The replacement's act, which names it to the way back.
    act: i64,
    /// The import that replaced it. None: a processing run did.
    import: Option<i64>,
    tmdb: i64,
    title: String,
    season: Option<i32>,
    episodes: Vec<i32>,
    edition: Option<String>,
    /// Without asking, by the library's setting.
    automatic: bool,
    /// Why the new file is better, or the flow that processed it.
    reason: String,
    release: String,
    /// The two file names, and their sizes.
    original: String,
    original_bytes: i64,
    installed: String,
    bytes: i64,
    replaced_at: DateTime<Utc>,
    /// `kept`: the original can come back; `returning`; `returned`: it did, and the replacement's
    /// file is kept in its place; `lost`: the kept file is gone or changed, so nothing can come
    /// back; `removed`: the original was removed.
    state: String,
    /// When the kept file is removed. None: never, or it is gone.
    goes_at: Option<DateTime<Utc>>,
    /// When the kept file was last read and found as it was, or not (`lost`).
    checked_at: Option<DateTime<Utc>>,
    released_at: Option<DateTime<Utc>>,
    undone_at: Option<DateTime<Utc>>,
    /// Why the original did not come back, or why the kept file stays.
    problem: Option<String>,
}

/// The files replaced in a library, the newest first, with their kept originals.
#[utoipa::path(get, path = "/api/v1/acquire/schedules/{library}/replacements", tag = "acquire",
    params(("library" = String, Path, description = "The Native library's id"), ReplacementsQuery),
    responses((status = 200, body = Replacements), (status = 400, body = ProblemDoc),
        (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc)))]
pub(super) async fn replacements(
    State(s): State<AppState>,
    ApiPath(id): ApiPath<String>,
    ApiQuery(q): ApiQuery<ReplacementsQuery>,
) -> AppResult<impl IntoResponse> {
    let page = q.page.unwrap_or(1);
    if page == 0 {
        return Err(AppError::bad_request("Choose a page."));
    }
    let mut rows: Vec<Replacement> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT r.act_id AS act,r.import_id AS import,r.tmdb_id AS tmdb,r.title,r.season,r.episodes,
            r.edition,r.automatic,r.reason,r.release,
            regexp_replace(r.original,'^.*/','') AS original,r.original_bytes,
            regexp_replace(r.installed,'^.*/','') AS installed,r.bytes,r.replaced_at,
            CASE WHEN r.undone_at IS NOT NULL THEN 'returned'
                 WHEN r.released_at IS NOT NULL THEN 'removed'
                 WHEN u.state NOT IN ('failed','cancelled') THEN 'returning'
                 WHEN r.lost IS NOT NULL THEN 'lost'
                 ELSE 'kept' END AS state,
            CASE WHEN r.released_at IS NULL AND r.kept_why IS NULL AND s.keep_days IS NOT NULL
                 THEN {GOES_AT} END AS goes_at,
            CASE WHEN r.released_at IS NULL THEN r.checked_at END AS checked_at,
            r.released_at,r.undone_at,
            CASE WHEN u.state IN ('failed','cancelled') THEN coalesce(u.error,'Not brought back')
                 WHEN r.released_at IS NULL THEN coalesce(r.lost,r.kept_why) END AS problem
         FROM native_replacements r
         LEFT JOIN native_search_schedules s ON s.library_id=r.library_id
         LEFT JOIN acts u ON u.id=r.undo_act_id
         WHERE r.library_id=$1 AND (NOT $2 OR r.released_at IS NULL)
         ORDER BY r.replaced_at DESC,r.act_id DESC LIMIT $3 OFFSET $4"
    )))
    .bind(&id)
    .bind(q.kept.unwrap_or(false))
    .bind(PAGE + 1)
    .bind((i64::from(page) - 1) * PAGE)
    .fetch_all(&s.pool)
    .await?;
    let more = rows.len() > PAGE as usize;
    rows.truncate(PAGE as usize);
    for row in &mut rows {
        for text in [
            &mut row.title,
            &mut row.reason,
            &mut row.release,
            &mut row.original,
            &mut row.installed,
        ] {
            *text = backlog::label(std::mem::take(text));
        }
        row.problem = row.problem.take().map(backlog::label);
    }
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(Replacements {
            library: id,
            page,
            more,
            rows,
        }),
    ))
}

/// Bring a replaced original back. The placement worker checks both files, returns the original to
/// its name and keeps the replacement in its place. Nothing replaces that title by itself again
/// until the owner does. Asked again while it is on its way, it changes nothing.
#[utoipa::path(post, path = "/api/v1/acquire/replacements/{act}/undo", tag = "acquire",
    params(("act" = i64, Path, description = "The replacement's act")),
    responses((status = 202, description = "On its way to the placement worker"),
        (status = 400, body = ProblemDoc), (status = 401, body = ProblemDoc),
        (status = 403, body = ProblemDoc),
        (status = 404, description = "No such replacement", body = ProblemDoc)))]
pub(super) async fn replacement_undo(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(act): ApiPath<i64>,
) -> AppResult<StatusCode> {
    let deps = crate::api::imports::deps(&s)?;
    replaced::bring_back(&deps, act, &caller.actor()).await?;
    Ok(StatusCode::ACCEPTED)
}
