//! What Singularr does to the library's files, told live (#668).
//!
//! - **What is kept** ([`check`]): each replaced original and each deleted file is read again every
//!   few hours by the placement worker: still there, still the same. One that is not can no longer be
//!   restored, and its list, the journal and the metrics say so while there is time to act.
//! - **The metrics** ([`gauges`]): files placed, replaced, renamed, deleted, restored and removed for
//!   good, the acts under way and refused, what is kept, and whether the worker answers. They are read
//!   from the records, so a restart loses none.
use super::place::{call, wire};
use super::{ACTOR, ImportDeps};
use crate::core::journal::event;
use crate::core::observe::{set, total};
use crate::engines::access::{PLACEMENT, PLACEMENT_ACTIONS, UNDO_FILES, UNDO_REPLACEMENT};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const LOST: &str = "kept_file_lost";
/// How long one pass checks, and how many files at most.
const BUDGET: Duration = Duration::from_secs(20);
const BATCH: i64 = 40;

/// The replacements and the deletions whose files are kept.
const KEPT_ORIGINALS: &str = "released_at IS NULL";
const KEPT_DELETED: &str =
    "action='delete' AND done_at IS NOT NULL AND undone_at IS NULL AND purged_at IS NULL";
/// The time between two checks of one file.
const DUE: &str = "(checked_at IS NULL OR checked_at<now()-interval '6 hours')";

#[derive(sqlx::FromRow)]
struct Kept {
    replacement: bool,
    id: String,
    body: Value,
}

/// Read again the kept files last read longest ago.
pub(super) async fn check(deps: &ImportDeps) -> Result<(), sqlx::Error> {
    if deps.socket.is_none() {
        return Ok(());
    }
    let due: Vec<Kept> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT replacement,id,body FROM (
            SELECT true AS replacement,act_id::text AS id,placement AS body,checked_at
              FROM native_replacements WHERE {KEPT_ORIGINALS} AND {DUE}
            UNION ALL
            SELECT false,id,change,checked_at FROM native_file_changes WHERE {KEPT_DELETED} AND {DUE}
         ) k ORDER BY checked_at NULLS FIRST LIMIT $1"
    )))
    .bind(BATCH)
    .fetch_all(&deps.pool)
    .await?;
    let begun = Instant::now();
    for kept in due {
        if begun.elapsed() > BUDGET {
            break;
        }
        let Some(lost) = lost(deps, &kept).await else {
            continue;
        };
        note(deps, &kept, lost).await?;
    }
    Ok(())
}

/// Why a kept file can no longer be restored. The outer `None`: the worker said nothing of it now.
async fn lost(deps: &ImportDeps, kept: &Kept) -> Option<Option<String>> {
    let socket = deps.socket.as_deref();
    let body = kept.body.clone();
    let answer = if kept.replacement {
        let placement = serde_json::from_value(body).ok()?;
        call(socket, move |s| wire::intact(s, &placement)).await
    } else {
        let change = serde_json::from_value(body).ok()?;
        call(socket, move |s| wire::intact_change(s, &change)).await
    };
    match answer {
        Ok(true) => Some(None),
        Ok(false) => None,
        Err(e) if e.kind() == ErrorKind::InvalidData => Some(Some(e.to_string())),
        Err(e) if e.kind() == ErrorKind::NotConnected => {
            Some(Some("The placement worker has no record of it".into()))
        }
        Err(e) => {
            tracing::warn!(id = %kept.id, error = %e, "a kept file was not checked");
            None
        }
    }
}

/// The check's word on one file, and an event once it can no longer be restored. One that is no
/// longer kept is left alone: it came back or went while it was read.
async fn note(deps: &ImportDeps, kept: &Kept, lost: Option<String>) -> Result<(), sqlx::Error> {
    let (table, key, still) = if kept.replacement {
        ("native_replacements", "act_id::text", KEPT_ORIGINALS)
    } else {
        ("native_file_changes", "id", KEPT_DELETED)
    };
    let mut tx = deps.journal.begin(&deps.pool).await?;
    let was: Option<(Option<String>, String, i64, String, String)> =
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT lost,kind,tmdb_id,title,library_id FROM {table}
             WHERE {key}=$1 AND {still} FOR UPDATE"
        )))
        .bind(&kept.id)
        .fetch_optional(tx.conn())
        .await?;
    let Some((before, kind, tmdb, title, library)) = was else {
        return Ok(());
    };
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE {table} SET checked_at=now(),lost=$2 WHERE {key}=$1"
    )))
    .bind(&kept.id)
    .bind(&lost)
    .execute(tx.conn())
    .await?;
    if let Some(why) = &lost
        && before.is_none()
    {
        tx.append_one(event(
            LOST,
            "title",
            format!("{kind}-{tmdb}"),
            ACTOR,
            json!({"kind": kind, "tmdb_id": tmdb, "title": title, "library": library,
                "deleted": !kept.replacement, "why": why}),
        ))
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

// The metrics --------------------------------------------------------------------------------------

/// Files changed in a library since the records began, by what was done.
const CHANGES: &str = "singularr_library_files_total";
/// The changes on their way to the placement worker, by the act and whether its answer is missing.
const UNDER_WAY: &str = "singularr_file_acts";
/// The age of the oldest of them, in seconds. 0: none.
const OLDEST: &str = "singularr_file_acts_oldest_seconds";
const REFUSED: &str = "singularr_file_acts_failed_total";
/// What can still be restored, and what it takes.
const KEPT: &str = "singularr_kept_files";
const KEPT_BYTES: &str = "singularr_kept_bytes";
/// Kept files that are gone or changed: they cannot be restored.
const KEPT_LOST: &str = "singularr_kept_lost";
/// Kept files past their days that could not be removed.
const KEPT_STUCK: &str = "singularr_kept_stuck";
/// The longest time since a kept file was last checked, in seconds.
const KEPT_CHECKED: &str = "singularr_kept_checked_seconds";
/// 1: the placement worker answers. Left out where none is configured.
const WORKER: &str = "singularr_placement_up";
/// What a library does by itself: 1 on, 0 off or on trial.
const AUTOMATIC: &str = "singularr_automatic";
/// Files replaced without asking in the last 24 hours, and how many the owner allows.
const DAY: &str = "singularr_replacements_day";
const DAY_LIMIT: &str = "singularr_replacements_day_limit";
/// Titles on their way out by the owner's rules, and their size.
const LEAVING: &str = "singularr_titles_leaving";
const LEAVING_BYTES: &str = "singularr_titles_leaving_bytes";
/// Open imports by state, and those that wait by why.
const IMPORTS: &str = "singularr_imports";
const WAITING: &str = "singularr_imports_waiting";
/// Subtitles whose timing is being checked, or whose text is being written.
const SUBTITLE_WORK: &str = "singularr_subtitle_work";

#[derive(sqlx::FromRow)]
struct Library {
    id: String,
    placed: i64,
    replaced: i64,
    returned: i64,
    released: i64,
    renamed: i64,
    deleted: i64,
    restored: i64,
    purged: i64,
    subtitles: i64,
    kept: i64,
    kept_bytes: i64,
    lost: i64,
    stuck: i64,
    unchecked: f64,
    search: bool,
    upgrades: bool,
    replace: bool,
    subtitle_search: bool,
    retention: bool,
    leaving: i64,
    leaving_bytes: i64,
    day: i64,
    day_limit: i64,
}

/// Refresh the metrics of the library files from the records, and ask the worker whether it is
/// there.
pub async fn gauges(pool: &PgPool, socket: Option<&Path>) -> Result<(), sqlx::Error> {
    if socket.is_some() {
        let up = call(socket, wire::ping).await.is_ok();
        set(WORKER, &[], if up { 1.0 } else { 0.0 });
    }
    let libraries: Vec<Library> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT d.id,coalesce(p.placed,0) AS placed,coalesce(r.replaced,0) AS replaced,
            coalesce(r.returned,0) AS returned,coalesce(r.released,0) AS released,
            coalesce(c.renamed,0) AS renamed,coalesce(c.deleted,0) AS deleted,
            coalesce(c.restored,0) AS restored,coalesce(c.purged,0) AS purged,
            coalesce(t.subtitles,0) AS subtitles,
            coalesce(r.kept,0)+coalesce(c.kept,0) AS kept,
            coalesce(r.kept_bytes,0)+coalesce(c.kept_bytes,0) AS kept_bytes,
            coalesce(r.lost,0)+coalesce(c.lost,0) AS lost,
            coalesce(r.stuck,0)+coalesce(c.stuck,0) AS stuck,
            coalesce(extract(epoch FROM now()-least(r.checked,c.checked)),0)::float8 AS unchecked,
            coalesce(s.mode='on',false) AS search,
            coalesce(s.mode='on' AND s.upgrades,false) AS upgrades,
            coalesce(s.replace_mode='auto',false) AS replace,
            coalesce(u.mode='on',false) AS subtitle_search,
            coalesce(o.mode='on',false) AS retention,
            coalesce(v.leaving,0) AS leaving,coalesce(v.bytes,0) AS leaving_bytes,
            coalesce(m.day,0) AS day,
            coalesce(s.replace_limit,0)::bigint AS day_limit
         FROM defined_libraries d
         LEFT JOIN native_search_schedules s ON s.library_id=d.id
         LEFT JOIN subtitle_schedules u ON u.library_id=d.id
         LEFT JOIN library_retention o ON o.library_id=d.id
         LEFT JOIN (SELECT library_id,count(*) AS leaving,sum(bytes)::bigint AS bytes
              FROM library_leaving WHERE removing_at IS NULL AND removed_at IS NULL GROUP BY 1) v
              ON v.library_id=d.id
         LEFT JOIN (SELECT i.library_id,count(*) AS placed FROM native_import_files f
              JOIN native_imports i ON i.id=f.import_id WHERE f.placed_at IS NOT NULL
              GROUP BY 1) p ON p.library_id=d.id
         LEFT JOIN (SELECT library_id,count(*) AS replaced,count(undone_at) AS returned,
              count(released_at) AS released,
              count(*) FILTER (WHERE {KEPT_ORIGINALS}) AS kept,
              sum(CASE WHEN undone_at IS NULL THEN original_bytes ELSE bytes END)
                FILTER (WHERE {KEPT_ORIGINALS})::bigint AS kept_bytes,
              count(lost) FILTER (WHERE {KEPT_ORIGINALS}) AS lost,
              count(kept_why) FILTER (WHERE {KEPT_ORIGINALS}) AS stuck,
              min(coalesce(checked_at,undone_at,replaced_at)) FILTER (WHERE {KEPT_ORIGINALS})
                AS checked
              FROM native_replacements GROUP BY 1) r ON r.library_id=d.id
         LEFT JOIN (SELECT library_id,
              count(done_at) FILTER (WHERE action='rename') AS renamed,
              count(done_at) FILTER (WHERE action='delete') AS deleted,
              count(undone_at) FILTER (WHERE action<>'follow') AS restored,
              count(purged_at) FILTER (WHERE action<>'follow') AS purged,
              count(*) FILTER (WHERE {KEPT_DELETED}) AS kept,
              sum(bytes) FILTER (WHERE {KEPT_DELETED})::bigint AS kept_bytes,
              count(lost) FILTER (WHERE {KEPT_DELETED}) AS lost,
              count(kept_why) FILTER (WHERE {KEPT_DELETED}) AS stuck,
              min(coalesce(checked_at,done_at)) FILTER (WHERE {KEPT_DELETED}) AS checked
              FROM native_file_changes GROUP BY 1) c ON c.library_id=d.id
         LEFT JOIN (SELECT library_id,count(*) AS subtitles FROM library_subtitles
              WHERE act_id IS NOT NULL AND state NOT IN ('waiting','left_out') GROUP BY 1) t
              ON t.library_id=d.id
         LEFT JOIN (SELECT request->>'library' AS library_id,count(*) AS day FROM acts
              WHERE integration='placement' AND action='replace-import'
                AND actor='user:automatic-replacement' AND state NOT IN ('failed','cancelled')
                AND created_at>now()-interval '24 hours' GROUP BY 1) m ON m.library_id=d.id
         WHERE NOT d.archived AND d.definition->'choices'->>'mode'='native' ORDER BY d.id"
    )))
    .fetch_all(pool)
    .await?;
    for l in &libraries {
        let library = ("library", l.id.as_str());
        for (change, count) in [
            ("placed", l.placed),
            ("replaced", l.replaced),
            ("renamed", l.renamed),
            ("deleted", l.deleted),
            ("restored", l.returned + l.restored),
            ("removed", l.released + l.purged),
            ("subtitle", l.subtitles),
        ] {
            total(CHANGES, &[library, ("change", change)], count);
        }
        for (name, value) in [
            (KEPT, l.kept as f64),
            (KEPT_BYTES, l.kept_bytes as f64),
            (KEPT_LOST, l.lost as f64),
            (KEPT_STUCK, l.stuck as f64),
            (KEPT_CHECKED, if l.kept > 0 { l.unchecked } else { 0.0 }),
            (LEAVING, l.leaving as f64),
            (LEAVING_BYTES, l.leaving_bytes as f64),
            (DAY, l.day as f64),
            (DAY_LIMIT, l.day_limit as f64),
        ] {
            set(name, &[library], value);
        }
        for (work, on) in [
            ("search", l.search),
            ("upgrades", l.upgrades),
            ("replace", l.replace),
            ("subtitles", l.subtitle_search),
            ("retention", l.retention),
        ] {
            set(
                AUTOMATIC,
                &[library, ("work", work)],
                if on { 1.0 } else { 0.0 },
            );
        }
    }
    acts(pool).await?;
    imports(pool).await
}

/// The acts on library files: those under way, the oldest of them, and those refused.
async fn acts(pool: &PgPool) -> Result<(), sqlx::Error> {
    let open: Vec<(String, bool, i64, f64)> = sqlx::query_as(
        "SELECT action,state='unknown',count(*),
            extract(epoch FROM now()-min(created_at))::float8 FROM acts
         WHERE integration=$1 AND state IN ('pending','sending','sent','unknown') GROUP BY 1,2",
    )
    .bind(PLACEMENT)
    .fetch_all(pool)
    .await?;
    let failed: Vec<(String, i64)> = sqlx::query_as(
        "SELECT action,count(*) FROM acts WHERE integration=$1 AND state='failed' GROUP BY 1",
    )
    .bind(PLACEMENT)
    .fetch_all(pool)
    .await?;
    let actions = PLACEMENT_ACTIONS
        .iter()
        .map(|a| a.id)
        .chain([UNDO_REPLACEMENT, UNDO_FILES]);
    for action in actions {
        for (state, unknown) in [("under_way", false), ("unanswered", true)] {
            let count = open
                .iter()
                .find(|(a, u, ..)| a == action && *u == unknown)
                .map_or(0, |o| o.2);
            set(
                UNDER_WAY,
                &[("action", action), ("state", state)],
                count as f64,
            );
        }
        let count = failed.iter().find(|(a, _)| a == action).map_or(0, |f| f.1);
        total(REFUSED, &[("action", action)], count);
    }
    let oldest = open.iter().map(|o| o.3).fold(0.0, f64::max);
    set(OLDEST, &[], oldest);
    Ok(())
}

/// The open imports by their state, what they wait for, and the subtitles in the works.
async fn imports(pool: &PgPool) -> Result<(), sqlx::Error> {
    let states: Vec<(String, i64)> = sqlx::query_as(
        "SELECT s,count(i.id) FROM unnest(ARRAY['found','examined','unmatched','matched','decided',
            'named','placing','placed','in_server']) s
         LEFT JOIN native_imports i ON i.state=s AND i.closed_at IS NULL GROUP BY 1",
    )
    .fetch_all(pool)
    .await?;
    for (state, count) in &states {
        set(IMPORTS, &[("state", state)], *count as f64);
    }
    let waits: Vec<(String, i64)> = sqlx::query_as(
        "SELECT wait_class,count(*) FROM native_imports
         WHERE wait_class IS NOT NULL AND closed_at IS NULL GROUP BY 1",
    )
    .fetch_all(pool)
    .await?;
    waiting(&waits);
    let work: Vec<(String, i64)> = sqlx::query_as(
        "SELECT t,count(w.act_id) FROM unnest(ARRAY['time','make']) t
         LEFT JOIN subtitle_work w ON w.task=t AND w.done_at IS NULL GROUP BY 1",
    )
    .fetch_all(pool)
    .await?;
    for (task, count) in &work {
        set(SUBTITLE_WORK, &[("task", task)], *count as f64);
    }
    Ok(())
}

/// The waits, each class this process has shown before: one nothing waits for any more reads 0, not
/// its last count.
fn waiting(now: &[(String, i64)]) {
    static SHOWN: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
    let mut shown = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
    shown.extend(now.iter().map(|(class, _)| class.clone()));
    for class in shown.iter() {
        let count = now.iter().find(|(c, _)| c == class).map_or(0, |w| w.1);
        set(WAITING, &[("why", class)], count as f64);
    }
}
