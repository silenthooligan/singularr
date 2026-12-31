//! The searches a Native library makes for its missing subtitles, for the owner's settings.
//!
//! A pass a minute, one library after another:
//! 1. The library's videos are listed again (`schedule::list`), and those due are read.
//! 2. The videos with a missing subtitle due are read once more and searched for, a few in a pass,
//!    while a download may still be made.
//! 3. The best offer that passes the library's rules is asked for (`acts::ask`). A trial records it
//!    and asks for nothing. A weak subtitle found before is searched for again and gives way to one
//!    that is clearly better.
//! 4. One that nobody offers is made (`making::ask`), one at a time for each service, where the library
//!    allows it: written down from the video's sound, or translated from another subtitle.
//!
//! While the workspace waits after a restore, or sync is off, nothing is searched.
use super::acts::{self, note};
use super::find::{Rules, imdb_of, offers, rank, release_of, scored};
use super::making::Maker;
use super::schedule::{self, BETTER, Claimed, ON, Schedule, TRANSLATE, VideoRow, Want};
use super::{Subtitles, making, video::Known};
use crate::core::error::AppResult;
use crate::core::outbound::OutboundError;
use crate::engines::access::{AI, OPENSUBTITLES, PLACEMENT, WHISPER};
use crate::workflows::Runtime;
use singularr_sdk::subtitles::{SubtitleError, SubtitleProvider};
use std::time::Duration;
use tokio::time::Instant;

/// Who asks, as the journal keeps it.
pub const ACTOR: &str = "user:scheduled-subtitles";
const EVERY: Duration = Duration::from_secs(60);
/// How long one pass reads videos of one library.
const READING: Duration = Duration::from_secs(20);
const READ: i64 = 200;
/// Videos worked out again for changed settings in one pass. Nothing is read for them.
const AGAIN: i64 = 1000;
/// Videos searched for in one pass of one library.
const SEARCHES: i64 = 5;

const NOT_LINKED: &str = "No linked media server library";
const SYNC_OFF: &str = "Integration sync is off";

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Passed {
    /// Videos read, and searched for.
    pub read: usize,
    pub searched: usize,
    /// Subtitles asked for, and those a trial would have.
    pub asked: usize,
    pub trial: usize,
    /// Subtitles to be made by a service of the owner.
    pub made: usize,
}

/// One pass over every library with settings. A library that fails does not stop the next.
pub async fn pass(s: &impl Runtime) -> AppResult<Passed> {
    let mut out = Passed::default();
    schedule::settle(s.pool()).await?;
    let schedules = schedule::active(s.pool()).await?;
    if schedules.is_empty() || crate::core::hold::held(s.pool()).await?.is_some() {
        return Ok(out);
    }
    for schedule in schedules {
        let problem = match one_library(s, &schedule, &mut out).await {
            Ok(problem) => problem,
            Err(e) => {
                tracing::warn!(library = %schedule.library_id, error = %e, "a library's subtitle searches did not run");
                Some(crate::workflows::reason(e))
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
    out: &mut Passed,
) -> AppResult<Option<String>> {
    let pool = s.pool();
    let linked: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT FROM defined_plex_sections WHERE id=$1)")
            .bind(&schedule.library_id)
            .fetch_one(pool)
            .await?;
    if !linked {
        return Ok(Some(NOT_LINKED.into()));
    }
    if !s.config().sync.enabled {
        return Ok(Some(SYNC_OFF.into()));
    }
    let Some(subtitles) = s.engines().subtitles.clone() else {
        return Ok(Some(acts::NOT_SET.into()));
    };
    schedule::list(pool, &schedule.library_id).await?;
    let until = Instant::now() + READING;
    for video in schedule::unread(pool, &schedule.library_id, READ).await? {
        if Instant::now() >= until {
            break;
        }
        let read = subtitles.videos.read(&video.path, video.bytes).await;
        schedule::known(pool, Some(schedule), &video, read.as_ref().map_err(|e| *e)).await?;
        out.read += 1;
    }
    for video in schedule::outdated(pool, schedule, AGAIN).await? {
        schedule::again(pool, schedule, &video).await?;
    }
    if schedule.mode == ON {
        for id in [OPENSUBTITLES, PLACEMENT, WHISPER, AI] {
            s.engines().access.refresh_actions(pool, id).await?;
        }
    }
    let searched = searches(s, &subtitles, schedule, out).await?;
    let makers: Vec<Maker> = Maker::ALL.into_iter().filter(|m| m.on(schedule)).collect();
    let mut made = None;
    for maker in &makers {
        let why = make(s, schedule, *maker, subtitles.provider.is_some(), out).await?;
        made = made.or(why);
    }
    // Without a provider, what keeps a service from making them is the reason.
    Ok(if subtitles.provider.is_some() || makers.is_empty() {
        searched
    } else {
        made
    })
}

/// The searches at the provider, or why they ended.
async fn searches(
    s: &impl Runtime,
    subtitles: &Subtitles,
    schedule: &Schedule,
    out: &mut Passed,
) -> AppResult<Option<String>> {
    let pool = s.pool();
    if schedule.mode == ON
        && let Some(why) = acts::blocked(s.engines())
    {
        return Ok(Some(why.into()));
    }
    let Some(provider) = &subtitles.provider else {
        return Ok(Some(acts::NOT_SET.into()));
    };
    for video in schedule::due(pool, schedule, SEARCHES).await? {
        if let Some(why) = room(s, schedule).await? {
            return Ok(Some(why));
        }
        let read = subtitles.videos.read(&video.path, video.bytes).await;
        schedule::known(pool, Some(schedule), &video, read.as_ref().map_err(|e| *e)).await?;
        let Ok(known) = read else {
            continue;
        };
        let wants = schedule::claim(pool, schedule, video.id).await?;
        if wants.is_empty() {
            continue;
        }
        out.searched += 1;
        if let Some(why) = search(s, &**provider, schedule, &video, &known, wants, out).await? {
            return Ok(Some(why));
        }
    }
    Ok(None)
}

/// Have one missing subtitle made that nobody offers, or say why not.
async fn make(
    s: &impl Runtime,
    schedule: &Schedule,
    maker: Maker,
    searched: bool,
    out: &mut Passed,
) -> AppResult<Option<String>> {
    if schedule.mode != ON {
        return Ok(None);
    }
    if let Some(why) = making::blocked(s.engines(), maker) {
        return Ok(Some(why.into()));
    }
    let pool = s.pool();
    let full = {
        let mut conn = pool.acquire().await?;
        schedule::day_full(&mut conn, schedule).await?
    };
    if full {
        return Ok(Some(schedule::LIMIT.into()));
    }
    if let Some((video, want)) = schedule::unmade(pool, schedule, maker, searched).await? {
        let translate = schedule.whisper == TRANSLATE;
        let mut tx = s.journal().begin(pool).await?;
        let act = making::ask(
            &s.outbox(),
            &mut tx,
            maker,
            &video,
            &want,
            translate,
            true,
            ACTOR,
        )
        .await?;
        tx.commit().await?;
        out.made += usize::from(act.is_some());
    }
    Ok(None)
}

/// Why nothing more is asked in this pass. A trial downloads nothing: only the provider's pause
/// stops it.
async fn room(s: &impl Runtime, schedule: &Schedule) -> AppResult<Option<String>> {
    let mut conn = s.pool().acquire().await?;
    Ok(if schedule.mode == ON {
        schedule::full(&mut conn, schedule).await?
    } else {
        schedule::provider(&mut conn)
            .await?
            .held(chrono::Utc::now())
    })
}

/// One video's search. Why the pass ends with it, if it does.
async fn search(
    s: &impl Runtime,
    provider: &dyn SubtitleProvider,
    schedule: &Schedule,
    video: &VideoRow,
    known: &Known,
    wants: Vec<Claimed>,
    out: &mut Passed,
) -> AppResult<Option<String>> {
    let pool = s.pool();
    let asked: Vec<&Want> = wants.iter().map(|w| &w.want).collect();
    let imdb = imdb_of(&mut *pool.acquire().await?, video).await?;
    let found = match offers(provider, video, imdb, known, &asked, schedule.machine).await {
        Ok(found) => found,
        Err(e) => {
            let ids: Vec<i64> = wants.iter().map(|w| w.id).collect();
            schedule::unclaim(pool, &ids).await?;
            let why = note(pool, &e).await?;
            // What concerns this process alone is no word for the owner.
            if let SubtitleError::Outbound(e @ OutboundError::NotListed { .. }) = &e {
                tracing::warn!(error = %e, "the subtitle search was not let out");
            }
            return Ok(Some(why));
        }
    };
    let (release, refused) = {
        let mut conn = pool.acquire().await?;
        (
            release_of(&mut conn, video).await?,
            schedule::refused(&mut conn, video).await?,
        )
    };
    let scored = scored(&release, video.edition.as_deref(), known);
    for (at, Claimed { id, want, beat }) in wants.iter().enumerate() {
        let rules = Rules {
            least: beat.map_or(schedule.least, |b| schedule.least.max(b + BETTER)),
            machine: schedule.machine,
        };
        let ranked = rank(&found, want, &scored, rules, &refused);
        let best = ranked.first();
        let kept = best.map(|c| c.kept());
        let chosen = best.filter(|c| c.why.is_none());
        // The weak one stays as it is until a better one is taken. A trial takes none.
        if beat.is_some() && (chosen.is_none() || schedule.mode != ON) {
            continue;
        }
        let Some(chosen) = chosen else {
            let why = best
                .and_then(|c| c.why.clone())
                .unwrap_or_else(|| "None offered".to_string());
            schedule::came(pool, *id, "nothing", Some(&why), kept.as_ref()).await?;
            continue;
        };
        if schedule.mode != ON {
            schedule::came(pool, *id, "trial", None, kept.as_ref()).await?;
            out.trial += 1;
            continue;
        }
        if let Some(why) = room(s, schedule).await? {
            let rest: Vec<i64> = wants[at..].iter().map(|w| w.id).collect();
            schedule::unclaim(pool, &rest).await?;
            return Ok(Some(why));
        }
        let mut tx = s.journal().begin(pool).await?;
        let act = acts::ask(&s.outbox(), &mut tx, video, want, chosen, true, ACTOR).await?;
        tx.commit().await?;
        out.asked += usize::from(act.is_some());
    }
    Ok(None)
}

/// The searches: a pass every [`EVERY`], without an end.
pub async fn run(s: impl Runtime) {
    loop {
        match pass(&s).await {
            Ok(p) if p.searched + p.made > 0 => tracing::info!(
                read = p.read,
                searched = p.searched,
                asked = p.asked,
                trial = p.trial,
                made = p.made,
                "the subtitle searches ran"
            ),
            Ok(_) => {}
            Err(e) => tracing::warn!(error = %e, "the subtitle searches did not run"),
        }
        tokio::time::sleep(EVERY).await;
    }
}
