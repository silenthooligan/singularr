//! The `/api/v1` routes. Every handler is a few lines over a service function; the web
//! app's server functions call the same service functions.

use super::model::Overview;
use super::state::AppState;
use crate::catalog::model::{
    CopyQuery, CopyView, TitleDetail, TitleEdition, TitleQuery, TitleSummary,
};
use crate::catalog::service as catalog;
use crate::core::error::AppError;
use crate::core::model::{Listing, Page};
use crate::core::schema::ProblemDoc;
use crate::engines::model::{ShadowParseRequest, ShadowParseResponse};
use crate::engines::service::shadow_parse;
use crate::lifecycle::model::{Download, DownloadQuery};
use crate::lifecycle::service as downloads;
use crate::metadata::model::{CompareQuery, CompareResponse, ProviderInfo};
use crate::metadata::service::compare;
use crate::policy::model::{PolicyView, SimulateRequest, SimulateResponse};
use crate::releases::model::{
    CopyVerdict, ParseRequest, ParseResponse, ScoreRequest, ScoreResponse, ShadowQuery,
    ShadowResponse,
};
use crate::releases::service as releases;
use axum::extract::{FromRef, State};
use axum::http::header;
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use singularr_platform::api::PlatformState;
use utoipa::openapi::security::{HttpAuthScheme, HttpBuilder, SecurityScheme};
use utoipa::{Modify, OpenApi};

type ApiResult<T> = Result<Json<T>, AppError>;

// Extractors that answer a malformed request with a problem document: the platform's, at their
// old paths.
pub use crate::core::http::{ApiJson, ApiPath, ApiQuery};

// Handlers ---------------------------------------------------------------------------------------

/// What needs attention: counts, engine state, stuck downloads, orphans, shadow differences.
#[utoipa::path(get, path = "/api/v1/overview", tag = "system",
    responses((status = 200, body = Overview), (status = 401, body = ProblemDoc)))]
async fn overview(State(state): State<AppState>) -> ApiResult<Overview> {
    Ok(Json(state.overview().await?))
}

/// Titles, filtered, sorted and paged. `total` counts every title that matches.
#[utoipa::path(get, path = "/api/v1/titles", tag = "catalog", params(TitleQuery),
    responses((status = 200, body = Page<TitleSummary>), (status = 400, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn titles(
    State(state): State<AppState>,
    ApiQuery(q): ApiQuery<TitleQuery>,
) -> ApiResult<Page<TitleSummary>> {
    let mut page = catalog::titles(&state.pool, &state.lane_slots(), &q).await?;
    super::artwork::catalog_page(&state, &mut page.items).await?;
    Ok(Json(page))
}

/// One title with its copies, verdicts, protections, what each engine says about it, and
/// the lanes in which it holds nothing.
#[utoipa::path(get, path = "/api/v1/titles/{id}", tag = "catalog", params(("id" = i64, Path, description = "The title's id")),
    responses((status = 200, body = TitleDetail), (status = 404, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn title(State(state): State<AppState>, ApiPath(id): ApiPath<i64>) -> ApiResult<TitleDetail> {
    Ok(Json(
        catalog::title(&state.pool, &state.lane_slots(), id).await?,
    ))
}

/// A title's copies in every library, paged.
#[utoipa::path(get, path = "/api/v1/titles/{id}/copies", tag = "catalog",
    params(("id" = i64, Path, description = "The title's id"), CopyQuery),
    responses((status = 200, body = Page<CopyView>), (status = 404, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn title_copies(
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
    ApiQuery(q): ApiQuery<CopyQuery>,
) -> ApiResult<Page<CopyView>> {
    Ok(Json(catalog::title_copies(&state.pool, id, &q).await?))
}

/// A title's editions: each with its label, whether it is wanted, whether a library plays it
/// first, and the files that hold it (copies, and files in its folders no engine tracks).
/// Movies only in stage 1; a show answers an empty list.
#[utoipa::path(get, path = "/api/v1/titles/{id}/editions", tag = "catalog", params(("id" = i64, Path, description = "The title's id")),
    responses((status = 200, body = Listing<TitleEdition>), (status = 404, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn title_editions(
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
) -> ApiResult<Listing<TitleEdition>> {
    if catalog::title_kind(&state.pool, id).await? == "movie" {
        crate::catalog::edition_tags::refresh(
            &state.pool,
            id,
            &state.config.movie_folders.roots,
            &state.policy.current(),
            &state.config.editions_path,
        )
        .await?;
    }
    Ok(Json(Listing::new(
        catalog::title_editions(&state.pool, id).await?,
    )))
}

/// The score trace of a held file: every rule that scored, with its evidence.
#[utoipa::path(get, path = "/api/v1/copies/{id}/verdict", tag = "catalog", params(("id" = i64, Path, description = "The copy's id")),
    responses((status = 200, body = CopyVerdict), (status = 404, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn copy_verdict(
    State(state): State<AppState>,
    ApiPath(id): ApiPath<i64>,
) -> ApiResult<CopyVerdict> {
    Ok(Json(releases::copy_verdict(
        catalog::copy(&state.pool, id).await?,
    )))
}

/// Read a release name into fields, with the token behind each field.
#[utoipa::path(post, path = "/api/v1/releases/parse", tag = "releases", request_body = ParseRequest,
    responses((status = 200, body = ParseResponse), (status = 400, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn releases_parse(ApiJson(req): ApiJson<ParseRequest>) -> ApiResult<ParseResponse> {
    Ok(Json(releases::parse(&req)?))
}

/// Score a release name in a lane, and decide whether it would replace a held copy.
#[utoipa::path(post, path = "/api/v1/releases/score", tag = "releases", request_body = ScoreRequest,
    responses((status = 200, body = ScoreResponse), (status = 400, body = ProblemDoc), (status = 404, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn releases_score(
    State(state): State<AppState>,
    ApiJson(req): ApiJson<ScoreRequest>,
) -> ApiResult<ScoreResponse> {
    Ok(Json(
        releases::score(&state.pool, &state.policy.current(), &req).await?,
    ))
}

/// Copies where Singularr's parse or score differs from what the arr recorded, with counts
/// per kind of difference.
#[utoipa::path(get, path = "/api/v1/releases/shadow", tag = "releases", params(ShadowQuery),
    responses((status = 200, body = ShadowResponse), (status = 400, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn releases_shadow(
    State(state): State<AppState>,
    ApiQuery(q): ApiQuery<ShadowQuery>,
) -> ApiResult<ShadowResponse> {
    Ok(Json(
        releases::shadow(&state.pool, &state.engines.arr_ids(), &q).await?,
    ))
}

/// Ask an arr's own parser about a name (a GET to the arr) and put its reading next to
/// Singularr's.
#[utoipa::path(post, path = "/api/v1/releases/shadow/parse", tag = "releases", request_body = ShadowParseRequest,
    responses((status = 200, body = ShadowParseResponse), (status = 400, body = ProblemDoc), (status = 502, description = "The arr did not answer", body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn releases_shadow_parse(
    State(state): State<AppState>,
    ApiJson(req): ApiJson<ShadowParseRequest>,
) -> ApiResult<ShadowParseResponse> {
    Ok(Json(
        shadow_parse(&state.engines, &state.policy.current(), &req).await?,
    ))
}

/// Every download in the client, its owner, its state and why it is stuck.
#[utoipa::path(get, path = "/api/v1/downloads", tag = "downloads", params(DownloadQuery),
    responses((status = 200, body = Page<Download>), (status = 401, body = ProblemDoc)))]
async fn downloads_list(
    State(state): State<AppState>,
    ApiQuery(q): ApiQuery<DownloadQuery>,
) -> ApiResult<Page<Download>> {
    Ok(Json(downloads::downloads(&state.pool, &q).await?))
}

/// Downloads no engine owns, and queue items with no title behind them.
#[utoipa::path(get, path = "/api/v1/downloads/orphans", tag = "downloads", params(DownloadQuery),
    responses((status = 200, body = Page<Download>), (status = 401, body = ProblemDoc)))]
async fn downloads_orphans(
    State(state): State<AppState>,
    ApiQuery(q): ApiQuery<DownloadQuery>,
) -> ApiResult<Page<Download>> {
    Ok(Json(downloads::orphans(&state.pool, &q).await?))
}

/// The active policy as data, with its hash and when it was loaded.
#[utoipa::path(get, path = "/api/v1/policy", tag = "policy",
    responses((status = 200, body = PolicyView), (status = 401, body = ProblemDoc)))]
async fn policy(State(state): State<AppState>) -> Json<PolicyView> {
    Json(state.policy.current().view())
}

/// Score every stored copy with a proposed policy and report what would change. Nothing
/// is stored.
#[utoipa::path(post, path = "/api/v1/policy/simulate", tag = "policy", request_body = SimulateRequest,
    responses((status = 200, body = SimulateResponse), (status = 400, description = "The proposed policy is not valid", body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn policy_simulate(
    State(state): State<AppState>,
    ApiJson(req): ApiJson<SimulateRequest>,
) -> ApiResult<SimulateResponse> {
    Ok(Json(
        releases::simulate(&state.pool, &state.policy.current(), &req).await?,
    ))
}

/// The metadata providers and whether each is configured.
#[utoipa::path(get, path = "/api/v1/metadata/providers", tag = "metadata",
    responses((status = 200, body = Listing<ProviderInfo>), (status = 401, body = ProblemDoc)))]
async fn metadata_providers(State(state): State<AppState>) -> Json<Listing<ProviderInfo>> {
    Json(Listing::new(state.metadata.list()))
}

/// One title as each provider has it: title, year, and per season the episode count and
/// first air date.
#[utoipa::path(get, path = "/api/v1/metadata/compare", tag = "metadata", params(CompareQuery),
    responses((status = 200, body = CompareResponse), (status = 400, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn metadata_compare(
    State(state): State<AppState>,
    ApiQuery(q): ApiQuery<CompareQuery>,
) -> ApiResult<CompareResponse> {
    Ok(Json(compare(&state.metadata, &q).await?))
}

/// This document.
#[utoipa::path(get, path = "/api/v1/openapi.json", tag = "system",
    responses((status = 200, description = "The OpenAPI 3.1 description of this API", body = Object), (status = 401, body = ProblemDoc)))]
async fn openapi_json() -> Response {
    (
        [(header::CONTENT_TYPE, "application/json")],
        openapi().to_json().unwrap_or_else(|_| "{}".to_string()),
    )
        .into_response()
}

struct KeyScheme;

impl Modify for KeyScheme {
    fn modify(&self, doc: &mut utoipa::openapi::OpenApi) {
        let components = doc.components.get_or_insert_with(Default::default);
        components.add_security_scheme(
            "api_key",
            SecurityScheme::Http(
                HttpBuilder::new()
                    .scheme(HttpAuthScheme::Bearer)
                    .bearer_format("mq_<key>")
                    .description(Some(
                        "An API key made by the owner in Settings, API, sent as \
                         `Authorization: Bearer mq_...`. A key reads; its grants say what more it \
                         may do. A browser session through the edge needs no key.",
                    ))
                    .build(),
            ),
        );
    }
}

#[derive(OpenApi)]
#[openapi(
    info(
        title = "Singularr API",
        description = "Singularr, a media manager for a media server (Plex, Jellyfin or Emby). It reads the configured integrations (the media servers, Radarr, Sonarr, the download clients, Seerr, the processing services), builds one catalog, scores every file with the policy in force, and reports. It acts on an integration only where the owner allows it (`access`): an action at read is sent by nobody. A key reads; what more it may do is its grants, chosen when the owner makes it: areas (`acquire`, `processing`, `library`, `settings`, `stats`, or `all`), each whole or narrowed to listed actions. Each operation's description names its grant. Errors are RFC 9457 problem documents. Lists take `page` and `per_page` (at most 200)."
    ),
    paths(
        overview, titles, title, title_copies, title_editions,
        copy_verdict,
        releases_parse, releases_score, releases_shadow, releases_shadow_parse,
        downloads_list, downloads_orphans, policy, policy_simulate, metadata_providers,
        metadata_compare, openapi_json
    ),
    components(schemas(
        crate::core::schema::ParsedReleaseDoc,
        crate::core::schema::ParseNoteDoc,
        crate::core::schema::VerdictDoc,
        crate::core::schema::TraceItemDoc,
        crate::core::schema::DecisionDoc,
        ProblemDoc
    )),
    security(("api_key" = [])),
    modifiers(&KeyScheme),
    tags(
        (name = "system", description = "Health, the integrations, the caller, the overview"),
        (name = "catalog", description = "Libraries, titles and copies"),
        (name = "releases", description = "Parse, score, decide, and the shadow comparison with the arrs"),
        (name = "downloads", description = "Downloads, their owners, stuck ones and orphans"),
        (name = "policy", description = "The rules in force, and simulation of a proposed policy"),
        (name = "metadata", description = "Rich title, season, person and collection records, browse lists and search, from TMDB through the cache; the metadata providers compared"),
        (name = "journal", description = "Every change, as history and as a live stream"),
        (name = "keys", description = "API keys and their grants: the owner's alone"),
        (name = "sign-in", description = "The owner's built-in sign-in: the first owner, sessions, the password and the second factor")
    )
)]
struct ApiDoc;

pub fn openapi() -> utoipa::openapi::OpenApi {
    let mut doc = ApiDoc::openapi()
        .merge_from(singularr_platform::api::openapi())
        .merge_from(super::sections::openapi())
        .merge_from(super::episode_requests::openapi())
        .merge_from(super::native_requests::openapi())
        .merge_from(super::portal_viewers::openapi())
        .merge_from(super::request_transfer::openapi())
        .merge_from(super::request_letters::openapi())
        .merge_from(super::request_updates::openapi())
        .merge_from(super::storage::openapi())
        .merge_from(super::metadata::openapi())
        .merge_from(super::server::openapi())
        .merge_from(super::config::openapi())
        .merge_from(super::impact::openapi())
        .merge_from(super::setup::openapi())
        .merge_from(super::connection::openapi())
        .merge_from(super::manager_connection::openapi())
        .merge_from(super::service_connection::openapi())
        .merge_from(super::manager_folders::openapi())
        .merge_from(super::takeover::openapi())
        .merge_from(super::rules::openapi())
        .merge_from(super::journal::openapi())
        .merge_from(super::pages::openapi())
        .merge_from(super::search::openapi())
        .merge_from(super::demand::openapi())
        .merge_from(super::processing::openapi())
        .merge_from(super::notifications::openapi())
        .merge_from(super::stats::openapi())
        .merge_from(super::worker::openapi())
        .merge_from(super::processing_rules::openapi())
        .merge_from(super::processing_flows::openapi())
        .merge_from(super::processing_protections::openapi())
        .merge_from(super::processing_runs::openapi())
        .merge_from(super::profiles::openapi())
        .merge_from(super::naming::openapi())
        .merge_from(super::acquire::openapi())
        // Failed downloads of Native grabs (GitHub #12).
        .merge_from(super::failed_releases::openapi())
        .merge_from(super::acts::openapi())
        .merge_from(super::guides::openapi())
        .merge_from(super::imports::openapi())
        .merge_from(super::monitoring::openapi())
        // The hold after a restore (backup part B2).
        .merge_from(super::hold::openapi());
    // Each operation says which grant it needs.
    super::gates::annotate(&mut doc);
    doc
}

/// The reference page. One self-contained document: it draws `/api/v1/openapi.json` with
/// its own script and loads nothing from another host.
async fn docs_page() -> Html<&'static str> {
    Html(include_str!("docs.html"))
}

/// `/api/v1` and `/api/docs`.
pub fn router(state: AppState) -> Router {
    router_with_plex_authority(state, None)
}

/// Protect the authenticated live views even before the supervisor observes a lost
/// coordinator. Every physical server call independently rechecks its own permit.
pub fn router_with_plex_authority(
    state: AppState,
    plex: Option<(String, crate::lifecycle::plex_runtime::Authority)>,
) -> Router {
    let mut auth = PlatformState::from_ref(&state);
    auth.pool = state.connection_pool().clone();
    let protected = Router::new()
        .route("/overview", get(overview))
        .route("/titles", get(titles))
        .route("/titles/{id}", get(title))
        .route("/titles/{id}/copies", get(title_copies))
        .route("/titles/{id}/editions", get(title_editions))
        .route("/copies/{id}/verdict", get(copy_verdict))
        .route("/releases/parse", post(releases_parse))
        .route("/releases/score", post(releases_score))
        .route("/releases/shadow", get(releases_shadow))
        .route("/releases/shadow/parse", post(releases_shadow_parse))
        .route("/downloads", get(downloads_list))
        .route("/downloads/orphans", get(downloads_orphans))
        .route("/policy", get(policy))
        .route("/policy/simulate", post(policy_simulate))
        .route("/metadata/providers", get(metadata_providers))
        .route("/metadata/compare", get(metadata_compare))
        .route("/openapi.json", get(openapi_json))
        // The caller, the journal and the keys: the platform's.
        .merge(singularr_platform::api::router())
        .merge(super::sections::router())
        .merge(super::episode_requests::router())
        .merge(super::native_requests::router())
        .merge(super::portal_viewers::router())
        .merge(super::request_transfer::router())
        .merge(super::request_letters::router())
        .merge(super::request_updates::router())
        .merge(super::storage::router())
        .merge(super::metadata::router())
        .merge(super::server::router())
        .merge(super::config::router())
        .merge(super::impact::router())
        .merge(super::setup::router())
        .merge(super::connection::router())
        .merge(super::manager_connection::router())
        .merge(super::service_connection::router())
        .merge(super::manager_folders::router())
        .merge(super::takeover::router())
        .merge(super::rules::router())
        .merge(super::journal::router())
        .merge(super::pages::router())
        .merge(super::search::router())
        .merge(super::demand::router())
        .merge(super::processing::router())
        .merge(super::notifications::router())
        .merge(super::stats::router())
        .merge(super::worker::router())
        .merge(super::processing_rules::router())
        .merge(super::processing_flows::router())
        .merge(super::processing_protections::router())
        .merge(super::processing_runs::router())
        .merge(super::profiles::router())
        .merge(super::naming::router())
        .merge(super::acquire::router())
        // Failed downloads of Native grabs (GitHub #12).
        .merge(super::failed_releases::router())
        .merge(super::acts::router())
        .merge(super::guides::router())
        .merge(super::imports::router())
        .merge(super::monitoring::router())
        // The hold after a restore (backup part B2).
        .merge(super::hold::router())
        .fallback(|| async { AppError::not_found("Unknown route.") });
    let protected = match plex {
        Some((id, authority)) => protected.layer(axum::middleware::from_fn_with_state(
            (auth.pool.clone(), id, authority),
            admit_plex_view,
        )),
        None => protected,
    };
    let protected = protected
        // What a key needs beyond reading, after the read check identified the caller.
        .layer(axum::middleware::from_fn(super::gates::gate))
        // A session's writes come from the workspace itself, never from another site's page.
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            super::origin::same_origin_writes,
        ))
        .layer(axum::middleware::from_fn_with_state(
            auth,
            singularr_platform::api::require_read,
        ));
    // `/health` needs no sign-in.
    let v1 = Router::new()
        .merge(singularr_platform::api::public())
        .merge(protected);
    Router::new()
        .nest("/api/v1", v1)
        .route("/api/docs", get(docs_page))
        // Long answers leave compressed for a caller that takes that; the event stream never.
        .layer(super::compress::layer())
        .with_state(state)
}

async fn admit_plex_view(
    State((pool, id, authority)): State<(
        sqlx::PgPool,
        String,
        crate::lifecycle::plex_runtime::Authority,
    )>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let path = req.uri().path();
    let poster = path.starts_with("/library/posters/") || path.starts_with("/server/sessions/");
    let live_view = matches!(path, "/server/sessions" | "/music" | "/library/videos")
        || path.starts_with("/music/")
        || path.starts_with("/library/videos/")
        || poster
        || (path != "/integrations/plex/connection"
            && path
                .strip_prefix("/integrations/")
                .and_then(|rest| rest.split('/').next())
                == Some(id.as_str()));
    if live_view && !authority.ready(&pool).await {
        return axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let response = next.run(req).await;
    if poster && !authority.ready(&pool).await {
        return axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use std::collections::{BTreeMap, BTreeSet};

    /// The methods a route can declare, as axum's method routers and OpenAPI both name them.
    const METHODS: [&str; 5] = ["get", "post", "put", "patch", "delete"];

    /// The routes the OpenAPI document leaves out: the reference page. It is HTML for people. It
    /// draws the document.
    const NOT_IN_THE_DOCUMENT: &[(&str, &str)] = &[("/api/docs", "get")];

    /// A path with every parameter written `{}`: a router and the document may name one
    /// parameter differently.
    fn shape(path: &str) -> String {
        let mut out = String::new();
        let mut inside = false;
        for c in path.chars() {
            match c {
                '{' => {
                    inside = true;
                    out.push_str("{}");
                }
                '}' => inside = false,
                c if !inside => out.push(c),
                _ => {}
            }
        }
        out
    }

    /// The string literal that starts `text`, without its quotes.
    fn literal(text: &str) -> &str {
        let rest = text.strip_prefix('"').expect("a string literal");
        &rest[..rest.find('"').expect("its closing quote")]
    }

    /// The `let NAME = "VALUE";` bindings of a source.
    fn bindings(source: &str) -> BTreeMap<&str, &str> {
        let mut out = BTreeMap::new();
        for part in source.split("let ").skip(1) {
            let name_end = part
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(part.len());
            if let Some(value) = part[name_end..].strip_prefix(" = \"")
                && let Some(end) = value.find("\";")
            {
                out.insert(&part[..name_end], &value[..end]);
            }
        }
        out
    }

    /// The routes of one source, before its tests: `(path, method)`, each path under `/api/v1`
    /// unless it names `/api/` itself. A path is a string literal, a `let` binding of one, or a
    /// `format!` of bindings (the worker's routes).
    fn routes_in(source: &str, out: &mut BTreeSet<(String, &'static str)>) {
        let body = source.split("#[cfg(test)]").next().unwrap_or_default();
        let lets = bindings(body);
        let mut rest = body;
        while let Some(at) = rest.find(".route(") {
            let call = &rest[at + ".route(".len()..];
            let arg = call.trim_start();
            let path = if arg.starts_with('"') {
                literal(arg).to_string()
            } else if let Some(template) = arg.strip_prefix("&format!(") {
                let mut text = literal(template)
                    .replace("{{", "\u{1}")
                    .replace("}}", "\u{2}");
                for (name, value) in &lets {
                    text = text.replace(&format!("{{{name}}}"), value);
                }
                text.replace('\u{1}', "{").replace('\u{2}', "}")
            } else {
                let name_end = arg
                    .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                    .unwrap_or(arg.len());
                lets.get(&arg[..name_end])
                    .unwrap_or_else(|| {
                        panic!("a route at `{}` the scan cannot read", &arg[..name_end])
                    })
                    .to_string()
            };
            // The method router: up to the parenthesis that closes `.route(`.
            let mut depth = 1;
            let mut end = call.len();
            for (i, c) in call.char_indices() {
                match c {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            end = i;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let router = &call[..end];
            let full = if path.starts_with("/api/") {
                path
            } else {
                format!("/api/v1{path}")
            };
            let mut any_method = false;
            for method in METHODS {
                let named = router.match_indices(&format!("{method}(")).any(|(i, _)| {
                    router[..i]
                        .chars()
                        .next_back()
                        .is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_'))
                });
                if named {
                    out.insert((shape(&full), method));
                    any_method = true;
                }
            }
            // `any()`, `on()`, a service or a method router held in a variable: the scan reads no
            // method from them. Such a route must not slip past the check.
            assert!(
                any_method,
                "the route {full} names no method the scan reads: `{}`",
                router.trim()
            );
            rest = &call[end..];
        }
    }

    /// Every route the API's routers declare is in the OpenAPI document with its method, and
    /// every route the document lists has a router: a scan of the `.route(` calls of every
    /// source under `server/src/api`, as `settings::tests` scans the configuration's source.
    #[test]
    fn every_route_is_in_the_openapi_document_and_every_documented_route_is_routed() {
        let mut files = Vec::new();
        let mut folders = vec![std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/api")];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(&folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    files.push(path);
                }
            }
        }
        let mut routed = BTreeSet::new();
        for file in &files {
            routes_in(&std::fs::read_to_string(file).unwrap(), &mut routed);
        }
        // The platform's routes, every file of them: the app serves them under `/api/v1` too.
        let platform = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../crates/singularr-platform/src/api");
        let mut platform_files = 0;
        for entry in std::fs::read_dir(&platform).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "rs") {
                routes_in(&std::fs::read_to_string(&path).unwrap(), &mut routed);
                platform_files += 1;
            }
        }
        assert!(platform_files > 0, "no route file of the platform read");
        assert!(routed.len() > 100, "the scan found {} routes", routed.len());
        // Every module with a router of its own is merged into this one. Only then are the routes
        // the scan counts served.
        let api = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/api");
        let this = include_str!("routes.rs");
        let this = this.split("#[cfg(test)]").next().unwrap_or_default();
        let mut merged = 0;
        for file in &files {
            let text = std::fs::read_to_string(file).unwrap();
            if file.ends_with("routes.rs") || !text.contains("pub fn router(") {
                continue;
            }
            let module: Vec<String> = file
                .strip_prefix(&api)
                .unwrap()
                .with_extension("")
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .filter(|c| c != "mod")
                .collect();
            let module = module.join("::");
            assert!(
                this.contains(&format!(".merge(super::{module}::router())")),
                "{module}::router() is not merged into the API's router"
            );
            merged += 1;
        }
        for platform in [
            ".merge(singularr_platform::api::public())",
            ".merge(singularr_platform::api::router())",
        ] {
            assert!(this.contains(platform), "the router lacks `{platform}`");
        }
        assert!(merged > 10, "{merged} module routers");
        let doc = serde_json::to_value(openapi()).unwrap();
        let documented: BTreeSet<(String, &'static str)> = doc["paths"]
            .as_object()
            .unwrap()
            .iter()
            .flat_map(|(path, item)| {
                METHODS
                    .into_iter()
                    .filter(|m| item.get(*m).is_some())
                    .map(move |m| (shape(path), m))
            })
            .collect();
        let undocumented: Vec<&(String, &str)> = routed
            .iter()
            .filter(|r| {
                !documented.contains(*r) && !NOT_IN_THE_DOCUMENT.contains(&(r.0.as_str(), r.1))
            })
            .collect();
        assert!(
            undocumented.is_empty(),
            "routes the OpenAPI document leaves out: {undocumented:?}"
        );
        let unrouted: Vec<&(String, &str)> =
            documented.iter().filter(|d| !routed.contains(*d)).collect();
        assert!(
            unrouted.is_empty(),
            "routes the OpenAPI document lists that no router declares: {unrouted:?}"
        );
        // The scan reads every form a path takes here: a literal over two lines, a binding, a
        // `format!` of a binding.
        let mut forms = BTreeSet::new();
        routes_in(
            "let at = \"/w/{id}\"; Router::new().route(at, get(a)).route(\n    \"/x/{n}\",\n    get(b).post(c),\n).route(&format!(\"{at}/n/{{node}}\"), delete(d)).route(\"/api/docs\", get(page))",
            &mut forms,
        );
        assert_eq!(
            forms,
            BTreeSet::from([
                ("/api/docs".to_string(), "get"),
                ("/api/v1/w/{}".to_string(), "get"),
                ("/api/v1/w/{}/n/{}".to_string(), "delete"),
                ("/api/v1/x/{}".to_string(), "get"),
                ("/api/v1/x/{}".to_string(), "post"),
            ])
        );
        // A route whose method the scan cannot read stops the test.
        for unread in [
            "Router::new().route(\"/y\", any(h))",
            "Router::new().route(\"/y\", on(MethodFilter::GET, h))",
            "Router::new().route(\"/y\", get_service(files))",
            "let methods = get(h); Router::new().route(\"/y\", methods)",
        ] {
            let read = std::panic::catch_unwind(|| routes_in(unread, &mut BTreeSet::new()));
            assert!(read.is_err(), "the scan passed over {unread}");
        }
    }

    /// Every route that is not a plain read declares its area: it is in the gates' table, or it
    /// reads with a POST, or it is one of the owner's alone (the keys). Each of those is a route.
    /// A route the routers declare and the table leaves out stops this test: no route stays out
    /// of a granted key's reach by mistake, and none is open to every key by mistake.
    #[test]
    fn every_route_that_is_not_a_plain_read_declares_its_grant() {
        use super::super::gates::{GATES, OWNER_ONLY, PLAIN, SIGN_IN};
        let mut files = Vec::new();
        let mut folders = vec![std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/api")];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(&folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    files.push(path);
                }
            }
        }
        let platform = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../crates/singularr-platform/src/api");
        for entry in std::fs::read_dir(&platform).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "rs") {
                files.push(path);
            }
        }
        let mut routed = BTreeSet::new();
        for file in &files {
            routes_in(&std::fs::read_to_string(file).unwrap(), &mut routed);
        }
        let declared: BTreeSet<(String, &str)> = GATES
            .iter()
            .map(|g| (shape(&format!("/api/v1{}", g.path)), g.method))
            .chain(
                PLAIN
                    .iter()
                    .chain(OWNER_ONLY)
                    .chain(SIGN_IN)
                    .map(|(m, p)| (shape(&format!("/api/v1{p}")), *m)),
            )
            .collect();
        let undeclared: Vec<&(String, &str)> = routed
            .iter()
            .filter(|(path, method)| {
                *method != "get"
                    && path.starts_with("/api/v1/")
                    && !declared.contains(&(path.clone(), *method))
            })
            .collect();
        assert!(
            undeclared.is_empty(),
            "routes that are not plain reads and name no grant (add each to `api::gates`): {undeclared:?}"
        );
        let unrouted: Vec<&(String, &str)> =
            declared.iter().filter(|d| !routed.contains(*d)).collect();
        assert!(
            unrouted.is_empty(),
            "the gates' table names routes no router declares: {unrouted:?}"
        );
        // A table entry's path is the router's own spelling: the check finds it by that.
        for g in GATES {
            assert!(
                routed.contains(&(shape(&format!("/api/v1{}", g.path)), g.method)),
                "{} {}",
                g.method,
                g.path
            );
        }
        // No handler keeps an owner's check of its own: the table is the one check, and the keys'
        // routes are the platform's (`Caller::owner_only`).
        for file in &files {
            let text = std::fs::read_to_string(file).unwrap();
            let body = text.split("#[cfg(test)]").next().unwrap_or_default();
            for needle in [
                "matches!(caller, Caller::Owner",
                "fn owner_only(",
                "fn not_the_owner(",
            ] {
                assert!(
                    !body.contains(needle),
                    "{} keeps an owner's check (`{needle}`): name its area in `api::gates`",
                    file.display()
                );
            }
        }
    }

    /// Every operation of the document names its grant at the end of its description.
    #[test]
    fn every_operation_names_its_grant() {
        let doc = serde_json::to_value(openapi()).unwrap();
        let mut named = 0;
        for (path, item) in doc["paths"].as_object().unwrap() {
            for method in METHODS {
                let Some(op) = item.get(method) else {
                    continue;
                };
                let description = op["description"].as_str().unwrap_or_default();
                assert!(
                    description.contains("**Grant:**"),
                    "{method} {path}: {description}"
                );
                named += 1;
            }
        }
        assert!(named > 150, "{named} operations");
        let pause =
            &doc["paths"]["/api/v1/processing/workers/{service}/nodes/{node}/pause"]["post"];
        assert!(
            pause["description"]
                .as_str()
                .unwrap()
                .ends_with("narrowed to the integration's `pause`."),
            "{pause}"
        );
    }

    #[test]
    fn the_openapi_document_lists_every_stage_one_route() {
        let doc = serde_json::to_value(openapi()).unwrap();
        assert!(doc["openapi"].as_str().unwrap().starts_with("3.1"));
        let paths = doc["paths"].as_object().unwrap();
        for (path, method) in [
            ("/api/v1/health", "get"),
            ("/api/v1/libraries", "get"),
            ("/api/v1/titles", "get"),
            ("/api/v1/titles/{id}", "get"),
            ("/api/v1/titles/{id}/copies", "get"),
            ("/api/v1/titles/{id}/editions", "get"),
            ("/api/v1/copies/{id}/verdict", "get"),
            ("/api/v1/releases/parse", "post"),
            ("/api/v1/releases/score", "post"),
            ("/api/v1/releases/shadow", "get"),
            ("/api/v1/releases/shadow/parse", "post"),
            ("/api/v1/downloads", "get"),
            ("/api/v1/downloads/orphans", "get"),
            ("/api/v1/policy", "get"),
            ("/api/v1/policy/simulate", "post"),
            ("/api/v1/metadata/providers", "get"),
            ("/api/v1/metadata/compare", "get"),
            ("/api/v1/events", "get"),
            ("/api/v1/events/stream", "get"),
            ("/api/v1/keys", "get"),
            ("/api/v1/keys", "post"),
            ("/api/v1/keys/grants", "get"),
            ("/api/v1/keys/{id}", "delete"),
            ("/api/v1/openapi.json", "get"),
        ] {
            assert!(
                paths.get(path).and_then(|p| p.get(method)).is_some(),
                "{method} {path} is missing from the OpenAPI document"
            );
        }
        let schemas = doc["components"]["schemas"].as_object().unwrap();
        for name in [
            "ParsedRelease",
            "Verdict",
            "TraceItem",
            "Decision",
            "Problem",
            "CopyView",
            "TitleEdition",
            "EditionHolding",
            "Download",
            "Event",
        ] {
            assert!(schemas.contains_key(name), "schema {name} is missing");
        }
        assert_eq!(
            doc["components"]["securitySchemes"]["api_key"]["scheme"],
            "bearer"
        );
        // The health route is the one that needs no sign-in.
        assert_eq!(
            doc["paths"]["/api/v1/health"]["get"]["security"],
            serde_json::json!([{}])
        );
    }

    /// The committed OpenAPI document, from the workspace's root.
    const OPENAPI_FILE: &str = "server/tests/fixtures/openapi.json";

    /// Writes the document to `OPENAPI_FILE`: what the pin test's failure says to run.
    const OPENAPI_WRITE: &str = "SINGULARR_OPENAPI_OUT=server/tests/fixtures/openapi.json cargo test \
        --locked -p singularr --lib --no-default-features --features ssr -- --exact \
        api::routes::tests::the_openapi_document_is_the_pinned_one";

    /// The members of two JSON objects (none of anything else) that differ, by name, each
    /// `added`, `removed` or `changed`, with the value of each side.
    fn differing<'a>(
        was: Option<&'a Value>,
        now: Option<&'a Value>,
    ) -> Vec<(&'a str, &'static str, Option<&'a Value>, Option<&'a Value>)> {
        let members = |v: Option<&'a Value>| -> BTreeMap<&'a str, &'a Value> {
            v.and_then(Value::as_object)
                .map(|m| m.iter().map(|(k, v)| (k.as_str(), v)).collect())
                .unwrap_or_default()
        };
        let (was, now) = (members(was), members(now));
        let names: BTreeSet<&'a str> = was.keys().chain(now.keys()).copied().collect();
        names
            .into_iter()
            .filter_map(|name| {
                let (a, b) = (was.get(name).copied(), now.get(name).copied());
                let how = match (a, b) {
                    (None, Some(_)) => "added",
                    (Some(_), None) => "removed",
                    (Some(a), Some(b)) if a != b => "changed",
                    _ => return None,
                };
                Some((name, how, a, b))
            })
            .collect()
    }

    /// What differs between two OpenAPI documents, by name: each path with its methods, then
    /// each component as `<section>/<name>`, then each other top-level member (`info`, `tags`).
    fn openapi_changes(was: &Value, now: &Value) -> Vec<String> {
        let (mut paths, mut components, mut rest) = (Vec::new(), Vec::new(), Vec::new());
        for (top, how, a, b) in differing(Some(was), Some(now)) {
            match top {
                "paths" => {
                    for (path, how, a, b) in differing(a, b) {
                        let methods: Vec<String> = differing(a, b)
                            .into_iter()
                            .map(|(m, inner, ..)| match how {
                                "changed" => format!("{m} {inner}"),
                                _ => m.to_string(),
                            })
                            .collect();
                        paths.push(format!("{how} {path} ({})", methods.join(", ")));
                    }
                }
                "components" => {
                    for (section, _, a, b) in differing(a, b) {
                        for (name, how, ..) in differing(a, b) {
                            components.push(format!("{how} {section}/{name}"));
                        }
                    }
                }
                _ => rest.push(format!("{how} {top}")),
            }
        }
        paths.extend(components);
        paths.extend(rest);
        if paths.is_empty() && was != now {
            paths.push("changed the document".to_string());
        }
        paths
    }

    /// The OpenAPI document as `/api/v1/openapi.json` serves it, pretty-printed (one member or
    /// item per line, maps in the serializer's sorted order) with a final newline, is
    /// `tests/fixtures/openapi.json` byte for byte. A route added changes the file at its path
    /// and its schemas. Edits to different routes can still conflict when their additions
    /// sort next to each other. Resolve the code first, then regenerate the document.
    /// Moving types between crates leaves it unchanged. The failure names the differences.
    /// With SINGULARR_OPENAPI_OUT set to a file (a
    /// relative name from the workspace's root), the test writes the new document there.
    #[test]
    fn the_openapi_document_is_the_pinned_one() {
        let mut found = openapi().to_pretty_json().unwrap();
        found.push('\n');
        let committed = include_str!("../../tests/fixtures/openapi.json").replace("\r\n", "\n");
        if found == committed {
            return;
        }
        let mut written = String::new();
        if let Some(out) = std::env::var_os("SINGULARR_OPENAPI_OUT") {
            let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .unwrap();
            let out = root.join(out);
            std::fs::write(&out, &found).unwrap();
            written = format!("\nThe new document is written to {}.", out.display());
        }
        let now: Value = serde_json::from_str(&found).unwrap();
        let changes = match serde_json::from_str::<Value>(&committed) {
            Ok(was) if was == now => {
                "the same JSON, written differently (spaces or the order of members)".to_string()
            }
            Ok(was) => {
                let all = openapi_changes(&was, &now);
                let mut named: Vec<String> = all.iter().take(40).cloned().collect();
                if all.len() > 40 {
                    named.push(format!("and {} more", all.len() - 40));
                }
                named.join("; ")
            }
            Err(e) => format!("the committed file is not JSON (conflict markers?): {e}"),
        };
        panic!(
            "the OpenAPI document is not the committed one ({OPENAPI_FILE}): {changes}\n\
             To accept this change, run `{OPENAPI_WRITE}` from the workspace root and commit \
             the new document. In the private workspace you can also run `bash tools/warm.sh pin`.{written}"
        );
    }

    /// The pin test's failure names what changed: each path with its methods, each component
    /// with its section, each other top-level member.
    #[test]
    fn the_openapi_changes_are_named_by_path_and_component() {
        let was = serde_json::json!({
            "info": {"version": "1"},
            "paths": {"/a": {"get": {}}, "/b": {"get": {}, "post": {}}, "/c": {"get": {}}},
            "components": {"schemas": {"A": {}, "B": {"type": "object"}}},
            "tags": [{"name": "a"}]
        });
        let now = serde_json::json!({
            "info": {"version": "2"},
            "paths": {
                "/a": {"get": {}},
                "/b": {"get": {"deprecated": true}, "delete": {}},
                "/d": {"get": {}, "put": {}}
            },
            "components": {
                "schemas": {"A": {}, "B": {"type": "string"}, "C": {}},
                "responses": {"R": {}}
            },
            "tags": [{"name": "a"}]
        });
        assert_eq!(
            openapi_changes(&was, &now),
            [
                "changed /b (delete added, get changed, post removed)",
                "removed /c (get)",
                "added /d (get, put)",
                "added responses/R",
                "changed schemas/B",
                "added schemas/C",
                "changed info",
            ]
        );
        assert!(openapi_changes(&was, &was).is_empty());
    }

    /// The patch of an integration takes a map of action ids to access words, and the document
    /// names the words.
    #[test]
    fn the_patch_of_an_integration_takes_a_map_of_access_words() {
        let doc = serde_json::to_value(openapi()).unwrap();
        let schemas = &doc["components"]["schemas"];
        assert_eq!(
            schemas["AccessWord"]["enum"],
            serde_json::json!(["read", "act"])
        );
        let patch = schemas["IntegrationPatch"].to_string();
        assert_eq!(
            patch.matches("#/components/schemas/AccessWord").count(),
            2,
            "{patch}"
        );
    }

    #[test]
    fn the_reference_page_loads_nothing_from_another_host() {
        let page = include_str!("docs.html");
        assert!(page.contains("/api/v1/openapi.json"));
        for needle in [
            "http://",
            "https://",
            "//cdn",
            "<link rel=\"stylesheet\" href",
        ] {
            assert!(
                !page.contains(needle),
                "the reference page must not reference `{needle}`"
            );
        }
    }
}
