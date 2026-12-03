//! Interactive, read-only discovery for an explicitly selected Native library.
use super::{
    acquire::not_asked,
    config::conflict_of,
    routes::{ApiPath, ApiQuery},
    state::AppState,
};
use crate::{
    acquire::native::{self, Results, Target},
    catalog::{configuration::Mode, defined, model::TitleKind, store},
    core::{
        error::{AppError, AppResult},
        schema::ProblemDoc,
    },
};
use axum::{
    Json,
    extract::State,
    http::header,
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

#[derive(Deserialize, IntoParams)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[into_params(parameter_in=Query)]
pub(super) struct SearchQuery {
    /// Collected releases by default. Select direct or prowlarr to spend upstream queries.
    source: Option<String>,
    library: String,
    revision: i64,
    season: Option<i32>,
    episode: Option<i32>,
    edition: Option<String>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct NativeSearch {
    title: String,
    library: String,
    revision: i64,
    profile: String,
    policy_hash: String,
    season: Option<i32>,
    episode: Option<i32>,
    edition: Option<String>,
    results: Results,
}

static SEARCHES: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(3);

async fn target(
    s: &AppState,
    kind: TitleKind,
    tmdb: i64,
    episode: Option<(i32, i32)>,
    edition: Option<String>,
) -> AppResult<Target> {
    let records = s.metadata.records(&s.pool);
    let links = store::title_links(&s.pool, &[tmdb], &[]).await?;
    let mut hits = links
        .iter()
        .filter(|l| l.kind == kind.as_str() && l.tmdb_id == Some(tmdb));
    let hit = hits.next();
    if hits.next().is_some() {
        return Err(AppError::bad_request(
            "The catalog has conflicting title identities.",
        ));
    }
    let row = match hit {
        Some(h) => store::title(&s.pool, h.id).await?,
        None => None,
    };
    let (title, year, tvdb, imdb, language) = if let Some(r) = row {
        (r.title, r.year, r.tvdb_id, r.imdb_id, r.original_language)
    } else {
        let r = records.title(kind, tmdb).await?;
        (r.title, r.year, r.tvdb, r.imdb, r.language)
    };
    if let Some((season, number)) = episode {
        let record = records.season(tmdb, season).await?;
        if record.show != format!("show-{tmdb}")
            || record.number != season
            || record
                .episodes
                .iter()
                .filter(|e| e.number == number)
                .count()
                != 1
        {
            return Err(AppError::bad_request(
                "Choose an episode listed for this series.",
            ));
        }
    }
    let namesake_years = store::namesake_years(&s.pool, kind.as_str(), tmdb, &title).await?;
    Ok(Target {
        namesake_years,
        title,
        year,
        tmdb,
        tvdb,
        imdb: imdb.and_then(|id| id.trim_start_matches("tt").parse().ok()),
        language,
        episode,
        edition,
    })
}

#[utoipa::path(get,path="/api/v1/titles/{id}/native-releases",tag="acquire",params(("id"=String,Path,description="movie or show and TMDB ID"),SearchQuery),
responses((status=200,body=NativeSearch),(status=400,body=ProblemDoc),(status=401,body=ProblemDoc),(status=403,body=ProblemDoc),(status=404,body=ProblemDoc),(status=409,body=ProblemDoc),(status=502,body=ProblemDoc)))]
pub(super) async fn releases(
    State(s): State<AppState>,
    ApiPath(id): ApiPath<String>,
    ApiQuery(q): ApiQuery<SearchQuery>,
) -> AppResult<Response> {
    if let Some(problem) = not_asked(&s) {
        return Ok(problem);
    }
    let (k, num) = id
        .split_once('-')
        .ok_or_else(|| AppError::bad_request("Choose a movie or show by its TMDB ID."))?;
    let tmdb = num
        .parse::<i64>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| AppError::bad_request("Invalid TMDB ID."))?;
    let (kind, episode) = match (k, q.season, q.episode) {
        ("movie", None, None) => (TitleKind::Movie, None),
        ("show", Some(season), Some(ep)) if season >= 0 && ep > 0 && q.edition.is_none() => {
            (TitleKind::Show, Some((season, ep)))
        }
        _ => {
            return Err(AppError::bad_request(
                "Choose a movie or one episode of a show.",
            ));
        }
    };
    let edition = q
        .edition
        .map(|e| e.trim().to_owned())
        .filter(|e| !e.is_empty());
    if edition
        .as_ref()
        .is_some_and(|e| e.len() > 160 || e.chars().any(char::is_control))
    {
        return Err(AppError::bad_request("Invalid movie edition."));
    }
    let read = || async {
        let mut c = s.pool.acquire().await?;
        defined::read(&mut c, &q.library).await
    };
    let library = read()
        .await?
        .ok_or_else(|| AppError::not_found("This library does not exist."))?;
    if library.archived || library.revision != q.revision {
        return Ok(conflict_of(
            "Library changed",
            "Reopen the title to use the current library revision.",
        ));
    }
    let choices = &library.definition.choices;
    if library.definition.kind != k || choices.mode != Mode::Native {
        return Err(AppError::bad_request(
            "Choose a Native library for this media type.",
        ));
    }
    let policy = s.policy.current();
    let Some(lane) = choices
        .profile
        .as_deref()
        .and_then(|id| policy.policy.lane(id))
    else {
        return Ok(conflict_of(
            "Quality profile unavailable",
            "Select an available quality profile in the library settings.",
        ));
    };
    let _permit = match SEARCHES.try_acquire() {
        Ok(p) => p,
        Err(_) => {
            return Ok(conflict_of(
                "Search busy",
                "Other Native searches are in progress. Try again shortly.",
            ));
        }
    };
    let wanted = target(&s, kind, tmdb, episode, edition.clone()).await?;
    let (editions, _) = crate::policy::load_editions(&s.config.editions_path)
        .map_err(|_| AppError::Internal("The edition list could not be read.".into()))?;
    let source = q.source.as_deref().unwrap_or("collected");
    let (sources, unavailable) = match source {
        "collected" => (Vec::new(), Vec::new()),
        "direct" => {
            s.engines
                .feeds
                .active(&s.pool, &s.config, wanted.episode.is_none())
                .await?
        }
        "prowlarr" => (s.engines.indexers.clone(), Vec::new()),
        _ => {
            return Err(AppError::bad_request(
                "Choose collected, direct or prowlarr as the indexer source.",
            ));
        }
    };
    let mut results = if source == "collected" {
        crate::acquire::inbox::scored(&s.pool, &wanted, &policy.policy, lane, &editions.list)
            .await?
    } else {
        native::lookup(&sources, &wanted, &policy.policy, lane, &editions.list).await
    };
    for (id, name, reason) in unavailable {
        results.report(&id, None, name, reason);
    }
    if !read()
        .await?
        .is_some_and(|l| !l.archived && l.revision == q.revision)
        || policy.hash != s.policy.current().hash
    {
        return Ok(conflict_of(
            "Search settings changed",
            "Reopen the title and search with the current settings.",
        ));
    }
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(NativeSearch {
            title: id,
            library: q.library,
            revision: q.revision,
            profile: lane.label.clone(),
            policy_hash: policy.hash.clone(),
            season: q.season,
            episode: q.episode,
            edition,
            results,
        }),
    )
        .into_response())
}
