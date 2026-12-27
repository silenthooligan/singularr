//! Protected from processing (`.agent/topics/processing-pipelines.md`, section 9): Singularr's
//! own mark on a title. Process, the processing rules (on or in shadow) and a send by hand all
//! refuse a title it holds, whatever the flow or the service.
//!
//! A protection is kept by the title's kind and TMDB id (`processing_protections`, migration
//! 0085), with who set it, when, and the reason a person gave, kept as data. A person sets and
//! clears it on the title's page or through the API (the `processing` grant's `protections`). A
//! cleared protection keeps its row: that is how the tag read knows a person cleared it.
//!
//! **The tag read.** A processing service may name a tag with which the owner keeps a title away
//! from it in the title's manager ([`crate::engines::Processor::protecting_tag`]). The titles
//! that carry such a tag, as the catalog read them from their managers, are protected once, by
//! the first pass after all managers have been read ([`read_ready_tags`]). The marker `protections.tags` keeps
//! the tags read. A title that has a protection row, held or cleared, is never touched by a read:
//! a second read changes nothing, and a title a person cleared stays cleared. A read is a read of
//! the catalog: nothing is asked of a manager and nothing is written to one. Until its tag is
//! read, the tag stands for the protection of a title with no row ([`protected_titles`]); after
//! it, Singularr's mark alone is honored for Singularr's flows. A bridge keeps honoring its own
//! tag for its sends.

use crate::core::journal::{Journal, JournalTx, event};
use crate::engines::service::EngineSet;
use chrono::{DateTime, Utc};
use sqlx::{PgConnection, PgPool};
use std::collections::HashSet;

/// The refusal of every trigger, and the mark the title's page shows.
pub const PROTECTED: &str = "Protected from processing";
/// Who set a protection the tag read made: `tag:<the tag>`.
pub const BY_TAG: &str = "tag:";
/// The longest reason a person may give, in characters.
pub const REASON_MAX: usize = 200;

/// One title's protection, as stored.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Protection {
    /// `movie` or `show`.
    pub kind: String,
    pub tmdb_id: i64,
    pub reason: Option<String>,
    pub set_by: String,
    pub set_at: DateTime<Utc>,
    pub cleared_by: Option<String>,
    pub cleared_at: Option<DateTime<Utc>>,
}

impl Protection {
    /// It is in force: nobody cleared it since it was set.
    pub fn holds(&self) -> bool {
        self.cleared_at.is_none()
    }
}

/// What protects a title now: its protection in force, or, for a title the tag read has not seen,
/// the tag that will protect it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InForce {
    pub set_by: String,
    /// `None` for a title the tag protects that the read has not seen.
    pub set_at: Option<DateTime<Utc>>,
    pub reason: Option<String>,
}

/// The protecting tags of the configured processing services, trimmed and in lower case.
pub fn tags(engines: &EngineSet) -> Vec<String> {
    let mut tags: Vec<String> = engines
        .processors
        .iter()
        .filter_map(|p| p.protecting_tag())
        .map(|t| t.trim().to_lowercase())
        .filter(|t| !t.is_empty())
        .collect();
    tags.sort();
    tags.dedup();
    tags
}

/// A reason as it is kept: trimmed, empty as none. `Err` names what is wrong with it.
pub fn reason(text: Option<&str>) -> Result<Option<String>, &'static str> {
    let Some(text) = text.map(str::trim).filter(|t| !t.is_empty()) else {
        return Ok(None);
    };
    if text.chars().count() > REASON_MAX {
        return Err("`reason` is 200 characters at most.");
    }
    if text.chars().any(char::is_control) {
        return Err("`reason` is one line of text.");
    }
    Ok(Some(text.to_string()))
}

const COLUMNS: &str = "kind, tmdb_id, reason, set_by, set_at, cleared_by, cleared_at";

/// A title's protection row, in force or cleared.
pub async fn of(
    pool: &PgPool,
    kind: &str,
    tmdb_id: i64,
) -> Result<Option<Protection>, sqlx::Error> {
    sqlx::query_as::<_, Protection>(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM processing_protections WHERE kind = $1 AND tmdb_id = $2"
    )))
    .bind(kind)
    .bind(tmdb_id)
    .fetch_optional(pool)
    .await
}

/// The protections in force, the newest first.
pub async fn holding(pool: &PgPool) -> Result<Vec<Protection>, sqlx::Error> {
    sqlx::query_as::<_, Protection>(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM processing_protections WHERE cleared_at IS NULL
         ORDER BY set_at DESC, kind, tmdb_id"
    )))
    .fetch_all(pool)
    .await
}

/// Record the change in the same transaction as the title mark. A clear must still
/// be visible after a later set replaces the current row. Keep private notes off the journal.
async fn record_change(
    tx: &mut JournalTx,
    action: &str,
    kind: &str,
    tmdb: i64,
    actor: &str,
) -> Result<(), sqlx::Error> {
    let title: Option<(i64, String)> = sqlx::query_as(
        "SELECT id, title FROM titles WHERE kind = $1 AND tmdb_id = $2 ORDER BY id LIMIT 1",
    )
    .bind(kind)
    .bind(tmdb)
    .fetch_optional(tx.conn())
    .await?;
    let subject = title
        .as_ref()
        .map(|(id, _)| id.to_string())
        .unwrap_or_else(|| format!("{kind}-{tmdb}"));
    tx.append_one(event(
        action,
        "title",
        subject,
        actor,
        serde_json::json!({
            "kind":kind, "tmdb_id":tmdb, "title":title.map(|(_,label)|label)
        }),
    ))
    .await?;
    Ok(())
}

// A missing row cannot be locked with FOR SHARE. A title lock covers its
// first protection as well as subsequent changes.
async fn lock_title(conn: &mut PgConnection, kind: &str, tmdb: i64) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('singularr.protection'), hashtext($1))")
        .bind(format!("{kind}:{tmdb}"))
        .execute(conn)
        .await?;
    Ok(())
}

/// Hold the same title and tag-import locks through a Native replacement.
/// Read after both waits so a newly committed protection always wins.
pub(crate) async fn replacement_blocked(
    conn: &mut PgConnection,
    kind: &str,
    tmdb: i64,
    engines: Option<&EngineSet>,
) -> Result<bool, sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock_shared(hashtext('singularr.protections.tags'))")
        .execute(&mut *conn)
        .await?;
    lock_title(conn, kind, tmdb).await?;
    if let Some(active) = sqlx::query_scalar::<_, bool>(
        "SELECT cleared_at IS NULL FROM processing_protections WHERE kind=$1 AND tmdb_id=$2",
    )
    .bind(kind)
    .bind(tmdb)
    .fetch_optional(&mut *conn)
    .await?
    {
        return Ok(active);
    }
    let mut pending = engines.map(tags).unwrap_or_default();
    if pending.is_empty() {
        return Ok(false);
    }
    let read = tags_read(conn).await?;
    pending.retain(|t| !read.contains(t));
    let titles = sqlx::query_scalar("SELECT id FROM titles WHERE kind=$1 AND tmdb_id=$2")
        .bind(kind)
        .bind(tmdb)
        .fetch_all(&mut *conn)
        .await?;
    Ok(!protected_titles(conn, &titles, &pending).await?.is_empty())
}

/// Protect a title, or protect it again: who, why and now. A cleared protection holds again.
pub async fn set(
    pool: &PgPool,
    journal: &Journal,
    kind: &str,
    tmdb_id: i64,
    reason: Option<&str>,
    by: &str,
) -> Result<Protection, sqlx::Error> {
    let mut tx = journal.begin(pool).await?;
    lock_title(tx.conn(), kind, tmdb_id).await?;
    let row = sqlx::query_as::<_, Protection>(sqlx::AssertSqlSafe(format!(
        "INSERT INTO processing_protections (kind, tmdb_id, reason, set_by)
         VALUES ($1, $2, $3, $4)
         ON CONFLICT (kind, tmdb_id) DO UPDATE
             SET reason = EXCLUDED.reason, set_by = EXCLUDED.set_by, set_at = now(),
                 cleared_by = NULL, cleared_at = NULL
         RETURNING {COLUMNS}"
    )))
    .bind(kind)
    .bind(tmdb_id)
    .bind(reason)
    .bind(by)
    .fetch_one(tx.conn())
    .await?;
    record_change(&mut tx, "processing_protection_set", kind, tmdb_id, by).await?;
    tx.commit().await?;
    Ok(row)
}

/// Clear a title's protection: the row stays, cleared, by whom and when. A title one of the
/// unread `tags` ([`unread`]) protects is read first, so that the clear holds against the read.
/// Answers whether a protection was in force.
pub async fn clear(
    pool: &PgPool,
    journal: &Journal,
    kind: &str,
    tmdb_id: i64,
    tags: &[String],
    by: &str,
) -> Result<bool, sqlx::Error> {
    let mut tx = journal.begin(pool).await?;
    lock_title(tx.conn(), kind, tmdb_id).await?;
    read_tags_of(tx.conn(), tags, Some((kind, tmdb_id))).await?;
    let cleared = sqlx::query(
        "UPDATE processing_protections SET cleared_by = $3, cleared_at = now()
         WHERE kind = $1 AND tmdb_id = $2 AND cleared_at IS NULL",
    )
    .bind(kind)
    .bind(tmdb_id)
    .bind(by)
    .execute(tx.conn())
    .await?
    .rows_affected();
    if cleared > 0 {
        record_change(&mut tx, "processing_protection_cleared", kind, tmdb_id, by).await?;
    }
    tx.commit().await?;
    Ok(cleared > 0)
}

/// The marker of the tags read, in the scope `processing`: `{"tags": [...]}`.
pub const TAGS_READ: &str = "protections.tags";

async fn tags_read(conn: &mut PgConnection) -> Result<Vec<String>, sqlx::Error> {
    let value: Option<serde_json::Value> =
        sqlx::query_scalar("SELECT value FROM markers WHERE scope = 'processing' AND name = $1")
            .bind(TAGS_READ)
            .fetch_optional(conn)
            .await?;
    Ok(value
        .and_then(|v| serde_json::from_value::<Vec<String>>(v["tags"].clone()).ok())
        .unwrap_or_default())
}

/// The protecting tags of the configured services that no read took yet: each stands for the
/// protection of a title with no protection row.
pub async fn unread(pool: &PgPool, engines: &EngineSet) -> Result<Vec<String>, sqlx::Error> {
    let all = tags(engines);
    if all.is_empty() {
        return Ok(all);
    }
    let mut conn = pool.acquire().await?;
    let read = tags_read(&mut conn).await?;
    Ok(all.into_iter().filter(|t| !read.contains(t)).collect())
}

/// A fresh database has no catalog yet. A rules pass may see some managers before
/// others or a manager may still be starting. Keep using unread tags on individual
/// decisions until the first full catalog read of every manager has succeeded.
pub async fn read_ready_tags(pool: &PgPool, engines: &EngineSet) -> Result<u64, sqlx::Error> {
    use crate::lifecycle::claims;
    let tags = unread(pool, engines).await?;
    if tags.is_empty() || !engines.every_arr_configured() {
        return Ok(0);
    }
    for manager in engines.arr_ids() {
        if claims::marked_at(pool, &manager, claims::FILES_FULL_AT)
            .await?
            .is_none()
        {
            return Ok(0);
        }
    }
    read_tags(pool, &tags).await
}

/// The tag read: once for each of `tags`, every title of the catalog that carries it in a manager
/// and has no protection row, held or cleared, is protected by it. Answers how many were
/// protected. A tag read before is not read again.
pub async fn read_tags(pool: &PgPool, tags: &[String]) -> Result<u64, sqlx::Error> {
    if tags.is_empty() {
        return Ok(0);
    }
    let mut tx = pool.begin().await?;
    // One read at a time: a second waits, then finds the tags read.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('singularr.protections.tags'))")
        .execute(&mut *tx)
        .await?;
    let mut read = tags_read(&mut tx).await?;
    let new: Vec<String> = tags.iter().filter(|t| !read.contains(t)).cloned().collect();
    if new.is_empty() {
        return Ok(0);
    }
    let protected = read_tags_of(&mut tx, &new, None).await?;
    read.extend(new);
    read.sort();
    read.dedup();
    crate::core::markers::put(
        &mut tx,
        "processing",
        TAGS_READ,
        &serde_json::json!({"tags": read}),
    )
    .await?;
    tx.commit().await?;
    Ok(protected)
}

/// The tag read, for every title or for one.
async fn read_tags_of(
    conn: &mut PgConnection,
    tags: &[String],
    title: Option<(&str, i64)>,
) -> Result<u64, sqlx::Error> {
    if tags.is_empty() {
        return Ok(0);
    }
    Ok(sqlx::query(
        "INSERT INTO processing_protections (kind, tmdb_id, reason, set_by)
         SELECT DISTINCT ON (t.kind, t.tmdb_id) t.kind, t.tmdb_id,
                left('Tag ' || lower(btrim(tag)), 200), $4 || lower(btrim(tag))
         FROM titles t
         JOIN title_engines te ON te.title_id = t.id
         CROSS JOIN LATERAL unnest(te.tags) AS tag
         WHERE t.tmdb_id > 0 AND lower(btrim(tag)) = ANY($1)
           AND ($2::text IS NULL OR (t.kind = $2 AND t.tmdb_id = $3))
         ORDER BY t.kind, t.tmdb_id, lower(btrim(tag))
         ON CONFLICT (kind, tmdb_id) DO NOTHING",
    )
    .bind(tags.to_vec())
    .bind(title.map(|(kind, _)| kind))
    .bind(title.map(|(_, tmdb)| tmdb))
    .bind(BY_TAG)
    .execute(conn)
    .await?
    .rows_affected())
}

/// Of these catalog titles, the ones protected now: a protection in force, or, for a title with
/// no protection row, one of the unread `tags` ([`unread`]) on it in a manager.
pub async fn protected_titles(
    conn: &mut PgConnection,
    titles: &[i64],
    tags: &[String],
) -> Result<HashSet<i64>, sqlx::Error> {
    if titles.is_empty() {
        return Ok(HashSet::new());
    }
    Ok(sqlx::query_scalar::<_, i64>(
        "SELECT t.id FROM titles t
         LEFT JOIN processing_protections p ON p.kind = t.kind AND p.tmdb_id = t.tmdb_id
         WHERE t.id = ANY($1)
           AND CASE WHEN p.kind IS NOT NULL THEN p.cleared_at IS NULL
                    ELSE EXISTS (SELECT FROM title_engines te CROSS JOIN LATERAL unnest(te.tags) AS tag
                                 WHERE te.title_id = t.id AND lower(btrim(tag)) = ANY($2))
               END",
    )
    .bind(titles.to_vec())
    .bind(tags.to_vec())
    .fetch_all(conn)
    .await?
    .into_iter()
    .collect())
}

/// A retry must honor both the current catalog link and the protection of the title
/// originally queued. The latter can survive a catalog rebuild or a removed title.
pub async fn retry_protected(
    conn: &mut PgConnection,
    engines: &EngineSet,
    run: &super::model::Run,
) -> Result<bool, sqlx::Error> {
    let mut unread = tags(engines);
    if !unread.is_empty() {
        let read = tags_read(conn).await?;
        unread.retain(|tag| !read.contains(tag));
    }
    let mut titles: Vec<i64> = run.title_id.into_iter().collect();
    let frame: Option<serde_json::Value> =
        sqlx::query_scalar("SELECT plan -> 'frame' FROM processing_runs WHERE id = $1")
            .bind(&run.id)
            .fetch_optional(&mut *conn)
            .await?
            .flatten();
    let frame = frame.unwrap_or_default();
    // A catalog rebuild can detach a failed run or change its manager's title
    // link. Older plans still carry the manager's integration and record id.
    let manager = &frame["manager"];
    let record = match manager["type"].as_str() {
        Some("radarr") => manager["movie"].as_i64(),
        Some("sonarr") => manager["series"].as_i64(),
        _ => None,
    };
    if let (Some(engine), Some(record)) = (manager["integration"].as_str(), record) {
        titles.extend(
            sqlx::query_scalar::<_, i64>(
                "SELECT title_id FROM title_engines WHERE engine = $1 AND engine_title_id = $2",
            )
            .bind(engine)
            .bind(record)
            .fetch_optional(&mut *conn)
            .await?,
        );
    }
    if let Some((kind, tmdb)) = frame["protection_title"]
        .as_str()
        .and_then(|s| s.split_once('-'))
        && let Ok(tmdb) = tmdb.parse::<i64>()
    {
        if sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM processing_protections
                           WHERE kind = $1 AND tmdb_id = $2 AND cleared_at IS NULL)",
        )
        .bind(kind)
        .bind(tmdb)
        .fetch_one(&mut *conn)
        .await?
        {
            return Ok(true);
        }
        if !unread.is_empty() {
            titles.extend(
                sqlx::query_scalar::<_, i64>(
                    "SELECT id FROM titles WHERE kind = $1 AND tmdb_id = $2",
                )
                .bind(kind)
                .bind(tmdb)
                .fetch_all(&mut *conn)
                .await?,
            );
        }
    }
    Ok(!protected_titles(conn, &titles, &unread).await?.is_empty())
}

/// Whether one catalog title is protected now ([`protected_titles`]).
pub async fn protected(pool: &PgPool, title: i64, tags: &[String]) -> Result<bool, sqlx::Error> {
    let mut conn = pool.acquire().await?;
    Ok(protected_titles(&mut conn, &[title], tags)
        .await?
        .contains(&title))
}

/// A title's protection as [`in_force`] reads it: who set it, when, why, and whether it has a row.
type InForceRow = (Option<String>, Option<DateTime<Utc>>, Option<String>, bool);

/// What protects one catalog title now, for its page: its protection in force, else the first of
/// the unread `tags` ([`unread`]) on it while it has no protection row.
pub async fn in_force(
    pool: &PgPool,
    title: i64,
    tags: &[String],
) -> Result<Option<InForce>, sqlx::Error> {
    let row: Option<InForceRow> = sqlx::query_as(
        "SELECT p.set_by, p.set_at, p.reason, p.kind IS NOT NULL
         FROM titles t
         LEFT JOIN processing_protections p ON p.kind = t.kind AND p.tmdb_id = t.tmdb_id
         WHERE t.id = $1 AND (p.kind IS NULL OR p.cleared_at IS NULL)",
    )
    .bind(title)
    .fetch_optional(pool)
    .await?;
    match row {
        // A protection in force.
        Some((Some(set_by), set_at, reason, true)) => Ok(Some(InForce {
            set_by,
            set_at,
            reason,
        })),
        // No row: the tag, when the title carries one.
        Some((_, _, _, false)) if !tags.is_empty() => {
            let tag: Option<String> = sqlx::query_scalar(
                "SELECT lower(btrim(tag)) FROM title_engines te CROSS JOIN LATERAL unnest(te.tags) AS tag
                 WHERE te.title_id = $1 AND lower(btrim(tag)) = ANY($2)
                 ORDER BY 1 LIMIT 1",
            )
            .bind(title)
            .bind(tags.to_vec())
            .fetch_optional(pool)
            .await?;
            Ok(tag.map(|tag| InForce {
                set_by: format!("{BY_TAG}{tag}"),
                set_at: None,
                reason: Some(format!("Tag {tag}")),
            }))
        }
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reason_is_one_line_of_at_most_200_characters() {
        assert_eq!(reason(None), Ok(None));
        assert_eq!(reason(Some("  ")), Ok(None));
        assert_eq!(
            reason(Some(" Kept as released ")),
            Ok(Some("Kept as released".to_string()))
        );
        assert!(reason(Some(&"x".repeat(REASON_MAX))).is_ok());
        assert!(reason(Some(&"x".repeat(REASON_MAX + 1))).is_err());
        assert!(reason(Some("two\nlines")).is_err());
        // Shell or path syntax is data: it reaches no step and no service.
        assert_eq!(
            reason(Some("; rm -rf / ../")),
            Ok(Some("; rm -rf / ../".to_string()))
        );
    }
}
