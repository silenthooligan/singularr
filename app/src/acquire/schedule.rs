//! When a Native library searches by itself, and what for.
//!
//! - The owner's choice per library ([`Schedule`]): off, a trial that sends nothing, or on; the
//!   live source, its searches per day and the least time between two of the same title. No row
//!   is off.
//! - What is wanted ([`Check`]): one row per monitored movie or episode that is out and not held,
//!   with what its last search came to. `workflows::scheduled` reads titles into it.
//! - A turn at the live source ([`claim_live`]): taken and counted before anything is asked, so
//!   neither a restart nor a second pass asks twice.
use super::native;
use crate::core::outbox;
use chrono::{DateTime, NaiveDate, Utc};
use singularr_core::release;
use sqlx::{PgConnection, PgPool};
use std::collections::BTreeSet;

pub const OFF: &str = "off";
pub const TRIAL: &str = "trial";
pub const ON: &str = "on";
pub const NONE: &str = "none";

/// What a library without a row starts from: off, no live source.
pub const DAILY_LIMIT: i32 = 50;
pub const REPEAT_HOURS: i32 = 72;

/// How long something new is asked for more often, in days, and how often then, in hours: most
/// releases of it appear in the first days.
const NEW_DAYS: i32 = 3;
const NEW_HOURS: i32 = 6;
const RECENT_DAYS: i32 = 14;
const RECENT_HOURS: i32 = 24;
/// Every fourth turn goes to what waited longest, so new episodes cannot keep the rest waiting.
const RECENT_RUN: i64 = 3;

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Schedule {
    pub library_id: String,
    pub mode: String,
    pub live_source: String,
    pub daily_limit: i32,
    pub repeat_hours: i32,
    pub revision: i64,
    pub changed_by: String,
    pub changed_at: DateTime<Utc>,
    pub collected_to: i64,
    pub passed_at: Option<DateTime<Utc>>,
    pub problem: Option<String>,
}

/// The owner's settings of one schedule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub mode: String,
    pub live_source: String,
    pub daily_limit: i32,
    pub repeat_hours: i32,
}

impl Settings {
    /// Why they cannot be saved.
    pub fn refused(&self) -> Option<&'static str> {
        if ![OFF, TRIAL, ON].contains(&self.mode.as_str()) {
            Some("Choose off, trial or on.")
        } else if ![NONE, "direct", "prowlarr"].contains(&self.live_source.as_str()) {
            Some("Choose none, direct or prowlarr as the live source.")
        } else if !(1..=1000).contains(&self.daily_limit) {
            Some("Choose from 1 to 1000 live searches a day.")
        } else if !(6..=2160).contains(&self.repeat_hours) {
            Some("Choose from 6 to 2160 hours between searches of the same title.")
        } else {
            None
        }
    }
}

pub async fn read(conn: &mut PgConnection, library: &str) -> Result<Option<Schedule>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM native_search_schedules WHERE library_id=$1")
        .bind(library)
        .fetch_optional(conn)
        .await
}

/// The schedules that search, or try to, in libraries not archived.
pub async fn active(pool: &PgPool) -> Result<Vec<Schedule>, sqlx::Error> {
    sqlx::query_as(
        "SELECT s.* FROM native_search_schedules s JOIN defined_libraries d ON d.id=s.library_id
         WHERE s.mode<>'off' AND NOT d.archived ORDER BY s.passed_at NULLS FIRST,s.library_id",
    )
    .fetch_all(pool)
    .await
}

/// Save the owner's settings over the revision they were read at (0: none saved yet). None when
/// another change came first. From trial to on, what a trial would have taken is due again; a
/// new live source is asked for everything without waiting out the old one's time.
pub async fn save(
    conn: &mut PgConnection,
    library: &str,
    revision: i64,
    to: &Settings,
    actor: &str,
) -> Result<Option<Schedule>, sqlx::Error> {
    let before = read(&mut *conn, library).await?;
    let saved: Option<Schedule> = if revision == 0 {
        // What was collected before is read by each title's first search.
        sqlx::query_as(
            "INSERT INTO native_search_schedules
               (library_id,mode,live_source,daily_limit,repeat_hours,changed_by,collected_to)
             VALUES($1,$2,$3,$4,$5,$6,(SELECT coalesce(max(seq),0) FROM release_changes))
             ON CONFLICT(library_id) DO NOTHING RETURNING *",
        )
        .bind(library)
        .bind(&to.mode)
        .bind(&to.live_source)
        .bind(to.daily_limit)
        .bind(to.repeat_hours)
        .bind(actor)
        .fetch_optional(&mut *conn)
        .await?
    } else {
        sqlx::query_as(
            "UPDATE native_search_schedules SET mode=$3,live_source=$4,daily_limit=$5,
                repeat_hours=$6,changed_by=$7,changed_at=now(),revision=revision+1,problem=NULL
             WHERE library_id=$1 AND revision=$2 RETURNING *",
        )
        .bind(library)
        .bind(revision)
        .bind(&to.mode)
        .bind(&to.live_source)
        .bind(to.daily_limit)
        .bind(to.repeat_hours)
        .bind(actor)
        .fetch_optional(&mut *conn)
        .await?
    };
    if let (Some(before), Some(_)) = (before, &saved) {
        if to.mode == ON && before.mode != ON {
            sqlx::query(
                "UPDATE native_search_checks SET collected_due=true,live_at=NULL,hold_until=NULL
                 WHERE library_id=$1 AND outcome='trial'",
            )
            .bind(library)
            .execute(&mut *conn)
            .await?;
        }
        if to.live_source != before.live_source {
            sqlx::query("UPDATE native_search_checks SET live_at=NULL WHERE library_id=$1")
                .bind(library)
                .execute(&mut *conn)
                .await?;
        }
    }
    Ok(saved)
}

/// The end of a pass, and why it searched nothing.
pub async fn passed(
    pool: &PgPool,
    library: &str,
    problem: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE native_search_schedules SET passed_at=now(),problem=$2 WHERE library_id=$1",
    )
    .bind(library)
    .bind(problem)
    .execute(pool)
    .await?;
    Ok(())
}

// What is wanted -----------------------------------------------------------------------------------

/// The monitored titles due to be read: never read, past their time, or with a choice changed
/// since. Titles without any choice left are forgotten with their results.
pub async fn titles_due(
    pool: &PgPool,
    library: &str,
    kind: &str,
    limit: i64,
) -> Result<Vec<i64>, sqlx::Error> {
    for table in ["native_search_titles", "native_search_checks"] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM {table} t WHERE library_id=$1 AND NOT EXISTS (
                 SELECT FROM native_monitoring m
                 WHERE m.library_id=$1 AND m.kind=$2 AND m.tmdb_id=t.tmdb_id)"
        )))
        .bind(library)
        .bind(kind)
        .execute(pool)
        .await?;
    }
    sqlx::query_scalar(
        "SELECT m.tmdb_id FROM native_monitoring m
         LEFT JOIN native_search_titles t ON t.library_id=m.library_id AND t.tmdb_id=m.tmdb_id
         WHERE m.library_id=$1 AND m.kind=$2
         GROUP BY m.tmdb_id,t.read_at,t.next_at
         HAVING t.read_at IS NULL OR t.next_at<=now() OR max(m.set_at)>t.read_at
         ORDER BY t.read_at NULLS FIRST,m.tmdb_id LIMIT $3",
    )
    .bind(library)
    .bind(kind)
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// What a collected release names a title by.
#[derive(Debug, Clone, Default)]
pub struct Names {
    pub title: String,
    pub tvdb: Option<i64>,
    pub imdb: Option<i64>,
}

/// A movie (no season and episode) or an episode that is out and not held, and its date.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Missing {
    pub scope: Option<(i32, i32)>,
    pub out_on: Option<NaiveDate>,
}

/// A title as just read: what of it is missing, in one transaction with when to read it again. A
/// scope found again keeps when it was last asked for; one no longer missing keeps its result.
pub async fn read_title(
    pool: &PgPool,
    library: &str,
    tmdb: i64,
    names: &Names,
    missing: &[Missing],
    next_at: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let (seasons, episodes): (Vec<Option<i32>>, Vec<Option<i32>>) =
        missing.iter().map(|m| m.scope.unzip()).unzip();
    let dates: Vec<Option<NaiveDate>> = missing.iter().map(|m| m.out_on).collect();
    let mut tx = pool.begin().await?;
    sqlx::query(
        "INSERT INTO native_search_titles(library_id,tmdb_id,title_key,tvdb_id,imdb_id,next_at)
         VALUES($1,$2,$3,$4,$5,$6)
         ON CONFLICT(library_id,tmdb_id) DO UPDATE SET title_key=excluded.title_key,
            tvdb_id=excluded.tvdb_id,imdb_id=excluded.imdb_id,read_at=now(),
            next_at=excluded.next_at,problem=NULL",
    )
    .bind(library)
    .bind(tmdb)
    .bind(native::words(&names.title))
    .bind(names.tvdb)
    .bind(names.imdb)
    .bind(next_at)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO native_search_checks(library_id,tmdb_id,season,episode,out_on)
         SELECT $1,$2,m.season,m.episode,m.out_on
         FROM unnest($3::integer[],$4::integer[],$5::date[]) AS m(season,episode,out_on)
         ON CONFLICT ON CONSTRAINT native_search_checks_scope DO UPDATE SET out_on=excluded.out_on,
            collected_due=native_search_checks.collected_due OR NOT native_search_checks.wanted,
            wanted_at=CASE WHEN native_search_checks.wanted THEN native_search_checks.wanted_at ELSE now() END,
            wanted=true
         WHERE NOT native_search_checks.wanted
            OR native_search_checks.out_on IS DISTINCT FROM excluded.out_on",
    )
    .bind(library)
    .bind(tmdb)
    .bind(&seasons)
    .bind(&episodes)
    .bind(&dates)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE native_search_checks c SET wanted=false
         WHERE library_id=$1 AND tmdb_id=$2 AND wanted AND NOT EXISTS (
             SELECT FROM unnest($3::integer[],$4::integer[]) AS m(season,episode)
             WHERE m.season IS NOT DISTINCT FROM c.season
               AND m.episode IS NOT DISTINCT FROM c.episode)",
    )
    .bind(library)
    .bind(tmdb)
    .bind(&seasons)
    .bind(&episodes)
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

/// A title that could not be read: what was found missing stays, and it is read again later.
pub async fn unread_title(
    pool: &PgPool,
    library: &str,
    tmdb: i64,
    problem: &str,
    next_at: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO native_search_titles(library_id,tmdb_id,next_at,problem) VALUES($1,$2,$3,$4)
         ON CONFLICT(library_id,tmdb_id) DO UPDATE
            SET read_at=now(),next_at=excluded.next_at,problem=excluded.problem",
    )
    .bind(library)
    .bind(tmdb)
    .bind(next_at)
    .bind(problem)
    .execute(pool)
    .await?;
    Ok(())
}

/// The releases collected since the last pass held against the wanted titles: each scope one of
/// them may fit is due. A release that names a season alone is due for the season, one that
/// names none for the whole show. Returns how many scopes became due.
pub async fn match_collected(pool: &PgPool, schedule: &Schedule) -> Result<u64, sqlx::Error> {
    let to: i64 = sqlx::query_scalar("SELECT coalesce(max(seq),0) FROM release_changes")
        .fetch_one(pool)
        .await?;
    if to <= schedule.collected_to {
        return Ok(0);
    }
    let named: Vec<(i64, String)> = sqlx::query_as(
        "WITH fresh AS MATERIALIZED (
             SELECT DISTINCT o.title_key,o.tmdb,o.tvdb,o.imdb,o.evidence->>'name' AS name
             FROM release_changes r JOIN release_observations o
               ON o.source_id=r.source_id AND o.item_key=r.item_key
             WHERE r.seq>$2 AND r.seq<=$3
         ), mine AS MATERIALIZED (
             SELECT t.* FROM native_search_titles t WHERE t.library_id=$1 AND EXISTS (
                 SELECT FROM native_search_checks c
                 WHERE c.library_id=$1 AND c.tmdb_id=t.tmdb_id AND c.wanted)
         )
         SELECT m.tmdb_id,f.name FROM mine m JOIN fresh f ON f.title_key=m.title_key
         UNION SELECT m.tmdb_id,f.name FROM mine m JOIN fresh f ON f.tmdb=m.tmdb_id
         UNION SELECT m.tmdb_id,f.name FROM mine m JOIN fresh f ON f.tvdb=m.tvdb_id
         UNION SELECT m.tmdb_id,f.name FROM mine m JOIN fresh f ON f.imdb=m.imdb_id",
    )
    .bind(&schedule.library_id)
    .bind(schedule.collected_to)
    .bind(to)
    .fetch_all(pool)
    .await?;
    let mut fits: BTreeSet<(i64, Option<i32>, Option<i32>)> = BTreeSet::new();
    for (tmdb, name) in named {
        let read = release::parse(&name);
        let season = read.season.map(i32::from);
        if season.is_none() || read.episodes.is_empty() {
            fits.insert((tmdb, season, None));
        } else {
            for n in read.episodes {
                fits.insert((tmdb, season, Some(i32::from(n))));
            }
        }
    }
    let mut ids = Vec::with_capacity(fits.len());
    let mut seasons = Vec::with_capacity(fits.len());
    let mut episodes = Vec::with_capacity(fits.len());
    for (tmdb, season, episode) in fits {
        ids.push(tmdb);
        seasons.push(season);
        episodes.push(episode);
    }
    let mut tx = pool.begin().await?;
    let due = sqlx::query(
        "UPDATE native_search_checks c SET collected_due=true
         WHERE c.library_id=$1 AND c.wanted AND NOT c.collected_due AND EXISTS (
             SELECT FROM unnest($2::bigint[],$3::integer[],$4::integer[]) AS f(tmdb,season,episode)
             WHERE f.tmdb=c.tmdb_id
               AND (c.season IS NULL OR f.season IS NULL
                    OR (f.season=c.season AND (f.episode IS NULL OR f.episode=c.episode))))",
    )
    .bind(&schedule.library_id)
    .bind(&ids)
    .bind(&seasons)
    .bind(&episodes)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    sqlx::query(
        "UPDATE native_search_schedules SET collected_to=greatest(collected_to,$2) WHERE library_id=$1",
    )
    .bind(&schedule.library_id)
    .bind(to)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(due)
}

// The searches -------------------------------------------------------------------------------------

/// One missing movie or episode, and what its last search came to.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Check {
    pub id: i64,
    pub tmdb_id: i64,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub outcome: Option<String>,
    pub reason: Option<String>,
    pub release: Option<String>,
}

impl Check {
    pub fn scope(&self) -> Option<(i32, i32)> {
        self.season.zip(self.episode)
    }

    pub fn last(&self) -> Option<Came> {
        Some(Came {
            outcome: self.outcome.clone()?,
            reason: self.reason.clone(),
            release: self.release.clone(),
            act: None,
        })
    }
}

/// What a scheduled search came to.
#[derive(Debug, Clone, Default)]
pub struct Came {
    /// `taken`, `trial`, `nothing`, `held`, `notSent` or `error`.
    pub outcome: String,
    pub reason: Option<String>,
    pub release: Option<String>,
    pub act: Option<i64>,
}

impl Came {
    /// Whether it says what the last one said: the journal keeps the first of a run of them.
    pub fn same(&self, last: Option<&Came>) -> bool {
        last.is_some_and(|l| {
            (&l.outcome, &l.reason, &l.release) == (&self.outcome, &self.reason, &self.release)
        })
    }
}

const CHECK: &str = "SELECT id,tmdb_id,season,episode,outcome,reason,release
    FROM native_search_checks c WHERE library_id=$1 AND wanted
      AND (hold_until IS NULL OR hold_until<=now())";

/// The scopes a collected release may fit, the newest first.
pub async fn collected_due(
    pool: &PgPool,
    library: &str,
    limit: i64,
) -> Result<Vec<Check>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{CHECK} AND collected_due ORDER BY out_on DESC NULLS LAST,id LIMIT $2"
    )))
    .bind(library)
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// Take the search of the collected releases for one scope: once, whoever asks.
pub async fn claim_collected(pool: &PgPool, check: i64) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query(
        "UPDATE native_search_checks SET collected_due=false WHERE id=$1 AND collected_due",
    )
    .bind(check)
    .execute(pool)
    .await?
    .rows_affected()
        == 1)
}

/// When the live source may be asked for a scope again, NULL when it never was: after `repeat`
/// hours (an SQL expression), sooner while it is new. A trial's pick rests as long, as the
/// release sent would have ended the search: a trial asks the source no more than the schedule
/// turned on.
pub fn live_again(repeat: &str) -> String {
    format!(
        "greatest(c.live_at+make_interval(hours=>CASE
            WHEN c.out_on>=current_date-{NEW_DAYS} THEN least({repeat},{NEW_HOURS})
            WHEN c.out_on>=current_date-{RECENT_DAYS} THEN least({repeat},{RECENT_HOURS})
            ELSE {repeat} END),
          CASE WHEN c.outcome='trial' THEN c.checked_at+make_interval(hours=>{repeat}) END)"
    )
}

/// The scopes whose turn at the live source comes next: recent ones first, and every fourth turn
/// the one that waited longest.
pub async fn live_due(
    pool: &PgPool,
    schedule: &Schedule,
    limit: i64,
) -> Result<Vec<Check>, sqlx::Error> {
    let run: Vec<bool> = sqlx::query_scalar(
        "SELECT recent FROM native_live_searches WHERE library_id=$1 ORDER BY id DESC LIMIT $2",
    )
    .bind(&schedule.library_id)
    .bind(RECENT_RUN)
    .fetch_all(pool)
    .await?;
    let rest = run.len() as i64 == RECENT_RUN && run.iter().all(|recent| *recent);
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{CHECK} AND coalesce({}<=now(),true)
         ORDER BY (coalesce(out_on>=current_date-{RECENT_DAYS},false)<>$3) DESC,
                  live_at NULLS FIRST,out_on DESC NULLS LAST,id LIMIT $4",
        live_again("$2::integer")
    )))
    .bind(&schedule.library_id)
    .bind(schedule.repeat_hours)
    .bind(rest)
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// The live searches of the last 24 hours, and when the last was made.
async fn asked(
    conn: &mut PgConnection,
    library: &str,
) -> Result<(i64, Option<DateTime<Utc>>), sqlx::Error> {
    sqlx::query_as(
        "SELECT count(*),max(asked_at) FROM native_live_searches
         WHERE library_id=$1 AND asked_at>now()-interval '24 hours'",
    )
    .bind(library)
    .fetch_one(conn)
    .await
}

/// Whether a scheduled live search may be made now: the day's limit, spread over the day.
fn open(limit: i32, (used, last): (i64, Option<DateTime<Utc>>), now: DateTime<Utc>) -> bool {
    let apart = chrono::Duration::seconds(86_400 / i64::from(limit.max(1)));
    used < i64::from(limit) && last.is_none_or(|at| now - at >= apart)
}

pub async fn live_open(pool: &PgPool, schedule: &Schedule) -> Result<bool, sqlx::Error> {
    let mut conn = pool.acquire().await?;
    let used = asked(&mut conn, &schedule.library_id).await?;
    Ok(open(schedule.daily_limit, used, Utc::now()))
}

/// The lock every live search of a library is counted under.
async fn count_lock(conn: &mut PgConnection, library: &str) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,648))")
        .bind(library)
        .execute(conn)
        .await?;
    Ok(())
}

/// Take a scheduled turn at the live source for one scope: only while the schedule is the one
/// the pass read, the day's limit and spacing leave room and the scope waited its time. It is
/// counted before the source is asked, whatever the source answers.
pub async fn claim_live(
    pool: &PgPool,
    schedule: &Schedule,
    check: i64,
) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;
    count_lock(&mut tx, &schedule.library_id).await?;
    let now = read(&mut tx, &schedule.library_id).await?;
    if now.is_none_or(|n| n.revision != schedule.revision || n.mode == OFF || n.live_source == NONE)
        || !open(
            schedule.daily_limit,
            asked(&mut tx, &schedule.library_id).await?,
            Utc::now(),
        )
    {
        return Ok(false);
    }
    let recent: Option<bool> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "UPDATE native_search_checks c SET live_at=now()
         WHERE id=$1 AND wanted AND coalesce({}<=now(),true)
         RETURNING coalesce(out_on>=current_date-{RECENT_DAYS},false)",
        live_again("$2::integer")
    )))
    .bind(check)
    .bind(schedule.repeat_hours)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(recent) = recent else {
        return Ok(false);
    };
    count(&mut tx, &schedule.library_id, recent).await?;
    tx.commit().await?;
    Ok(true)
}

async fn count(conn: &mut PgConnection, library: &str, recent: bool) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO native_live_searches(library_id,recent) VALUES($1,$2)")
        .bind(library)
        .bind(recent)
        .execute(conn)
        .await?;
    Ok(())
}

/// The library's live source for a request or a failed download whose collected releases had
/// nothing to take, within the day's limit but not its spacing: somebody waits for it. It works
/// in every mode. None without a live source or once the day's searches are used.
pub async fn claim_follow_up(
    pool: &PgPool,
    library: &str,
    tmdb: i64,
    scope: Option<(i32, i32)>,
) -> Result<Option<String>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    count_lock(&mut tx, library).await?;
    let Some(schedule) = read(&mut tx, library)
        .await?
        .filter(|s| s.live_source != NONE)
    else {
        return Ok(None);
    };
    if asked(&mut tx, library).await?.0 >= i64::from(schedule.daily_limit) {
        return Ok(None);
    }
    count(&mut tx, library, false).await?;
    let (season, episode) = scope.unzip();
    // The scheduled search need not ask again at once.
    sqlx::query(
        "UPDATE native_search_checks SET live_at=now()
         WHERE library_id=$1 AND tmdb_id=$2 AND season IS NOT DISTINCT FROM $3
           AND episode IS NOT DISTINCT FROM $4",
    )
    .bind(library)
    .bind(tmdb)
    .bind(season)
    .bind(episode)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Some(schedule.live_source))
}

/// Why a scope is left alone though nothing of it is listed: a grab of it went out within a day,
/// or its file was imported and the media server need not have listed it yet (a library without
/// a section never does).
pub async fn resting(
    pool: &PgPool,
    library: &str,
    kind: &str,
    tmdb: i64,
    scope: Option<(i32, i32)>,
) -> Result<Option<&'static str>, sqlx::Error> {
    let (season, episode) = scope.unzip();
    let (imported, grabbed): (bool, bool) = sqlx::query_as(
        "SELECT EXISTS (SELECT FROM native_imports i
             WHERE i.library_id=$1 AND i.kind=$2 AND i.tmdb_id=$3 AND i.state IN ('in_server','imported')
               AND ($4::integer IS NULL OR (i.season=$4 AND $5=ANY(i.episodes)))
               AND (i.updated_at>now()-interval '2 days'
                    OR NOT EXISTS (SELECT FROM defined_plex_sections p WHERE p.id=$1))),
          EXISTS (SELECT FROM native_grabs g JOIN acts a ON a.id=g.act_id
             WHERE g.library_id=$1 AND g.kind=$2 AND g.tmdb_id=$3
               AND ($4::integer IS NULL OR (g.season=$4 AND $5=ANY(g.episodes)))
               AND a.created_at>now()-interval '24 hours' AND a.state<>ALL($6)
               AND NOT EXISTS (SELECT FROM failed_releases f WHERE f.act_id=g.act_id))",
    )
    .bind(library)
    .bind(kind)
    .bind(tmdb)
    .bind(season)
    .bind(episode)
    .bind([outbox::FAILED, outbox::CANCELLED])
    .fetch_one(pool)
    .await?;
    Ok(if imported {
        Some("Imported")
    } else if grabbed {
        Some("Grabbed today")
    } else {
        None
    })
}

/// Whether a scheduled grab may still be queued, in its transaction: the schedule on as the pass
/// read it, and a movie still monitored (an episode's choices are compared with its search's).
pub async fn allows(
    conn: &mut PgConnection,
    library: &str,
    revision: i64,
    kind: &str,
    tmdb: i64,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM native_search_schedules
                        WHERE library_id=$1 AND revision=$2 AND mode='on')
            AND ($3<>'movie' OR EXISTS (SELECT FROM native_monitoring
                 WHERE library_id=$1 AND kind='movie' AND tmdb_id=$4 AND monitored))",
    )
    .bind(library)
    .bind(revision)
    .bind(kind)
    .bind(tmdb)
    .fetch_one(conn)
    .await
}

/// Whether the library monitors a movie now.
pub async fn movie_monitored(pool: &PgPool, library: &str, tmdb: i64) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM native_monitoring
         WHERE library_id=$1 AND kind='movie' AND tmdb_id=$2 AND monitored)",
    )
    .bind(library)
    .bind(tmdb)
    .fetch_one(pool)
    .await
}

/// A search's result on its scope. One held is looked at again after an hour.
pub async fn came(pool: &PgPool, check: i64, source: &str, came: &Came) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE native_search_checks SET checked_at=now(),source=$2,outcome=$3,reason=$4,release=$5,
            act_id=$6,hold_until=CASE WHEN $3='held' THEN now()+interval '1 hour' END WHERE id=$1",
    )
    .bind(check)
    .bind(source)
    .bind(&came.outcome)
    .bind(&came.reason)
    .bind(&came.release)
    .bind(came.act)
    .execute(pool)
    .await?;
    Ok(())
}

/// Grabs the download client refused since: their scopes are searched again in an hour.
pub async fn settle_failed(pool: &PgPool, library: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE native_search_checks c SET outcome='notSent',reason='Not accepted by the client',
            collected_due=true,hold_until=now()+interval '1 hour'
         FROM acts a WHERE a.id=c.act_id AND c.library_id=$1 AND c.outcome='taken'
           AND c.wanted AND a.state=$2",
    )
    .bind(library)
    .bind(outbox::FAILED)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn prune(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM native_live_searches WHERE asked_at<now()-interval '2 days'")
        .execute(pool)
        .await?;
    sqlx::query(
        "DELETE FROM native_search_checks WHERE NOT wanted
         AND coalesce(checked_at,wanted_at)<now()-interval '30 days'",
    )
    .execute(pool)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    /// The day's searches are spread over the day, and the limit ends them.
    #[test]
    fn live_searches_are_spread_and_limited() {
        let now = Utc::now();
        assert!(open(24, (0, None), now));
        assert!(!open(24, (1, Some(now - Duration::minutes(59))), now));
        assert!(open(24, (1, Some(now - Duration::minutes(60))), now));
        assert!(!open(24, (24, Some(now - Duration::hours(3))), now));
        assert!(!open(1, (1, Some(now - Duration::hours(23))), now));
    }

    #[test]
    fn settings_outside_their_range_are_refused() {
        let good = Settings {
            mode: TRIAL.into(),
            live_source: "prowlarr".into(),
            daily_limit: DAILY_LIMIT,
            repeat_hours: REPEAT_HOURS,
        };
        assert_eq!(good.refused(), None);
        for bad in [
            Settings {
                mode: "auto".into(),
                ..good.clone()
            },
            Settings {
                live_source: "collected".into(),
                ..good.clone()
            },
            Settings {
                daily_limit: 0,
                ..good.clone()
            },
            Settings {
                daily_limit: 1001,
                ..good.clone()
            },
            Settings {
                repeat_hours: 5,
                ..good.clone()
            },
        ] {
            assert!(bad.refused().is_some(), "{bad:?}");
        }
    }
}
