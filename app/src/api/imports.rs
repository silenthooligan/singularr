//! The `/api/v1/imports` routes: each Native import with its files, what it waits for and what
//! the owner can do with it. Retry, Cancel import and Use current settings are Singularr's own
//! changes (`acquire`, narrowed to `imports`), taken from the owner's workspace alone when a
//! browser sends them; none of them writes a file or asks a service anything.

use super::portal_viewers::same_site_write;
use super::routes::{ApiPath, ApiQuery};
use super::state::AppState;
use crate::core::auth::Caller;
use crate::core::error::{AppError, AppResult};
use crate::core::model::{Page, Paging};
use crate::core::schema::ProblemDoc;
use crate::import::model::{ImportQuery, ImportView};
use crate::import::{self, Asked, store};
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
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
    ApiPath(id): ApiPath<i64>,
) -> AppResult<Json<ImportView>> {
    Ok(Json(one(&state, id).await?))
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

/// A change a browser sends from a page of another site is refused: the owner's session rides
/// along with any form. A request with no browser's marks (a key's) passes.
fn from_workspace(state: &AppState, headers: &HeaderMap) -> AppResult<()> {
    if same_site_write(headers, state.config.workspace.url.as_deref()) {
        Ok(())
    } else {
        Err(AppError::Forbidden(
            "Change imports from the owner workspace.".into(),
        ))
    }
}

/// Retry: an import that closed refused, failed, not needed or canceled, or that needs a match,
/// is examined again from the start; any other open one is looked at now. A canceled import is
/// opened again by the owner alone, and a Retry asked again within moments is refused. Nothing
/// is written outside the database.
#[utoipa::path(post, path = "/api/v1/imports/{id}/retry", tag = "acquire",
    params(("id" = i64, Path, description = "The import's id")),
    responses((status = 200, body = ImportView), (status = 404, body = ProblemDoc),
        (status = 409, description = "The import is imported, or a Retry was asked moments ago", body = ProblemDoc),
        (status = 403, description = "A key's Retry of a canceled import, or a change from another site", body = ProblemDoc),
        (status = 401, body = ProblemDoc)))]
async fn import_retry(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<i64>,
    headers: HeaderMap,
) -> AppResult<Response> {
    from_workspace(&state, &headers)?;
    // Reopening a canceled import is the owner's alone: the import says whether it is one.
    let owner = caller.owner_only("Reopening a canceled import").is_ok();
    let asked = import::retry(&state.pool, &state.journal, id, &caller.actor(), owner).await?;
    answered(&state, asked, id).await
}

/// Cancel import: an open import closes canceled. Nothing was placed.
#[utoipa::path(post, path = "/api/v1/imports/{id}/cancel", tag = "acquire",
    params(("id" = i64, Path, description = "The import's id")),
    responses((status = 200, body = ImportView), (status = 404, body = ProblemDoc),
        (status = 409, description = "The import is closed", body = ProblemDoc),
        (status = 403, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn import_cancel(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<i64>,
    headers: HeaderMap,
) -> AppResult<Response> {
    from_workspace(&state, &headers)?;
    let asked = import::cancel(&state.pool, &state.journal, id, &caller.actor()).await?;
    answered(&state, asked, id).await
}

/// Use current settings: an open import goes by its library's revision now, and its files are
/// decided again under it.
#[utoipa::path(post, path = "/api/v1/imports/{id}/use-current", tag = "acquire",
    params(("id" = i64, Path, description = "The import's id")),
    responses((status = 200, body = ImportView), (status = 404, body = ProblemDoc),
        (status = 409, description = "The import is closed, or its library is archived, not Native or unchanged", body = ProblemDoc),
        (status = 403, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn import_use_current(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<i64>,
    headers: HeaderMap,
) -> AppResult<Response> {
    from_workspace(&state, &headers)?;
    let asked = import::use_current(&state.pool, &state.journal, id, &caller.actor()).await?;
    answered(&state, asked, id).await
}

/// The import routes, relative to `/api/v1`.
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/imports", get(imports_list))
        .route("/imports/{id}", get(import_get))
        .route("/imports/{id}/retry", post(import_retry))
        .route("/imports/{id}/cancel", post(import_cancel))
        .route("/imports/{id}/use-current", post(import_use_current))
}

#[derive(OpenApi)]
#[openapi(
    paths(
        imports_list,
        import_get,
        import_retry,
        import_cancel,
        import_use_current
    ),
    components(schemas(
        ImportView,
        crate::import::model::ImportFileView,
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
