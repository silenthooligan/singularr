//! Create, edit and archive independent library definitions. The only writes are to the catalog.
use super::library_configuration::{self, LibraryManagementOptions};
use super::routes::{ApiJson, ApiPath, ApiQuery};
use super::state::AppState;
use crate::catalog::{
    configuration::Mode,
    defined::{self, DefinedLibrary, LibraryDefinition, LibraryDestination},
};
use crate::core::{
    auth::Caller,
    error::{AppError, AppResult},
    journal::event,
    schema::ProblemDoc,
};
use axum::{
    Extension, Json,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use singularr_platform::storage::folders::{self, FolderPage};
use std::{path::Path, time::Duration};
use utoipa::{IntoParams, ToSchema};

#[derive(Serialize, ToSchema)]
pub(super) struct LibraryCreationOptions {
    movie: LibraryManagementOptions,
    show: LibraryManagementOptions,
    #[serde(rename = "plexSources")]
    plex_sources: Vec<defined::PlexSourceOption>,
    /// The download clients a grab goes to, each with the categories it lists.
    #[serde(rename = "downloadClients")]
    download_clients: Vec<ClientCategories>,
}

/// A download client that adds releases, and the categories it files them under.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct ClientCategories {
    id: String,
    name: String,
    /// `torrent` or `usenet`.
    protocol: String,
    /// Null when the client did not answer in time or lists none.
    categories: Option<Vec<String>>,
}

/// Each download client that adds releases, with the categories it lists now.
async fn client_categories(s: &AppState) -> Vec<ClientCategories> {
    let reads = s
        .engines
        .download_clients
        .iter()
        .filter(|c| c.adds())
        .map(|c| async move {
            let listed = tokio::time::timeout(Duration::from_secs(3), c.categories()).await;
            ClientCategories {
                id: c.id().to_string(),
                name: s
                    .config
                    .integration(c.id())
                    .map_or(c.id(), |i| i.name.as_str())
                    .to_string(),
                protocol: c.protocol().as_str().to_string(),
                categories: match listed {
                    Ok(Ok(categories)) => categories,
                    _ => None,
                },
            }
        });
    futures::future::join_all(reads).await
}

#[utoipa::path(get,path="/api/v1/libraries/options",tag="catalog",responses((status=200,body=LibraryCreationOptions)))]
pub(super) async fn library_editor_options(
    State(s): State<AppState>,
) -> AppResult<Json<LibraryCreationOptions>> {
    Ok(Json(LibraryCreationOptions {
        movie: library_configuration::options(&s, "movie"),
        show: library_configuration::options(&s, "show"),
        plex_sources: defined::source_options(&s.pool).await?,
        download_clients: client_categories(&s).await,
    }))
}

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in=Query)]
pub(super) struct FolderQuery {
    kind: String,
    #[serde(default)]
    relative: String,
    #[serde(default)]
    prefix: String,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct LibraryFolderPage {
    root: Option<String>,
    relative: String,
    visible: bool,
    workspace_writable: Option<bool>,
    available_bytes: Option<u64>,
    children: Vec<String>,
    more: bool,
}

fn mount<'a>(s: &'a AppState, kind: &str) -> AppResult<Option<&'a str>> {
    match kind {
        "movie" => Ok(s.config.native_storage.movies.as_deref()),
        "show" => Ok(s.config.native_storage.shows.as_deref()),
        _ => Err(AppError::bad_request("Choose Movies or Shows.")),
    }
}
static PROBES: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
async fn probe(
    root: &str,
    relative: &str,
    prefix: &str,
    list: bool,
) -> AppResult<Option<FolderPage>> {
    let root = root.to_owned();
    let relative = relative.to_owned();
    let prefix = prefix.to_owned();
    let work = async move {
        let permit = PROBES.acquire().await.ok()?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            folders::folder(Path::new(&root), &relative, &prefix, list)
        })
        .await
        .ok()
        .flatten()
    };
    tokio::time::timeout(Duration::from_secs(4), work)
        .await
        .map_err(|_| AppError::Upstream("The storage check timed out. Try again.".into()))
}

#[utoipa::path(get,path="/api/v1/libraries/folders",tag="catalog",params(FolderQuery),responses((status=200,body=LibraryFolderPage),(status=400,body=ProblemDoc)))]
pub(super) async fn library_folders(
    State(s): State<AppState>,
    ApiQuery(q): ApiQuery<FolderQuery>,
) -> AppResult<Json<LibraryFolderPage>> {
    if !folders::valid_relative(&q.relative) || q.prefix.len() > 255 {
        return Err(AppError::bad_request(
            "Choose a directory within the library mount.",
        ));
    }
    let root = mount(&s, &q.kind)?;
    let page = match root {
        Some(root) => probe(root, &q.relative, &q.prefix, true).await?,
        None => None,
    };
    let mut answer = LibraryFolderPage {
        root: root.map(str::to_owned),
        relative: q.relative,
        visible: false,
        workspace_writable: None,
        available_bytes: None,
        children: vec![],
        more: false,
    };
    if let Some(p) = page {
        answer.visible = p.facts.visible == Some(true);
        answer.workspace_writable = p.facts.writable;
        answer.available_bytes = p.facts.available_bytes;
        answer.children = p.children;
        answer.more = p.more;
    }
    Ok(Json(answer))
}

/// A download category as the owner typed it: trimmed, empty for none. 64 characters at most,
/// printable, no comma, no backslash, no slash at either end.
fn category_of(text: Option<String>) -> AppResult<Option<String>> {
    let Some(text) = text else {
        return Ok(None);
    };
    let c = text.trim();
    if c.is_empty() {
        return Ok(None);
    }
    if c.chars().count() > 64
        || c.chars()
            .any(|ch| ch.is_control() || ch == ',' || ch == '\\')
        || c.starts_with('/')
        || c.ends_with('/')
    {
        return Err(AppError::bad_request(
            "Use a download category of up to 64 characters without commas or backslashes.",
        ));
    }
    Ok(Some(c.to_owned()))
}

/// A new download category, checked against the categories each download client that adds
/// releases lists. A client that does not answer in time, or lists none, is not asked to agree.
async fn check_category(s: &AppState, category: &str) -> AppResult<()> {
    for client in s.engines.download_clients.iter().filter(|c| c.adds()) {
        let listed = tokio::time::timeout(Duration::from_secs(4), client.categories()).await;
        if let Ok(Ok(Some(categories))) = listed
            && !categories.iter().any(|c| c == category)
        {
            let name = s
                .config
                .integration(client.id())
                .map_or(client.id(), |i| i.name.as_str())
                .to_string();
            return Err(AppError::bad_request(format!(
                "{name} has no category {category}."
            )));
        }
    }
    Ok(())
}

fn normalize(d: &mut LibraryDefinition) -> AppResult<()> {
    let name = d.choices.display_name.as_deref().unwrap_or_default().trim();
    if name.is_empty() || name.chars().count() > 160 || name.chars().any(char::is_control) {
        return Err(AppError::bad_request(
            "Enter a library name of 1 to 160 printable characters.",
        ));
    }
    d.choices.display_name = Some(name.to_owned());
    d.download_category = category_of(d.download_category.take())?;
    if !matches!(d.kind.as_str(), "movie" | "show") || d.choices.mode == Mode::Discovery {
        return Err(AppError::bad_request(
            "Choose a movie or show library and its management mode.",
        ));
    }
    if d.plex_source.as_ref().is_some_and(|b| b.kind != d.kind) {
        return Err(AppError::bad_request(
            "Choose a Plex section with the same media type as this library.",
        ));
    }
    if d.destinations.len() > 16 {
        return Err(AppError::bad_request(
            "Choose up to 16 destination folders.",
        ));
    }
    for (i, x) in d.destinations.iter().enumerate() {
        if !folders::valid_relative(&x.relative) || d.destinations[..i].contains(x) {
            return Err(AppError::bad_request(
                "Choose distinct destination folders within the library mount.",
            ));
        }
    }
    Ok(())
}

async fn validate(
    s: &AppState,
    d: &mut LibraryDefinition,
    previous: &[LibraryDestination],
) -> AppResult<()> {
    library_configuration::validate(&mut d.choices, &library_configuration::options(s, &d.kind))?;
    let root = mount(s, &d.kind)?;
    let checks=d.destinations.iter().filter(|x| !previous.contains(x)).map(|x|async move {
        if root != Some(x.root.as_str()) || !probe(&x.root,&x.relative,"",false).await?.is_some_and(|p|p.facts.visible==Some(true)) {
            return Err(AppError::bad_request("This destination is unavailable or its mount changed. Choose the folder again."));
        }
        Ok(())
    });
    futures::future::try_join_all(checks).await?;
    Ok(())
}

fn link_collision(error: &sqlx::Error) -> bool {
    error.as_database_error().and_then(|db| db.constraint()) == Some("defined_library_plex_source")
}

fn conflict(reason: &str) -> Response {
    super::config::conflict_of("Library changed", reason)
}

#[utoipa::path(post,path="/api/v1/libraries",tag="catalog",request_body=LibraryDefinition,
 params(("Idempotency-Key"=String,Header,description="Stable key for this creation request")),
 responses((status=201,body=DefinedLibrary),(status=200,body=DefinedLibrary),(status=409,description="Key used for a different definition")))]
pub(super) async fn create_library(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    ApiJson(mut d): ApiJson<LibraryDefinition>,
) -> AppResult<Response> {
    if !headers.contains_key("idempotency-key") {
        return Err(AppError::bad_request(
            "Provide an Idempotency-Key when creating a library.",
        ));
    }
    let actor = caller.actor();
    let key = super::acts::key_of(&headers, &actor, "")?;
    normalize(&mut d)?;
    // Read before the journal is held: a client may take seconds to list its categories.
    if let Some(category) = &d.download_category {
        check_category(&s, category).await?;
    }
    let mut tx = s.journal.begin(&s.pool).await?;
    if d.plex_source.is_some() {
        crate::catalog::store::lock_inventory(tx.conn()).await?;
    }
    let inserted = match defined::insert(tx.conn(), &key, &d).await {
        Err(e) if link_collision(&e) => {
            return Ok(conflict("Another library already uses this Plex section."));
        }
        result => result?,
    };
    let Some(rec) = inserted else {
        return Ok(match defined::replay(tx.conn(), &key, &d).await? {
            Some(saved) => Json(saved).into_response(),
            None => conflict("This creation key already belongs to another library definition."),
        });
    };
    if let Some(binding) = &d.plex_source
        && !defined::observed(tx.conn(), binding).await?
    {
        return Ok(conflict(
            "This Plex section has changed or is unavailable. Reload the library editor.",
        ));
    }
    validate(&s, &mut d, &[]).await?;
    tx.append_one(event(
        "library_created",
        "library",
        &rec.id,
        &actor,
        json!({"kind":d.kind,"revision":rec.revision}),
    ))
    .await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(rec)).into_response())
}

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in=Query)]
pub(super) struct AsOf {
    revision: Option<i64>,
}
#[utoipa::path(get,path="/api/v1/libraries/{id}",tag="catalog",params(("id"=String,Path),AsOf),responses((status=200,body=DefinedLibrary),(status=404,body=ProblemDoc)))]
pub(super) async fn read_defined_library(
    State(s): State<AppState>,
    ApiPath(id): ApiPath<String>,
    ApiQuery(q): ApiQuery<AsOf>,
) -> AppResult<Json<DefinedLibrary>> {
    let mut conn = s.pool.acquire().await?;
    let record = match q.revision {
        Some(revision) => defined::at(&mut conn, &id, revision).await?,
        None => defined::read(&mut conn, &id).await?,
    };
    Ok(Json(record.ok_or_else(|| {
        AppError::not_found("Library definition or revision not found.")
    })?))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct UpdateLibraryDefinition {
    revision: i64,
    definition: LibraryDefinition,
    /// Explicitly remove the existing source. Omitting plexSource preserves links for older clients.
    #[serde(default, rename = "unlinkPlexSource")]
    unlink_plex_source: bool,
}
#[utoipa::path(patch,path="/api/v1/libraries/{id}",tag="catalog",params(("id"=String,Path)),request_body=UpdateLibraryDefinition,responses((status=200,body=DefinedLibrary),(status=409,description="Library changed or archived")))]
pub(super) async fn update_defined_library(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
    ApiJson(mut u): ApiJson<UpdateLibraryDefinition>,
) -> AppResult<Response> {
    // Omitted, the download category is kept for older clients. Empty, it is cleared.
    let keep_category = u.definition.download_category.is_none();
    normalize(&mut u.definition)?;
    // A new category is checked before the journal is held.
    if let Some(category) = u.definition.download_category.clone() {
        let before = {
            let mut conn = s.pool.acquire().await?;
            defined::read(&mut conn, &id).await?
        };
        if before
            .as_ref()
            .and_then(|b| b.definition.download_category.as_deref())
            != Some(category.as_str())
        {
            check_category(&s, &category).await?;
        }
    }
    let mut tx = s.journal.begin(&s.pool).await?;
    let current = defined::read(tx.conn(), &id)
        .await?
        .ok_or_else(|| AppError::not_found("Library definition not found."))?;
    if current.archived || current.revision != u.revision {
        return Ok(conflict(
            "This library changed. Reopen its configuration before saving.",
        ));
    }
    if current.definition.kind != u.definition.kind {
        return Err(AppError::bad_request(
            "The media type of an existing library is fixed.",
        ));
    }
    if u.unlink_plex_source && u.definition.plex_source.is_some() {
        return Err(AppError::bad_request(
            "Choose either a Plex section or unlink.",
        ));
    }
    if u.definition.plex_source.is_none() && !u.unlink_plex_source {
        u.definition
            .plex_source
            .clone_from(&current.definition.plex_source);
    }
    if keep_category {
        u.definition
            .download_category
            .clone_from(&current.definition.download_category);
    }
    if current.definition.plex_source != u.definition.plex_source {
        crate::catalog::store::lock_inventory(tx.conn()).await?;
        if let Some(binding) = &u.definition.plex_source
            && !defined::observed(tx.conn(), binding).await?
        {
            return Ok(conflict(
                "This Plex section has changed or is unavailable. Reload the library editor.",
            ));
        }
    }
    if current.definition == u.definition {
        return Ok(Json(current).into_response());
    }
    validate(&s, &mut u.definition, &current.definition.destinations).await?;
    let changed = match defined::change(tx.conn(), &id, u.revision, &u.definition).await {
        Err(e) if link_collision(&e) => {
            return Ok(conflict("Another library already uses this Plex section."));
        }
        result => result?,
    };
    let Some(saved) = changed else {
        return Ok(conflict(
            "This library changed. Reopen its configuration before saving.",
        ));
    };
    tx.append_one(event(
        "library_updated",
        "library",
        &id,
        &caller.actor(),
        json!({"revision":saved.revision}),
    ))
    .await?;
    tx.commit().await?;
    Ok(Json(saved).into_response())
}

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in=Query)]
pub(super) struct Revision {
    revision: i64,
}
#[utoipa::path(delete,path="/api/v1/libraries/{id}",tag="catalog",params(("id"=String,Path),Revision),responses((status=204,description="Archived"),(status=409,description="Library changed")))]
pub(super) async fn archive_library(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
    ApiQuery(q): ApiQuery<Revision>,
) -> AppResult<Response> {
    let mut tx = s.journal.begin(&s.pool).await?;
    let Some(rec) = defined::archive(tx.conn(), &id, q.revision).await? else {
        let current = defined::read(tx.conn(), &id)
            .await?
            .ok_or_else(|| AppError::not_found("Library definition not found."))?;
        if current.archived
            && (q.revision == current.revision || q.revision == current.revision - 1)
        {
            return Ok(StatusCode::NO_CONTENT.into_response());
        }
        return Ok(conflict(
            "This library changed. Review it again before archiving.",
        ));
    };
    tx.append_one(event(
        "library_archived",
        "library",
        &id,
        &caller.actor(),
        json!({"revision":rec.revision}),
    ))
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}
