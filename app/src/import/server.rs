//! Native import, part 3: in the media server.
//!
//! An import stands `placed` once each file it places is in the library. From there:
//! - **The server** is the one the library's section is on: Plex, Jellyfin or Emby
//!   ([`LibraryServer`]). Each says its own words ([`Words`]); below, Plex stands for it.
//! - **The scan.** The act `scan` on the library's Plex integration, read-only until the owner
//!   allows it: the section's refresh for the folder of the placed files as Plex sees it, below
//!   the Plex folder the file's destination names (`plexFolder`), or of the whole section while
//!   the destination names none (Jellyfin and Emby are told the folder that changed). One act per import and folder (its open key is the folder's),
//!   confirmed by Plex's answer, or by a read when its answer was lost, and never sent again by
//!   the outbox. The pass asks one round at the start of the read-back, again after 10 minutes
//!   and after an hour while the read does not show the file and no scan of it is open: three
//!   rounds at most for each start, a Scan again (which starts the read-back anew) counted among
//!   them. Without write access to Plex no scan is ever enqueued.
//! - **The read-back**, which runs with or without a scan, at 10 s, then every 30 s to 10 minutes,
//!   then every 5 minutes to 2 hours, then hourly (`next_read`): Plex lists each placed file
//!   under the exact title, episode and cut (`movie_shown`, `episode_shown`). A file
//!   found moves to `in_server` with its item, part and edition. A listing that is incomplete, or
//!   Plex not answering, decides nothing: the import waits "Plex unavailable" as it stood.
//!   Another title or another edition (which only Plex names) waits with its words; past 2 hours the import waits "Not in
//!   Plex", with Scan again and Check again.
//! - **Fulfilled.** Once every file is in Plex the import closes `imported` in one transaction
//!   with one fulfillment per request and scope (`native_fulfillments`, unique) and the event
//!   `request_fulfilled` for each row written (`super::commit`).

use super::model::{self, FileRow, ImportRow};
use super::{ACTOR, Asked, ImportDeps, NO_SECTION, Next, Wait, store};
use crate::catalog::configuration::Binding;
use crate::catalog::defined::{self, LibraryDestination};
use crate::core::journal::{Journal, JournalTx, event};
use crate::core::model::Area;
use crate::core::outbox::{
    ACCESS, Act, ConfirmBy, Confirmation, Deliver, Delivered, Enqueued, Held, Hold, NewAct, Outbox,
    Plan, REFUSED, Resend, UNAVAILABLE,
};
use crate::core::runtime;
use crate::engines::plex::{self, NotScanned, PlacedFile, Shown};
use crate::engines::service::EngineSet;
use crate::processing::sends::{NO_SYNC, SYNC_IS_OFF};
use async_trait::async_trait;
use chrono::Utc;
use serde_json::{Map, Value, json};
use singularr_connector_servers::LibraryServer;
use sqlx::PgPool;
use std::collections::BTreeSet;
use std::sync::Arc;

/// What an import says of the media server its library is on.
#[derive(Debug, PartialEq, Eq)]
pub struct Words {
    /// The read-back ended without the file: the server does not list it.
    pub missing: &'static str,
    /// The server lists the placed file under another title, or another episode.
    pub other_title: &'static str,
    /// The server lists the placed movie under the title with another edition.
    pub other_edition: &'static str,
    /// The server did not answer, or its listing was incomplete: nothing is decided.
    pub unavailable: &'static str,
    /// Scan again without write access to the server.
    pub needs_write: &'static str,
    /// The server lists the placed file under the title but says it does not exist or is not
    /// accessible.
    pub unopened: &'static str,
    /// The import is closed once the server lists every file.
    pub shown: &'static str,
    /// Scan again by a key whose grant does not cover it.
    pub not_granted: &'static str,
}

macro_rules! words {
    ($name:literal, $subject:literal, $kind:literal) => {
        Words {
            missing: concat!("Not in ", $name),
            other_title: concat!($subject, " matched another title"),
            other_edition: concat!($subject, " shows another edition"),
            unavailable: concat!($subject, " unavailable"),
            needs_write: concat!("Needs write access to ", $name),
            unopened: concat!($subject, " cannot open the file"),
            shown: concat!("In ", $name),
            not_granted: concat!(
                "This key's `acquire` grant does not cover `",
                $kind,
                ": scan`."
            ),
        }
    };
}

static PLEX: Words = words!("Plex", "Plex", "plex");
static JELLYFIN: Words = words!("Jellyfin", "Jellyfin", "jellyfin");
static EMBY: Words = words!("Emby", "Emby", "emby");
/// A server whose settings are gone.
static SERVER: Words = words!("the media server", "Media server", "media server");

/// The words of a kind of media server.
pub fn words_of(kind: Option<&str>) -> &'static Words {
    match kind {
        Some("plex") => &PLEX,
        Some("jellyfin") => &JELLYFIN,
        Some("emby") => &EMBY,
        _ => &SERVER,
    }
}

/// A Scan again or Check again of an import that does not wait for its media server.
pub const NOT_WAITING: &str = "Not waiting for the media server";

/// The waits of the read-back: each offers Scan again and Check again.
pub const CLASSES: [&str; 6] = [
    "not_in_plex",
    "plex_other_title",
    "plex_other_edition",
    "plex_unavailable",
    "plex_scan_refused",
    "plex_file_unopened",
];

/// The first read, in seconds after the start.
const FIRST: i64 = 10;
/// Every 30 s until 10 minutes.
const QUICK: (i64, i64) = (30, 600);
/// Every 5 minutes until 2 hours.
const SLOW: (i64, i64) = (300, 7200);
/// Then every hour.
const LATE: i64 = 3600;
/// When the pass asks a round of scans, in seconds after the start: three at most.
const SCANS_AT: [i64; 3] = [0, 600, 3600];

/// Seconds to the next read of a read-back `elapsed` seconds after its start.
pub fn next_read(elapsed: i64) -> i64 {
    if elapsed < FIRST {
        FIRST - elapsed
    } else if elapsed < QUICK.1 {
        QUICK.0
    } else if elapsed < SLOW.1 {
        SLOW.0
    } else {
        LATE
    }
}

/// Whether a read-back `elapsed` seconds after its start is past its schedule.
pub fn over(elapsed: i64) -> bool {
    elapsed >= SLOW.1
}

/// Whether the pass asks a round of scans now: the rounds asked since the start, and when.
pub fn scan_due(auto: i64, elapsed: i64) -> bool {
    usize::try_from(auto)
        .ok()
        .and_then(|n| SCANS_AT.get(n))
        .is_some_and(|at| elapsed >= *at)
}

/// Whether Plex's edition title is the cut's label: none for none, else the same words.
pub fn same_edition(cut: Option<&str>, shown: Option<&str>) -> bool {
    let norm = |s: Option<&str>| {
        s.map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase)
    };
    norm(cut) == norm(shown)
}

/// The edition a placed movie file's name gives Plex: its cut's label as the name carries it
/// (`convention::clean`: `:` becomes `-`, `/` `+`, and so on), unless the cut is the default
/// edition, which the name leaves out (`name::facts_of`) and Plex shows as none.
fn named_edition(f: &FileRow, default: &str) -> Option<String> {
    f.cut
        .as_deref()
        .filter(|cut| *cut != default)
        .and(f.cut_label.as_deref())
        .map(singularr_core::convention::clean)
}

/// The folder of a placed file as the workspace placed it.
fn folder_of(f: &FileRow) -> Option<String> {
    let destination = f.destination.as_deref()?;
    let (folder, _) = destination.rsplit_once('/')?;
    Some(folder.to_string())
}

/// What a scan of a placed file's folder asks of Plex: the folder as Plex sees it, below the
/// Plex folder of the destination that holds it (`Some(Some(..))`), or the whole section while
/// that destination names no Plex folder (`Some(None)`). Plex may see the library under another
/// path than the workspace does: only the destination's Plex folder says where. `None`: no
/// destination of the library holds the file, and nothing is asked.
fn target(f: &FileRow, destinations: &[LibraryDestination]) -> Option<Option<String>> {
    seen_by_plex(&folder_of(f)?, destinations)
}

/// The same for a folder.
fn seen_by_plex(folder: &str, destinations: &[LibraryDestination]) -> Option<Option<String>> {
    let (rest, d) = destinations
        .iter()
        .filter_map(|d| {
            let path = super::destination_path(d);
            let rest = folder.strip_prefix(path.as_str())?;
            (rest.is_empty() || rest.starts_with('/')).then(|| (rest.to_string(), d))
        })
        .min_by_key(|(rest, _)| rest.len())?;
    Some(
        d.plex_folder
            .as_deref()
            .map(|plex| format!("{}{rest}", plex.trim_end_matches('/'))),
    )
}

/// The placed file's name and size, as Plex lists its part.
fn placed_file(f: &FileRow) -> Option<PlacedFile<'_>> {
    let name = f.destination.as_deref()?.rsplit('/').next()?;
    let size = f
        .receipt
        .as_ref()
        .and_then(|r| r["output"]["bytes"].as_i64())
        .or(f.size_bytes)?;
    Some(PlacedFile { name, size })
}

/// The library's Plex section at the import's revision, and its destinations.
async fn binding(
    pool: &PgPool,
    row: &ImportRow,
) -> Result<Option<(Binding, Vec<LibraryDestination>)>, sqlx::Error> {
    let mut conn = pool.acquire().await?;
    Ok(
        defined::at(&mut conn, &row.library_id, row.library_revision)
            .await?
            .and_then(|l| Some((l.definition.plex_source?, l.definition.destinations))),
    )
}

/// The scan act of one folder as Plex sees it, or of the whole section (`folder` none), on a
/// server of this kind.
fn scan_act(
    row: &ImportRow,
    (at, kind): (&Binding, &str),
    folder: Option<&str>,
    attempt: i64,
    actor: &str,
) -> NewAct {
    NewAct {
        integration: at.source.clone(),
        kind: kind.to_string(),
        action: plex::SCAN.to_string(),
        key: format!("import:{}:scan:{attempt}", row.id),
        ask: None,
        open_key: Some(format!(
            "scan:{}:{}:{}",
            at.source,
            at.section,
            folder.unwrap_or_default()
        )),
        request: json!({"import": row.id, "section": at.section, "folder": folder,
                        "title": row.title, "library": row.library_id}),
        subject: row.title_id.map(|id| ("title".to_string(), id.to_string())),
        actor: actor.to_string(),
        caused_by: None,
    }
}

/// What to scan for the files still placed: their folders as Plex sees them, or the whole
/// section once one destination names no Plex folder (it covers every folder).
fn folders(files: &[FileRow], destinations: &[LibraryDestination]) -> BTreeSet<Option<String>> {
    let targets: BTreeSet<Option<String>> = files
        .iter()
        .filter(|f| f.to_import() && f.state == "placed")
        .filter_map(|f| target(f, destinations))
        .collect();
    if targets.contains(&None) {
        BTreeSet::from([None])
    } else {
        targets
    }
}

/// An import whose every file is in Plex: closed `imported` (by `in_server`, which `commit`
/// journals first), its fulfillments written with it.
fn imported(mut next: Next, words: &Words) -> Next {
    next.fulfill = true;
    next.closed("imported", words.shown)
}

/// The step of an import at `placed`: ask a scan when one is due and allowed, read Plex when a
/// read is due, and close the import once every file is in Plex. Without the media server's part
/// (`deps.media`) it stands as it is.
pub(super) async fn placed(
    deps: &ImportDeps,
    row: &ImportRow,
    mut next: Next,
) -> Result<Next, sqlx::Error> {
    let Some(engines) = deps.media.clone() else {
        return Ok(next);
    };
    let wanted: Vec<FileRow> = next
        .files
        .iter()
        .filter(|f| f.to_import() && model::kept(&f.state))
        .cloned()
        .collect();
    if wanted.is_empty() {
        return Ok(next);
    }
    let bound = binding(&deps.pool, row).await?;
    let server: Option<Arc<dyn LibraryServer>> = bound
        .as_ref()
        .and_then(|(at, _)| engines.library_server(&at.source))
        .cloned();
    let words = words_of(server.as_ref().map(|s| s.kind()));
    if wanted.iter().all(|f| f.state == "in_server") {
        return Ok(imported(next, words));
    }
    let Some((at, destinations)) = bound else {
        return Ok(next.waiting(Wait::of("no_plex_section", NO_SECTION)));
    };
    let scans = store::scans(&deps.pool, row.id, ACTOR).await?;
    let elapsed = scans
        .since
        .map_or(0, |since| (Utc::now() - since).num_seconds().max(0));
    if let Some(server) = &server
        && !scans.open
        && deps.access.allows(&at.source, plex::SCAN)
        && scan_due(scans.auto, elapsed)
    {
        for (n, folder) in folders(&next.files, &destinations).iter().enumerate() {
            let attempt = scans.last_attempt + n as i64 + 1;
            let on = (&at, server.kind());
            next.acts
                .push((-1, scan_act(row, on, folder.as_deref(), attempt, ACTOR)));
        }
    }
    next.look = Some(next_read(elapsed));
    if elapsed < FIRST {
        return Ok(next);
    }
    let Some(server) = server else {
        return Ok(next.waiting(Wait::of("plex_unavailable", words.unavailable)));
    };
    let (mut title, mut edition, mut unopened) = (false, false, false);
    let default = deps.editions.default_edition().key.clone();
    // A show's listings, read once for all its placed files.
    let episodes = if row.show() {
        let files: Vec<_> = wanted
            .iter()
            .filter(|f| f.state == "placed" && f.season.is_some() && !f.episodes.is_empty())
            .filter_map(placed_file)
            .collect();
        if files.is_empty() {
            None
        } else {
            match server.episodes(&at.section, row.tmdb_id, &files).await {
                Ok(listed) => Some(listed),
                Err(e) => {
                    tracing::debug!(import = row.id, error = %e, "the media server could not be read");
                    return Ok(next.waiting(Wait::of("plex_unavailable", words.unavailable)));
                }
            }
        }
    } else {
        None
    };
    let mut files = next.files.clone();
    for f in files
        .iter_mut()
        .filter(|f| f.to_import() && f.state == "placed")
    {
        let Some(file) = placed_file(f) else {
            continue;
        };
        let shown = match (row.show(), f.season, f.episodes.first()) {
            (false, _, _) => server.movie_shown(&at.section, row.tmdb_id, file).await,
            (true, Some(season), Some(episode)) => {
                let Some(listed) = &episodes else {
                    continue;
                };
                server.episode_shown(listed, season, *episode, file).await
            }
            (true, _, _) => continue,
        };
        match shown {
            Err(e) => {
                tracing::debug!(import = row.id, error = %e, "the media server could not be read");
                return Ok(next.waiting(Wait::of("plex_unavailable", words.unavailable)));
            }
            Ok(Shown::Held {
                item,
                part,
                edition: shown,
            }) => {
                if !row.show()
                    && server.names_editions()
                    && !same_edition(named_edition(f, &default).as_deref(), shown.as_deref())
                {
                    edition = true;
                    continue;
                }
                f.state = "in_server".to_string();
                f.reason = None;
                f.plex_item = Some(item);
                f.plex_part = Some(part);
                f.plex_edition = shown;
                f.in_server_at = Some(Utc::now());
            }
            Ok(Shown::Other) => title = true,
            Ok(Shown::Unopened) => unopened = true,
            Ok(Shown::Absent) => {}
        }
    }
    next.files = files;
    if next
        .files
        .iter()
        .filter(|f| f.to_import() && model::kept(&f.state))
        .all(|f| f.state == "in_server")
    {
        next.acts.clear();
        next.look = None;
        return Ok(imported(next, words));
    }
    Ok(if title {
        next.waiting(Wait::of("plex_other_title", words.other_title))
    } else if edition {
        next.waiting(Wait::of("plex_other_edition", words.other_edition))
    } else if unopened {
        next.waiting(Wait::of("plex_file_unopened", words.unopened))
    } else if over(elapsed) {
        next.waiting(Wait::of("not_in_plex", words.missing))
    } else if let Some(why) = scans.refused {
        next.waiting(Wait::of("plex_scan_refused", &why))
    } else {
        next
    })
}

/// Whether an import waits for Plex: at `placed`, in one of the read-back's waits.
pub fn waits_for_plex(row: &ImportRow) -> bool {
    row.state == "placed"
        && row
            .wait_class
            .as_deref()
            .is_some_and(|c| CLASSES.contains(&c))
}

/// What a caller may ask of a library's media server.
pub struct May {
    /// The server's kind, while it is configured.
    pub kind: Option<&'static str>,
    /// The server's `scan` is allowed.
    pub allowed: bool,
    /// The caller's grant covers it.
    pub granted: bool,
}

/// Scan again: a scan of each folder of the files still placed, by the caller, and the read-back
/// begun again from it. Only with write access to the library's media server, and for a caller
/// whose grant covers that server's `scan` (`may`, asked by the server's integration id).
pub async fn scan_again(
    pool: &PgPool,
    journal: &Journal,
    outbox: &Outbox,
    id: i64,
    actor: &str,
    may: impl Fn(&str) -> May,
) -> Result<Asked, sqlx::Error> {
    let mut tx = journal.begin(pool).await?;
    let Some(row) = store::lock(tx.conn(), id).await? else {
        return Ok(Asked::Missing);
    };
    if !waits_for_plex(&row) {
        return Ok(Asked::Refused(NOT_WAITING));
    }
    let Some((at, destinations)) = binding(pool, &row).await? else {
        return Ok(Asked::Refused(NO_SECTION));
    };
    let may = may(&at.source);
    let words = words_of(may.kind);
    if !may.granted {
        return Ok(Asked::Forbidden(words.not_granted));
    }
    let Some(kind) = may.kind.filter(|_| may.allowed) else {
        return Ok(Asked::Refused(words.needs_write));
    };
    let files = store::files(pool, id).await?;
    let last = store::scans(pool, id, ACTOR).await?.last_attempt;
    for (n, folder) in folders(&files, &destinations).iter().enumerate() {
        let on = (&at, kind);
        let act = scan_act(&row, on, folder.as_deref(), last + n as i64 + 1, actor);
        match outbox.enqueue(&mut tx, act).await {
            Ok(Enqueued::New(_) | Enqueued::Same(_)) => {}
            Ok(Enqueued::Open(_)) => return Ok(Asked::Refused("A scan of this folder is open")),
            Err(crate::core::outbox::EnqueueError::Mismatch(_)) => {
                return Ok(Asked::Refused("A scan of this folder is open"));
            }
            Err(crate::core::outbox::EnqueueError::Db(e)) => return Err(e),
        }
    }
    sqlx::query("UPDATE native_imports SET next_look_at = NULL WHERE id = $1")
        .bind(id)
        .execute(tx.conn())
        .await?;
    tx.commit().await?;
    answered(pool, id).await
}

/// The kind of a library's media server whose folders may be scanned.
fn scannable(deps: &ImportDeps, source: &str) -> Option<&'static str> {
    if !deps.access.allows(source, plex::SCAN) {
        return None;
    }
    deps.media
        .as_ref()?
        .library_server(source)
        .map(|s| s.kind())
}

/// An imported file the catalog now holds as its media server lists it.
#[derive(sqlx::FromRow)]
struct Listed {
    copy: i64,
    title_id: i64,
    kind: String,
    tmdb_id: i64,
    title: String,
    library: String,
    file: String,
    bytes: i64,
}

/// Say once of each imported file that the catalog holds it: the processing rules for imports read
/// that (`processing::rules::IMPORT_KINDS`), as they read a manager's.
pub(super) async fn listed(deps: &ImportDeps) -> Result<(), sqlx::Error> {
    let mut tx = deps.journal.begin(&deps.pool).await?;
    let found: Vec<Listed> = sqlx::query_as(
        "WITH found AS (
            SELECT DISTINCT ON (f.import_id,f.ordinal) f.import_id,f.ordinal,c.id AS copy,
                t.id AS title_id,i.kind,i.tmdb_id,i.title,i.library_id AS library,
                regexp_replace(c.relative_path,'^.*/','') AS file,c.size_bytes AS bytes
            FROM native_import_files f JOIN native_imports i ON i.id=f.import_id
            JOIN defined_library_revisions r
              ON r.library_id=i.library_id AND r.revision=i.library_revision
            CROSS JOIN LATERAL (SELECT r.definition->'plexSource' AS at) b
            JOIN libraries l ON l.integration=b.at->>'source' AND l.machine_id=b.at->>'machine'
             AND l.section_key=b.at->>'section' AND l.kind=i.kind
            JOIN titles t ON t.kind=i.kind AND t.tmdb_id=i.tmdb_id
            JOIN copies c ON c.library_id=l.id AND c.engine=b.at->>'source' AND c.title_id=t.id
             AND c.engine_file_id::text=f.plex_part
            WHERE f.listed_at IS NULL AND f.in_server_at>now()-interval '7 days'
            ORDER BY f.import_id,f.ordinal,c.id LIMIT 200
         ), said AS (
            UPDATE native_import_files f SET listed_at=now() FROM found x
            WHERE f.import_id=x.import_id AND f.ordinal=x.ordinal AND f.listed_at IS NULL
            RETURNING x.*
         )
         SELECT copy,title_id,kind,tmdb_id,title,library,file,bytes FROM said ORDER BY copy",
    )
    .fetch_all(tx.conn())
    .await?;
    if found.is_empty() {
        return Ok(());
    }
    let events = found
        .iter()
        .map(|f| {
            event(
                "copy_imported",
                "copy",
                f.copy.to_string(),
                ACTOR,
                json!({"copy_id": f.copy, "title_id": f.title_id, "kind": f.kind,
                    "tmdb_id": f.tmdb_id, "title": f.title, "library": f.library,
                    "file": f.file, "size_bytes": f.bytes}),
            )
        })
        .collect();
    tx.append(events).await?;
    tx.commit().await?;
    Ok(())
}

/// Have a media server read again soon after Singularr changed its files, and not only at its next
/// turn, an hour away as a rule: the catalog, the title's page and the rules for imports wait for
/// it. An imported file is listed already when this asks; any other change gets the server a minute
/// to see it. Once for each change, and never more than a tenth of the time.
pub(super) async fn read_soon(deps: &ImportDeps) -> Result<(), sqlx::Error> {
    let due: Vec<String> = sqlx::query_scalar(
        "WITH changed AS (
            SELECT i.library_id,max(f.in_server_at) AS at
            FROM native_import_files f JOIN native_imports i ON i.id=f.import_id
            WHERE f.listed_at IS NULL AND f.in_server_at>now()-interval '1 day'
            GROUP BY i.library_id
            UNION ALL
            SELECT library_id,max(coalesce(undone_at,replaced_at))+interval '1 minute'
            FROM native_replacements
            WHERE (import_id IS NULL OR undone_at IS NOT NULL)
              AND coalesce(undone_at,replaced_at)>now()-interval '1 day'
            GROUP BY library_id
            UNION ALL
            SELECT library_id,max(coalesce(undone_at,done_at))+interval '1 minute'
            FROM native_file_changes WHERE coalesce(undone_at,done_at)>now()-interval '1 day'
            GROUP BY library_id
         ), servers AS (
            SELECT key,integration,last_run_at,
                last_run_at-make_interval(secs=>coalesce(last_took_ms,0)/1000.0) AS began,
                greatest(interval '5 minutes',
                    make_interval(secs=>coalesce(last_took_ms,0)/100.0)) AS rest
            FROM job_schedules WHERE enabled AND kind=$1
         )
         SELECT DISTINCT s.key FROM changed c
         JOIN defined_plex_sections p ON p.id=c.library_id
         JOIN servers s ON s.integration=p.source
         WHERE c.at<=now()
           AND (s.last_run_at IS NULL OR (c.at>s.began AND s.last_run_at+s.rest<=now()))",
    )
    .bind(crate::lifecycle::sync::SERVER)
    .fetch_all(&deps.pool)
    .await?;
    for key in due {
        runtime::run_now(&deps.pool, &key).await?;
    }
    Ok(())
}

/// Ask Plex to look at an import's folders again, its original back in them: where a scan is
/// allowed, once. Without it, Plex's own look or the next sync finds the file.
pub(super) async fn look_at(
    deps: &ImportDeps,
    tx: &mut crate::core::journal::JournalTx,
    row: &ImportRow,
) -> Result<(), sqlx::Error> {
    let Some((at, destinations)) = binding(&deps.pool, row).await? else {
        return Ok(());
    };
    let Some(kind) = scannable(deps, &at.source) else {
        return Ok(());
    };
    let folders: BTreeSet<Option<String>> = store::files(&deps.pool, row.id)
        .await?
        .iter()
        .filter_map(|f| target(f, &destinations))
        .collect();
    let last = store::scans(&deps.pool, row.id, ACTOR).await?.last_attempt;
    for (n, folder) in folders.iter().enumerate() {
        let on = (&at, kind);
        let act = scan_act(row, on, folder.as_deref(), last + n as i64 + 1, ACTOR);
        match deps.outbox.enqueue(tx, act).await {
            // One of the folder is open already.
            Ok(_) | Err(crate::core::outbox::EnqueueError::Mismatch(_)) => {}
            Err(crate::core::outbox::EnqueueError::Db(e)) => return Err(e),
        }
    }
    Ok(())
}

/// Ask Plex to look at folders of a library whose files changed names, went or came back: where a
/// scan is allowed, once for each. Without it, Plex's own look or the next sync finds the change.
pub(super) async fn look_in(
    deps: &ImportDeps,
    tx: &mut crate::core::journal::JournalTx,
    library: &defined::DefinedLibrary,
    about: (&str, &str, Option<i64>),
    folders: &BTreeSet<String>,
) -> Result<(), sqlx::Error> {
    let (key, title, title_id) = about;
    let Some(at) = &library.definition.plex_source else {
        return Ok(());
    };
    let Some(kind) = scannable(deps, &at.source) else {
        return Ok(());
    };
    let mut seen: BTreeSet<Option<String>> = folders
        .iter()
        .filter_map(|f| seen_by_plex(f, &library.definition.destinations))
        .collect();
    if seen.contains(&None) {
        seen = BTreeSet::from([None]);
    }
    for (n, folder) in seen.iter().enumerate() {
        let act = NewAct {
            integration: at.source.clone(),
            kind: kind.to_string(),
            action: plex::SCAN.to_string(),
            key: format!("{key}:scan:{}", n + 1),
            ask: None,
            open_key: Some(format!(
                "scan:{}:{}:{}",
                at.source,
                at.section,
                folder.as_deref().unwrap_or_default()
            )),
            request: json!({"section": at.section, "folder": folder, "title": title,
                "library": library.id}),
            subject: title_id.map(|id| ("title".to_string(), id.to_string())),
            actor: ACTOR.to_string(),
            caused_by: None,
        };
        match deps.outbox.enqueue(tx, act).await {
            // One of the folder is open already.
            Ok(_) | Err(crate::core::outbox::EnqueueError::Mismatch(_)) => {}
            Err(crate::core::outbox::EnqueueError::Db(e)) => return Err(e),
        }
    }
    Ok(())
}

/// Check again: the next pass reads Plex for the import at once.
pub async fn check_again(pool: &PgPool, journal: &Journal, id: i64) -> Result<Asked, sqlx::Error> {
    let mut tx = journal.begin(pool).await?;
    let Some(row) = store::lock(tx.conn(), id).await? else {
        return Ok(Asked::Missing);
    };
    if !waits_for_plex(&row) {
        return Ok(Asked::Refused(NOT_WAITING));
    }
    sqlx::query("UPDATE native_imports SET next_look_at = NULL WHERE id = $1")
        .bind(id)
        .execute(tx.conn())
        .await?;
    tx.commit().await?;
    answered(pool, id).await
}

async fn answered(pool: &PgPool, id: i64) -> Result<Asked, sqlx::Error> {
    if let Err(e) = runtime::run_now(pool, super::JOB).await {
        tracing::warn!(error = %e, "the import pass could not be asked for a run");
    }
    Ok(store::one(pool, id)
        .await?
        .map_or(Asked::Missing, |r| Asked::Done(Box::new(r))))
}

/// Confirmed by Plex's answer, never sent again: the import's read-back asks the next one. One
/// whose answer was lost (the process stopped mid send) is read, and a read confirms it: Plex
/// keeps no record of a scan to read, and the read-back, not the scan, decides the import. So
/// it never holds its folder's key for good.
const PLAN: Plan = Plan {
    confirm: ConfirmBy::AnswerOrRead {
        first: std::time::Duration::from_secs(10),
        every: std::time::Duration::from_secs(30),
        window: std::time::Duration::from_secs(600),
    },
    resend: Resend::Never,
    hold: Hold::UntilSettled,
};

/// The kinds of media server a library can be on, as its acts `scan` name them.
pub const KINDS: [&str; 3] = [plex::KIND, "jellyfin", "emby"];

/// The delivery of the acts `scan`.
pub struct Scanning {
    engines: Arc<EngineSet>,
    sync: bool,
}

impl Scanning {
    fn server(&self, act: &Act) -> Option<&Arc<dyn LibraryServer>> {
        self.engines
            .library_server(&act.integration)
            .filter(|s| s.kind() == act.kind)
    }
}

/// The outbox with the acts `scan` of every kind of media server, read in `engines`' access book. With the sync off
/// (`sync` false) each is held before it is sent, as every other delivery is.
pub fn with(acts: Outbox, pool: &PgPool, engines: &Arc<EngineSet>, sync: bool) -> Outbox {
    let _ = pool;
    let delivery = Arc::new(Scanning {
        engines: engines.clone(),
        sync,
    });
    KINDS.iter().fold(acts, |acts, kind| {
        acts.deliver(kind, plex::SCAN, delivery.clone())
    })
}

#[async_trait]
impl Deliver for Scanning {
    fn plan(&self, _act: &Act) -> Plan {
        PLAN
    }

    /// Held back: the sync off, no such server, or its `scan` read-only.
    fn held(&self, act: &Act) -> Option<Held> {
        if !self.sync {
            return Some(Held::new(SYNC_IS_OFF, NO_SYNC));
        }
        let words = words_of(Some(&act.kind));
        if self.server(act).is_none() {
            return Some(Held::new(words.unavailable, UNAVAILABLE));
        }
        (!self.engines.access.allows(&act.integration, plex::SCAN))
            .then(|| Held::new(words.needs_write, ACCESS))
    }

    fn area(&self, _act: &Act) -> Area {
        Area::Acquire
    }

    // Plex's answer, or a read, settles a scan: no person says it was done.
    fn accepts_manual_confirmation(&self, _act: &Act) -> bool {
        false
    }

    // A person may settle one as not sent (an act a restore left unknown, which no read
    // follows): the read-back goes on, and a Scan again may ask again.
    fn accepts_manual_failure(&self, _act: &Act) -> bool {
        true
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
        // The folder as Plex sees it; none (null) for a destination with no Plex folder: the
        // whole section.
        let Some(section) = act.request["section"].as_str() else {
            return no(plex::OUTSIDE, REFUSED);
        };
        let folder = match &act.request["folder"] {
            Value::String(folder) => Some(folder.as_str()),
            Value::Null => None,
            _ => return no(plex::OUTSIDE, REFUSED),
        };
        let Some(server) = self.server(act) else {
            return no(words_of(Some(&act.kind)).unavailable, UNAVAILABLE);
        };
        match server.scan(section, folder).await {
            Ok(()) => Delivered::Answered(json!({"section": section, "folder": folder})),
            Err(NotScanned::Refused(why)) => no(why, REFUSED),
            Err(NotScanned::Failed(e)) => no(&e.to_string(), UNAVAILABLE),
        }
    }

    async fn confirm(&self, _act: &Act) -> Result<Confirmation, String> {
        Ok(Confirmation::Done(Value::Null))
    }

    fn words(&self, act: &Act) -> Map<String, Value> {
        let mut words = Map::new();
        for key in ["import", "folder", "title", "library"] {
            if let Some(v) = act.request.get(key) {
                words.insert(key.to_string(), v.clone());
            }
        }
        words
    }

    fn not_done(&self, _act: &Act) -> String {
        "Not scanned".to_string()
    }

    /// Each change of a scan brings its import's next look forward.
    async fn changed(&self, tx: &mut JournalTx, act: &Act) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE native_imports SET next_look_at = NULL WHERE id = $1")
            .bind(act.request["import"].as_i64().unwrap_or(-1))
            .execute(tx.conn())
            .await
            .map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 10 s, every 30 s to 10 minutes, every 5 minutes to 2 hours, then hourly.
    #[test]
    fn the_read_back_reads_at_10_s_then_every_30_s_then_every_5_minutes_then_hourly() {
        assert_eq!(next_read(0), 10);
        assert_eq!(next_read(4), 6);
        assert_eq!(next_read(10), 30);
        assert_eq!(next_read(599), 30);
        assert_eq!(next_read(600), 300);
        assert_eq!(next_read(7199), 300);
        assert_eq!(next_read(7200), 3600);
        assert!(!over(7199));
        assert!(over(7200));
    }

    /// At the start, after 10 minutes and after an hour: three rounds at most.
    #[test]
    fn the_pass_asks_three_scans_at_most() {
        assert!(scan_due(0, 0));
        assert!(!scan_due(1, 599));
        assert!(scan_due(1, 600));
        assert!(!scan_due(2, 3599));
        assert!(scan_due(2, 3600));
        assert!(!scan_due(3, 100_000));
    }

    #[test]
    fn each_server_says_its_own_name() {
        assert_eq!(words_of(Some("plex")).missing, "Not in Plex");
        assert_eq!(words_of(Some("jellyfin")).shown, "In Jellyfin");
        assert_eq!(
            words_of(Some("emby")).needs_write,
            "Needs write access to Emby"
        );
        assert_eq!(words_of(None).unavailable, "Media server unavailable");
        for kind in KINDS {
            assert_ne!(words_of(Some(kind)), words_of(None), "{kind}");
        }
    }

    #[test]
    fn plex_s_edition_is_the_cut_s_label_or_none_for_none() {
        assert!(same_edition(None, None));
        assert!(same_edition(None, Some(" ")));
        assert!(same_edition(Some("Director's Cut"), Some("director's cut")));
        assert!(!same_edition(Some("Director's Cut"), None));
        assert!(!same_edition(None, Some("Extended")));
        assert!(!same_edition(Some("Director's Cut"), Some("Extended")));
    }
}
