//! The passes that collect plays, and the one way a play is written.
//!
//! Three sources tell of plays, and each play is one row whoever told of it:
//!
//! - **Sessions** ([`live_pass`]): each media server's sessions (Plex, Jellyfin, Emby, through
//!   the one port), read every few seconds while something plays and every minute while nothing
//!   does. A play is one item in one session. It starts at the reading that first shows the
//!   item in its session. It ends at the last reading that saw it: the session is gone or shows
//!   another item (the next episode, the next track). A session's id names its play while that
//!   play is open: the same id read after the play ended starts another. Sessions are the only
//!   source of how a new play is delivered (direct play, direct stream or transcode, the
//!   resolutions and bitrates). Every server has them: the statistics hold for any server
//!   without its history or Tautulli.
//! - **The media server's history** ([`server_history_pass`]), for a server that keeps one
//!   ([`MediaServer::keeps_history`]): what it marked as played, with who and on which device,
//!   newest first. The whole history at the first pass, every day and when its ids start again,
//!   else the entries newer than the newest stored. A media server is the server its machine
//!   identifier names: another one behind its address is another server ([`confirm_server`], at
//!   each pass of its history and once a minute as its sessions are read).
//! - **Tautulli** ([`tautulli_pass`]), when one is configured: years of plays with durations,
//!   devices and delivery on the Plex server. All of it at the first pass and every day, the
//!   newest days on every other pass. Its rows are its own, whichever media server is configured.
//!
//! [`absorb`] writes what a source says: onto the stored play the source's own id names when it
//! is the same play (`model::same_play`: a reinstalled or rebuilt source numbers its rows again),
//! else onto the play a retired name of its server holds for the same entry of the server's
//! history, which comes back (`store::retired_twin`), else onto the stored play it is another
//! reading of (`model::closeness`), merged so that the richer record wins field by field
//! (`model::merge`), else, for an entry of the Plex server's history, onto the play Tautulli alone
//! told of while no Plex server was configured, which moves to the server
//! (`store::tautulli_alone`), else as a new play. One writer at a time, so two sources telling of
//! one play at once still make one row. Each record is written under a savepoint: a record the
//! database refuses is skipped and counted by the histories' passes.
//!
//! [`housekeeping`] links plays to the catalog titles the catalog has learned since, ends the open
//! plays of media servers no longer read, forgets addresses unless the setting keeps them, and
//! forgets plays older than the setting keeps.
//!
//! Each pass is a job of the runtime with the sync (`lifecycle::jobs`): a media server's
//! sessions ([`SessionsJob`], `<server>:sessions`), its history ([`ServerHistoryJob`],
//! `<server>:plays`) and Tautulli's plays ([`TautulliJob`], `<tautulli>:plays`). The housekeeping
//! follows each history pass. With no history to read it has a schedule of its own
//! ([`TidyJob`], `plays:tidy`).

use super::model::{
    DIRECT_PLAY, Follower, HISTORY_EVERY, HISTORY_EVERY_DEFAULT, KEEP_ADDRESSES, KEEP_FOR,
    PlayRecord, Reading, closeness, from_history_play, from_server_play, from_session, merge,
    same_play, tautulli_apart,
};
use super::store;
use crate::catalog::store as catalog_store;
use crate::core::db::refused;
use crate::core::journal::Journal;
use crate::core::markers;
use crate::core::runtime::{Cx, Done, Failed, Handler};
use crate::core::units;
use crate::engines::service::{EngineSet, PassOk};
use crate::engines::{ItemMedia, MediaServer, PlayHistory, ServerPlay};
use crate::lifecycle::claims;
use crate::lifecycle::sync::{Last, Run as PassRun, end_run};
use crate::settings::Settings;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::{Connection, PgConnection, PgPool};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// The pass names, in jobs, metrics and the journal.
pub const SESSIONS: &str = "sessions";
pub const HISTORY: &str = "plays";
/// The housekeeping's own pass, where no history pass runs it.
pub const TIDY: &str = "tidy";
/// How often the sessions are read while something plays, and while nothing does.
pub const BUSY: Duration = Duration::from_secs(10);
pub const IDLE: Duration = Duration::from_secs(60);
/// How often the readings of a server's sessions confirm which server answers, for a server that
/// keeps a history ([`confirm_server`]): at the first reading of a start, then once a minute.
pub const CONFIRM_EVERY: Duration = Duration::from_secs(60);
/// Since when a server that keeps no history is followed, and when it was last read ([`Followed`]).
pub const FOLLOWED: &str = "sessions.followed";
/// How often that is noted, and the days without a reading after which it starts over.
const NOTE_EVERY: Duration = Duration::from_secs(3600);
const FOLLOWED_GAP: i64 = 7;
/// Entries of the media server's history asked for at once, and the most pages one pass reads.
pub const SERVER_PAGE: u32 = 500;
pub const SERVER_PAGES_MAX: u32 = 400;
/// Plays asked of Tautulli at once, and the most pages one pass reads.
pub const TAUTULLI_PAGE: u32 = 1000;
pub const TAUTULLI_PAGES_MAX: u32 = 500;
/// How long a read of everything a history holds (Tautulli's, a media server's) stands before
/// the next one.
pub const WHOLE_READ_EVERY: Duration = Duration::from_secs(24 * 3600);
/// Days an ordinary Tautulli pass reads again before the newest play it told of.
const OVERLAP_DAYS: i64 = 2;

/// What the plays passes need.
#[derive(Clone)]
pub struct PlaysDeps {
    pub pool: PgPool,
    pub journal: Journal,
    pub engines: Arc<EngineSet>,
    pub settings: Arc<Settings>,
    /// One writer at a time: what one source writes is matched against what the others wrote.
    pub writer: Arc<tokio::sync::Mutex<()>>,
}

impl PlaysDeps {
    pub fn new(
        pool: PgPool,
        journal: Journal,
        engines: Arc<EngineSet>,
        settings: Arc<Settings>,
    ) -> PlaysDeps {
        PlaysDeps {
            pool,
            journal,
            engines,
            settings,
            writer: Arc::new(tokio::sync::Mutex::new(())),
        }
    }
}

/// Whether the players' addresses are kept: on by default, for the owner's statistics. Off,
/// only home network or outside is kept.
pub fn keep_addresses(settings: &Settings) -> bool {
    settings.value(KEEP_ADDRESSES).as_bool().unwrap_or(true)
}

/// How many days plays are kept. `None`: forever, the default.
pub fn keep_days(settings: &Settings) -> Option<i64> {
    settings
        .value(KEEP_FOR)
        .as_str()
        .and_then(|v| v.parse::<i64>().ok())
        .filter(|d| *d > 0)
}

/// How often the histories are read.
pub fn history_every(settings: &Settings) -> Duration {
    Duration::from_secs(
        settings
            .value(HISTORY_EVERY)
            .as_u64()
            .unwrap_or(HISTORY_EVERY_DEFAULT)
            .clamp(300, 86_400),
    )
}

/// How one record was written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Written {
    /// A new play.
    New(i64),
    /// Merged onto a stored play, which changed.
    Changed(i64),
    /// The stored play said all of it already.
    Same(i64),
}

impl Written {
    pub fn id(self) -> i64 {
        match self {
            Written::New(id) | Written::Changed(id) | Written::Same(id) => id,
        }
    }
}

/// Where a record of the Plex server's history also looks for its play: among the plays Tautulli
/// alone told of while no Plex server was configured, stored under the id of the Tautulli
/// integration that reads the server (`tautulli`; their keys are the server's), from when the
/// server's id began to stand for the server it stands for now (`since`) on.
#[derive(Debug, Clone, Copy)]
pub struct Alone<'a> {
    pub tautulli: &'a str,
    pub since: Option<DateTime<Utc>>,
}

/// Write one record a source told of: onto the stored play its source's id names when that play
/// is the record's (the same item and person at a near time), else onto the play a retired name
/// of its server holds for the same entry of the server's history, which comes back
/// ([`store::retired_twin`]), else onto the closest stored play it is another reading of, else,
/// for an entry of the Plex server's history (`alone`), onto the play Tautulli alone told of
/// that is the record's and nearest in time, which moves to the server
/// ([`store::tautulli_alone`]), else as a new play. A source reinstalled, restored or rebuilt
/// numbers its rows again: its id then names another play, which it never overwrites.
pub async fn absorb(
    conn: &mut PgConnection,
    record: PlayRecord,
    alone: Option<Alone<'_>>,
) -> Result<Written, sqlx::Error> {
    let named = store::by_source(conn, &record).await?;
    let mut stored = named.into_iter().find(|p| same_play(&p.record, &record));
    if stored.is_none() {
        stored = store::retired_twin(conn, &record).await?;
    }
    if stored.is_none() {
        stored = store::candidates(conn, &record)
            .await?
            .into_iter()
            .filter_map(|c| closeness(&c.record, &record).map(|d| (d, c)))
            .min_by_key(|(d, c)| (*d, c.id))
            .map(|(_, c)| c);
    }
    let mut moves = false;
    if stored.is_none()
        && record.history_id.is_some()
        && let Some(alone) = alone
    {
        stored = store::tautulli_alone(conn, alone.tautulli, &record, alone.since)
            .await?
            .into_iter()
            .filter_map(|p| tautulli_apart(&p.record, &record).map(|d| (d, p)))
            .min_by_key(|(d, p)| (*d, p.id))
            .map(|(_, p)| p);
        moves = stored.is_some();
    }
    let Some(stored) = stored else {
        return Ok(Written::New(store::insert(conn, &record).await?));
    };
    let mut merged = merge(&stored.record, &record);
    if moves {
        merged.server = record.server.clone();
    }
    if merged == stored.record {
        return Ok(Written::Same(stored.id));
    }
    store::update(conn, stored.id, &merged).await?;
    Ok(Written::Changed(stored.id))
}

/// What writing a batch did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Absorbed {
    pub new: usize,
    pub changed: usize,
    /// Records the database refused, each rolled back alone.
    pub skipped: usize,
    /// The newest entry of a server's history that is stored.
    pub newest_entry: Option<i64>,
}

/// What a record the database refuses does to its batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refused {
    /// It is skipped and counted: a history's pass.
    Skip,
    /// It fails the batch: a reading of the sessions, which is read again soon and keeps its
    /// plays followed meanwhile.
    Fail,
}

/// The media server whose items a play's keys are: the play's own server, except for a play
/// Tautulli told of while no Plex server was configured. Its server is Tautulli's id. Its keys
/// are those of the Plex server Tautulli reads, once one is configured.
fn items_server(deps: &PlaysDeps, server: &str) -> String {
    match (&deps.engines.play_history, deps.engines.plex_server()) {
        (Some(history), Some(plex)) if history.id() == server => plex.id().to_string(),
        _ => server.to_string(),
    }
}

/// A play only Tautulli told of: no entry of the server's history, no session names it.
fn told_alone(r: &PlayRecord) -> bool {
    r.history_id.is_none() && r.session_id.is_none()
}

/// When each media server's id began to stand for the server it stands for now, by the id.
async fn fences(deps: &PlaysDeps) -> Result<HashMap<String, DateTime<Utc>>, sqlx::Error> {
    Ok(store::fences(&deps.pool).await?.into_iter().collect())
}

/// A record to write, with its last reading where a reading of the sessions saw it.
type Seen = (PlayRecord, Option<DateTime<Utc>>);

/// Records made ready to store: without control characters, linked to the catalog titles of
/// their items (each item by its server and its key: two servers can hold one key; a play
/// Tautulli alone told of from before its server's id stood for the server it stands for now is
/// not: its key was another server's), without addresses unless the setting keeps them, and none
/// older than plays are kept. Each with its last reading, for a session's.
async fn prepare(deps: &PlaysDeps, records: Vec<Seen>) -> Result<Vec<Seen>, sqlx::Error> {
    let records: Vec<Seen> = records
        .into_iter()
        .map(|(r, seen)| (r.cleaned(), seen))
        .collect();
    let items: Vec<(String, String)> = records
        .iter()
        .filter(|(r, _)| r.title_id.is_none())
        .filter_map(|(r, _)| Some((items_server(deps, &r.server), r.item_key()?.to_string())))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let titles: HashMap<(String, String), i64> =
        catalog_store::server_items_titles(&deps.pool, &items)
            .await?
            .into_iter()
            .map(|(server, key, title)| ((server, key), title))
            .collect();
    let fences = fences(deps).await?;
    let keep = keep_addresses(&deps.settings);
    let cutoff = keep_days(&deps.settings).map(|d| Utc::now() - chrono::Duration::days(d));
    Ok(records
        .into_iter()
        .filter(|(r, _)| cutoff.is_none_or(|c| r.started_at >= c))
        .map(|(mut r, seen)| {
            if r.title_id.is_none() {
                let server = items_server(deps, &r.server);
                let fenced = fences
                    .get(&server)
                    .is_some_and(|since| told_alone(&r) && r.started_at < *since);
                if !fenced {
                    r.title_id = r
                        .item_key()
                        .and_then(|k| titles.get(&(server, k.to_string())).copied());
                }
            }
            (if keep { r } else { r.without_addresses() }, seen)
        })
        .collect())
}

/// Write a batch of records, in one transaction, one writer at a time. Each record is written
/// under a savepoint: one the database refuses is skipped and counted, and the rest is written.
pub async fn absorb_all(
    deps: &PlaysDeps,
    records: Vec<PlayRecord>,
) -> Result<Absorbed, sqlx::Error> {
    let records = records.into_iter().map(|r| (r, None)).collect();
    write_all(deps, records, Refused::Skip).await
}

/// Write a batch of records, each with its last reading where a session's reading saw it, in
/// one transaction, one writer at a time, each record under a savepoint.
async fn write_all(
    deps: &PlaysDeps,
    records: Vec<Seen>,
    refusal: Refused,
) -> Result<Absorbed, sqlx::Error> {
    let records = prepare(deps, records).await?;
    let mut out = Absorbed::default();
    if records.is_empty() {
        return Ok(out);
    }
    // The Plex server's entries also look among the plays Tautulli alone told of.
    let plex = deps.engines.plex_server().map(|s| s.id().to_string());
    let tautulli = deps.engines.play_history.as_ref().map(|h| h.id());
    let since = match &plex {
        Some(id) => fences(deps).await?.remove(id),
        None => None,
    };
    let _one = deps.writer.lock().await;
    let mut tx = deps.pool.begin().await?;
    for (r, seen) in records {
        let entry = r.history_id;
        let source = (r.history_id, r.tautulli_id);
        let alone = match (&plex, tautulli) {
            (Some(plex), Some(tautulli)) if *plex == r.server => Some(Alone { tautulli, since }),
            _ => None,
        };
        let mut point = (*tx).begin().await?;
        let written = async {
            let written = absorb(&mut point, r, alone).await?;
            if let Some(at) = seen {
                store::seen(&mut point, written.id(), at).await?;
            }
            Ok::<Written, sqlx::Error>(written)
        }
        .await;
        match written {
            Ok(written) => {
                point.commit().await?;
                match written {
                    Written::New(_) => out.new += 1,
                    Written::Changed(_) => out.changed += 1,
                    Written::Same(_) => {}
                }
                out.newest_entry = out.newest_entry.max(entry);
            }
            Err(e) if refusal == Refused::Skip && refused(&e) => {
                tracing::warn!(
                    history = ?source.0,
                    tautulli = ?source.1,
                    error = %e,
                    "a play the database refused is skipped"
                );
                point.rollback().await?;
                out.skipped += 1;
            }
            Err(e) => return Err(e),
        }
    }
    tx.commit().await?;
    Ok(out)
}

/// One reading of the sessions, written ([`read_sessions`], [`write_reading`]). Returns how many
/// play now.
pub async fn live_pass(
    deps: &PlaysDeps,
    server: &Arc<dyn MediaServer>,
    follower: &mut Follower,
    files: &mut Files,
) -> Result<usize, String> {
    let reading = read_sessions(server, follower, files).await?;
    write_reading(deps, reading).await
}

/// One reading of the sessions, before its write: each play that goes on with what it adds up to
/// so far, each play that ended with its end. The file of a play the server transcodes or sends
/// in another container is asked of the server once per play: the session describes what is
/// sent.
pub async fn read_sessions(
    server: &Arc<dyn MediaServer>,
    follower: &mut Follower,
    files: &mut Files,
) -> Result<Reading, String> {
    let sessions = server.sessions().await.map_err(|e| e.to_string())?;
    let now = Utc::now();
    let mut readings = Vec::new();
    for s in &sessions {
        let Some(mut r) = from_session(server.id(), s, now) else {
            continue;
        };
        r.server_kind = Some(server.kind().to_string());
        // Transcoded or sent in another container: the session describes what is sent. The
        // file's facts the session leaves out come from the item's record, each on its own.
        let changed = r.decision.as_deref().is_some_and(|d| d != DIRECT_PLAY);
        let unknown = r.source_resolution.is_none()
            || r.source_bitrate.is_none()
            || r.source_container.is_none()
            || (r.source_video_codec.is_none() && r.video_decision.is_some())
            || (r.source_audio_codec.is_none() && r.audio_decision.is_some());
        if changed
            && unknown
            && let (Some(session), Some(key)) = (r.session_id.clone(), r.rating_key.clone())
        {
            let play = (session, key);
            if !files.contains_key(&play) {
                let media = server.item_media(&play.1).await.ok().flatten();
                files.insert(play.clone(), media);
            }
            if let Some(Some(media)) = files.get(&play) {
                r.source_resolution = r
                    .source_resolution
                    .take()
                    .or_else(|| media.resolution.clone());
                r.source_bitrate = r.source_bitrate.or(media.bitrate);
                r.source_video_codec = r
                    .source_video_codec
                    .take()
                    .or_else(|| media.video_codec.clone());
                r.source_audio_codec = r
                    .source_audio_codec
                    .take()
                    .or_else(|| media.audio_codec.clone());
                r.source_audio_channels = r.source_audio_channels.or(media.audio_channels);
                r.source_container = r
                    .source_container
                    .take()
                    .or_else(|| media.container.clone());
            }
        }
        readings.push((r, s.state.clone()));
    }
    let reading = follower.observe(now, readings);
    // A file is kept while its play goes on.
    files.retain(|(session, key), _| {
        reading.open.iter().any(|r| {
            r.session_id.as_deref() == Some(session.as_str())
                && r.rating_key.as_deref() == Some(key.as_str())
        })
    });
    Ok(reading)
}

/// The file of each play its server transcodes or sends in another container, by the play's
/// session and item: asked of the server once per play.
pub type Files = HashMap<(String, String), Option<ItemMedia>>;

/// Write one reading of the sessions in one transaction: the plays that ended, then the plays
/// that go on. A session gone on to another item closes its first play before it opens the next:
/// the open-play index of 0020 holds one open play per session. Each play keeps its last reading:
/// this one for a play that goes on, its stop for one that ended. A write the database refuses
/// fails the reading: the sessions stay followed as they were. Returns how many play now.
pub async fn write_reading(deps: &PlaysDeps, reading: Reading) -> Result<usize, String> {
    let open = reading.open.len();
    let mut all: Vec<Seen> = reading
        .ended
        .into_iter()
        .map(|r| {
            let stop = r.stopped_at;
            (r, stop)
        })
        .collect();
    all.extend(reading.open.into_iter().map(|r| (r, Some(reading.at))));
    write_all(deps, all, Refused::Fail)
        .await
        .map_err(|e| e.to_string())?;
    Ok(open)
}

/// How far above the middle of its page's ids, or above the cursor, an entry's id may lie and
/// still be one the server gave in order. One further off is refused: it would hold the cursor
/// above every entry to come.
pub const FAR: i64 = 1_000_000;

/// The entries of a page whose ids lie near the others' (and the cursor's), and how many do not
/// ([`FAR`]).
fn near_ids(plays: Vec<ServerPlay>, cursor: Option<i64>) -> (Vec<ServerPlay>, usize) {
    let mut ids: Vec<i64> = plays.iter().map(|p| p.id).collect();
    ids.sort_unstable();
    let Some(&middle) = ids.get(ids.len() / 2) else {
        return (plays, 0);
    };
    let limit = cursor
        .map_or(i64::MAX, |c| c.saturating_add(FAR))
        .min(middle.saturating_add(FAR));
    let before = plays.len();
    let near: Vec<ServerPlay> = plays.into_iter().filter(|p| p.id <= limit).collect();
    let far = before - near.len();
    (near, far)
}

/// The server a media server's id stands for, where the server tells its machine identifier
/// (Plex). The first one seen is kept (the marker `plays.machine` of the id). Another one is
/// another server behind the id's address: the plays and the history's cursor of the one before
/// are retired as `retired:<id>:<its identifier>` (its open plays end at their last reading, no
/// other play changes), its whole read is due again, and a play Tautulli alone tells of from
/// before then is linked to no title by key: its key was the server's before. Plays retired under
/// the identifier now answering come back, with their cursor. An identifier out of its bounds
/// ([`machine_id`]) is none: nothing changes. The marker is read again under the writer's lock,
/// so two confirmations at once (a pass of the history, a reading of the sessions) rename once.
pub async fn confirm_server(deps: &PlaysDeps, server: &Arc<dyn MediaServer>) -> Result<(), String> {
    let identity = server
        .identity()
        .await
        .map_err(|e| format!("the server's identity could not be read: {e}"))?;
    let Some(machine) = machine_id(identity.machine_id) else {
        return Ok(());
    };
    let id = server.id();
    let db = |e: sqlx::Error| e.to_string();
    let before = machine_of(&deps.pool, id).await.map_err(db)?;
    if before.as_deref() == Some(machine.as_str()) {
        return Ok(());
    }
    let _one = deps.writer.lock().await;
    // Read again under the lock: another confirmation (a pass of the history, a reading of the
    // sessions) may have renamed while this one waited.
    let before = machine_of(&deps.pool, id).await.map_err(db)?;
    if before.as_deref() == Some(machine.as_str()) {
        return Ok(());
    }
    let mut tx = deps.pool.begin().await.map_err(db)?;
    let value = match &before {
        None => json!({ "id": machine }),
        Some(old) => {
            let retired = store::rename_server(&mut tx, id, &format!("retired:{id}:{old}"))
                .await
                .map_err(db)?;
            let back = store::rename_server(&mut tx, &format!("retired:{id}:{machine}"), id)
                .await
                .map_err(db)?;
            sqlx::query("DELETE FROM markers WHERE scope = $1 AND name = $2")
                .bind(id)
                .bind(WHOLE_AT)
                .execute(&mut *tx)
                .await
                .map_err(db)?;
            tracing::warn!(
                server = %id,
                retired,
                back,
                "another media server answers for this one: the plays of the one before are kept apart"
            );
            json!({ "id": machine, "since": Utc::now().to_rfc3339() })
        }
    };
    markers::put(&mut tx, id, store::MACHINE, &value)
        .await
        .map_err(db)?;
    tx.commit().await.map_err(db)
}

/// The machine identifier a media server's id stands for, as its marker keeps it.
async fn machine_of(pool: &PgPool, id: &str) -> Result<Option<String>, sqlx::Error> {
    Ok(markers::get(pool, id, store::MACHINE)
        .await?
        .as_ref()
        .and_then(|v| v.get("id"))
        .and_then(Value::as_str)
        .map(str::to_string))
}

/// A machine identifier as a server's retired name and its marker carry it: letters, digits and
/// `-`, 64 at most. Anything else (a NUL, a whole page) is no identifier.
fn machine_id(found: Option<String>) -> Option<String> {
    found.filter(|m| {
        (1..=64).contains(&m.len()) && m.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

/// The media server's history, with the names of its accounts and devices: the entries newer
/// than the newest stored, else the whole of it, at the first pass, once a day
/// ([`WHOLE_READ_EVERY`], the server's marker `history.whole_at`) and when the newest entry lies
/// below the cursor (a rebuilt database numbers its history again). A late entry (a new id, an
/// old time) sorts onto a page an ordinary read never reaches: the day's whole read finds it.
/// Pages are read on while the server sends full ones, whatever number of their entries can be
/// read. An entry that cannot (no id, time or title, an id far from the others'), and one the
/// database refuses, is skipped and counted. The cursor is the newest entry stored, never one
/// skipped. Another server behind the address is another server ([`confirm_server`]). The
/// names the server has for its accounts now are given to every play of theirs.
pub async fn server_history_pass(
    deps: &PlaysDeps,
    server: &Arc<dyn MediaServer>,
) -> Result<String, String> {
    let id = server.id();
    let source = format!("{id}:history");
    let db = |e: sqlx::Error| e.to_string();
    confirm_server(deps, server).await?;
    let cursor = store::cursor(&deps.pool, &source).await.map_err(db)?;
    let whole_at = claims::marked_at(&deps.pool, id, WHOLE_AT)
        .await
        .map_err(db)?;
    let mut whole = cursor.is_none() || whole_at.is_none_or(day_past);
    let accounts = server.accounts().await.map_err(|e| e.to_string())?;
    let devices = server.devices().await.map_err(|e| e.to_string())?;
    let names: HashMap<i64, String> = accounts
        .into_iter()
        .filter_map(|a| Some((a.id, a.name?)))
        .collect();
    let places: HashMap<i64, (Option<String>, Option<String>)> = devices
        .into_iter()
        .map(|d| (d.id, (d.name, d.platform)))
        .collect();
    let named: Vec<(i64, String)> = names.iter().map(|(k, v)| (*k, v.clone())).collect();
    store::rename(&deps.pool, id, &named).await.map_err(db)?;
    let mut newest: Option<i64> = None;
    let (mut read, mut new, mut skipped) = (0usize, 0usize, 0usize);
    for n in 0..SERVER_PAGES_MAX {
        let page = server
            .history(n * SERVER_PAGE, SERVER_PAGE)
            .await
            .map_err(|e| e.to_string())?;
        let received = page.received.max(page.plays.len());
        skipped += received - page.plays.len();
        let (plays, far) = near_ids(page.plays, cursor);
        skipped += far;
        // A rebuilt database numbers its history from 1 again: its newest entry lies below the
        // cursor, and only a whole read finds what it holds.
        if n == 0
            && !whole
            && let (Some(c), Some(top)) = (cursor, plays.iter().map(|p| p.id).max())
            && top < c
        {
            whole = true;
        }
        let size = plays.len();
        let fresh: Vec<PlayRecord> = plays
            .iter()
            .filter(|p| whole || cursor.is_none_or(|c| p.id > c))
            .map(|p| PlayRecord {
                server_kind: Some(server.kind().to_string()),
                ..from_server_play(id, p, &names, &places)
            })
            .collect();
        let reached = !whole && fresh.len() < size;
        read += fresh.len();
        let wrote = absorb_all(deps, fresh).await.map_err(db)?;
        new += wrote.new;
        skipped += wrote.skipped;
        newest = newest.max(wrote.newest_entry);
        if reached || received < SERVER_PAGE as usize {
            break;
        }
    }
    // Never past an entry stored. A whole read sets it again: the ids may have started again.
    let next = if whole { newest } else { cursor.max(newest) };
    if let Some(c) = next {
        store::set_cursor(&deps.pool, &source, c)
            .await
            .map_err(db)?;
    }
    // A whole read ended well: at the history's end, or after the most pages a pass reads (the
    // next would read the same pages).
    if whole {
        let mut conn = deps.pool.acquire().await.map_err(db)?;
        claims::mark(&mut conn, id, WHOLE_AT, Utc::now())
            .await
            .map_err(db)?;
    }
    let mut said = if read == 0 {
        "No new entries".to_string()
    } else {
        format!(
            "{}, {}",
            units::counted(read as i64, "entry", "entries"),
            units::counted(new as i64, "new play", "new plays")
        )
    };
    if skipped > 0 {
        said.push_str(&format!(", {} skipped", units::count(skipped as i64)));
    }
    Ok(said)
}

/// A whole read [`WHOLE_READ_EVERY`] ago or longer: the next is due.
fn day_past(at: DateTime<Utc>) -> bool {
    chrono::Duration::from_std(WHOLE_READ_EVERY).is_ok_and(|every| Utc::now() - at >= every)
}

/// Tautulli's plays: all of them with `whole`, else the days since the newest one it told of
/// that has begun (and two before). The owner as Tautulli names them is the media server's owner
/// account: Tautulli reads a Plex server, whether or not one is configured here. A row the
/// database refuses is skipped and counted (`skipped`).
pub async fn tautulli_pass(
    deps: &PlaysDeps,
    history: &Arc<dyn PlayHistory>,
    whole: bool,
) -> Result<PassOk, String> {
    let db = |e: sqlx::Error| e.to_string();
    let started = Instant::now();
    let info = history.status().await.map_err(|e| e.to_string())?;
    let took = started.elapsed();
    let users = history.users().await.map_err(|e| e.to_string())?;
    // Tautulli tells of a Plex server's plays. Without a Plex server they are Tautulli's own.
    // They link to the catalog through the Plex server once one is configured. A row stored
    // before is found by Tautulli's own id, whichever server it was stored with.
    let server = deps
        .engines
        .plex_server()
        .map(|s| s.id().to_string())
        .unwrap_or_else(|| history.id().to_string());
    let owner = users.iter().find(|u| u.admin).map(|u| u.id);
    let after = if whole {
        None
    } else {
        store::newest_tautulli(&deps.pool)
            .await
            .map_err(db)?
            .map(|t| (t - chrono::Duration::days(OVERLAP_DAYS)).date_naive())
    };
    let (mut read, mut new, mut skipped) = (0usize, 0usize, 0usize);
    for n in 0..TAUTULLI_PAGES_MAX {
        let page = history
            .plays(n * TAUTULLI_PAGE, TAUTULLI_PAGE, after)
            .await
            .map_err(|e| e.to_string())?;
        let size = page.plays.len();
        let records: Vec<PlayRecord> = page
            .plays
            .iter()
            .map(|p| from_history_play(&server, p, owner))
            .collect();
        read += size;
        let wrote = absorb_all(deps, records).await.map_err(db)?;
        new += wrote.new;
        skipped += wrote.skipped;
        if page.received < TAUTULLI_PAGE as usize {
            break;
        }
    }
    let kept = store::from_tautulli(&deps.pool).await.map_err(db)?;
    Ok(PassOk {
        took,
        version: info.version,
        counts: json!({
            "plays": kept,
            "read": read,
            "new": new,
            "skipped": skipped,
            "whole": whole,
        }),
    })
}

/// Link plays to the catalog titles the catalog has learned since they were written (a play
/// Tautulli alone told of from before its server's id stood for the server it stands for now
/// stays unlinked: its key was another server's), end the open plays of media servers no longer
/// read at their last reading, forget addresses unless the setting keeps them, and forget plays
/// older than the setting keeps.
pub async fn housekeeping(deps: &PlaysDeps) -> Result<(), sqlx::Error> {
    let unlinked = store::unlinked_items(&deps.pool).await?;
    if !unlinked.is_empty() {
        // Each item is asked of the server its keys are, and linked by the plays' own server.
        let asked: Vec<(String, String)> = unlinked
            .iter()
            .map(|(server, key)| (items_server(deps, server), key.clone()))
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        let titles: HashMap<(String, String), i64> =
            catalog_store::server_items_titles(&deps.pool, &asked)
                .await?
                .into_iter()
                .map(|(server, key, title)| ((server, key), title))
                .collect();
        let fences = fences(deps).await?;
        let found: Vec<store::Found> = unlinked
            .into_iter()
            .filter_map(|(server, key)| {
                let items = items_server(deps, &server);
                let title = *titles.get(&(items.clone(), key.clone()))?;
                Some((server, key, title, fences.get(&items).copied()))
            })
            .collect();
        store::link(&deps.pool, &found).await?;
    }
    let read: Vec<String> = deps
        .engines
        .media_servers
        .iter()
        .map(|s| s.id().to_string())
        .collect();
    store::close_unread(&deps.pool, &read).await?;
    if !keep_addresses(&deps.settings) {
        store::forget_addresses(&deps.pool).await?;
    }
    if let Some(days) = keep_days(&deps.settings) {
        store::forget_before(&deps.pool, Utc::now() - chrono::Duration::days(days)).await?;
    }
    Ok(())
}

/// The kinds of the plays jobs: their handlers in the runtime.
pub const SESSIONS_KIND: &str = "player.sessions";
pub const HISTORY_KIND: &str = "player.history";
pub const TAUTULLI_KIND: &str = "history.plays";
pub const TIDY_KIND: &str = "plays.tidy";

/// The key of the housekeeping's schedule, where no history pass runs it.
pub const TIDY_KEY: &str = "plays:tidy";

/// The marker of a history's last whole read, by its integration (Tautulli, a media server):
/// when it ended well.
pub const WHOLE_AT: &str = "history.whole_at";

/// The key of a media server's sessions schedule: `plex:sessions`.
pub fn sessions_key(server: &str) -> String {
    format!("{server}:{SESSIONS}")
}

/// The housekeeping has a schedule of its own when media servers are read, none of them keeps a
/// history and no Tautulli is configured (a Jellyfin or Emby server alone).
pub fn tidies_alone(engines: &EngineSet) -> bool {
    !engines.media_servers.is_empty()
        && !engines.media_servers.iter().any(|s| s.keeps_history())
        && engines.play_history.is_none()
}

/// Failed readings in a row that are tried again after [`BUSY`] while a play is open. Later
/// failures wait [`IDLE`]. So does any failure while nothing plays.
pub const BUSY_RETRIES: u32 = 6;

/// When the sessions are read again after `failures` failed readings in a row. While a play is
/// open it is soon: a short outage costs the play neither its time nor its end. Never later than
/// [`IDLE`], the schedule's interval.
pub fn retry_after(busy: bool, failures: u32) -> Duration {
    if busy && failures <= BUSY_RETRIES {
        BUSY
    } else {
        IDLE
    }
}

impl PlaysDeps {
    /// The media server a job reads.
    fn server(&self, id: &str) -> Result<Arc<dyn MediaServer>, Failed> {
        self.engines
            .media_servers
            .iter()
            .find(|s| s.id() == id)
            .cloned()
            .ok_or_else(|| Failed::from(format!("no media server `{id}` runs in this process")))
    }
}

/// What is known of a server that keeps no history: its plays since it was followed, as long as it was
/// read at least once a week.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Followed {
    pub since: DateTime<Utc>,
    pub read: DateTime<Utc>,
}

/// Since when a server's sessions are followed. `None`: they were never read.
pub async fn followed(pool: &PgPool, server: &str) -> Result<Option<Followed>, sqlx::Error> {
    Ok(markers::get(pool, server, FOLLOWED)
        .await?
        .and_then(|v| serde_json::from_value(v).ok()))
}

/// Note a reading of a server that keeps no history.
async fn note_followed(pool: &PgPool, server: &str) -> Result<(), sqlx::Error> {
    let read = Utc::now();
    let since = followed(pool, server)
        .await?
        .filter(|f| (read - f.read).num_days() < FOLLOWED_GAP)
        .map_or(read, |f| f.since);
    let mut conn = pool.acquire().await?;
    markers::put(
        &mut conn,
        server,
        FOLLOWED,
        &json!(Followed { since, read }),
    )
    .await
}

/// The housekeeping after a history pass. A failure is logged: the pass stands.
async fn tidy_after(deps: &PlaysDeps) {
    if let Err(e) = housekeeping(deps).await {
        tracing::warn!(error = %e, "the plays could not be tidied");
    }
}

/// One media server's sessions as they are followed from one run of its sessions job to the next
/// ([`SessionsJob`]).
#[derive(Clone)]
pub struct Following {
    /// The followed sessions may differ from the plays the table holds open: the next reading
    /// takes those up first. Set at a start. Set while a reading is written too: a run dropped
    /// then may have committed its write.
    doubt: bool,
    follower: Follower,
    /// The file of each play its server transcodes or sends in another container, asked once.
    files: Files,
    /// Failed readings in a row.
    failures: u32,
    /// When a reading last confirmed which server answers ([`CONFIRM_EVERY`]).
    confirmed: Option<Instant>,
    /// The machine the server's id stood for at the last reading (its marker `plays.machine`).
    machine: Option<Value>,
    /// When a reading of a server that keeps no history was last noted ([`NOTE_EVERY`]).
    noted: Option<Instant>,
}

impl Default for Following {
    fn default() -> Following {
        Following {
            doubt: true,
            follower: Follower::default(),
            files: Files::new(),
            failures: 0,
            confirmed: None,
            machine: None,
            noted: None,
        }
    }
}

impl Following {
    /// Something plays, as the sessions are followed.
    pub fn busy(&self) -> bool {
        self.follower.busy()
    }

    /// The followed sessions are in doubt, as a run dropped while its reading was written leaves
    /// them: the next reading takes up the plays the table holds open first.
    pub fn doubt(&mut self) {
        self.doubt = true;
    }

    /// One reading of a server's sessions, written ([`read_sessions`], [`write_reading`]). It
    /// works on a copy of the followed sessions. A reading or a write that fails leaves them as
    /// they were: the next reading ends a play at the last reading that saw it. For a server that
    /// keeps a history the reading first confirms which server answers, every [`CONFIRM_EVERY`]
    /// ([`confirm_server`]), and a confirmation that fails fails the reading. Where another server
    /// took the id since the last reading (at this reading or at a pass of its history), the plays
    /// the table held open were the one before's, now retired: the followed sessions are in doubt,
    /// and the sessions of the server now answering are its own. Returns how many play now.
    pub async fn read(
        &mut self,
        deps: &PlaysDeps,
        server: &Arc<dyn MediaServer>,
    ) -> Result<usize, String> {
        if server.keeps_history() {
            if self.confirmed.is_none_or(|t| t.elapsed() >= CONFIRM_EVERY) {
                confirm_server(deps, server).await?;
                self.confirmed = Some(Instant::now());
            }
            let machine = markers::get(&deps.pool, server.id(), store::MACHINE)
                .await
                .map_err(|e| format!("the server's machine could not be read: {e}"))?;
            if self.machine.is_some() && machine != self.machine {
                self.doubt = true;
            }
            self.machine = machine;
        }
        if self.doubt {
            let open = store::open_sessions(&deps.pool, server.id())
                .await
                .map_err(|e| format!("the open plays could not be read: {e}"))?;
            let mut taken = Follower::default();
            taken.resume(open);
            self.follower = taken;
            self.doubt = false;
        }
        let mut follower = self.follower.clone();
        let reading = read_sessions(server, &mut follower, &mut self.files).await?;
        self.doubt = true;
        let written = write_reading(deps, reading).await;
        self.doubt = false;
        let open = written?;
        self.follower = follower;
        if !server.keeps_history() && self.noted.is_none_or(|t| t.elapsed() >= NOTE_EVERY) {
            match note_followed(&deps.pool, server.id()).await {
                Ok(()) => self.noted = Some(Instant::now()),
                Err(e) => {
                    tracing::warn!(server = %server.id(), error = %e, "a reading could not be noted");
                }
            }
        }
        Ok(open)
    }
}

/// `player.sessions`: one reading of a media server's sessions ([`Following::read`]). The first
/// run of a start takes up the plays the table holds open: a session that still plays stays one
/// play, one that ended meanwhile ends at the last reading that saw it. A run that fails leaves
/// the followed sessions as they were. A run dropped while its reading is written leaves them in
/// doubt: the next run takes up the table first. While something plays the next run comes after
/// [`BUSY`], else after the schedule's interval, [`IDLE`]. A failed run while a play is open is
/// tried again after [`BUSY`], up to [`BUSY_RETRIES`] times in a row ([`retry_after`]). The job
/// writes no pass row and is no check of its server: a reading every few seconds would crowd out
/// the checks worth keeping.
pub struct SessionsJob {
    deps: PlaysDeps,
    servers: Mutex<HashMap<String, Arc<tokio::sync::Mutex<Following>>>>,
}

impl SessionsJob {
    pub fn new(deps: PlaysDeps) -> SessionsJob {
        SessionsJob {
            deps,
            servers: Mutex::new(HashMap::new()),
        }
    }

    fn following(&self, server: &str) -> Arc<tokio::sync::Mutex<Following>> {
        self.servers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(server.to_string())
            .or_default()
            .clone()
    }
}

#[async_trait]
impl Handler for SessionsJob {
    async fn run(&self, cx: Cx) -> Result<Done, Failed> {
        let key = cx.job.schedule.as_deref().unwrap_or_default();
        let id = key.strip_suffix(&format!(":{SESSIONS}")).unwrap_or(key);
        let server = self.deps.server(id)?;
        let following = self.following(id);
        let mut f = following.lock().await;
        let outcome = f.read(&self.deps, &server).await;
        match outcome {
            Ok(open) => {
                f.failures = 0;
                Ok(Done {
                    detail: match open {
                        0 => "Nothing playing".to_string(),
                        n => format!("{} playing", units::count(n as i64)),
                    },
                    again: f.busy().then_some(BUSY),
                    ..Done::default()
                })
            }
            Err(e) => {
                f.failures += 1;
                if f.failures == 1 {
                    tracing::warn!(server = %id, error = %e, "a reading of the sessions failed");
                }
                Err(Failed {
                    error: e,
                    again: Some(retry_after(f.busy(), f.failures)),
                    ..Failed::default()
                })
            }
        }
    }
}

/// `player.history`: a media server's history since the newest entry read
/// ([`server_history_pass`]), then the housekeeping. The source's cursor stays on its row
/// (`play_sources`). The pass row and the end of the job are one commit, through a journal fenced
/// by the run's lease.
pub struct ServerHistoryJob(pub PlaysDeps);

#[async_trait]
impl Handler for ServerHistoryJob {
    async fn run(&self, cx: Cx) -> Result<Done, Failed> {
        let deps = &self.0;
        let id = cx.job.integration.clone().unwrap_or_default();
        let server = deps.server(&id)?;
        let journal = deps.journal.fenced(Arc::new(cx.lease.clone()));
        let started = Instant::now();
        let outcome = server_history_pass(deps, &server).await;
        tidy_after(deps).await;
        let detail = outcome.as_ref().ok().cloned();
        let passed = outcome.map(|_| PassOk::new(started.elapsed(), json!({})));
        let run = PassRun {
            cx: &cx,
            journal: &journal,
            engine: &id,
            pass: HISTORY,
        };
        end_run(
            &deps.pool,
            &deps.engines,
            &run,
            started,
            passed,
            detail,
            Last::Nothing,
        )
        .await
        .1
    }
}

/// `history.plays`: Tautulli's plays ([`tautulli_pass`]): all of them when its marker
/// (`history.whole_at`) is [`WHOLE_READ_EVERY`] old or missing, else the newest days. Then the
/// housekeeping. The pass row, the marker of a whole read and the end of the job are one commit,
/// through a journal fenced by the run's lease.
pub struct TautulliJob(pub PlaysDeps);

#[async_trait]
impl Handler for TautulliJob {
    async fn run(&self, cx: Cx) -> Result<Done, Failed> {
        let deps = &self.0;
        let asked = cx.job.integration.clone().unwrap_or_default();
        let history = deps
            .engines
            .play_history
            .clone()
            .filter(|h| h.id() == asked)
            .ok_or_else(|| Failed::from(format!("no Tautulli `{asked}` runs in this process")))?;
        let id = history.id().to_string();
        let whole_at = claims::marked_at(&deps.pool, &id, WHOLE_AT)
            .await
            .map_err(|e| {
                Failed::from(format!(
                    "the marker of the whole read could not be read: {e}"
                ))
            })?;
        let whole = whole_at.is_none_or(day_past);
        let journal = deps.journal.fenced(Arc::new(cx.lease.clone()));
        let started = Instant::now();
        let outcome = tautulli_pass(deps, &history, whole).await;
        tidy_after(deps).await;
        let last = if whole {
            Last::Markers(vec![WHOLE_AT])
        } else {
            Last::Nothing
        };
        let run = PassRun {
            cx: &cx,
            journal: &journal,
            engine: &id,
            pass: HISTORY,
        };
        end_run(
            &deps.pool,
            &deps.engines,
            &run,
            started,
            outcome,
            None,
            last,
        )
        .await
        .1
    }
}

/// `plays.tidy`: the housekeeping on a schedule of its own, where no history pass runs it
/// ([`tidies_alone`]), as often as a history would be read.
pub struct TidyJob(pub PlaysDeps);

#[async_trait]
impl Handler for TidyJob {
    async fn run(&self, _cx: Cx) -> Result<Done, Failed> {
        match housekeeping(&self.0).await {
            Ok(()) => Ok(Done::from("Plays tidied")),
            Err(e) => {
                tracing::warn!(error = %e, "the plays could not be tidied");
                Err(Failed::from(e.to_string()))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_reading_is_tried_again_soon_while_something_plays() {
        assert_eq!(
            (
                retry_after(true, 1),
                retry_after(true, BUSY_RETRIES),
                retry_after(true, BUSY_RETRIES + 1),
                retry_after(false, 1)
            ),
            (BUSY, BUSY, IDLE, IDLE)
        );
    }
}
