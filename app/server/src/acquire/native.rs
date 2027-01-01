//! Read-only candidate discovery. Library configuration and title identity are resolved by the caller.
//!
//! Every offer, from a live source or from the collected releases, becomes one candidate through
//! [`score_offer`] (`singularr_core::decision::assess`): its identity first, then the library's
//! quality profile and the current file. [`rank`] settles the title of a release name across the
//! sources that offer it and orders the candidates. [`decide`] reads the same candidates for the
//! automatic choice, so the interactive list and the automatic search agree.
//!
//! Prowlarr sets each of its indexers for interactive search, automatic search, or both. The
//! interactive list asks those set for interactive search ([`Asked::Interactive`]); the automatic
//! search asks those set for automatic search ([`Asked::Automatic`]), and the list's automatic
//! choice takes only their offers. A direct feed's inventory sets interactive search alone: both
//! ask it as the list does, and its offers count for the automatic choice.

use futures::future::join_all;
use serde::Serialize;
use singularr_core::decision::{
    self, Candidate, Choice, Holding, Kind, MatchedBy, Profile, Reason, Wanted,
};
use singularr_sdk::{
    error::OutboundError,
    indexers::{IndexerOffer, IndexerPreferences, IndexerQuery, IndexerSource},
    kinds::EngineError,
};
use std::{sync::Arc, time::Duration};
use tokio::time::{Instant, timeout_at};
use utoipa::ToSchema;

const PER_SOURCE: usize = 50;
/// The offers asked of one of a manager's indexers: for a movie or an episode, and for a season,
/// whose answer also lists the releases of its single episodes.
const OF_ONE: usize = 15;
const OF_SEASON: usize = 100;
const OVERALL: usize = 60;
pub(crate) const SOURCE_LIMIT: usize = 24;
/// Why the automatic search does not ask an indexer, and why its choice holds when every offer
/// is of such an indexer: Prowlarr does not set it for automatic search.
pub const NOT_AUTOMATIC: &str = "Not for automatic search";

/// Which indexers a search asks, as Prowlarr sets them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asked {
    /// Those set for interactive search: the interactive list.
    Interactive,
    /// Those set for automatic search: the automatic search.
    Automatic,
}

/// What a search is for: the title, its year and IDs, the episode, the edition asked for.
pub type Target = Wanted;

/// What every offer of one search is judged with: the title, the policy and its hash, the
/// library's quality profile, the edition list and what the library holds.
pub use singularr_core::decision::Judge;

/// One offer as found: the source that gave it and its candidate.
pub struct Found {
    /// The source's name.
    pub source: String,
    pub connector: String,
    pub indexer: i64,
    /// The release's identifier at its source: with `connector` and `indexer`, what a grab
    /// names (`POST /api/v1/titles/{id}/native-grab`).
    pub release: String,
    /// `torrent` or `usenet`: how the release travels, when its link is kept.
    pub protocol: Option<String>,
    /// The automatic choice may take it: its Prowlarr indexer is set for automatic search, or it
    /// comes from a direct feed or the collected releases.
    pub automatic: bool,
    pub candidate: Candidate,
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

/// What one search found: the sources' answers and the candidates, best first.
#[derive(Default)]
pub struct Results {
    pub sources: Vec<SourceResult>,
    pub offers: Vec<Found>,
}

/// Why an offer is or is not taken, in a few words.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReasonView {
    /// `identity` (the title, the episode, the cut), `profile`, `source` or `current` (the
    /// current file).
    pub kind: String,
    pub code: String,
    pub label: String,
    /// The rule an unknown fact leaves undecided, or the comparison with the current file.
    pub detail: Option<String>,
}

/// One part of an offer's score.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PartView {
    /// The rule of the quality profile: `Picture: Dolby Vision`.
    pub label: String,
    pub points: i32,
    /// Why the rule exists.
    pub why: String,
    /// What in the release made it match.
    pub evidence: String,
    /// False: the points are not in the score, the rule read a fact nobody stated.
    pub counted: bool,
    /// The facts it read that nobody stated: `Video codec`.
    pub unknown: Vec<String>,
}

/// One offer with its verdict.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Offer {
    pub name: String,
    pub source: String,
    pub priority: u8,
    pub connector: String,
    pub indexer: i64,
    pub size: Option<u64>,
    pub seeders: Option<u32>,
    pub quality: Option<String>,
    /// The cut the name names; `None` when it names none.
    pub edition: Option<String>,
    /// The words of the name that named the cut.
    pub edition_evidence: Option<String>,
    /// The match, or the first reason against it: `Matched by provider ID`, `Other episode`.
    pub identity: String,
    /// `id`: a provider ID agrees; `name`: the parsed name, year and episode agree.
    pub matched_by: String,
    /// The season and episodes the name gives.
    pub season: Option<i32>,
    pub episodes: Vec<i32>,
    /// The name is a season pack.
    pub full_season: bool,
    /// The episodes a grab of it brings into the library; empty for a movie.
    pub takes: Vec<i32>,
    /// The score in the library's quality profile; `None` for another title, episode or cut.
    pub score: Option<i32>,
    /// Taken by the profile, from a matched identity, over the current file.
    pub accepted: bool,
    /// Every reason it is not taken.
    pub reasons: Vec<ReasonView>,
    /// The score's parts.
    pub parts: Vec<PartView>,
    /// What taking it would do to the current file: `No file held`, `Better quality`.
    pub outcome: Option<ReasonView>,
    /// The release's identifier at its source: with `connector` and `indexer`, what a grab
    /// names (`POST /api/v1/titles/{id}/native-grab`).
    pub release: String,
    /// `torrent` or `usenet`: how the release travels, when its link is kept.
    pub protocol: Option<String>,
}

/// The sources' answers and the offers with their verdicts, best first.
#[derive(Serialize, ToSchema)]
pub struct ResultsView {
    pub sources: Vec<SourceResult>,
    pub offers: Vec<Offer>,
}

/// An offer's verdict, as the answer's interface shows it: `Accepted`; `Unconfirmed` when only
/// its identity stands in its way (it is scored and every reason is about the identity), which
/// a person may settle; else `Refused`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Accepted,
    Unconfirmed,
    Refused,
}

impl Verdict {
    pub fn of(c: &Candidate) -> Verdict {
        if c.accepted {
            Verdict::Accepted
        } else if c.score.is_some()
            && !c.reasons.is_empty()
            && c.reasons.iter().all(|r| r.kind == Kind::Identity)
        {
            Verdict::Unconfirmed
        } else {
            Verdict::Refused
        }
    }

    /// As a grab's record keeps it.
    pub fn as_str(self) -> &'static str {
        match self {
            Verdict::Accepted => "accepted",
            Verdict::Unconfirmed => "unconfirmed",
            Verdict::Refused => "refused",
        }
    }
}

/// The automatic choice among the offers.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DecisionView {
    /// `take` or `hold`.
    pub action: String,
    pub reason: ReasonView,
    /// The offer it takes, or the one that made it hold, by its place in `results.offers`.
    pub offer: Option<usize>,
}

/// A title as an indexer is asked for it: the words release names use for it.
fn asked_title(title: &str) -> String {
    let bare = decision::bare_title(title).0;
    let words = decision::release_words(bare).join(" ");
    if words.is_empty() {
        bare.to_string()
    } else {
        words
    }
}

fn query(w: &Wanted, season: bool) -> String {
    let title = asked_title(&w.title);
    if let Some((s, e)) = w.episode {
        if season {
            format!("{title} S{s:02}")
        } else {
            format!("{title} S{s:02}E{e:02}")
        }
    } else if let Some(y) = w.year {
        format!("{title} {y}")
    } else {
        title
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

pub fn reason_view(r: &decision::Reason) -> ReasonView {
    ReasonView {
        kind: match r.kind {
            Kind::Identity => "identity",
            Kind::Profile => "profile",
            Kind::Source => "source",
            Kind::Current => "current",
        }
        .into(),
        code: r.code.clone(),
        label: r.label.clone(),
        detail: r.detail.clone(),
    }
}

pub(super) fn offer_view(f: &Found) -> Offer {
    let c = &f.candidate;
    let edition = &c.identity.edition;
    Offer {
        name: c.offer.name.clone(),
        source: f.source.clone(),
        priority: c.offer.priority,
        connector: f.connector.clone(),
        indexer: f.indexer,
        size: c.offer.size,
        seeders: c.offer.seeders,
        quality: c.quality.clone(),
        edition: edition.marked.then(|| edition.label.clone()),
        edition_evidence: edition.evidence.clone(),
        identity: c.identity.label.clone(),
        matched_by: match c.identity.by {
            MatchedBy::Id => "id",
            MatchedBy::Name => "name",
        }
        .into(),
        season: c.identity.season,
        episodes: c.identity.episodes.clone(),
        full_season: c.identity.pack,
        takes: c.episodes.clone(),
        score: c.score,
        accepted: c.accepted,
        reasons: c.reasons.iter().map(reason_view).collect(),
        parts: c
            .parts
            .iter()
            .map(|p| PartView {
                label: p.label.clone(),
                points: p.points,
                why: p.why.clone(),
                evidence: p.evidence.clone(),
                counted: p.counted,
                unknown: p.unknown.iter().map(|f| f.label().to_string()).collect(),
            })
            .collect(),
        outcome: c.outcome.as_ref().map(reason_view),
        release: f.release.clone(),
        protocol: f.protocol.clone(),
    }
}

/// One indexer to ask: its source, its id and name, and whether the automatic choice may take
/// its offers.
type SourceJob = (Arc<dyn IndexerSource>, i64, String, bool);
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

    /// The names whose other titles decide an offer (`Identity::asks`), each once.
    pub(crate) fn asks(&self) -> Vec<String> {
        let mut asks: Vec<String> = Vec::new();
        for name in self
            .offers
            .iter()
            .filter_map(|f| f.candidate.identity.asks.as_ref())
        {
            if !asks.contains(name) {
                asks.push(name.clone());
            }
        }
        asks
    }

    /// What the answer shows.
    pub fn view(self) -> ResultsView {
        ResultsView {
            offers: self.offers.iter().map(offer_view).collect(),
            sources: self.sources,
        }
    }
}

/// The reason of a release nothing can be sent for.
pub const NO_LINK_CODE: &str = "no_link";
pub const NO_LINK: &str = "No download link";

/// The accepted releases that came without a download link, after the saved links named each
/// offer's protocol: an automatic search cannot send them, so the best of the others is taken.
/// The offers are ordered again.
pub fn without_link(results: &mut Results) {
    let mut passed = false;
    for found in &mut results.offers {
        let c = &mut found.candidate;
        if found.protocol.is_some() || !c.accepted {
            continue;
        }
        c.reasons.insert(
            0,
            Reason {
                kind: Kind::Source,
                code: NO_LINK_CODE.into(),
                label: NO_LINK.into(),
                detail: None,
            },
        );
        c.accepted = false;
        passed = true;
    }
    if passed {
        results
            .offers
            .sort_by(|a, b| decision::prefer(&a.candidate, &b.candidate));
    }
}

/// The automatic choice among the candidates of one search (`singularr_core::decision::choose`):
/// the profile now with its policy's hash, what the library holds now, the library revision
/// searched at and now. Only the offers the automatic choice may take are candidates (an offer
/// of a Prowlarr indexer not set for automatic search is not); when there were offers and none
/// of them is, it holds on [`NOT_AUTOMATIC`].
pub fn decide(
    results: &Results,
    profile: Option<Profile<'_>>,
    holding: &Holding,
    searched: i64,
    current: i64,
) -> DecisionView {
    // The candidates by their place among the offers.
    let places: Vec<usize> = (0..results.offers.len())
        .filter(|i| results.offers[*i].automatic)
        .collect();
    let candidates: Vec<Candidate> = places
        .iter()
        .map(|i| results.offers[*i].candidate.clone())
        .collect();
    let place = |index: usize| places.get(index).copied();
    match decision::choose(&candidates, profile, holding, searched, current) {
        Choice::Take { index, reason } => DecisionView {
            action: "take".into(),
            reason: reason_view(&reason),
            offer: place(index),
        },
        Choice::Hold { reason, .. }
            if reason.code == "no_releases" && !results.offers.is_empty() =>
        {
            // With only interactive offers, choose saw no candidates to
            // compare against the new reading. Their individual verdicts
            // are still shown, so flag a stale comparison here too.
            let held = holding.fingerprint();
            let (kind, code, label) = if results
                .offers
                .iter()
                .any(|f| f.candidate.basis.held != held)
            {
                ("current", "current_changed", "Current file changed")
            } else {
                ("source", "not_automatic", NOT_AUTOMATIC)
            };
            DecisionView {
                action: "hold".into(),
                reason: ReasonView {
                    kind: kind.into(),
                    code: code.into(),
                    label: label.into(),
                    detail: None,
                },
                offer: None,
            }
        }
        Choice::Hold { reason, index } => {
            // Nothing accepted, and the best release it could have taken was set aside: it failed
            // in its download client before (`acquire::failed`), a schedule passes it over
            // (`acquire::schedule::pass_over`), or it came without a link ([`without_link`]). The hold names that release and why.
            let set_aside = [
                super::failed::CODE,
                super::schedule::TAKEN_BEFORE,
                super::schedule::ANOTHER_EDITION,
                super::schedule::SAME_RELEASE,
                NO_LINK_CODE,
            ];
            let failed = (reason.code == "none_accepted")
                .then(|| {
                    places
                        .iter()
                        .copied()
                        .filter(|i| {
                            let reasons = &results.offers[*i].candidate.reasons;
                            reasons.len() == 1 && set_aside.contains(&reasons[0].code.as_str())
                        })
                        .min_by(|a, b| {
                            decision::prefer(
                                &results.offers[*a].candidate,
                                &results.offers[*b].candidate,
                            )
                        })
                })
                .flatten();
            match failed {
                Some(i) => DecisionView {
                    action: "hold".into(),
                    reason: reason_view(&results.offers[i].candidate.reasons[0]),
                    offer: Some(i),
                },
                None => DecisionView {
                    action: "hold".into(),
                    reason: reason_view(&reason),
                    offer: index.and_then(place),
                },
            }
        }
    }
}

/// Every offer the sources' indexers give for what is searched, judged: the indexers `asked`
/// as Prowlarr sets them, a direct feed's as the list asks them. `season`: they are asked for the
/// episode's whole season.
pub async fn lookup(
    sources: &[Arc<dyn IndexerSource>],
    judge: &Judge<'_>,
    asked: Asked,
    season: bool,
) -> Results {
    let target = judge.wanted;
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
        // A manager sets each indexer for interactive and for automatic search; a direct feed's
        // inventory sets interactive search alone.
        let managed = source.manager().is_some();
        for indexer in inventory.indexers {
            let capable = if target.episode.is_some() {
                indexer.episodes
            } else {
                indexer.movies
            };
            let automatic = !managed || indexer.automatic == Some(true);
            let auto_search = managed && asked == Asked::Automatic;
            let eligible = if auto_search {
                indexer.automatic
            } else {
                indexer.interactive
            };
            let skip = match (capable, eligible) {
                (Some(false), _) => Some("Unsupported"),
                (None, _) | (_, None) => Some("Unverified"),
                (_, Some(false)) if auto_search => Some(NOT_AUTOMATIC),
                (_, Some(false)) => Some("Unavailable"),
                (Some(true), Some(true)) => None,
            };
            let skip = skip.or((jobs.len() >= SOURCE_LIMIT).then_some("Source limit reached"));
            if let Some(status) = skip {
                result.report(source.id(), Some(indexer.id), indexer.name, status)
            } else {
                jobs.push((source.clone(), indexer.id, indexer.name, automatic))
            }
        }
    }
    let mut answers = Vec::new();
    for batch in jobs.chunks(4) {
        let mut reads = Vec::new();
        for (source, indexer, name, automatic) in batch {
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
                    text: query(target, season),
                    title: asked_title(&target.title),
                    year: target.year,
                    episode: target.episode,
                    season,
                    tmdb: target.tmdb.unwrap_or_default(),
                    tvdb: target.tvdb,
                    imdb: target.imdb,
                    movie: target.episode.is_none(),
                    limit: match (source.manager(), season) {
                        (Some(_), true) => OF_SEASON,
                        (Some(_), false) => OF_ONE,
                        (None, _) => PER_SOURCE,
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
                (source, *indexer, name.clone(), *automatic, answer)
            });
        }
        answers.extend(join_all(reads).await);
    }
    for (source, indexer, name, automatic, answer) in answers {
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
        // A manager's indexers have no minimum of their own here. A torrent nobody shares would
        // only wait in the client, so a known count must be at least one.
        let shared = IndexerPreferences {
            minimum_seeders: prefs.minimum_seeders.max(1),
            ..prefs.clone()
        };
        for offer in page.offers {
            let counted = source.manager().is_some() && offer.attributes.contains_key("seeders");
            let prefs = if counted { &shared } else { &prefs };
            let mut found = score_offer(offer, (&name, source.id(), indexer, prefs), judge);
            found.automatic = automatic;
            result.offers.push(found);
        }
    }
    // Keep alternatives until prior client failures have been applied.
    order(&mut result);
    result
}

/// The candidates best first (`singularr_core::decision::prefer`), cut to `limit`: each offer
/// left out counts as omitted on its source. The title of a release name is settled first across
/// the sources that offer it (`singularr_core::decision::settle`).
pub(super) fn rank(result: &mut Results, limit: usize) {
    order(result);
    trim(result, limit, false);
}

fn order(result: &mut Results) {
    decision::settle(result.offers.iter_mut().map(|f| &mut f.candidate));
    result
        .offers
        .sort_by(|a, b| decision::prefer(&a.candidate, &b.candidate));
}

/// The offers whose title waited for the other titles of its name, judged again with them.
pub(crate) fn judge_again(result: &mut Results, judge: &Judge<'_>) {
    for f in &mut result.offers {
        if f.candidate.identity.asks.is_some() {
            f.candidate = decision::assess(judge, &f.candidate.offer);
        }
    }
    order(result);
}

/// A direct source may ignore the requested page size. Apply both live
/// budgets only after the final refusal ordering. Collected releases have
/// their own budget and do not go through this step.
pub(crate) fn limit_live(result: &mut Results) {
    trim(result, OVERALL, true);
}

fn trim(result: &mut Results, limit: usize, live: bool) {
    let mut kept = 0;
    let mut direct = std::collections::HashMap::new();
    result.offers.retain(|offer| {
        let mut within_source = || {
            let count = direct
                .entry((offer.connector.clone(), offer.indexer))
                .or_insert(0);
            *count += 1;
            *count <= PER_SOURCE
        };
        if kept < limit && (!live || within_source()) {
            kept += 1;
            return true;
        }
        if let Some(s) = result
            .sources
            .iter_mut()
            .find(|s| s.connector == offer.connector && s.indexer == Some(offer.indexer))
        {
            s.omitted += 1;
        }
        false
    });
}

/// One offer as a candidate: the same for a live source and for the collected releases.
pub(super) fn score_offer(
    offer: IndexerOffer,
    source: (&str, &str, i64, &IndexerPreferences),
    judge: &Judge<'_>,
) -> Found {
    let (name, connector, indexer, prefs) = source;
    let release = offer.item_key.clone();
    let protocol = offer.link.as_ref().map(|l| l.protocol.clone());
    let seeders = offer
        .attributes
        .get("seeders")
        .and_then(|s| s.parse::<u32>().ok());
    let offered = decision::Offer {
        name: offer.name,
        size: offer.size,
        tmdb: offer.tmdb,
        imdb: offer.imdb,
        tvdb: offer.tvdb,
        flags: offer.flags,
        seeders,
        source: name.to_owned(),
        priority: prefs.priority,
        minimum_seeders: prefs.minimum_seeders,
    };
    Found {
        source: name.to_owned(),
        connector: connector.to_owned(),
        indexer,
        release,
        protocol,
        automatic: true,
        candidate: decision::assess(judge, &offered),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::ActivePolicy;
    use singularr_core::edition::EditionList;

    fn offer(name: &str) -> IndexerOffer {
        IndexerOffer {
            item_key: "fixture".into(),
            published: None,
            attributes: Default::default(),
            name: name.into(),
            size: Some(8_000_000_000),
            tmdb: None,
            tvdb: None,
            imdb: None,
            flags: None,
            link: None,
        }
    }

    fn wanted() -> Wanted {
        Wanted {
            title: "North Road".into(),
            year: Some(2020),
            tmdb: Some(10),
            ..Wanted::default()
        }
    }

    /// The type of the fixture's indexer manager. A second one of the type has its own id.
    const PROWLARR: &str = "prowlarr";
    const SECOND: &str = "prowlarr-2";

    struct Feed(&'static str, usize);

    #[singularr_sdk::async_trait]
    impl IndexerSource for Feed {
        fn id(&self) -> &str {
            self.0
        }

        fn manager(&self) -> Option<&'static str> {
            [PROWLARR, SECOND].contains(&self.0).then_some(PROWLARR)
        }

        async fn inventory(
            &self,
        ) -> Result<singularr_sdk::indexers::IndexerInventory, EngineError> {
            use singularr_sdk::indexers::{Indexer, IndexerInventory};
            let yes = Some(true);
            let no = Some(false);
            let indexer = |id, movies, interactive, automatic| Indexer {
                id,
                name: format!("{}-{id}", self.0),
                protocol: None,
                enabled: true,
                profile_known: true,
                movies,
                shows: None,
                episodes: None,
                unavailable_until: None,
                interactive,
                automatic,
            };
            let indexers = if self.manager().is_some() {
                vec![
                    indexer(1, None, yes, yes),
                    indexer(2, no, yes, yes),
                    indexer(3, yes, None, None),
                    indexer(4, yes, no, no),
                ]
            } else {
                vec![indexer(1, yes, yes, None)]
            };
            Ok(IndexerInventory {
                connector_id: self.0.into(),
                profiles_available: true,
                status_available: true,
                indexers,
            })
        }

        async fn search(
            &self,
            q: &IndexerQuery,
        ) -> Result<singularr_sdk::indexers::IndexerPage, EngineError> {
            assert!(self.manager().is_none(), "ineligible indexer was queried");
            assert_eq!(q.limit, PER_SOURCE);
            let offers = (0..self.1)
                .map(|i| {
                    if i == 89 {
                        offer("North.Road.2020.1080p.BluRay.x265-GRP")
                    } else {
                        offer(&format!(
                            "North.Road.2020.480p.DVDRip.x264-{}G{i:02}",
                            self.0
                        ))
                    }
                })
                .collect();
            Ok(singularr_sdk::indexers::IndexerPage {
                offers,
                omitted: 2,
                ..Default::default()
            })
        }
    }

    #[tokio::test]
    async fn live_limits_follow_scoring_and_keep_unknown_eligibility_separate() {
        let active = ActivePolicy::builtin();
        let judge = Judge {
            wanted: &wanted(),
            policy: &active.policy,
            policy_hash: &active.hash,
            lane: active.policy.lane("movies-hd").unwrap(),
            editions: EditionList::shipped(),
            holding: &Holding::Nothing,
        };
        let feed: Arc<dyn IndexerSource> = Arc::new(Feed("feed-a", 90));
        let mut one = lookup(
            std::slice::from_ref(&feed),
            &judge,
            Asked::Interactive,
            false,
        )
        .await;
        limit_live(&mut one);
        assert_eq!(one.offers.len(), 50);
        assert_eq!(one.sources[0].returned, 92);
        assert_eq!(one.sources[0].omitted, 42);
        assert!(one.offers[0].candidate.accepted);
        let sources: Vec<Arc<dyn IndexerSource>> = vec![
            Arc::new(Feed(PROWLARR, 0)),
            feed,
            Arc::new(Feed("feed-b", 43)),
        ];
        // A second manager of a type is asked by its settings as the first one is.
        let second: Arc<dyn IndexerSource> = Arc::new(Feed(SECOND, 0));
        let one = lookup(
            std::slice::from_ref(&second),
            &judge,
            Asked::Automatic,
            false,
        )
        .await;
        assert_eq!(one.sources[3].status, NOT_AUTOMATIC);
        for asked in [Asked::Interactive, Asked::Automatic] {
            let mut both = lookup(&sources, &judge, asked, false).await;
            limit_live(&mut both);
            assert_eq!(both.sources[0].status, "Unverified");
            assert_eq!(both.sources[1].status, "Unsupported");
            assert_eq!(both.sources[2].status, "Unverified");
            assert_eq!(
                both.sources[3].status,
                if asked == Asked::Interactive {
                    "Unavailable"
                } else {
                    NOT_AUTOMATIC
                }
            );
            assert_eq!(both.offers.len(), 60);
            assert!(both.offers[0].candidate.accepted);
            assert_eq!(both.sources.iter().map(|s| s.omitted).sum::<usize>(), 77);
            for source in &both.sources[4..] {
                let count = both
                    .offers
                    .iter()
                    .filter(|o| o.connector == source.connector)
                    .count();
                assert!(count <= PER_SOURCE);
                assert_eq!(source.returned, count + source.omitted);
            }
        }
    }

    #[test]
    fn a_qualifying_offer_after_the_display_cut_survives() {
        let active = ActivePolicy::builtin();
        let lane = active.policy.lane("movies-hd").unwrap();
        let w = wanted();
        let judge = Judge {
            wanted: &w,
            policy: &active.policy,
            policy_hash: &active.hash,
            lane,
            editions: EditionList::shipped(),
            holding: &Holding::Nothing,
        };
        let prefs = IndexerPreferences::default();
        let mut result = Results::default();
        for n in 0..90 {
            let name = if n == 89 {
                "North.Road.2020.1080p.BluRay.x265-GRP".to_string()
            } else {
                format!("North.Road.2020.480p.DVDRip.x264-G{n:02}")
            };
            result.offers.push(score_offer(
                offer(&name),
                ("feed", "feed-test", 1, &prefs),
                &judge,
            ));
        }
        result.report("feed-test", Some(1), "feed".into(), "Answered");
        rank(&mut result, 60);
        assert_eq!(
            result.offers[0].candidate.offer.name,
            "North.Road.2020.1080p.BluRay.x265-GRP"
        );
        assert!(result.offers[0].candidate.accepted);
        assert_eq!(result.offers.len(), 60);
        assert_eq!(result.sources[0].omitted, 30);
        let profile = Profile {
            lane,
            policy: &active.hash,
        };
        let d = decide(&result, Some(profile), &Holding::Nothing, 1, 1);
        assert_eq!((d.action.as_str(), d.offer), ("take", Some(0)));
        assert_eq!(d.reason.label, "No file held");
        let view = result.view();
        assert_eq!(view.offers[0].identity, "Matched by release name");
        assert_eq!(view.offers[0].matched_by, "name");
        assert!(view.offers[0].accepted && view.offers[0].reasons.is_empty());
        assert!(
            view.offers[0]
                .parts
                .iter()
                .any(|p| p.label == "HEVC" && p.points == 100 && p.counted)
        );
        assert!(!view.offers[1].accepted);
        assert_eq!(view.offers[1].reasons[0].label, "Not in quality profile");
    }

    #[test]
    fn ranking_settles_one_release_name_across_sources() {
        let active = ActivePolicy::builtin();
        let lane = active.policy.lane("movies-hd").unwrap();
        // The catalog knows a namesake without a year: a copy matched by name could be either.
        let w = Wanted {
            namesake_years: vec![None],
            ..wanted()
        };
        let judge = Judge {
            wanted: &w,
            policy: &active.policy,
            policy_hash: &active.hash,
            lane,
            editions: EditionList::shipped(),
            holding: &Holding::Nothing,
        };
        let name = "North.Road.2020.1080p.BluRay.x265-GRP";
        let text = IndexerPreferences {
            priority: 10,
            ..IndexerPreferences::default()
        };
        let with_ids = IndexerPreferences {
            priority: 30,
            ..IndexerPreferences::default()
        };
        let mut identified = offer(name);
        identified.tmdb = Some(10);
        let mut result = Results::default();
        result.offers.push(score_offer(
            offer(name),
            ("Text", "feed-text", 1, &text),
            &judge,
        ));
        result.offers.push(score_offer(
            identified,
            ("Identified", "feed-ids", 1, &with_ids),
            &judge,
        ));
        assert!(result.offers[0].candidate.contends());
        // The other source's provider ID confirms the copy of the preferred source, which is
        // then taken.
        rank(&mut result, 60);
        let first = &result.offers[0];
        assert_eq!(first.source, "Text");
        assert!(first.candidate.accepted, "{:?}", first.candidate.reasons);
        let profile = Profile {
            lane,
            policy: &active.hash,
        };
        let d = decide(&result, Some(profile), &Holding::Nothing, 1, 1);
        assert_eq!((d.action.as_str(), d.offer), ("take", Some(0)));
        assert_eq!(result.view().offers[0].matched_by, "id");
    }

    #[test]
    fn seeders_below_the_source_s_minimum_refuse_a_release() {
        let active = ActivePolicy::builtin();
        let lane = active.policy.lane("movies-hd").unwrap();
        let w = wanted();
        let judge = Judge {
            wanted: &w,
            policy: &active.policy,
            policy_hash: &active.hash,
            lane,
            editions: EditionList::shipped(),
            holding: &Holding::Nothing,
        };
        let prefs = IndexerPreferences {
            minimum_seeders: 4,
            ..IndexerPreferences::default()
        };
        let mut few = offer("North.Road.2020.1080p.BluRay.x265-GRP");
        few.attributes.insert("seeders".into(), "3".into());
        let found = score_offer(few, ("Torrents", "feed-a", 1, &prefs), &judge);
        assert!(!found.candidate.accepted);
        assert!(found.candidate.score.is_some());
        assert_eq!(found.candidate.reasons[0].label, "Below minimum seeders");
        let silent = score_offer(
            offer("North.Road.2020.1080p.BluRay.x265-GRP"),
            ("Torrents", "feed-a", 1, &prefs),
            &judge,
        );
        assert_eq!(silent.candidate.reasons[0].label, "Seeder count unknown");
    }

    /// The automatic choice takes only an offer it may take, named by its place among every
    /// offer; when there are offers and it may take none, it holds on why.
    #[test]
    fn the_automatic_choice_skips_offers_not_set_for_automatic_search() {
        let active = ActivePolicy::builtin();
        let lane = active.policy.lane("movies-hd").unwrap();
        let w = wanted();
        let judge = Judge {
            wanted: &w,
            policy: &active.policy,
            policy_hash: &active.hash,
            lane,
            editions: EditionList::shipped(),
            holding: &Holding::Nothing,
        };
        let prefs = IndexerPreferences::default();
        let mut result = Results::default();
        for group in ["GRP", "OTHER"] {
            let name = format!("North.Road.2020.1080p.BluRay.x265-{group}");
            result.offers.push(score_offer(
                offer(&name),
                ("Prowlarr", "prowlarr", 1, &prefs),
                &judge,
            ));
        }
        rank(&mut result, 60);
        let profile = || Profile {
            lane,
            policy: &active.hash,
        };
        let d = decide(&result, Some(profile()), &Holding::Nothing, 1, 1);
        assert_eq!((d.action.as_str(), d.offer), ("take", Some(0)));
        result.offers[0].automatic = false;
        let d = decide(&result, Some(profile()), &Holding::Nothing, 1, 1);
        assert_eq!((d.action.as_str(), d.offer), ("take", Some(1)));
        result.offers[1].automatic = false;
        let d = decide(&result, Some(profile()), &Holding::Nothing, 1, 1);
        assert_eq!(
            (d.action.as_str(), d.reason.code.as_str(), d.offer),
            ("hold", "not_automatic", None)
        );
        assert_eq!(d.reason.label, NOT_AUTOMATIC);
        let d = decide(
            &Results::default(),
            Some(profile()),
            &Holding::Nothing,
            1,
            1,
        );
        assert_eq!(d.reason.code, "no_releases");
    }
}
