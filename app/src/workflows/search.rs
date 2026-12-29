//! Resolve the title, judge the offers and retain the exact evidence used by a grab.
use super::{Runtime, grab};
use crate::core::auth::Caller;
use crate::core::config::IntegrationType;
use crate::core::model::{Area, Need};
use crate::{
    acquire::{
        eligibility::{self, Block},
        explanation,
        native::{self, DecisionView, Judge, ResultsView, Target},
        wanted::holding,
    },
    catalog::{defined::DefinedLibrary, model::TitleKind, own, store},
    core::error::{AppError, AppResult},
    policy::ActivePolicy,
};
use serde::Serialize;
use singularr_core::{
    decision::{Holding, Profile},
    edition::EditionList,
    policy::{Lane, Policy, evaluate},
};
use sqlx::PgPool;
use utoipa::ToSchema;

/// Identity and scope of one owner or key initiated search. A season without
/// an episode is a batch and only makes sense for an automatic search.
pub struct Search {
    pub title: String,
    pub library: String,
    pub revision: i64,
    pub source: Option<String>,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub edition: Option<String>,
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
pub struct NativeSearch {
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
    explanation: explanation::Explanation,
    results: ResultsView,
    /// Where the offers can be grabbed: the client of each protocol, why not, the open grab.
    grab: grab::GrabOptions,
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

/// What a search names as its source.
pub(super) const SOURCES: &str =
    "Choose collected, direct, prowlarr or jackett as the indexer source.";

/// One Native search: the title and what the library holds, then every offer of the source
/// judged by the policy in force with the library's quality profile, a release that failed for
/// the scope refused (`acquire::failed::refuse`). The interactive list and the automatic search
/// (`native_auto`) both search through it. `source`: `collected`, `direct` or the type of an
/// indexer manager; `asked`: which of a manager's indexers, those set for interactive search (the
/// list) or for automatic search.
#[allow(clippy::too_many_arguments)]
pub(super) async fn discover(
    s: &impl Runtime,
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
    let (mut wanted, title_id) = target(s, kind, tmdb, episode, edition).await?;
    let records = s.metadata().records(s.pool());
    wanted.known = records.names(kind, tmdb, &wanted.title, wanted.year).await;
    let (editions, _) = crate::policy::load_editions(&s.config().editions_path)
        .map_err(|_| AppError::Internal("The edition list could not be read.".into()))?;
    let editions = editions.list;
    let held = holding(
        s.pool(),
        library,
        title_id,
        episode,
        &editions,
        &wanted.tags,
    )
    .await?;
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
                s.engines()
                    .feeds
                    .active(s.pool(), s.config(), wanted.episode.is_none())
                    .await?
            }
            // What a manager's indexers answer keeps its links, sealed, for a grab.
            manager if IntegrationType::live_source(manager) => (
                s.engines()
                    .indexers
                    .iter()
                    .filter(|i| i.manager() == Some(manager))
                    .map(|i| {
                        crate::acquire::grabs::Linking::wrap(
                            s.pool(),
                            &s.engines().sealer,
                            i.clone(),
                        )
                    })
                    .collect(),
                Vec::new(),
            ),
            _ => {
                return Err(AppError::bad_request(SOURCES));
            }
        };
        let mut results = if source == "collected" {
            crate::acquire::inbox::scored(s.pool(), &judge).await?
        } else {
            native::lookup(&sources, &judge, asked).await
        };
        for (id, name, reason) in unavailable {
            results.report(&id, None, name, reason);
        }
        results
    };
    // A release under another of the title's names: who else goes by it decides.
    let mut results = results;
    let asks = results.asks();
    if !asks.is_empty()
        && let Some(known) = wanted.known.as_mut()
    {
        records.ask_names(kind, tmdb, known, &asks).await;
        let judge = Judge {
            wanted: &wanted,
            policy: &policy.policy,
            policy_hash: &policy.hash,
            lane,
            editions: &editions,
            holding: &held,
        };
        native::judge_again(&mut results, &judge);
    }
    // A release that failed in its download client for this scope is refused for it
    // (`acquire::failed`), here and so in the automatic search.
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
    crate::acquire::failed::refuse(s.pool(), &mut results, &open_key).await?;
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
    s: &impl Runtime,
    kind: TitleKind,
    tmdb: i64,
    episode: Option<(i32, i32)>,
    edition: Option<String>,
) -> AppResult<(Target, Option<i64>)> {
    let records = s.metadata().records(s.pool());
    let links = store::title_links(s.pool(), &[tmdb], &[]).await?;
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
        Some(h) => store::title(s.pool(), h.id).await?,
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
    let namesake_years = store::namesake_years(s.pool(), kind.as_str(), tmdb, &title).await?;
    let tags = match title_id {
        Some(id) => title_tags(s.pool(), id).await?,
        None => Vec::new(),
    };
    Ok((
        Target {
            namesake_years,
            known: None,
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
pub(crate) async fn title_tags(pool: &PgPool, title_id: i64) -> AppResult<Vec<String>> {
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

/// The result of an interactive search, before translation into an HTTP response.
pub enum Discovery {
    Found(Box<NativeSearch>),
    Changed,
    Busy,
    Disabled,
    Ineligible(Block),
}

/// A preview may record release evidence but cannot submit a grab.
pub async fn interactive(s: &impl Runtime, caller: &Caller, q: Search) -> AppResult<Discovery> {
    caller.may(Need::read(Area::Acquire))?;
    if !s.config().sync.enabled {
        return Ok(Discovery::Disabled);
    }
    let id = q.title;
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
        let mut c = s.pool().acquire().await?;
        own::library(&mut c, &q.library, kind.as_str(), tmdb).await
    };
    let library = read()
        .await?
        .ok_or_else(|| AppError::not_found("This library does not exist."))?;
    let policy = s.policy().current();
    let lane = match eligibility::profile(&library, Some(q.revision), kind, &policy.policy) {
        Ok(lane) => lane,
        Err(block) => return Ok(Discovery::Ineligible(block)),
    };
    // The slots this process's Native searches share (`automatic::Running`).
    let permit = match s.native_searches().slots.try_acquire() {
        Ok(p) => p,
        Err(_) => {
            return Ok(Discovery::Busy);
        }
    };
    let Found {
        wanted,
        title_id,
        held,
        editions,
        mut results,
    } = discover(
        s,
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
    if now.as_ref().is_none_or(|l| {
        l.revision != q.revision
            || l.definition.choices.profile != library.definition.choices.profile
    }) || policy.hash != s.policy().current().hash
    {
        return Ok(Discovery::Changed);
    }
    let revision_now = now.map_or(q.revision, |l| l.revision);
    // What the library holds now: a file imported while the search ran holds the choice.
    let held_now = holding(
        s.pool(),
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
    drop(permit);
    let explanation = explanation::remember(
        s.pool(),
        explanation::Search {
            trigger: "interactive",
            excluded_by_client: 0,
            source: q.source.as_deref().unwrap_or("collected"),
            library: &q.library,
            revision: q.revision,
            checked_revision: revision_now,
            judge: Judge {
                wanted: &wanted,
                policy: &policy.policy,
                policy_hash: &policy.hash,
                lane,
                editions: &editions,
                holding: &held,
            },
            checked_profile: Some(profile),
            checked: &held_now,
            results: &results,
            decision: &decision,
        },
    )
    .await;
    let cut = crate::acquire::grabs::cut_of(&editions, edition.as_deref());
    let grab = grab::options(
        s,
        caller,
        grab::Searched {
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
    Ok(Discovery::Found(Box::new(NativeSearch {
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
        explanation,
        results: results.view(),
        grab,
    })))
}
