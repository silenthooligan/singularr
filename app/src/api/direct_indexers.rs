use super::{
    config::conflict_of,
    routes::{ApiJson, ApiPath, ApiQuery},
    state::AppState,
};
use crate::{
    core::{
        error::{AppError, AppResult},
        schema::ProblemDoc,
    },
    engines::feeds::{self, DirectIndexer, DirectIndexerWrite},
};
use axum::{
    Json,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use singularr_sdk::indexers::IndexerInventory;
use utoipa::IntoParams;

#[utoipa::path(get,path="/api/v1/indexers",tag="settings",responses((status=200,body=[DirectIndexer])))]
pub(super) async fn list(State(s): State<AppState>) -> AppResult<Json<Vec<DirectIndexer>>> {
    Ok(Json(
        feeds::list(&s.pool)
            .await?
            .iter()
            .map(|r| r.view())
            .collect(),
    ))
}
fn saved(view: Option<DirectIndexer>, code: StatusCode) -> Response {
    match view {
        Some(v) => (code, Json(v)).into_response(),
        None => conflict_of(
            "Indexer changed",
            "Reload the indexers. This revision changed or another indexer already uses this endpoint.",
        ),
    }
}
#[utoipa::path(post,path="/api/v1/indexers",tag="settings",request_body=DirectIndexerWrite,responses((status=201,body=DirectIndexer),(status=400,body=ProblemDoc),(status=409,body=ProblemDoc)))]
pub(super) async fn create(
    State(s): State<AppState>,
    ApiJson(input): ApiJson<DirectIndexerWrite>,
) -> AppResult<Response> {
    Ok(saved(
        feeds::save(&s.pool, &s.config, None, input).await?,
        StatusCode::CREATED,
    ))
}
#[utoipa::path(put,path="/api/v1/indexers/{id}",tag="settings",params(("id"=String,Path)),request_body=DirectIndexerWrite,responses((status=200,body=DirectIndexer),(status=404,body=ProblemDoc),(status=409,body=ProblemDoc)))]
pub(super) async fn update(
    State(s): State<AppState>,
    ApiPath(id): ApiPath<String>,
    ApiJson(input): ApiJson<DirectIndexerWrite>,
) -> AppResult<Response> {
    Ok(saved(
        feeds::save(&s.pool, &s.config, Some(&id), input).await?,
        StatusCode::OK,
    ))
}
#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in=Query)]
pub(super) struct Revision {
    revision: i64,
}
#[utoipa::path(delete,path="/api/v1/indexers/{id}",tag="settings",params(("id"=String,Path),Revision),responses((status=204),(status=409,body=ProblemDoc)))]
pub(super) async fn remove(
    State(s): State<AppState>,
    ApiPath(id): ApiPath<String>,
    ApiQuery(q): ApiQuery<Revision>,
) -> AppResult<Response> {
    Ok(if feeds::remove(&s.pool, &id, q.revision).await? {
        StatusCode::NO_CONTENT.into_response()
    } else {
        conflict_of(
            "Indexer changed",
            "Reload the current list before removing an indexer.",
        )
    })
}
#[utoipa::path(get,path="/api/v1/indexers/{id}/capabilities",tag="settings",params(("id"=String,Path)),responses((status=200,body=IndexerInventory),(status=502,body=ProblemDoc)))]
pub(super) async fn test(
    State(s): State<AppState>,
    ApiPath(id): ApiPath<String>,
) -> AppResult<Json<IndexerInventory>> {
    let r = feeds::one(&s.pool, &id).await?;
    // An explicit connection test always makes a fresh capabilities request.
    let source = feeds::Sources::default().get(&s.config, &r)?;
    source.inventory().await.map(Json).map_err(|e|AppError::Upstream(match e{
        singularr_sdk::kinds::EngineError::Login{..}=>"The indexer refused its API key.",
        singularr_sdk::kinds::EngineError::RateLimited{..}=>"The indexer is rate limited. Try again later.",
        _=>"The endpoint did not return readable indexer capabilities. Check its address and protocol.",
    }.into()))
}
