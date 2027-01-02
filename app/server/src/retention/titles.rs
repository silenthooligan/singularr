//! Which movies and seasons leave a library, read from its files, the plays and the requests; and what
//! the owner keeps.
use super::rules::{ON, Saved};
use crate::core::journal::{Journal, event};
use chrono::{DateTime, Utc};
use serde_json::json;
use sqlx::{PgConnection, PgPool};

/// How much of an item was played for it to count as watched, in percent: the media servers' own mark.
const WATCHED: f64 = 90.0;

/// The movies (no season) and seasons whose time to leave is at most the notice away.
///
/// - A file was watched when a play of it, or of one of its episodes, reached the end after it was
///   added. A title is watched when each of its files was.
/// - Watched, it leaves the days after the last play of it. Unplayed, the days after the last play of
///   the title, any season of it, or after it was added. A play the catalog could not place counts for
///   every title of its name.
/// - No clock starts before Singularr first saw the file. One that was removed is not listed again while
///   the media server still names its files.
const MATCHES: &str = "
WITH files AS MATERIALIZED (
    SELECT DISTINCT ON (c.relative_path) c.title_id,t.kind,t.tmdb_id,t.title,
        CASE WHEN t.kind='show' THEN c.season_number END AS season,c.episode_numbers AS episodes,
        c.size_bytes AS bytes,coalesce(c.date_added,c.first_seen_at) AS added_at,
        c.first_seen_at AS seen_at,c.id
    FROM defined_plex_sections p JOIN defined_libraries d ON d.id=p.id
    JOIN copies c ON c.library_id=p.library AND c.engine=p.source
    JOIN titles t ON t.id=c.title_id AND t.kind=p.kind
    WHERE p.id=$1 AND d.definition->'choices'->>'mode'='native' AND t.tmdb_id IS NOT NULL
      AND (t.kind='movie' OR (c.season_number IS NOT NULL AND cardinality(c.episode_numbers)>0))
    ORDER BY c.relative_path,c.id
), ended AS MATERIALIZED (
    SELECT title_id,coalesce(season,-1) AS season,coalesce(episode,-1) AS episode,
        max(coalesce(viewed_at,stopped_at,started_at)) AS at
    FROM plays WHERE title_id IS NOT NULL AND kind IN ('movie','episode')
      AND (viewed_at IS NOT NULL OR progress>=$6)
    GROUP BY 1,2,3
), seen AS (
    SELECT f.id,max(e.at) AS at FROM files f
    CROSS JOIN LATERAL unnest(CASE WHEN f.season IS NULL THEN ARRAY[-1] ELSE f.episodes END) s(n)
    JOIN ended e ON e.title_id=f.title_id AND e.season=coalesce(f.season,-1) AND e.episode=s.n
        AND e.at>=f.added_at
    GROUP BY f.id
), units AS (
    SELECT f.title_id,f.kind,f.tmdb_id,f.title,f.season,count(*) AS files,sum(f.bytes)::bigint AS bytes,
        max(f.added_at) AS added_at,max(f.seen_at) AS seen_at,bool_and(w.id IS NOT NULL) AS watched
    FROM files f LEFT JOIN seen w ON w.id=f.id GROUP BY 1,2,3,4,5
), played AS (
    SELECT u.*,
        (SELECT max(coalesce(p.stopped_at,p.viewed_at,p.started_at)) FROM plays p
          WHERE p.title_id=u.title_id AND (u.season IS NULL OR p.season=u.season)) AS played_at,
        greatest((SELECT max(coalesce(p.stopped_at,p.viewed_at,p.started_at)) FROM plays p
              WHERE p.title_id=u.title_id),
            (SELECT max(coalesce(p.stopped_at,p.viewed_at,p.started_at)) FROM plays p
              WHERE p.title_id IS NULL AND p.kind IN ('movie','episode')
                AND lower(coalesce(p.show_title,p.title))=lower(u.title)),
            (SELECT max(ts.last_played) FROM title_server ts WHERE ts.title_id=u.title_id)) AS title_played_at
    FROM units u
), due AS (
    SELECT p.*,
        CASE WHEN p.watched THEN greatest(p.played_at,p.seen_at)+make_interval(days=>$3) END AS watched_due,
        greatest(p.title_played_at,p.added_at,p.seen_at)+make_interval(days=>$4) AS unplayed_due
    FROM played p
), asks AS (
    SELECT i.kind,i.tmdb_id,CASE WHEN i.kind='show' THEN s.n END AS season,i.display_name AS name,
        coalesce(o.is_owner,false) AS own
    FROM native_requests n JOIN request_intents i ON i.id=n.intent_id
    CROSS JOIN LATERAL unnest(CASE WHEN i.kind='movie' THEN ARRAY[-1] ELSE n.seasons END) s(n)
    LEFT JOIN (SELECT plex_id,bool_or(is_owner OR seerr_user_id=ANY($5)) AS is_owner FROM seerr_users
        WHERE plex_id IS NOT NULL GROUP BY 1) o ON o.plex_id=i.plex_account_id
    WHERE n.library_id=$1 AND n.state<>'declined'
    UNION ALL
    SELECT r.kind,r.tmdb_id,CASE WHEN r.kind='show' THEN s.n END,r.requested_by,
        coalesce(u.is_owner,false) OR r.requested_by_id IS NULL OR r.requested_by_id=ANY($5)
    FROM requests r
    CROSS JOIN LATERAL unnest(CASE WHEN r.kind='movie' THEN ARRAY[-1] ELSE r.seasons END) s(n)
    LEFT JOIN seerr_users u ON u.site=r.site AND u.seerr_user_id=r.requested_by_id
    WHERE r.tmdb_id IS NOT NULL AND r.request_status NOT IN ('pending','declined','failed','withdrawn')
), asked AS (
    SELECT kind,tmdb_id,season,array_agg(DISTINCT name) AS names,bool_or(own) AS own
    FROM asks GROUP BY 1,2,3
)
SELECT d.kind,d.tmdb_id,d.title,d.season,
    CASE WHEN d.watched_due<=d.unplayed_due OR d.unplayed_due IS NULL THEN 'watched' ELSE 'unplayed' END
        AS reason,
    d.files,d.bytes,d.added_at,d.title_played_at AS played_at,coalesce(a.names,'{}') AS asked_for,
    least(d.watched_due,d.unplayed_due) AS due_at
FROM due d LEFT JOIN asked a ON a.kind=d.kind AND a.tmdb_id=d.tmdb_id
    AND a.season IS NOT DISTINCT FROM d.season
WHERE least(d.watched_due,d.unplayed_due)-make_interval(days=>$2)<=now()
  AND ($7='everything' OR (a.names IS NOT NULL AND NOT a.own))
  AND NOT EXISTS (SELECT FROM library_keeps k WHERE k.library_id=$1 AND k.kind=d.kind
      AND k.tmdb_id=d.tmdb_id AND (k.season IS NULL OR k.season=d.season))
  AND NOT EXISTS (SELECT FROM library_leaving x WHERE x.library_id=$1 AND x.kind=d.kind
      AND x.tmdb_id=d.tmdb_id AND x.season IS NOT DISTINCT FROM d.season AND x.removed_at>=d.seen_at
      AND x.restored_at IS NULL)
  AND NOT EXISTS (SELECT FROM processing_protections x WHERE x.kind=d.kind AND x.tmdb_id=d.tmdb_id
      AND x.cleared_at IS NULL)";

/// A title on the list, or one that left.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct Leaving {
    pub id: i64,
    pub kind: String,
    pub tmdb_id: i64,
    pub title: String,
    pub season: Option<i32>,
    pub reason: String,
    pub files: i64,
    pub bytes: i64,
    pub added_at: DateTime<Utc>,
    pub played_at: Option<DateTime<Utc>>,
    pub asked_for: Vec<String>,
    pub listed_at: DateTime<Utc>,
    pub leaves_at: DateTime<Utc>,
    pub problem: Option<String>,
    pub removing_at: Option<DateTime<Utc>>,
    pub removed_at: Option<DateTime<Utc>>,
    pub restored_at: Option<DateTime<Utc>>,
    pub changes: Vec<String>,
}

/// A title new on the list: its kind, id, title, season, reason and the day it leaves.
type Fresh = (String, i64, String, Option<i32>, String, DateTime<Utc>);

pub const LEAVING: &str =
    "l.id,l.kind,l.tmdb_id,l.title,l.season,l.reason,l.files,l.bytes,l.added_at,
    l.played_at,l.asked_for,l.listed_at,l.leaves_at,l.problem,l.removing_at,l.removed_at,
    l.restored_at,l.changes";

/// Bring the list up to date with what the rules say now: what matches comes on it or keeps its place,
/// what no longer does goes off it. No title leaves before its whole notice was given. Answers how many
/// came on it, each journaled while the rules remove titles.
pub async fn list(
    pool: &PgPool,
    journal: &Journal,
    rules: &Saved,
    owners: &[i64],
    actor: &str,
) -> Result<usize, sqlx::Error> {
    let mut tx = journal.begin(pool).await?;
    // Settings saved meanwhile win: the next pass goes by them.
    let current: Option<i64> =
        sqlx::query_scalar("SELECT revision FROM library_retention WHERE library_id=$1 FOR UPDATE")
            .bind(&rules.library_id)
            .fetch_optional(tx.conn())
            .await?;
    if current != Some(rules.revision) {
        return Ok(0);
    }
    let fresh: Vec<Fresh> =
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "WITH matches AS MATERIALIZED ({MATCHES}), gone AS (
                DELETE FROM library_leaving l WHERE l.library_id=$1 AND l.removing_at IS NULL
                  AND l.removed_at IS NULL AND NOT EXISTS (SELECT FROM matches m WHERE m.kind=l.kind
                      AND m.tmdb_id=l.tmdb_id AND m.season IS NOT DISTINCT FROM l.season)
             ), saved AS (
                INSERT INTO library_leaving(library_id,kind,tmdb_id,title,season,reason,files,bytes,
                    added_at,played_at,asked_for,leaves_at)
                SELECT $1,m.kind,m.tmdb_id,m.title,m.season,m.reason,m.files,m.bytes,m.added_at,
                    m.played_at,m.asked_for,greatest(m.due_at,now()+make_interval(days=>$2))
                FROM matches m
                ON CONFLICT (library_id,kind,tmdb_id,season) WHERE removed_at IS NULL AND restored_at IS NULL
                DO UPDATE SET title=excluded.title,reason=excluded.reason,files=excluded.files,
                    bytes=excluded.bytes,added_at=excluded.added_at,played_at=excluded.played_at,
                    asked_for=excluded.asked_for,
                    leaves_at=greatest((SELECT m.due_at FROM matches m WHERE m.kind=library_leaving.kind
                            AND m.tmdb_id=library_leaving.tmdb_id
                            AND m.season IS NOT DISTINCT FROM library_leaving.season),
                        library_leaving.listed_at+make_interval(days=>$2)),
                    checked_at=CASE WHEN library_leaving.reason=excluded.reason
                        AND library_leaving.files=excluded.files THEN library_leaving.checked_at END
                WHERE library_leaving.removing_at IS NULL
                RETURNING kind,tmdb_id,title,season,reason,leaves_at,xmax=0 AS new)
             SELECT kind,tmdb_id,title,season,reason,leaves_at FROM saved WHERE new
             ORDER BY title,season"
        )))
        .bind(&rules.library_id)
        .bind(rules.notice_days)
        .bind(rules.watched_days)
        .bind(rules.unplayed_days)
        .bind(owners)
        .bind(WATCHED)
        .bind(&rules.scope)
        .fetch_all(tx.conn())
        .await?;
    if rules.mode == ON && !fresh.is_empty() {
        let events = fresh
            .iter()
            .map(|(kind, tmdb, title, season, reason, leaves)| {
                event(
                    "title_leaving",
                    "library",
                    &rules.library_id,
                    actor,
                    json!({"library": rules.library_id, "kind": kind, "tmdb_id": tmdb, "title": title,
                        "season": season, "reason": reason, "leaves_at": leaves}),
                )
            })
            .collect();
        tx.append(events).await?;
    }
    tx.commit().await?;
    Ok(fresh.len())
}

/// Whether a movie or a season on the list still matches as it stands there, read once more: nobody
/// played it since, nothing came or went, and nothing keeps it.
pub async fn still(
    pool: &PgPool,
    rules: &Saved,
    owners: &[i64],
    of: &Leaving,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT EXISTS (SELECT FROM ({MATCHES}) m WHERE m.kind=$8 AND m.tmdb_id=$9
            AND m.season IS NOT DISTINCT FROM $10 AND m.files=$11 AND m.due_at<=now())"
    )))
    .bind(&rules.library_id)
    .bind(rules.notice_days)
    .bind(rules.watched_days)
    .bind(rules.unplayed_days)
    .bind(owners)
    .bind(WATCHED)
    .bind(&rules.scope)
    .bind(&of.kind)
    .bind(of.tmdb_id)
    .bind(of.season)
    .bind(of.files)
    .fetch_one(pool)
    .await
}

/// The watched seasons whose episodes were not checked for a day.
pub async fn unchecked(
    pool: &PgPool,
    library: &str,
    limit: i64,
) -> Result<Vec<Leaving>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {LEAVING} FROM library_leaving l WHERE l.library_id=$1 AND l.removing_at IS NULL
           AND l.removed_at IS NULL AND l.season IS NOT NULL AND l.reason='watched'
           AND (l.checked_at IS NULL OR l.checked_at<now()-interval '1 day')
         ORDER BY l.checked_at NULLS FIRST,l.leaves_at LIMIT $2"
    )))
    .bind(library)
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// What a check of a season's episodes came to: None, or why it stays for now.
pub async fn checked(pool: &PgPool, id: i64, problem: Option<&str>) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE library_leaving SET checked_at=now(),problem=$2 WHERE id=$1")
        .bind(id)
        .bind(problem)
        .execute(pool)
        .await?;
    Ok(())
}

/// The titles whose day has come, the longest due first.
pub async fn due(pool: &PgPool, library: &str, limit: i64) -> Result<Vec<Leaving>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {LEAVING} FROM library_leaving l WHERE l.library_id=$1 AND l.removing_at IS NULL
           AND l.removed_at IS NULL AND l.leaves_at<=now() AND (l.retry_at IS NULL OR l.retry_at<=now())
           AND (l.season IS NULL OR l.reason<>'watched' OR (l.checked_at IS NOT NULL AND l.problem IS NULL)
                OR l.retry_at IS NOT NULL)
         ORDER BY l.leaves_at,l.id LIMIT $2"
    )))
    .bind(library)
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// Removals asked for in the last 24 hours.
pub async fn removed_today(pool: &PgPool, library: &str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT count(*) FROM library_leaving WHERE library_id=$1
           AND removing_at>now()-interval '24 hours'",
    )
    .bind(library)
    .fetch_one(pool)
    .await
}

/// Take a title for its removal, once: false when another process has it, or the rules changed.
pub async fn claim(pool: &PgPool, id: i64, rules: &Saved) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query(
        "UPDATE library_leaving SET removing_at=now(),problem=NULL WHERE id=$1 AND removing_at IS NULL
           AND EXISTS (SELECT FROM library_retention WHERE library_id=$2 AND revision=$3 AND mode='on')",
    )
    .bind(id)
    .bind(&rules.library_id)
    .bind(rules.revision)
    .execute(pool)
    .await?
    .rows_affected()
        == 1)
}

/// The deletions a removal is made of.
pub async fn removing(pool: &PgPool, id: i64, changes: &[String]) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE library_leaving SET changes=$2 WHERE id=$1")
        .bind(id)
        .bind(changes)
        .execute(pool)
        .await?;
    Ok(())
}

/// A removal that was not made: why, and tried again six hours later.
pub async fn stays(pool: &PgPool, id: i64, problem: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE library_leaving SET removing_at=NULL,changes='{}',problem=$2,
            retry_at=now()+interval '6 hours' WHERE id=$1",
    )
    .bind(id)
    .bind(problem)
    .execute(pool)
    .await?;
    Ok(())
}

/// Follow the removals under way: done, refused, or brought back by the owner. What came back is kept
/// from then on.
pub async fn settle(pool: &PgPool) -> Result<(), sqlx::Error> {
    // A process that ended between its claim and the deletion left no change behind.
    sqlx::query(
        "UPDATE library_leaving l SET changes=found.ids FROM (
            SELECT l.id,array_agg(c.id) AS ids FROM library_leaving l JOIN native_file_changes c
                ON c.library_id=l.library_id AND c.kind=l.kind AND c.tmdb_id=l.tmdb_id
               AND c.action='delete' AND c.asked_by=$1 AND c.asked_at>=l.removing_at
               AND (l.season IS NULL OR c.files->0->>'season'=l.season::text)
             WHERE l.removing_at IS NOT NULL AND l.removed_at IS NULL AND l.changes='{}' GROUP BY l.id) found
         WHERE found.id=l.id",
    )
    .bind(super::ACTOR)
    .execute(pool)
    .await?;
    sqlx::query(
        "UPDATE library_leaving SET removing_at=NULL WHERE removed_at IS NULL AND changes='{}'
           AND removing_at<now()-interval '10 minutes'",
    )
    .execute(pool)
    .await?;
    sqlx::query(
        "WITH state AS (
            SELECT l.id,bool_and(c.done_at IS NOT NULL) AS done,max(c.done_at) AS at,
                bool_or(c.done_at IS NULL AND a.state NOT IN ('failed','cancelled')) AS open,
                max(a.error) FILTER (WHERE a.state IN ('failed','cancelled')) AS why
            FROM library_leaving l JOIN native_file_changes c ON c.id=ANY(l.changes)
            JOIN acts a ON a.id=c.act_id
            WHERE l.removing_at IS NOT NULL AND l.removed_at IS NULL GROUP BY l.id)
         UPDATE library_leaving l SET
            removed_at=CASE WHEN s.done THEN s.at END,
            removing_at=CASE WHEN s.done THEN l.removing_at END,
            changes=CASE WHEN s.done THEN l.changes ELSE '{}' END,
            problem=CASE WHEN NOT s.done THEN coalesce(s.why,'The files were not removed') END,
            retry_at=CASE WHEN NOT s.done THEN now()+interval '6 hours' END
         FROM state s WHERE s.id=l.id AND NOT s.open",
    )
    .execute(pool)
    .await?;
    sqlx::query(
        "WITH back AS (
            UPDATE library_leaving l SET restored_at=now() WHERE l.removed_at IS NOT NULL
               AND l.restored_at IS NULL AND EXISTS (SELECT FROM native_file_changes c
                   WHERE c.id=ANY(l.changes) AND c.undone_at IS NOT NULL)
            RETURNING library_id,kind,tmdb_id,season,title)
         INSERT INTO library_keeps(library_id,kind,tmdb_id,season,title,kept_by)
         SELECT library_id,kind,tmdb_id,season,title,'restored' FROM back
         ON CONFLICT ON CONSTRAINT library_keeps_scope DO NOTHING",
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// A movie, a season, or a whole show (no season) of one library.
#[derive(Debug, Clone, Copy)]
pub struct Scope<'a> {
    pub library: &'a str,
    pub kind: &'a str,
    pub tmdb: i64,
    pub season: Option<i32>,
}

/// Keep it: it comes off the list and stays off. False when it was kept already.
pub async fn keep(
    conn: &mut PgConnection,
    of: Scope<'_>,
    title: &str,
    actor: &str,
) -> Result<bool, sqlx::Error> {
    let new = sqlx::query(
        "INSERT INTO library_keeps(library_id,kind,tmdb_id,season,title,kept_by)
         VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT ON CONSTRAINT library_keeps_scope DO NOTHING",
    )
    .bind(of.library)
    .bind(of.kind)
    .bind(of.tmdb)
    .bind(of.season)
    .bind(title)
    .bind(actor)
    .execute(&mut *conn)
    .await?
    .rows_affected()
        == 1;
    sqlx::query(
        "DELETE FROM library_leaving WHERE library_id=$1 AND kind=$2 AND tmdb_id=$3
           AND ($4::integer IS NULL OR season=$4) AND removing_at IS NULL AND removed_at IS NULL",
    )
    .bind(of.library)
    .bind(of.kind)
    .bind(of.tmdb)
    .bind(of.season)
    .execute(conn)
    .await?;
    Ok(new)
}

/// Let the rules decide about it again. The title it was kept under, or None: it was not kept.
pub async fn release(
    conn: &mut PgConnection,
    of: Scope<'_>,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "DELETE FROM library_keeps WHERE library_id=$1 AND kind=$2 AND tmdb_id=$3
           AND season IS NOT DISTINCT FROM $4 RETURNING title",
    )
    .bind(of.library)
    .bind(of.kind)
    .bind(of.tmdb)
    .bind(of.season)
    .fetch_optional(conn)
    .await
}
