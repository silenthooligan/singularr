//! The routes behind the pages the owner manages with, each in the shape of the web client's
//! sample file for it (`web/data/<name>.json`): the workspace record, the library tables,
//! Activity, Requests, the calendar and Home. `routes::router` merges them with one line and
//! `routes::openapi` merges their document.
//!
//! Every route needs a caller with `read` (the layer in `routes::router`) and only reads: the
//! database, and what only the managers know (their calendar, history and wanted lists) with
//! GET through the engine ports, kept a short time in [`PageCache`].

mod activity;
mod browse;
mod cache;
mod calendar;
pub(in crate::api) mod cards;
mod compared;
mod history;
mod home;
mod inbox;
pub(in crate::api) mod labels;
mod library;
mod managers;
pub mod model;
mod own;
mod projection;
mod requests;
mod workspace;
pub use projection::spawn_movie_browse;

pub use cache::{PARTIAL_KEEP, PageCache};

use super::routes::ApiQuery;
use super::state::AppState;
use crate::catalog::model::TitleKind;
use crate::core::auth::Caller;
use crate::core::error::AppError;
use crate::core::model::{Area, Need};
use crate::core::schema::ProblemDoc;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Extension, Json, Router};
use model::{
    Activity, Calendar, Compared, HistoryPage, Home, LibraryTable, RequestsPage, Workspace,
};
use sha2::{Digest, Sha256};
use utoipa::OpenApi;

type ApiResult<T> = Result<Json<T>, AppError>;

/// The workspace record every page starts from: the name, the caller, the media server's
/// sections with what they hold, the integrations, the sidebar's counts, the server, the
/// portal, Sign out, what needs attention, and the profiles.
#[utoipa::path(get, path = "/api/v1/workspace", tag = "pages",
    responses((status = 200, body = Workspace), (status = 401, body = ProblemDoc)))]
async fn workspace_route(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> ApiResult<Workspace> {
    Ok(Json(workspace::workspace(&state, &caller).await?))
}

/// A library table, built at most every 30 seconds, with its tag. A client that sends the tag
/// back (`If-None-Match`) and still has it gets 304.
async fn library_answer(
    state: &AppState,
    headers: &HeaderMap,
    kind: TitleKind,
    query: MoviesQuery,
) -> Result<Response, AppError> {
    let slot = match kind {
        TitleKind::Movie if query.posters && query.first_page => &state.pages.movie_poster_window,
        TitleKind::Movie if query.posters => &state.pages.movie_posters,
        TitleKind::Movie => &state.pages.movies,
        TitleKind::Show => &state.pages.shows,
    };
    let built = slot
        .get(|| async {
            let table = if query.posters {
                library::poster_index(&state.pool, kind, query.first_page).await?
            } else {
                library::table(&state.pool, kind, &state.policy.current().policy, None).await?
            };
            let body = serde_json::to_vec(&table)
                .map_err(|e| AppError::Internal(format!("the table could not be written: {e}")))?;
            let digest = Sha256::digest(&body);
            let etag = format!("\"{}\"", hex::encode(&digest[..12]));
            Ok::<_, AppError>((cache::Built { body, etag }, cache::LIBRARY_KEEP))
        })
        .await?;
    let etag = HeaderValue::from_str(&built.etag)
        .map_err(|e| AppError::Internal(format!("the tag could not be sent: {e}")))?;
    let cache_control = HeaderValue::from_static("private, max-age=30");
    let fresh = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(',').any(|t| t.trim() == built.etag));
    if fresh {
        return Ok((
            StatusCode::NOT_MODIFIED,
            [(header::ETAG, etag), (header::CACHE_CONTROL, cache_control)],
        )
            .into_response());
    }
    Ok((
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            ),
            (header::ETAG, etag),
            (header::CACHE_CONTROL, cache_control),
        ],
        built.body.clone(),
    )
        .into_response())
}

#[derive(Default, serde::Deserialize)]
struct MoviesQuery {
    #[serde(default)]
    posters: bool,
    #[serde(default, rename = "firstPage")]
    first_page: bool,
}

/// Every movie as one row of `{columns, rows}`: facts, state, profile, the lead file's
/// quality, editions, files, size, score, plays. Cacheable: `ETag` and 30 seconds.
#[utoipa::path(get, path = "/api/v1/library/movies", tag = "pages",
    params(("posters" = Option<bool>, Query, description = "Return just title identity and cover art for browsing."),
           ("firstPage" = Option<bool>, Query, description = "With posters=true, return the first 24 movie posters in display order and the total movie count.")),
    responses((status = 200, body = LibraryTable), (status = 304, description = "The tag sent is current"), (status = 401, body = ProblemDoc)))]
async fn library_movies(
    State(state): State<AppState>,
    ApiQuery(query): ApiQuery<MoviesQuery>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    library_answer(&state, &headers, TitleKind::Movie, query).await
}

/// A page from the movie browse index, with counts for the library, saved views and filters.
#[utoipa::path(get, path = "/api/v1/library/movies/browse", tag = "pages", params(browse::BrowseQuery),
    responses((status = 200, body = browse::MovieBrowse), (status = 400, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn browse_movies(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiQuery(query): ApiQuery<browse::BrowseQuery>,
) -> Result<impl IntoResponse, AppError> {
    // Only decorate the returned page. The cached base page is shared.
    let mut page = browse::answer(&state, query, caller.allows(Need::read(Area::Acquire))).await?;
    super::metadata::title_art::posters(
        &state,
        &caller,
        TitleKind::Movie,
        &mut page.columns,
        &mut page.rows,
    )
    .await;
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(page)))
}

/// One page of the show library with counts for the entire chosen library.
/// With `select=ids`, return every matching local ID and omit rows and facet counts.
#[utoipa::path(get, path = "/api/v1/library/shows/browse", tag = "pages", params(browse::BrowseQuery),
    responses((status = 200, body = browse::shows::ShowBrowse), (status = 400, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn browse_shows(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiQuery(query): ApiQuery<browse::BrowseQuery>,
) -> Result<impl IntoResponse, AppError> {
    let mut page =
        browse::shows::answer(&state, query, caller.allows(Need::read(Area::Acquire))).await?;
    super::metadata::title_art::posters(
        &state,
        &caller,
        TitleKind::Show,
        &mut page.columns,
        &mut page.rows,
    )
    .await;
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(page)))
}

/// Resolve section membership and Native choices on every scoped request, including ID reads.
async fn show_scope(state: &AppState, id: &str, acquire: bool) -> Result<Vec<i64>, AppError> {
    Ok(sqlx::query_scalar(
        "SELECT title_id FROM defined_plex_titles WHERE id=$1
            UNION SELECT t.title_id FROM title_server t JOIN linkable_plex_sections s
              ON s.library=t.library_id AND s.source=t.server
            WHERE s.library=$1 AND s.kind='show'
            UNION SELECT t.id FROM native_monitoring m
              JOIN titles t ON t.kind=m.kind AND t.tmdb_id=m.tmdb_id
              JOIN defined_libraries d ON d.id=m.library_id AND NOT d.archived
               AND d.definition->'choices'->>'mode'='native'
            WHERE $2 AND m.library_id=$1 AND m.kind='show'",
    )
    .bind(id)
    .bind(acquire)
    .fetch_all(&state.pool)
    .await?)
}

#[derive(serde::Deserialize)]
struct ShowLibraryQuery {
    library: Option<String>,
}

/// Every show as one row of `{columns, rows}`: facts, status, seasons, episodes and what the
/// library has of them, the next airing, state, profile, size, plays. Cacheable: `ETag` and
/// 30 seconds.
#[utoipa::path(get, path = "/api/v1/library/shows", tag = "pages",
    params(("library" = Option<String>, Query, description = "Limit to observed Plex holdings of this library ID.")),
    responses((status = 200, body = LibraryTable), (status = 304, description = "The tag sent is current"), (status = 401, body = ProblemDoc)))]
async fn library_shows(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiQuery(query): ApiQuery<ShowLibraryQuery>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    if let Some(id) = query.library {
        // A scoped read never reuses the global show-table cache or falls back to a display name.
        // What the library's section holds, and the shows an active Native library has a
        // choice for (`native_monitoring`), held or not.
        let ids = show_scope(&state, &id, caller.allows(Need::read(Area::Acquire))).await?;
        let table = library::table(
            &state.pool,
            TitleKind::Show,
            &state.policy.current().policy,
            Some(&ids),
        )
        .await?;
        return Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(table)).into_response());
    }
    library_answer(&state, &headers, TitleKind::Show, MoviesQuery::default()).await
}

#[derive(serde::Deserialize)]
struct QueueQuery {
    ids: Option<String>,
}

/// Activity's queue: every download that moves, waits for something or failed, with the managers'
/// queue facts, the release's score and trace in the title's profile, and the journal's timeline.
/// A download leaves it once its import is over, also while it seeds (`GET
/// /api/v1/activity/history` has it then); asked for by its id, it is answered as well. Each row
/// says whether it is a movie or a show. The managers are not asked for a history or a wanted list.
/// (Activity's record is three addresses, none ending in `/activity`: EasyPrivacy blocks a
/// first-party request whose address ends there.)
#[utoipa::path(get, path = "/api/v1/activity/queue", tag = "pages",
    params(("ids" = Option<String>, Query, description = "Up to 32 comma-separated queue row IDs such as q-abc.")),
    responses((status = 200, description = "`{queue}`", body = Activity), (status = 400, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn activity_queue(
    State(state): State<AppState>,
    ApiQuery(query): ApiQuery<QueueQuery>,
) -> ApiResult<Activity> {
    if let Some(ids) = query.ids {
        let mut hashes = Vec::new();
        for id in ids.split(',') {
            let hash = id
                .strip_prefix("q-")
                .filter(|s| !s.is_empty() && s.len() <= 200 && !s.chars().any(char::is_control));
            let Some(hash) = hash else {
                return Err(AppError::bad_request("Invalid queue row ID"));
            };
            if hashes.len() == 32 {
                return Err(AppError::bad_request("Choose at most 32 queue rows"));
            }
            hashes.push(hash.to_ascii_uppercase());
        }
        return Ok(Json(activity::selected_queue(&state, &hashes).await?));
    }
    Ok(Json(
        activity::activity(&state, activity::Parts::QUEUE).await?,
    ))
}

/// What happened to the libraries, newest first: what Singularr did, what others did in the folders
/// of the libraries it manages, and the managers' history, an upgrade as one row. `next` asks for
/// the page after, as `before` with the same filters.
#[utoipa::path(get, path = "/api/v1/activity/history", tag = "pages",
    params(history::HistoryQuery),
    responses((status = 200, body = HistoryPage), (status = 400, body = ProblemDoc),
        (status = 401, body = ProblemDoc)))]
async fn activity_history(
    State(state): State<AppState>,
    ApiQuery(query): ApiQuery<history::HistoryQuery>,
) -> ApiResult<HistoryPage> {
    Ok(Json(history::page(&state, &query).await?))
}

/// Activity's wanted list: the missing titles and episodes of the managers and of the libraries
/// Singularr manages, and those held below the profile's cutoff. Each row says whether it is a movie
/// or a show.
#[utoipa::path(get, path = "/api/v1/activity/wanted", tag = "pages",
    responses((status = 200, description = "`{wanted}`", body = Activity), (status = 401, body = ProblemDoc)))]
async fn activity_wanted(State(state): State<AppState>) -> ApiResult<Activity> {
    Ok(Json(
        activity::activity(&state, activity::Parts::WANTED).await?,
    ))
}

#[derive(serde::Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
#[serde(deny_unknown_fields)]
struct ComparedQuery {
    /// How many days back, 1 to 90. Without it: 30.
    days: Option<i64>,
}

/// What a manager would take beside what Singularr took, for the titles that moved here from it:
/// each movie and episode by the newest grab of either side since it moved. A manager that stays
/// connected with a download client that fetches nothing can so be compared before it goes. Read
/// from what Singularr keeps; no manager is asked.
#[utoipa::path(get, path = "/api/v1/activity/compared", tag = "pages", params(ComparedQuery),
    responses((status = 200, body = Compared), (status = 400, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn activity_compared(
    State(state): State<AppState>,
    ApiQuery(query): ApiQuery<ComparedQuery>,
) -> ApiResult<Compared> {
    let days = query.days.unwrap_or(compared::DAYS);
    if !(1..=compared::MOST_DAYS).contains(&days) {
        return Err(AppError::bad_request("Choose 1 to 90 days."));
    }
    Ok(Json(compared::compared(&state, days).await?))
}

/// Every request, newest first: the title, what was asked (the movie or seasons), the target,
/// who asked, the status in the client's words, the season gate, the downloads; and the people
/// who ask.
#[utoipa::path(get, path = "/api/v1/requests", tag = "pages",
    params(inbox::InboxQuery),
    responses((status = 200, body = RequestsPage), (status = 400, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn requests_route(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiQuery(query): ApiQuery<inbox::InboxQuery>,
) -> Result<Response, AppError> {
    let episodes_visible =
        super::gates::decide(&caller, "get", Some("/requests/intents/{id}/episode")).is_ok();
    let response = match (query.view.as_deref(), query.person.as_deref()) {
        (Some("window"), _) => Ok(Json(inbox::page(&state, episodes_visible, query).await?)),
        (None, None) => Ok(Json(requests::requests(&state, true).await?)),
        (Some("inbox"), None) => Ok(Json(requests::requests(&state, false).await?)),
        (Some("people"), who) => {
            let person = who
                .map(|id| {
                    id.strip_prefix("u-")
                        .and_then(|n| n.parse::<i64>().ok())
                        .filter(|n| *n > 0)
                        .ok_or_else(|| AppError::bad_request("Invalid requester ID"))
                })
                .transpose()?;
            Ok(Json(
                requests::directory(&state, person, episodes_visible).await?,
            ))
        }
        _ => Err(AppError::bad_request(
            "Choose window, inbox or people for the request view",
        )),
    }?;
    Ok(([(header::CACHE_CONTROL, "private, no-store")], response).into_response())
}

/// Episodes airing and movies releasing between two days, from the managers' calendars, each
/// with its state. Without days: the Monday of last week and four weeks on.
#[utoipa::path(get, path = "/api/v1/calendar", tag = "pages", params(calendar::CalendarQuery),
    responses((status = 200, body = Calendar), (status = 400, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn calendar_route(
    State(state): State<AppState>,
    ApiQuery(q): ApiQuery<calendar::CalendarQuery>,
) -> ApiResult<Calendar> {
    Ok(Json(calendar::calendar(&state, &q).await?))
}

/// The state of the server on one page: the counts, what needs attention, what was added
/// (movies and episodes apart), the next seven days, the queue by kind, the requests waiting
/// and what plays now. Who watches and on which player is the `stats` grant's: a key without
/// it reads what plays without them.
#[utoipa::path(get, path = "/api/v1/home", tag = "pages",
    responses((status = 200, body = Home), (status = 401, body = ProblemDoc)))]
async fn home_route(State(state): State<AppState>, caller: Caller) -> ApiResult<Home> {
    let mut home = home::home(&state, &caller).await?;
    if !caller.allows(Need::read(Area::Stats)) {
        for playing in &mut home.now_playing {
            playing.user = None;
            playing.player = None;
        }
    }
    Ok(Json(home))
}

/// The page routes, relative to `/api/v1`.
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/workspace", get(workspace_route))
        .route("/library/movies", get(library_movies))
        .route("/library/movies/browse", get(browse_movies))
        .route("/library/shows", get(library_shows))
        .route("/library/shows/browse", get(browse_shows))
        .route("/activity/queue", get(activity_queue))
        .route("/activity/history", get(activity_history))
        .route("/activity/wanted", get(activity_wanted))
        .route("/activity/compared", get(activity_compared))
        .route("/requests", get(requests_route))
        .route("/calendar", get(calendar_route))
        .route("/home", get(home_route))
}

#[derive(OpenApi)]
#[openapi(
    paths(
        workspace_route, library_movies, browse_movies, library_shows, browse_shows, activity_queue, activity_history,
        activity_wanted, activity_compared, requests_route, calendar_route, home_route
    ),
    tags((name = "pages", description = "What the workspace's pages read, in the shapes of the web client's data"))
)]
struct PagesDoc;

/// The page routes' part of the OpenAPI document.
pub fn openapi() -> utoipa::openapi::OpenApi {
    PagesDoc::openapi()
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_openapi_document_lists_the_page_routes() {
        let doc = serde_json::to_value(super::super::routes::openapi()).unwrap();
        let paths = doc["paths"].as_object().unwrap();
        for path in [
            "/api/v1/workspace",
            "/api/v1/library/movies",
            "/api/v1/library/movies/browse",
            "/api/v1/library/shows",
            "/api/v1/library/shows/browse",
            "/api/v1/activity/queue",
            "/api/v1/activity/history",
            "/api/v1/activity/wanted",
            "/api/v1/activity/compared",
            "/api/v1/requests",
            "/api/v1/calendar",
            "/api/v1/home",
        ] {
            assert!(
                paths.get(path).and_then(|p| p.get("get")).is_some(),
                "GET {path} is missing from the OpenAPI document"
            );
        }
        let schemas = doc["components"]["schemas"].as_object().unwrap();
        for name in [
            "Workspace",
            "LibraryTable",
            "MovieBrowse",
            "Activity",
            "QueueRow",
            "HistoryRow",
            "WantedRow",
            "RequestsPage",
            "RequestItem",
            "Calendar",
            "CalendarItem",
            "Home",
            "TitleCard",
        ] {
            assert!(schemas.contains_key(name), "schema {name} is missing");
        }
    }
}
