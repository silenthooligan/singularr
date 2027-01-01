//! When a Native library searches by itself, and what for.
//!
//! - The owner's choice per library ([`Schedule`]): off, a trial that sends nothing, or on; the
//!   live source, its searches per day and the least time between two of the same title. No row
//!   is off.
//! - What is wanted ([`Check`]): one row per monitored movie or episode that is out and not held,
//!   or held below its target when the owner wants upgrades, with what its last search came to. A
//!   movie whose editions are chosen, or that is held in several, has one per edition.
//!   `workflows::scheduled` reads titles into it.
//! - A turn at the live source ([`claim_live`]): taken and counted before anything is asked, so
//!   neither a restart nor a second pass asks twice.
//! - What the library does with a better file (`import::replacements`): asks, or replaces up to a
//!   number a day; and how long a replaced original is kept.
use super::failed::Offered;
use super::wanted::Below;
use crate::catalog::cuts::{self, Cut};
use crate::core::config::IntegrationType;
use crate::core::outbox;
use chrono::{DateTime, NaiveDate, Utc};
use singularr_core::decision::{self, Candidate, HeldFile, Holding, Kind, Known, Reason, Wanted};
use singularr_core::release;
use sqlx::{PgConnection, PgExecutor, PgPool};
use std::collections::{BTreeSet, HashSet};

pub const OFF: &str = "off";
pub const TRIAL: &str = "trial";
pub const ON: &str = "on";
pub const NONE: &str = "none";
pub const ASK: &str = "ask";
pub const AUTO: &str = "auto";

/// What a library without a row starts from: off, no live source.
pub const DAILY_LIMIT: i32 = 50;
pub const REPEAT_HOURS: i32 = 72;
pub const REPLACE_LIMIT: i32 = 10;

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
    pub upgrades: bool,
    pub replace_mode: String,
    pub replace_limit: i32,
    pub keep_days: Option<i32>,
    pub keep_since: DateTime<Utc>,
}

/// The owner's settings of one schedule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub mode: String,
    pub live_source: String,
    pub daily_limit: i32,
    pub repeat_hours: i32,
    /// Also search for what is held below its target.
    pub upgrades: bool,
    /// `ask` or `auto`.
    pub replace_mode: String,
    pub replace_limit: i32,
    /// Days a replaced original is kept. None: until the owner removes it.
    pub keep_days: Option<i32>,
}

impl Settings {
    /// Why they cannot be saved.
    pub fn refused(&self) -> Option<&'static str> {
        if ![OFF, TRIAL, ON].contains(&self.mode.as_str()) {
            Some("Choose off, trial or on.")
        } else if self.live_source != NONE && !IntegrationType::live_source(&self.live_source) {
            Some("Choose none, direct, prowlarr or jackett as the live source.")
        } else if !(1..=1000).contains(&self.daily_limit) {
            Some("Choose from 1 to 1000 live searches a day.")
        } else if !(6..=2160).contains(&self.repeat_hours) {
            Some("Choose from 6 to 2160 hours between searches of the same title.")
        } else if ![ASK, AUTO].contains(&self.replace_mode.as_str()) {
            Some("Choose ask or auto for replacements.")
        } else if !(1..=200).contains(&self.replace_limit) {
            Some("Choose from 1 to 200 replacements a day.")
        } else if self.keep_days.is_some_and(|d| !(1..=365).contains(&d)) {
            Some("Choose from 1 to 365 days for replaced originals, or none.")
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
/// another change came first. From trial to on, what a trial would have taken is due at once; a
/// new live source is asked for everything without waiting out the old one's time; with upgrades
/// turned on or off, every title is read again; a new time for originals counts from now.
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
               (library_id,mode,live_source,daily_limit,repeat_hours,changed_by,upgrades,
                replace_mode,replace_limit,keep_days,collected_to)
             VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,(SELECT coalesce(max(seq),0) FROM release_changes))
             ON CONFLICT(library_id) DO NOTHING RETURNING *",
        )
        .bind(library)
        .bind(&to.mode)
        .bind(&to.live_source)
        .bind(to.daily_limit)
        .bind(to.repeat_hours)
        .bind(actor)
        .bind(to.upgrades)
        .bind(&to.replace_mode)
        .bind(to.replace_limit)
        .bind(to.keep_days)
        .fetch_optional(&mut *conn)
        .await?
    } else {
        sqlx::query_as(
            "UPDATE native_search_schedules SET mode=$3,live_source=$4,daily_limit=$5,
                repeat_hours=$6,changed_by=$7,changed_at=now(),revision=revision+1,problem=NULL,
                upgrades=$8,replace_mode=$9,replace_limit=$10,
                keep_since=CASE WHEN keep_days IS DISTINCT FROM $11 THEN now() ELSE keep_since END,
                keep_days=$11
             WHERE library_id=$1 AND revision=$2 RETURNING *",
        )
        .bind(library)
        .bind(revision)
        .bind(&to.mode)
        .bind(&to.live_source)
        .bind(to.daily_limit)
        .bind(to.repeat_hours)
        .bind(actor)
        .bind(to.upgrades)
        .bind(&to.replace_mode)
        .bind(to.replace_limit)
        .bind(to.keep_days)
        .fetch_optional(&mut *conn)
        .await?
    };
    if let (Some(before), Some(_)) = (before, &saved) {
        if to.mode == ON && before.mode != ON {
            sqlx::query(
                "UPDATE native_search_checks SET collected_due=true,live_at=NULL,hold_until=NULL,
                    promised=true
                 WHERE library_id=$1 AND outcome='trial'",
            )
            .bind(library)
            .execute(&mut *conn)
            .await?;
        }
        if to.upgrades != before.upgrades {
            sqlx::query("UPDATE native_search_titles SET next_at=now() WHERE library_id=$1")
                .bind(library)
                .execute(&mut *conn)
                .await?;
        }
        if to.replace_mode != before.replace_mode || to.replace_limit > before.replace_limit {
            sqlx::query(
                "UPDATE native_imports SET replace_problem=NULL,replace_next_at=NULL
                 WHERE library_id=$1 AND replace_next_at IS NOT NULL",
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

/// What the library holds or wants of a title has changed: the next pass reads the title again.
pub async fn title_due(
    db: impl PgExecutor<'_>,
    library: &str,
    tmdb: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE native_search_titles SET next_at=now() WHERE library_id=$1 AND tmdb_id=$2")
        .bind(library)
        .bind(tmdb)
        .execute(db)
        .await?;
    Ok(())
}

/// A title due to be read, as it stood when its turn came.
#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::FromRow)]
pub struct Due {
    pub tmdb: i64,
    /// When it was due. None: never read.
    pub next_at: Option<DateTime<Utc>>,
    pub asked_at: DateTime<Utc>,
}

/// The monitored titles due to be read: never read, past their time, or with a choice changed
/// since. Titles without any choice left are forgotten with their results. The first reading of a
/// large library takes many passes: the titles it has no file of come first.
pub async fn titles_due(
    pool: &PgPool,
    library: &str,
    kind: &str,
    limit: i64,
) -> Result<Vec<Due>, sqlx::Error> {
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
    sqlx::query_as(
        "SELECT m.tmdb_id AS tmdb,t.next_at,now() AS asked_at FROM native_monitoring m
         LEFT JOIN native_search_titles t ON t.library_id=m.library_id AND t.tmdb_id=m.tmdb_id
         WHERE m.library_id=$1 AND m.kind=$2
         GROUP BY m.tmdb_id,t.read_at,t.next_at
         HAVING t.read_at IS NULL OR t.next_at<=now() OR max(m.set_at)>t.read_at
         ORDER BY t.read_at NULLS FIRST,m.tmdb_id IN (
             SELECT n.tmdb_id FROM defined_plex_sections p
             JOIN copies c ON c.library_id=p.library AND c.engine=p.source
             JOIN titles n ON n.id=c.title_id AND n.kind=p.kind
             WHERE p.id=$1 AND n.tmdb_id IS NOT NULL),m.tmdb_id LIMIT $3",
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
    pub year: Option<i32>,
    pub tvdb: Option<i64>,
    pub imdb: Option<i64>,
    /// Its other names. None: not asked for, or TMDB did not answer.
    pub known: Option<Known>,
}

impl Names {
    /// The keys a collected release finds it by.
    fn keys(&self) -> Vec<String> {
        let named = Wanted {
            title: self.title.clone(),
            known: self.known.clone(),
            ..Wanted::default()
        };
        named.keys()
    }
}

/// A movie (no season and episode) that is out or an episode whose air date has begun, not held
/// or held below its target, and its date.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Missing {
    pub scope: Option<(i32, i32)>,
    /// A movie's edition. None: any.
    pub cut: Option<Cut>,
    pub out_on: Option<NaiveDate>,
    /// What the held file lacks. None: nothing is held.
    pub below: Option<Below>,
}

/// A title as just read: what of it is missing, in one transaction with when to read it again. A
/// scope found again keeps when it was last asked for; one no longer missing keeps its result.
///
/// The library or the title may change while it is read. Read with or without upgrades and the
/// schedule now says otherwise: nothing is kept, and it stays due (`false`). Made due once more
/// ([`title_due`]): it is read again at once.
pub async fn read_title(
    pool: &PgPool,
    library: &str,
    due: &Due,
    with_upgrades: bool,
    names: &Names,
    missing: &[Missing],
    next_at: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    let tmdb = due.tmdb;
    let (seasons, episodes): (Vec<Option<i32>>, Vec<Option<i32>>) =
        missing.iter().map(|m| m.scope.unzip()).unzip();
    let dates: Vec<Option<NaiveDate>> = missing.iter().map(|m| m.out_on).collect();
    let upgrades: Vec<bool> = missing.iter().map(|m| m.below.is_some()).collect();
    let below_quality: Vec<bool> = missing
        .iter()
        .map(|m| m.below == Some(Below::Quality))
        .collect();
    let (editions, labels): (Vec<Option<&str>>, Vec<Option<&str>>) = missing
        .iter()
        .map(|m| {
            m.cut
                .as_ref()
                .map(|c| (c.key.as_str(), c.label.as_str()))
                .unzip()
        })
        .unzip();
    let mut tx = pool.begin().await?;
    // Held until the title is kept: a change of the schedule then finds the title and has it read
    // again.
    let set: Option<bool> = sqlx::query_scalar(
        "SELECT upgrades FROM native_search_schedules WHERE library_id=$1 FOR SHARE",
    )
    .bind(library)
    .fetch_optional(&mut *tx)
    .await?;
    if set != Some(with_upgrades) {
        return Ok(false);
    }
    sqlx::query(
        "INSERT INTO native_search_titles(library_id,tmdb_id,title_key,tvdb_id,imdb_id,next_at,
            other_keys,read_at)
         VALUES($1,$2,$3[1],$4,$5,$6,$3[2:],$7)
         ON CONFLICT(library_id,tmdb_id) DO UPDATE SET title_key=excluded.title_key,
            other_keys=excluded.other_keys,tvdb_id=excluded.tvdb_id,imdb_id=excluded.imdb_id,
            read_at=excluded.read_at,problem=NULL,
            next_at=CASE WHEN native_search_titles.next_at IS DISTINCT FROM $8 THEN now()
                         ELSE excluded.next_at END",
    )
    .bind(library)
    .bind(tmdb)
    .bind(names.keys())
    .bind(names.tvdb)
    .bind(names.imdb)
    .bind(next_at)
    .bind(due.asked_at)
    .bind(due.next_at)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO native_search_checks(library_id,tmdb_id,season,episode,out_on,upgrade,
                                           below_quality,edition,edition_label)
         SELECT $1,$2,m.season,m.episode,m.out_on,m.upgrade,m.below_quality,m.edition,m.label
         FROM unnest($3::integer[],$4::integer[],$5::date[],$6::boolean[],$7::boolean[],
                     $8::text[],$9::text[])
              AS m(season,episode,out_on,upgrade,below_quality,edition,label)
         ON CONFLICT ON CONSTRAINT native_search_checks_scope DO UPDATE SET out_on=excluded.out_on,
            edition_label=excluded.edition_label,
            upgrade=excluded.upgrade,below_quality=excluded.below_quality,
            collected_due=native_search_checks.collected_due OR NOT native_search_checks.wanted
                OR native_search_checks.upgrade<>excluded.upgrade,
            wanted_at=CASE WHEN native_search_checks.wanted THEN native_search_checks.wanted_at ELSE now() END,
            wanted=true
         WHERE NOT native_search_checks.wanted
            OR native_search_checks.upgrade<>excluded.upgrade
            OR native_search_checks.below_quality<>excluded.below_quality
            OR native_search_checks.edition_label IS DISTINCT FROM excluded.edition_label
            OR native_search_checks.out_on IS DISTINCT FROM excluded.out_on",
    )
    .bind(library)
    .bind(tmdb)
    .bind(&seasons)
    .bind(&episodes)
    .bind(&dates)
    .bind(&upgrades)
    .bind(&below_quality)
    .bind(&editions)
    .bind(&labels)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE native_search_checks c SET wanted=false
         WHERE library_id=$1 AND tmdb_id=$2 AND wanted AND NOT EXISTS (
             SELECT FROM unnest($3::integer[],$4::integer[],$5::text[]) AS m(season,episode,edition)
             WHERE m.season IS NOT DISTINCT FROM c.season
               AND m.episode IS NOT DISTINCT FROM c.episode
               AND m.edition IS NOT DISTINCT FROM c.edition)",
    )
    .bind(library)
    .bind(tmdb)
    .bind(&seasons)
    .bind(&episodes)
    .bind(&editions)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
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
         UNION SELECT m.tmdb_id,f.name FROM mine m CROSS JOIN unnest(m.other_keys) AS k(title_key)
             JOIN fresh f ON f.title_key=k.title_key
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

/// One missing movie or episode, or one held below its target, and what its last search came to.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Check {
    pub id: i64,
    pub tmdb_id: i64,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub edition: Option<String>,
    pub edition_label: Option<String>,
    pub upgrade: bool,
    pub outcome: Option<String>,
    pub reason: Option<String>,
    pub release: Option<String>,
}

impl Check {
    pub fn scope(&self) -> Option<(i32, i32)> {
        self.season.zip(self.episode)
    }

    /// The movie's edition it is for. None: any.
    pub fn cut(&self) -> Option<Cut> {
        let (key, label) = self.edition.clone().zip(self.edition_label.clone())?;
        Some(Cut::of(key, label))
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

const CHECK: &str =
    "SELECT id,tmdb_id,season,episode,edition,edition_label,upgrade,outcome,reason,release
    FROM native_search_checks c WHERE library_id=$1 AND wanted
      AND (hold_until IS NULL OR hold_until<=now())";

/// The scopes a collected release may fit: the missing ones first, then the newest.
pub async fn collected_due(
    pool: &PgPool,
    library: &str,
    limit: i64,
) -> Result<Vec<Check>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{CHECK} AND collected_due ORDER BY upgrade,out_on DESC NULLS LAST,id LIMIT $2"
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

/// When a scope's date has ended everywhere (`singularr_core::airing`): the live source is not
/// asked for it before.
const OUT_AT: &str = "((out_on+1)+time '12:00') AT TIME ZONE 'UTC'";

/// The scopes that count as missing: the others wait for the end of their air date.
pub fn is_out() -> String {
    format!("coalesce({OUT_AT}<=now(),true)")
}

/// When the live source may be asked for a scope, NULL when at once: after `repeat`
/// hours (an SQL expression), sooner while it is new. A trial's pick rests as long, as the
/// release sent would have ended the search: a trial asks the source no more than the schedule
/// turned on. An episode whose air date has only begun waits for its end.
pub fn live_again(repeat: &str) -> String {
    format!(
        "greatest(c.live_at+make_interval(hours=>CASE
            WHEN c.out_on>=current_date-{NEW_DAYS} THEN least({repeat},{NEW_HOURS})
            WHEN c.out_on>=current_date-{RECENT_DAYS} THEN least({repeat},{RECENT_HOURS})
            ELSE {repeat} END),
          CASE WHEN c.outcome='trial' THEN c.checked_at+make_interval(hours=>{repeat}) END,
          CASE WHEN {OUT_AT}>now() THEN {OUT_AT} END)"
    )
}

/// The scopes the live source is asked for: what is missing, and a file below the cutoff quality.
/// One that only scores below its target waits for a release that comes in: its profile may name a
/// score no release reaches, and a day's searches would go to such files for good.
pub const ASKED_FOR: &str = "(NOT upgrade OR below_quality)";

/// The scopes whose turn at the live source comes next: what a trial picked, once the schedule is
/// turned on, and what only releases without a link were collected for, then what is missing before what could be better, recent ones first, and every
/// fourth turn the one that waited longest, whichever it is. Without a turn of any: only those
/// promised one.
pub async fn live_due(
    pool: &PgPool,
    schedule: &Schedule,
    turn: Turn,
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
        "{CHECK} AND coalesce({}<=now(),true) AND (promised OR ($5 AND {ASKED_FOR}))
         ORDER BY promised DESC,(upgrade AND NOT $3),
                  (coalesce(out_on>=current_date-{RECENT_DAYS},false)<>$3) DESC,
                  live_at NULLS FIRST,out_on DESC NULLS LAST,id LIMIT $4",
        live_again("$2::integer")
    )))
    .bind(&schedule.library_id)
    .bind(schedule.repeat_hours)
    .bind(rest)
    .bind(limit)
    .bind(turn == Turn::Any)
    .fetch_all(pool)
    .await
}

/// Who may ask the live source now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Turn {
    /// The day's searches are used.
    None,
    /// The last search was a moment ago: only what was promised the next turn. A trial picked it
    /// and its owner just turned the schedule on, or its collected releases came without a link.
    Promised,
    Any,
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
fn open(limit: i32, (used, last): (i64, Option<DateTime<Utc>>), now: DateTime<Utc>) -> Turn {
    let apart = chrono::Duration::seconds(86_400 / i64::from(limit.max(1)));
    if used >= i64::from(limit) {
        Turn::None
    } else if last.is_none_or(|at| now - at >= apart) {
        Turn::Any
    } else {
        Turn::Promised
    }
}

pub async fn live_open(pool: &PgPool, schedule: &Schedule) -> Result<Turn, sqlx::Error> {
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
    {
        return Ok(false);
    }
    let used = asked(&mut tx, &schedule.library_id).await?;
    let turn = open(schedule.daily_limit, used, Utc::now());
    if turn == Turn::None {
        return Ok(false);
    }
    let recent: Option<bool> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "UPDATE native_search_checks c SET live_at=now(),promised=false
         WHERE id=$1 AND wanted AND coalesce({}<=now(),true)
           AND (promised OR ($3 AND {ASKED_FOR}))
         RETURNING coalesce(out_on>=current_date-{RECENT_DAYS},false)",
        live_again("$2::integer")
    )))
    .bind(check)
    .bind(schedule.repeat_hours)
    .bind(turn == Turn::Any)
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
    cut: Option<&str>,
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
           AND episode IS NOT DISTINCT FROM $4
           AND ($5::text IS NULL OR edition IS NULL OR edition=$5)",
    )
    .bind(library)
    .bind(tmdb)
    .bind(season)
    .bind(episode)
    .bind(cut)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Some(schedule.live_source))
}

/// Why a scope is left alone: a grab of it went out within a day, or an import of it is still open.
/// An import ends with the file in the library, and what the library holds says the rest. And for
/// an upgrade: the owner brought the last one's original back.
/// A movie's edition rests by itself; what named no edition may be any, and rests each.
pub async fn resting(
    pool: &PgPool,
    library: &str,
    kind: &str,
    tmdb: i64,
    scope: Option<(i32, i32)>,
    cut: Option<&Cut>,
    upgrade: bool,
) -> Result<Option<&'static str>, sqlx::Error> {
    if upgrade && brought_back(pool, library, kind, tmdb, scope, cut).await? {
        return Ok(Some(BROUGHT_BACK));
    }
    let (season, episode) = scope.unzip();
    let (waiting, grabbed): (bool, bool) = sqlx::query_as(
        "SELECT EXISTS (SELECT FROM native_imports i
             WHERE i.library_id=$1 AND i.kind=$2 AND i.tmdb_id=$3
               AND i.state NOT IN ('imported','not_needed','refused','failed','cancelled')
               AND ($4::integer IS NULL OR (i.season=$4 AND $5=ANY(i.episodes)))
               AND ($7::text[] IS NULL OR i.edition IS NULL OR lower(btrim(i.edition))=ANY($7))),
          EXISTS (SELECT FROM native_grabs g JOIN acts a ON a.id=g.act_id
             WHERE g.library_id=$1 AND g.kind=$2 AND g.tmdb_id=$3
               AND ($4::integer IS NULL OR (g.season=$4 AND $5=ANY(g.episodes)))
               AND ($7::text[] IS NULL OR g.edition IS NULL OR lower(btrim(g.edition))=ANY($7))
               AND a.created_at>now()-interval '24 hours' AND a.state<>ALL($6)
               AND NOT EXISTS (SELECT FROM failed_releases f WHERE f.act_id=g.act_id))",
    )
    .bind(library)
    .bind(kind)
    .bind(tmdb)
    .bind(season)
    .bind(episode)
    .bind([outbox::FAILED, outbox::CANCELLED])
    .bind(cut.map(Cut::names))
    .fetch_one(pool)
    .await?;
    Ok(if waiting {
        Some("Import open")
    } else if grabbed {
        Some("Grabbed today")
    } else {
        None
    })
}

/// The episodes of a season that a grab of the last day or an open import is bringing.
pub async fn coming(
    pool: &PgPool,
    library: &str,
    tmdb: i64,
    season: i32,
) -> Result<BTreeSet<i32>, sqlx::Error> {
    let numbers: Vec<i32> = sqlx::query_scalar(
        "SELECT unnest(i.episodes) FROM native_imports i
         WHERE i.library_id=$1 AND i.kind='show' AND i.tmdb_id=$2 AND i.season=$3
           AND i.state NOT IN ('imported','not_needed','refused','failed','cancelled')
         UNION SELECT unnest(g.episodes) FROM native_grabs g JOIN acts a ON a.id=g.act_id
         WHERE g.library_id=$1 AND g.kind='show' AND g.tmdb_id=$2 AND g.season=$3
           AND a.created_at>now()-interval '24 hours' AND a.state<>ALL($4)
           AND NOT EXISTS (SELECT FROM failed_releases f WHERE f.act_id=g.act_id)
           AND NOT EXISTS (SELECT FROM native_imports i
                           WHERE i.grab_act_id=g.act_id AND i.closed_at IS NOT NULL)",
    )
    .bind(library)
    .bind(tmdb)
    .bind(season)
    .bind([outbox::FAILED, outbox::CANCELLED])
    .fetch_all(pool)
    .await?;
    Ok(numbers.into_iter().collect())
}

/// Take the turn of an episode's whole season at the live source: others of it are wanted there
/// too, and the season itself was not asked for within the time between two searches. False: the
/// source is asked for the episode alone. When the others were asked for says nothing here, as
/// their turns come minutes apart.
pub async fn ask_season(pool: &PgPool, check: i64, repeat_hours: i32) -> Result<bool, sqlx::Error> {
    let same = "c.library_id=m.library_id AND c.tmdb_id=m.tmdb_id AND c.season=m.season";
    Ok(sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE native_search_checks m SET season_at=now() WHERE m.id=$1
           AND EXISTS (SELECT FROM native_search_checks c WHERE {same} AND c.id<>m.id
                          AND c.wanted AND {ASKED_FOR} AND {})
           AND NOT EXISTS (SELECT FROM native_search_checks c WHERE {same}
                              AND c.season_at>=now()-make_interval(hours=>$2))",
        is_out()
    )))
    .bind(check)
    .bind(repeat_hours)
    .execute(pool)
    .await?
    .rows_affected()
        == 1)
}

pub const BROUGHT_BACK: &str = "Original brought back";

/// Whether the last replacement of a scope was taken back: the owner prefers the file it had, and
/// nothing replaces it by itself until they replace it again.
pub async fn brought_back(
    pool: &PgPool,
    library: &str,
    kind: &str,
    tmdb: i64,
    scope: Option<(i32, i32)>,
    cut: Option<&Cut>,
) -> Result<bool, sqlx::Error> {
    let (season, episode) = scope.unzip();
    Ok(sqlx::query_scalar::<_, bool>(
        "SELECT undo_act_id IS NOT NULL AND (undone_at IS NOT NULL
                OR EXISTS (SELECT FROM acts a WHERE a.id=undo_act_id AND a.state<>ALL($6)))
         FROM native_replacements WHERE library_id=$1 AND kind=$2 AND tmdb_id=$3
           AND import_id IS NOT NULL
           AND ($4::integer IS NULL OR (season=$4 AND $5=ANY(episodes)))
           AND ($7::text[] IS NULL OR edition IS NULL OR lower(btrim(edition))=ANY($7))
         ORDER BY act_id DESC LIMIT 1",
    )
    .bind(library)
    .bind(kind)
    .bind(tmdb)
    .bind(season)
    .bind(episode)
    .bind([outbox::FAILED, outbox::CANCELLED])
    .bind(cut.map(Cut::names))
    .fetch_optional(pool)
    .await?
    .unwrap_or(false))
}

/// A release that was taken for a scope before and came to nothing.
#[derive(sqlx::FromRow)]
struct Spent {
    source: String,
    indexer_id: i64,
    release_key: String,
    release: String,
    protocol: String,
    info_hash: Option<String>,
}

impl Spent {
    /// The same offer, the same torrent, or the same name from another source.
    fn is(&self, o: &Offered<'_>) -> bool {
        if o.source == self.source && o.indexer == self.indexer_id && o.key == self.release_key {
            return true;
        }
        if let (Some(a), Some(b)) = (o.info_hash, self.info_hash.as_deref()) {
            return a.eq_ignore_ascii_case(b);
        }
        o.protocol.is_none_or(|p| p == self.protocol) && o.name.eq_ignore_ascii_case(&self.release)
    }
}

/// The reasons of a release a schedule passes over.
pub const TAKEN_BEFORE: &str = "taken_before";
pub const ANOTHER_EDITION: &str = "another_edition";
pub const SAME_RELEASE: &str = "same_release";

/// A release's name without what each source writes differently: dots or spaces, brackets, case.
fn plain_name(name: &str) -> String {
    let name = name.trim().to_lowercase();
    let stem = [".mkv", ".mp4", ".avi", ".nzb", ".torrent"]
        .iter()
        .find_map(|end| name.strip_suffix(end))
        .unwrap_or(&name);
    stem.chars().filter(|c| c.is_alphanumeric()).collect()
}

/// The releases a manager fetched or imported for the movie or episode while it had it. What a
/// manager fetched for another library it gave the title to is not counted.
async fn fetched_by_managers(
    pool: &PgPool,
    library: &str,
    kind: &str,
    tmdb: i64,
    scope: Option<(i32, i32)>,
) -> Result<HashSet<String>, sqlx::Error> {
    let (season, episode) = scope.unzip();
    let names: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT h.release FROM manager_history h
          WHERE h.kind=$2 AND h.tmdb_id=$3 AND h.release<>''
            AND h.event IN ('grabbed','downloadFolderImported','movieFolderImported')
            AND ($4::integer IS NULL OR (h.season=$4 AND h.episode=$5))
            AND (EXISTS (SELECT FROM monitoring_transfers x WHERE x.manager=h.manager
                    AND x.kind=$2 AND x.restored_at IS NULL AND $3=ANY(x.titles) AND x.target=$1)
                 OR NOT EXISTS (SELECT FROM monitoring_transfers x WHERE x.manager=h.manager
                    AND x.kind=$2 AND x.restored_at IS NULL AND $3=ANY(x.titles)))",
    )
    .bind(library)
    .bind(kind)
    .bind(tmdb)
    .bind(season)
    .bind(episode)
    .fetch_all(pool)
    .await?;
    Ok(names.iter().map(|n| plain_name(n)).collect())
}

/// Whether an offer is the release a held file came from, as far as the file shows: the same group,
/// source and resolution, and the same size within a hundredth. A repack is another release.
fn same_release(file: &HeldFile, offer: &Candidate) -> bool {
    let (held, c) = (&file.parsed, &offer.parsed);
    let group = held
        .group
        .as_deref()
        .zip(c.group.as_deref())
        .is_some_and(|(a, b)| !a.is_empty() && a.eq_ignore_ascii_case(b));
    let size = file
        .ctx
        .size_bytes
        .zip(offer.offer.size)
        .is_some_and(|(a, b)| a > 0 && a.abs_diff(b) <= a / 100);
    group
        && size
        && offer.episodes.len() <= 1
        && held.quality().is_some()
        && held.quality() == c.quality()
        && (held.proper || held.repack) == (c.proper || c.repack)
}

/// What a schedule passes over, though the search accepts it: a release already taken for the
/// scope whose import was refused, failed, not needed or canceled, whose file was taken back
/// (nobody is at the page to see it come round again), or that did not bring the episode; and for
/// an upgrade, any release taken
/// before, by Singularr or by the manager that had the title, the held file's own included (its name
/// can promise more than the file has), and one of another cut, which would be added beside the file
/// and not replace it.
#[allow(clippy::too_many_arguments)]
pub async fn pass_over(
    pool: &PgPool,
    results: &mut super::native::Results,
    library: &str,
    kind: &str,
    tmdb: i64,
    scope: Option<(i32, i32)>,
    upgrade: bool,
    held: &Holding,
) -> Result<(), sqlx::Error> {
    if results.offers.is_empty() {
        return Ok(());
    }
    let (season, episode) = scope.unzip();
    let spent: Vec<Spent> = sqlx::query_as(
        "SELECT g.source,g.indexer_id,g.release_key,g.release,g.protocol,g.info_hash
         FROM native_grabs g JOIN acts a ON a.id=g.act_id
         LEFT JOIN native_imports i ON i.grab_act_id=g.act_id
         WHERE g.library_id=$1 AND g.kind=$2 AND g.tmdb_id=$3
           AND ($4::integer IS NULL OR (g.season=$4 AND $5=ANY(g.episodes)))
           AND a.state<>ALL($6)
           AND ($7 OR i.id IS NULL OR i.state IN ('not_needed','refused','failed','cancelled')
                OR (i.state='imported' AND $5 IS NOT NULL AND NOT EXISTS (
                        SELECT FROM native_import_files f WHERE f.import_id=i.id
                          AND f.state IN ('placed','in_server') AND $5=ANY(f.episodes)))
                OR EXISTS (SELECT FROM native_replacements r
                           WHERE r.import_id=i.id AND r.undone_at IS NOT NULL))",
    )
    .bind(library)
    .bind(kind)
    .bind(tmdb)
    .bind(season)
    .bind(episode)
    .bind([outbox::FAILED, outbox::CANCELLED])
    .bind(upgrade)
    .fetch_all(pool)
    .await?;
    let links = super::failed::links(pool, results).await?;
    let (theirs, files) = if upgrade {
        let files: &[HeldFile] = match held {
            Holding::Files(files) => files,
            _ => &[],
        };
        let theirs = fetched_by_managers(pool, library, kind, tmdb, scope).await?;
        (theirs, files)
    } else {
        Default::default()
    };
    let mut passed = false;
    for found in &mut results.offers {
        let link = links.get(&(
            found.connector.clone(),
            found.indexer,
            found.release.clone(),
        ));
        let offered = Offered {
            source: &found.connector,
            indexer: found.indexer,
            key: &found.release,
            name: &found.candidate.offer.name,
            protocol: found
                .protocol
                .as_deref()
                .or_else(|| link.map(|(p, _)| p.as_str())),
            info_hash: link.and_then(|(_, h)| h.as_deref()),
        };
        let before = spent.iter().any(|s| s.is(&offered))
            || theirs.contains(&plain_name(&found.candidate.offer.name));
        let c = &mut found.candidate;
        let (code, label) = if before {
            (TAKEN_BEFORE, "Taken before")
        } else if files.iter().any(|f| same_release(f, c)) {
            (SAME_RELEASE, "Already in the library")
        } else if upgrade
            && c.outcome
                .as_ref()
                .is_some_and(|o| o.code == "edition_not_held")
        {
            (ANOTHER_EDITION, "Another edition")
        } else {
            continue;
        };
        c.reasons.insert(
            0,
            Reason {
                kind: Kind::Source,
                code: code.into(),
                label: label.into(),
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
    Ok(())
}

/// Whether a scheduled grab may still be queued, in its transaction: the schedule on as the pass
/// read it, and a movie still monitored and wanted in that edition, `upgrade` when it holds it (an
/// episode's choices are compared with its search's).
pub async fn allows(
    conn: &mut PgConnection,
    library: &str,
    revision: i64,
    kind: &str,
    tmdb: i64,
    cut: Option<&str>,
    upgrade: bool,
) -> Result<bool, sqlx::Error> {
    if kind == "movie" && !cuts::asked(&mut *conn, library, tmdb, cut, upgrade).await? {
        return Ok(false);
    }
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

/// A search's result on its scope. One held is looked at again after an hour. Collected releases
/// that fit and came without a link give it the next turn at the live source, which has one.
pub async fn came(pool: &PgPool, check: i64, source: &str, came: &Came) -> Result<(), sqlx::Error> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE native_search_checks SET checked_at=now(),source=$2,outcome=$3,reason=$4,release=$5,
            act_id=$6,hold_until=CASE WHEN $3='held' THEN now()+interval '1 hour' END,
            promised=promised OR ($2='collected' AND $3='nothing' AND $4=$7 AND {ASKED_FOR})
         WHERE id=$1"
    )))
    .bind(check)
    .bind(source)
    .bind(&came.outcome)
    .bind(&came.reason)
    .bind(&came.release)
    .bind(came.act)
    .bind(super::native::NO_LINK)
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
        let ago = |used, minutes| (used, Some(now - Duration::minutes(minutes)));
        assert_eq!(open(24, (0, None), now), Turn::Any);
        assert_eq!(open(24, ago(1, 59), now), Turn::Promised);
        assert_eq!(open(24, ago(1, 60), now), Turn::Any);
        assert_eq!(open(24, ago(24, 180), now), Turn::None);
        assert_eq!(open(1, ago(1, 23 * 60), now), Turn::None);
    }

    #[test]
    fn settings_outside_their_range_are_refused() {
        let good = Settings {
            mode: TRIAL.into(),
            live_source: "prowlarr".into(),
            daily_limit: DAILY_LIMIT,
            repeat_hours: REPEAT_HOURS,
            upgrades: true,
            replace_mode: AUTO.into(),
            replace_limit: REPLACE_LIMIT,
            keep_days: Some(7),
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
            Settings {
                replace_mode: "always".into(),
                ..good.clone()
            },
            Settings {
                replace_limit: 0,
                ..good.clone()
            },
            Settings {
                keep_days: Some(0),
                ..good.clone()
            },
        ] {
            assert!(bad.refused().is_some(), "{bad:?}");
        }
    }
}
