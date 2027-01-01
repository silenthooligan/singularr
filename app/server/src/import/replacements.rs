//! Better files placed without the owner at each one, and the originals they replaced.
//!
//! - **Automatic** ([`replace`]): in a library the owner set to replace by itself, an import that
//!   waits at `Upgrade held` goes through the owner's own review (`upgrade::review`): the same
//!   preview, the same confirmation, the same checks at the send. A day's limit is counted in the
//!   transaction that queues it, so two passes and a restart keep to it. Turned back to ask, one
//!   not yet with the worker is refused and waits for the owner again.
//! - **The originals** ([`release`]): kept until the owner's number of days has passed, counted
//!   from the replacement or from the day that number was last changed. The worker removes one
//!   only while the title has a file: the one it placed, or whatever another tool made of it.
//! - **The way back** ([`bring_back`]): the original returns to its name and the file in its place
//!   is kept aside, the replacement or what another tool made of it. Nothing replaces that title by
//!   itself again until the owner does.
//! - **Processed files** ([`processed`]): a processing run puts its output in the place of the
//!   library's file by an act of its own (`processing::handback`). Its original is kept, goes and
//!   comes back like a replaced one's. It has no import, and does not count for the day's limit.
use super::changes::follow::FOLLOW;
use super::changes::{Slot, folder, stands};
use super::place::{self, call, wire};
use super::upgrade::{self, UpgradeAsk};
use super::{ACTOR, ImportDeps, Next, commit, decide, store};
use crate::acquire::schedule;
use crate::catalog::cuts::Cut;
use crate::catalog::defined;
use crate::core::error::{AppError, AppResult};
use crate::core::journal::{JournalTx, NewEvent, event};
use crate::core::model::{Area, Need, SINGULARR};
use crate::core::outbox::{
    ACCESS, Act, Confirmation, Deliver, Delivered, EnqueueError, Enqueued, Held, NewAct, Outbox,
    Plan, REFUSED, UNAVAILABLE,
};
use crate::engines::access::{
    AccessBook, PLACE, PLACEMENT, REPLACE_IMPORT, REPLACE_PROCESSED, UNDO_REPLACEMENT,
};
use crate::processing::sends::{NO_SYNC, SYNC_IS_OFF};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde_json::{Map, Value, json};
use singularr_platform::placement::{Placement, Standing};
use sqlx::{PgConnection, PgPool};
use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Who confirms a replacement in a library that replaces by itself.
pub const AUTOMATIC: &str = "user:automatic-replacement";
pub const LIMIT: &str = "Daily limit reached";
/// The class of a replacement the library's setting no longer allows: the import waits again.
pub const ASKS: &str = "asks";
const SUBJECT: &str = "native_replacement";
const REMOVED: &str = "original_removed";
const RETURNED: &str = "original_returned";
/// How long one pass starts replacements: each reads two whole files.
const BUDGET: Duration = Duration::from_secs(60);

/// Everything the pass does for replacements, in turn. A library that only asks costs one read.
pub(super) async fn pass(deps: &ImportDeps) -> Result<usize, sqlx::Error> {
    record(&deps.pool).await?;
    processed(deps).await?;
    returned(deps).await?;
    if crate::core::hold::held(&deps.pool).await?.is_some() || deps.socket.is_none() {
        return Ok(0);
    }
    let (imports, processed) = (may(&deps.access, false), may(&deps.access, true));
    let replaced = if imports { replace(deps).await? } else { 0 };
    if imports || processed {
        release(deps, imports, processed).await?;
    }
    Ok(replaced)
}

/// Whether the worker may replace files now, and so remove or return what it replaced: those of
/// imports, or those a processing run made.
pub(super) fn may(access: &AccessBook, processed: bool) -> bool {
    let action = if processed {
        REPLACE_PROCESSED
    } else {
        REPLACE_IMPORT
    };
    access.allows(PLACEMENT, PLACE) && access.allows(PLACEMENT, action)
}

/// A row for each replacement the worker confirmed, whoever asked for it.
async fn record(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO native_replacements(act_id,import_id,ordinal,library_id,kind,tmdb_id,title,
            season,episodes,edition,automatic,reason,release,original,original_bytes,installed,
            bytes,placement,replaced_at)
         SELECT a.id,i.id,(a.request->>'file')::integer,i.library_id,i.kind,i.tmdb_id,i.title,
            (r->>'season')::integer,
            ARRAY(SELECT e::integer FROM jsonb_array_elements_text(r->'episodes') e),
            r->>'edition',a.actor=$1,r->>'reason',i.release,r->'original'->>'path',
            (r->'original'->>'size')::bigint,r->>'destination',(r->>'bytes')::bigint,
            a.request->'placement',coalesce(a.settled_at,a.updated_at)
         FROM acts a JOIN native_imports i ON i.id=(a.request->>'import')::bigint
         CROSS JOIN LATERAL (SELECT a.request->'review') AS v(r)
         WHERE a.integration=$2 AND a.action=$3 AND a.state='confirmed'
           AND NOT EXISTS (SELECT FROM native_replacements n WHERE n.act_id=a.id)
         ON CONFLICT DO NOTHING",
    )
    .bind(AUTOMATIC)
    .bind(PLACEMENT)
    .bind(REPLACE_IMPORT)
    .execute(pool)
    .await?;
    Ok(())
}

/// A processed file the worker put in the place of its original, not recorded yet.
#[derive(sqlx::FromRow)]
struct Processed {
    act: i64,
    library_id: String,
    title: String,
    title_id: Option<i64>,
    original: String,
    installed: String,
    bytes: i64,
}

/// A row for each processed file the worker put in place: its subtitles go on beside it, and the
/// media server is asked to look.
async fn processed(deps: &ImportDeps) -> Result<(), sqlx::Error> {
    loop {
        let mut tx = deps.journal.begin(&deps.pool).await?;
        let made: Option<Processed> = sqlx::query_as(
            "WITH made AS (
                INSERT INTO native_replacements(act_id,import_id,ordinal,library_id,kind,tmdb_id,
                    title,season,episodes,edition,automatic,reason,release,original,original_bytes,
                    installed,bytes,placement,replaced_at)
                SELECT a.id,NULL,0,f->>'library',f->>'title_kind',(f->>'tmdb')::bigint,f->>'title',
                    (f->>'season')::integer,
                    ARRAY(SELECT e::integer FROM jsonb_array_elements_text(f->'episodes') e),
                    f->>'edition',a.request->>'class' IS DISTINCT FROM 'hand',
                    'Processed by '||coalesce(a.request->>'flow_name',a.request->>'flow','a flow'),
                    regexp_replace(w->>'original','^.*/',''),w->>'original',
                    (w->'expected'->>'bytes')::bigint,w->>'destination',
                    (w->'output'->>'bytes')::bigint,w,coalesce(a.settled_at,a.updated_at)
                FROM acts a CROSS JOIN LATERAL
                    (SELECT a.request->'file',a.request->'writer') AS v(f,w)
                WHERE a.integration=$1 AND a.action=$2 AND a.state='confirmed'
                  AND NOT EXISTS (SELECT FROM native_replacements n WHERE n.act_id=a.id)
                ORDER BY a.id LIMIT 1 ON CONFLICT DO NOTHING
                RETURNING act_id,library_id,title,original,installed,bytes)
             SELECT m.act_id AS act,m.library_id,m.title,(a.request->>'title_id')::bigint AS title_id,
                m.original,m.installed,m.bytes FROM made m JOIN acts a ON a.id=m.act_id",
        )
        .bind(PLACEMENT)
        .bind(REPLACE_PROCESSED)
        .fetch_optional(tx.conn())
        .await?;
        let Some(p) = made else {
            return Ok(());
        };
        let video = (p.original.as_str(), p.installed.as_str(), p.bytes);
        super::subtitles::taken_on(tx.conn(), &p.library_id, video).await?;
        look(
            deps,
            &mut tx,
            &p.library_id,
            &p.title,
            p.title_id,
            (p.act, "processed", p.installed.as_str()),
        )
        .await?;
        tx.commit().await?;
    }
}

/// Ask the media server to look at the folder of a file that changed without an import.
async fn look(
    deps: &ImportDeps,
    tx: &mut JournalTx,
    library: &str,
    title: &str,
    title_id: Option<i64>,
    (act, what, file): (i64, &str, &str),
) -> Result<(), sqlx::Error> {
    let Some(library) = defined::read(tx.conn(), library).await? else {
        return Ok(());
    };
    let folders = file
        .rsplit_once('/')
        .map(|(folder, _)| folder.to_string())
        .into_iter()
        .collect();
    let about = format!("replacement:{act}:{what}");
    super::server::look_in(deps, tx, &library, (&about, title, title_id), &folders).await
}

// Automatic ----------------------------------------------------------------------------------------

#[derive(sqlx::FromRow)]
struct Waiting {
    id: i64,
    ordinal: i32,
    library_id: String,
    kind: String,
    tmdb_id: i64,
    season: Option<i32>,
    episodes: Vec<i32>,
    /// The first file's edition, of a movie.
    cut: Option<String>,
    cut_label: Option<String>,
    actor: Option<String>,
}

/// The better files that wait in libraries set to replace by themselves, one after another.
async fn replace(deps: &ImportDeps) -> Result<usize, sqlx::Error> {
    let waiting: Vec<Waiting> = sqlx::query_as(
        "SELECT i.id,min(f.ordinal) AS ordinal,i.library_id,i.kind,i.tmdb_id,i.season,i.episodes,
            (array_agg(f.cut ORDER BY f.ordinal))[1] AS cut,
            (array_agg(f.cut_label ORDER BY f.ordinal))[1] AS cut_label,
            coalesce(i.matched_by,(SELECT actor FROM acts a WHERE a.id=i.grab_act_id)) AS actor
         FROM native_imports i JOIN native_search_schedules s ON s.library_id=i.library_id
         JOIN native_import_files f ON f.import_id=i.id AND f.state='decided' AND f.reason=$1
         WHERE i.state='decided' AND i.wait_class='upgrade_held' AND s.replace_mode='auto'
           AND (i.replace_next_at IS NULL OR i.replace_next_at<=now())
         GROUP BY i.id ORDER BY i.replace_next_at NULLS FIRST,i.id LIMIT 20",
    )
    .bind(decide::UPGRADE_HELD)
    .fetch_all(&deps.pool)
    .await?;
    let begun = Instant::now();
    let mut done = 0;
    for w in waiting {
        if begun.elapsed() > BUDGET {
            break;
        }
        let scope = w.season.zip(w.episodes.first().copied());
        if let Some(at) = full_until(&deps.pool, &w.library_id).await? {
            later(&deps.pool, w.id, LIMIT, at).await?;
            continue;
        }
        let cut = w.cut.clone().zip(w.cut_label.clone());
        let cut = cut.map(|(key, label)| Cut::of(key, label));
        if schedule::brought_back(
            &deps.pool,
            &w.library_id,
            &w.kind,
            w.tmdb_id,
            scope,
            cut.as_ref(),
        )
        .await?
        {
            let at = Utc::now() + chrono::Duration::hours(6);
            later(&deps.pool, w.id, schedule::BROUGHT_BACK, at).await?;
            continue;
        }
        // What a key grabbed replaces a file only within that key's grants.
        if let Some(actor) = &w.actor
            && let Some(held) = Outbox::key_hold(
                &deps.pool,
                actor,
                Need::act(Area::Acquire, PLACEMENT, REPLACE_IMPORT),
            )
            .await?
        {
            let at = Utc::now() + chrono::Duration::hours(1);
            later(&deps.pool, w.id, &held.error, at).await?;
            continue;
        }
        match one(deps, w.id, w.ordinal).await {
            Ok(()) => {
                sqlx::query(
                    "UPDATE native_imports SET replace_problem=NULL,replace_next_at=NULL WHERE id=$1",
                )
                .bind(w.id)
                .execute(&deps.pool)
                .await?;
                done += 1;
            }
            Err(AppError::Db(e)) => return Err(e),
            Err(e) => {
                let why = e.to_string();
                let stale = why == upgrade::CHANGED;
                let hours = if stale { 1 } else { 6 };
                let at = Utc::now() + chrono::Duration::hours(hours);
                later(&deps.pool, w.id, &why, at).await?;
                if stale {
                    decide_again(deps, w.id).await?;
                }
            }
        }
    }
    Ok(done)
}

/// The owner's review and confirmation, both by the library's setting.
async fn one(deps: &ImportDeps, id: i64, ordinal: i32) -> AppResult<()> {
    let ask = |confirm| UpgradeAsk { ordinal, confirm };
    let preview = upgrade::review(deps, id, ask(None), AUTOMATIC).await?;
    upgrade::review(deps, id, ask(Some(preview)), AUTOMATIC).await?;
    Ok(())
}

/// An import whose decision no longer holds (another file, another policy) is decided anew.
pub(super) async fn decide_again(deps: &ImportDeps, id: i64) -> Result<(), sqlx::Error> {
    let Some(row) = store::one(&deps.pool, id)
        .await?
        .filter(|r| r.state == "decided" && super::replaces(r.wait_class.as_deref()))
    else {
        return Ok(());
    };
    let files = store::files(&deps.pool, id).await?;
    let mut next = Next::of(&row, &files).to("matched");
    for f in &mut next.files {
        if f.state == "decided" {
            f.state = "matched".into();
            f.reason = None;
            f.decision = None;
        }
    }
    commit(deps, &row, &files, next, ACTOR).await?;
    Ok(())
}

/// Why one still waits, and when to look at it again. One queued meanwhile, by the owner or by
/// another pass, waits for neither.
async fn later(pool: &PgPool, id: i64, why: &str, at: DateTime<Utc>) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE native_imports SET replace_problem=$2,replace_next_at=$3
         WHERE id=$1 AND state='decided' AND wait_class='upgrade_held'",
    )
    .bind(id)
    .bind(why)
    .bind(at)
    .execute(pool)
    .await?;
    Ok(())
}

/// The replacements library `$1` made or began by itself in the last 24 hours. One refused changed
/// no file and does not count.
pub const MADE: &str = "SELECT created_at FROM acts WHERE integration='placement'
    AND action='replace-import' AND actor='user:automatic-replacement'
    AND request->>'library'=$1 AND state NOT IN ('failed','cancelled')
    AND created_at>now()-interval '24 hours'";

/// When a library whose day is full may replace again.
async fn full_until(pool: &PgPool, library: &str) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT created_at+interval '24 hours' FROM ({MADE}) m ORDER BY created_at DESC LIMIT 1
         OFFSET (SELECT replace_limit-1 FROM native_search_schedules WHERE library_id=$1)"
    )))
    .bind(library)
    .fetch_optional(pool)
    .await
}

/// Whether one more fits, in the transaction that queues it. The journal's lock lets one at a time
/// ask, and a change of the setting waits for it too.
pub(super) async fn room(conn: &mut PgConnection, library: &str) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query_scalar::<_, bool>(sqlx::AssertSqlSafe(format!(
        "SELECT replace_mode='auto' AND (SELECT count(*) FROM ({MADE}) m)<replace_limit
         FROM native_search_schedules WHERE library_id=$1"
    )))
    .bind(library)
    .fetch_optional(conn)
    .await?
    .unwrap_or(false))
}

/// Whether the library asks before it replaces, so an automatic one must not go on.
pub(super) async fn asks(conn: &mut PgConnection, library: &str) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query_scalar::<_, bool>(
        "SELECT replace_mode<>'auto' FROM native_search_schedules WHERE library_id=$1 FOR SHARE",
    )
    .bind(library)
    .fetch_optional(conn)
    .await?
    .unwrap_or(true))
}

// The originals ------------------------------------------------------------------------------------

/// When a kept file goes, as SQL over a replacement `r` and its library's schedule `s`.
pub const GOES_AT: &str = "greatest(coalesce(r.undone_at,r.replaced_at),s.keep_since)
    +make_interval(days=>s.keep_days)";
/// A way back asked for and not refused holds the removal.
const NOT_ASKED_BACK: &str = "(r.undo_act_id IS NULL OR r.undone_at IS NOT NULL
    OR EXISTS (SELECT FROM acts a WHERE a.id=r.undo_act_id AND a.state IN ('failed','cancelled')))";

/// What a kept file was or is the replacement of.
#[derive(sqlx::FromRow)]
struct Place {
    library_id: String,
    kind: String,
    tmdb_id: i64,
    season: Option<i32>,
    episodes: Vec<i32>,
    edition: Option<String>,
    /// The library's file as Singularr last put it there.
    path: String,
    /// When it did.
    since: DateTime<Utc>,
    /// A processing run's output took the original's place, not an import's file.
    processed: bool,
}

impl Place {
    async fn read(pool: &PgPool, act: i64) -> Result<Option<Place>, sqlx::Error> {
        sqlx::query_as(
            "SELECT library_id,kind,tmdb_id,season,episodes,edition,
                CASE WHEN undone_at IS NULL THEN installed ELSE original END AS path,
                coalesce(undone_at,replaced_at) AS since,
                import_id IS NULL AS processed
             FROM native_replacements WHERE act_id=$1",
        )
        .bind(act)
        .fetch_optional(pool)
        .await
    }

    fn of(&self) -> folder::Of<'_> {
        folder::Of {
            library: &self.library_id,
            kind: &self.kind,
            tmdb: self.tmdb_id,
        }
    }

    /// The file in its place now, wherever the title's folder went since.
    async fn stands(
        &self,
        deps: &ImportDeps,
    ) -> Result<Result<Option<Standing>, String>, sqlx::Error> {
        let path = {
            let mut conn = deps.pool.acquire().await?;
            folder::now_at(&mut conn, self.of(), &self.path, self.since).await?
        };
        let slot = Slot {
            library: &self.library_id,
            season: self.season,
            episodes: &self.episodes,
            edition: self.edition.as_deref(),
            path: &path,
        };
        stands(deps, &slot).await
    }
}

const ONLY_COPY: &str = "The library has no file in its place";

/// One kept file removed: beside the file Singularr put in the library or, once another tool
/// changed that one, beside whichever file the title has. `Err`: why it stays.
async fn remove(
    deps: &ImportDeps,
    act: i64,
    placement: Value,
) -> Result<std::io::Result<u64>, sqlx::Error> {
    let placement: Placement = match serde_json::from_value(placement) {
        Ok(placement) => placement,
        Err(e) => return Ok(Err(std::io::Error::new(ErrorKind::InvalidData, e))),
    };
    let again = placement.clone();
    let first = call(deps.socket.as_deref(), move |s| {
        wire::release(s, &placement, None)
    })
    .await;
    if !matches!(&first, Err(e) if e.kind() == ErrorKind::InvalidData) {
        return Ok(first);
    }
    let Some(place) = Place::read(&deps.pool, act).await? else {
        return Ok(first);
    };
    let no = |why: String| Ok(Err(std::io::Error::new(ErrorKind::InvalidData, why)));
    match place.stands(deps).await? {
        Err(why) => no(why),
        Ok(None) => no(ONLY_COPY.to_string()),
        Ok(Some(standing)) => Ok(call(deps.socket.as_deref(), move |s| {
            wire::release(s, &again, Some(&standing))
        })
        .await),
    }
}

/// Remove the kept files whose days have passed. One that cannot go stays, with why, and is tried
/// again each day.
async fn release(deps: &ImportDeps, imports: bool, processed: bool) -> Result<(), sqlx::Error> {
    for _ in 0..10 {
        // One at a time, each read just before it goes: a setting changed meanwhile counts.
        let due: Option<(i64, Option<i64>, Value)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "UPDATE native_replacements SET tried_at=now() WHERE act_id=(
                SELECT r.act_id FROM native_replacements r
                JOIN native_search_schedules s ON s.library_id=r.library_id
                JOIN defined_libraries d ON d.id=r.library_id AND NOT d.archived
                     AND d.definition->'choices'->>'mode'='native'
                WHERE r.released_at IS NULL AND s.keep_days IS NOT NULL
                  AND (r.kept_why IS NULL OR r.tried_at<now()-interval '1 day')
                  AND {GOES_AT}<=now() AND {NOT_ASKED_BACK}
                  AND (r.tried_at IS NULL OR r.tried_at<now()-interval '1 hour')
                  AND CASE WHEN r.import_id IS NULL THEN $1 ELSE $2 END
                ORDER BY r.replaced_at LIMIT 1 FOR UPDATE OF r SKIP LOCKED)
             RETURNING act_id,import_id,placement"
        )))
        .bind(processed)
        .bind(imports)
        .fetch_optional(&deps.pool)
        .await?;
        let Some((act, import, placement)) = due else {
            break;
        };
        let (freed, why) = match remove(deps, act, placement).await? {
            Ok(bytes) => (Some(i64::try_from(bytes).unwrap_or(i64::MAX)), None),
            Err(e) if e.kind() == ErrorKind::InvalidData => (None, Some(e.to_string())),
            Err(e) if e.kind() == ErrorKind::NotConnected => (
                None,
                Some("The placement worker has no record of this replacement".into()),
            ),
            Err(e) => {
                tracing::warn!(act, error = %e, "a replaced original was not removed");
                continue;
            }
        };
        let mut tx = deps.journal.begin(&deps.pool).await?;
        let before: Option<String> = sqlx::query_scalar(
            "SELECT kept_why FROM native_replacements WHERE act_id=$1 FOR UPDATE",
        )
        .bind(act)
        .fetch_one(tx.conn())
        .await?;
        let row: (String, i64, String, String, bool) = sqlx::query_as(
            "UPDATE native_replacements SET released_bytes=$2,kept_why=$3,
                released_at=CASE WHEN $3::text IS NULL THEN now() END WHERE act_id=$1
             RETURNING kind,tmdb_id,title,CASE WHEN undone_at IS NULL THEN original ELSE installed END,
                undone_at IS NOT NULL",
        )
        .bind(act)
        .bind(freed)
        .bind(&why)
        .fetch_one(tx.conn())
        .await?;
        // Said once, not at every try.
        if why.is_some() && why == before {
            tx.commit().await?;
            continue;
        }
        let (kind, tmdb, title, path, undone) = row;
        tx.append_one(event(
            REMOVED,
            SUBJECT,
            subject(import, &kind, tmdb),
            ACTOR,
            json!({"act": act, "kind": kind, "tmdb_id": tmdb, "title": title,
                "file": path.rsplit('/').next(), "bytes": freed, "kept": why, "returned": undone}),
        ))
        .await?;
        tx.commit().await?;
    }
    Ok(())
}

/// What an event or an act on a kept original is about: the import that replaced it, else the title.
fn subject(import: Option<i64>, kind: &str, tmdb: i64) -> String {
    import.map_or_else(|| format!("{kind}-{tmdb}"), |id| id.to_string())
}

// The way back -------------------------------------------------------------------------------------

#[derive(sqlx::FromRow)]
struct Kept {
    import_id: Option<i64>,
    ordinal: i32,
    library_id: String,
    kind: String,
    tmdb_id: i64,
    title: String,
    original: String,
    installed: String,
    placement: Value,
    released_at: Option<DateTime<Utc>>,
    undone_at: Option<DateTime<Utc>>,
    undo_act_id: Option<i64>,
}

/// The owner asks a replaced original back. Whatever file holds its place now makes way and is kept
/// aside. The worker checks both files again before it moves either. Queued once: a second ask while
/// the first is open changes nothing.
pub async fn bring_back(deps: &ImportDeps, act: i64, actor: &str) -> AppResult<()> {
    let missing = || AppError::not_found("This replacement does not exist.");
    let place = Place::read(&deps.pool, act).await?.ok_or_else(missing)?;
    deps.access.refresh_actions(&deps.pool, PLACEMENT).await?;
    if deps.socket.is_none() || !may(&deps.access, place.processed) {
        return Err(AppError::Forbidden(upgrade::NO_ACCESS.into()));
    }
    let standing = place.stands(deps).await?.map_err(AppError::bad_request)?;
    let mut tx = deps.journal.begin(&deps.pool).await?;
    let kept: Option<Kept> = sqlx::query_as(
        "SELECT import_id,ordinal,library_id,kind,tmdb_id,title,original,installed,placement,released_at,
            undone_at,undo_act_id FROM native_replacements WHERE act_id=$1 FOR UPDATE",
    )
    .bind(act)
    .fetch_optional(tx.conn())
    .await?;
    let kept = kept.ok_or_else(missing)?;
    if kept.undone_at.is_some() {
        return Err(AppError::bad_request("The original is already back."));
    }
    if kept.released_at.is_some() {
        return Err(AppError::bad_request("The original was removed."));
    }
    let moved = folder::in_the_way(tx.conn(), place.of(), &place.path, place.since).await?;
    if let Some(why) = moved {
        return Err(AppError::bad_request(why));
    }
    if folder::under_way(tx.conn(), place.of(), Some(FOLLOW)).await? {
        return Err(AppError::bad_request(
            "The files beside it are being renamed. Try again in a moment.",
        ));
    }
    let tries: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM acts WHERE action=$1 AND request->>'replacement'=$2",
    )
    .bind(UNDO_REPLACEMENT)
    .bind(act.to_string())
    .fetch_one(tx.conn())
    .await?;
    if let Some(last) = kept.undo_act_id {
        let state: String = sqlx::query_scalar("SELECT state FROM acts WHERE id=$1")
            .bind(last)
            .fetch_one(tx.conn())
            .await?;
        if !["failed", "cancelled"].contains(&state.as_str()) {
            return Ok(());
        }
    }
    let new = NewAct {
        integration: PLACEMENT.into(),
        kind: PLACEMENT.into(),
        action: UNDO_REPLACEMENT.into(),
        key: format!("replacement:{act}:undo:{}", tries + 1),
        ask: None,
        open_key: Some(format!("place:{}:{}", kept.library_id, kept.installed)),
        request: json!({
            "replacement": act.to_string(), "import": kept.import_id, "file": kept.ordinal,
            "name": kept.original.rsplit('/').next(), "title": kept.title,
            "library": kept.library_id, "placement": kept.placement, "standing": standing,
        }),
        subject: Some((
            SUBJECT.to_string(),
            subject(kept.import_id, &kept.kind, kept.tmdb_id),
        )),
        actor: actor.into(),
        caused_by: None,
    };
    let asked = match deps.outbox.enqueue(&mut tx, new).await {
        Ok(Enqueued::New(a) | Enqueued::Same(a)) => a.id,
        Ok(Enqueued::Open(_)) | Err(EnqueueError::Mismatch(_)) => {
            return Err(AppError::bad_request(
                "The placement worker is at this file. Try again when it is done.",
            ));
        }
        Err(EnqueueError::Db(e)) => return Err(e.into()),
    };
    sqlx::query("UPDATE native_replacements SET undo_act_id=$2,kept_why=NULL WHERE act_id=$1")
        .bind(act)
        .bind(asked)
        .execute(tx.conn())
        .await?;
    tx.commit().await?;
    Ok(())
}

/// An original the worker returned.
#[derive(sqlx::FromRow)]
struct Back {
    act_id: i64,
    import_id: Option<i64>,
    library_id: String,
    kind: String,
    tmdb_id: i64,
    title: String,
    original: String,
    original_bytes: i64,
    installed: String,
    title_id: Option<i64>,
}

impl Back {
    fn event(&self) -> NewEvent {
        event(
            RETURNED,
            SUBJECT,
            subject(self.import_id, &self.kind, self.tmdb_id),
            ACTOR,
            json!({"act": self.act_id, "kind": self.kind, "tmdb_id": self.tmdb_id,
                "title": self.title, "library": self.library_id}),
        )
    }
}

/// The originals the worker returned since: recorded, Plex asked to look, the title read again,
/// and an import that still waited for Plex to list the replacement closed.
async fn returned(deps: &ImportDeps) -> Result<(), sqlx::Error> {
    let back: Vec<Back> = sqlx::query_as(
        "SELECT r.act_id,r.import_id,r.library_id,r.kind,r.tmdb_id,r.title,r.original,
            r.original_bytes,r.installed,
            (SELECT t.id FROM titles t WHERE t.kind=r.kind AND t.tmdb_id=r.tmdb_id LIMIT 1) AS title_id
         FROM native_replacements r JOIN acts a ON a.id=r.undo_act_id
         WHERE r.undone_at IS NULL AND a.state='confirmed' ORDER BY r.act_id LIMIT 20",
    )
    .fetch_all(&deps.pool)
    .await?;
    for b in back {
        let mut tx = deps.journal.begin(&deps.pool).await?;
        let fresh = sqlx::query(
            "UPDATE native_replacements SET undone_at=now(),follow_at=now()
             WHERE act_id=$1 AND undone_at IS NULL",
        )
        .bind(b.act_id)
        .execute(tx.conn())
        .await?
        .rows_affected();
        if fresh == 0 {
            continue;
        }
        schedule::title_due(tx.conn(), &b.library_id, b.tmdb_id).await?;
        let Some(import) = b.import_id else {
            let video = (b.installed.as_str(), b.original.as_str(), b.original_bytes);
            super::subtitles::taken_on(tx.conn(), &b.library_id, video).await?;
            crate::processing::handback::give_back(&mut tx, b.act_id).await?;
            let file = (b.act_id, "returned", b.original.as_str());
            look(deps, &mut tx, &b.library_id, &b.title, b.title_id, file).await?;
            tx.append_one(b.event()).await?;
            tx.commit().await?;
            continue;
        };
        if let Some(row) = store::lock(tx.conn(), import).await? {
            super::server::look_at(deps, &mut tx, &row).await?;
            if row.open() {
                store::write(
                    tx.conn(),
                    import,
                    &store::Write {
                        state: "cancelled",
                        wait: None,
                        closed_why: Some(schedule::BROUGHT_BACK),
                        content_path: row.content_path.as_deref(),
                        size_bytes: row.size_bytes,
                        library_revision: row.library_revision,
                        next_look: None,
                    },
                )
                .await?;
            }
            tx.append_one(b.event()).await?;
        }
        tx.commit().await?;
    }
    Ok(())
}

/// The delivery of the acts `undo-replacement`, to the placement worker on its socket.
struct Undoing {
    pool: PgPool,
    access: Arc<AccessBook>,
    socket: Option<PathBuf>,
    sync: bool,
}

/// The outbox with the way back of a replacement.
pub(super) fn with_undo(acts: Outbox, deps: &ImportDeps, sync: bool) -> Outbox {
    acts.deliver(
        PLACEMENT,
        UNDO_REPLACEMENT,
        Arc::new(Undoing {
            pool: deps.pool.clone(),
            access: deps.access.clone(),
            socket: deps.socket.clone(),
            sync,
        }),
    )
}

#[async_trait]
impl Deliver for Undoing {
    fn plan(&self, _act: &Act) -> Plan {
        place::PLAN
    }

    fn held(&self, _act: &Act) -> Option<Held> {
        if !self.sync {
            return Some(Held::new(SYNC_IS_OFF, NO_SYNC));
        }
        self.socket
            .is_none()
            .then(|| Held::new(super::NO_WORKER, UNAVAILABLE))
    }

    fn area(&self, _act: &Act) -> Area {
        Area::Acquire
    }

    fn need<'a>(&self, _act: &'a Act) -> Need<'a> {
        Need::act(Area::Files, SINGULARR, "files")
    }

    // Only the worker's word settles it: no person does.
    fn accepts_manual_confirmation(&self, _act: &Act) -> bool {
        false
    }

    fn accepts_manual_failure(&self, _act: &Act) -> bool {
        false
    }

    fn settles_by_hand_while_checking(&self, _act: &Act) -> bool {
        false
    }

    async fn send(&self, act: &Act) -> Delivered {
        let no = |error: &str, class: &str| Delivered::No {
            error: error.to_string(),
            class: class.to_string(),
            result: None,
        };
        let Some(intent) = intent(act) else {
            return no("No placement intent", REFUSED);
        };
        // The owner's switches as they are now, held through the call.
        let locked = async {
            let mut tx = self.pool.begin().await?;
            self.access.refresh_locked(&mut tx, PLACEMENT).await?;
            Ok::<_, sqlx::Error>(tx)
        };
        let Ok(_permission) = locked.await else {
            return no("Cannot verify the placement settings", REFUSED);
        };
        if !may(&self.access, act.request["import"].is_null()) {
            return no(super::READ_ONLY, ACCESS);
        }
        let standing: Option<Standing> =
            serde_json::from_value(act.request["standing"].clone()).unwrap_or_default();
        match call(self.socket.as_deref(), move |s| {
            wire::undo(s, &intent, standing.as_ref(), true)
        })
        .await
        {
            Ok(true) => Delivered::Answered(json!({"returned": true})),
            Err(e) if matches!(e.kind(), ErrorKind::InvalidData | ErrorKind::NotConnected) => {
                no(&e.to_string(), REFUSED)
            }
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) => {
                no(place::OFFLINE, place::UNREACHABLE)
            }
            Ok(false) | Err(_) => Delivered::Unknown {
                error: place::RECEIPT_PENDING.to_string(),
                result: None,
            },
        }
    }

    /// A read finishes one the worker began, and begins none.
    async fn confirm(&self, act: &Act) -> Result<Confirmation, String> {
        let intent = intent(act).ok_or("No placement intent")?;
        match call(self.socket.as_deref(), move |s| {
            wire::undo(s, &intent, None, false)
        })
        .await
        {
            Ok(true) => Ok(Confirmation::Done(json!({"returned": true}))),
            Ok(false) => Ok(Confirmation::NotYet),
            Err(e) if e.kind() == ErrorKind::NotConnected => Ok(Confirmation::Absent),
            Err(e) if e.kind() == ErrorKind::InvalidData => Ok(Confirmation::Failed(e.to_string())),
            Err(e) => Err(e.to_string()),
        }
    }

    fn words(&self, act: &Act) -> Map<String, Value> {
        ["import", "file", "name", "title", "library"]
            .into_iter()
            .filter_map(|key| {
                let value = act.request.get(key).filter(|v| !v.is_null())?;
                Some((key.to_string(), value.clone()))
            })
            .collect()
    }

    fn not_done(&self, _act: &Act) -> String {
        "Original not returned".to_string()
    }
}

fn intent(act: &Act) -> Option<Placement> {
    serde_json::from_value(act.request["placement"].clone()).ok()
}
