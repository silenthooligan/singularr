//! What the catalog knows of a title by itself. Radarr and Sonarr tell the poster, the genres and
//! the dates of the titles they hold. Of a title no manager holds, a job reads them from TMDB. It
//! also keeps the days the calendar shows of what a library here monitors, a manager's title among
//! them: once its monitoring moved here, the manager lists it no more.

use super::model::TitleKind;
use super::numbers;
use crate::acquire::wanted;
use crate::core::error::{AppError, AppResult};
use crate::core::journal::Journal;
use crate::core::runtime::{Cx, Done, Failed, Handler};
use crate::core::units;
use crate::metadata::record::{Dates, SeasonSummary, TitleRecord};
use crate::metadata::records::Records;
use crate::metadata::service::ProviderSet;
use async_trait::async_trait;
use chrono::{DateTime, Duration, NaiveDate, NaiveTime, Utc};
use futures::StreamExt;
use singularr_core::airing::{day, ended};
use singularr_core::convention::PLACEHOLDER_TITLE;
use singularr_core::flow::languages::{common_name, terminology};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration as Wait;
use tokio::time::Instant;

/// The key, the kind and the interval of the job. A run that left titles unread is followed by the
/// next one after [`SOON`].
pub const JOB: &str = "singularr:facts";
pub const KIND: &str = "catalog.facts";
pub const EVERY: Wait = Wait::from_secs(600);
const SOON: Wait = Wait::from_secs(20);

/// The most titles of one run, how many are read at a time, and how long a run starts new ones.
const TITLES: i64 = 1000;
const AT_ONCE: usize = 4;
const READING: Wait = Wait::from_secs(240);
const REFUSED: usize = 5;
/// How many days a season without a new episode still counts as current.
const CURRENT: i64 = 120;

/// A title to read, and what for: its own facts, its days, or both.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
struct Due {
    id: i64,
    kind: String,
    tmdb_id: i64,
    /// No manager holds it.
    own: bool,
    /// An active library here monitors something of it.
    watched: bool,
}

/// The titles to read now, those never read first, among them those without a poster.
async fn due(pool: &PgPool, limit: i64) -> Result<Vec<Due>, sqlx::Error> {
    sqlx::query_as(
        "SELECT t.id, t.kind, t.tmdb_id, w.own, w.watched
         FROM titles t
         CROSS JOIN LATERAL (SELECT
             NOT EXISTS (SELECT FROM title_engines e WHERE e.title_id = t.id) AS own,
             EXISTS (SELECT FROM native_monitoring m
                     JOIN defined_libraries d ON d.id = m.library_id AND NOT d.archived
                          AND d.definition->'choices'->>'mode' = 'native'
                     WHERE m.kind = t.kind AND m.tmdb_id = t.tmdb_id AND m.monitored) AS watched) w
         LEFT JOIN title_reads r ON r.title_id = t.id AND r.tmdb_id = t.tmdb_id
         WHERE t.tmdb_id > 0 AND (w.own OR w.watched)
           AND (r.title_id IS NULL OR r.due_at <= now()
                OR (w.own AND NOT r.facts) OR (w.watched AND NOT r.days))
         ORDER BY r.title_id IS NOT NULL, t.poster_url IS NOT NULL, r.due_at, t.id
         LIMIT $1",
    )
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// What one run did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Read {
    pub titles: usize,
    /// Titles TMDB gave no answer for.
    pub refused: usize,
    /// Titles due that this run did not come to.
    pub more: bool,
}

/// Read what is due. A title that cannot be read waits an hour and holds up no other. After
/// [`REFUSED`] of them the run ends: TMDB does not answer, and the rest would only wait for it.
pub async fn pass(pool: &PgPool, metadata: &ProviderSet) -> AppResult<Read> {
    let until = Instant::now() + READING;
    let titles = due(pool, TITLES).await?;
    let full = titles.len() as i64 == TITLES;
    let mut out = Read::default();
    let mut refused = None;
    let records = metadata.records(pool);
    let mut reads = futures::stream::iter(titles)
        .map(|t| {
            let records = &records;
            async move {
                if Instant::now() >= until {
                    return (t, Ok(false));
                }
                let done = read(records, &t, Utc::now()).await;
                (t, done.map(|()| true))
            }
        })
        .buffer_unordered(AT_ONCE);
    while let Some((t, done)) = reads.next().await {
        match done {
            Ok(true) => out.titles += 1,
            Ok(false) => out.more = true,
            Err(e @ (AppError::Db(_) | AppError::Internal(_))) => return Err(e),
            Err(e) => {
                tracing::debug!(title = t.id, error = %e, "a title's facts could not be read");
                let now = Utc::now();
                came(
                    &mut *pool.acquire().await?,
                    &t,
                    now,
                    now + Duration::hours(1),
                    None,
                )
                .await?;
                out.refused += 1;
                refused = Some(e);
                if out.refused >= REFUSED {
                    break;
                }
            }
        }
    }
    out.more |= full && out.refused == 0;
    match refused {
        Some(e) if out.titles == 0 => Err(e),
        _ => Ok(out),
    }
}

/// Read one title and keep what it was read for.
async fn read(records: &Records<'_>, t: &Due, now: DateTime<Utc>) -> AppResult<()> {
    let kind = TitleKind::parse(&t.kind)
        .ok_or_else(|| AppError::Internal(format!("a title of the kind {}", t.kind)))?;
    let record = records.for_catalog(kind, t.tmdb_id, t.watched).await?;
    let lost = record.is_none() || (t.watched && records.gone(kind, t.tmdb_id).await?.is_some());
    let mut days = Vec::new();
    if let Some(r) = record.as_ref().filter(|_| t.watched) {
        days = match kind {
            TitleKind::Movie => releases(&r.dates),
            TitleKind::Show => episodes(records, t.tmdb_id, r, now).await?,
        };
    }
    let again = now
        + record
            .as_ref()
            .map_or(Duration::days(30), |r| wait(kind, r, now));
    // Titles read together are not all read again in the same hour.
    let again = again + Duration::minutes(t.id % 720);
    let keeping = Keeping {
        record: record.as_ref(),
        days: &days,
        lost,
        again,
    };
    keep(records.pool, t, kind, keeping, now).await?;
    Ok(())
}

/// How long the facts of a title hold: a day for what is still to come out or running, else a month.
fn wait(kind: TitleKind, r: &TitleRecord, now: DateTime<Utc>) -> Duration {
    let settled = match kind {
        TitleKind::Movie => {
            wanted::out_on(&r.dates).is_some_and(|d| ended(d + Duration::days(30), now))
        }
        TitleKind::Show => status(kind, r, now) == "ended" && r.dates.next.is_none(),
    };
    Duration::days(if settled { 30 } else { 1 })
}

/// A title's status in the managers' words, by which the pages tell what is not out yet.
fn status(kind: TitleKind, r: &TitleRecord, now: DateTime<Utc>) -> &'static str {
    let passed = |d: &Option<String>| d.as_deref().and_then(day).is_some_and(|d| ended(d, now));
    match kind {
        TitleKind::Movie => {
            let undated = wanted::out_on(&r.dates).is_none();
            if wanted::released(&r.dates, now)
                || (undated && r.status.as_deref() == Some("Released"))
            {
                "released"
            } else if passed(&r.dates.theatrical) || passed(&r.dates.release) {
                "inCinemas"
            } else {
                "announced"
            }
        }
        TitleKind::Show => match r.status.as_deref() {
            Some("Ended" | "Canceled") => "ended",
            _ if passed(&r.dates.first) => "continuing",
            _ => "upcoming",
        },
    }
}

/// TMDB joins some of its genres for shows. The managers name each by itself.
fn genres(listed: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for word in listed.iter().flat_map(|g| g.split(" & ")) {
        let word = if word == "Sci-Fi" {
            "Science Fiction"
        } else {
            word
        };
        if !word.is_empty() && !out.iter().any(|g| g == word) {
            out.push(word.to_string());
        }
    }
    out
}

/// A language TMDB names by its two letters, in words as the managers write it.
fn language(code: Option<&str>) -> Option<String> {
    let code = match code?.trim() {
        // TMDB's own code for Cantonese.
        "cn" => "zh",
        code => code,
    };
    common_name(terminology(code)?).map(String::from)
}

/// One day of a title.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Day {
    what: &'static str,
    season: i32,
    episode: i32,
    day: NaiveDate,
    name: Option<String>,
}

/// A movie's days: in theaters, else its general release, then digital and physical.
fn releases(dates: &Dates) -> Vec<Day> {
    [
        (
            "theaters",
            dates.theatrical.as_ref().or(dates.release.as_ref()),
        ),
        ("digital", dates.digital.as_ref()),
        ("physical", dates.physical.as_ref()),
    ]
    .into_iter()
    .filter_map(|(what, date)| {
        Some(Day {
            what,
            season: 0,
            episode: 0,
            day: day(date?)?,
            name: None,
        })
    })
    .collect()
}

/// The seasons whose days are read: those with episodes to come, those that began lately, and the
/// last one while its show was on lately. Three at most, the newest.
fn current(seasons: &[SeasonSummary], last: Option<NaiveDate>, today: NaiveDate) -> Vec<i32> {
    let lately = |d: NaiveDate| today - d < Duration::days(CURRENT);
    let newest = seasons
        .iter()
        .filter(|s| s.number > 0 && s.aired > 0)
        .map(|s| s.number)
        .max();
    let mut out: Vec<i32> = seasons
        .iter()
        .filter(|s| {
            s.number > 0
                && s.total > 0
                && (s.aired < s.total
                    || s.air_date.as_deref().and_then(day).is_some_and(lately)
                    || (Some(s.number) == newest && last.is_some_and(lately)))
        })
        .map(|s| s.number)
        .collect();
    out.sort_unstable();
    out.split_off(out.len().saturating_sub(3))
}

/// The dated episodes of a show's current seasons.
async fn episodes(
    records: &Records<'_>,
    tmdb: i64,
    r: &TitleRecord,
    now: DateTime<Utc>,
) -> AppResult<Vec<Day>> {
    let last = r.dates.last.as_deref().and_then(day);
    let listed = r.seasons.as_deref().unwrap_or_default();
    let seasons = current(listed, last, now.date_naive());
    let mut out: Vec<Day> = Vec::new();
    for season in seasons {
        for e in records.season_today(tmdb, season).await?.episodes {
            let twice = out
                .iter()
                .any(|d| (d.season, d.episode) == (season, e.number));
            let Some(day) = e.air_date.as_deref().and_then(day).filter(|_| e.number > 0) else {
                continue;
            };
            if !twice {
                out.push(Day {
                    what: "episode",
                    season,
                    episode: e.number,
                    day,
                    name: e.title,
                });
            }
        }
    }
    Ok(out)
}

/// An image as the managers write its address (`api::pages::labels::poster` reads it back): a path
/// is TMDB's.
fn image(path: Option<&String>) -> Option<String> {
    path.map(|p| {
        if p.starts_with('/') {
            format!("https://image.tmdb.org/t/p/original{p}")
        } else {
            p.clone()
        }
    })
}

/// The TMDB id of a title's collection.
fn collection(r: &TitleRecord) -> Option<i64> {
    let id = &r.collection.as_ref()?.id;
    id.strip_prefix("collection-")?.parse().ok()
}

fn midnight(date: Option<&String>) -> Option<DateTime<Utc>> {
    Some(day(date?)?.and_time(NaiveTime::MIN).and_utc())
}

/// What a title was read for, and when it is read again.
struct Keeping<'a> {
    record: Option<&'a TitleRecord>,
    days: &'a [Day],
    /// Its source has no such record, or none any more.
    lost: bool,
    again: DateTime<Utc>,
}

/// Keep what a title was read for. Its own facts only while no manager holds it: a manager that
/// listed it meanwhile has the word.
async fn keep(
    pool: &PgPool,
    t: &Due,
    kind: TitleKind,
    what: Keeping<'_>,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let Keeping {
        record,
        days,
        lost,
        again,
    } = what;
    let mut tx = pool.begin().await?;
    if let Some(r) = record.filter(|_| t.own) {
        let written = sqlx::query(OWN_FACTS)
            .bind(t.id)
            .bind(t.tmdb_id)
            .bind(image(r.poster.as_ref()))
            .bind(image(r.backdrop.as_ref()))
            .bind(&r.overview)
            .bind(genres(&r.genres))
            .bind(r.runtime)
            .bind(&r.certification)
            .bind(&r.studio)
            .bind(&r.network)
            .bind(&r.collection_name)
            .bind(collection(r))
            .bind(r.ratings.tmdb.as_ref().map(|s| s.score))
            .bind(&r.original_title)
            .bind(language(r.language.as_deref()))
            .bind(status(kind, r, now))
            .bind(midnight(r.dates.first.as_ref()))
            // The day alone is known: noon is the same day nearly everywhere.
            .bind(midnight(r.dates.next.as_ref()).map(|at| at + Duration::hours(12)))
            .bind(midnight(r.dates.theatrical.as_ref()))
            .bind(midnight(r.dates.digital.as_ref()))
            .bind(r.year)
            .bind(r.tvdb)
            .bind(&r.imdb)
            .execute(&mut *tx)
            .await?
            .rows_affected()
            > 0;
        if let Some(seasons) = r.seasons.as_ref().filter(|_| written) {
            own_seasons(&mut tx, t.id, seasons).await?;
        }
    }
    if t.watched {
        sqlx::query("DELETE FROM title_days WHERE title_id = $1")
            .bind(t.id)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO title_days (title_id, what, season, episode, day, name)
             SELECT t.id, d.what, d.season, d.episode, d.day, d.name
             FROM titles t, unnest($2::text[], $3::int[], $4::int[], $5::date[], $6::text[])
                  AS d(what, season, episode, day, name)
             WHERE t.id = $1",
        )
        .bind(t.id)
        .bind(days.iter().map(|d| d.what).collect::<Vec<_>>())
        .bind(days.iter().map(|d| d.season).collect::<Vec<_>>())
        .bind(days.iter().map(|d| d.episode).collect::<Vec<_>>())
        .bind(days.iter().map(|d| d.day).collect::<Vec<_>>())
        .bind(days.iter().map(|d| d.name.clone()).collect::<Vec<_>>())
        .execute(&mut *tx)
        .await?;
        // The pages name an episode's file by the catalog. A title it knows stays while TMDB has
        // none yet.
        sqlx::query(
            "INSERT INTO episodes (title_id, season_number, episode_number, name)
             SELECT d.title_id, d.season, d.episode, d.name FROM title_days d
             WHERE d.title_id = $1 AND d.what = 'episode' AND d.name IS NOT NULL AND $2
             ON CONFLICT (title_id, season_number, episode_number) DO UPDATE
             SET name = EXCLUDED.name WHERE episodes.name IS NULL OR EXCLUDED.name !~* $3",
        )
        .bind(t.id)
        .bind(t.own)
        .bind(PLACEHOLDER_TITLE)
        .execute(&mut *tx)
        .await?;
    }
    came(&mut tx, t, now, again, Some(lost)).await?;
    tx.commit().await
}

/// Remember what a title was read for, and when it is read again. One TMDB does not know counts as
/// read: asking again tomorrow gives the same. `lost` is `None` when nothing answered.
async fn came(
    conn: &mut sqlx::PgConnection,
    t: &Due,
    now: DateTime<Utc>,
    again: DateTime<Utc>,
    lost: Option<bool>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO title_reads (title_id, tmdb_id, facts, days, read_at, due_at, lost_at)
         SELECT id, $2, $3, $4, $5, $6, CASE WHEN $7 THEN $5 END FROM titles WHERE id = $1
         ON CONFLICT (title_id) DO UPDATE SET tmdb_id = EXCLUDED.tmdb_id, facts = EXCLUDED.facts,
             days = EXCLUDED.days, read_at = EXCLUDED.read_at, due_at = EXCLUDED.due_at,
             lost_at = CASE WHEN $7::boolean IS NULL AND title_reads.tmdb_id = EXCLUDED.tmdb_id
                            THEN title_reads.lost_at
                            WHEN $7 THEN coalesce(CASE WHEN title_reads.tmdb_id = EXCLUDED.tmdb_id
                                THEN title_reads.lost_at END, EXCLUDED.lost_at) END",
    )
    .bind(t.id)
    .bind(t.tmdb_id)
    .bind(t.own)
    .bind(t.watched)
    .bind(now)
    .bind(again)
    .bind(lost)
    .execute(conn)
    .await
    .map(|_| ())
}

/// A fact TMDB does not give keeps the stored one. The next episode is the exception: none is an
/// answer. An id another title of the kind already holds is not taken.
const OWN_FACTS: &str = "UPDATE titles t SET
        poster_url = COALESCE($3, t.poster_url),
        fanart_url = COALESCE($4, t.fanart_url),
        overview = COALESCE($5, t.overview),
        genres = CASE WHEN cardinality($6::text[]) > 0 THEN $6 ELSE t.genres END,
        runtime_minutes = COALESCE($7, t.runtime_minutes),
        certification = COALESCE($8, t.certification),
        studio = COALESCE($9, t.studio),
        network = COALESCE($10, t.network),
        collection = COALESCE($11, t.collection),
        collection_tmdb_id = COALESCE($12, t.collection_tmdb_id),
        rating = COALESCE($13, t.rating),
        original_title = COALESCE($14, t.original_title),
        original_language = COALESCE($15, t.original_language),
        status = $16,
        first_aired = COALESCE($17, t.first_aired),
        next_airing = $18,
        in_cinemas = COALESCE($19, t.in_cinemas),
        digital_release = COALESCE($20, t.digital_release),
        year = COALESCE(t.year, $21),
        tvdb_id = COALESCE(t.tvdb_id, CASE WHEN NOT EXISTS (SELECT FROM titles o
            WHERE o.kind = t.kind AND o.tvdb_id = $22 AND o.id <> t.id) THEN $22 END),
        imdb_id = COALESCE(t.imdb_id, CASE WHEN NOT EXISTS (SELECT FROM titles o
            WHERE o.kind = t.kind AND o.imdb_id = $23 AND o.id <> t.id) THEN $23 END),
        updated_at = now()
     WHERE t.id = $1 AND t.tmdb_id = $2
       AND NOT EXISTS (SELECT FROM title_engines e WHERE e.title_id = t.id)";

/// The seasons of a show no manager holds: how many episodes each has, and how many aired.
async fn own_seasons(
    conn: &mut sqlx::PgConnection,
    title_id: i64,
    seasons: &[SeasonSummary],
) -> Result<(), sqlx::Error> {
    let mut listed: Vec<&SeasonSummary> = seasons.iter().collect();
    listed.sort_by_key(|s| s.number);
    listed.dedup_by_key(|s| s.number);
    let numbers: Vec<i32> = listed.iter().map(|s| s.number).collect();
    sqlx::query("DELETE FROM seasons WHERE title_id = $1 AND NOT (season_number = ANY($2))")
        .bind(title_id)
        .bind(&numbers)
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        "INSERT INTO seasons (title_id, season_number, episode_count, total_episode_count,
                              episode_file_count)
         SELECT $1, s.number, s.aired, s.total,
                (SELECT count(DISTINCT e.number) FROM copies c
                 CROSS JOIN LATERAL unnest(c.episode_numbers) AS e(number)
                 WHERE c.title_id = $1 AND c.season_number = s.number)
         FROM unnest($2::int[], $3::int[], $4::int[]) AS s(number, aired, total)
         ON CONFLICT (title_id, season_number) DO UPDATE SET
             episode_count = EXCLUDED.episode_count,
             total_episode_count = EXCLUDED.total_episode_count,
             episode_file_count = EXCLUDED.episode_file_count",
    )
    .bind(title_id)
    .bind(&numbers)
    .bind(listed.iter().map(|s| s.aired).collect::<Vec<_>>())
    .bind(listed.iter().map(|s| s.total).collect::<Vec<_>>())
    .execute(conn)
    .await
    .map(|_| ())
}

/// One day of the calendar: a title an active library here monitors, and whether the library
/// holds what comes out.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct CalendarDay {
    pub title_id: i64,
    pub kind: String,
    pub what: String,
    pub season: i32,
    pub episode: i32,
    pub day: NaiveDate,
    pub name: Option<String>,
    pub held: bool,
}

/// The days from `from` to `to` of what a library here monitors. An episode follows its own
/// choice, else its season's, else the show's (`acquire::wanted::Chosen`).
pub async fn calendar(
    pool: &PgPool,
    from: NaiveDate,
    to: NaiveDate,
) -> Result<Vec<CalendarDay>, sqlx::Error> {
    sqlx::query_as(
        "SELECT d.title_id, t.kind, d.what, d.season, d.episode, d.day, d.name,
                bool_or(EXISTS (SELECT FROM defined_plex_sections s
                    JOIN copies c ON c.engine = s.source AND c.library_id = s.library
                    WHERE s.id = l.id AND c.title_id = d.title_id
                      AND (d.what <> 'episode' OR (c.season_number = d.season
                           AND d.episode = ANY(c.episode_numbers))))) AS held
         FROM title_days d
         JOIN titles t ON t.id = d.title_id
         JOIN defined_libraries l ON NOT l.archived AND l.definition->>'kind' = t.kind
              AND l.definition->'choices'->>'mode' = 'native'
         CROSS JOIN LATERAL (
             SELECT m.monitored FROM native_monitoring m
             WHERE m.library_id = l.id AND m.kind = t.kind AND m.tmdb_id = t.tmdb_id
               AND (m.season IS NULL OR m.season = d.season)
               AND (m.episode IS NULL OR m.episode = d.episode)
             ORDER BY m.episode IS NULL, m.season IS NULL LIMIT 1) choice
         WHERE d.day BETWEEN $1 AND $2 AND choice.monitored
         GROUP BY d.title_id, t.kind, d.what, d.season, d.episode, d.day, d.name
         ORDER BY d.day, d.title_id, d.season, d.episode, d.what",
    )
    .bind(from)
    .bind(to)
    .fetch_all(pool)
    .await
}

pub struct FactsJob {
    pub pool: PgPool,
    pub journal: Journal,
    pub metadata: Arc<ProviderSet>,
}

#[async_trait]
impl Handler for FactsJob {
    async fn run(&self, _: Cx) -> Result<Done, Failed> {
        let failed = |e: AppError| Failed::from(e.to_string());
        // First the number: what a title is read by.
        let given = numbers::pass(&self.pool, &self.journal, &self.metadata)
            .await
            .map_err(failed)?;
        let read = pass(&self.pool, &self.metadata).await.map_err(failed)?;
        let mut note = units::counted(read.titles as i64, "title", "titles");
        if given > 0 {
            let given = units::counted(given as i64, "number", "numbers");
            note = format!("{note}, {given} found");
        }
        Ok(Done {
            again: read.more.then_some(SOON),
            ..Done::from(note)
        })
    }
}
