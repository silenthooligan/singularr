//! Owner operations on a single existing viewer episode request.
use super::{
    routes::{ApiJson, ApiPath},
    state::AppState,
};
use crate::{
    acquire::service::AcquireError,
    core::{auth::Caller, schema::ProblemDoc},
    requests::fulfillment::{
        DownloadChoice, EpisodeActions, EpisodeFulfillment, EpisodeState, Workflow,
    },
};
use axum::{
    Extension, Json, Router,
    extract::State,
    http::header,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;
use utoipa::{OpenApi, ToSchema};

fn workflow(state: &AppState) -> Workflow<'_> {
    Workflow {
        pool: &state.pool,
        journal: &state.journal,
        engines: &state.engines,
        sync: state.config.sync.enabled,
        rules: &state.requests.rules,
    }
}
fn reply(result: Result<EpisodeFulfillment, AcquireError>) -> Response {
    match result {
        Ok(view) => ([(header::CACHE_CONTROL, "no-store")], Json(view)).into_response(),
        Err(e) => super::acquire::refused(e),
    }
}

#[utoipa::path(get,path="/api/v1/requests/intents/{id}/episode",tag="requests",params(("id"=i64,Path)),responses(
    (status=200,body=EpisodeFulfillment),(status=401,body=ProblemDoc),(status=403,body=ProblemDoc),(status=404,body=ProblemDoc),(status=409,body=ProblemDoc)))]
async fn detail(State(state): State<AppState>, ApiPath(id): ApiPath<i64>) -> Response {
    reply(workflow(&state).detail(id).await)
}

#[utoipa::path(post,path="/api/v1/requests/intents/{id}/episode/approve",tag="requests",params(("id"=i64,Path)),responses(
    (status=200,body=EpisodeFulfillment),(status=401,body=ProblemDoc),(status=403,body=ProblemDoc),(status=404,body=ProblemDoc),(status=409,body=ProblemDoc)))]
async fn approve(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<i64>,
) -> Response {
    let w = workflow(&state);
    reply(
        async {
            w.approve(id, &caller).await?;
            w.detail(id).await
        }
        .await,
    )
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct EpisodeImport {
    download_id: String,
    selection: String,
}

#[utoipa::path(post,path="/api/v1/requests/intents/{id}/episode/import",tag="requests",params(("id"=i64,Path)),request_body=EpisodeImport,responses(
    (status=200,body=EpisodeFulfillment),(status=400,body=ProblemDoc),(status=401,body=ProblemDoc),(status=403,body=ProblemDoc),(status=404,body=ProblemDoc),(status=409,body=ProblemDoc),(status=502,body=ProblemDoc)))]
async fn import(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<i64>,
    ApiJson(input): ApiJson<EpisodeImport>,
) -> Response {
    let w = workflow(&state);
    reply(
        async {
            w.import(
                id,
                &input.download_id,
                &input.selection,
                &caller,
                &state.outbox(),
            )
            .await?;
            w.detail(id).await
        }
        .await,
    )
}

#[utoipa::path(post,path="/api/v1/requests/intents/{id}/episode/verify",tag="requests",params(("id"=i64,Path)),responses(
    (status=200,body=EpisodeFulfillment),(status=401,body=ProblemDoc),(status=403,body=ProblemDoc),(status=404,body=ProblemDoc),(status=409,body=ProblemDoc),(status=502,body=ProblemDoc)))]
async fn verify(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<i64>,
) -> Response {
    let w = workflow(&state);
    reply(
        async {
            let present = w.verify(id, &caller, || state.plex_is_current()).await?;
            let mut view = w.detail(id).await?;
            if !present && view.state != EpisodeState::Available {
                view.issue = Some("Plex does not currently have this episode.".into());
            }
            Ok(view)
        }
        .await,
    )
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/requests/intents/{id}/episode", get(detail))
        .route("/requests/intents/{id}/episode/approve", post(approve))
        .route("/requests/intents/{id}/episode/import", post(import))
        .route("/requests/intents/{id}/episode/verify", post(verify))
}

#[derive(OpenApi)]
#[openapi(
    paths(detail, approve, import, verify),
    components(schemas(
        EpisodeFulfillment,
        EpisodeActions,
        DownloadChoice,
        EpisodeState,
        EpisodeImport
    ))
)]
struct EpisodeApi;
pub fn openapi() -> utoipa::openapi::OpenApi {
    EpisodeApi::openapi()
}
