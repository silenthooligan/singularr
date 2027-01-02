//! What archiving a library does, bringing one back, and the order of the sidebar.
use super::*;
use crate::catalog::{shelf, sidebar, store};

/// The most entries the sidebar takes.
const MOST: usize = 500;

/// What archiving a library would do now.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(in crate::api) struct ArchiveEffect {
    revision: i64,
    name: String,
    kind: String,
    /// Singularr searches and imports for it.
    own: bool,
    /// What the library holds: movies, shows, albums or recordings.
    titles: i64,
    /// Movies and shows nothing else holds: they leave the catalog until the library comes back.
    leaving: i64,
    /// The services that hold some of the movies and shows that stay, by their ids.
    beside: Vec<String>,
    /// Downloads and imports under way for it.
    under_way: i64,
}

/// An archived library, for Settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, sqlx::FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ArchivedLibrary {
    pub id: String,
    pub revision: i64,
    pub name: String,
    pub kind: String,
    /// The quality profile it used, and comes back with while there is such a profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// Titles set aside that come back with it.
    pub titles: i64,
}

pub(in crate::api) async fn archived(
    pool: &sqlx::PgPool,
) -> Result<Vec<ArchivedLibrary>, sqlx::Error> {
    sqlx::query_as(
        "SELECT d.id, d.revision, coalesce(d.definition->'choices'->>'displayName', d.id) AS name,
                d.definition->>'kind' AS kind, d.definition->'choices'->>'profile' AS profile,
                (SELECT count(*) FROM shelved_titles s WHERE s.library_id = d.id) AS titles
         FROM defined_libraries d WHERE d.archived
         ORDER BY lower(d.definition->'choices'->>'displayName'), d.id",
    )
    .fetch_all(pool)
    .await
}

/// What archiving the library does: how many titles leave the catalog, and what is under way.
#[utoipa::path(get, path = "/api/v1/libraries/{id}/archive", tag = "catalog",
    params(("id" = String, Path)),
    responses((status = 200, body = ArchiveEffect), (status = 404, body = ProblemDoc),
        (status = 409, description = "The library is archived already", body = ProblemDoc)))]
pub(in crate::api) async fn archive_effect(
    State(s): State<AppState>,
    ApiPath(id): ApiPath<String>,
) -> AppResult<Response> {
    let mut conn = s.pool.acquire().await?;
    let record = defined::read(&mut conn, &id)
        .await?
        .ok_or_else(|| AppError::not_found("Library definition not found."))?;
    if record.archived {
        return Ok(conflict("This library is archived already."));
    }
    let d = &record.definition;
    let (titles, leaving, beside) = match d.kind.as_str() {
        "music" => {
            let held = crate::music::store::library_totals(&s.pool).await?;
            (held.get(&id).map_or(0, |t| t.albums), 0, Vec::new())
        }
        "homevideo" | "video" => {
            let held = crate::homemovies::store::library_totals(&s.pool).await?;
            (held.get(&id).map_or(0, |(n, _)| *n), 0, Vec::new())
        }
        _ => {
            let chosen = store::titles_chosen_in(&mut conn, &id).await?;
            let leaving = shelf::leaving(&mut conn, &id, &chosen).await?;
            let beside = shelf::managers_of(&mut conn, &chosen).await?;
            (chosen.len() as i64, leaving, beside)
        }
    };
    let under_way = super::super::impact::under_way(&mut conn, &id).await?;
    Ok(Json(ArchiveEffect {
        revision: record.revision,
        name: d.choices.display_name.clone().unwrap_or_default(),
        kind: d.kind.clone(),
        own: d.choices.mode == Mode::Native,
        titles,
        leaving,
        beside,
        under_way,
    })
    .into_response())
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(in crate::api) struct Restore {
    revision: i64,
    /// A quality profile for it, where the one it had is gone.
    #[serde(default)]
    profile: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub(in crate::api) struct Restored {
    library: DefinedLibrary,
    /// Titles that are in the catalog again.
    titles: usize,
}

/// Bring an archived library back with its choices, folders and titles. Refused while another
/// library has its folders or its media server section, or a folder is not there.
#[utoipa::path(post, path = "/api/v1/libraries/{id}/restore", tag = "catalog",
    params(("id" = String, Path)), request_body = Restore,
    responses((status = 200, body = Restored), (status = 400, body = ProblemDoc),
        (status = 404, body = ProblemDoc),
        (status = 409, description = "The library changed, or another one has its section", body = ProblemDoc)))]
pub(in crate::api) async fn restore_library(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
    ApiJson(ask): ApiJson<Restore>,
) -> AppResult<Response> {
    let mut tx = s.journal.begin(&s.pool).await?;
    store::lock_inventory(tx.conn()).await?;
    let current = defined::read(tx.conn(), &id)
        .await?
        .ok_or_else(|| AppError::not_found("Library definition not found."))?;
    if !current.archived || current.revision != ask.revision {
        return Ok(conflict("This library changed. Reload Libraries."));
    }
    let mut d = current.definition;
    if let Some(profile) = ask.profile {
        d.choices.profile = Some(profile.clone());
        for folder in &mut d.destinations {
            folder.profile = None;
        }
    }
    check_folders(tx.conn(), &d, Some(&id)).await?;
    validate(&s, &mut d, &[]).await?;
    let saved = match defined::restore(tx.conn(), &id, current.revision, &d).await {
        Err(e) if link_collision(&e) => {
            return Ok(conflict(
                "Another library uses this media server section now. Unlink it there first.",
            ));
        }
        result => result?,
    };
    let Some(saved) = saved else {
        return Ok(conflict("This library changed. Reload Libraries."));
    };
    let back = shelf::unshelve(tx.conn(), &id).await?;
    let actor = caller.actor();
    tx.append_one(event(
        "library_restored",
        "library",
        &id,
        &actor,
        json!({"revision": saved.revision, "titles": back.len()}),
    ))
    .await?;
    for chunk in back.chunks(300) {
        let events = chunk
            .iter()
            .map(|t| {
                event(
                    "title_added",
                    "title",
                    t.id,
                    &actor,
                    json!({"title_id": t.id, "kind": t.kind, "title": t.title, "tmdb_id": t.tmdb_id,
                        "library": saved.id, "library_name": saved.name(), "source": "monitoring",
                        "restored": true}),
                )
            })
            .collect();
        tx.append(events).await?;
    }
    tx.commit().await?;
    read_folders(&s.pool, &saved.definition.kind).await;
    Ok(Json(Restored {
        library: visible_definition(&caller, saved),
        titles: back.len(),
    })
    .into_response())
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(in crate::api) struct SidebarEntry {
    id: String,
    #[serde(default)]
    hidden: bool,
}

/// The sidebar's libraries, in order.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(in crate::api) struct Sidebar {
    libraries: Vec<SidebarEntry>,
}

/// Save which libraries the sidebar shows, and their order, for every browser. No library changes.
#[utoipa::path(put, path = "/api/v1/libraries/sidebar", tag = "catalog", request_body = Sidebar,
    responses((status = 204, description = "Saved"), (status = 400, body = ProblemDoc),
        (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc)))]
pub(in crate::api) async fn arrange_sidebar(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiJson(ask): ApiJson<Sidebar>,
) -> AppResult<StatusCode> {
    let rows: Vec<(String, bool)> = ask
        .libraries
        .into_iter()
        .map(|l| (l.id, l.hidden))
        .collect();
    let distinct: std::collections::HashSet<&str> =
        rows.iter().map(|(id, _)| id.as_str()).collect();
    if rows.len() > MOST
        || distinct.len() != rows.len()
        || rows.iter().any(|(id, _)| id.is_empty() || id.len() > 200)
    {
        return Err(AppError::bad_request(
            "Name each library of the sidebar once.",
        ));
    }
    let mut tx = s.journal.begin(&s.pool).await?;
    sidebar::save(tx.conn(), &rows).await?;
    tx.append_one(event(
        "sidebar_arranged",
        "library",
        "sidebar",
        &caller.actor(),
        json!({"libraries": rows.len(), "hidden": rows.iter().filter(|(_, h)| *h).count()}),
    ))
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
