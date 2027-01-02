//! The searches a Native library makes by itself (`acquire::schedule`), for the owner's schedule.
//!
//! A pass a minute, one library after another and one search at a time:
//! 1. The titles due are read: each monitored movie that is out and each monitored episode that
//!    has aired, with nothing of it held, is wanted. So is one held below its quality target,
//!    when the owner turned upgrades on. An episode counts from the start of its air date for
//!    the collected releases, and once that day has ended everywhere for the live source.
//! 2. The releases collected since the last pass are held against them. A scope one may fit is
//!    searched among the collected releases: no indexer is asked.
//! 3. The scope whose turn it is goes to the live source, within the day's limit.
//!
//! Between two passes the titles still due are read on, without a search ([`read_on`]): the first
//! reading of a large library waits for nothing.
//!
//! Each search is the one a press starts, with its decision, checks and grab
//! (`automatic::for_schedule`). A trial sends nothing, and a better file it sent for still asks at
//! its import, unless the library replaces by itself (`import::replacements`). They run
//! where the jobs run. While the workspace waits after a restore, nothing is searched.
use super::Runtime;
use super::automatic as native_auto;
use super::search::target;
use crate::acquire::eligibility;
use crate::acquire::schedule::{self, Check, Due, Missing, NONE, Names, Schedule, TRIAL, Turn};
use crate::acquire::wanted::{self, Chosen, below_target, holding, show_holding};
use crate::catalog::cuts;
use crate::catalog::defined::{self, DefinedLibrary};
use crate::catalog::model::TitleKind;
use crate::catalog::own;
use crate::catalog::store::{self, show_choices};
use crate::core::auth::Caller;
use crate::core::error::{AppError, AppResult};
use chrono::{DateTime, NaiveDate, Utc};
use futures::StreamExt;
use singularr_core::airing::{begins, day, ended};
use singularr_core::decision::Holding;
use singularr_core::edition::EditionList;
use std::time::Duration;
use tokio::task::JoinHandle;
use tokio::time::Instant;

/// Who starts a schedule's search, as the journal keeps it (`user:scheduled-search`).
pub const SCHEDULE: &str = "scheduled-search";
/// Between two passes.
const EVERY: Duration = Duration::from_secs(60);
/// How long the titles of one library are read before the searches and the next library have their
/// turn.
const READING: Duration = Duration::from_secs(20);
/// The titles looked up together, and those read at a time: fewer than the calls TMDB takes at
/// once, so a page keeps its turn.
const TITLES: i64 = 200;
const AT_ONCE: usize = 6;
/// The searches of the collected releases one pass takes in one library.
const COLLECTED: i64 = 20;
/// The scopes one pass looks at for its one live search: one held uses no turn.
const LIVE: i64 = 10;
/// How long a title read is good for, and how long one that could not be read waits.
const READ_AGAIN: chrono::Duration = chrono::Duration::hours(6);
const UNREAD_AGAIN: chrono::Duration = chrono::Duration::minutes(30);
/// Why a library whose files nothing lists yet is not searched for.
pub const UNREAD_LIBRARY: &str =
    "This library's folders are being read. Searches start when that is done.";

/// What one pass did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Passed {
    /// Titles read, and whether more are due.
    pub titles: usize,
    pub more: bool,
    /// Searches of the collected releases, and of the live source.
    pub collected: usize,
    pub live: usize,
    /// Releases sent, and those a trial would have sent.
    pub taken: usize,
    pub trial: usize,
}

fn searcher() -> Caller {
    Caller::Owner {
        email: SCHEDULE.to_string(),
    }
}

/// One pass over every library with a schedule. A library that fails does not stop the next.
pub async fn pass(s: &impl Runtime) -> AppResult<Passed> {
    schedule::prune(s.pool()).await?;
    round(s, true).await
}

/// Read the titles still due, in every library with a schedule. Nothing is searched.
pub async fn read_on(s: &impl Runtime) -> AppResult<Passed> {
    round(s, false).await
}

async fn round(s: &impl Runtime, searches: bool) -> AppResult<Passed> {
    let mut out = Passed::default();
    let schedules = schedule::active(s.pool()).await?;
    if schedules.is_empty() {
        return Ok(out);
    }
    if crate::core::hold::held(s.pool()).await?.is_some() {
        return Ok(out);
    }
    for schedule in schedules {
        let problem = match one_library(s, &schedule, searches, &mut out).await {
            Ok(problem) => problem,
            Err(e) => {
                tracing::warn!(library = %schedule.library_id, error = %e, "a library's scheduled searches did not run");
                Some(super::reason(e))
            }
        };
        schedule::passed(s.pool(), &schedule.library_id, problem.as_deref()).await?;
    }
    Ok(out)
}

/// One library's part of a pass, or why it searches nothing.
async fn one_library(
    s: &impl Runtime,
    schedule: &Schedule,
    searches: bool,
    out: &mut Passed,
) -> AppResult<Option<String>> {
    let library = {
        let mut conn = s.pool().acquire().await?;
        defined::read(&mut conn, &schedule.library_id).await?
    };
    let Some(library) = library else {
        return Ok(None);
    };
    if !s.config().sync.enabled {
        return Ok(Some("Integration sync is off".into()));
    }
    let kind = match library.definition.kind.as_str() {
        "movie" => TitleKind::Movie,
        "show" => TitleKind::Show,
        _ => return Ok(Some("Not a movie or series library".into())),
    };
    if let Err(block) = eligibility::profile(&library, None, kind, &s.policy().current().policy) {
        return Ok(Some(native_auto::background_reason(block).into()));
    }
    let caller = searcher();
    if schedule.mode != TRIAL
        && let Some(problem) = native_auto::sendable(s, &caller)
    {
        return Ok(Some(problem.detail.unwrap_or(problem.title)));
    }
    // Before its folders were read once, or a media server listed them, nothing says what is there:
    // all of it would read as missing, and be downloaded again.
    if store::native_section(s.pool(), &library.id)
        .await?
        .is_none()
        || store::native_being_read(s.pool(), &library.id).await?
    {
        return Ok(Some(UNREAD_LIBRARY.into()));
    }
    schedule::settle_failed(s.pool(), &library.id).await?;
    let problem = read_titles(s, &library, kind, schedule.upgrades, out).await?;
    if !searches {
        return Ok(problem);
    }
    schedule::match_collected(s.pool(), schedule).await?;
    for check in schedule::collected_due(s.pool(), &library.id, COLLECTED).await? {
        if schedule::claim_collected(s.pool(), check.id).await? {
            out.collected += 1;
            search(s, &caller, &library, schedule, &check, "collected", out).await?;
        }
    }
    let turn = match schedule.live_source.as_str() {
        NONE => Turn::None,
        _ => schedule::live_open(s.pool(), schedule).await?,
    };
    if turn != Turn::None {
        for check in schedule::live_due(s.pool(), schedule, turn, LIVE).await? {
            // A scope that is held uses no turn: the next one takes it.
            if search(
                s,
                &caller,
                &library,
                schedule,
                &check,
                &schedule.live_source,
                out,
            )
            .await?
            {
                out.live += 1;
                break;
            }
        }
    }
    Ok(problem)
}

/// One scope's search and its result. Whether it was searched: not when it was held first.
async fn search(
    s: &impl Runtime,
    caller: &Caller,
    library: &DefinedLibrary,
    schedule: &Schedule,
    check: &Check,
    source: &str,
    out: &mut Passed,
) -> AppResult<bool> {
    let came = native_auto::for_schedule(s, caller, library, schedule, check, source).await?;
    if came.reason.as_deref() == Some(native_auto::NO_TURN) {
        // Another pass took the turn: its result stands, and this pass is done.
        return Ok(true);
    }
    schedule::came(s.pool(), check.id, source, &came).await?;
    match came.outcome.as_str() {
        "taken" => out.taken += 1,
        "trial" => out.trial += 1,
        _ => {}
    }
    Ok(came.outcome != "held")
}

// What is wanted -----------------------------------------------------------------------------------

/// Read the titles due, a few at a time, for [`READING`] at most. Stops when TMDB does not answer:
/// the rest would only wait for it one by one. The reason, then.
async fn read_titles(
    s: &impl Runtime,
    library: &DefinedLibrary,
    kind: TitleKind,
    upgrades: bool,
    out: &mut Passed,
) -> AppResult<Option<String>> {
    let (editions, _) = crate::policy::load_editions(&s.config().editions_path)
        .map_err(|_| AppError::Internal("The edition list could not be read.".into()))?;
    let until = Instant::now() + READING;
    loop {
        let due = schedule::titles_due(s.pool(), &library.id, kind.as_str(), TITLES).await?;
        if due.is_empty() {
            return Ok(None);
        }
        let editions = &editions.list;
        let reads: Vec<_> = due
            .into_iter()
            .map(|title| async move {
                if Instant::now() >= until {
                    return Ok(One::Late);
                }
                one_title(s, library, kind, &title, upgrades, editions).await
            })
            .collect();
        let mut late = false;
        let mut reads = futures::stream::iter(reads).buffer_unordered(AT_ONCE);
        while let Some(read) = reads.next().await {
            match read? {
                One::Read => out.titles += 1,
                One::Unread => {}
                One::NoAnswer => return Ok(Some("Metadata unavailable".into())),
                One::Late => late = true,
                One::Changed => {
                    out.more = true;
                    return Ok(None);
                }
            }
        }
        if late {
            out.more = true;
            return Ok(None);
        }
    }
}

/// What came of reading one title.
enum One {
    Read,
    /// It could not be read, and waits.
    Unread,
    /// TMDB did not answer.
    NoAnswer,
    /// Its turn came after the time was up: it stays due.
    Late,
    /// The schedule was changed meanwhile: it stays due, and the next round reads by the new one.
    Changed,
}

/// Read one title and keep what is missing of it.
async fn one_title(
    s: &impl Runtime,
    library: &DefinedLibrary,
    kind: TitleKind,
    due: &Due,
    upgrades: bool,
    editions: &EditionList,
) -> AppResult<One> {
    let tmdb = due.tmdb;
    let seen = {
        let mut conn = s.pool().acquire().await?;
        own::seen_by(&mut conn, library.clone(), kind.as_str(), tmdb).await?
    };
    match read_title(s, &seen, kind, tmdb, upgrades, editions).await {
        Ok((mut names, missing, next)) => {
            if !missing.is_empty() {
                let records = s.metadata().records(s.pool());
                let known = records.names_alone(kind, tmdb, &names.title, names.year);
                names.known = known.await;
            }
            let id = &library.id;
            let kept =
                schedule::read_title(s.pool(), id, due, upgrades, &names, &missing, next).await?;
            Ok(if kept { One::Read } else { One::Changed })
        }
        Err(e @ (AppError::Db(_) | AppError::Internal(_))) => Err(e),
        Err(e) => {
            let why = e.to_string();
            let next = Utc::now() + UNREAD_AGAIN;
            schedule::unread_title(s.pool(), &library.id, tmdb, &why, next).await?;
            Ok(match e {
                AppError::Upstream(_) => One::NoAnswer,
                _ => One::Unread,
            })
        }
    }
}

/// When something dated `on` counts as out: at 12:00 UTC the day after (`singularr_core::airing`).
fn out_at(on: NaiveDate) -> Option<DateTime<Utc>> {
    Some(on.succ_opt()?.and_hms_opt(12, 0, 0)?.and_utc())
}

/// A title's names, what of it is missing now, and when to read it again: in six hours, or as
/// soon as its next monitored episode or the movie itself is out.
async fn read_title(
    s: &impl Runtime,
    library: &DefinedLibrary,
    kind: TitleKind,
    tmdb: i64,
    upgrades: bool,
    editions: &EditionList,
) -> AppResult<(Names, Vec<Missing>, DateTime<Utc>)> {
    let now = Utc::now();
    let mut next = now + READ_AGAIN;
    let mut missing = Vec::new();
    let (named, title_id) = target(s, kind, tmdb, None, None).await?;
    let names = Names {
        title: named.title.clone(),
        year: named.year,
        tvdb: named.tvdb,
        imdb: named.imdb,
        known: None,
    };
    let records = s.metadata().records(s.pool());
    let policy = s.policy().current();
    let lane = library
        .definition
        .choices
        .profile
        .as_deref()
        .and_then(|id| policy.policy.lane(id));
    // What may be better, with the quality profile's word on it. Never of a protected title.
    let better = match lane {
        Some(lane) if upgrades && !protected(s, kind, tmdb).await? => Some(lane),
        _ => None,
    };
    if kind == TitleKind::Movie {
        // An edition may have a quality profile of its own.
        let better = |part: &wanted::Part| {
            better.and_then(|_| part.below(&policy.policy, part.lane(&policy.policy, lane)?))
        };
        if schedule::movie_monitored(s.pool(), &library.id, tmdb).await? {
            let held = holding(s.pool(), library, title_id, None, editions, &named.tags);
            let held = held.await?;
            let wanted = cuts::of(s.pool(), &library.id, tmdb).await?;
            for part in wanted::parts(&wanted, &held) {
                let below = better(&part);
                if below.is_some() || matches!(part.held, Holding::Nothing) {
                    missing.push(Missing {
                        scope: None,
                        cut: part.cut,
                        out_on: None,
                        below,
                    });
                }
            }
            // When it comes out matters only while something of it is missing.
            if !missing.is_empty() {
                let on = wanted::out_on(&records.movie_dates(tmdb).await?);
                if on.is_some_and(|d| ended(d, now)) {
                    missing.iter_mut().for_each(|m| m.out_on = on);
                } else {
                    missing.clear();
                    if let Some(at) = on.and_then(out_at) {
                        next = next.min(at);
                    }
                }
            }
        }
        return Ok((names, missing, next));
    }
    let choices = {
        let mut conn = s.pool().acquire().await?;
        show_choices(&mut conn, &library.id, tmdb).await?
    };
    let chosen = Chosen::of(&choices);
    if !chosen.any() {
        return Ok((names, missing, next));
    }
    let record = records.title(kind, tmdb).await?;
    // Nothing of it could ever be found missing: said, instead of read as complete.
    if !record.seasons.iter().flatten().any(|s| s.total > 0) {
        return Err(AppError::not_found(format!(
            "TMDB lists no episodes of show {tmdb}."
        )));
    }
    let held = show_holding(s.pool(), library, title_id, editions, &named.tags).await?;
    for season in record.seasons.iter().flatten() {
        // A season with a file of every episode it lists misses nothing: its episodes are not
        // read, unless one of them may be better.
        if !chosen.touches(season.number)
            || (usize::try_from(season.total).is_ok_and(|n| held.in_season(season.number) >= n)
                && !better.is_some_and(|l| held.upgradable(season.number, &policy.policy, l)))
        {
            continue;
        }
        let listed = records.checked_season(tmdb, season.number).await?.record;
        // The order needs the owner first: a search would hold on it too.
        if wanted::calendar_issue(&listed, &choices, &library.id).is_some() {
            continue;
        }
        for e in &listed.episodes {
            if !chosen.episode(season.number, e.number) {
                continue;
            }
            let Some(on) = e.air_date.as_deref().and_then(day) else {
                continue;
            };
            if now < begins(on) {
                next = next.min(begins(on));
                continue;
            }
            let file = held.episode(season.number, e.number);
            let below = better.and_then(|l| below_target(&file, &policy.policy, l));
            if below.is_some() || matches!(file, Holding::Nothing) {
                missing.push(Missing {
                    scope: Some((season.number, e.number)),
                    cut: None,
                    out_on: Some(on),
                    below,
                });
            }
        }
    }
    missing.sort_unstable();
    missing.dedup_by_key(|m| m.scope);
    Ok((names, missing, next))
}

/// Whether the owner protected a title, by hand or by a manager's tag.
pub(super) async fn protected(s: &impl Runtime, kind: TitleKind, tmdb: i64) -> AppResult<bool> {
    let mut tx = s.pool().begin().await?;
    Ok(crate::processing::protections::replacement_blocked(
        &mut tx,
        kind.as_str(),
        tmdb,
        Some(s.engines()),
    )
    .await?)
}

/// The scheduled searches: a pass every [`EVERY`], and the titles still due read in between. Stop
/// them by aborting the handle.
pub fn spawn(s: impl Runtime) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            let mut more = false;
            match pass(&s).await {
                Ok(p) => {
                    more = p.more;
                    if p.collected + p.live > 0 {
                        tracing::info!(
                            titles = p.titles,
                            collected = p.collected,
                            live = p.live,
                            taken = p.taken,
                            trial = p.trial,
                            "the scheduled searches ran"
                        );
                    }
                }
                Err(e) => tracing::warn!(error = %e, "the scheduled searches did not run"),
            }
            let turn = Instant::now() + EVERY;
            while more && Instant::now() < turn {
                more = match read_on(&s).await {
                    Ok(p) => p.more,
                    Err(e) => {
                        tracing::warn!(error = %e, "the titles due were not read");
                        false
                    }
                };
            }
            tokio::time::sleep_until(turn).await;
        }
    })
}
