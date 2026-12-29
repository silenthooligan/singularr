//! What leaves each Native library by the owner's rules, what left, and what is kept. The owner's alone:
//! the rules delete files.
use super::*;
use crate::engines::access::{DELETE_FILES, PLACEMENT};
use crate::retention::rules::{self, Rules, Saved};
use crate::retention::titles::{self, LEAVING, Scope};

const PAGE: i64 = 25;

/// The removal rules of the Native libraries.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct RetentionLibraries {
    libraries: Vec<LibraryRetention>,
    /// The placement worker may delete files. Without it nothing is removed.
    can_delete: bool,
}

/// One library's rules. Without saved ones it is off, with revision 0.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct LibraryRetention {
    library: String,
    name: String,
    /// `movie` or `show`.
    kind: String,
    /// It has a linked Plex library, which lists its files and plays.
    linked: bool,
    /// `off`; `trial`: lists what would leave and removes nothing; `on`.
    mode: String,
    /// `requested`: only what viewers asked for and the owner did not; `everything`.
    scope: String,
    /// Days after the last play once every file was watched. None: watched is no reason.
    watched_days: Option<i32>,
    /// Days without a play. None: unplayed is no reason.
    unplayed_days: Option<i32>,
    /// The least days on the list before a title goes.
    notice_days: i32,
    /// Removals in any 24 hours.
    daily_limit: i32,
    /// Days a deleted file is kept for recovery. None: until the owner removes it.
    keep_days: Option<i32>,
    revision: i64,
    changed_at: Option<DateTime<Utc>>,
    /// The last pass, and why it removed nothing.
    passed_at: Option<DateTime<Utc>>,
    problem: Option<String>,
    counts: RetentionCounts,
}

#[derive(Default, Serialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
struct RetentionCounts {
    /// Titles on the list, their size, and those that wait for a reason of their own.
    leaving: i64,
    leaving_bytes: i64,
    waiting: i64,
    /// Removals asked for in the last 24 hours.
    today: i64,
    /// Titles removed so far, and their size.
    removed: i64,
    removed_bytes: i64,
    kept: i64,
}

async fn shown(pool: &PgPool, library: &DefinedLibrary) -> AppResult<LibraryRetention> {
    let mut conn = pool.acquire().await?;
    let linked: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT FROM defined_plex_sections WHERE id=$1)")
            .bind(&library.id)
            .fetch_one(&mut *conn)
            .await?;
    let keep_days: Option<Option<i32>> =
        sqlx::query_scalar("SELECT keep_days FROM native_search_schedules WHERE library_id=$1")
            .bind(&library.id)
            .fetch_optional(&mut *conn)
            .await?;
    let counts: RetentionCounts = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE removing_at IS NULL AND removed_at IS NULL) AS leaving,
            coalesce(sum(bytes) FILTER (WHERE removing_at IS NULL AND removed_at IS NULL),0)::bigint
                AS leaving_bytes,
            count(problem) FILTER (WHERE removing_at IS NULL AND removed_at IS NULL) AS waiting,
            count(*) FILTER (WHERE removing_at>now()-interval '24 hours') AS today,
            count(*) FILTER (WHERE removed_at IS NOT NULL AND restored_at IS NULL) AS removed,
            coalesce(sum(bytes) FILTER (WHERE removed_at IS NOT NULL AND restored_at IS NULL),0)::bigint
                AS removed_bytes,
            (SELECT count(*) FROM library_keeps WHERE library_id=$1) AS kept
         FROM library_leaving WHERE library_id=$1",
    )
    .bind(&library.id)
    .fetch_one(&mut *conn)
    .await?;
    let default = Rules::default();
    let mut row = LibraryRetention {
        library: library.id.clone(),
        name: backlog::label(library_name(library)),
        kind: library.definition.kind.clone(),
        linked,
        mode: default.mode,
        scope: default.scope,
        watched_days: default.watched_days,
        unplayed_days: default.unplayed_days,
        notice_days: default.notice_days,
        daily_limit: default.daily_limit,
        keep_days: keep_days.flatten(),
        revision: 0,
        changed_at: None,
        passed_at: None,
        problem: None,
        counts,
    };
    if let Some(s) = rules::read(&mut conn, &library.id).await? {
        row.mode = s.mode;
        row.scope = s.scope;
        row.watched_days = s.watched_days;
        row.unplayed_days = s.unplayed_days;
        row.notice_days = s.notice_days;
        row.daily_limit = s.daily_limit;
        row.revision = s.revision;
        row.changed_at = Some(s.changed_at);
        row.passed_at = s.passed_at;
        row.problem = s.problem.map(backlog::label);
    }
    Ok(row)
}

/// Each active Native library's removal rules, with what is on its list.
#[utoipa::path(get, path = "/api/v1/acquire/retention", tag = "acquire",
    responses((status = 200, body = RetentionLibraries), (status = 401, body = ProblemDoc),
        (status = 403, body = ProblemDoc)))]
pub(super) async fn libraries(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> AppResult<impl IntoResponse> {
    caller.owner_only("Removal rules")?;
    let mut libraries = Vec::new();
    for kind in [TitleKind::Movie, TitleKind::Show] {
        for library in native_libraries(&s.pool, kind).await? {
            libraries.push(shown(&s.pool, &library).await?);
        }
    }
    s.engines.access.refresh_actions(&s.pool, PLACEMENT).await?;
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(RetentionLibraries {
            libraries,
            can_delete: s.config.placement_socket.is_some()
                && s.engines.access.allows(PLACEMENT, DELETE_FILES),
        }),
    ))
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct RetentionRequest {
    /// The revision the change was made over: 0 while none is saved.
    revision: i64,
    /// `off`, `trial` or `on`.
    mode: String,
    /// `requested` or `everything`.
    scope: String,
    /// 0 to 365, or null.
    watched_days: Option<i32>,
    /// 30 to 3650, or null.
    unplayed_days: Option<i32>,
    /// 1 to 90.
    notice_days: i32,
    /// 1 to 100.
    daily_limit: i32,
}

/// Save a library's removal rules. The next pass, within a minute, lists what they match. Turned on,
/// every title on the list gets its whole notice again. Journaled as `retention_changed`.
#[utoipa::path(put, path = "/api/v1/acquire/retention/{library}", tag = "acquire",
    params(("library" = String, Path, description = "The Native library's id")),
    request_body = RetentionRequest,
    responses((status = 200, body = LibraryRetention), (status = 400, body = ProblemDoc),
        (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc),
        (status = 404, description = "No such library", body = ProblemDoc),
        (status = 409, description = "The library is archived or not Native, or the rules changed since they were read", body = ProblemDoc)))]
pub(super) async fn put(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
    ApiJson(body): ApiJson<RetentionRequest>,
) -> AppResult<Response> {
    caller.owner_only("Removal rules")?;
    let actor = caller.actor();
    let to = Rules {
        mode: body.mode,
        scope: body.scope,
        watched_days: body.watched_days,
        unplayed_days: body.unplayed_days,
        notice_days: body.notice_days,
        daily_limit: body.daily_limit,
    };
    if let Some(why) = to.refused() {
        return Err(AppError::bad_request(why));
    }
    let mut tx = s.journal.begin(&s.pool).await?;
    let library = defined::read(tx.conn(), &id)
        .await?
        .ok_or_else(|| AppError::not_found("This library does not exist."))?;
    let kind = if library.definition.kind == "show" {
        TitleKind::Show
    } else {
        TitleKind::Movie
    };
    // A library no longer Native keeps its rules and can still turn them off.
    if let Some(problem) = refused(&library, kind, Asks::Change)
        && (library.archived || to.mode != rules::OFF)
    {
        return Ok(problem);
    }
    let before = rules::read(tx.conn(), &id).await?;
    let Some(saved) = rules::save(tx.conn(), &id, body.revision, &to, &actor).await? else {
        return Ok(conflict_of(
            "Settings changed",
            "Another change was saved first. Refresh and try again.",
        ));
    };
    let said = |s: &Saved| {
        json!({"mode": s.mode, "scope": s.scope, "watched_days": s.watched_days,
            "unplayed_days": s.unplayed_days, "notice_days": s.notice_days,
            "daily_limit": s.daily_limit})
    };
    tx.append_one(event(
        "retention_changed",
        "library",
        &id,
        &actor,
        json!({"library": id, "library_name": library_name(&library),
            "before": before.as_ref().map(said), "after": said(&saved)}),
    ))
    .await?;
    tx.commit().await?;
    Ok(Json(shown(&s.pool, &library).await?).into_response())
}

#[derive(Deserialize, IntoParams)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub(super) struct RetentionTitlesQuery {
    page: Option<u32>,
    /// `leaving` (the default), `removed` or `kept`.
    show: Option<String>,
    /// Part of a title.
    q: Option<String>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct RetentionTitles {
    library: String,
    page: u32,
    more: bool,
    rows: Vec<RetentionTitle>,
}

/// A movie, a season, or a whole show that is kept.
#[derive(Default, Serialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
struct RetentionTitle {
    kind: String,
    tmdb: i64,
    title: String,
    /// None: the movie, or every season of a kept show.
    season: Option<i32>,
    /// `leaving`; `removing`; `removed`; `restored`; `kept`.
    state: String,
    /// `watched` or `unplayed`. None for what is kept.
    reason: Option<String>,
    files: Option<i64>,
    bytes: Option<i64>,
    added_at: Option<DateTime<Utc>>,
    /// The last play, by anyone.
    played_at: Option<DateTime<Utc>>,
    /// Who asked for it, by name.
    asked_for: Vec<String>,
    listed_at: Option<DateTime<Utc>>,
    /// The earliest time it is removed.
    leaves_at: Option<DateTime<Utc>>,
    /// Why it stays for now.
    problem: Option<String>,
    removed_at: Option<DateTime<Utc>>,
    /// The deletions that removed it, each taken back with its own undo.
    changes: Vec<String>,
    /// Its files are still kept and can be restored.
    restorable: bool,
    /// When it was kept, and `restored` when it was brought back, else who kept it.
    kept_at: Option<DateTime<Utc>>,
    kept_by: Option<String>,
}

/// What is on a library's list with the day it leaves, what was removed, or what is kept.
#[utoipa::path(get, path = "/api/v1/acquire/retention/{library}/titles", tag = "acquire",
    params(("library" = String, Path, description = "The Native library's id"), RetentionTitlesQuery),
    responses((status = 200, body = RetentionTitles), (status = 400, body = ProblemDoc),
        (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc)))]
pub(super) async fn list(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
    ApiQuery(q): ApiQuery<RetentionTitlesQuery>,
) -> AppResult<impl IntoResponse> {
    caller.owner_only("Removal rules")?;
    let page = q.page.unwrap_or(1);
    let show = q.show.as_deref().unwrap_or("leaving");
    if page == 0 || !["leaving", "removed", "kept"].contains(&show) {
        return Err(AppError::bad_request(
            "Choose a page, and leaving, removed or kept.",
        ));
    }
    let part = q.q.as_deref().map(str::trim).unwrap_or_default();
    let sql = if show == "kept" {
        "SELECT k.kind,k.tmdb_id AS tmdb,k.title,k.season,'kept' AS state,NULL::text AS reason,
            NULL::bigint AS files,NULL::bigint AS bytes,NULL::timestamptz AS added_at,
            NULL::timestamptz AS played_at,'{}'::text[] AS asked_for,NULL::timestamptz AS listed_at,
            NULL::timestamptz AS leaves_at,NULL::text AS problem,NULL::timestamptz AS removed_at,
            '{}'::text[] AS changes,false AS restorable,k.kept_at,k.kept_by
         FROM library_keeps k WHERE k.library_id=$1 AND strpos(lower(k.title),lower($2))>0
         ORDER BY k.kept_at DESC,k.title,k.season LIMIT $3 OFFSET $4"
            .to_string()
    } else {
        let (pick, order) = if show == "removed" {
            (
                "(l.removing_at IS NOT NULL OR l.removed_at IS NOT NULL)",
                "l.removing_at DESC",
            )
        } else {
            (
                "l.removing_at IS NULL AND l.removed_at IS NULL",
                "l.leaves_at",
            )
        };
        format!(
            "SELECT x.*,x.tmdb_id AS tmdb,NULL::timestamptz AS kept_at,NULL::text AS kept_by,
                CASE WHEN x.restored_at IS NOT NULL THEN 'restored' WHEN x.removed_at IS NOT NULL THEN 'removed'
                     WHEN x.removing_at IS NOT NULL THEN 'removing' ELSE 'leaving' END AS state,
                x.removed_at IS NOT NULL AND x.restored_at IS NULL AND EXISTS (SELECT FROM native_file_changes c
                    WHERE c.id=ANY(x.changes) AND c.done_at IS NOT NULL AND c.undone_at IS NULL
                      AND c.purged_at IS NULL AND c.lost IS NULL) AS restorable
             FROM (SELECT {LEAVING},row_number() OVER (ORDER BY {order},l.title,l.season,l.id) AS at
                   FROM library_leaving l WHERE l.library_id=$1 AND {pick}
                     AND strpos(lower(l.title),lower($2))>0) x
             ORDER BY x.at LIMIT $3 OFFSET $4"
        )
    };
    let mut rows: Vec<RetentionTitle> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(&id)
        .bind(part)
        .bind(PAGE + 1)
        .bind((i64::from(page) - 1) * PAGE)
        .fetch_all(&s.pool)
        .await?;
    let more = rows.len() > PAGE as usize;
    rows.truncate(PAGE as usize);
    for row in &mut rows {
        row.title = backlog::label(std::mem::take(&mut row.title));
        row.problem = row.problem.take().map(backlog::label);
        for name in &mut row.asked_for {
            *name = backlog::label(std::mem::take(name));
        }
    }
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(RetentionTitles {
            library: id,
            page,
            more,
            rows,
        }),
    ))
}

/// A movie, a season, or a whole show.
#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct RetentionScope {
    /// `movie` or `show`.
    kind: TitleKind,
    tmdb: i64,
    /// A show's season. Left out: every season.
    season: Option<i32>,
}

impl RetentionScope {
    fn of<'a>(&'a self, library: &'a str) -> Scope<'a> {
        Scope {
            library,
            kind: self.kind.as_str(),
            tmdb: self.tmdb,
            season: self.season.filter(|_| self.kind == TitleKind::Show),
        }
    }
}

/// Keep a title: it comes off the list, and the rules leave it alone from then on.
#[utoipa::path(post, path = "/api/v1/acquire/retention/{library}/keep", tag = "acquire",
    params(("library" = String, Path, description = "The Native library's id")),
    request_body = RetentionScope,
    responses((status = 204, description = "Kept"), (status = 400, body = ProblemDoc),
        (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc),
        (status = 404, description = "No rules for this library, or a title the catalog does not hold", body = ProblemDoc)))]
pub(super) async fn keep(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
    ApiJson(body): ApiJson<RetentionScope>,
) -> AppResult<StatusCode> {
    caller.owner_only("Removal rules")?;
    let (actor, of) = (caller.actor(), body.of(&id));
    let mut tx = s.journal.begin(&s.pool).await?;
    if rules::read(tx.conn(), &id).await?.is_none() {
        return Err(AppError::not_found("This library has no removal rules."));
    }
    let title: String =
        sqlx::query_scalar("SELECT title FROM titles WHERE kind=$1 AND tmdb_id=$2 LIMIT 1")
            .bind(of.kind)
            .bind(of.tmdb)
            .fetch_optional(tx.conn())
            .await?
            .ok_or_else(|| AppError::not_found("This title is not in the catalog."))?;
    if titles::keep(tx.conn(), of, &title, &actor).await? {
        tx.append_one(decided("title_kept", of, &title, &actor))
            .await?;
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Let the rules decide about a kept title again. Asked twice, it changes nothing.
#[utoipa::path(post, path = "/api/v1/acquire/retention/{library}/release", tag = "acquire",
    params(("library" = String, Path, description = "The Native library's id")),
    request_body = RetentionScope,
    responses((status = 204, description = "No longer kept"), (status = 400, body = ProblemDoc),
        (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc)))]
pub(super) async fn release(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
    ApiJson(body): ApiJson<RetentionScope>,
) -> AppResult<StatusCode> {
    caller.owner_only("Removal rules")?;
    let (actor, of) = (caller.actor(), body.of(&id));
    let mut tx = s.journal.begin(&s.pool).await?;
    if let Some(title) = titles::release(tx.conn(), of).await? {
        tx.append_one(decided("title_released", of, &title, &actor))
            .await?;
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

fn decided(kind: &str, of: Scope<'_>, title: &str, actor: &str) -> crate::core::journal::NewEvent {
    event(
        kind,
        "library",
        of.library,
        actor,
        json!({"library": of.library, "kind": of.kind, "tmdb_id": of.tmdb, "title": title,
            "season": of.season}),
    )
}
