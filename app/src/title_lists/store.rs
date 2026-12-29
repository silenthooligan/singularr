//! The lists of each library, what they name, what was added by them and what never is.
use super::sources::Entry;
use chrono::{DateTime, Utc};
use sqlx::{PgConnection, PgPool};

pub const OFF: &str = "off";
pub const TRIAL: &str = "trial";
pub const ON: &str = "on";
/// Lists of one library.
pub const MOST_LISTS: usize = 20;

#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct Saved {
    pub library_id: String,
    pub mode: String,
    pub daily_limit: i32,
    pub revision: i64,
    pub changed_by: String,
    pub changed_at: DateTime<Utc>,
    pub passed_at: Option<DateTime<Utc>>,
    pub problem: Option<String>,
}

#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct List {
    pub id: i64,
    pub library_id: String,
    pub source: String,
    pub name: String,
    pub least_rating: Option<i32>,
    pub least_votes: Option<i32>,
    pub read_at: Option<DateTime<Utc>>,
    pub due_at: DateTime<Utc>,
    pub problem: Option<String>,
    /// Titles it named when it was last read.
    pub titles: i64,
}

/// A list as it is asked for: its saved form, its name and what a title needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asked {
    pub source: String,
    pub name: String,
    pub least_rating: Option<i32>,
    pub least_votes: Option<i32>,
}

pub async fn read(conn: &mut PgConnection, library: &str) -> Result<Option<Saved>, sqlx::Error> {
    sqlx::query_as("SELECT * FROM title_lists WHERE library_id=$1")
        .bind(library)
        .fetch_optional(conn)
        .await
}

/// The active libraries managed here whose lists are not off, those passed longest ago first, with
/// their kind.
pub async fn active(pool: &PgPool) -> Result<Vec<(String, String)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT l.library_id,d.definition->>'kind' FROM title_lists l
         JOIN defined_libraries d ON d.id=l.library_id
         WHERE l.mode<>'off' AND NOT d.archived AND d.definition->'choices'->>'mode'='native'
         ORDER BY l.passed_at NULLS FIRST,l.library_id",
    )
    .fetch_all(pool)
    .await
}

pub async fn lists(conn: &mut PgConnection, library: &str) -> Result<Vec<List>, sqlx::Error> {
    sqlx::query_as(
        "SELECT s.id,s.library_id,s.source,s.name,s.least_rating,s.least_votes,s.read_at,s.due_at,
            s.problem,(SELECT count(*) FROM title_list_entries e WHERE e.source_id=s.id) AS titles
         FROM title_list_sources s WHERE s.library_id=$1 ORDER BY s.position,s.id",
    )
    .bind(library)
    .fetch_all(conn)
    .await
}

/// Save a library's lists over the revision they were read at (0: none saved yet). None when another
/// change came first. A list that stays keeps what it named.
pub async fn save(
    conn: &mut PgConnection,
    library: &str,
    revision: i64,
    mode: &str,
    daily_limit: i32,
    lists: &[Asked],
    actor: &str,
) -> Result<Option<Saved>, sqlx::Error> {
    let saved: Option<Saved> = sqlx::query_as(if revision == 0 {
        "INSERT INTO title_lists(library_id,mode,daily_limit,changed_by)
         SELECT $1,$3,$4,$5 WHERE $2=0 ON CONFLICT(library_id) DO NOTHING RETURNING *"
    } else {
        "UPDATE title_lists SET mode=$3,daily_limit=$4,changed_by=$5,changed_at=now(),
            revision=revision+1,problem=NULL,passed_at=NULL
         WHERE library_id=$1 AND revision=$2 RETURNING *"
    })
    .bind(library)
    .bind(revision)
    .bind(mode)
    .bind(daily_limit)
    .bind(actor)
    .fetch_optional(&mut *conn)
    .await?;
    if saved.is_none() {
        return Ok(None);
    }
    let kept: Vec<&str> = lists.iter().map(|l| l.source.as_str()).collect();
    sqlx::query("DELETE FROM title_list_sources WHERE library_id=$1 AND NOT source=ANY($2)")
        .bind(library)
        .bind(&kept)
        .execute(&mut *conn)
        .await?;
    for (position, list) in (0_i32..).zip(lists) {
        sqlx::query(
            "INSERT INTO title_list_sources(library_id,position,source,name,least_rating,least_votes)
             VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT(library_id,source) DO UPDATE SET
                position=excluded.position,name=excluded.name,least_rating=excluded.least_rating,
                least_votes=excluded.least_votes",
        )
        .bind(library)
        .bind(position)
        .bind(&list.source)
        .bind(&list.name)
        .bind(list.least_rating)
        .bind(list.least_votes)
        .execute(&mut *conn)
        .await?;
    }
    Ok(saved)
}

/// The end of a pass, and why it added nothing.
pub async fn passed(
    pool: &PgPool,
    library: &str,
    problem: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE title_lists SET passed_at=now(),problem=$2 WHERE library_id=$1")
        .bind(library)
        .bind(problem)
        .execute(pool)
        .await?;
    Ok(())
}

/// A list read whole takes the place of what it named before; it is read again in `hours`.
pub async fn read_whole(
    pool: &PgPool,
    list: i64,
    entries: &[Entry],
    hours: i32,
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    let held = sqlx::query(
        "UPDATE title_list_sources SET read_at=now(),due_at=now()+make_interval(hours=>$2),
            problem=NULL WHERE id=$1",
    )
    .bind(list)
    .bind(hours)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    // Taken off the library meanwhile.
    if held == 0 {
        return Ok(());
    }
    sqlx::query("DELETE FROM title_list_entries WHERE source_id=$1")
        .bind(list)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO title_list_entries(source_id,tmdb_id,position,title,year,rating,votes)
         SELECT $1,e.tmdb,e.n,left(e.title,500),e.year,e.rating,e.votes
         FROM unnest($2::bigint[],$3::text[],$4::int[],$5::float8[],$6::bigint[])
            WITH ORDINALITY AS e(tmdb,title,year,rating,votes,n)",
    )
    .bind(list)
    .bind(entries.iter().map(|e| e.tmdb).collect::<Vec<_>>())
    .bind(entries.iter().map(|e| e.title.clone()).collect::<Vec<_>>())
    .bind(entries.iter().map(|e| e.year).collect::<Vec<_>>())
    .bind(entries.iter().map(|e| e.rating).collect::<Vec<_>>())
    .bind(entries.iter().map(|e| e.votes).collect::<Vec<_>>())
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

/// A list that did not answer keeps what it named, and is asked again in an hour.
pub async fn unread(pool: &PgPool, list: i64, why: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE title_list_sources SET due_at=now()+interval '1 hour',problem=$2 WHERE id=$1",
    )
    .bind(list)
    .bind(why)
    .execute(pool)
    .await?;
    Ok(())
}

/// A title the lists of a library name and nothing holds, looks for, excludes or removed.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct Waiting {
    pub tmdb_id: i64,
    pub title: String,
    pub year: Option<i32>,
    pub rating: Option<f64>,
    pub votes: Option<i64>,
    pub source: String,
    pub list: String,
    pub least_rating: Option<i32>,
    pub least_votes: Option<i32>,
}

/// The titles that wait, by their place in the lists: `$1` the library, `$2` its kind, `$3` whether
/// those that could not be added in the last day count too.
///
/// A rating a list does not say is checked against TMDB's when the title is added.
const WAITING: &str = "
    SELECT n.* FROM (
        SELECT DISTINCT ON (e.tmdb_id) e.tmdb_id,e.title,e.year,e.rating,e.votes,s.source,
            s.name AS list,s.least_rating,s.least_votes,e.position,s.position AS at
        FROM title_list_sources s JOIN title_list_entries e ON e.source_id=s.id
        WHERE s.library_id=$1
          AND (s.least_rating IS NULL OR e.rating IS NULL OR e.rating>=s.least_rating)
          AND (s.least_votes IS NULL OR e.votes IS NULL OR e.votes>=s.least_votes)
        ORDER BY e.tmdb_id,e.position,s.position) n
    WHERE NOT EXISTS (SELECT FROM title_exclusions x WHERE x.kind=$2 AND x.tmdb_id=n.tmdb_id)
      AND NOT EXISTS (SELECT FROM native_monitoring m WHERE m.kind=$2 AND m.tmdb_id=n.tmdb_id)
      AND NOT EXISTS (SELECT FROM titles t WHERE t.kind=$2 AND t.tmdb_id=n.tmdb_id
            AND (EXISTS (SELECT FROM title_engines e WHERE e.title_id=t.id)
              OR EXISTS (SELECT FROM title_server v WHERE v.title_id=t.id)
              OR EXISTS (SELECT FROM copies c WHERE c.title_id=t.id)))
      AND NOT EXISTS (SELECT FROM title_list_added a WHERE a.kind=$2 AND a.tmdb_id=n.tmdb_id
            AND (a.added_at IS NOT NULL OR (NOT $3 AND a.tried_at>now()-interval '1 day')))
      AND NOT EXISTS (SELECT FROM library_leaving l WHERE l.kind=$2 AND l.tmdb_id=n.tmdb_id
            AND l.removed_at IS NOT NULL AND l.restored_at IS NULL)";

pub async fn next(
    pool: &PgPool,
    library: &str,
    kind: &str,
    most: i64,
) -> Result<Vec<Waiting>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{WAITING} ORDER BY n.position,n.at,n.tmdb_id LIMIT $4"
    )))
    .bind(library)
    .bind(kind)
    .bind(false)
    .bind(most)
    .fetch_all(pool)
    .await
}

/// One page of the titles that wait, whose name holds `q`, and one more when there are more.
pub async fn waiting(
    pool: &PgPool,
    library: &str,
    kind: &str,
    q: &str,
    page: (i64, i64),
) -> Result<Vec<Waiting>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{WAITING} AND strpos(lower(n.title),lower($4))>0
         ORDER BY n.position,n.at,n.tmdb_id LIMIT $5 OFFSET $6"
    )))
    .bind(library)
    .bind(kind)
    .bind(true)
    .bind(q)
    .bind(page.0)
    .bind(page.1)
    .fetch_all(pool)
    .await
}

pub async fn count_waiting(pool: &PgPool, library: &str, kind: &str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT count(*) FROM ({WAITING}) w"
    )))
    .bind(library)
    .bind(kind)
    .bind(true)
    .fetch_one(pool)
    .await
}

/// Titles added by lists in the last 24 hours.
pub async fn added_today(pool: &PgPool, library: &str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT count(*) FROM title_list_added WHERE library_id=$1 AND added_at>now()-interval '24 hours'",
    )
    .bind(library)
    .fetch_one(pool)
    .await
}

#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct Added {
    pub tmdb_id: i64,
    pub title: String,
    pub year: Option<i32>,
    pub source: String,
    pub list: Option<String>,
    pub tried_at: DateTime<Utc>,
    pub added_at: Option<DateTime<Utc>>,
    pub problem: Option<String>,
}

/// One page of what was added, or could not be, the latest first.
pub async fn added(
    pool: &PgPool,
    library: &str,
    q: &str,
    page: (i64, i64),
) -> Result<Vec<Added>, sqlx::Error> {
    sqlx::query_as(
        "SELECT a.tmdb_id,a.title,a.year,a.source,s.name AS list,a.tried_at,a.added_at,a.problem
         FROM title_list_added a
         LEFT JOIN title_list_sources s ON s.library_id=a.library_id AND s.source=a.source
         WHERE a.library_id=$1 AND strpos(lower(a.title),lower($2))>0
         ORDER BY a.tried_at DESC,a.tmdb_id LIMIT $3 OFFSET $4",
    )
    .bind(library)
    .bind(q)
    .bind(page.0)
    .bind(page.1)
    .fetch_all(pool)
    .await
}

/// Note that a title was added (`problem` empty) or why it was not.
pub async fn noted(
    conn: &mut PgConnection,
    library: &str,
    kind: &str,
    of: &Waiting,
    problem: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO title_list_added(library_id,kind,tmdb_id,title,year,source,added_at,problem)
         VALUES($1,$2,$3,$4,$5,$6,CASE WHEN $7::text IS NULL THEN now() END,$7)
         ON CONFLICT(library_id,kind,tmdb_id) DO UPDATE SET title=excluded.title,year=excluded.year,
            source=excluded.source,tried_at=now(),added_at=excluded.added_at,problem=excluded.problem",
    )
    .bind(library)
    .bind(kind)
    .bind(of.tmdb_id)
    .bind(&of.title)
    .bind(of.year)
    .bind(&of.source)
    .bind(problem)
    .execute(conn)
    .await?;
    Ok(())
}

/// Whether a title may still be added: nobody chose or excluded it since it was listed.
pub async fn still(conn: &mut PgConnection, kind: &str, tmdb: i64) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT NOT EXISTS (SELECT FROM native_monitoring WHERE kind=$1 AND tmdb_id=$2)
            AND NOT EXISTS (SELECT FROM title_exclusions WHERE kind=$1 AND tmdb_id=$2)
            AND NOT EXISTS (SELECT FROM titles t JOIN title_engines e ON e.title_id=t.id
                             WHERE t.kind=$1 AND t.tmdb_id=$2)",
    )
    .bind(kind)
    .bind(tmdb)
    .fetch_one(conn)
    .await
}

/// A title no list adds.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct Exclusion {
    pub kind: String,
    pub tmdb_id: i64,
    pub title: String,
    pub year: Option<i32>,
    pub excluded_by: String,
    pub excluded_at: DateTime<Utc>,
}

pub async fn exclusions(
    pool: &PgPool,
    kind: Option<&str>,
    q: &str,
    page: (i64, i64),
) -> Result<Vec<Exclusion>, sqlx::Error> {
    sqlx::query_as(
        "SELECT * FROM title_exclusions
         WHERE ($1::text IS NULL OR kind=$1) AND strpos(lower(title),lower($2))>0
         ORDER BY lower(title),year,kind,tmdb_id LIMIT $3 OFFSET $4",
    )
    .bind(kind)
    .bind(q)
    .bind(page.0)
    .bind(page.1)
    .fetch_all(pool)
    .await
}

pub async fn count_exclusions(pool: &PgPool) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT count(*) FROM title_exclusions")
        .fetch_one(pool)
        .await
}

/// Exclude a title. False: it was already.
pub async fn exclude(
    conn: &mut PgConnection,
    kind: &str,
    tmdb: i64,
    title: &str,
    year: Option<i32>,
    actor: &str,
) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query(
        "INSERT INTO title_exclusions(kind,tmdb_id,title,year,excluded_by) VALUES($1,$2,left($3,500),$4,$5)
         ON CONFLICT(kind,tmdb_id) DO NOTHING",
    )
    .bind(kind)
    .bind(tmdb)
    .bind(title)
    .bind(year)
    .bind(actor)
    .execute(conn)
    .await?
    .rows_affected()
        > 0)
}

/// Let lists add a title again, one they added before too. None: it was not excluded.
pub async fn allow(
    conn: &mut PgConnection,
    kind: &str,
    tmdb: i64,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query("DELETE FROM title_list_added WHERE kind=$1 AND tmdb_id=$2")
        .bind(kind)
        .bind(tmdb)
        .execute(&mut *conn)
        .await?;
    sqlx::query_scalar("DELETE FROM title_exclusions WHERE kind=$1 AND tmdb_id=$2 RETURNING title")
        .bind(kind)
        .bind(tmdb)
        .fetch_optional(conn)
        .await
}

/// Whether a library's lists are in use, so that a title removed from it must not come back.
pub async fn in_use(conn: &mut PgConnection, library: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM title_lists WHERE library_id=$1 AND mode<>'off')",
    )
    .bind(library)
    .fetch_one(conn)
    .await
}
