//! A bounded read of one Native library. No client-supplied paths or provider calls.
use super::{ApiQuery, AppError, AppResult, AppState, ProblemDoc, subtitles};
use crate::import::subtitles::{LibrarySubtitle, beside_videos};
use crate::metadata::record::SidecarScan;
use axum::{
    Json,
    extract::State,
    http::header,
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use singularr_sdk::kinds::SubtitleTrack;
use utoipa::{IntoParams, ToSchema};

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in=Query)]
pub(super) struct SubtitleQuery {
    library: Option<String>,
    page: Option<u32>,
    q: Option<String>,
    /// Exact catalog copy in the selected library.
    copy: Option<i64>,
    /// Identity of the version seen when the link was created.
    stamp: Option<String>,
}

#[derive(Serialize, ToSchema, sqlx::FromRow)]
struct SubtitleSection {
    id: String,
    name: String,
    kind: String,
    linked: bool,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct SubtitleVideo {
    copy: String,
    stamp: String,
    title: String,
    tmdb: Option<i64>,
    file: String,
    edition: Option<String>,
    season: Option<i32>,
    episodes: Vec<i32>,
    size: i64,
    /// Plex explicitly confirmed the complete version on its last pass.
    readable: bool,
    /// None is unknown. An empty vector is an explicit server report.
    server: Option<Vec<SubtitleTrack>>,
    /// Absent without an assigned root. Missing tracks indicate an unverifiable scan.
    folder: Option<SidecarScan>,
    /// The subtitles Singularr wrote beside it, or is about to write or remove.
    written: Vec<LibrarySubtitle>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct SubtitleInventory {
    libraries: Vec<SubtitleSection>,
    library: Option<String>,
    page: u32,
    more: bool,
    files: Vec<SubtitleVideo>,
}

#[derive(sqlx::FromRow)]
struct CopyRow {
    id: i64,
    stamp: String,
    title: String,
    tmdb_id: Option<i64>,
    relative_path: String,
    edition: Option<String>,
    season_number: Option<i32>,
    episode_numbers: Vec<i32>,
    size_bytes: i64,
    readable: bool,
    media_info: Option<serde_json::Value>,
}

fn displayable(s: &str) -> bool {
    !s.trim().is_empty()
        && s.len() <= 512
        && !s.contains(['/', '\\', '?', '@'])
        && !s.contains(char::is_control)
        && crate::core::safe_label(s)
}

#[utoipa::path(get,path="/api/v1/library/subtitles",tag="library",params(SubtitleQuery),
responses((status=200,body=SubtitleInventory),(status=400,body=ProblemDoc),(status=403,body=ProblemDoc),(status=404,body=ProblemDoc)))]
pub(super) async fn inventory(
    State(state): State<AppState>,
    ApiQuery(filter): ApiQuery<SubtitleQuery>,
) -> AppResult<Response> {
    let page = filter.page.unwrap_or(1);
    let query = filter.q.as_deref().unwrap_or("").trim();
    if !(1..=1000000).contains(&page)
        || query.len() > 200
        || filter.copy.is_some() != filter.stamp.is_some()
        || filter
            .stamp
            .as_ref()
            .is_some_and(|s| s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()))
        || filter
            .copy
            .is_some_and(|n| n <= 0 || page != 1 || !query.is_empty() || filter.library.is_none())
    {
        return Err(AppError::bad_request(
            "Choose a library and one file, or a page of results.",
        ));
    }
    let mut libraries:Vec<SubtitleSection>=sqlx::query_as(
        "SELECT d.id,coalesce(nullif(d.definition->'choices'->>'displayName',''),d.id) AS name,
           d.definition->>'kind' AS kind, EXISTS (SELECT FROM defined_plex_sections p WHERE p.id=d.id) AS linked
         FROM defined_libraries d WHERE NOT archived AND d.definition->'choices'->>'mode'='native'
           AND d.definition->>'kind' IN ('movie','show') ORDER BY name,d.id"
    ).fetch_all(&state.pool).await?;
    for l in &mut libraries {
        if !displayable(&l.name) {
            l.name = "Unnamed library".into();
        }
    }
    let selected = match filter.library.as_deref() {
        Some(id) => Some(libraries.iter().find(|r| r.id == id).ok_or_else(|| {
            AppError::not_found("Choose an active Native movie or series library.")
        })?),
        None => libraries
            .iter()
            .find(|l| l.linked)
            .or_else(|| libraries.first()),
    };
    let mut files = Vec::new();
    let mut more = false;
    if let Some(library) = selected.filter(|l| l.linked) {
        let mut rows: Vec<CopyRow> = sqlx::query_as(
            "SELECT c.id,t.title,t.tmdb_id,c.relative_path,
                   encode(sha256(convert_to(jsonb_build_array(d.id,d.revision,c.id,c.library_id,c.title_id,t.tmdb_id,
                     c.engine,c.engine_title_id,c.engine_file_id,c.season_number,c.episode_numbers,c.relative_path,
                     c.size_bytes,c.edition_key,c.edition_label,c.arr_edition,c.facts_hash,extract(epoch FROM c.first_seen_at))::text,'UTF8')),'hex') AS stamp,
                   coalesce(nullif(c.arr_edition,''),c.edition_label) AS edition,
                   c.season_number,c.episode_numbers,c.size_bytes,c.media_info,
                   EXISTS (SELECT 1 FROM title_server ts WHERE ts.server=c.engine AND ts.library_id=c.library_id
                             AND ts.title_id=c.title_id AND ts.rating_key=c.engine_title_id::text
                             AND CASE WHEN t.kind='movie' THEN c.engine_file_id=ANY(ts.readable_movie_parts)
                                      ELSE c.engine_file_id=ANY(ts.readable_episode_parts) END) AS readable
             FROM defined_plex_sections p JOIN defined_libraries d ON d.id=p.id
             JOIN copies c ON c.library_id=p.library AND c.engine=p.source
             JOIN titles t ON t.id=c.title_id AND t.kind=p.kind
            WHERE p.id=$1 AND p.kind=$2 AND d.definition->'choices'->>'mode'='native'
              AND ($3::bigint IS NULL OR c.id=$3)
              AND ($4='' OR strpos(lower(t.title),lower($4))>0)
            ORDER BY t.sort_title,t.id,c.season_number,c.episode_numbers,c.id LIMIT 26 OFFSET $5",
        )
        .bind(&library.id)
        .bind(&library.kind)
        .bind(filter.copy)
        .bind(query)
        .bind(i64::from(page - 1) * 25)
        .fetch_all(&state.pool)
        .await?;
        if let Some(expected) = filter.stamp.as_ref()
            && !matches!(rows.as_slice(), [row] if &row.stamp==expected)
        {
            return Err(AppError::not_found(
                "This copy has changed. Reopen the library.",
            ));
        }
        more = rows.len() > 25;
        rows.truncate(25);
        let storage = &state.config.native_storage;
        let root = if library.kind == "movie" {
            &storage.movies
        } else {
            &storage.shows
        };
        let scans = if let Some(root) = root {
            let videos = rows
                .iter()
                .filter_map(|row| {
                    Some(subtitles::Video {
                        path: super::server_path(&row.relative_path)?,
                        size: row.size_bytes,
                        print: None,
                    })
                })
                .collect();
            subtitles::inspect(root, videos).await
        } else {
            Default::default()
        };
        let videos: Vec<String> = rows
            .iter()
            .filter_map(|row| super::server_path(&row.relative_path))
            .collect();
        let mut written = beside_videos(&state.pool, &videos).await?;
        for row in rows {
            let path = super::server_path(&row.relative_path);
            let mut written = path
                .as_ref()
                .and_then(|key| written.remove(key))
                .unwrap_or_default();
            for s in &mut written {
                for name in [&mut s.name, &mut s.origin] {
                    if !displayable(name) {
                        *name = "File name unavailable".into();
                    }
                }
            }
            let folder = root.as_ref().map(|_| {
                path.as_ref()
                    .and_then(|key| scans.get(key))
                    .cloned()
                    .unwrap_or(SidecarScan { tracks: None })
            });
            files.push(SubtitleVideo {
                copy: row.id.to_string(),
                stamp: row.stamp,
                title: if displayable(&row.title) {
                    row.title
                } else {
                    "Title unavailable".into()
                },
                tmdb: row.tmdb_id,
                file: Some(super::file_name(&row.relative_path))
                    .filter(|s| displayable(s))
                    .unwrap_or_else(|| "File name unavailable".into()),
                edition: row.edition.filter(|s| displayable(s)),
                season: row.season_number,
                episodes: row.episode_numbers,
                size: row.size_bytes,
                readable: row.readable,
                server: super::file_media(row.media_info.as_ref())
                    .subtitle_tracks
                    .filter(|tracks| {
                        tracks.iter().all(|t| {
                            t.language
                                .iter()
                                .chain(t.codec.iter())
                                .all(|s| s.len() <= 64 && displayable(s))
                        })
                    }),
                folder,
                written,
            });
        }
    }
    if filter.copy.is_some() && files.len() != 1 {
        return Err(AppError::not_found(
            "This copy is no longer listed in that library.",
        ));
    }
    let library = selected.map(|l| l.id.clone());
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(SubtitleInventory {
            libraries,
            library,
            page,
            more,
            files,
        }),
    )
        .into_response())
}
