//! The files of a title in a Native library: what is on disk, a rename, a deletion or a move the
//! owner confirms, what became of each, and the removal of a subtitle Singularr wrote. The owner's alone.
use super::*;
use crate::import::changes::{self, ChangedFile, FileChangeAsk, GOES_AT, Given, LibraryFiles};
use crate::import::subtitles;
use crate::metadata::record::EpisodeSpan;

const PAGE: i64 = 25;

#[derive(Deserialize, IntoParams)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub(super) struct FilesQuery {
    /// `movie` or `show`.
    kind: TitleKind,
    tmdb: i64,
    /// A show's season. Left out: the first one with a file.
    season: Option<i32>,
    /// One of a movie's files, by its `path`, and the edition it is to be, by key or name: the
    /// review shows the file as that edition. Or one of a show's files, and the first and the last
    /// of the episodes it holds.
    file: Option<String>,
    edition: Option<String>,
    first_episode: Option<i32>,
    last_episode: Option<i32>,
}

/// A title's files in a Native library as they are on disk now, each with the name the naming
/// convention gives it and why it cannot be renamed or deleted. Reading it changes nothing.
#[utoipa::path(get, path = "/api/v1/acquire/libraries/{library}/files", tag = "acquire",
    params(("library" = String, Path, description = "The Native library's id"), FilesQuery),
    responses((status = 200, body = LibraryFiles), (status = 400, body = ProblemDoc),
        (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc),
        (status = 404, description = "No such library, or a title the catalog does not hold", body = ProblemDoc)))]
pub(super) async fn read(
    State(s): State<AppState>,
    ApiPath(id): ApiPath<String>,
    ApiQuery(q): ApiQuery<FilesQuery>,
) -> AppResult<impl IntoResponse> {
    let deps = crate::api::imports::deps(&s)?;
    let mut given = Given::default();
    match (&q.file, &q.edition, q.first_episode, q.last_episode) {
        (Some(file), Some(edition), None, None) => given.edition(&deps, q.kind, file, edition)?,
        (Some(file), None, Some(first), Some(last)) => {
            given.holds(q.kind, file, EpisodeSpan { first, last })?;
        }
        (None, None, None, None) => {}
        _ => {
            return Err(AppError::bad_request(
                "Name a file and its edition, or its first and last episode.",
            ));
        }
    }
    let files = changes::read(&deps, &id, q.kind, q.tmdb, q.season, &given).await?;
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(files)))
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct FileChangesQueued {
    /// How many sets of files went to the placement worker: each moves together or not at all.
    /// None when only the edition kept of a file changed.
    queued: usize,
}

/// Rename or delete the reviewed files, or move the title's folder. Each file is read again first:
/// one that is not as reviewed stops all of them. A renamed file keeps its folder. A deleted one
/// goes to the library's recovery folder for the days the library keeps replaced files, and can be
/// restored until then. Subtitles and other files that carry a video's name go with it. A move
/// takes the whole folder to another folder of the library.
#[utoipa::path(post, path = "/api/v1/acquire/libraries/{library}/files/changes", tag = "acquire",
    params(("library" = String, Path, description = "The Native library's id")),
    request_body = FileChangeAsk,
    responses((status = 202, description = "On its way to the placement worker", body = FileChangesQueued),
        (status = 400, body = ProblemDoc), (status = 401, body = ProblemDoc),
        (status = 403, body = ProblemDoc),
        (status = 404, description = "No such library, or a title the catalog does not hold", body = ProblemDoc)))]
pub(super) async fn change(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
    ApiJson(body): ApiJson<FileChangeAsk>,
) -> AppResult<Response> {
    let deps = crate::api::imports::deps(&s)?;
    let queued = changes::ask(&deps, &id, body, &caller.actor()).await?.len();
    Ok((StatusCode::ACCEPTED, Json(FileChangesQueued { queued })).into_response())
}

#[derive(Deserialize, IntoParams)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub(super) struct ChangesQuery {
    page: Option<u32>,
    /// One title's changes: both, or neither.
    kind: Option<TitleKind>,
    tmdb: Option<i64>,
    /// Only the deleted files that are still kept.
    kept: Option<bool>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct FileChanges {
    library: String,
    page: u32,
    more: bool,
    rows: Vec<FileChangeRow>,
}

/// One set of files renamed or deleted together, or a folder moved, and what became of it.
#[derive(Serialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
struct FileChangeRow {
    id: String,
    /// `rename`, `delete` or `move`.
    action: String,
    kind: String,
    tmdb: i64,
    title: String,
    #[sqlx(json)]
    files: Vec<ChangedFile>,
    bytes: i64,
    asked_at: DateTime<Utc>,
    done_at: Option<DateTime<Utc>>,
    /// `waiting`; `failed`: no file was moved; `done`: it can be taken back; `restoring`;
    /// `restored`; `lost`: the kept files are gone or changed and cannot be restored; `removed`:
    /// the deleted files were removed.
    state: String,
    /// When the deleted files are removed. None: never, or there is nothing to remove.
    goes_at: Option<DateTime<Utc>>,
    undone_at: Option<DateTime<Utc>>,
    removed_at: Option<DateTime<Utc>>,
    /// When the kept files were last read and found as they were, or not (`lost`).
    checked_at: Option<DateTime<Utc>>,
    /// The library stopped looking for what was deleted.
    stopped: bool,
    /// Why it was not done, not taken back, or not removed.
    problem: Option<String>,
}

/// The files renamed and deleted in a library and the folders moved, the newest first.
#[utoipa::path(get, path = "/api/v1/acquire/libraries/{library}/files/changes", tag = "acquire",
    params(("library" = String, Path, description = "The Native library's id"), ChangesQuery),
    responses((status = 200, body = FileChanges), (status = 400, body = ProblemDoc),
        (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc)))]
pub(super) async fn list(
    State(s): State<AppState>,
    ApiPath(id): ApiPath<String>,
    ApiQuery(q): ApiQuery<ChangesQuery>,
) -> AppResult<impl IntoResponse> {
    let page = q.page.unwrap_or(1);
    if page == 0 || q.kind.is_some() != q.tmdb.is_some() {
        return Err(AppError::bad_request(
            "Choose a page, and a title by its kind and TMDB ID.",
        ));
    }
    let mut rows: Vec<FileChangeRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT c.id,c.action,c.kind,c.tmdb_id AS tmdb,c.title,c.files,c.bytes,c.asked_at,c.done_at,
            CASE WHEN c.purged_at IS NOT NULL THEN 'removed'
                 WHEN c.undone_at IS NOT NULL THEN 'restored'
                 WHEN u.state NOT IN ('failed','cancelled') THEN 'restoring'
                 WHEN c.lost IS NOT NULL THEN 'lost'
                 WHEN c.done_at IS NOT NULL THEN 'done'
                 WHEN a.state IN ('failed','cancelled') THEN 'failed'
                 ELSE 'waiting' END AS state,
            CASE WHEN c.action='delete' AND c.done_at IS NOT NULL AND c.undone_at IS NULL
                  AND c.purged_at IS NULL AND c.kept_why IS NULL AND s.keep_days IS NOT NULL
                 THEN {GOES_AT} END AS goes_at,
            c.undone_at,c.purged_at AS removed_at,
            CASE WHEN c.purged_at IS NULL AND c.undone_at IS NULL THEN c.checked_at END AS checked_at,
           jsonb_array_length(c.stopped)>0 AS stopped,
            CASE WHEN a.state IN ('failed','cancelled') THEN coalesce(a.error,'Not done')
                 WHEN u.state IN ('failed','cancelled') THEN coalesce(u.error,'Not restored')
                 WHEN c.purged_at IS NULL AND c.undone_at IS NULL
                 THEN coalesce(c.lost,c.kept_why) END AS problem
         FROM native_file_changes c JOIN acts a ON a.id=c.act_id
         LEFT JOIN acts u ON u.id=c.undo_act_id
         LEFT JOIN native_search_schedules s ON s.library_id=c.library_id
         WHERE c.library_id=$1 AND c.action<>'follow' AND ($2::text IS NULL OR (c.kind=$2 AND c.tmdb_id=$3))
           AND (NOT $4 OR (c.action='delete' AND c.done_at IS NOT NULL AND c.undone_at IS NULL
                AND c.purged_at IS NULL))
         ORDER BY c.asked_at DESC,c.act_id DESC LIMIT $5 OFFSET $6"
    )))
    .bind(&id)
    .bind(q.kind.map(TitleKind::as_str))
    .bind(q.tmdb)
    .bind(q.kept.unwrap_or(false))
    .bind(PAGE + 1)
    .bind((i64::from(page) - 1) * PAGE)
    .fetch_all(&s.pool)
    .await?;
    let more = rows.len() > PAGE as usize;
    rows.truncate(PAGE as usize);
    for row in &mut rows {
        row.title = backlog::label(std::mem::take(&mut row.title));
        row.problem = row.problem.take().map(backlog::label);
        // A move names two folders of the library, which the owner chose. No other name is a path.
        if row.action == "move" {
            continue;
        }
        for file in &mut row.files {
            file.name = backlog::label(std::mem::take(&mut file.name));
            file.to = file.to.take().map(backlog::label);
            for name in &mut file.companions {
                *name = backlog::label(std::mem::take(name));
            }
        }
    }
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(FileChanges {
            library: id,
            page,
            more,
            rows,
        }),
    ))
}

/// Take a rename, a deletion or a move back: the files return to their names and their folder, and
/// what the library stopped looking for is looked for again. The placement worker checks every file
/// first and moves all of them or none. Asked again while it is on its way, it changes nothing.
#[utoipa::path(post, path = "/api/v1/acquire/file-changes/{id}/undo", tag = "acquire",
    params(("id" = String, Path, description = "The change's id")),
    responses((status = 202, description = "On its way to the placement worker"),
        (status = 400, body = ProblemDoc), (status = 401, body = ProblemDoc),
        (status = 403, body = ProblemDoc),
        (status = 404, description = "No such change", body = ProblemDoc)))]
pub(super) async fn undo(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
) -> AppResult<StatusCode> {
    let deps = crate::api::imports::deps(&s)?;
    changes::restore(&deps, &id, &caller.actor()).await?;
    Ok(StatusCode::ACCEPTED)
}

/// Remove a subtitle Singularr wrote beside a video. The placement worker removes the file only
/// while it is as Singularr wrote it. Asked again, it changes nothing.
#[utoipa::path(post, path = "/api/v1/acquire/subtitles/{id}/remove", tag = "acquire",
    params(("id" = String, Path, description = "The subtitle's id")),
    responses((status = 202, description = "On its way to the placement worker"),
        (status = 400, description = "Singularr has no such file in the library", body = ProblemDoc),
        (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc),
        (status = 404, description = "No such subtitle", body = ProblemDoc)))]
pub(super) async fn remove_subtitle(
    State(s): State<AppState>,
    ApiPath(id): ApiPath<i64>,
) -> AppResult<StatusCode> {
    let deps = crate::api::imports::deps(&s)?;
    subtitles::remove(&deps, id).await?;
    Ok(StatusCode::ACCEPTED)
}
