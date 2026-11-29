//! Owner-managed Plex connection. Mutations change local configuration only.
use super::state::AppState;
use crate::core::auth::Caller;
use crate::core::config::{MediaServerConfig, MediaServerKind};
use crate::core::error::{AppError, AppResult};
use crate::core::schema::ProblemDoc;
use crate::engines::connection::{self, ConnectionSource, ConnectionView, Saved};
use crate::settings::model::SettingsRefused;
use axum::extract::{State, rejection::JsonRejection};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Extension, Json, Router};
use serde::Deserialize;
use std::collections::BTreeMap;
use utoipa::{OpenApi, ToSchema};

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct SaveConnection {
    /// Revision last read from this installation.
    revision: i64,
    url: String,
    /// A Plex token, required for a new or changed address. Omit to retain the existing token.
    #[serde(default, deserialize_with = "present_token")]
    #[schema(nullable = false, write_only)]
    token: Option<String>,
}

fn present_token<'de, D: serde::Deserializer<'de>>(v: D) -> Result<Option<String>, D::Error> {
    String::deserialize(v).map(Some)
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct DisconnectConnection {
    revision: i64,
}

fn malformed(_: JsonRejection) -> AppError {
    // Deserializer diagnostics can quote invalid input, including a supplied credential.
    AppError::bad_request("Invalid Plex connection request body.")
}

fn result(status: StatusCode, view: ConnectionView) -> Response {
    (status, [(header::CACHE_CONTROL, "no-store")], Json(view)).into_response()
}

fn invalid(field: &str, message: &str) -> Response {
    let errors = BTreeMap::from([(field.to_owned(), message.to_owned())]);
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(SettingsRefused { errors }),
    )
        .into_response()
}

#[utoipa::path(get, path="/api/v1/integrations/plex/connection", tag="settings", responses(
    (status=200, body=ConnectionView), (status=401, body=ProblemDoc), (status=403, body=ProblemDoc)))]
async fn get_connection(State(state): State<AppState>) -> AppResult<Response> {
    Ok(result(
        StatusCode::OK,
        connection::view(state.connection_pool(), state.bootstrap_config()).await?,
    ))
}

#[utoipa::path(put, path="/api/v1/integrations/plex/connection", tag="settings", request_body=SaveConnection, responses(
    (status=200, body=ConnectionView), (status=400, body=ProblemDoc), (status=401, body=ProblemDoc), (status=403, body=ProblemDoc),
    (status=409, description="Connection changed since it was read", body=ConnectionView),
    (status=422, body=SettingsRefused), (status=502, description="Saved change is awaiting runtime application", body=ProblemDoc)))]
async fn save_connection(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    input: Result<Json<SaveConnection>, JsonRejection>,
) -> AppResult<Response> {
    let Json(change) = input.map_err(malformed)?;
    change_connection(&state, &caller, change.revision, Some(change)).await
}

#[utoipa::path(delete, path="/api/v1/integrations/plex/connection", tag="settings", request_body=DisconnectConnection, responses(
    (status=200, body=ConnectionView), (status=400, body=ProblemDoc), (status=401, body=ProblemDoc), (status=403, body=ProblemDoc),
    (status=409, description="Connection changed since it was read", body=ConnectionView),
    (status=502, description="Saved change is awaiting runtime application", body=ProblemDoc)))]
async fn disconnect(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    input: Result<Json<DisconnectConnection>, JsonRejection>,
) -> AppResult<Response> {
    let Json(change) = input.map_err(malformed)?;
    change_connection(&state, &caller, change.revision, None).await
}

async fn change_connection(
    state: &AppState,
    caller: &Caller,
    expected: i64,
    change: Option<SaveConnection>,
) -> AppResult<Response> {
    let config = state.bootstrap_config();
    let mut tx = state.journal.begin(state.connection_pool()).await?;
    let saved = Saved::locked(tx.conn()).await?;
    let current = saved.view(config);
    if current.source == ConnectionSource::Deployment {
        return Err(AppError::Forbidden(
            "This Plex connection is managed by the deployment.".into(),
        ));
    }
    if current.revision != expected {
        return Ok(result(StatusCode::CONFLICT, current));
    }
    let next = current
        .revision
        .checked_add(1)
        .ok_or_else(|| AppError::Internal("Plex revision exhausted".into()))?;
    let (endpoint, sealed) = match change {
        Some(change) => {
            let Some(url) = crate::core::config::plex_base_url(&change.url) else {
                return Ok(invalid(
                    "url",
                    "Enter the HTTP or HTTPS base address of the Plex server, without credentials, a query or a fragment.",
                ));
            };
            let Some(token) = change.token else {
                if saved.endpoint.as_deref() == Some(&url) && current.token_set {
                    drop(tx);
                    return applied(state, current).await;
                }
                return Ok(invalid(
                    "token",
                    "Enter a new Plex token for this server address.",
                ));
            };
            if token.is_empty()
                || token.len() > 1024
                || !token.bytes().all(|b| b.is_ascii_graphic())
            {
                return Ok(invalid(
                    "token",
                    "Enter a Plex token without spaces or control characters.",
                ));
            }
            if url.contains(&token) {
                return Ok(invalid(
                    "url",
                    "Enter the server address without its Plex token.",
                ));
            }
            let candidate = MediaServerConfig {
                id: current.integration_id.clone(),
                kind: MediaServerKind::Plex,
                url: Some(url.clone()),
                secret: Some(token.clone()),
                web_url: None,
            };
            if connection::with_saved_plex(config, &candidate).is_err() {
                return Ok(invalid(
                    "url",
                    "This address is reserved by another configured service or cannot be used for Plex.",
                ));
            }
            let sealed = saved.seal(config, &url, next, &token)?;
            (Some(url), Some(sealed))
        }
        None if !current.configured => {
            drop(tx);
            return applied(state, current).await;
        }
        None => (None, None),
    };
    let view = saved
        .replace(tx, config, &caller.actor(), next, endpoint, sealed)
        .await?;
    applied(state, view).await
}

// A client may have lost an earlier acknowledgment. Even a no-op write observes the
// local runtime fence before returning success. No transaction is held while waiting.
async fn applied(state: &AppState, view: ConnectionView) -> AppResult<Response> {
    let applied = state.plex_changed(view.revision).await;
    let current = connection::view(state.connection_pool(), state.bootstrap_config()).await?;
    if current.revision != view.revision {
        return Ok(result(StatusCode::CONFLICT, current));
    }
    applied?;
    Ok(result(StatusCode::OK, current))
}

pub fn router() -> Router<AppState> {
    Router::new().route(
        "/integrations/plex/connection",
        get(get_connection).put(save_connection).delete(disconnect),
    )
}

#[derive(OpenApi)]
#[openapi(
    paths(get_connection, save_connection, disconnect),
    components(schemas(ConnectionView, ConnectionSource, SaveConnection, DisconnectConnection))
)]
struct ConnectionApi;
pub fn openapi() -> utoipa::openapi::OpenApi {
    ConnectionApi::openapi()
}
