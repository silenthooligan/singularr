//! The `/api/v1/processing/protections` routes: Protected from processing, Singularr's own mark
//! on a title that keeps every processing trigger from it, a person's Process included
//! (`crate::processing::protections`).
//!
//! - `GET /processing/protections` lists the titles protected now, the newest first.
//! - `PUT /processing/protections/{title}` protects a title (`movie-603`, `show-1396`), with an
//!   optional reason of at most 200 characters, kept as data.
//! - `DELETE /processing/protections/{title}` clears it. The row stays, cleared, so a manager tag
//!   read later never protects the title again.
//!
//! Reading needs `read`. Setting and clearing are the owner's, or a key's whose `processing` grant
//! covers Singularr's `protections`.

use super::routes::{ApiJson, ApiPath};
use super::state::AppState;
use crate::core::auth::Caller;
use crate::core::error::{AppError, AppResult};
use crate::core::model::{Area, Need};
use crate::core::schema::ProblemDoc;
use crate::processing::protections::{self, Protection};
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Extension, Json, Router};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::{OpenApi, ToSchema};

/// The grant's change that sets and clears protections.
pub const CHANGE: &str = "protections";

/// A title protected from processing.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct ProtectionView {
    /// The title's id: `movie-603`, `show-1396`.
    pub title: String,
    /// Who set it: a person, a key, or `tag:<tag>` for a manager tag read once.
    pub by: String,
    pub at: DateTime<Utc>,
    /// Why, in the words of who set it.
    pub reason: Option<String>,
}

impl ProtectionView {
    fn of(p: &Protection) -> ProtectionView {
        ProtectionView {
            title: format!("{}-{}", p.kind, p.tmdb_id),
            by: singularr_platform::auth::response_actor(&p.set_by).to_string(),
            at: p.set_at,
            reason: p.reason.clone(),
        }
    }
}

/// `GET /api/v1/processing/protections`.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct ProtectionList {
    pub protections: Vec<ProtectionView>,
}

/// `PUT /api/v1/processing/protections/{title}`.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ProtectRequest {
    /// Why, at most 200 characters on one line. Kept as data: nothing runs it.
    pub reason: Option<String>,
}

/// A title id of the catalog, as its kind and TMDB id.
async fn title_of(state: &AppState, id: &str) -> AppResult<(String, i64)> {
    let id = id.trim();
    let named = id.split_once('-').and_then(|(kind, tmdb)| {
        let tmdb = tmdb.parse::<i64>().ok().filter(|n| *n > 0)?;
        matches!(kind, "movie" | "show").then(|| (kind.to_string(), tmdb))
    });
    let Some((kind, tmdb)) = named else {
        return Err(AppError::bad_request(format!(
            "`title` is a title id such as movie-603 or show-1396, not `{id}`."
        )));
    };
    let known = crate::catalog::store::title_links(&state.pool, &[tmdb], &[])
        .await?
        .into_iter()
        .any(|l| l.kind == kind && l.tmdb_id == Some(tmdb));
    if !known {
        return Err(AppError::not_found(format!(
            "There is no title `{id}` in the library."
        )));
    }
    Ok((kind, tmdb))
}

/// The titles protected from processing now, the newest first.
#[utoipa::path(get, path = "/api/v1/processing/protections", tag = "processing",
    responses((status = 200, body = ProtectionList), (status = 401, body = ProblemDoc)))]
async fn protections_list(State(state): State<AppState>) -> AppResult<Json<ProtectionList>> {
    let held = protections::holding(&state.pool).await?;
    Ok(Json(ProtectionList {
        protections: held.iter().map(ProtectionView::of).collect(),
    }))
}

/// Protect a title from processing: no trigger starts a run of it, a person's Process included.
/// Protecting it again sets who, when and why anew.
#[utoipa::path(put, path = "/api/v1/processing/protections/{title}", tag = "processing",
    request_body = ProtectRequest,
    params(("title" = String, Path, description = "The title's id: movie-603, show-1396")),
    responses((status = 200, body = ProtectionView), (status = 400, body = ProblemDoc),
        (status = 403, description = "A key whose `processing` grant leaves `singularr: protections` out", body = ProblemDoc),
        (status = 404, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn protections_set(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(title): ApiPath<String>,
    ApiJson(body): ApiJson<ProtectRequest>,
) -> AppResult<Json<ProtectionView>> {
    caller.may(Need::change(Area::Processing, CHANGE))?;
    let reason = protections::reason(body.reason.as_deref()).map_err(AppError::bad_request)?;
    let (kind, tmdb) = title_of(&state, &title).await?;
    let set = protections::set(
        &state.pool,
        &state.journal,
        &kind,
        tmdb,
        reason.as_deref(),
        &caller.actor(),
    )
    .await?;
    Ok(Json(ProtectionView::of(&set)))
}

/// Clear a title's protection: its runs can start again. Its row stays, cleared, so a manager tag
/// read later does not protect it again.
#[utoipa::path(delete, path = "/api/v1/processing/protections/{title}", tag = "processing",
    params(("title" = String, Path, description = "The title's id: movie-603, show-1396")),
    responses((status = 204, description = "Cleared"), (status = 400, body = ProblemDoc),
        (status = 403, description = "A key whose `processing` grant leaves `singularr: protections` out", body = ProblemDoc),
        (status = 404, description = "No such title, or it is not protected", body = ProblemDoc),
        (status = 401, body = ProblemDoc)))]
async fn protections_clear(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(title): ApiPath<String>,
) -> AppResult<StatusCode> {
    caller.may(Need::change(Area::Processing, CHANGE))?;
    let (kind, tmdb) = title_of(&state, &title).await?;
    let unread = protections::unread(&state.pool, &state.engines).await?;
    if protections::clear(
        &state.pool,
        &state.journal,
        &kind,
        tmdb,
        &unread,
        &caller.actor(),
    )
    .await?
    {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(AppError::not_found(format!(
            "`{}` is not protected from processing.",
            title.trim()
        )))
    }
}

/// The protections routes, relative to `/api/v1`.
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/processing/protections", get(protections_list))
        .route(
            "/processing/protections/{title}",
            axum::routing::put(protections_set).delete(protections_clear),
        )
}

#[derive(OpenApi)]
#[openapi(paths(protections_list, protections_set, protections_clear))]
struct ProtectionsDoc;

/// The protections routes' part of the OpenAPI document.
pub fn openapi() -> utoipa::openapi::OpenApi {
    ProtectionsDoc::openapi()
}
