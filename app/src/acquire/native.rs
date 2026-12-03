//! Read-only candidate discovery. Library configuration and title identity are resolved by the caller.

use futures::future::join_all;
use serde::Serialize;
use singularr_core::{
    edition::EditionList,
    policy::{Lane, Policy, evaluate},
    release::{self, EpisodeCoverage, MediaKind},
};
use singularr_sdk::{
    error::OutboundError,
    indexers::{IndexerOffer, IndexerQuery, IndexerSource},
    kinds::EngineError,
};
use std::{sync::Arc, time::Duration};
use tokio::time::{Instant, timeout_at};
use utoipa::ToSchema;

const PER_SOURCE: usize = 50;
const OVERALL: usize = 60;
const SOURCE_LIMIT: usize = 24;

pub struct Target {
    pub title: String,
    pub tmdb: i64,
    pub tvdb: Option<i64>,
    pub imdb: Option<i64>,
    pub year: Option<i32>,
    pub namesake_years: Vec<Option<i32>>,
    pub episode: Option<(i32, i32)>,
    pub language: Option<String>,
    pub edition: Option<String>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Offer {
    pub name: String,
    pub source: String,
    pub priority: u8,
    pub connector: String,
    pub indexer: i64,
    pub size: Option<u64>,
    pub quality: Option<String>,
    pub edition: Option<String>,
    pub identity: String,
    pub score: Option<i32>,
    pub profile_result: Option<String>,
}
#[derive(Serialize, ToSchema)]
pub struct SourceResult {
    pub connector: String,
    pub indexer: Option<i64>,
    pub name: String,
    pub status: String,
    pub returned: usize,
    pub omitted: usize,
}
#[derive(Default, Serialize, ToSchema)]
pub struct Results {
    pub sources: Vec<SourceResult>,
    pub offers: Vec<Offer>,
}

pub(super) fn words(s: &str) -> String {
    s.chars()
        .flat_map(char::to_lowercase)
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

impl Target {
    fn query(&self) -> String {
        if let Some((s, e)) = self.episode {
            format!("{} S{s:02}E{e:02}", self.title)
        } else if let Some(y) = self.year {
            format!("{} {y}", self.title)
        } else {
            self.title.clone()
        }
    }
    fn identity(
        &self,
        offer: &IndexerOffer,
        parsed: &release::ParsedRelease,
    ) -> (&'static str, bool) {
        let ids = [
            (Some(self.tmdb), offer.tmdb),
            (self.imdb, offer.imdb),
            (self.tvdb, offer.tvdb),
        ];
        let mut identified = false;
        for (a, b) in ids {
            if let (Some(wanted), Some(found)) = (a, b) {
                if wanted != found {
                    return ("Conflicting title ID", false);
                }
                identified = true;
            }
        }
        if !identified {
            if parsed
                .title
                .as_deref()
                .is_none_or(|p| words(p) != words(&self.title))
            {
                return ("Title unconfirmed", false);
            }
            if self
                .year
                .zip(parsed.year)
                .is_some_and(|(a, b)| a != i32::from(b))
            {
                return ("Different release year", false);
            }
            if !self.namesake_years.is_empty() {
                let year = parsed.year.map(i32::from);
                if year.is_none()
                    || year != self.year
                    || self
                        .namesake_years
                        .iter()
                        .any(|y| y.is_none() || *y == year)
                {
                    return ("Title shared by multiple catalog records", false);
                }
            }
            if self.episode.is_none() && (self.year.is_none() || parsed.year.is_none()) {
                return ("Release year unconfirmed", false);
            }
        }
        if let Some((s, e)) = self.episode {
            let numbers: Vec<i32> = parsed.episodes.iter().copied().map(i32::from).collect();
            match EpisodeCoverage::compare(
                s,
                Some(e),
                parsed.season.map(i32::from),
                &numbers,
                parsed.kind == MediaKind::SeasonPack,
            ) {
                EpisodeCoverage::Matches => (),
                EpisodeCoverage::Different => return ("Other episode", false),
                EpisodeCoverage::Unconfirmed => return ("Episode unconfirmed", false),
                EpisodeCoverage::IncludesOtherEpisodes => {
                    return ("Includes other episodes", false);
                }
            }
        } else if matches!(parsed.kind, MediaKind::Episode | MediaKind::SeasonPack) {
            return ("TV release", false);
        }
        if identified {
            ("Matched by provider ID", true)
        } else {
            ("Matched by release name", true)
        }
    }
}

fn failure(err: &EngineError) -> &'static str {
    match err {
        EngineError::Login { .. } => "Access refused",
        EngineError::RateLimited { .. }
        | EngineError::Outbound(OutboundError::Status { status: 429, .. }) => "Rate limited",
        EngineError::Outbound(OutboundError::Status {
            status: 401 | 403, ..
        }) => "Access refused",
        EngineError::Outbound(OutboundError::Transport { message, .. })
            if message.to_lowercase().contains("tim") =>
        {
            "Timed out"
        }
        _ => "Unavailable",
    }
}

type SourceJob = (Arc<dyn IndexerSource>, i64, String);
impl Results {
    pub(crate) fn report(
        &mut self,
        connector: &str,
        indexer: Option<i64>,
        name: String,
        status: &str,
    ) {
        self.sources.push(SourceResult {
            connector: connector.into(),
            indexer,
            name,
            status: status.into(),
            returned: 0,
            omitted: 0,
        });
    }
}

pub async fn lookup(
    sources: &[Arc<dyn IndexerSource>],
    target: &Target,
    policy: &Policy,
    lane: &Lane,
    editions: &EditionList,
) -> Results {
    let deadline = Instant::now() + Duration::from_secs(45);
    let mut inventories = Vec::new();
    for group in sources.chunks(4) {
        let mut reads = Vec::new();
        for source in group {
            reads.push(async move {
                let inventory = timeout_at(
                    deadline.min(Instant::now() + Duration::from_secs(10)),
                    source.inventory(),
                )
                .await;
                (source, inventory)
            });
        }
        inventories.extend(join_all(reads).await);
    }
    let mut result = Results::default();
    let mut jobs: Vec<SourceJob> = Vec::new();
    for (source, inventory) in inventories {
        let inventory = match inventory {
            Ok(Ok(inventory)) => inventory,
            other => {
                result.report(
                    source.id(),
                    None,
                    source.name().into(),
                    other
                        .ok()
                        .and_then(Result::err)
                        .as_ref()
                        .map_or("Timed out", failure),
                );
                continue;
            }
        };
        for indexer in inventory.indexers {
            let capable = if target.episode.is_some() {
                indexer.episodes
            } else {
                indexer.movies
            };
            let skip = if capable != Some(true) {
                Some("Unsupported")
            } else if indexer.interactive != Some(true) {
                Some("Unavailable")
            } else if jobs.len() >= SOURCE_LIMIT {
                Some("Source limit reached")
            } else {
                None
            };
            if let Some(status) = skip {
                result.report(source.id(), Some(indexer.id), indexer.name, status)
            } else {
                jobs.push((source.clone(), indexer.id, indexer.name))
            }
        }
    }
    let mut answers = Vec::new();
    for batch in jobs.chunks(4) {
        let mut reads = Vec::new();
        for (source, indexer, name) in batch {
            if Instant::now() >= deadline {
                result.report(
                    source.id(),
                    Some(*indexer),
                    name.clone(),
                    "Search deadline reached",
                );
                continue;
            }
            reads.push(async move {
                let q = IndexerQuery {
                    indexer: *indexer,
                    text: target.query(),
                    title: target.title.clone(),
                    year: target.year,
                    episode: target.episode,
                    tmdb: target.tmdb,
                    tvdb: target.tvdb,
                    imdb: target.imdb,
                    movie: target.episode.is_none(),
                    limit: if source.id() == "prowlarr" {
                        15
                    } else {
                        PER_SOURCE
                    },
                };
                let answer = timeout_at(
                    deadline.min(
                        Instant::now()
                            + Duration::from_secs(
                                source.preferences().timeout_seconds.unwrap_or(18).into(),
                            ),
                    ),
                    source.search(&q),
                )
                .await;
                (source, *indexer, name.clone(), answer)
            });
        }
        answers.extend(join_all(reads).await);
    }
    for (source, indexer, name, answer) in answers {
        let page = match answer {
            Ok(Ok(p)) => p,
            other => {
                result.report(
                    source.id(),
                    Some(indexer),
                    name,
                    other
                        .ok()
                        .and_then(Result::err)
                        .as_ref()
                        .map_or("Timed out", failure),
                );
                continue;
            }
        };
        let returned = page.offers.len();
        let omitted = page.omitted;
        result.sources.push(SourceResult {
            connector: source.id().into(),
            name: name.clone(),
            indexer: Some(indexer),
            status: "Answered".into(),
            returned: returned + page.omitted,
            omitted,
        });
        let prefs = source.preferences();
        for offer in page.offers {
            result.offers.push(score_offer(
                offer,
                (&name, source.id(), indexer, &prefs),
                target,
                policy,
                lane,
                editions,
            ));
        }
    }
    rank(&mut result, OVERALL);
    result
}

pub(super) fn rank(result: &mut Results, limit: usize) {
    result.offers.sort_by(|a, b| {
        let priority = |o: &Offer| {
            (
                o.profile_result.as_deref() == Some("Meets profile"),
                o.score,
            )
        };
        priority(b)
            .cmp(&priority(a))
            .then_with(|| a.priority.cmp(&b.priority))
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.source.cmp(&b.source))
    });
    for omitted in result.offers.drain(limit.min(result.offers.len())..) {
        if let Some(s) = result
            .sources
            .iter_mut()
            .find(|s| s.connector == omitted.connector && s.indexer == Some(omitted.indexer))
        {
            s.omitted += 1;
        }
    }
}

pub(super) fn score_offer(
    offer: IndexerOffer,
    source: (
        &str,
        &str,
        i64,
        &singularr_sdk::indexers::IndexerPreferences,
    ),
    target: &Target,
    policy: &Policy,
    lane: &Lane,
    editions: &EditionList,
) -> Offer {
    let (name, connector, indexer, prefs) = source;
    let parsed = release::parse(&offer.name);
    let (mut identity, mut matches) = target.identity(&offer, &parsed);
    let edition = editions.read_release(&parsed);
    if matches
        && target.edition.as_ref().is_some_and(|e| {
            editions.key_for(e).as_deref() != Some(&edition.key) || !edition.marked
        })
    {
        identity = "Edition unconfirmed or different";
        matches = false;
    }
    let seed_rejection = if matches && prefs.minimum_seeders > 0 {
        match offer
            .attributes
            .get("seeders")
            .and_then(|s| s.parse::<u32>().ok())
        {
            Some(n) if n < prefs.minimum_seeders => Some("Below minimum seeders"),
            None => Some("Seeder count unconfirmed"),
            _ => None,
        }
    } else {
        None
    };
    let verdict = (matches && seed_rejection.is_none()).then(|| {
        let mut ctx = crate::policy::eval_context(offer.size, vec![], target.language.clone());
        ctx.indexer_flags = offer.flags;
        evaluate(policy, lane, &parsed, &ctx)
    });
    Offer {
        name: offer.name,
        source: name.to_owned(),
        priority: prefs.priority,
        connector: connector.to_owned(),
        indexer,
        size: offer.size,
        quality: parsed.quality().map(|q| q.label()),
        edition: edition.marked.then_some(edition.label),
        identity: identity.into(),
        score: verdict.as_ref().map(|v| v.score),
        profile_result: seed_rejection.map(str::to_owned).or_else(|| {
            verdict.map(|v| {
                if v.rank.is_none() {
                    "Quality outside profile"
                } else if v.score < lane.min_score {
                    "Below minimum score"
                } else {
                    "Meets profile"
                }
                .into()
            })
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn offer(name: &str) -> IndexerOffer {
        IndexerOffer {
            item_key: "fixture".into(),
            published: None,
            attributes: Default::default(),
            name: name.into(),
            size: None,
            tmdb: None,
            tvdb: None,
            imdb: None,
            flags: None,
        }
    }
    #[test]
    fn a_qualifying_offer_after_the_display_cut_survives() {
        let mut result = Results::default();
        for n in 0..90 {
            result.offers.push(Offer {
                name: format!("release-{n:02}"),
                source: "feed".into(),
                priority: 25,
                connector: "feed-test".into(),
                indexer: 1,
                size: None,
                quality: None,
                edition: None,
                identity: "Matched by provider ID".into(),
                score: Some(if n == 89 { 1850 } else { 0 }),
                profile_result: Some(
                    if n == 89 {
                        "Meets profile"
                    } else {
                        "Below minimum score"
                    }
                    .into(),
                ),
            });
        }
        result.report("feed-test", Some(1), "feed".into(), "Answered");
        rank(&mut result, 60);
        assert_eq!(result.offers[0].name, "release-89");
        assert_eq!(result.offers.len(), 60);
        assert_eq!(result.sources[0].omitted, 30);
    }
    #[test]
    fn title_identity_and_episode_scope_precede_scoring() {
        let mut t = Target {
            title: "North Road".into(),
            tmdb: 10,
            imdb: Some(33),
            tvdb: None,
            year: Some(2020),
            namesake_years: vec![],
            episode: Some((1, 2)),
            edition: None,
            language: None,
        };
        for (name, expected) in [
            ("North.Road.S01E02.1080p.WEB-DL", "Matched by release name"),
            ("North.Road.S01E01.1080p.WEB-DL", "Other episode"),
            ("North.Road.S01.1080p.WEB-DL", "Includes other episodes"),
            ("Different.Show.S01E02.WEB-DL", "Title unconfirmed"),
        ] {
            assert_eq!(
                t.identity(&offer(name), &release::parse(name)).0,
                expected,
                "{name}"
            );
        }
        let mut candidate = offer("North.Road.S01E02.1080p.WEB-DL");
        candidate.tmdb = Some(10);
        candidate.imdb = Some(44);
        assert_eq!(
            t.identity(&candidate, &release::parse(&candidate.name)),
            ("Conflicting title ID", false)
        );
        t.namesake_years.push(Some(2018));
        let same = offer("North.Road.S01E02.1080p.WEB-DL");
        assert_eq!(
            t.identity(&same, &release::parse(&same.name)),
            ("Title shared by multiple catalog records", false)
        );
        t.namesake_years.clear();
        t.episode = None;
        for (name, expected) in [
            ("North.Road.2020.1080p.BluRay", "Matched by release name"),
            ("North.Road.2010.1080p.BluRay", "Different release year"),
            ("North.Road.1080p.BluRay", "Release year unconfirmed"),
        ] {
            assert_eq!(t.identity(&offer(name), &release::parse(name)).0, expected);
        }
    }
}
