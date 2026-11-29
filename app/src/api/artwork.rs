//! Owner artwork uses a metadata image when present, then the observed Plex item.
use crate::api::routes::{ApiPath, ApiQuery};
use crate::api::server::ImageQuery;
use crate::api::state::AppState;
use crate::catalog::{model::TitleKind, store};
use crate::core::{
    error::{AppError, AppResult},
    schema::ProblemDoc,
};
use crate::metadata::store as metadata;
use axum::{
    extract::State,
    http::header,
    response::{IntoResponse, Response},
};
use sqlx::PgPool;
use std::collections::HashMap;

fn local_url(kind: TitleKind, tmdb: i64) -> String {
    format!("/api/v1/library/posters/{}/{tmdb}", kind.as_str())
}

/// Fill only missing artwork of titles the current inventory actually holds. One batched
/// metadata-cache read serves the whole page, without calling a remote metadata provider.
pub(super) async fn fill<'a>(
    pool: &PgPool,
    rows: impl Iterator<Item = (TitleKind, i64, &'a mut Option<String>)>,
) -> AppResult<()> {
    let pending: Vec<_> = rows
        .filter(|(_, id, poster)| *id > 0 && poster.as_deref().is_none_or(|p| p.trim().is_empty()))
        .collect();
    if pending.is_empty() {
        return Ok(());
    }
    let (kinds, ids): (Vec<_>, Vec<_>) = pending
        .iter()
        .map(|(kind, id, _)| (kind.as_str(), *id))
        .unzip();
    let cached: HashMap<_, _> = metadata::catalog_posters(pool, &kinds, &ids)
        .await?
        .into_iter()
        .filter_map(|(kind, id, path)| Some(((TitleKind::parse(&kind)?, id), path)))
        .collect();
    for (kind, id, poster) in pending {
        *poster = Some(
            cached
                .get(&(kind, id))
                .cloned()
                .unwrap_or_else(|| local_url(kind, id)),
        );
    }
    Ok(())
}

/// Artwork for a movie or show currently held by Native Plex. Only the configured
/// connector sees its server item identifier or credential. A missing holding is a 404.
#[utoipa::path(
    get, path = "/api/v1/library/posters/{kind}/{tmdb}", tag = "catalog",
    params(
        ("kind" = String, Path, description = "movie or show"),
        ("tmdb" = i64, Path, description = "TMDB title id"),
        ImageQuery
    ),
    responses(
        (status = 200, description = "Verified Plex poster", content(("image/jpeg"), ("image/png"), ("image/webp"))),
        (status = 400, body = ProblemDoc),
        (status = 401, body = ProblemDoc),
        (status = 403, body = ProblemDoc),
        (status = 404, body = ProblemDoc),
        (status = 502, body = ProblemDoc),
        (status = 503, description = "Plex credentials are changing")
    )
)]
pub(super) async fn poster(
    State(state): State<AppState>,
    ApiPath((kind, tmdb)): ApiPath<(TitleKind, i64)>,
    ApiQuery(image): ApiQuery<ImageQuery>,
) -> Result<Response, AppError> {
    if tmdb <= 0 {
        return Err(AppError::bad_request("TMDB id must be positive."));
    }
    let ids: Vec<_> = state
        .engines
        .media_servers
        .iter()
        .filter(|s| s.kind() == "plex")
        .map(|s| s.id().to_owned())
        .collect();
    let missing = || AppError::not_found("No poster is available for this title.");
    let candidates = store::native_poster_sources(&state.pool, kind, tmdb, &ids).await?;
    let mut failed = false;
    for source in candidates {
        let Some(server) = state.engines.media_server_of(&source.0) else {
            continue;
        };
        match server.poster(&source.1, image.size.unwrap_or(600)).await {
            Ok(Some(image)) => {
                // The listing or credential could have changed while Plex was responding.
                if !store::native_poster_sources(&state.pool, kind, tmdb, &ids)
                    .await?
                    .contains(&source)
                {
                    return Err(missing());
                }
                return Ok((
                    [
                        (header::CONTENT_TYPE, image.content_type.as_str()),
                        (header::CACHE_CONTROL, "private, no-store"),
                        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                        (header::CONTENT_SECURITY_POLICY, "default-src 'none'"),
                    ],
                    image.bytes,
                )
                    .into_response());
            }
            Ok(None) => {}
            Err(_) => failed = true,
        }
    }
    if failed {
        return Err(AppError::Upstream(
            "Plex could not supply a readable poster.".into(),
        ));
    }
    Err(missing())
}
