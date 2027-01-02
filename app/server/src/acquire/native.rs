//! Read-only candidate discovery. Library configuration and title identity are resolved by the caller.
//!
//! Every offer, from a live source or from the collected releases, becomes one candidate through
//! [`score_offer`] (`singularr_core::decision::assess`): its identity first, then the library's
//! quality profile and the current file. [`order`] settles the title of a release name across the
//! sources that offer it and orders the candidates. [`decide`] reads the same candidates for the
//! automatic choice, so the interactive list and the automatic search agree.
//!
//! No release an indexer sends is left out (the owner, 2 January 2027): every one is judged, listed
//! and open to the automatic choice. Each indexer is asked by the title's words and, where it takes
//! them, by its numbers, page after page ([`PAGES`]).
//!
//! Prowlarr sets each of its indexers for interactive search, automatic search, or both. The
//! interactive list asks those set for interactive search ([`Asked::Interactive`]); the automatic
//! search asks those set for automatic search ([`Asked::Automatic`]), and the list's automatic
//! choice takes only their offers. A direct feed's inventory sets interactive search alone: both
//! ask it as the list does, and its offers count for the automatic choice.

use futures::{
    FutureExt, StreamExt,
    future::{BoxFuture, join},
    stream,
};
use serde::Serialize;
use singularr_core::decision::{
    self, Candidate, Choice, Holding, Kind, MatchedBy, Profile, Reason, Wanted,
};
use singularr_sdk::{
    error::OutboundError,
    indexers::{
        IndexerOffer, IndexerPreferences, IndexerQuery, IndexerSource, SearchBy, SearchShape,
    },
    kinds::EngineError,
};
use std::{collections::HashSet, sync::Arc, time::Duration};
use tokio::time::{Instant, timeout_at};
use utoipa::ToSchema;

/// The releases asked for at once.
const PAGE: usize = 100;
/// The pages read of one indexer for one way of asking. An indexer with still more says so
/// ([`SourceResult::more`]).
const PAGES: usize = 10;
/// The indexers asked at the same time.
const AT_ONCE: usize = 12;
/// How long one search may take. The page waits 90 seconds for its answer.
const SEARCH_TIME: Duration = Duration::from_secs(60);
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
    /// The releases it gave, all of them in the list.
    pub returned: usize,
    /// It has more than it gave in the time of a search.
    pub more: bool,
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

/// One indexer to ask.
struct SourceJob {
    source: Arc<dyn IndexerSource>,
    indexer: i64,
    name: String,
    /// The automatic choice may take its offers.
    automatic: bool,
    takes: SearchShape,
}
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
            more: false,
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
    let deadline = Instant::now() + SEARCH_TIME;
    let reads: Vec<BoxFuture<'_, _>> = sources
        .iter()
        .map(|source| {
            async move {
                let until = deadline.min(Instant::now() + Duration::from_secs(10));
                (source, timeout_at(until, source.inventory()).await)
            }
            .boxed()
        })
        .collect();
    let inventories: Vec<_> = stream::iter(reads).buffered(AT_ONCE).collect().await;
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
            if let Some(status) = skip {
                result.report(source.id(), Some(indexer.id), indexer.name, status)
            } else {
                jobs.push(SourceJob {
                    source: source.clone(),
                    indexer: indexer.id,
                    name: indexer.name,
                    automatic,
                    takes: indexer.takes,
                })
            }
        }
    }
    let asks: Vec<BoxFuture<'_, (SourceJob, Read)>> = jobs
        .into_iter()
        .map(|job| {
            async move {
                let read = ask(&job, target, season, asked, deadline).await;
                (job, read)
            }
            .boxed()
        })
        .collect();
    let answers: Vec<_> = stream::iter(asks).buffered(AT_ONCE).collect().await;
    for (job, read) in answers {
        let SourceJob {
            source,
            indexer,
            name,
            automatic,
            ..
        } = job;
        if let (true, Some(failed)) = (read.offers.is_empty(), read.failure) {
            result.report(source.id(), Some(indexer), name, failed);
            continue;
        }
        result.sources.push(SourceResult {
            connector: source.id().into(),
            name: name.clone(),
            indexer: Some(indexer),
            status: "Answered".into(),
            returned: read.offers.len(),
            more: read.more,
        });
        let prefs = source.preferences();
        // A manager's indexers have no minimum of their own here. A torrent nobody shares would
        // only wait in the client, so a known count must be at least one.
        let shared = IndexerPreferences {
            minimum_seeders: prefs.minimum_seeders.max(1),
            ..prefs.clone()
        };
        for (n, offer) in read.offers.into_iter().enumerate() {
            // A popular title has some thousand releases: others get their turn in between.
            if n % 64 == 63 {
                tokio::task::yield_now().await;
            }
            let counted = source.manager().is_some() && offer.attributes.contains_key("seeders");
            let prefs = if counted { &shared } else { &prefs };
            let mut found = score_offer(offer, (&name, source.id(), indexer, prefs), judge);
            found.automatic = automatic;
            result.offers.push(found);
        }
    }
    order(&mut result);
    result
}

/// What one indexer gave for one search.
#[derive(Default)]
struct Read {
    offers: Vec<IndexerOffer>,
    /// There is more than this: it stopped at the last page a search reads, or a later page failed.
    more: bool,
    /// Why it did not answer in full.
    failure: Option<&'static str>,
}

impl Read {
    /// Both ways of asking in one: a release either found is there once.
    fn with(mut self, other: Read) -> Read {
        let seen: HashSet<String> = self.offers.iter().map(|o| o.item_key.clone()).collect();
        self.offers.extend(
            other
                .offers
                .into_iter()
                .filter(|o| !seen.contains(&o.item_key)),
        );
        let failure = self.failure.or(other.failure);
        let part = failure.is_some() && !self.offers.is_empty();
        Read {
            more: self.more || other.more || part,
            failure,
            offers: self.offers,
        }
    }
}

/// One indexer asked by the title's words and, where it takes them, by its numbers. What one way
/// found stays when the other fails.
async fn ask(
    job: &SourceJob,
    target: &Wanted,
    season: bool,
    asked: Asked,
    deadline: Instant,
) -> Read {
    if Instant::now() >= deadline {
        return Read {
            failure: Some("Search deadline reached"),
            ..Read::default()
        };
    }
    let source = &job.source;
    let words = IndexerQuery {
        indexer: job.indexer,
        text: query(target, season),
        title: asked_title(&target.title),
        year: target.year,
        episode: target.episode,
        season,
        tmdb: target.tmdb.unwrap_or_default(),
        tvdb: target.tvdb,
        imdb: target.imdb,
        movie: target.episode.is_none(),
        by: SearchBy::Words,
        offset: 0,
        limit: job.takes.page.map_or(PAGE, |n| n.clamp(1, PAGE)),
    };
    let takes = if words.movie {
        job.takes.movie
    } else {
        job.takes.episode
    };
    let ids = IndexerQuery {
        by: SearchBy::Ids,
        imdb: words.imdb.filter(|_| takes.imdb),
        tmdb: if takes.tmdb { words.tmdb } else { 0 },
        tvdb: words.tvdb.filter(|_| takes.tvdb),
        ..words.clone()
    };
    let time = source.preferences().timeout_seconds.unwrap_or(18);
    let until = deadline.min(Instant::now() + Duration::from_secs(time.into()));
    if ids.imdb.is_none() && ids.tmdb == 0 && ids.tvdb.is_none() {
        return pages(source, words, until).await;
    }
    let (ids, words) = if source.manager().is_some() {
        join(pages(source, ids, until), pages(source, words, until)).await
    } else {
        // A direct feed's account counts its queries: one after the other, the numbers first, and
        // the automatic search asks by words only where the numbers found nothing.
        let first = pages(source, ids, until).await;
        if asked == Asked::Automatic && !first.offers.is_empty() {
            return first;
        }
        (first, pages(source, words, until).await)
    };
    ids.with(words)
}

/// Every release of one query, page after page. What came before a failure is kept.
async fn pages(source: &Arc<dyn IndexerSource>, mut q: IndexerQuery, until: Instant) -> Read {
    let mut read = Read::default();
    let mut seen = HashSet::new();
    for _ in 0..PAGES {
        let page = match timeout_at(until, source.search(&q)).await {
            Ok(Ok(page)) => page,
            other => {
                let error = other.ok().and_then(Result::err);
                read.failure = Some(error.as_ref().map_or("Timed out", failure));
                read.more = !read.offers.is_empty();
                return read;
            }
        };
        let (known, sent) = (
            seen.len(),
            page.offers.len() + page.malformed + page.omitted,
        );
        for offer in page.offers {
            if seen.insert(offer.item_key.clone()) {
                read.offers.push(offer);
            }
        }
        // An indexer that does not know pages sends the same one again.
        if page.has_more != Some(true) || seen.len() == known {
            read.more |= page.omitted > 0;
            return read;
        }
        q.offset += sent;
    }
    read.more = true;
    read
}

/// The candidates best first (`singularr_core::decision::prefer`). The title of a release name is
/// settled first across the sources that offer it (`singularr_core::decision::settle`).
pub(super) fn order(result: &mut Results) {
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
    use singularr_sdk::indexers::SearchIds;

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

    fn indexer(id: i64, name: String) -> singularr_sdk::indexers::Indexer {
        singularr_sdk::indexers::Indexer {
            id,
            name,
            protocol: None,
            enabled: true,
            profile_known: true,
            movies: Some(true),
            shows: None,
            episodes: None,
            unavailable_until: None,
            interactive: Some(true),
            automatic: None,
            takes: SearchShape::default(),
        }
    }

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
            let set = |id, movies, interactive, automatic| Indexer {
                movies,
                interactive,
                automatic,
                ..indexer(id, format!("{}-{id}", self.0))
            };
            let indexers = if self.manager().is_some() {
                vec![
                    set(1, None, yes, yes),
                    set(2, no, yes, yes),
                    set(3, yes, None, None),
                    set(4, yes, no, no),
                ]
            } else {
                vec![set(1, yes, yes, None)]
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
            assert_eq!((q.limit, q.offset, q.by), (PAGE, 0, SearchBy::Words));
            let offers = (0..self.1)
                .map(|i| IndexerOffer {
                    item_key: format!("{i}"),
                    ..if i == 89 {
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
                ..Default::default()
            })
        }
    }

    #[tokio::test]
    async fn a_search_lists_every_release_and_keeps_unknown_eligibility_separate() {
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
        let one = lookup(
            std::slice::from_ref(&feed),
            &judge,
            Asked::Interactive,
            false,
        )
        .await;
        assert_eq!(one.offers.len(), 90);
        assert_eq!((one.sources[0].returned, one.sources[0].more), (90, false));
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
            let both = lookup(&sources, &judge, asked, false).await;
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
            assert_eq!(both.offers.len(), 133);
            assert!(both.offers[0].candidate.accepted);
            for source in &both.sources[4..] {
                let count = both
                    .offers
                    .iter()
                    .filter(|o| o.connector == source.connector)
                    .count();
                assert_eq!(source.returned, count);
            }
        }
    }

    /// What an indexer of [`Site`] gives for one way of asking: pages of release keys, and
    /// whether it fails after them.
    #[derive(Clone, Default)]
    struct Ways {
        words: Vec<Vec<&'static str>>,
        ids: Vec<Vec<&'static str>>,
        words_fail: bool,
        ids_fail: bool,
        /// It sends its first page whatever page is asked for.
        repeats: bool,
    }

    /// Indexers that differ in what they take and how much they have, behind a manager or as a
    /// direct feed.
    struct Site {
        managed: bool,
        indexers: Vec<(SearchShape, Ways)>,
        asked: std::sync::Mutex<Vec<IndexerQuery>>,
    }

    impl Site {
        fn of(indexers: Vec<(SearchShape, Ways)>) -> Arc<Site> {
            Arc::new(Site {
                managed: true,
                indexers,
                asked: Default::default(),
            })
        }

        async fn find(self: &Arc<Self>) -> Results {
            self.find_as(Asked::Interactive).await
        }

        async fn find_as(self: &Arc<Self>, asked: Asked) -> Results {
            let active = ActivePolicy::builtin();
            let judge = Judge {
                wanted: &Wanted {
                    imdb: Some(77),
                    ..wanted()
                },
                policy: &active.policy,
                policy_hash: &active.hash,
                lane: active.policy.lane("movies-hd").unwrap(),
                editions: EditionList::shipped(),
                holding: &Holding::Nothing,
            };
            let source: Arc<dyn IndexerSource> = self.clone();
            lookup(&[source], &judge, asked, false).await
        }
    }

    #[singularr_sdk::async_trait]
    impl IndexerSource for Site {
        fn id(&self) -> &str {
            PROWLARR
        }

        fn manager(&self) -> Option<&'static str> {
            self.managed.then_some(PROWLARR)
        }

        async fn inventory(
            &self,
        ) -> Result<singularr_sdk::indexers::IndexerInventory, EngineError> {
            Ok(singularr_sdk::indexers::IndexerInventory {
                connector_id: PROWLARR.into(),
                profiles_available: true,
                status_available: true,
                indexers: (1..)
                    .zip(&self.indexers)
                    .map(|(id, (takes, _))| singularr_sdk::indexers::Indexer {
                        takes: *takes,
                        ..indexer(id, format!("site-{id}"))
                    })
                    .collect(),
            })
        }

        async fn search(
            &self,
            q: &IndexerQuery,
        ) -> Result<singularr_sdk::indexers::IndexerPage, EngineError> {
            self.asked.lock().unwrap().push(q.clone());
            let ways = &self.indexers[q.indexer as usize - 1].1;
            let (pages, fails) = match q.by {
                SearchBy::Words => (&ways.words, ways.words_fail),
                SearchBy::Ids => (&ways.ids, ways.ids_fail),
            };
            // The pages of a site are all of the size it was asked for, but the last.
            let n = if ways.repeats { 0 } else { q.offset / q.limit };
            let Some(page) = pages.get(n) else {
                return if fails {
                    Err(EngineError::RateLimited { seconds: 60 })
                } else {
                    Ok(Default::default())
                };
            };
            Ok(singularr_sdk::indexers::IndexerPage {
                offers: page
                    .iter()
                    .map(|key| IndexerOffer {
                        item_key: (*key).into(),
                        ..offer(&format!("North.Road.2020.1080p.BluRay.x265-{key}"))
                    })
                    .collect(),
                has_more: Some(ways.repeats || fails || n + 1 < pages.len()),
                ..Default::default()
            })
        }
    }

    fn by_page(page: usize) -> SearchShape {
        SearchShape {
            page: Some(page),
            ..SearchShape::default()
        }
    }

    /// An indexer that takes these numbers of a movie.
    fn by_number(imdb: bool, tmdb: bool) -> SearchShape {
        SearchShape {
            movie: SearchIds {
                imdb,
                tmdb,
                tvdb: false,
            },
            ..by_page(2)
        }
    }

    fn keys(r: &Results) -> Vec<&str> {
        let mut keys: Vec<_> = r.offers.iter().map(|o| o.release.as_str()).collect();
        keys.sort_unstable();
        keys
    }

    #[tokio::test]
    async fn an_indexer_is_read_to_its_last_page() {
        let three = Ways {
            words: vec![vec!["a", "b"], vec!["c", "d"], vec!["e"]],
            ..Ways::default()
        };
        let site = Site::of(vec![(by_page(2), three)]);
        let found = site.find().await;
        assert_eq!(keys(&found), ["a", "b", "c", "d", "e"]);
        assert_eq!(
            (found.sources[0].returned, found.sources[0].more),
            (5, false)
        );
        let offsets: Vec<_> = site
            .asked
            .lock()
            .unwrap()
            .iter()
            .map(|q| q.offset)
            .collect();
        assert_eq!(offsets, [0, 2, 4]);

        // One that does not know pages sends the first one again: it ends there.
        let again = Ways {
            words: vec![vec!["a", "b"]],
            repeats: true,
            ..Ways::default()
        };
        let site = Site::of(vec![(by_page(2), again)]);
        let found = site.find().await;
        assert_eq!(keys(&found), ["a", "b"]);
        assert!(!found.sources[0].more);
        assert_eq!(site.asked.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn an_indexer_with_more_than_a_search_reads_says_so() {
        // Two names a page, eleven pages: the last one is not read.
        const NAMES: [&str; 22] = [
            "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p", "q",
            "r", "s", "t", "u", "v",
        ];
        let long = Ways {
            words: NAMES.chunks(2).map(<[_]>::to_vec).collect(),
            ..Ways::default()
        };
        let found = Site::of(vec![(by_page(2), long)]).find().await;
        assert_eq!(
            (found.sources[0].returned, found.sources[0].more),
            (2 * PAGES, true)
        );
    }

    #[tokio::test]
    async fn an_indexer_is_asked_by_the_numbers_it_takes_and_by_words() {
        let ways = Ways {
            words: vec![vec!["a", "b"]],
            ids: vec![vec!["b", "c"]],
            ..Ways::default()
        };
        let site = Site::of(vec![
            (by_number(true, false), ways.clone()),
            (by_page(2), ways),
        ]);
        let found = site.find().await;
        // A release both ways found is there once.
        assert_eq!(found.sources[0].returned, 3);
        assert_eq!(found.sources[1].returned, 2);
        let asked = site.asked.lock().unwrap();
        let ids: Vec<_> = asked.iter().filter(|q| q.by == SearchBy::Ids).collect();
        // An indexer that gets a number it does not take finds nothing at all.
        assert_eq!(ids.len(), 1);
        assert_eq!(
            (ids[0].indexer, ids[0].imdb, ids[0].tmdb, ids[0].tvdb),
            (1, Some(77), 0, None)
        );
        assert_eq!(asked.iter().filter(|q| q.by == SearchBy::Words).count(), 2);
    }

    /// The account of a direct feed counts its queries.
    #[tokio::test]
    async fn the_automatic_search_asks_a_direct_feed_by_words_only_where_numbers_find_nothing() {
        let both = Ways {
            words: vec![vec!["a"]],
            ids: vec![vec!["b"]],
            ..Ways::default()
        };
        let unlinked = Ways {
            ids: Vec::new(),
            ..both.clone()
        };
        for (ways, asked, found, queries) in [
            (both.clone(), Asked::Interactive, vec!["a", "b"], 2),
            (both, Asked::Automatic, vec!["b"], 1),
            (unlinked, Asked::Automatic, vec!["a"], 2),
        ] {
            let site = Arc::new(Site {
                managed: false,
                indexers: vec![(by_number(true, true), ways)],
                asked: Default::default(),
            });
            assert_eq!(keys(&site.find_as(asked).await), found);
            assert_eq!(site.asked.lock().unwrap().len(), queries);
        }
    }

    #[tokio::test]
    async fn what_came_before_a_failure_is_listed() {
        let numbers_fail = Ways {
            words: vec![vec!["a", "b"]],
            ids_fail: true,
            ..Ways::default()
        };
        let second_page_fails = Ways {
            words: vec![vec!["c", "d"]],
            words_fail: true,
            ..Ways::default()
        };
        let all_fails = Ways {
            words_fail: true,
            ..Ways::default()
        };
        let found = Site::of(vec![
            (by_number(true, true), numbers_fail),
            (by_page(2), second_page_fails),
            (by_page(2), all_fails),
        ])
        .find()
        .await;
        assert_eq!(keys(&found), ["a", "b", "c", "d"]);
        let told: Vec<_> = found
            .sources
            .iter()
            .map(|s| (s.status.as_str(), s.returned, s.more))
            .collect();
        assert_eq!(told[0], ("Answered", 2, true));
        assert_eq!(told[1], ("Answered", 2, true));
        assert_ne!(told[2].0, "Answered");
        assert_eq!((told[2].1, told[2].2), (0, false));
    }

    #[tokio::test]
    async fn every_indexer_is_asked_however_many_there_are() {
        let one = Ways {
            words: vec![vec!["a"]],
            ..Ways::default()
        };
        let site = Site::of(vec![(by_page(100), one); 40]);
        let found = site.find().await;
        assert_eq!(found.sources.len(), 40);
        assert!(found.sources.iter().all(|s| s.status == "Answered"));
        assert_eq!(found.offers.len(), 40);
    }

    #[test]
    fn the_best_of_a_long_list_comes_first() {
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
        order(&mut result);
        assert_eq!(
            result.offers[0].candidate.offer.name,
            "North.Road.2020.1080p.BluRay.x265-GRP"
        );
        assert!(result.offers[0].candidate.accepted);
        assert_eq!(result.offers.len(), 90);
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
        order(&mut result);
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
        order(&mut result);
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
