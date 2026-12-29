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
    engines::feeds::{self, DirectIndexer, DirectIndexerWrite, ManagedChoice, ManagedCollection},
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
    inventory(&s, &r).await
}
#[utoipa::path(post,path="/api/v1/indexers/{id}/test",tag="settings",params(("id"=String,Path)),request_body=DirectIndexerWrite,responses((status=200,body=IndexerInventory),(status=400,body=ProblemDoc),(status=409,body=ProblemDoc),(status=502,body=ProblemDoc)))]
pub(super) async fn test_edit(
    State(s): State<AppState>,
    ApiPath(id): ApiPath<String>,
    ApiJson(body): ApiJson<DirectIndexerWrite>,
) -> AppResult<Response> {
    let Some(proposed) = feeds::preview(&s.pool, &s.config, &id, body).await? else {
        return Ok(conflict_of(
            "Indexer changed",
            "Reopen the indexer before testing.",
        ));
    };
    Ok(inventory(&s, &proposed).await?.into_response())
}
async fn inventory(s: &AppState, r: &feeds::Saved) -> AppResult<Json<IndexerInventory>> {
    // An explicit connection test always makes a fresh capabilities request.
    let source = feeds::Sources::probe(&s.pool, &s.config, r)?;
    source.inventory().await.map(Json).map_err(|e|AppError::Upstream(match e{
        singularr_sdk::kinds::EngineError::Login{..}=>"The indexer refused its API key.",
        singularr_sdk::kinds::EngineError::Outbound(singularr_sdk::error::OutboundError::Status{status:429,..})=>"The indexer allowance is exhausted or cooling down. Review Collection and limits.",
        singularr_sdk::kinds::EngineError::RateLimited{..}=>"The indexer is rate limited. Try again later.",
        _=>"The endpoint did not return readable indexer capabilities. Check its address and protocol.",
    }.into()))
}

/// A connected indexer manager by its integration id, with its indexers as it lists them now.
async fn manager(s: &AppState, id: &str) -> AppResult<IndexerInventory> {
    let source = s.engines.indexers.iter().find(|m| m.id() == id);
    source
        .ok_or_else(|| AppError::not_found("There is no indexer manager with this ID."))?
        .inventory()
        .await
        .map_err(|_| AppError::Upstream("The indexer manager did not list its indexers.".into()))
}

/// The indexers of a manager whose newest releases are collected. Asks nothing of the manager.
#[utoipa::path(get,path="/api/v1/integrations/{id}/collection",tag="settings",params(("id"=String,Path)),responses((status=200,body=ManagedCollection),(status=404,body=ProblemDoc)))]
pub(super) async fn integration_collection(
    State(s): State<AppState>,
    ApiPath(id): ApiPath<String>,
) -> AppResult<Json<ManagedCollection>> {
    if !s.engines.indexers.iter().any(|m| m.id() == id) {
        return Err(AppError::not_found(
            "There is no indexer manager with this ID.",
        ));
    }
    Ok(Json(feeds::managed(&s.pool, &id).await?))
}

/// Choose the indexers of a manager whose newest releases are collected.
#[utoipa::path(put,path="/api/v1/integrations/{id}/collection",tag="settings",params(("id"=String,Path)),request_body=ManagedChoice,responses((status=200,body=ManagedCollection),(status=400,body=ProblemDoc),(status=404,body=ProblemDoc),(status=409,body=ProblemDoc),(status=502,body=ProblemDoc)))]
pub(super) async fn choose_integration_collection(
    State(s): State<AppState>,
    ApiPath(id): ApiPath<String>,
    ApiJson(choice): ApiJson<ManagedChoice>,
) -> AppResult<Response> {
    let listed = manager(&s, &id).await?;
    if !feeds::collect_through(&s.pool, &id, &listed, &choice).await? {
        return Ok(conflict_of(
            "Collection changed",
            "Another change was saved first. Read the list again.",
        ));
    }
    Ok(Json(feeds::managed(&s.pool, &id).await?).into_response())
}

#[utoipa::path(get,path="/api/v1/release-inbox/sources",tag="settings",responses((status=200,description="Collection health and locally counted allowances")))]
pub(super) async fn collectors(
    State(s): State<AppState>,
) -> AppResult<Json<Vec<serde_json::Value>>> {
    Ok(Json(crate::acquire::inbox::status(&s.pool).await?))
}
#[utoipa::path(put,path="/api/v1/release-inbox/sources/{id}",tag="settings",params(("id"=String,Path)),request_body=crate::acquire::inbox::CollectorSettings,responses((status=204),(status=409,body=ProblemDoc)))]
pub(super) async fn configure_collector(
    State(s): State<AppState>,
    ApiPath(id): ApiPath<String>,
    ApiJson(body): ApiJson<crate::acquire::inbox::CollectorSettings>,
) -> AppResult<Response> {
    if body.mode != "off" {
        let row = feeds::one(&s.pool, &id).await?.view();
        let capability =
            crate::engines::provider_accounts::supported_collection(&row.endpoint, &body.mode)
                .await?;
        if (body.mode == "announce" && capability != Some(true)) || capability == Some(false) {
            return Err(AppError::bad_request(
                "This provider does not support that collection method.",
            ));
        }
    }
    Ok(
        if crate::acquire::inbox::configure(&s.pool, &id, body).await? {
            StatusCode::NO_CONTENT.into_response()
        } else {
            conflict_of(
                "Collection settings changed",
                "Reopen the collector settings before saving.",
            )
        },
    )
}
#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in=Query)]
pub(super) struct Cursor {
    pub after: Option<i64>,
}
#[utoipa::path(get,path="/api/v1/release-inbox/changes",tag="acquire",params(Cursor),responses((status=200,description="Replay committed observations after a cursor")))]
pub(super) async fn changes(
    State(s): State<AppState>,
    ApiQuery(q): ApiQuery<Cursor>,
) -> AppResult<Json<serde_json::Value>> {
    Ok(Json(
        crate::acquire::inbox::changes(&s.pool, q.after.unwrap_or(0)).await?,
    ))
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in=Query)]
pub(super) struct Browse {
    pub q: Option<String>,
}
#[utoipa::path(get,path="/api/v1/release-inbox",tag="acquire",params(Browse),responses((status=200,description="Browse collected release evidence without contacting providers")))]
pub(super) async fn browse(
    State(s): State<AppState>,
    ApiQuery(q): ApiQuery<Browse>,
) -> AppResult<Json<serde_json::Value>> {
    Ok(Json(
        s.search
            .browse_releases(q.q.as_deref().unwrap_or("").trim())
            .await?,
    ))
}
