//! Native monitoring (0073): each Native library's choice for a movie, a whole show, a season or
//! an episode, kept by the title's kind and TMDB id; the title a choice brings into the catalog;
//! and what a Native library's media server section holds of a title.
use super::*;

/// The library a choice is made in, as a change reads it: held until the change commits, so it
/// is not archived or edited under the change.
pub async fn library_for_change(
    conn: &mut PgConnection,
    id: &str,
) -> Result<Option<crate::catalog::defined::DefinedLibrary>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id,revision,archived,definition FROM defined_libraries WHERE id=$1 FOR SHARE",
    )
    .bind(id)
    .fetch_optional(conn)
    .await
}

/// One choice of a library: a movie or a whole show (no season), a season (no episode) or an
/// episode.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct MonitoringRow {
    pub library_id: String,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub episode_tmdb_id: Option<i64>,
    pub monitored: bool,
    pub set_by: String,
    pub set_at: DateTime<Utc>,
}

/// Every choice made for a title (its kind and TMDB id) in every library, by library, broadest
/// first.
pub async fn monitoring_rows(
    pool: &PgPool,
    kind: &str,
    tmdb: i64,
) -> Result<Vec<MonitoringRow>, sqlx::Error> {
    sqlx::query_as(
        "SELECT library_id, season, episode, episode_tmdb_id, monitored, set_by, set_at FROM native_monitoring
         WHERE kind = $1 AND tmdb_id = $2
         ORDER BY library_id, season NULLS FIRST, episode NULLS FIRST",
    )
    .bind(kind)
    .bind(tmdb)
    .fetch_all(pool)
    .await
}

/// Every choice a library made for a title, broadest first.
pub async fn title_choices(
    conn: &mut PgConnection,
    library: &str,
    kind: &str,
    tmdb: i64,
) -> Result<Vec<MonitoringRow>, sqlx::Error> {
    sqlx::query_as(
        "SELECT library_id, season, episode, episode_tmdb_id, monitored, set_by, set_at
         FROM native_monitoring WHERE library_id=$1 AND kind=$2 AND tmdb_id=$3
         ORDER BY season NULLS FIRST, episode NULLS FIRST",
    )
    .bind(library)
    .bind(kind)
    .bind(tmdb)
    .fetch_all(conn)
    .await
}

/// Include explicit overrides in other seasons. Identifiers can move across
/// season boundaries and must never silently move an override with them.
pub async fn show_choices(
    conn: &mut PgConnection,
    library: &str,
    tmdb: i64,
) -> Result<Vec<MonitoringRow>, sqlx::Error> {
    sqlx::query_as("SELECT library_id, season, episode, episode_tmdb_id, monitored, set_by, set_at FROM native_monitoring
        WHERE library_id=$1 AND kind='show' AND tmdb_id=$2
        ORDER BY season NULLS FIRST, episode NULLS FIRST")
        .bind(library).bind(tmdb).fetch_all(conn).await
}

/// A choice to make: the library, the title and the scope.
#[derive(Debug, Clone, Copy)]
pub struct Choice<'a> {
    pub library: &'a str,
    pub kind: &'a str,
    pub tmdb: i64,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub episode_tmdb_id: Option<i64>,
    pub monitored: bool,
}

/// A choice below the scope that a change replaced, or one Remove from library took.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, sqlx::FromRow)]
pub struct ReplacedChoice {
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub monitored: bool,
}

/// What a change did: the scope's own choice before it (none when it had none), and the choices
/// below it that it replaced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChoiceMade {
    pub before: Option<bool>,
    pub replaced: Vec<ReplacedChoice>,
}

/// Make a choice. A whole show's replaces every choice of its regular seasons and their episodes,
/// a season's every choice of its episodes; an episode's and a movie's replace nothing. `None`:
/// the scope already had this choice and nothing below it, and nothing is written.
pub async fn set_monitoring(
    conn: &mut PgConnection,
    c: &Choice<'_>,
    actor: &str,
) -> Result<Option<ChoiceMade>, sqlx::Error> {
    let previous: Option<(bool, Option<i64>)> = sqlx::query_as(
        "SELECT monitored, episode_tmdb_id FROM native_monitoring
         WHERE library_id = $1 AND kind = $2 AND tmdb_id = $3
           AND season IS NOT DISTINCT FROM $4 AND episode IS NOT DISTINCT FROM $5 FOR UPDATE",
    )
    .bind(c.library)
    .bind(c.kind)
    .bind(c.tmdb)
    .bind(c.season)
    .bind(c.episode)
    .fetch_optional(&mut *conn)
    .await?;
    // The choices below the scope: of a whole show, its regular seasons and their episodes; of
    // a season, its episodes. An episode and a movie have none.
    let replaced: Vec<ReplacedChoice> = sqlx::query_as(
        "SELECT season, episode, monitored FROM native_monitoring
         WHERE library_id = $1 AND kind = $2 AND tmdb_id = $3 AND kind = 'show'
           AND $5::integer IS NULL
           AND (($4::integer IS NULL AND season > 0) OR (season = $4 AND episode IS NOT NULL))
         ORDER BY season, episode NULLS FIRST FOR UPDATE",
    )
    .bind(c.library)
    .bind(c.kind)
    .bind(c.tmdb)
    .bind(c.season)
    .bind(c.episode)
    .fetch_all(&mut *conn)
    .await?;
    let before = previous.map(|x| x.0);
    if previous == Some((c.monitored, c.episode_tmdb_id)) && replaced.is_empty() {
        return Ok(None);
    }
    if !replaced.is_empty() {
        sqlx::query(
            "DELETE FROM native_monitoring
             WHERE library_id = $1 AND kind = $2 AND tmdb_id = $3 AND kind = 'show'
               AND $5::integer IS NULL
               AND (($4::integer IS NULL AND season > 0) OR (season = $4 AND episode IS NOT NULL))",
        )
        .bind(c.library)
        .bind(c.kind)
        .bind(c.tmdb)
        .bind(c.season)
        .bind(c.episode)
        .execute(&mut *conn)
        .await?;
    }
    sqlx::query(
        "INSERT INTO native_monitoring (library_id, kind, tmdb_id, season, episode, monitored, set_by, episode_tmdb_id)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
         ON CONFLICT ON CONSTRAINT native_monitoring_scope
         DO UPDATE SET episode_tmdb_id = EXCLUDED.episode_tmdb_id, monitored = EXCLUDED.monitored, set_by = EXCLUDED.set_by, set_at = now()",
    )
    .bind(c.library)
    .bind(c.kind)
    .bind(c.tmdb)
    .bind(c.season)
    .bind(c.episode)
    .bind(c.monitored)
    .bind(actor)
    .bind(c.episode_tmdb_id)
    .execute(&mut *conn)
    .await?;
    Ok(Some(ChoiceMade { before, replaced }))
}

/// Take one scope's own choice away: the choice above it covers it again.
pub async fn remove_choice(conn: &mut PgConnection, c: &Choice<'_>) -> Result<(), sqlx::Error> {
    sqlx::query(
        "DELETE FROM native_monitoring WHERE library_id=$1 AND kind=$2 AND tmdb_id=$3
           AND season IS NOT DISTINCT FROM $4 AND episode IS NOT DISTINCT FROM $5",
    )
    .bind(c.library)
    .bind(c.kind)
    .bind(c.tmdb)
    .bind(c.season)
    .bind(c.episode)
    .execute(conn)
    .await
    .map(|_| ())
}

/// Remove from library: every choice a library made for a title (its kind and TMDB id), on or
/// off, of every scope, broadest first, and the title's own profile and folder in it. None when it
/// had no choice.
pub async fn remove_choices(
    conn: &mut PgConnection,
    library: &str,
    kind: &str,
    tmdb: i64,
) -> Result<Vec<ReplacedChoice>, sqlx::Error> {
    let mut removed: Vec<ReplacedChoice> = sqlx::query_as(
        "DELETE FROM native_monitoring WHERE library_id = $1 AND kind = $2 AND tmdb_id = $3
         RETURNING season, episode, monitored",
    )
    .bind(library)
    .bind(kind)
    .bind(tmdb)
    .fetch_all(&mut *conn)
    .await?;
    sqlx::query(
        "DELETE FROM native_title_profiles WHERE library_id = $1 AND kind = $2 AND tmdb_id = $3",
    )
    .bind(library)
    .bind(kind)
    .bind(tmdb)
    .execute(&mut *conn)
    .await?;
    if kind == "movie" {
        sqlx::query("DELETE FROM native_title_editions WHERE library_id = $1 AND tmdb_id = $2")
            .bind(library)
            .bind(tmdb)
            .execute(conn)
            .await?;
    }
    removed.sort_by_key(|c| (c.season.is_some(), c.season, c.episode.is_some(), c.episode));
    Ok(removed)
}

/// The catalog's titles of a kind and TMDB id: one, or none; more than one is a conflict the
/// caller reports.
pub async fn titles_by_tmdb(
    conn: &mut PgConnection,
    kind: &str,
    tmdb: i64,
) -> Result<Vec<i64>, sqlx::Error> {
    sqlx::query_scalar("SELECT id FROM titles WHERE kind = $1 AND tmdb_id = $2 ORDER BY id")
        .bind(kind)
        .bind(tmdb)
        .fetch_all(conn)
        .await
}

/// A title a monitoring choice brings into the catalog, from its metadata record. `title` is as
/// the catalog keeps it: cleaned and cut by the caller.
#[derive(Debug, Clone)]
pub struct NewTitle<'a> {
    pub kind: &'a str,
    pub tmdb: i64,
    pub tvdb: Option<i64>,
    pub imdb: Option<&'a str>,
    pub title: &'a str,
    pub year: Option<i32>,
}

/// The title [`introduce_title`] gives a choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::FromRow)]
pub struct Introduced {
    pub id: i64,
    /// Written now.
    pub added: bool,
    /// The one agreeing title the catalog had, which took the TMDB id now.
    pub filled: bool,
}

/// Bring a title into the catalog as a media server's pass would (`record_server_title.sql`):
/// the same candidates by TMDB, TVDB and IMDb id, the same key (`show:tvdb:<id>` for a show with
/// a TVDB id, else `<kind>:tmdb:<id>`), so the pass that lists the title later finds it as its
/// single candidate and holds the same id. The title is written now (`added`), or it is the one
/// agreeing title the catalog has, found by its TVDB or IMDb id, which takes the TMDB id when it
/// has none (`filled`), so that the choice, kept by TMDB id, holds it. `None`: candidates that
/// disagree, and nothing is written ([`identity_conflict`] says how).
pub async fn introduce_title(
    conn: &mut PgConnection,
    t: &NewTitle<'_>,
) -> Result<Option<Introduced>, sqlx::Error> {
    sqlx::query_as(
        "WITH candidates AS MATERIALIZED (
             SELECT id, tmdb_id, tvdb_id, imdb_id FROM titles
             WHERE kind = $1 AND (tmdb_id = $2 OR tvdb_id = $3 OR imdb_id = $4)
         ), matched AS (
             SELECT id FROM candidates
             WHERE (SELECT count(*) FROM candidates) = 1
               AND (tmdb_id IS NULL OR tmdb_id = $2)
               AND (tvdb_id IS NULL OR $3::bigint IS NULL OR tvdb_id = $3)
               AND (imdb_id IS NULL OR $4::text IS NULL OR imdb_id = $4)
         ), filled AS (
             UPDATE titles SET tmdb_id = $2, updated_at = now()
             WHERE id IN (SELECT id FROM matched) AND tmdb_id IS NULL
             RETURNING id
         ), introduced AS (
             INSERT INTO titles (ext_key, kind, tmdb_id, tvdb_id, imdb_id, title, sort_title, year)
             SELECT CASE WHEN $1 = 'show' AND $3::bigint IS NOT NULL THEN 'show:tvdb:' || $3::bigint
                         ELSE $1 || ':tmdb:' || $2::bigint END, $1, $2, $3, $4, $5, $6, $7
             WHERE NOT EXISTS (SELECT 1 FROM candidates)
             ON CONFLICT (ext_key) DO NOTHING
             RETURNING id
         )
         SELECT id, true AS added, false AS filled FROM introduced
         UNION ALL
         SELECT id, false, EXISTS (SELECT 1 FROM filled) FROM matched",
    )
    .bind(t.kind)
    .bind(t.tmdb)
    .bind(t.tvdb)
    .bind(t.imdb)
    .bind(t.title.trim())
    .bind(super::ingest::sort_name(t.title.trim()))
    .bind(t.year.filter(|y| *y > 0))
    .fetch_optional(conn)
    .await
}

/// Why [`introduce_title`] wrote nothing, in words the owner can act on: the catalog's titles
/// that share an id of the record and disagree on another.
pub async fn identity_conflict(
    conn: &mut PgConnection,
    t: &NewTitle<'_>,
) -> Result<String, sqlx::Error> {
    let found: Vec<(Option<i64>, Option<i64>, Option<String>)> = sqlx::query_as(
        "SELECT tmdb_id, tvdb_id, imdb_id FROM titles
         WHERE kind = $1 AND (tmdb_id = $2 OR tvdb_id = $3 OR imdb_id = $4) ORDER BY id",
    )
    .bind(t.kind)
    .bind(t.tmdb)
    .bind(t.tvdb)
    .bind(t.imdb)
    .fetch_all(conn)
    .await?;
    Ok(match found.as_slice() {
        [(tmdb, tvdb, imdb)] => {
            let by = match (t.tvdb, t.imdb) {
                (Some(id), _) if *tvdb == Some(id) => format!("TVDB ID {id}"),
                (_, Some(id)) if imdb.as_deref() == Some(id) => format!("IMDb ID {id}"),
                _ => format!("TMDB ID {}", t.tmdb),
            };
            let other = if tmdb.is_some_and(|id| id != t.tmdb) {
                "TMDB ID"
            } else if tvdb.is_some() && t.tvdb.is_some() && *tvdb != t.tvdb {
                "TVDB ID"
            } else {
                "IMDb ID"
            };
            format!(
                "The catalog's {} with {by} has a different {other}.",
                t.kind
            )
        }
        [] => format!(
            "The catalog's key for this {} belongs to a title with other IDs.",
            t.kind
        ),
        many => format!(
            "{} titles in the catalog share this {}'s TVDB or IMDb ID.",
            many.len(),
            t.kind
        ),
    })
}

/// A catalog title's name, as the catalog keeps it.
pub async fn title_name(conn: &mut PgConnection, id: i64) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT title FROM titles WHERE id = $1")
        .bind(id)
        .fetch_optional(conn)
        .await
}

/// The catalog's titles in a library: those its choices name, on or off, by kind and TMDB id, and
/// those Singularr found in its folders. Archiving it may release them.
pub async fn titles_in_library(
    conn: &mut PgConnection,
    library: &str,
) -> Result<Vec<i64>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT t.id FROM native_monitoring m
         JOIN titles t ON t.kind = m.kind AND t.tmdb_id = m.tmdb_id
         WHERE m.library_id = $1
         UNION SELECT title_id FROM title_server WHERE server = 'singularr' AND library_id = $1
         ORDER BY 1",
    )
    .bind(library)
    .fetch_all(conn)
    .await
}

/// The media server section a Native library stands for (`defined_plex_sections`): none for an
/// archived library or one whose section the server does not list.
pub async fn native_section(pool: &PgPool, library: &str) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT library FROM defined_plex_sections WHERE id=$1")
        .bind(library)
        .fetch_optional(pool)
        .await
}

/// Whether a library Singularr reads from its folders is still to be read: brought back, its files
/// come with the next reading. A media server's list may stand in on its pages meanwhile, but it
/// does not say what is missing.
pub async fn native_being_read(pool: &PgPool, library: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM library_scans WHERE library_id=$1 AND last_ok_at IS NOT NULL)
            AND NOT EXISTS(SELECT FROM libraries WHERE id=$1 AND integration=$2)",
    )
    .bind(library)
    .bind(crate::core::model::SINGULARR)
    .fetch_one(pool)
    .await
}

/// Whether a Native library's section holds the title (`defined_plex_titles`).
pub async fn native_holds(
    pool: &PgPool,
    library: &str,
    title_id: i64,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM defined_plex_titles WHERE id=$1 AND title_id=$2)",
    )
    .bind(library)
    .bind(title_id)
    .fetch_one(pool)
    .await
}

/// A linked show alone does not say whether an episode exists. A single
/// current show listing with a count that all the distinct episode numbers
/// on its files account for can establish a gap. Count shared parts once
/// per episode, multiple versions of the same episode just once.
pub async fn episode_unknown(
    pool: &PgPool,
    library: &str,
    title_id: i64,
    episode: Option<(i32, i32)>,
    read: Option<&[(i32, i32)]>,
) -> Result<bool, sqlx::Error> {
    // A new inventory can replace one episode with another between pages.
    // Verify membership as well as the count before treating a gap as real.
    let (seasons, numbers): (Vec<_>, Vec<_>) = read.unwrap_or_default().iter().copied().unzip();
    sqlx::query_scalar(
        "WITH held AS (
             SELECT d.source, d.library, t.listed_episodes
             FROM defined_plex_sections d JOIN title_server t
               ON t.server=d.source AND t.library_id=d.library
             WHERE d.id=$1 AND d.kind='show' AND t.title_id=$2
         ), listed AS (
             SELECT DISTINCT c.season_number AS season, e.number AS episode
             FROM held h JOIN copies c ON c.engine=h.source AND c.library_id=h.library
             CROSS JOIN LATERAL unnest(c.episode_numbers) AS e(number)
             WHERE c.title_id=$2 AND c.season_number>=0 AND e.number>0
         )
         SELECT EXISTS(SELECT FROM held) AND (
             (SELECT count(*) FROM held) <> 1
             OR (SELECT min(listed_episodes) FROM held) IS DISTINCT FROM (SELECT count(*) FROM listed)
             OR EXISTS(SELECT FROM listed WHERE season=$3 AND episode=$4)
             OR ($5 AND (
                 cardinality($6::integer[]) <> (SELECT count(*) FROM listed)
                 OR EXISTS (SELECT season, episode FROM listed
                            EXCEPT SELECT * FROM unnest($6::integer[], $7::integer[])))))",
    )
    .bind(library)
    .bind(title_id)
    .bind(episode.map(|p| p.0))
    .bind(episode.map(|p| p.1))
    .bind(read.is_some())
    .bind(seasons)
    .bind(numbers)
    .fetch_one(pool)
    .await
}

/// A title's choice as the title page reads it: monitored when any active Native library of its
/// kind monitors any of it, unmonitored when none does, and `None` without an active Native
/// library of its kind. With it the title's quality profile there, its own or the library's, and
/// when the title came in: with its first file, else with its first choice.
#[derive(Debug, Clone, Default, PartialEq, sqlx::FromRow)]
pub struct NativeChoice {
    pub monitored: Option<bool>,
    pub profile: Option<String>,
    pub added: Option<DateTime<Utc>>,
    /// The library that decides for the title (`native_home`); the caller that asked sets it.
    #[sqlx(default)]
    pub home: Option<String>,
}

/// The active Native library that decides for a title, as its id: it holds a choice for the
/// title, and each manager that still lists the title gave its titles of that kind to it
/// (`monitoring_transfers`, not brought back). A title a manager holds and never gave up stays
/// its manager's, whatever a Native library chooses for it. Where several libraries qualify (a
/// trial library beside the real one), the library with the most choices.
pub async fn native_home(
    pool: &PgPool,
    kind: &str,
    tmdb: i64,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT d.id FROM defined_libraries d
         WHERE NOT d.archived AND d.definition->>'kind' = $1
           AND d.definition->'choices'->>'mode' = 'native'
           AND EXISTS (SELECT 1 FROM native_monitoring m
                       WHERE m.library_id = d.id AND m.kind = $1 AND m.tmdb_id = $2)
           AND NOT EXISTS (
                SELECT 1 FROM title_engines e JOIN titles t ON t.id = e.title_id
                 WHERE t.kind = $1 AND t.tmdb_id = $2
                   AND NOT EXISTS (SELECT 1 FROM monitoring_transfers x
                                    WHERE x.manager = e.engine AND x.target = d.id
                                      AND x.kind = $1 AND x.restored_at IS NULL))
         ORDER BY (SELECT count(*) FROM native_monitoring m WHERE m.library_id = d.id) DESC, d.id
         LIMIT 1",
    )
    .bind(kind)
    .bind(tmdb)
    .fetch_optional(pool)
    .await
}

pub async fn native_choice(
    pool: &PgPool,
    kind: &str,
    tmdb: i64,
) -> Result<NativeChoice, sqlx::Error> {
    sqlx::query_as(
        "SELECT CASE WHEN count(d.id) = 0 THEN NULL ELSE COALESCE(bool_or(m.monitored), false) END
                    AS monitored,
                (array_agg(COALESCE(p.profile, d.definition->'choices'->>'profile')
                           ORDER BY m.monitored DESC, d.id) FILTER (WHERE m.library_id IS NOT NULL))[1]
                    AS profile,
                COALESCE((SELECT min(s.added_at) FROM title_server s JOIN titles t ON t.id = s.title_id
                           WHERE t.kind = $1 AND t.tmdb_id = $2),
                         min(m.set_at)) AS added
         FROM defined_libraries d
         LEFT JOIN native_monitoring m ON m.library_id = d.id AND m.kind = $1 AND m.tmdb_id = $2
         LEFT JOIN native_title_profiles p ON p.library_id = d.id AND p.kind = $1 AND p.tmdb_id = $2
         WHERE NOT d.archived AND d.definition->>'kind' = $1
           AND d.definition->'choices'->>'mode' = 'native'",
    )
    .bind(kind)
    .bind(tmdb)
    .fetch_one(pool)
    .await
}
