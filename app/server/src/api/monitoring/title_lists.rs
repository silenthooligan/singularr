//! The lists each Native library adds titles from, what they name and added, and the titles no list
//! adds. The owner's, or a key's that may change the automatic work.
use super::*;
use crate::metadata::TitleIds;
use crate::title_lists::sources;
use crate::title_lists::store::{self as lists, Asked, OFF, ON, TRIAL};

const PAGE: i64 = 25;
/// Lists offered by name; any studio, network or public list can be named besides them.
const OFFERED: [&str; 6] = [
    sources::COLLECTIONS,
    "popular-movies",
    "upcoming-movies",
    "popular-shows",
    "on-the-air",
    "trending",
];
/// Exclusions of a manager looked up by their TVDB id in one import.
const LOOKUPS: usize = 200;

/// The lists of the Native libraries.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct TitleLists {
    libraries: Vec<LibraryLists>,
    /// Lists to choose from, by kind. A genre as `genre-movie-28`, a studio as `studio-420`, a network as
    /// `network-49` and a public list by its address can be named besides them.
    offered: Vec<OfferedList>,
    /// Titles no list adds.
    excluded: i64,
    /// Managers whose exclusions can be read.
    managers: Vec<ListManager>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct OfferedList {
    source: String,
    name: String,
    /// `movie`, `show`, or `all` for a list of both.
    kind: String,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct ListManager {
    id: String,
    name: String,
    /// `movie` or `show`.
    kind: String,
}

/// One library's lists. Without saved ones it is off, with revision 0.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct LibraryLists {
    library: String,
    name: String,
    /// `movie` or `show`.
    kind: String,
    /// `off`; `trial`: says what would be added; `on`.
    mode: String,
    /// Titles added in any 24 hours.
    daily_limit: i32,
    revision: i64,
    changed_at: Option<DateTime<Utc>>,
    /// The last pass, and why it added nothing.
    passed_at: Option<DateTime<Utc>>,
    problem: Option<String>,
    /// The library searches for its titles by itself (`off`, `trial` or `on`).
    search: String,
    lists: Vec<LibraryList>,
    /// Titles the lists name and nothing holds.
    waiting: i64,
    /// Titles added in the last 24 hours.
    today: i64,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct LibraryList {
    source: String,
    name: String,
    least_rating: Option<i32>,
    least_votes: Option<i32>,
    /// Titles it named when it was last read.
    titles: i64,
    read_at: Option<DateTime<Utc>>,
    /// Why it was not read.
    problem: Option<String>,
}

async fn shown(pool: &PgPool, library: &DefinedLibrary) -> AppResult<LibraryLists> {
    let kind = &library.definition.kind;
    let mut conn = pool.acquire().await?;
    let saved = lists::read(&mut conn, &library.id).await?;
    let sources = lists::lists(&mut conn, &library.id).await?;
    let search: Option<String> =
        sqlx::query_scalar("SELECT mode FROM native_search_schedules WHERE library_id=$1")
            .bind(&library.id)
            .fetch_optional(&mut *conn)
            .await?;
    drop(conn);
    Ok(LibraryLists {
        library: library.id.clone(),
        name: backlog::label(library_name(library)),
        kind: kind.clone(),
        mode: saved.as_ref().map_or(OFF.into(), |s| s.mode.clone()),
        daily_limit: saved.as_ref().map_or(5, |s| s.daily_limit),
        revision: saved.as_ref().map_or(0, |s| s.revision),
        changed_at: saved.as_ref().map(|s| s.changed_at),
        passed_at: saved.as_ref().and_then(|s| s.passed_at),
        problem: saved.and_then(|s| s.problem).map(backlog::label),
        search: search.unwrap_or_else(|| OFF.into()),
        lists: sources
            .into_iter()
            .map(|l| LibraryList {
                source: l.source,
                name: backlog::label(l.name),
                least_rating: l.least_rating,
                least_votes: l.least_votes,
                titles: l.titles,
                read_at: l.read_at,
                problem: l.problem.map(backlog::label),
            })
            .collect(),
        waiting: lists::count_waiting(pool, &library.id, kind).await?,
        today: lists::added_today(pool, &library.id).await?,
    })
}

/// The lists each active Native library adds titles from.
#[utoipa::path(get, path = "/api/v1/acquire/title-lists", tag = "acquire",
    responses((status = 200, body = TitleLists), (status = 401, body = ProblemDoc),
        (status = 403, body = ProblemDoc)))]
pub(super) async fn title_lists(State(s): State<AppState>) -> AppResult<Json<TitleLists>> {
    let mut libraries = Vec::new();
    for kind in [TitleKind::Movie, TitleKind::Show] {
        for library in native_libraries(&s.pool, kind).await? {
            libraries.push(shown(&s.pool, &library).await?);
        }
    }
    let mut offered = Vec::new();
    for source in OFFERED {
        let fits = |kind| sources::known(source, kind).is_some();
        offered.push(OfferedList {
            source: source.into(),
            name: sources::name(&s, source).await,
            kind: match (fits(TitleKind::Movie), fits(TitleKind::Show)) {
                (true, true) => "all",
                (true, false) => "movie",
                _ => "show",
            }
            .into(),
        });
    }
    let managers = s
        .config
        .arrs
        .iter()
        .filter(|a| a.configured())
        .filter_map(|a| s.engines.arr(&a.id))
        .map(|a| ListManager {
            id: a.engine().id.clone(),
            name: super::super::panels::integration_name(&s.config, &a.engine().id),
            kind: a.engine().kind.as_str().into(),
        })
        .collect();
    Ok(Json(TitleLists {
        libraries,
        offered,
        excluded: lists::count_exclusions(&s.pool).await?,
        managers,
    }))
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct TitleListsRequest {
    /// The revision the change was made over: 0 while none is saved.
    revision: i64,
    /// `off`, `trial` or `on`.
    mode: String,
    /// 1 to 100.
    daily_limit: i32,
    /// At most 20, in their order.
    lists: Vec<ListRequest>,
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ListRequest {
    /// `collections`; a list of TMDB: `trending`, `popular-movies`, `upcoming-movies`, `popular-shows`,
    /// `on-the-air`, `genre-movie-<id>`, `genre-show-<id>`, `studio-<id>`, `network-<id>`; or the address of a
    /// public list of MDBList or StevenLu.
    source: String,
    /// 1 to 9, by TMDB's rating, or null.
    #[serde(default)]
    least_rating: Option<i32>,
    /// 1 to 1000000, or null.
    #[serde(default)]
    least_votes: Option<i32>,
}

/// Save the lists a library adds titles from. The next pass, within a minute, reads them. Journaled
/// as `title_lists_changed`.
#[utoipa::path(put, path = "/api/v1/acquire/title-lists/{library}", tag = "acquire",
    params(("library" = String, Path, description = "The Native library's id")),
    request_body = TitleListsRequest,
    responses((status = 200, body = LibraryLists), (status = 400, body = ProblemDoc),
        (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc),
        (status = 404, description = "No such library", body = ProblemDoc),
        (status = 409, description = "The library is archived or not Native, or the lists changed since they were read", body = ProblemDoc)))]
pub(super) async fn title_lists_put(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
    ApiJson(body): ApiJson<TitleListsRequest>,
) -> AppResult<Response> {
    let wrong = |why: &str| Err(AppError::bad_request(why));
    if ![OFF, TRIAL, ON].contains(&body.mode.as_str()) {
        return wrong("Choose off, trial or on.");
    }
    if !(1..=100).contains(&body.daily_limit) {
        return wrong("Choose from 1 to 100 titles a day.");
    }
    if body.lists.len() > lists::MOST_LISTS {
        return wrong("Choose at most 20 lists.");
    }
    if body.mode != OFF && body.lists.is_empty() {
        return wrong("Choose at least one list.");
    }
    let library = {
        let mut conn = s.pool.acquire().await?;
        defined::read(&mut conn, &id).await?
    }
    .ok_or_else(|| AppError::not_found("This library does not exist."))?;
    let kind = if library.definition.kind == "show" {
        TitleKind::Show
    } else {
        TitleKind::Movie
    };
    // Named before the journal is held: TMDB may take seconds.
    let mut to: Vec<Asked> = Vec::new();
    for list in &body.lists {
        let Some(source) = sources::known(&list.source, kind) else {
            return wrong(
                "Choose a list for this kind of library, or the address of a public list.",
            );
        };
        if to.iter().any(|l| l.source == source) {
            return wrong("Choose each list once.");
        }
        if list.least_rating.is_some_and(|r| !(1..=9).contains(&r)) {
            return wrong("Choose a rating from 1 to 9.");
        }
        if list
            .least_votes
            .is_some_and(|v| !(1..=1_000_000).contains(&v))
        {
            return wrong("Choose from 1 to 1000000 votes.");
        }
        to.push(Asked {
            name: sources::name(&s, &source).await,
            source,
            least_rating: list.least_rating,
            least_votes: list.least_votes,
        });
    }
    let actor = caller.actor();
    let mut tx = s.journal.begin(&s.pool).await?;
    let library = store::library_for_change(tx.conn(), &id)
        .await?
        .ok_or_else(|| AppError::not_found("This library does not exist."))?;
    // A library no longer Native keeps its lists and can still turn them off.
    if let Some(problem) = refused(&library, kind, Asks::Change)
        && (library.archived || body.mode != OFF)
    {
        return Ok(problem);
    }
    let said = |mode: &str, limit: i32, lists: &[(String, String)]| {
        json!({"mode": mode, "daily_limit": limit,
            "lists": lists.iter().map(|(source, name)| json!({"source": source, "name": name})).collect::<Vec<_>>()})
    };
    let before = match lists::read(tx.conn(), &id).await? {
        Some(b) => {
            let names: Vec<_> = lists::lists(tx.conn(), &id)
                .await?
                .into_iter()
                .map(|l| (l.source, l.name))
                .collect();
            Some(said(&b.mode, b.daily_limit, &names))
        }
        None => None,
    };
    let saved = lists::save(
        tx.conn(),
        &id,
        body.revision,
        &body.mode,
        body.daily_limit,
        &to,
        &actor,
    )
    .await?;
    let Some(saved) = saved else {
        return Ok(conflict_of(
            "Settings changed",
            "Another change was saved first. Refresh and try again.",
        ));
    };
    let names: Vec<_> = to.into_iter().map(|l| (l.source, l.name)).collect();
    tx.append_one(event(
        "title_lists_changed",
        "library",
        &id,
        &actor,
        json!({"library": id, "library_name": library_name(&library), "before": before,
            "after": said(&saved.mode, saved.daily_limit, &names)}),
    ))
    .await?;
    tx.commit().await?;
    Ok(Json(shown(&s.pool, &library).await?).into_response())
}

#[derive(Deserialize, IntoParams)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub(super) struct ListTitlesQuery {
    page: Option<u32>,
    /// `waiting` (the default) or `added`.
    show: Option<String>,
    /// Part of a title.
    q: Option<String>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct ListTitles {
    library: String,
    page: u32,
    more: bool,
    rows: Vec<ListTitle>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct ListTitle {
    /// `movie` or `show`.
    kind: String,
    tmdb: i64,
    title: String,
    year: Option<i32>,
    /// TMDB's, where the list says it.
    rating: Option<f64>,
    votes: Option<i64>,
    /// The list that names it.
    list: String,
    added_at: Option<DateTime<Utc>>,
    /// Why it was not added, and when that was tried.
    problem: Option<String>,
    tried_at: Option<DateTime<Utc>>,
}

fn part(q: Option<&String>) -> AppResult<&str> {
    let q = q.map_or("", |q| q.trim());
    if q.chars().count() > 200 {
        return Err(AppError::bad_request("Search for at most 200 characters."));
    }
    Ok(q)
}

/// The place of a page, with one row more to know whether another follows.
fn paged(page: Option<u32>) -> AppResult<(u32, (i64, i64))> {
    let page = page.unwrap_or(1);
    if !(1..=10_000).contains(&page) {
        return Err(AppError::bad_request("Choose a page from 1 to 10000."));
    }
    Ok((page, (PAGE + 1, (i64::from(page) - 1) * PAGE)))
}

/// What a library's lists name and nothing holds, or what they added, 25 to a page.
#[utoipa::path(get, path = "/api/v1/acquire/title-lists/{library}/titles", tag = "acquire",
    params(("library" = String, Path, description = "The Native library's id"), ListTitlesQuery),
    responses((status = 200, body = ListTitles), (status = 400, body = ProblemDoc),
        (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc),
        (status = 404, description = "No such library", body = ProblemDoc)))]
pub(super) async fn title_list_titles(
    State(s): State<AppState>,
    ApiPath(id): ApiPath<String>,
    ApiQuery(query): ApiQuery<ListTitlesQuery>,
) -> AppResult<Json<ListTitles>> {
    let q = part(query.q.as_ref())?;
    let (page, at) = paged(query.page)?;
    let library = {
        let mut conn = s.pool.acquire().await?;
        defined::read(&mut conn, &id).await?
    }
    .ok_or_else(|| AppError::not_found("This library does not exist."))?;
    let kind = library.definition.kind;
    let mut rows: Vec<ListTitle> = match query.show.as_deref().unwrap_or("waiting") {
        "waiting" => lists::waiting(&s.pool, &id, &kind, q, at)
            .await?
            .into_iter()
            .map(|t| ListTitle {
                kind: kind.clone(),
                tmdb: t.tmdb_id,
                title: backlog::label(t.title),
                year: t.year,
                rating: t.rating,
                votes: t.votes,
                list: backlog::label(t.list),
                added_at: None,
                problem: None,
                tried_at: None,
            })
            .collect(),
        "added" => lists::added(&s.pool, &id, q, at)
            .await?
            .into_iter()
            .map(|t| ListTitle {
                kind: kind.clone(),
                tmdb: t.tmdb_id,
                title: backlog::label(t.title),
                year: t.year,
                rating: None,
                votes: None,
                list: backlog::label(t.list.unwrap_or(t.source)),
                added_at: t.added_at,
                problem: t.problem.map(backlog::label),
                tried_at: Some(t.tried_at),
            })
            .collect(),
        _ => return Err(AppError::bad_request("Choose waiting or added.")),
    };
    let more = rows.len() > PAGE as usize;
    rows.truncate(PAGE as usize);
    Ok(Json(ListTitles {
        library: id,
        page,
        more,
        rows,
    }))
}

#[derive(Deserialize, IntoParams)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub(super) struct ExclusionsQuery {
    page: Option<u32>,
    /// `movie` or `show`; both when left out.
    kind: Option<String>,
    /// Part of a title.
    q: Option<String>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct TitleExclusions {
    page: u32,
    more: bool,
    rows: Vec<TitleExclusion>,
}

/// A title no list adds.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct TitleExclusion {
    /// `movie` or `show`.
    kind: String,
    tmdb: i64,
    title: String,
    year: Option<i32>,
    /// A person, a key, or the manager it was read from.
    excluded_by: String,
    excluded_at: DateTime<Utc>,
}

/// The titles no list adds, by name, 25 to a page.
#[utoipa::path(get, path = "/api/v1/acquire/title-exclusions", tag = "acquire",
    params(ExclusionsQuery),
    responses((status = 200, body = TitleExclusions), (status = 400, body = ProblemDoc),
        (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc)))]
pub(super) async fn title_exclusions(
    State(s): State<AppState>,
    ApiQuery(query): ApiQuery<ExclusionsQuery>,
) -> AppResult<Json<TitleExclusions>> {
    let q = part(query.q.as_ref())?;
    let (page, at) = paged(query.page)?;
    let kind = match query.kind.as_deref() {
        None => None,
        Some(k @ ("movie" | "show")) => Some(k),
        Some(_) => return Err(AppError::bad_request("Choose movie or show.")),
    };
    let mut rows: Vec<TitleExclusion> = lists::exclusions(&s.pool, kind, q, at)
        .await?
        .into_iter()
        .map(|x| TitleExclusion {
            kind: x.kind,
            tmdb: x.tmdb_id,
            title: backlog::label(x.title),
            year: x.year,
            excluded_by: x.excluded_by,
            excluded_at: x.excluded_at,
        })
        .collect();
    let more = rows.len() > PAGE as usize;
    rows.truncate(PAGE as usize);
    Ok(Json(TitleExclusions { page, more, rows }))
}

/// Exclude a title from every list. One a library holds or looks for stays. Asked twice, it changes
/// nothing.
#[utoipa::path(put, path = "/api/v1/acquire/title-exclusions/{id}", tag = "acquire",
    params(("id" = String, Path, description = "movie or show and TMDB ID")),
    responses((status = 204, description = "Excluded"), (status = 400, body = ProblemDoc),
        (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc),
        (status = 404, description = "TMDB does not know the title", body = ProblemDoc)))]
pub(super) async fn title_exclude(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
) -> AppResult<StatusCode> {
    let (kind, tmdb) = title_of(&id)?;
    let record = s.metadata.records(&s.pool).title(kind, tmdb).await?;
    let title = kept_title(&record.title, tmdb);
    let actor = caller.actor();
    let mut tx = s.journal.begin(&s.pool).await?;
    if lists::exclude(tx.conn(), kind.as_str(), tmdb, &title, record.year, &actor).await? {
        tx.append_one(decided("title_excluded", kind, tmdb, &title, &actor))
            .await?;
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Let lists add a title again. Asked twice, it changes nothing.
#[utoipa::path(delete, path = "/api/v1/acquire/title-exclusions/{id}", tag = "acquire",
    params(("id" = String, Path, description = "movie or show and TMDB ID")),
    responses((status = 204, description = "No longer excluded"), (status = 400, body = ProblemDoc),
        (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc)))]
pub(super) async fn title_allow(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
) -> AppResult<StatusCode> {
    let (kind, tmdb) = title_of(&id)?;
    let actor = caller.actor();
    let mut tx = s.journal.begin(&s.pool).await?;
    if let Some(title) = lists::allow(tx.conn(), kind.as_str(), tmdb).await? {
        tx.append_one(decided("title_allowed", kind, tmdb, &title, &actor))
            .await?;
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) fn decided(kind: &str, of: TitleKind, tmdb: i64, title: &str, actor: &str) -> NewEvent {
    event(
        kind,
        "title",
        format!("{}-{tmdb}", of.as_str()),
        actor,
        json!({"kind": of.as_str(), "tmdb_id": tmdb, "title": title}),
    )
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ExclusionsImport {
    /// The manager's integration id.
    manager: String,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct ExclusionsImported {
    /// Titles excluded now, and those that were already.
    added: usize,
    known: usize,
    /// Titles of the manager TMDB does not know by their id.
    unmatched: Vec<String>,
}

/// Read the titles a manager's lists never add, and exclude them here too. The manager is read, not
/// changed.
#[utoipa::path(post, path = "/api/v1/acquire/title-exclusions/import", tag = "acquire",
    request_body = ExclusionsImport,
    responses((status = 200, body = ExclusionsImported), (status = 400, body = ProblemDoc),
        (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc),
        (status = 404, description = "No such manager", body = ProblemDoc),
        (status = 502, description = "The manager does not answer", body = ProblemDoc)))]
pub(super) async fn title_exclusions_import(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiJson(body): ApiJson<ExclusionsImport>,
) -> AppResult<Json<ExclusionsImported>> {
    let manager = s
        .engines
        .arr(&body.manager)
        .ok_or_else(|| AppError::not_found("This manager is not connected."))?;
    let kind = manager.engine().kind;
    let given = manager
        .exclusions()
        .await
        .map_err(|e| AppError::Upstream(e.to_string()))?;
    let (mut found, mut unmatched, mut lookups) = (Vec::new(), Vec::new(), 0);
    for x in given {
        let title = backlog::label(x.title);
        let mut tmdb = x.tmdb.filter(|id| *id > 0);
        if tmdb.is_none()
            && let Some(tvdb) = x.tvdb.filter(|id| *id > 0)
        {
            tmdb = sqlx::query_scalar(
                "SELECT tmdb_id FROM titles WHERE kind=$1 AND tvdb_id=$2 AND tmdb_id IS NOT NULL LIMIT 1",
            )
            .bind(kind.as_str())
            .bind(tvdb)
            .fetch_optional(&s.pool)
            .await?;
            if tmdb.is_none() && lookups < LOOKUPS {
                lookups += 1;
                let ids = TitleIds {
                    kind,
                    tmdb: None,
                    tvdb: Some(tvdb),
                    imdb: None,
                };
                tmdb = s.metadata.tmdb.resolve(&ids).await.ok().flatten();
            }
        }
        match tmdb {
            Some(id) => found.push((id, title, x.year)),
            None => unmatched.push(title),
        }
    }
    let actor = caller.actor();
    let mut tx = s.journal.begin(&s.pool).await?;
    let mut added = 0;
    for (tmdb, title, year) in &found {
        if lists::exclude(tx.conn(), kind.as_str(), *tmdb, title, *year, &body.manager).await? {
            added += 1;
        }
    }
    if added > 0 {
        tx.append_one(event(
            "title_exclusions_imported",
            "integration",
            &body.manager,
            &actor,
            json!({"manager": body.manager, "kind": kind.as_str(), "added": added}),
        ))
        .await?;
    }
    tx.commit().await?;
    unmatched.truncate(100);
    Ok(Json(ExclusionsImported {
        added,
        known: found.len() - added,
        unmatched,
    }))
}
