//! The `/api/v1/imports` routes: each Native import with its files, what it waits for and what
//! the owner can do with it. Retry, Cancel import and Use current settings are Singularr's own
//! changes (`acquire`, narrowed to `imports`), taken from the owner's workspace alone when a
//! browser sends them; a Retry that can lead to a placement needs `placement: place` too. None
//! of them writes a file or asks a service anything. The separate owner-only upgrade route
//! previews or queues one verified replacement with a recovery copy.

mod delivery;
use super::routes::{ApiJson, ApiPath, ApiQuery};
use super::state::AppState;
use crate::core::auth::Caller;
use crate::core::error::{AppError, AppResult};
use crate::core::model::{Area, Need, Page, Paging};
use crate::core::schema::ProblemDoc;
use crate::engines::access::{PLACE, PLACEMENT};
use crate::import::folder::{self, FolderAsk, FolderLook, FolderMethods};
use crate::import::manual::{ImportAsk, MatchAsk, MatchChoices, MatchReview};
use crate::import::model::{ImportQuery, ImportView};
use crate::import::upgrade::{UpgradeAsk, UpgradeReview};
use crate::import::{self, Asked, store};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use delivery::{Delivery, Step, deliveries};
use utoipa::OpenApi;

/// The Native imports, newest first: each with its files, its library and what it waits for.
#[utoipa::path(get, path = "/api/v1/imports", tag = "acquire", params(ImportQuery),
    responses((status = 200, body = Page<ImportView>), (status = 401, body = ProblemDoc)))]
async fn imports_list(
    State(state): State<AppState>,
    ApiQuery(q): ApiQuery<ImportQuery>,
) -> AppResult<Json<Page<ImportView>>> {
    let paging = Paging::new(q.page, q.per_page);
    let (rows, total) = store::list(&state.pool, &q, paging).await?;
    let items = import::views(&state.pool, &rows).await?;
    Ok(Json(Page::new(items, paging, total)))
}

async fn one(state: &AppState, id: i64) -> AppResult<ImportView> {
    let row = store::one(&state.pool, id)
        .await?
        .ok_or_else(|| AppError::not_found(format!("There is no import {id}.")))?;
    import::views(&state.pool, std::slice::from_ref(&row))
        .await?
        .pop()
        .ok_or_else(|| AppError::not_found(format!("There is no import {id}.")))
}

/// One Native import with its files: the match, the decision and the target name of each.
#[utoipa::path(get, path = "/api/v1/imports/{id}", tag = "acquire",
    params(("id" = i64, Path, description = "The import's id")),
    responses((status = 200, body = ImportView), (status = 404, body = ProblemDoc),
        (status = 401, body = ProblemDoc)))]
async fn import_get(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<i64>,
) -> AppResult<Json<ImportView>> {
    let mut view = one(&state, id).await?;
    if caller.owner_only("Native file recovery").is_ok()
        && view
            .files
            .iter()
            .any(|f| f.mode.as_deref() == Some("Replace"))
    {
        for file in store::files(&state.pool, id).await? {
            if let Some(item) = view.files.iter_mut().find(|i| i.ordinal == file.ordinal) {
                item.recovery(&file);
            }
        }
    }
    Ok(Json(view))
}

/// The answer to an owner's change: the import as it stands, or why it cannot be done.
async fn answered(state: &AppState, asked: Asked, id: i64) -> AppResult<Response> {
    match asked {
        Asked::Done(_) => Ok(Json(one(state, id).await?).into_response()),
        Asked::Missing => Err(AppError::not_found(format!("There is no import {id}."))),
        Asked::Refused(why) => {
            Ok(
                crate::core::http::Problem::new(StatusCode::CONFLICT, "singularr.conflict", why)
                    .into_response(),
            )
        }
        Asked::Forbidden(why) => Err(AppError::Forbidden(why.to_string())),
    }
}

#[derive(serde::Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct ImportGuard {
    /// If supplied, refuse a change to a newer revision.
    revision: Option<i64>,
}

/// Retry: an import that closed refused, failed, not needed or canceled, or that needs a match,
/// is examined again from the start; any other open one is looked at now. A file placed before
/// stays as it is. A canceled import is opened again by the owner alone, and a Retry asked again
/// within moments is refused. A Retry that can lead to a placement (of any import but a placed
/// one) needs the `acquire` grant to cover `placement: place` too. Nothing is written outside
/// the database.
#[utoipa::path(post, path = "/api/v1/imports/{id}/retry", tag = "acquire",
    params(ImportGuard, ("id" = i64, Path, description = "The import's id")),
    responses((status = 200, body = ImportView), (status = 404, body = ProblemDoc),
        (status = 409, description = "The import is imported, or a Retry was asked moments ago", body = ProblemDoc),
        (status = 403, description = "A key's Retry of a canceled import, a key's Retry that can lead to a placement without `placement: place`, or a change from another site", body = ProblemDoc),
        (status = 401, body = ProblemDoc)))]
async fn import_retry(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<i64>,
    ApiQuery(guard): ApiQuery<ImportGuard>,
) -> AppResult<Response> {
    // Reopening a canceled import is the owner's alone: the import says whether it is one.
    let owner = caller.owner_only("Reopening a canceled import").is_ok();
    // A Retry can lead to a placement: the import says whether it can.
    let places = caller.allows(Need::act(Area::Acquire, PLACEMENT, PLACE));
    let asked = import::retry(
        &state.pool,
        &state.journal,
        id,
        &caller.actor(),
        import::RetryAccess {
            owner,
            places,
            revision: guard.revision,
            policy: &state.policy,
        },
    )
    .await?;
    answered(&state, asked, id).await
}

/// Cancel import: an open import closes canceled before any placement is asked. One placing or
/// placed goes on.
#[utoipa::path(post, path = "/api/v1/imports/{id}/cancel", tag = "acquire",
    params(ImportGuard, ("id" = i64, Path, description = "The import's id")),
    responses((status = 200, body = ImportView), (status = 404, body = ProblemDoc),
        (status = 409, description = "The import is closed, placing or placed", body = ProblemDoc),
        (status = 403, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn import_cancel(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<i64>,
    ApiQuery(guard): ApiQuery<ImportGuard>,
) -> AppResult<Response> {
    let asked = import::cancel(
        &state.pool,
        &state.journal,
        id,
        &caller.actor(),
        guard.revision,
    )
    .await?;
    answered(&state, asked, id).await
}

/// Use current settings: an open import goes by its library's revision now, and its files are
/// decided again under it. At `decided` or `named` it can lead to a placement: it needs the
/// `acquire` grant to cover `placement: place` too.
#[utoipa::path(post, path = "/api/v1/imports/{id}/use-current", tag = "acquire",
    params(("id" = i64, Path, description = "The import's id")),
    responses((status = 200, body = ImportView), (status = 404, body = ProblemDoc),
        (status = 409, description = "The import is closed, placing or placed, or its library is archived, not Native or unchanged", body = ProblemDoc),
        (status = 403, description = "A key's Use current settings at `decided` or `named` without `placement: place`, or a change from another site", body = ProblemDoc),
        (status = 401, body = ProblemDoc)))]
async fn import_use_current(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<i64>,
) -> AppResult<Response> {
    // Deciding and naming again can lead to a placement: the import says whether it can.
    let places = caller.allows(Need::act(Area::Acquire, PLACEMENT, PLACE));
    let asked = import::use_current(
        &state.policy,
        &state.pool,
        &state.journal,
        id,
        &caller.actor(),
        places,
    )
    .await?;
    answered(&state, asked, id).await
}

/// Scan again: a scan of the folder of each file still placed, sent to the library's media server
/// by the outbox, and the read-back begun again from it. Offered while the import waits for the
/// server; it needs write access to the server (`scan`), and a key's `acquire` grant narrowed to
/// its `scan`.
#[utoipa::path(post, path = "/api/v1/imports/{id}/scan", tag = "acquire",
    params(("id" = i64, Path, description = "The import's id")),
    responses((status = 200, body = ImportView), (status = 404, body = ProblemDoc),
        (status = 409, description = "The import does not wait for the media server, the server is read-only, or a scan of the folder is open", body = ProblemDoc),
        (status = 403, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn import_scan(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<i64>,
) -> AppResult<Response> {
    let engines = state.engines.clone();
    let asked = import::server::scan_again(
        &state.pool,
        &state.journal,
        &state.outbox(),
        id,
        &caller.actor(),
        |server| import::server::May {
            kind: engines.library_server(server).map(|s| s.kind()),
            allowed: engines.access.allows(server, crate::engines::plex::SCAN),
            granted: caller.allows(Need::act(Area::Acquire, server, crate::engines::plex::SCAN)),
        },
    )
    .await?;
    answered(&state, asked, id).await
}

/// Check again: the next pass reads the media server for the import at once. Offered while the
/// import waits for the server; nothing is sent to it but reads.
#[utoipa::path(post, path = "/api/v1/imports/{id}/check", tag = "acquire",
    params(("id" = i64, Path, description = "The import's id")),
    responses((status = 200, body = ImportView), (status = 404, body = ProblemDoc),
        (status = 409, description = "The import does not wait for the media server", body = ProblemDoc),
        (status = 403, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn import_check(
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
) -> AppResult<Response> {
    let asked = import::server::check_again(&state.pool, &state.journal, id).await?;
    answered(&state, asked, id).await
}

/// Review one held Native upgrade. Send its unchanged review back in confirm to
/// request placement. An ordinary Retry cannot authorize a replacement.
#[utoipa::path(post, path = "/api/v1/imports/{id}/upgrade", tag = "acquire",
    params(("id" = i64, Path, description = "The import's id")), request_body = UpgradeAsk,
    responses((status = 200, body = UpgradeReview), (status = 404, body = ProblemDoc),
        (status = 400, body = ProblemDoc), (status = 403, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn import_upgrade(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<i64>,
    ApiJson(ask): ApiJson<UpgradeAsk>,
) -> AppResult<Json<UpgradeReview>> {
    caller.owner_only("Native replacements")?;
    let deps = deps(&state)?;
    Ok(Json(
        import::upgrade::review(&deps, id, ask, &caller.actor()).await?,
    ))
}

/// Import a finished download no grab names: the library, the title and, for a show, the season.
/// The download is examined, then the import waits for the match of its files. Nothing is placed
/// before that match is confirmed.
#[utoipa::path(post, path = "/api/v1/imports", tag = "acquire", request_body = ImportAsk,
    responses((status = 201, body = ImportView),
        (status = 400, description = "The download is not finished, a manager's queue claims it, another import of it is open, its folder is not its own, or the library takes no import", body = ProblemDoc),
        (status = 404, body = ProblemDoc), (status = 403, body = ProblemDoc),
        (status = 401, body = ProblemDoc)))]
async fn import_start(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiJson(ask): ApiJson<ImportAsk>,
) -> AppResult<Response> {
    caller.owner_only("Importing by hand")?;
    let deps = deps(&state)?;
    let row = import::manual::start(&deps, ask, &caller.actor()).await?;
    Ok((StatusCode::CREATED, Json(one(&state, row.id).await?)).into_response())
}

#[derive(serde::Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct FolderQuery {
    /// The folder, by its full path. Omit it for the folders Singularr is given.
    path: Option<String>,
}

/// What a folder holds to import: its folders, and the videos in it and below it, grouped by the
/// title their names say.
#[utoipa::path(get, path = "/api/v1/imports/folder", tag = "acquire", params(FolderQuery),
    responses((status = 200, body = FolderLook),
        (status = 400, description = "Singularr is not given this folder, or it is a library's", body = ProblemDoc),
        (status = 404, body = ProblemDoc), (status = 403, body = ProblemDoc),
        (status = 401, body = ProblemDoc)))]
async fn import_folder(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiQuery(q): ApiQuery<FolderQuery>,
) -> AppResult<Json<FolderLook>> {
    caller.owner_only("Importing by hand")?;
    let deps = deps(&state)?;
    Ok(Json(
        folder::look(&deps, q.path.as_deref(), &caller.actor()).await?,
    ))
}

#[derive(serde::Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct MethodsQuery {
    /// A library, by its id.
    library: Option<String>,
    /// Or a folder for one, by its full path.
    folder: Option<String>,
}

/// Which ways to import are possible into a library's folder, from each folder Singularr is given:
/// a copy, a hard link, a symbolic link or a move, as the placement worker finds them.
#[utoipa::path(get, path = "/api/v1/imports/methods", tag = "acquire", params(MethodsQuery),
    responses((status = 200, body = Vec<FolderMethods>), (status = 403, body = ProblemDoc),
        (status = 400, body = ProblemDoc), (status = 404, body = ProblemDoc),
        (status = 401, body = ProblemDoc)))]
async fn import_methods(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiQuery(q): ApiQuery<MethodsQuery>,
) -> AppResult<Json<Vec<FolderMethods>>> {
    caller.owner_only("Importing by hand")?;
    let deps = deps(&state)?;
    let folders = match (q.library, q.folder) {
        (Some(id), None) => folder::of_library(&state.pool, &id).await?,
        (None, Some(folder)) => vec![folder],
        _ => return Err(AppError::bad_request("Name a library or a folder.")),
    };
    Ok(Json(
        folder::methods(&deps, &folders, &caller.actor()).await?,
    ))
}

/// Import videos of a folder, whether or not a download client brought them. With `byNames` each
/// file is imported as what its name says it is; else the import waits for the match of its files.
#[utoipa::path(post, path = "/api/v1/imports/folder", tag = "acquire", request_body = FolderAsk,
    responses((status = 201, body = ImportView),
        (status = 400, description = "Singularr is not given a file, it is no video, it is still downloaded, another import of it is open, or the library takes no import", body = ProblemDoc),
        (status = 404, body = ProblemDoc), (status = 403, body = ProblemDoc),
        (status = 401, body = ProblemDoc)))]
async fn import_folder_start(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiJson(ask): ApiJson<FolderAsk>,
) -> AppResult<Response> {
    caller.owner_only("Importing by hand")?;
    let deps = deps(&state)?;
    let row = folder::start(&deps, ask, &caller.actor()).await?;
    Ok((StatusCode::CREATED, Json(one(&state, row.id).await?)).into_response())
}

/// What the files of an import can be matched to: the season's episodes or the editions, and
/// each video with what its name says it is.
#[utoipa::path(get, path = "/api/v1/imports/{id}/match", tag = "acquire",
    params(("id" = i64, Path, description = "The import's id")),
    responses((status = 200, body = MatchChoices), (status = 404, body = ProblemDoc),
        (status = 400, body = ProblemDoc), (status = 403, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn import_match_choices(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<i64>,
) -> AppResult<Json<MatchChoices>> {
    caller.owner_only("Importing by hand")?;
    let deps = deps(&state)?;
    Ok(Json(
        import::manual::choices(&deps, id, &caller.actor()).await?,
    ))
}

/// Match the files of an import by hand. The first call previews each file's decision and its
/// new name. Send the unchanged preview back in confirm to import the files.
#[utoipa::path(post, path = "/api/v1/imports/{id}/match", tag = "acquire",
    params(("id" = i64, Path, description = "The import's id")), request_body = MatchAsk,
    responses((status = 200, body = MatchReview), (status = 404, body = ProblemDoc),
        (status = 400, description = "The match cannot be made, or the import, a file, the library or the policy changed since the preview", body = ProblemDoc),
        (status = 403, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn import_match(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<i64>,
    ApiJson(ask): ApiJson<MatchAsk>,
) -> AppResult<Json<MatchReview>> {
    caller.owner_only("Importing by hand")?;
    let deps = deps(&state)?;
    Ok(Json(
        import::manual::review(&deps, id, ask, &caller.actor()).await?,
    ))
}

/// The import with the settings as they are, for what the owner asks of a library's file.
pub(crate) fn deps(state: &AppState) -> AppResult<import::ImportDeps> {
    if !state.config.sync.enabled {
        return Err(AppError::bad_request(
            "Sync is off. The files stay as they are.",
        ));
    }
    let (editions, _) = crate::policy::load_editions(&state.config.editions_path)
        .map_err(|_| AppError::Internal("The edition list could not be read.".into()))?;
    Ok(import::ImportDeps::of(
        &state.config,
        state.pool.clone(),
        state.journal.clone(),
        state.policy.clone(),
        std::sync::Arc::new(editions.list),
        state.metadata.clone(),
    )
    .with_media(state.engines.clone()))
}

/// The import routes, relative to `/api/v1`.
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/activity/deliveries", get(deliveries))
        .route("/imports", get(imports_list).post(import_start))
        .route(
            "/imports/folder",
            get(import_folder).post(import_folder_start),
        )
        .route("/imports/methods", get(import_methods))
        .route("/imports/{id}", get(import_get))
        .route(
            "/imports/{id}/match",
            get(import_match_choices).post(import_match),
        )
        .route("/imports/{id}/upgrade", post(import_upgrade))
        .route("/imports/{id}/retry", post(import_retry))
        .route("/imports/{id}/cancel", post(import_cancel))
        .route("/imports/{id}/use-current", post(import_use_current))
        .route("/imports/{id}/scan", post(import_scan))
        .route("/imports/{id}/check", post(import_check))
}

#[derive(OpenApi)]
#[openapi(
    paths(
        delivery::deliveries,
        imports_list,
        import_start,
        import_folder,
        import_folder_start,
        import_methods,
        import_get,
        import_match_choices,
        import_match,
        import_upgrade,
        import_retry,
        import_cancel,
        import_use_current,
        import_scan,
        import_check
    ),
    components(schemas(
        UpgradeAsk,
        UpgradeReview,
        ImportAsk,
        FolderAsk,
        FolderLook,
        folder::FolderEntry,
        folder::FolderFile,
        folder::FolderGroup,
        FolderMethods,
        folder::Origin,
        MatchAsk,
        MatchChoices,
        MatchReview,
        crate::import::manual::MatchFile,
        crate::import::manual::MatchedFile,
        crate::import::manual::FileChoice,
        crate::import::manual::EpisodeChoice,
        crate::import::manual::EditionChoice,
        Delivery,
        Step,
        ImportView,
        crate::import::model::ImportFileView,
        crate::import::model::ImportReceipt,
        crate::import::model::ImportLibrary,
        crate::import::model::Decided,
        crate::import::model::Probed,
        crate::import::model::ScorePart,
        crate::import::model::ReasonWords,
        crate::import::model::Replaced
    ))
)]
struct ImportsDoc;

pub fn openapi() -> utoipa::openapi::OpenApi {
    ImportsDoc::openapi()
}
