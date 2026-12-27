//! Interactive, read-only discovery for an explicitly selected Native library.
//!
//! The answer carries every offer with its verdict and the automatic choice among them
//! (`acquire::native::decide`): the same candidates, through the same code ([`discover`]), that
//! the automatic search (`native_auto`) reads. The title's tags in its managers apply the
//! policy's protections, as in the Connected decision. Nothing is sent: the answer says where
//! each offer can be grabbed (`native_grab::options`), and remembers the offers it returned with
//! their verdicts.
use super::{
    acquire::not_asked,
    config::conflict_of,
    routes::{ApiPath, ApiQuery},
    state::AppState,
};
use crate::{
    acquire::{
        eligibility::{self, Block},
        native::{self, DecisionView, Judge, ResultsView, Target},
        wanted::holding,
    },
    catalog::{
        defined::{self, DefinedLibrary},
        model::TitleKind,
        store,
    },
    core::{
        error::{AppError, AppResult},
        schema::ProblemDoc,
    },
    policy::ActivePolicy,
};
use axum::{
    Json,
    extract::State,
    http::header,
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use singularr_core::{
    decision::{Holding, Profile},
    edition::EditionList,
    policy::{Lane, Policy, evaluate},
};
use sqlx::PgPool;
use utoipa::{IntoParams, ToSchema};

/// Keep the same HTTP contract for interactive search, automatic search and grab.
pub(super) fn ineligible(block: Block) -> AppResult<Response> {
    match block {
        Block::Changed => Ok(conflict_of(
            "Library changed",
            "Reopen the title to use the current library revision.",
        )),
        Block::NotNative | Block::WrongKind => Err(AppError::bad_request(
            "Choose a Native library for this media type.",
        )),
        Block::ProfileUnavailable => Ok(conflict_of(
            "Quality profile unavailable",
            "Select an available quality profile in the library settings.",
        )),
    }
}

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

/// A file the library holds for what was searched.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct CurrentFile {
    name: String,
    edition: String,
    quality: Option<String>,
    /// Its score in the library's quality profile.
    score: i32,
}

/// What the library holds for what was searched.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct Current {
    /// `none`; `unread`: the title is in the library's media server section and no file of it
    /// was read; `files`.
    state: String,
    files: Vec<CurrentFile>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct NativeSearch {
    title: String,
    library: String,
    revision: i64,
    /// Folders configured for this revision, in library order. Only the owner sees paths.
    /// Import chooses the final location after checking for an existing title folder.
    #[serde(skip_serializing_if = "Option::is_none")]
    destinations: Option<Vec<String>>,
    profile: String,
    policy_hash: String,
    season: Option<i32>,
    episode: Option<i32>,
    edition: Option<String>,
    current: Current,
    /// The automatic choice: the offer it takes, or a hold and its reason.
    decision: DecisionView,
    results: ResultsView,
    /// Where the offers can be grabbed: the client of each protocol, why not, the open grab.
    grab: super::native_grab::GrabOptions,
}

/// What one Native search found for a title's scope in a library.
pub(super) struct Found {
    /// What is searched for, with the title's tags.
    pub wanted: Target,
    /// The title's number in the catalog, when the catalog holds it.
    pub title_id: Option<i64>,
    /// What the library held when the search began: the offers were judged against it.
    pub held: Holding,
    /// The edition list the files and the offers were read with.
    pub editions: EditionList,
    /// Every offer judged, best first, and each source's answer.
    pub results: native::Results,
}

/// One Native search: the title and what the library holds, then every offer of the source
/// judged by the policy in force with the library's quality profile, a release that failed for
/// the scope refused (`acquire::failed::refuse`). The interactive list and the automatic search
/// (`native_auto`) both search through it. `source`: `collected`, `direct`
/// or `prowlarr`; `asked`: which of Prowlarr's indexers, those set for interactive search (the
/// list) or for automatic search.
#[allow(clippy::too_many_arguments)]
pub(super) async fn discover(
    s: &AppState,
    library: &DefinedLibrary,
    lane: &Lane,
    policy: &ActivePolicy,
    kind: TitleKind,
    tmdb: i64,
    episode: Option<(i32, i32)>,
    edition: Option<String>,
    source: &str,
    asked: native::Asked,
) -> AppResult<Found> {
    let (wanted, title_id) = target(s, kind, tmdb, episode, edition).await?;
    let (editions, _) = crate::policy::load_editions(&s.config.editions_path)
        .map_err(|_| AppError::Internal("The edition list could not be read.".into()))?;
    let editions = editions.list;
    let held = holding(&s.pool, library, title_id, episode, &editions, &wanted.tags).await?;
    let results = {
        let judge = Judge {
            wanted: &wanted,
            policy: &policy.policy,
            policy_hash: &policy.hash,
            lane,
            editions: &editions,
            holding: &held,
        };
        let (sources, unavailable) = match source {
            "collected" => (Vec::new(), Vec::new()),
            "direct" => {
                s.engines
                    .feeds
                    .active(&s.pool, &s.config, wanted.episode.is_none())
                    .await?
            }
            // Prowlarr's results keep their links, sealed, for a grab.
            "prowlarr" => (
                s.engines
                    .indexers
                    .iter()
                    .map(|i| {
                        crate::acquire::grabs::Linking::wrap(&s.pool, &s.engines.sealer, i.clone())
                    })
                    .collect(),
                Vec::new(),
            ),
            _ => {
                return Err(AppError::bad_request(
                    "Choose collected, direct or prowlarr as the indexer source.",
                ));
            }
        };
        let mut results = if source == "collected" {
            crate::acquire::inbox::scored(&s.pool, &judge).await?
        } else {
            native::lookup(&sources, &judge, asked).await
        };
        for (id, name, reason) in unavailable {
            results.report(&id, None, name, reason);
        }
        results
    };
    // A release that failed in its download client for this scope is refused for it
    // (`acquire::failed`), here and so in the automatic search.
    let mut results = results;
    let (season, episodes) = match episode {
        Some((season, number)) => (Some(season), vec![number]),
        None => (None, Vec::new()),
    };
    let cut = crate::acquire::grabs::cut_of(&editions, wanted.edition.as_deref());
    let open_key = crate::acquire::grabs::open_key_of(
        &library.id,
        kind.as_str(),
        tmdb,
        season,
        &episodes,
        cut.as_deref(),
    );
    crate::acquire::failed::refuse(&s.pool, &mut results, &open_key).await?;
    if source != "collected" {
        native::limit_live(&mut results);
    }
    Ok(Found {
        wanted,
        title_id,
        held,
        editions,
        results,
    })
}

/// What a search is for, and the title's number in the catalog when it is there.
pub(crate) async fn target(
    s: &AppState,
    kind: TitleKind,
    tmdb: i64,
    episode: Option<(i32, i32)>,
    edition: Option<String>,
) -> AppResult<(Target, Option<i64>)> {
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
    let title_id = row.as_ref().and(hit.map(|h| h.id));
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
    let tags = match title_id {
        Some(id) => title_tags(&s.pool, id).await?,
        None => Vec::new(),
    };
    Ok((
        Target {
            namesake_years,
            title,
            year,
            tmdb: Some(tmdb),
            tvdb,
            imdb: imdb.and_then(|id| id.trim_start_matches("tt").parse().ok()),
            language,
            episode,
            edition,
            tags,
        },
        title_id,
    ))
}

/// The title's tags in its managers: the tags the Connected decision applies the policy's
/// protections by (`hush-keep` and the like), from every manager that holds the title.
pub(super) async fn title_tags(pool: &PgPool, title_id: i64) -> AppResult<Vec<String>> {
    let mut tags: Vec<String> = Vec::new();
    for engine in store::title_engines(pool, title_id).await? {
        for tag in engine.tags {
            if !tags.iter().any(|t| t.eq_ignore_ascii_case(&tag)) {
                tags.push(tag);
            }
        }
    }
    Ok(tags)
}

fn current(holding: &Holding, policy: &Policy, lane: &Lane) -> Current {
    let (state, files) = match holding {
        Holding::Nothing => ("none", Vec::new()),
        Holding::Unread => ("unread", Vec::new()),
        Holding::Files(files) => (
            "files",
            files
                .iter()
                .map(|f| {
                    let v = evaluate(policy, lane, &f.parsed, &f.ctx);
                    CurrentFile {
                        name: f.name.clone(),
                        edition: f.edition.label.clone(),
                        quality: v.quality,
                        score: v.score,
                    }
                })
                .collect(),
        ),
    };
    Current {
        state: state.into(),
        files,
    }
}

#[utoipa::path(get,path="/api/v1/titles/{id}/native-releases",tag="acquire",params(("id"=String,Path,description="movie or show and TMDB ID"),SearchQuery),
responses((status=200,body=NativeSearch),(status=400,body=ProblemDoc),(status=401,body=ProblemDoc),(status=403,body=ProblemDoc),(status=404,body=ProblemDoc),(status=409,body=ProblemDoc),(status=502,body=ProblemDoc)))]
pub(super) async fn releases(
    State(s): State<AppState>,
    axum::Extension(caller): axum::Extension<crate::core::auth::Caller>,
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
    let policy = s.policy.current();
    let lane = match eligibility::profile(&library, Some(q.revision), kind, &policy.policy) {
        Ok(lane) => lane,
        Err(block) => return ineligible(block),
    };
    // The slots this process's Native searches share (`native_auto::Running`).
    let _permit = match s.native_searches.slots.try_acquire() {
        Ok(p) => p,
        Err(_) => {
            return Ok(conflict_of(
                "Search busy",
                "Other Native searches are in progress. Try again shortly.",
            ));
        }
    };
    let Found {
        wanted,
        title_id,
        held,
        editions,
        mut results,
    } = discover(
        &s,
        &library,
        lane,
        &policy,
        kind,
        tmdb,
        episode,
        edition.clone(),
        q.source.as_deref().unwrap_or("collected"),
        native::Asked::Interactive,
    )
    .await?;
    let now = read().await?.filter(|l| !l.archived);
    if now.as_ref().is_none_or(|l| l.revision != q.revision)
        || policy.hash != s.policy.current().hash
    {
        return Ok(conflict_of(
            "Search settings changed",
            "Reopen the title and search with the current settings.",
        ));
    }
    let revision_now = now.map_or(q.revision, |l| l.revision);
    // What the library holds now: a file imported while the search ran holds the choice.
    let held_now = holding(
        &s.pool,
        &library,
        title_id,
        episode,
        &editions,
        &wanted.tags,
    )
    .await?;
    let profile = Profile {
        lane,
        policy: &policy.hash,
    };
    let decision = native::decide(&results, Some(profile), &held_now, q.revision, revision_now);
    let cut = crate::acquire::grabs::cut_of(&editions, edition.as_deref());
    let grab = super::native_grab::options(
        &s,
        &caller,
        super::native_grab::Searched {
            kind: k,
            tmdb,
            library: &q.library,
            revision: q.revision,
            category: library.definition.download_category.as_deref(),
            episode,
            cut: cut.as_deref(),
        },
        &mut results,
    )
    .await?;
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(NativeSearch {
            title: id,
            library: q.library,
            revision: q.revision,
            destinations: matches!(caller, crate::core::auth::Caller::Owner { .. }).then(|| {
                library
                    .definition
                    .destinations
                    .iter()
                    .map(crate::import::destination_path)
                    .collect()
            }),
            profile: lane.label.clone(),
            policy_hash: policy.hash.clone(),
            season: q.season,
            episode: q.episode,
            edition,
            current: current(&held, &policy.policy, lane),
            decision,
            results: results.view(),
            grab,
        }),
    )
        .into_response())
}
