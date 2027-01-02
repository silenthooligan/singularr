//! Create, edit and archive independent library definitions. The only writes are to the catalog.
mod shelf;
pub(super) use shelf::{
    __path_archive_effect, __path_arrange_sidebar, __path_restore_library, ArchivedLibrary,
    archive_effect, archived, arrange_sidebar, restore_library,
};

use super::library_configuration::{self, LibraryManagementOptions};
use super::routes::{ApiJson, ApiPath, ApiQuery};
use super::state::AppState;
use crate::catalog::{
    configuration::Mode,
    defined::{self, DefinedLibrary, ImportMode, LibraryDefinition, LibraryDestination},
    folders::{self as library_folders, LibraryMount, ScanRefusal},
    reading,
};
use crate::core::{
    auth::Caller,
    error::{AppError, AppResult},
    journal::event,
    model::{Area, Need, ScanReport},
    schema::ProblemDoc,
    units,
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
    /// The mount each kind of library chooses its folders under, with where it comes from, and
    /// the movie scan's folders.
    mounts: Vec<LibraryMount>,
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
    /// Whether the client makes a category it does not have with the first download.
    makes: bool,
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
                makes: c.makes_categories(),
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
        mounts: library_folders::mounts(&s.config),
    }))
}

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in=Query)]
pub(super) struct FolderQuery {
    kind: String,
    /// Which of the kind's mounts, where it has several. The first one without it.
    #[serde(default)]
    root: Option<String>,
    #[serde(default)]
    relative: String,
    #[serde(default)]
    prefix: String,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct LibraryFolderPage {
    root: Option<String>,
    /// Every mount a library of this kind takes folders from.
    roots: Vec<String>,
    /// Where the mount comes from: `environment` or `default`; `unset` when nothing names one.
    source: String,
    /// The variable that names the mount.
    variable: String,
    relative: String,
    visible: bool,
    workspace_writable: Option<bool>,
    available_bytes: Option<u64>,
    children: Vec<String>,
    more: bool,
}

/// The mount a library of this kind chooses its folders under, with where it comes from.
fn mount(s: &AppState, kind: &str) -> AppResult<LibraryMount> {
    library_folders::mounts(&s.config)
        .into_iter()
        .find(|m| m.kind == kind && m.purpose == "library")
        .ok_or_else(|| AppError::bad_request("Choose a library type."))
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
    let mount = mount(&s, &q.kind)?;
    let root = match &q.root {
        Some(asked) => Some(
            mount
                .paths
                .iter()
                .find(|p| library_folders::trimmed(p) == library_folders::trimmed(asked))
                .ok_or_else(|| {
                    AppError::bad_request("Choose a directory within the library mount.")
                })?,
        ),
        None => mount.paths.first(),
    };
    let page = match root {
        Some(root) => probe(root, &q.relative, &q.prefix, true).await?,
        None => None,
    };
    let mut answer = LibraryFolderPage {
        root: root.cloned(),
        roots: mount.paths.clone(),
        source: mount.source.clone(),
        variable: mount.variable.clone(),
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
/// releases lists. A client that does not answer in time, or lists none, is not asked to agree; nor
/// is one that makes the category with the first download.
async fn check_category(s: &AppState, category: &str) -> AppResult<()> {
    let clients = s.engines.download_clients.iter();
    for client in clients.filter(|c| c.adds() && !c.makes_categories()) {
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
                "{name} has no category {category}. Add it there first."
            )));
        }
    }
    Ok(())
}

/// Have the folders of the movie and show libraries read now: one is new, changed or archived.
async fn read_folders(pool: &sqlx::PgPool, kind: &str) {
    if !matches!(kind, "movie" | "show") {
        return;
    }
    reading::ask(pool).await;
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
    // A copy is what a library without the choice does: one word for one fact.
    d.import_mode = d.import_mode.filter(|m| *m != ImportMode::Copy);
    if !defined::KINDS.contains(&d.kind.as_str()) || d.choices.mode == Mode::Discovery {
        return Err(AppError::bad_request(
            "Choose a library type and its management mode.",
        ));
    }
    // Music, home videos and other videos have no acquisition: they are catalogs of their folders.
    if library_folders::reads_folders(&d.kind) {
        if d.choices.mode != Mode::Catalog {
            return Err(AppError::bad_request(
                "Music, home video and other video libraries are catalog only.",
            ));
        }
        d.download_category = None;
        d.import_mode = None;
    }
    if d.plex_source
        .as_ref()
        .is_some_and(|b| b.kind != defined::section_kind(&d.kind))
    {
        return Err(AppError::bad_request(
            "Choose a media server section with the same media type as this library.",
        ));
    }
    if d.destinations.len() > 16 {
        return Err(AppError::bad_request(
            "Choose up to 16 destination folders.",
        ));
    }
    // A root is kept as its mount is named: without a last slash. So is a Plex folder; an empty
    // one is none.
    for x in &mut d.destinations {
        x.root = library_folders::trimmed(&x.root).to_owned();
        x.plex_folder = x
            .plex_folder
            .take()
            .map(|p| library_folders::trimmed(p.trim()).to_owned())
            .filter(|p| !p.is_empty());
        x.profile = x.profile.take().filter(|p| !p.is_empty());
    }
    for (i, x) in d.destinations.iter().enumerate() {
        if !folders::valid_relative(&x.relative)
            || d.destinations[..i].iter().any(|y| same_folder(x, y))
        {
            return Err(AppError::bad_request(
                "Choose distinct destination folders within the library mount.",
            ));
        }
    }
    // A folder Singularr reads is read once: no folder of the library is, holds or lies in
    // another.
    if library_folders::reads_folders(&d.kind) {
        let paths = folder_paths(d);
        for (i, a) in paths.iter().enumerate() {
            if paths[..i].iter().any(|b| library_folders::overlaps(a, b)) {
                return Err(AppError::bad_request(
                    "Choose folders that do not overlap each other.",
                ));
            }
        }
    }
    Ok(())
}

/// Whether two destinations are the same folder: the same root and relative. A destination's Plex
/// folder is how Plex sees that folder, not another folder: two destinations of one folder are
/// one folder twice, and one whose Plex folder alone changed is the folder it was.
fn same_folder(a: &LibraryDestination, b: &LibraryDestination) -> bool {
    a.root == b.root && a.relative == b.relative
}

fn folder_paths(d: &LibraryDefinition) -> Vec<String> {
    d.destinations
        .iter()
        .map(|x| library_folders::folder_path(&x.root, &x.relative))
        .collect()
}

/// A library whose folders Singularr reads shares none with another active one: no folder is,
/// holds or lies in one of another library. One music library at most.
async fn check_folders(
    conn: &mut sqlx::PgConnection,
    d: &LibraryDefinition,
    except: Option<&str>,
) -> AppResult<()> {
    if !library_folders::reads_folders(&d.kind) {
        return Ok(());
    }
    if d.kind == "music" {
        let other: Option<String> = sqlx::query_scalar(
            "SELECT definition->'choices'->>'displayName' FROM defined_libraries
             WHERE NOT archived AND definition->>'kind' = 'music' AND id IS DISTINCT FROM $1
             ORDER BY id LIMIT 1",
        )
        .bind(except)
        .fetch_optional(&mut *conn)
        .await?;
        if let Some(name) = other {
            return Err(AppError::bad_request(format!(
                "One music library at most. Add the folders to {name}."
            )));
        }
    }
    if let Some(name) = library_folders::overlapping(conn, except, &folder_paths(d)).await? {
        return Err(AppError::bad_request(format!(
            "Choose a folder that does not overlap {name}."
        )));
    }
    Ok(())
}

async fn validate(
    s: &AppState,
    d: &mut LibraryDefinition,
    previous: &[LibraryDestination],
) -> AppResult<()> {
    let options = if library_folders::reads_folders(&d.kind) {
        library_configuration::catalog_options()
    } else {
        library_configuration::options(s, &d.kind)
    };
    library_configuration::validate(&mut d.choices, &options)?;
    if d.choices.mode == Mode::Native
        && d.destinations
            .iter()
            .filter_map(|x| x.profile.as_ref())
            .any(|p| !options.native_profiles.contains(p))
    {
        return Err(AppError::bad_request(
            "Choose an available quality profile for each folder, or any profile.",
        ));
    }
    let mount = mount(s, &d.kind)?;
    let mount = &mount;
    let checks=d.destinations.iter().filter(|x| !previous.iter().any(|p| same_folder(p, x))).map(|x|async move {
        if !mount.paths.iter().any(|p| library_folders::trimmed(p) == library_folders::trimmed(&x.root)) || !probe(&x.root,&x.relative,"",false).await?.is_some_and(|p|p.facts.visible==Some(true)) {
            return Err(AppError::bad_request("This destination is unavailable or its mount changed. Choose the folder again."));
        }
        Ok(())
    });
    futures::future::try_join_all(checks).await?;
    Ok(())
}

/// Each destination's Plex folder lies in a folder of the library's Plex section as the server
/// pass last read them: it is one of them or lies below one. Checked for each destination new or
/// changed since `previous`, and for every one when the section changed (`previous` empty).
async fn check_plex_folders(
    conn: &mut sqlx::PgConnection,
    d: &LibraryDefinition,
    previous: &[LibraryDestination],
) -> AppResult<()> {
    let named: Vec<&str> = d
        .destinations
        .iter()
        .filter(|x| !previous.contains(x))
        .filter_map(|x| x.plex_folder.as_deref())
        .collect();
    if named.is_empty() {
        return Ok(());
    }
    let Some(binding) = &d.plex_source else {
        return Err(AppError::bad_request(
            "Choose a media server section before a destination's folder on it.",
        ));
    };
    let locations = defined::section_locations(conn, binding).await?;
    if named
        .iter()
        .any(|f| !locations.iter().any(|l| crate::engines::plex::inside(f, l)))
    {
        return Err(AppError::bad_request(
            "Choose a folder inside the folders of the library's media server section.",
        ));
    }
    Ok(())
}

fn link_collision(error: &sqlx::Error) -> bool {
    error.as_database_error().and_then(|db| db.constraint()) == Some("defined_library_plex_source")
}

fn conflict(reason: &str) -> Response {
    super::config::conflict_of("Library changed", reason)
}

fn visible_definition(caller: &Caller, mut record: DefinedLibrary) -> DefinedLibrary {
    if !caller.allows(Need::read(Area::Settings)) {
        record.definition.destinations.clear();
    }
    // A read-only route check exposes only whether the editor set a category.
    if !caller.allows(Need::change(Area::Library, "configuration")) {
        record.definition.download_category = None;
    }
    record
}

/// The desktop editor names the exact section selected before opening the form.
/// Older clients that supply neither field retain the original editing contract.
#[derive(Deserialize, IntoParams)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[into_params(parameter_in=Query,rename_all="camelCase")]
pub(super) struct SourceExpectation {
    /// Discovered library ID. Supply with sourceRevision.
    source_library: Option<String>,
    /// Configuration revision of the discovered section, including zero.
    source_revision: Option<i64>,
}

impl SourceExpectation {
    // The caller holds the inventory lock through commit. A retained Plex row
    // absent from the latest listing is not a current binding.
    async fn matches(
        &self,
        conn: &mut sqlx::PgConnection,
        d: &LibraryDefinition,
    ) -> AppResult<bool> {
        if self.source_library.is_none() && self.source_revision.is_none() {
            return Ok(true);
        }
        let (Some(id), Some(revision), Some(binding)) =
            (&self.source_library, self.source_revision, &d.plex_source)
        else {
            return Ok(false);
        };
        let data = defined::inventory_in(conn).await?;
        let mut found = data
            .sections
            .iter()
            .filter(|s| &s.section.binding() == binding);
        Ok(found.next().is_some_and(|s| {
            s.linkable && s.latest && &s.section.library == id && s.section.revision == revision
        }) && found.next().is_none())
    }
}

const SECTION_CHANGED: &str =
    "The media server section or its settings changed. Reload the library editor.";

#[utoipa::path(post,path="/api/v1/libraries",tag="catalog",request_body=LibraryDefinition,
 params(("Idempotency-Key"=String,Header,description="Stable key for this creation request"),SourceExpectation),
 responses((status=201,body=DefinedLibrary),(status=200,body=DefinedLibrary),(status=409,description="Key used for a different definition")))]
pub(super) async fn create_library(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    ApiQuery(expected): ApiQuery<SourceExpectation>,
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
    if defined::replay(tx.conn(), &key, &d).await?.is_none() {
        if !expected.matches(tx.conn(), &d).await? {
            return Ok(conflict(SECTION_CHANGED));
        }
        check_folders(tx.conn(), &d, None).await?;
    }
    let inserted = match defined::insert(tx.conn(), &key, &d).await {
        Err(e) if link_collision(&e) => {
            return Ok(conflict(
                "Another library already uses this media server section.",
            ));
        }
        result => result?,
    };
    let Some(rec) = inserted else {
        return Ok(match defined::replay(tx.conn(), &key, &d).await? {
            Some(saved) => Json(visible_definition(&caller, saved)).into_response(),
            None => conflict("This creation key already belongs to another library definition."),
        });
    };
    if let Some(binding) = &d.plex_source
        && !defined::observed(tx.conn(), binding).await?
    {
        return Ok(conflict(
            "This media server section has changed or is unavailable. Reload the library editor.",
        ));
    }
    validate(&s, &mut d, &[]).await?;
    check_plex_folders(tx.conn(), &d, &[]).await?;
    tx.append_one(event(
        "library_created",
        "library",
        &rec.id,
        &actor,
        json!({"kind":d.kind,"revision":rec.revision}),
    ))
    .await?;
    tx.commit().await?;
    read_folders(&s.pool, &d.kind).await;
    Ok((StatusCode::CREATED, Json(visible_definition(&caller, rec))).into_response())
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
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
    ApiQuery(q): ApiQuery<AsOf>,
) -> AppResult<Json<DefinedLibrary>> {
    let mut conn = s.pool.acquire().await?;
    let record = match q.revision {
        Some(revision) => defined::at(&mut conn, &id, revision).await?,
        None => defined::read(&mut conn, &id).await?,
    };
    let record =
        record.ok_or_else(|| AppError::not_found("Library definition or revision not found."))?;
    Ok(Json(visible_definition(&caller, record)))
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
#[utoipa::path(patch,path="/api/v1/libraries/{id}",tag="catalog",params(("id"=String,Path),SourceExpectation),request_body=UpdateLibraryDefinition,responses((status=200,body=DefinedLibrary),(status=409,description="Library changed or archived")))]
pub(super) async fn update_defined_library(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
    ApiQuery(expected): ApiQuery<SourceExpectation>,
    ApiJson(mut u): ApiJson<UpdateLibraryDefinition>,
) -> AppResult<Response> {
    // Omitted, the download category is kept for older clients. Empty, it is cleared. So is the
    // import mode, with `copy` for none.
    let keep_category = u.definition.download_category.is_none();
    let keep_import = u.definition.import_mode.is_none();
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
            "Choose either a media server section or unlink.",
        ));
    }
    if u.definition.plex_source.is_none() && !u.unlink_plex_source {
        u.definition
            .plex_source
            .clone_from(&current.definition.plex_source);
    }
    // A restricted editor round-trips an empty list for hidden destinations.
    // It must never replace a placement it cannot inspect.
    if !caller.allows(Need::read(Area::Settings)) {
        if !u.definition.destinations.is_empty() {
            return Err(AppError::bad_request(
                "Reading settings is required to change destination folders.",
            ));
        }
        u.definition
            .destinations
            .clone_from(&current.definition.destinations);
    }
    if keep_category {
        u.definition
            .download_category
            .clone_from(&current.definition.download_category);
    }
    if keep_import {
        u.definition.import_mode = current.definition.import_mode;
    }
    if current.definition.plex_source != u.definition.plex_source
        || expected.source_library.is_some()
        || expected.source_revision.is_some()
    {
        crate::catalog::store::lock_inventory(tx.conn()).await?;
        if !expected.matches(tx.conn(), &u.definition).await? {
            return Ok(conflict(SECTION_CHANGED));
        }
        if let Some(binding) = &u.definition.plex_source
            && !defined::observed(tx.conn(), binding).await?
        {
            return Ok(conflict(
                "This media server section has changed or is unavailable. Reload the library editor.",
            ));
        }
    }
    if current.definition == u.definition {
        return Ok(Json(visible_definition(&caller, current)).into_response());
    }
    let prior = &current.definition.choices;
    let next = &u.definition.choices;
    let switching = prior.mode != next.mode || prior.manager != next.manager;
    check_folders(tx.conn(), &u.definition, Some(&id)).await?;
    validate(&s, &mut u.definition, &current.definition.destinations).await?;
    // A destination's Plex folder is read against the section's folders: all of them again
    // when the section changed.
    let same_section = current.definition.plex_source == u.definition.plex_source;
    check_plex_folders(
        tx.conn(),
        &u.definition,
        if same_section {
            current.definition.destinations.as_slice()
        } else {
            &[]
        },
    )
    .await?;
    let changed = match defined::change(tx.conn(), &id, u.revision, &u.definition).await {
        Err(e) if link_collision(&e) => {
            return Ok(conflict(
                "Another library already uses this media server section.",
            ));
        }
        result => result?,
    };
    let Some(saved) = changed else {
        return Ok(conflict(
            "This library changed. Reopen its configuration before saving.",
        ));
    };
    if current.definition.choices.visible != u.definition.choices.visible {
        crate::catalog::sidebar::shown(tx.conn(), &id, u.definition.choices.visible).await?;
    }
    // One folder out and one in, music: the artists of the old folder move to the new one,
    // keeping their ids; the next scan keeps those at the same place there. Recordings never
    // move by name: the scan relinks a recording whose file it finds by size, with its notes.
    if u.definition.kind == "music" {
        let (before, after) = (
            folder_paths(&current.definition),
            folder_paths(&u.definition),
        );
        let gone: Vec<&String> = before.iter().filter(|f| !after.contains(f)).collect();
        let added: Vec<&String> = after.iter().filter(|f| !before.contains(f)).collect();
        if let ([from], [to]) = (gone.as_slice(), added.as_slice()) {
            library_folders::move_rows(tx.conn(), &id, from, to).await?;
        }
    }
    tx.append_one(event(
        "library_updated",
        "library",
        &id,
        &caller.actor(),
        json!({"revision":saved.revision}),
    ))
    .await?;
    // The revision-checked update has waited for grabs holding FOR SHARE and
    // excludes new ones. Recheck under both locks in a fresh statement. A
    // conflict rolls back the definition and its unpublished journal event.
    if switching && super::impact::library_busy(tx.conn(), &id).await? {
        return Ok(conflict(
            "Finish pending work for this library before switching managers.",
        ));
    }
    tx.commit().await?;
    read_folders(&s.pool, &u.definition.kind).await;
    Ok(Json(visible_definition(&caller, saved)).into_response())
}

/// What the owner confirmed in Apply scan: the rows the refused folder loses, as the dialog
/// stated them.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct ApplyScan {
    /// The albums or files removed, or the recordings marked missing, that the owner confirmed. A
    /// folder that would lose more is refused again.
    gone: u64,
}

/// Apply the short listing a library's last scan refused: its scan runs once with that folder's
/// albums removed or recordings marked missing (their notes kept), as far as the count the owner
/// confirmed. A folder that would lose more is refused again (409, `Scan changed`). Nothing of
/// it is kept for later scans. A movie or show library's folder is taken as it is from then on,
/// and a new reading starts.
#[utoipa::path(post,path="/api/v1/libraries/{id}/apply-scan",tag="catalog",params(("id"=String,Path)),request_body=ApplyScan,responses((status=200,body=ScanReport),(status=404,body=ProblemDoc),(status=409,description="No refused scan to apply, or the folder would lose more than confirmed")))]
pub(super) async fn apply_scan(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
    ApiJson(body): ApiJson<ApplyScan>,
) -> AppResult<Response> {
    let mut kind = library_folders::active(&s.pool, &library_folders::FOLDER_KINDS)
        .await?
        .into_iter()
        .find(|l| l.id == id)
        .map(|l| l.kind);
    if kind.is_none() {
        kind = reading::libraries(&s.pool)
            .await?
            .into_iter()
            .find(|l| l.id == id)
            .map(|l| l.kind.as_str().to_string());
    }
    let kind = kind.ok_or_else(|| AppError::not_found("Library not found."))?;
    let Some(refused) = refusal_of(&s.pool, &id).await? else {
        return Ok(super::config::conflict_of(
            "Nothing to apply",
            "The last scan of this library was applied.",
        ));
    };
    if more_than(&refused, body.gone) {
        return Ok(scan_changed(&kind, &refused));
    }
    if !library_folders::reads_folders(&kind) {
        return accept_files(&s, &caller, &id, &refused).await;
    }
    let music = kind == "music";
    let applied = library_folders::Applied {
        library: &id,
        folder: &refused.folder,
        gone: usize::try_from(body.gone).unwrap_or(usize::MAX),
    };
    let actor = caller.actor();
    let ran = if music {
        crate::music::service::apply_now(&s.pool, &actor, applied).await
    } else {
        crate::homemovies::service::scan_with(
            &s.pool,
            &s.journal,
            &s.home_movies,
            &actor,
            Some(applied),
        )
        .await
    };
    match ran {
        Ok(report) => Ok(Json(report).into_response()),
        Err(e) => {
            // Refused again: the folder would lose more than the owner confirmed, or another
            // folder of the library is short now.
            if let Some(now) = refusal_of(&s.pool, &id).await?
                && (now.folder != refused.folder || more_than(&now, body.gone))
            {
                return Ok(scan_changed(&kind, &now));
            }
            Err(e)
        }
    }
}

/// The folder of a movie or show library that lost its files did: it is taken as it is, and read
/// again right away.
async fn accept_files(
    s: &AppState,
    caller: &Caller,
    id: &str,
    refused: &ScanRefusal,
) -> AppResult<Response> {
    let mut tx = s.journal.begin(&s.pool).await?;
    if !reading::owner::accept(tx.conn(), id).await? {
        return Ok(super::config::conflict_of(
            "Nothing to apply",
            "The last scan of this library was applied.",
        ));
    }
    tx.append_one(event(
        "library_updated",
        "library",
        id,
        &caller.actor(),
        json!({"folder":refused.folder,"accepted":refused.gone}),
    ))
    .await?;
    tx.commit().await?;
    reading::ask(&s.pool).await;
    Ok(Json(ScanReport {
        folder: "library_files".into(),
        found: refused.found,
        removed: refused.gone,
        ..ScanReport::default()
    })
    .into_response())
}

/// The short listing a library's last scan refused, if it did.
async fn refusal_of(pool: &sqlx::PgPool, id: &str) -> AppResult<Option<ScanRefusal>> {
    Ok(library_folders::scans(pool)
        .await?
        .into_iter()
        .find(|r| r.library_id == id)
        .and_then(|r| r.refusal()))
}

/// Whether a refused folder loses more rows than the owner confirmed.
fn more_than(refused: &ScanRefusal, confirmed: u64) -> bool {
    u64::try_from(refused.gone).unwrap_or(0) > confirmed
}

/// The answer to an Apply scan that no longer matches the refusal: what the folder would lose
/// now. The owner reviews it again.
fn scan_changed(kind: &str, refused: &ScanRefusal) -> Response {
    let what = match kind {
        "music" => format!(
            "{} would be removed.",
            units::counted(refused.gone, "album", "albums")
        ),
        "movie" | "show" => format!(
            "{} would be removed.",
            units::counted(refused.gone, "file", "files")
        ),
        _ => format!(
            "{} would be marked missing.",
            units::counted(refused.gone, "recording", "recordings")
        ),
    };
    super::config::conflict_of("Scan changed", &what)
}

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in=Query)]
pub(super) struct Revision {
    revision: i64,
}
/// Archive a library. Its Native monitoring choices and the files Singularr found in its folders
/// hold nothing from then on: the titles only they held are set aside and leave the catalog in the
/// same transaction (`title_removed` with
/// `source: "monitoring"` and `archived`), and the choices stay with the archived library.
/// `POST /libraries/{id}/restore` brings all of it back.
#[utoipa::path(delete,path="/api/v1/libraries/{id}",tag="catalog",params(("id"=String,Path),Revision),responses((status=204,description="Archived"),(status=409,description="Library changed")))]
pub(super) async fn archive_library(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
    ApiQuery(q): ApiQuery<Revision>,
) -> AppResult<Response> {
    let mut tx = s.journal.begin(&s.pool).await?;
    // A media server's pass and a change of monitoring wait: what holds a title changes here.
    crate::catalog::store::lock_inventory(tx.conn()).await?;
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
    let actor = caller.actor();
    tx.append_one(event(
        "library_archived",
        "library",
        &id,
        &actor,
        json!({"revision":rec.revision}),
    ))
    .await?;
    let held = crate::catalog::store::titles_in_library(tx.conn(), &id).await?;
    crate::catalog::shelf::release(tx.conn(), &id, &held).await?;
    crate::catalog::shelf::shelve(tx.conn(), &id, &held).await?;
    let gone = crate::catalog::store::remove_unheld_titles(tx.conn(), &held).await?;
    for chunk in gone.chunks(300) {
        let events = chunk
            .iter()
            .map(|t| super::monitoring::title_left(t, &rec, &actor, true))
            .collect();
        tx.append(events).await?;
    }
    tx.commit().await?;
    read_folders(&s.pool, &rec.definition.kind).await;
    Ok(StatusCode::NO_CONTENT.into_response())
}
