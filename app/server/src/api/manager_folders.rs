//! Only the owner can inspect manager paths. A browse response identifies one
//! manager and the exact settings observed. A save never accepts an engine URL.
use super::{
    routes::{ApiJson, ApiPath},
    state::AppState,
};
use crate::core::{
    auth::Caller,
    config::Integration,
    error::{AppError, AppResult},
    hold,
    journal::event,
    schema::ProblemDoc,
};
use crate::engines::arr::{self, ArrClient, MissingMovie};
use axum::{
    Extension, Json, Router,
    extract::State,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use utoipa::{OpenApi, ToSchema};

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct BrowseManagerFolders {
    /// Empty to start at the manager's volumes. Omit to read only registered roots.
    path: Option<String>,
    /// For an existing Radarr entry without a movie file.
    tmdb: Option<i64>,
}

#[derive(Serialize, ToSchema)]
struct Root {
    path: String,
    accessible: Option<bool>,
}
#[derive(Serialize, ToSchema)]
struct Movie {
    id: i64,
    tmdb: i64,
    title: String,
    path: String,
    root: String,
}
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct ManagerFolders {
    manager: String,
    name: String,
    kind: String,
    roots: Vec<Root>,
    movie: Option<Movie>,
    children: Vec<String>,
    parent: Option<String>,
    can_register: bool,
    can_assign: bool,
    revision: String,
}
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct SaveManagerFolder {
    path: String,
    tmdb: Option<i64>,
    revision: String,
    confirm: bool,
}

fn service<'a>(s: &'a AppState, id: &str) -> AppResult<(&'a Integration, &'a ArrClient)> {
    let i = s
        .config
        .integration(id)
        .filter(|i| matches!(i.kind.as_str(), "radarr" | "sonarr"));
    i.zip(s.engines.folder_clients.get(id))
        .ok_or_else(|| AppError::not_found("Connect this manager first."))
}

fn upstream() -> AppError {
    AppError::Upstream(
        "Could not verify the manager folders. Check the connection and try again.".into(),
    )
}

async fn inspect(
    s: &AppState,
    id: &str,
    input: BrowseManagerFolders,
) -> AppResult<(ManagerFolders, Option<MissingMovie>)> {
    let (i, client) = service(s, id)?;
    let kind = i.kind.as_str();
    let roots = client.manager_roots().await.map_err(|_| upstream())?;
    let movie = match input.tmdb {
        None => None,
        Some(n) => Some(client.missing_movie(n).await.map_err(|_| {
            AppError::bad_request(
                "Select one Radarr movie with no file and a registered root folder.",
            )
        })?),
    };
    let mut record = ManagerFolders {
        manager: id.to_owned(),
        name: i.name.clone(),
        kind: kind.to_owned(),
        roots: roots
            .into_iter()
            .map(|r| Root {
                path: r.path,
                accessible: r.accessible,
            })
            .collect(),
        movie: movie.as_ref().map(|m| Movie {
            id: m.id,
            tmdb: m.tmdb,
            title: m.title.clone(),
            root: m.root.clone(),
            path: m.path.clone(),
        }),
        children: vec![],
        parent: None,
        can_register: false,
        can_assign: false,
        revision: String::new(),
    };
    let bytes = serde_json::to_vec(&(&record, &i.url)).map_err(|_| upstream())?;
    record.revision = hex::encode(Sha256::digest(bytes));
    if let Some(path) = input.path {
        record.parent = arr::folder_parent(&path).map(str::to_owned);
        record.children = client
            .folder_children(&path)
            .await
            .map_err(|_| upstream())?;
    }
    if let Some(key) = i.secret.as_deref().filter(|v| !v.is_empty()) {
        let echoes = |p: &str| p.contains(key);
        if record.roots.iter().any(|r| echoes(&r.path))
            || record.children.iter().any(|p| echoes(p))
            || record
                .movie
                .as_ref()
                .is_some_and(|m| echoes(&m.path) || echoes(&m.title))
            || echoes(&record.name)
        {
            return Err(upstream());
        }
    }
    record.can_register =
        kind == "radarr" && i.workspace_key.is_none() && s.engines.access.allows(id, arr::FOLDERS);
    record.can_assign = record.can_register && s.engines.access.allows(id, arr::EDIT);
    Ok((record, movie))
}

fn reply(status: StatusCode, v: ManagerFolders) -> Response {
    (status, [(header::CACHE_CONTROL, "no-store")], Json(v)).into_response()
}

#[utoipa::path(post,path="/api/v1/manager-folders/{id}/browse",tag="settings",params(("id"=String,Path)),request_body=BrowseManagerFolders,
    responses((status=200,body=ManagerFolders),(status=403,body=ProblemDoc),(status=502,body=ProblemDoc)))]
async fn browse(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
    ApiJson(input): ApiJson<BrowseManagerFolders>,
) -> AppResult<Response> {
    caller.owner_only("Manager folders")?;
    s.engines.access.refresh_actions(&s.pool, &id).await?;
    let (view, _) = inspect(&s, &id, input).await?;
    Ok(reply(StatusCode::OK, view))
}

#[utoipa::path(post,path="/api/v1/manager-folders/{id}/save",tag="settings",params(("id"=String,Path)),request_body=SaveManagerFolder,
    responses((status=200,body=ManagerFolders),(status=400,body=ProblemDoc),(status=403,body=ProblemDoc),(status=409,body=ManagerFolders),(status=502,body=ProblemDoc)))]
async fn save(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
    ApiJson(change): ApiJson<SaveManagerFolder>,
) -> AppResult<Response> {
    caller.owner_only("Manager folders")?;
    if !change.confirm
        || change.path.is_empty()
        || change.path.len() > 2048
        || change.revision.len() != 64
    {
        return Err(AppError::bad_request("Review and confirm the folder."));
    }
    let (i, client) = service(&s, &id)?;
    let denied =
        || AppError::Forbidden("Enable the required Radarr folder permissions first.".into());
    if i.kind.as_str() != "radarr" || i.workspace_key.is_some() {
        return Err(denied());
    }
    let mut tx = s.journal.begin(&s.pool).await?;
    if !sqlx::query_scalar::<_, bool>("SELECT pg_try_advisory_xact_lock(hashtextextended($1,0))")
        .bind(format!("manager-folders:{id}"))
        .fetch_one(tx.conn())
        .await?
    {
        return Err(AppError::bad_request(
            "Another folder change is in progress. Refresh before continuing.",
        ));
    }
    if let Some(h) = hold::held_locked(tx.conn()).await? {
        return Err(AppError::Held(h.refusal()));
    }
    s.engines.access.refresh_locked(tx.conn(), &id).await?;
    if !s.engines.access.allows(&id, arr::FOLDERS)
        || (change.tmdb.is_some() && !s.engines.access.allows(&id, arr::EDIT))
    {
        return Err(denied());
    }
    let fresh = || BrowseManagerFolders {
        path: None,
        tmdb: change.tmdb,
    };
    let (before, movie) = inspect(&s, &id, fresh()).await?;
    if before.revision != change.revision {
        return Ok(reply(StatusCode::CONFLICT, before));
    }
    let verified = client
        .save_manager_folder(&change.path, movie.as_ref())
        .await
        .is_ok();
    tx.append_one(event(
        "manager_folder_checked",
        "integration",
        &id,
        &caller.actor(),
        serde_json::json!({"verified":verified,"movie":movie.map(|m|m.id)}),
    ))
    .await?;
    tx.commit().await?;
    if !verified {
        return Err(AppError::Upstream(
            "Folder change unconfirmed. Refresh Radarr before trying again.".into(),
        ));
    }
    let (after, _) = inspect(&s, &id, fresh()).await?;
    Ok(reply(StatusCode::OK, after))
}

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/manager-folders/{id}/browse", post(browse))
        .route("/manager-folders/{id}/save", post(save))
}
#[derive(OpenApi)]
#[openapi(
    paths(browse, save),
    components(schemas(BrowseManagerFolders, SaveManagerFolder, ManagerFolders, Root, Movie))
)]
struct FolderApi;
pub(super) fn openapi() -> utoipa::openapi::OpenApi {
    FolderApi::openapi()
}
