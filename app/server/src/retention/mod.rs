//! Movies and seasons that leave a Native library by the owner's rules (#677).
//!
//! - **The rules** ([`rules`]): per library what may leave (what viewers asked for, or everything), the
//!   days after it was watched, the days without a play, the least notice and the removals a day; off, a
//!   trial or on. No row is off.
//! - **The list** ([`titles`]): what the rules match is listed with its day and why, for at least the
//!   notice, before anything is removed. A play, a keep or a protection takes it off.
//! - **What holds it.** A watched season waits while episodes are still to come or missing. Nothing is
//!   judged when the media server's history was not read whole for two days, when another media server was
//!   not read for as long, or when plays are kept for a shorter time than the rules look back. A server
//!   without a history of its own is known since it is followed: until that is as long as the days without
//!   a play, no title counts as unplayed.
//! - **The removal** ([`pass`]): the change the owner can make by hand ([`crate::import::changes`]), asked
//!   for by [`ACTOR`]: the files go to the library's recovery folder, the title is no longer looked for,
//!   and the owner can bring both back. What came back is kept from then on.
pub mod rules;
pub mod titles;

use self::rules::{ON, Saved};
use self::titles::Leaving;
use crate::catalog::model::TitleKind;
use crate::core::error::AppResult;
use crate::core::units::counted;
use crate::engines::access::{DELETE_FILES, PLACEMENT};
use crate::import::ImportDeps;
use crate::import::changes::{self, DELETE, FileChangeAsk, ReviewedFile};
use crate::lifecycle::claims;
use crate::metadata::MetadataProvider;
use crate::plays::service::{WHOLE_AT, followed};
use crate::workflows::Runtime;
use chrono::{DateTime, NaiveDate, Utc};
use singularr_sdk::kinds::MediaServer;
use std::sync::Arc;
use std::time::Duration;
use tokio::task::JoinHandle;

/// Who asks, as the journal keeps it.
pub const ACTOR: &str = "user:scheduled-retention";
const EVERY: Duration = Duration::from_secs(60);
/// The least time between two passes over one library, in minutes.
const LIBRARY_EVERY: i64 = 5;
/// Seasons whose episodes are checked in one pass, and titles removed in one.
const CHECKS: i64 = 50;
const REMOVALS: i64 = 10;
/// The longest time since the media server's history was last read whole, in days.
const HISTORY_AGE: i64 = 2;

pub const NOT_LINKED: &str = "No linked media server library";
pub const SYNC_OFF: &str = "Integration sync is off";
pub const NO_HISTORY: &str = "The play history was not read in the last two days";
pub const NOT_ALLOWED: &str = "The placement worker may not delete files";
pub const AIRING: &str = "Episodes still to come";
pub const MISSING: &str = "Episodes missing";
pub const UNKNOWN: &str = "Episode list unavailable";
const OTHER_FILES: &str = "Its folder holds files the media server does not list";
const NOT_LISTED: &str = "Its files are not where the media server lists them";

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Passed {
    /// Titles that came on a list, and removals asked for.
    pub listed: usize,
    pub removed: usize,
}

/// One pass over every library with rules. A library that fails does not stop the next.
pub async fn pass(s: &impl Runtime) -> AppResult<Passed> {
    let mut out = Passed::default();
    titles::settle(s.pool()).await?;
    let libraries = rules::active(s.pool()).await?;
    if libraries.is_empty() || crate::core::hold::held(s.pool()).await?.is_some() {
        return Ok(out);
    }
    for library in libraries {
        if library
            .passed_at
            .is_some_and(|at| (Utc::now() - at).num_minutes() < LIBRARY_EVERY)
        {
            continue;
        }
        let problem = match one_library(s, &library, &mut out).await {
            Ok(problem) => problem,
            Err(e) => {
                tracing::warn!(library = %library.library_id, error = %e, "a library's removal rules did not run");
                Some(crate::workflows::reason(e))
            }
        };
        rules::passed(
            s.pool(),
            &library.library_id,
            library.revision,
            problem.as_deref(),
        )
        .await?;
    }
    Ok(out)
}

/// Why nothing can be judged now: the plays are not known well enough.
async fn blind(s: &impl Runtime, library: &Saved) -> AppResult<Option<String>> {
    if !s.config().sync.enabled {
        return Ok(Some(SYNC_OFF.into()));
    }
    let source: Option<String> =
        sqlx::query_scalar("SELECT source FROM linked_server_sections WHERE id=$1")
            .bind(&library.library_id)
            .fetch_optional(s.pool())
            .await?;
    let Some(source) = source else {
        return Ok(Some(NOT_LINKED.into()));
    };
    let read = claims::marked_at(s.pool(), &source, WHOLE_AT).await?;
    if read.is_none_or(|at| (Utc::now() - at).num_days() >= HISTORY_AGE) {
        return Ok(Some(NO_HISTORY.into()));
    }
    for server in others(s) {
        let read = followed(s.pool(), server.id()).await?;
        if read.is_none_or(|f| (Utc::now() - f.read).num_days() >= HISTORY_AGE) {
            return Ok(Some(format!(
                "{} was not read in the last two days",
                name_of(s, server.id())
            )));
        }
    }
    let back = library.unplayed_days.unwrap_or(0) + library.notice_days;
    if let Some(kept) = s.plays_kept().filter(|kept| *kept < i64::from(back)) {
        return Ok(Some(format!(
            "Plays are kept for {}, shorter than these rules look back",
            counted(kept, "day", "days")
        )));
    }
    Ok(None)
}

/// The media servers that keep no history: their plays are known while their sessions are followed.
fn others(s: &impl Runtime) -> impl Iterator<Item = &Arc<dyn MediaServer>> {
    s.engines()
        .media_servers
        .iter()
        .filter(|m| !m.keeps_history())
}

fn name_of(s: &impl Runtime, server: &str) -> String {
    s.config()
        .integration(server)
        .map_or_else(|| server.to_string(), |i| i.name.clone())
}

/// Why no title counts as unplayed yet: a server is followed for fewer days than the rules ask for.
async fn unknown_plays(s: &impl Runtime, library: &Saved) -> AppResult<Option<String>> {
    let Some(days) = library.unplayed_days else {
        return Ok(None);
    };
    let mut last: Option<(DateTime<Utc>, String)> = None;
    for server in others(s) {
        let since = followed(s.pool(), server.id())
            .await?
            .map_or_else(Utc::now, |f| f.since);
        let from = since + chrono::Duration::days(i64::from(days));
        if from > Utc::now() && last.as_ref().is_none_or(|(at, _)| *at < from) {
            last = Some((from, name_of(s, server.id())));
        }
    }
    Ok(last.map(|(from, name)| {
        format!(
            "Unplayed titles wait until {}: plays on {name} are known for fewer than {}",
            from.format("%-d %B %Y"),
            counted(i64::from(days), "day", "days")
        )
    }))
}

/// One library's part of a pass, or why it removes nothing.
async fn one_library(
    s: &impl Runtime,
    library: &Saved,
    out: &mut Passed,
) -> AppResult<Option<String>> {
    let (pool, owners) = (s.pool(), &s.config().request_rules.owners);
    if let Some(why) = blind(s, library).await? {
        return Ok(Some(why));
    }
    let waits = unknown_plays(s, library).await?;
    let known = Saved {
        unplayed_days: library.unplayed_days.filter(|_| waits.is_none()),
        ..library.clone()
    };
    let library = &known;
    out.listed += titles::list(pool, s.journal(), library, owners, ACTOR).await?;
    let deps = s.files()?;
    for season in titles::unchecked(pool, &library.library_id, CHECKS).await? {
        let why = unfinished(&deps, &library.library_id, &season).await?;
        titles::checked(pool, season.id, why).await?;
    }
    if library.mode != ON {
        return Ok(waits);
    }
    deps.access.refresh_actions(pool, PLACEMENT).await?;
    if deps.socket.is_none() || !deps.access.allows(PLACEMENT, DELETE_FILES) {
        return Ok(Some(NOT_ALLOWED.into()));
    }
    let left =
        i64::from(library.daily_limit) - titles::removed_today(pool, &library.library_id).await?;
    for title in titles::due(pool, &library.library_id, left.clamp(0, REMOVALS)).await? {
        if !titles::still(pool, library, owners, &title).await?
            || !titles::claim(pool, title.id, library).await?
        {
            continue;
        }
        match remove(&deps, library, &title).await {
            Ok(changes) => {
                titles::removing(pool, title.id, &changes).await?;
                out.removed += 1;
            }
            Err(why) => titles::stays(pool, title.id, &why).await?,
        }
    }
    Ok(waits)
}

/// Why a watched season waits: an episode is still to come, or one that aired is not there.
async fn unfinished(
    deps: &ImportDeps,
    library: &str,
    of: &Leaving,
) -> AppResult<Option<&'static str>> {
    let Some(season) = of.season else {
        return Ok(None);
    };
    if !deps.metadata.tmdb.info().configured {
        return Ok(Some(UNKNOWN));
    }
    let Ok(record) = deps
        .metadata
        .records(&deps.pool)
        .season(of.tmdb_id, season)
        .await
    else {
        return Ok(Some(UNKNOWN));
    };
    let held: Vec<i32> = sqlx::query_scalar(
        "SELECT DISTINCT e.n FROM defined_plex_sections p
         JOIN copies c ON c.library_id=p.library AND c.engine=p.source
         JOIN titles t ON t.id=c.title_id AND t.kind=p.kind
         CROSS JOIN LATERAL unnest(c.episode_numbers) e(n)
         WHERE p.id=$1 AND t.tmdb_id=$2 AND c.season_number=$3",
    )
    .bind(library)
    .bind(of.tmdb_id)
    .bind(season)
    .fetch_all(&deps.pool)
    .await?;
    let aired: Vec<(i32, Option<NaiveDate>)> = record
        .episodes
        .iter()
        .map(|e| (e.number, e.air_date.as_deref().and_then(|d| d.parse().ok())))
        .collect();
    Ok(open_season(&aired, &held, Utc::now().date_naive()))
}

/// [`unfinished`] over the provider's episodes with their dates, and those the library holds.
fn open_season(
    episodes: &[(i32, Option<NaiveDate>)],
    held: &[i32],
    today: NaiveDate,
) -> Option<&'static str> {
    let missing = |(n, _): &&(i32, Option<NaiveDate>)| !held.contains(n);
    if episodes.is_empty() {
        Some(UNKNOWN)
    } else if episodes
        .iter()
        .filter(missing)
        .any(|(_, at)| at.is_none_or(|at| at > today))
    {
        Some(AIRING)
    } else {
        episodes.iter().any(|e| missing(&e)).then_some(MISSING)
    }
}

/// Ask for the deletion of every file of a title, or say why it stays.
async fn remove(deps: &ImportDeps, library: &Saved, of: &Leaving) -> Result<Vec<String>, String> {
    let said = crate::workflows::reason;
    if of.reason == "watched"
        && let Some(why) = unfinished(deps, &library.library_id, of)
            .await
            .map_err(said)?
    {
        return Err(why.into());
    }
    let kind = if of.kind == "show" {
        TitleKind::Show
    } else {
        TitleKind::Movie
    };
    let found = changes::read(
        deps,
        &library.library_id,
        kind,
        of.tmdb_id,
        of.season,
        &changes::Given::default(),
    )
    .await
    .map_err(said)?;
    if let Some(why) = found.problem {
        return Err(why);
    }
    if let Some(why) = found.files.iter().find_map(|f| f.kept.clone()) {
        return Err(why);
    }
    match i64::try_from(found.files.len()).unwrap_or(i64::MAX) {
        n if n < of.files => return Err(NOT_LISTED.into()),
        n if n > of.files => return Err(OTHER_FILES.into()),
        _ => {}
    }
    let ask = FileChangeAsk {
        kind: of.kind.clone(),
        tmdb: of.tmdb_id,
        season: of.season,
        action: DELETE.into(),
        files: found
            .files
            .into_iter()
            .map(|f| ReviewedFile {
                path: f.path,
                review: f.review,
                edition: None,
                episodes: None,
            })
            .collect(),
        folder: None,
        to: None,
        stop_looking: true,
    };
    changes::ask(deps, &library.library_id, ask, ACTOR)
        .await
        .map_err(said)
}

/// The passes, one every [`EVERY`]. Stop them by aborting the handle.
pub fn spawn(s: impl Runtime) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            match pass(&s).await {
                Ok(p) if p != Passed::default() => tracing::info!(
                    listed = p.listed,
                    removed = p.removed,
                    "the removal rules ran"
                ),
                Ok(_) => {}
                Err(e) => tracing::warn!(error = %e, "the removal rules did not run"),
            }
            tokio::time::sleep(EVERY).await;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_season_is_finished_when_every_episode_aired_and_is_held() {
        let day = |d: u32| NaiveDate::from_ymd_opt(2026, 12, d);
        let today = day(28).unwrap();
        let aired = [(1, day(1)), (2, day(28))];
        assert_eq!(open_season(&aired, &[1, 2], today), None);
        assert_eq!(open_season(&aired, &[1], today), Some(MISSING));
        let coming = [(1, day(1)), (2, day(29))];
        assert_eq!(open_season(&coming, &[1], today), Some(AIRING));
        // One without a date is still to come, unless the library has it already.
        assert_eq!(
            open_season(&[(1, day(1)), (2, None)], &[1], today),
            Some(AIRING)
        );
        assert_eq!(open_season(&[(1, day(1)), (2, None)], &[1, 2], today), None);
        assert_eq!(open_season(&[], &[1], today), Some(UNKNOWN));
    }
}
