//! Failed downloads of Native grabs (GitHub #12).
//!
//! - **The record.** The downloads pass gives each client's listing here ([`observe`]). A
//!   confirmed grab of a library that is Native now, whose download the listing shows as Failed, is
//!   noted at the first such read (`native_grabs.failed_seen_at`); a read that lists it in another
//!   status takes the note off. A read [`CONFIRM_MINUTES`] or more after the note records the
//!   failure, once for the grab however many reads follow (`failed_releases`), journaled as
//!   `download_failed` by the client's read. A client that cannot be read gives no listing: nothing
//!   is noted or recorded, and its grabs keep holding their scopes (`workflows::automatic`). A grab
//!   whose import placed its download is never recorded, whatever its client says of it later.
//! - **The release** is the grab's: its offer at its source (the indexer's guid), its torrent's
//!   info hash, the id of its job in the client, its name of the same protocol the last fallback
//!   ([`Failure::matches`]); an offer's protocol is its kept link's when the offer names none.
//! - **The refusal.** A release on its scope's failed list, not allowed again, is refused for that
//!   scope ([`refuse`]): in the interactive list and in the automatic search alike, as both search
//!   through `workflows::search::discover`. The first reason names the client.
//!   The title page formats the time from the failure record. Only the owner can confirm
//!   a grab despite a refusal. Each list covers a movie and its cut or one episode.
//!   Creating a grab from an accepted offer rechecks the list inside the journal transaction.
//! - **The hold.** A recorded failure no longer holds its scope (`grabs::store::named_of`).
//!   Activity shows the failure until a later import of that grab takes over the row.
//! - **The search again** (`workflows::recovery`): one automatic search of the scope a failure,
//!   while the scope is wanted; [`SEARCHES_PER_DAY`] a scope in a day at most, then the failure
//!   waits ([`SEARCH_CAPPED`]) and a press still searches. When a majority of a client's
//!   listed Native downloads fail together, hold their searches until a fresh read shows
//!   progress. A resumed job no longer needs its replacement.
//! - **Allow again** ([`allow`]) lifts the refusal, journaled. The record stays: no later read
//!   records the same grab again.
//! - **Given up.** A torrent without progress for the owner's hours counts as Failed here
//!   (`super::cleanup`): the same record, refusal and search again, with `stuck_hours`.
//! - **Refused for what it holds** ([`refused`]): a download whose import found a program, no
//!   video, an unreadable one, a disc image, an archive or a container its library does not accept,
//!   or a video far too short for the movie: another film of the same name.
//!   The same record, refusal and search again. The client calls the download healthy, so its state
//!   neither lifts the record nor counts it as trouble of the client.
//! - Connected libraries are their managers': nothing here reads a grab of a library that is not
//!   Native now, nor a download no grab names.

use crate::core::journal::{Journal, event};
use crate::engines::{ClientDownload, DownloadStatus};
use crate::import::examine::{ARCHIVE, CONTAINER, DISC, EXECUTABLE, NO_VIDEO, UNREADABLE};
use crate::import::matching::TOO_SHORT;
use chrono::{DateTime, Utc};
use serde_json::json;
use singularr_core::decision::{self, Kind, Reason};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};

use super::grabs::Part;
use super::native::Results;

/// How long a download stays Failed, from the first read that listed it so to a later one, before
/// its failure is recorded.
pub const CONFIRM_MINUTES: i32 = 5;
/// The automatic searches of one scope its failures start in a day.
pub const SEARCHES_PER_DAY: i64 = 3;
/// Why a failure starts no search: its scope had [`SEARCHES_PER_DAY`] in the last day.
pub const SEARCH_CAPPED: &str = "Failed three times today: search again by hand";
/// The channel a recorded failure wakes the searches again on.
pub const CHANNEL: &str = "failed_downloads";
/// The reason's code a refused release carries.
pub const CODE: &str = "failed_download";
/// The journal's kinds.
pub const RECORDED: &str = "download_failed";
pub const ALLOWED: &str = "failed_release_allowed";
/// The states of an import that placed its download: placed, in the media server, imported.
pub(crate) const IMPORT_DONE: [&str; 3] = ["placed", "in_server", "imported"];
/// Why an import refuses a download that is not the video its release named.
pub(crate) const FAKE: [&str; 3] = [EXECUTABLE, NO_VIDEO, UNREADABLE];
/// Why it refuses one that may be, in a form it cannot take. [`CONTAINER`] can name the container
/// after these words.
const FORM: [&str; 3] = [DISC, ARCHIVE, CONTAINER];
/// Why it refuses a movie that is another one, with both running times after it.
const OTHER: [&str; 1] = [TOO_SHORT];
/// Whether a grab an import refused for `why` is recorded here as a failed release: its refusal
/// is told once, as that.
pub(crate) fn takes_over(why: &str) -> bool {
    let said = why.split(':').next().unwrap_or(why);
    FAKE.contains(&said) || FORM.contains(&said) || OTHER.contains(&said)
}

/// How long after an import closed its refusal is still recorded: one older than Singularr's record
/// of them starts no search.
const REFUSED_DAYS: i32 = 2;

/// One recorded failure.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Failure {
    pub id: i64,
    pub act_id: i64,
    pub open_key: String,
    pub library_id: String,
    pub kind: String,
    pub tmdb_id: i64,
    pub title_id: Option<i64>,
    pub title: String,
    pub season: Option<i32>,
    pub episodes: Vec<i32>,
    pub edition: Option<String>,
    pub source: String,
    pub indexer_id: i64,
    pub indexer: String,
    pub release_key: String,
    pub info_hash: Option<String>,
    pub download_id: String,
    pub release: String,
    pub protocol: String,
    pub client: String,
    pub client_name: String,
    pub message: Option<String>,
    pub failed_at: DateTime<Utc>,
    pub search: String,
    pub search_reason: Option<String>,
    pub searched_at: Option<DateTime<Utc>>,
    pub allowed_at: Option<DateTime<Utc>>,
    pub allowed_by: Option<String>,
    /// The hours it went without progress, for one given up on (`super::cleanup`). None: its
    /// client called it failed.
    pub stuck_hours: Option<i32>,
    /// Its import refused it for what it holds, as `message` says.
    pub refused: bool,
}

const COLUMNS: &str = "id, act_id, open_key, library_id, kind, tmdb_id, title_id, title, season,
    episodes, edition, source, indexer_id, indexer, release_key, info_hash, download_id, release,
    protocol, client, client_name, message, failed_at, search, search_reason, searched_at,
    allowed_at, allowed_by, stuck_hours, refused";

/// An offer as a search found it, by what names its release.
pub struct Offered<'a> {
    pub source: &'a str,
    pub indexer: i64,
    pub key: &'a str,
    pub name: &'a str,
    pub protocol: Option<&'a str>,
    pub info_hash: Option<&'a str>,
}

impl Failure {
    /// A refusal names the download client, or what the download held. The display formats the
    /// timestamp separately.
    pub fn reason(&self) -> String {
        match (self.refused, self.stuck_hours) {
            (true, _) => self.message.clone().unwrap_or_else(|| NO_VIDEO.to_string()),
            (false, Some(_)) => format!("No progress in {}", self.client_name),
            (false, None) => format!("Failed in {}", self.client_name),
        }
    }

    /// The refusal a search gives its release.
    pub fn refusal(&self) -> Reason {
        Reason {
            kind: Kind::Source,
            code: CODE.to_string(),
            label: self.reason(),
            detail: None,
        }
    }

    /// Whether an offer is the release that failed: the same offer at the same source; else, when
    /// both name an info hash, the same hash; else the same name, of the same protocol. An offer
    /// whose protocol is not known is never the one that failed by its name alone.
    pub fn matches(&self, o: &Offered<'_>) -> bool {
        if o.source == self.source && o.indexer == self.indexer_id && o.key == self.release_key {
            return true;
        }
        // Older records of URL torrents have only the confirmed client ID.
        let hash = self.info_hash.as_deref().or_else(|| {
            let id = self.download_id.as_str();
            (self.protocol == "torrent"
                && id.len() == 40
                && id.bytes().all(|b| b.is_ascii_hexdigit()))
            .then_some(id)
        });
        if let (Some(a), Some(b)) = (o.info_hash, hash) {
            return a.eq_ignore_ascii_case(b);
        }
        o.protocol == Some(self.protocol.as_str()) && o.name.eq_ignore_ascii_case(&self.release)
    }
}

const CLIENT_TROUBLE: &str = "Search paused after several downloads failed in this client";

// Serialize a destination's outage changes with its automatic enqueue.
// Do not hold this lock over a search, journal acquisition or a client call.
async fn lock_destination(conn: &mut sqlx::PgConnection, client: &str) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,43))")
        .bind(client)
        .execute(conn)
        .await?;
    Ok(())
}

/// Record one automatic search atomically with its replacement grab. A
/// previously read batch cannot authorize a job now on hold. The chosen
/// protocol may route to another client, whose own status matters too.
pub async fn start_retry(
    conn: &mut sqlx::PgConnection,
    id: i64,
    destination: &str,
) -> Result<bool, sqlx::Error> {
    lock_destination(conn, destination).await?;
    let claimed = sqlx::query(
        "UPDATE failed_releases f
         SET search = 'started', searched_at = now(), search_reason = NULL, retry_at = NULL
         WHERE f.id = $1 AND f.search = 'due' AND f.allowed_at IS NULL
           AND (f.retry_at IS NULL OR f.retry_at <= now())
           AND NOT EXISTS (SELECT FROM failed_client_outages WHERE client IN (f.client, $2))
           AND NOT EXISTS (
               SELECT FROM native_imports i
               WHERE i.grab_act_id = f.act_id
                 AND (i.state = ANY($3) OR EXISTS (
                     SELECT FROM native_import_files n
                     WHERE n.import_id = i.id AND n.state = ANY($4))))",
    )
    .bind(id)
    .bind(destination)
    .bind(IMPORT_DONE.as_slice())
    .bind(crate::import::model::KEPT.as_slice())
    .execute(conn)
    .await?;
    Ok(claimed.rows_affected() == 1)
}

/// The leased download pass and a delayed worker use the same definition
/// of a failed job, including the torrent instance and client outage. Only
/// the download pass changes holds or records a client's recovery.
/// Count the first timestamp an unrecorded grab would bind in that pass.
/// Recorded failures always require their original timestamp.
const CLIENT_DECISIONS: &str = "WITH listing AS (
             SELECT * FROM unnest($2::text[], $3::bool[], $7::timestamptz[]) AS d(id, failed, added_at)
         ), eligible AS (
             SELECT g.act_id, d.id, d.failed
             FROM listing d
             JOIN native_grabs g ON g.client = $1 AND g.download_id = d.id
               AND (g.protocol = 'usenet' OR g.download_added_at IS NOT DISTINCT FROM d.added_at
                    OR (g.protocol = 'torrent' AND g.download_added_at IS NULL AND d.added_at IS NOT NULL
                        AND NOT EXISTS (SELECT FROM failed_releases f WHERE f.act_id = g.act_id)))
             JOIN acts a ON a.id = g.act_id
             JOIN defined_libraries l ON l.id = g.library_id
             WHERE a.state = 'confirmed' AND a.open_key IS NOT NULL
               AND NOT l.archived AND l.definition #>> '{choices,mode}' = 'native'
               AND NOT EXISTS (
                   SELECT FROM native_imports i
                   WHERE i.grab_act_id = g.act_id
                     AND (i.state = ANY($4) OR EXISTS (
                         SELECT FROM native_import_files n
                         WHERE n.import_id = i.id AND n.state = ANY($5))))
         ), counts AS (
             SELECT count(DISTINCT id) AS total,
                    count(DISTINCT id) FILTER (WHERE failed) AS errors FROM eligible
         ), status AS (
             SELECT (errors >= 2 AND errors * 2 > total)
                    OR (total = errors AND EXISTS (
                        SELECT FROM failed_client_outages WHERE client = $1
                    )) AS outage
             FROM counts
         ), decisions AS (
             SELECT f.id, f.download_id,
                    CASE WHEN f.allowed_at IS NOT NULL THEN 'Allowed again'
                         WHEN f.refused THEN NULL
                         WHEN NOT d.failed THEN 'Download resumed'
                         WHEN d.id IS NOT NULL AND g.act_id IS NULL THEN 'No longer eligible'
                    END AS stop,
                    s.outage AS hold
             FROM failed_releases f CROSS JOIN status s
             JOIN native_grabs own ON own.act_id = f.act_id
             LEFT JOIN listing d ON d.id = f.download_id
               AND (own.protocol = 'usenet' OR own.download_added_at IS NOT DISTINCT FROM d.added_at)
             LEFT JOIN eligible g ON g.act_id = f.act_id
             WHERE f.client = $1 AND (f.client_hold OR f.search = 'due')
               AND (d.id IS NOT NULL OR f.refused OR (s.outage AND f.search = 'due'))
         )";

pub(crate) enum RetryCheck {
    Failed,
    Stop(String),
    Unconfirmed,
}

/// A restart can start the failure loop before the next download pass.
/// Read the original job again without writing an unfenced observation.
pub(crate) async fn check_delayed(
    pool: &PgPool,
    client: &str,
    id: i64,
    downloads: &[ClientDownload],
    stuck_hours: Option<i32>,
) -> Result<RetryCheck, sqlx::Error> {
    let stuck = super::cleanup::stuck(pool, client, downloads, stuck_hours).await?;
    let mut ids = Vec::with_capacity(downloads.len());
    let mut failed = Vec::with_capacity(downloads.len());
    let mut added = Vec::with_capacity(downloads.len());
    for d in downloads {
        let key = d.download_id.trim().to_ascii_uppercase();
        failed.push(d.status == DownloadStatus::Failed || stuck.contains(&key));
        ids.push(key);
        added.push(d.added_at);
    }
    // Neither an absent job nor an ambiguous listing proves it still failed.
    let row: Option<(Option<String>, bool)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{CLIENT_DECISIONS}
         SELECT stop, hold FROM decisions d WHERE d.id = $6
           AND (EXISTS (SELECT FROM failed_releases f WHERE f.id = d.id AND f.refused)
                OR (SELECT count(*) FROM listing l WHERE l.id = d.download_id) = 1)"
    )))
    .bind(client)
    .bind(ids)
    .bind(failed)
    .bind(IMPORT_DONE.as_slice())
    .bind(crate::import::model::KEPT.as_slice())
    .bind(id)
    .bind(added)
    .fetch_optional(pool)
    .await?;
    Ok(match row {
        Some((Some(reason), _)) => RetryCheck::Stop(reason),
        Some((None, false)) => RetryCheck::Failed,
        _ => RetryCheck::Unconfirmed,
    })
}

/// Count distinct jobs in this listing, never the client's unrelated downloads.
/// A held row needs a later read of its own job. A missing job or a read
/// containing only errors gives no evidence that the client recovered.
async fn client_outage(
    conn: &mut sqlx::PgConnection,
    client: &str,
    ids: &[String],
    failed: &[bool],
    added: &[Option<DateTime<Utc>>],
) -> Result<bool, sqlx::Error> {
    // Most reads have neither a cluster of failures nor a hold to reconsider.
    if failed.iter().filter(|&&v| v).nth(1).is_none()
        && !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT FROM failed_releases
                            WHERE client = $1 AND (client_hold OR search = 'due'))
                 OR EXISTS (SELECT FROM failed_client_outages WHERE client = $1)",
        )
        .bind(client)
        .fetch_one(&mut *conn)
        .await?
    {
        return Ok(false);
    }
    lock_destination(conn, client).await?;
    let hold = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "{CLIENT_DECISIONS}, changed AS (
             UPDATE failed_releases f
             SET search = CASE WHEN d.stop IS NOT NULL THEN 'skipped'
                               WHEN d.hold THEN 'waiting' ELSE 'due' END,
                 search_reason = CASE WHEN d.stop IS NOT NULL THEN d.stop
                                      WHEN d.hold THEN $6
                                      WHEN f.retry_at > now() THEN 'Client recovered. Waiting for the scheduled retry.' END,
                 retry_at = CASE WHEN d.stop IS NULL THEN f.retry_at END,
                 client_hold = d.stop IS NULL AND d.hold
             FROM decisions d WHERE f.id = d.id
               AND (f.client_hold OR f.search = 'due')
               AND (d.stop IS NOT NULL OR f.client_hold <> d.hold)
         )
         SELECT outage FROM status"
    )))
    .bind(client)
    .bind(ids)
    .bind(failed)
    .bind(IMPORT_DONE.as_slice())
    .bind(crate::import::model::KEPT.as_slice())
    .bind(CLIENT_TROUBLE)
    .bind(added)
    .fetch_one(&mut *conn)
    .await?;
    if hold {
        sqlx::query(
            "INSERT INTO failed_client_outages (client) VALUES ($1) ON CONFLICT DO NOTHING",
        )
        .bind(client)
        .execute(&mut *conn)
        .await?;
    } else {
        sqlx::query("DELETE FROM failed_client_outages WHERE client = $1")
            .bind(client)
            .execute(&mut *conn)
            .await?;
    }
    Ok(hold)
}

/// One read of a download client by the downloads pass, its listing in hand: the failures it
/// recorded. A grab's download listed as Failed is noted on its first such read and recorded by a
/// read [`CONFIRM_MINUTES`] after it; one listed in another status is no longer noted. A torrent
/// without progress for `stuck_hours` counts as Failed (`super::cleanup`).
pub async fn observe(
    pool: &PgPool,
    journal: &Journal,
    client: &str,
    downloads: &[ClientDownload],
    stuck_hours: Option<i32>,
) -> Result<usize, sqlx::Error> {
    if downloads.is_empty() {
        return Ok(0);
    }
    let stuck = super::cleanup::stuck(pool, client, downloads, stuck_hours).await?;
    let mut seen = HashSet::new();
    let (mut ids, mut failed, mut states) = (Vec::new(), Vec::new(), Vec::new());
    let (mut added, mut hours) = (Vec::new(), Vec::new());
    for d in downloads {
        let id = d.download_id.trim().to_ascii_uppercase();
        if id.is_empty() || !seen.insert(id.clone()) {
            continue;
        }
        let given_up = stuck_hours.filter(|_| stuck.contains(&id));
        failed.push(d.status == DownloadStatus::Failed || given_up.is_some());
        states
            .push(given_up.map_or_else(|| d.state.trim().to_string(), super::cleanup::stuck_words));
        hours.push(given_up);
        ids.push(id);
        added.push(d.added_at);
    }
    // The listing is still in hand. The stored downloads are from the previous pass.
    // Commit the observations and any outage change together under the job lease.
    let mut tx = pool.begin().await?;
    // Bind the first timestamp before counting this listing, even if it arrived
    // late. Start the clock from this observation in that case. A recorded
    // failure keeps its original identity, including an unknown timestamp.
    sqlx::query(
        "UPDATE native_grabs g
         SET failed_seen_at = CASE WHEN d.failed THEN now() END,
             download_added_at = CASE WHEN g.protocol = 'torrent' THEN d.added_at
                                      ELSE g.download_added_at END
         FROM acts a, defined_libraries l, unnest($2::text[], $3::bool[], $4::timestamptz[]) AS d(id, failed, added_at)
         WHERE g.client = $1 AND g.download_id = d.id AND a.id = g.act_id AND l.id = g.library_id
           AND a.state = 'confirmed' AND NOT l.archived
           AND l.definition #>> '{choices,mode}' = 'native'
           AND (((g.protocol = 'usenet' OR g.download_added_at IS NOT DISTINCT FROM d.added_at)
                 AND (g.failed_seen_at IS NULL) = d.failed)
                OR (g.protocol = 'torrent' AND g.download_added_at IS NULL AND d.added_at IS NOT NULL))
           AND NOT EXISTS (SELECT 1 FROM failed_releases f WHERE f.act_id = g.act_id)",
    )
    .bind(client)
    .bind(&ids)
    .bind(&failed)
    .bind(&added)
    .execute(&mut *tx)
    .await?;
    let hold = client_outage(&mut tx, client, &ids, &failed, &added).await?;
    journal.check_fence(&mut tx).await?;
    tx.commit().await?;
    // Nothing listed as Failed: nothing to record, and the journal is not taken.
    if !failed.contains(&true) {
        return Ok(0);
    }
    // A grab whose import placed its download is never recorded, whatever its client says of it
    // later (`error`, `missingFiles` once its files were cleaned): the import stands placed, in
    // the media server or imported, or it placed a file it keeps (`import::model::KEPT`), as an
    // import examined again or closed beside a file it placed does.
    const ELIGIBLE: &str = "
         FROM native_grabs g
         JOIN acts a ON a.id = g.act_id
         JOIN defined_libraries l ON l.id = g.library_id
         JOIN unnest($2::text[], $3::bool[], $4::text[], $8::timestamptz[], $9::int[])
              AS d(id, failed, state, added_at, stuck_hours)
           ON d.id = g.download_id
          AND (g.protocol = 'usenet' OR g.download_added_at IS NOT DISTINCT FROM d.added_at)
         WHERE g.client = $1 AND d.failed AND a.state = 'confirmed' AND a.open_key IS NOT NULL
           AND NOT l.archived AND l.definition #>> '{choices,mode}' = 'native'
           AND g.failed_seen_at <= now() - make_interval(mins => $5)
           AND NOT EXISTS (SELECT FROM failed_releases f WHERE f.act_id = g.act_id)
           AND NOT EXISTS (
               SELECT 1 FROM native_imports i
               WHERE i.grab_act_id = g.act_id
                 AND (i.state = ANY($6)
                      OR EXISTS (SELECT 1 FROM native_import_files n
                                 WHERE n.import_id = i.id AND n.state = ANY($7))))";
    // The client can keep listing the same failed download for weeks.
    // Skip the journal on a quiet read. Recheck the same conditions at
    // insertion and keep the unique constraint for competing writers.
    let pending: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT EXISTS (SELECT 1 {ELIGIBLE})"
    )))
    .bind(client)
    .bind(&ids)
    .bind(&failed)
    .bind(&states)
    .bind(CONFIRM_MINUTES)
    .bind(IMPORT_DONE.as_slice())
    .bind(crate::import::model::KEPT.as_slice())
    .bind(&added)
    .bind(&hours)
    .fetch_one(pool)
    .await?;
    if !pending {
        return Ok(0);
    }
    let mut tx = journal.begin(pool).await?;
    let recorded: Vec<Failure> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "INSERT INTO failed_releases (act_id, open_key, library_id, kind, tmdb_id, title_id, title,
             season, episodes, edition, source, indexer_id, indexer, release_key, info_hash,
             download_id, release, protocol, client, client_name, message,
             search, search_reason, client_hold, stuck_hours)
         SELECT g.act_id, a.open_key, g.library_id, g.kind, g.tmdb_id, g.title_id, g.title,
             g.season, g.episodes, g.edition, g.source, g.indexer_id, g.indexer, g.release_key,
             coalesce(g.info_hash, CASE WHEN g.protocol = 'torrent'
                 AND g.download_id ~ '^[0-9A-F]{{40}}$' THEN g.download_id END),
             g.download_id, g.release, g.protocol, g.client,
             coalesce(nullif(a.request->>'client_name', ''), g.client), nullif(d.state, ''),
             CASE WHEN $10 THEN 'waiting' ELSE 'due' END,
             CASE WHEN $10 THEN $11 END, $10, d.stuck_hours
         {ELIGIBLE}
         ON CONFLICT (act_id) DO NOTHING
         RETURNING {COLUMNS}"
    )))
    .bind(client)
    .bind(&ids)
    .bind(&failed)
    .bind(&states)
    .bind(CONFIRM_MINUTES)
    .bind(IMPORT_DONE.as_slice())
    .bind(crate::import::model::KEPT.as_slice())
    .bind(&added)
    .bind(&hours)
    .bind(hold)
    .bind(CLIENT_TROUBLE)
    .fetch_all(tx.conn())
    .await?;
    for f in &recorded {
        tx.append_one(recorded_event(f, client)).await?;
    }
    if !recorded.is_empty() {
        sqlx::query("SELECT pg_notify($1, '')")
            .bind(CHANNEL)
            .execute(tx.conn())
            .await?;
    }
    tx.commit().await?;
    Ok(recorded.len())
}

/// The title a failure's events are about: the catalog's, else `movie-603`.
fn subject(f: &Failure) -> String {
    f.title_id
        .map_or_else(|| format!("{}-{}", f.kind, f.tmdb_id), |id| id.to_string())
}

fn recorded_event(f: &Failure, client: &str) -> crate::core::journal::NewEvent {
    event(
        RECORDED,
        "title",
        subject(f),
        &format!("sync:{client}"),
        json!({
            "failure": f.id,
            "act": f.act_id,
            "title_id": f.title_id,
            "title": f.title,
            "kind": f.kind,
            "tmdb_id": f.tmdb_id,
            "season": f.season,
            "episodes": f.episodes,
            "edition": f.edition,
            "library": f.library_id,
            "release": f.release,
            "indexer": f.indexer,
            "client": f.client,
            "client_name": f.client_name,
            "download_id": f.download_id,
            "message": f.message,
            "stuck_hours": f.stuck_hours,
            "refused": f.refused,
        }),
    )
}

/// The downloads of one client their imports refused for what they hold, each recorded once: how
/// many. An import that placed a file, or whose library decided against the file, is none of them.
pub async fn refused(pool: &PgPool, journal: &Journal, client: &str) -> Result<usize, sqlx::Error> {
    const FOUND: &str = "
         FROM native_imports i
         JOIN native_grabs g ON g.act_id = i.grab_act_id
         JOIN acts a ON a.id = g.act_id
         JOIN defined_libraries l ON l.id = g.library_id
         CROSS JOIN LATERAL (SELECT EXISTS (
             SELECT FROM failed_client_outages o WHERE o.client = g.client) AS yes) held
         WHERE g.client = $1 AND i.state = 'refused'
           AND i.closed_at > now() - make_interval(days => $2)
           AND split_part(i.closed_why, ':', 1) = ANY($3)
           AND g.download_id IS NOT NULL
           AND a.state = 'confirmed' AND a.open_key IS NOT NULL
           AND NOT l.archived AND l.definition #>> '{choices,mode}' = 'native'
           AND NOT EXISTS (SELECT FROM failed_releases f WHERE f.act_id = g.act_id)
           AND NOT EXISTS (SELECT FROM native_import_files n
                           WHERE n.import_id = i.id AND n.state = ANY($4))";
    let reasons: Vec<&str> = FAKE.iter().chain(&FORM).chain(&OTHER).copied().collect();
    let pending: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT EXISTS (SELECT 1 {FOUND})"
    )))
    .bind(client)
    .bind(REFUSED_DAYS)
    .bind(&reasons)
    .bind(crate::import::model::KEPT.as_slice())
    .fetch_one(pool)
    .await?;
    if !pending {
        return Ok(0);
    }
    let mut tx = journal.begin(pool).await?;
    let recorded: Vec<Failure> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "INSERT INTO failed_releases (act_id, open_key, library_id, kind, tmdb_id, title_id, title,
             season, episodes, edition, source, indexer_id, indexer, release_key, info_hash,
             download_id, release, protocol, client, client_name, message,
             search, search_reason, client_hold, refused)
         SELECT g.act_id, a.open_key, g.library_id, g.kind, g.tmdb_id, g.title_id, g.title,
             g.season, g.episodes, g.edition, g.source, g.indexer_id, g.indexer, g.release_key,
             coalesce(g.info_hash, CASE WHEN g.protocol = 'torrent'
                 AND g.download_id ~ '^[0-9A-F]{{40}}$' THEN g.download_id END),
             g.download_id, g.release, g.protocol, g.client,
             coalesce(nullif(a.request->>'client_name', ''), g.client), i.closed_why,
             CASE WHEN held.yes THEN 'waiting' ELSE 'due' END,
             CASE WHEN held.yes THEN $5 END, held.yes, true
         {FOUND}
         ON CONFLICT (act_id) DO NOTHING
         RETURNING {COLUMNS}"
    )))
    .bind(client)
    .bind(REFUSED_DAYS)
    .bind(&reasons)
    .bind(crate::import::model::KEPT.as_slice())
    .bind(CLIENT_TROUBLE)
    .fetch_all(tx.conn())
    .await?;
    for f in &recorded {
        tx.append_one(recorded_event(f, client)).await?;
    }
    if !recorded.is_empty() {
        sqlx::query("SELECT pg_notify($1, '')")
            .bind(CHANNEL)
            .execute(tx.conn())
            .await?;
    }
    tx.commit().await?;
    Ok(recorded.len())
}

/// An offer by its source, its indexer and its key there.
type OfferKey = (String, i64, String);

/// What each offer's kept link names: its protocol, and a torrent's info hash. An offer of the
/// collected releases carries no link of its own when it is judged (its protocol is filled in
/// after this, by the grab's options), so its kept link is the only word on its protocol.
pub(super) async fn links(
    pool: &PgPool,
    results: &Results,
) -> Result<HashMap<OfferKey, (String, Option<String>)>, sqlx::Error> {
    let sources: Vec<&str> = results
        .offers
        .iter()
        .map(|f| f.connector.as_str())
        .collect();
    let indexers: Vec<i64> = results.offers.iter().map(|f| f.indexer).collect();
    let keys: Vec<&str> = results.offers.iter().map(|f| f.release.as_str()).collect();
    Ok(
        sqlx::query_as::<_, (String, i64, String, String, Option<String>)>(
            "SELECT l.source, l.indexer, l.item_key, l.protocol, l.info_hash
         FROM release_links l
         JOIN unnest($1::text[], $2::bigint[], $3::text[]) AS o(source, indexer, key)
           ON l.source = o.source AND l.indexer = o.indexer AND l.item_key = o.key",
        )
        .bind(&sources)
        .bind(&indexers)
        .bind(&keys)
        .fetch_all(pool)
        .await?
        .into_iter()
        .map(|(s, i, k, p, h)| ((s, i, k), (p, h)))
        .collect(),
    )
}

/// The release that failed for a scope, refused in a search of it: the reason first among its
/// reasons, and not accepted. The offers are ordered again (`decision::prefer`), so a refused one
/// goes after every release that can be taken. `part`: the scope; a failure of several episodes
/// is one of each.
pub async fn refuse(pool: &PgPool, results: &mut Results, part: &Part) -> Result<(), sqlx::Error> {
    if results.offers.is_empty() {
        return Ok(());
    }
    let mut failures = refusal_page(pool, part, None).await?;
    if failures.is_empty() {
        return Ok(());
    }
    let links = links(pool, results).await?;
    let mut refused = false;
    loop {
        for found in &mut results.offers {
            if found.candidate.reasons.iter().any(|r| r.code == CODE) {
                continue;
            }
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
            let Some(f) = failures.iter().find(|f| f.matches(&offered)) else {
                continue;
            };
            let c = &mut found.candidate;
            c.reasons.insert(0, f.refusal());
            c.accepted = false;
            refused = true;
        }
        if failures.len() < REFUSAL_PAGE
            || results
                .offers
                .iter()
                .all(|f| f.candidate.reasons.iter().any(|r| r.code == CODE))
        {
            break;
        }
        failures = refusal_page(pool, part, failures.last().map(|f| f.id)).await?;
    }
    if refused {
        results
            .offers
            .sort_by(|a, b| decision::prefer(&a.candidate, &b.candidate));
    }
    Ok(())
}

// The store ---------------------------------------------------------------------------------------

const REFUSAL_PAGE: usize = 200;

/// Check a saved selection on the same connection as its grab.
pub async fn refuses(
    conn: &mut sqlx::PgConnection,
    part: &Part,
    offered: &Offered<'_>,
) -> Result<bool, sqlx::Error> {
    let mut before = None;
    loop {
        let page = refusal_page(&mut *conn, part, before).await?;
        if page.iter().any(|f| f.matches(offered)) {
            return Ok(true);
        }
        if page.len() < REFUSAL_PAGE {
            return Ok(false);
        }
        before = page.last().map(|f| f.id);
    }
}

/// A page of active refusals in this scope, newest first. The title's
/// history window does not set the lifetime of a refusal.
async fn refusal_page<'e>(
    db: impl sqlx::PgExecutor<'e>,
    part: &Part,
    before: Option<i64>,
) -> Result<Vec<Failure>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM failed_releases f
         WHERE {} AND allowed_at IS NULL AND ($6::bigint IS NULL OR id < $6)
         ORDER BY id DESC LIMIT {REFUSAL_PAGE}",
        super::grabs::store::about("f", "f.open_key")
    )))
    .bind(part.open_key())
    .bind(&part.library)
    .bind(part.tmdb)
    .bind(part.season)
    .bind(&part.episodes)
    .bind(before)
    .fetch_all(db)
    .await
}

/// One title history page across libraries, newest first, plus whether
/// another entry exists. A later insert cannot change the next boundary.
pub async fn of_title(
    pool: &PgPool,
    kind: &str,
    tmdb: i64,
    before: Option<i64>,
) -> Result<(Vec<Failure>, bool), sqlx::Error> {
    const PAGE: usize = 200;
    let mut rows = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM failed_releases
         WHERE kind = $1 AND tmdb_id = $2 AND ($3::bigint IS NULL OR id < $3)
         ORDER BY id DESC LIMIT $4"
    )))
    .bind(kind)
    .bind(tmdb)
    .bind(before)
    .bind((PAGE + 1) as i64)
    .fetch_all(pool)
    .await?;
    let more = rows.len() > PAGE;
    rows.truncate(PAGE);
    Ok((rows, more))
}

/// The failures of these grabs.
pub async fn of_acts(pool: &PgPool, acts: &[i64]) -> Result<Vec<Failure>, sqlx::Error> {
    if acts.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM failed_releases WHERE act_id = ANY($1)"
    )))
    .bind(acts)
    .fetch_all(pool)
    .await
}

pub async fn one(pool: &PgPool, id: i64) -> Result<Option<Failure>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM failed_releases WHERE id = $1"
    )))
    .bind(id)
    .fetch_optional(pool)
    .await
}

/// Allow again: the refusal lifted by `actor`, journaled. One already allowed is as it was.
pub async fn allow(
    pool: &PgPool,
    journal: &Journal,
    id: i64,
    actor: &str,
) -> Result<Option<Failure>, sqlx::Error> {
    let mut tx = journal.begin(pool).await?;
    let allowed: Option<Failure> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "UPDATE failed_releases SET allowed_at = now(), allowed_by = $2,
             search = CASE WHEN search = 'due' OR client_hold THEN 'skipped' ELSE search END,
             search_reason = CASE WHEN search = 'due' OR client_hold THEN NULL ELSE search_reason END,
             client_hold = false, retry_at = NULL
         WHERE id = $1 AND allowed_at IS NULL
         RETURNING {COLUMNS}"
    )))
    .bind(id)
    .bind(actor)
    .fetch_optional(tx.conn())
    .await?;
    let Some(f) = allowed else {
        drop(tx);
        return one(pool, id).await;
    };
    tx.append_one(event(
        ALLOWED,
        "title",
        subject(&f),
        actor,
        json!({
            "failure": f.id,
            "act": f.act_id,
            "title_id": f.title_id,
            "title": f.title,
            "kind": f.kind,
            "tmdb_id": f.tmdb_id,
            "season": f.season,
            "episodes": f.episodes,
            "edition": f.edition,
            "library": f.library_id,
            "release": f.release,
            "client": f.client,
            "client_name": f.client_name,
        }),
    ))
    .await?;
    tx.commit().await?;
    Ok(Some(f))
}

const DUE: &str =
    "search = 'due' AND allowed_at IS NULL AND (retry_at IS NULL OR retry_at <= now())";

/// Recheck one member of a batch before any search work. A different
/// pass may already have postponed this failure.
pub async fn due_now(pool: &PgPool, id: i64) -> Result<Option<Failure>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM failed_releases WHERE id = $1 AND {DUE}"
    )))
    .bind(id)
    .fetch_optional(pool)
    .await
}

/// The failures whose search is due, oldest first.
pub async fn due(pool: &PgPool, limit: i64) -> Result<Vec<Failure>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM failed_releases WHERE {DUE} ORDER BY id LIMIT $1"
    )))
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// The search has not started. Delay twice, then leave a final reason.
/// Only one pass can advance a due row. A later Allow again takes priority.
/// Return whether another attempt is due, or None if the row moved on.
pub async fn interrupted(
    pool: &PgPool,
    id: i64,
    reason: &str,
) -> Result<Option<bool>, sqlx::Error> {
    sqlx::query_scalar(
        "UPDATE failed_releases
         SET interruptions = interruptions + 1,
             retry_at = CASE interruptions WHEN 0 THEN now() + interval '1 minute'
                                          WHEN 1 THEN now() + interval '5 minutes' END,
             search = CASE WHEN interruptions = 2 THEN 'skipped' ELSE 'due' END,
             search_reason = $2 || CASE interruptions
                 WHEN 0 THEN '. Retry scheduled after 1 minute.'
                 WHEN 1 THEN '. Retry scheduled after 5 minutes.'
                 ELSE '. Stopped after 3 attempts.' END
         WHERE id = $1 AND search = 'due' AND allowed_at IS NULL
           AND (retry_at IS NULL OR retry_at <= now())
         RETURNING search = 'due'",
    )
    .bind(id)
    .bind(reason.trim_end_matches('.'))
    .fetch_optional(pool)
    .await
}

/// The searches a scope's failures started in the last day.
pub async fn searches_today(pool: &PgPool, open_key: &str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT count(*) FROM failed_releases
         WHERE open_key = $1 AND search = 'started' AND searched_at > now() - interval '1 day'",
    )
    .bind(open_key)
    .fetch_one(pool)
    .await
}

/// A due failure's search as it came out: `started`, `waiting` or `skipped`, with why. Once.
pub async fn settle_search(
    pool: &PgPool,
    id: i64,
    search: &str,
    reason: Option<&str>,
) -> Result<bool, sqlx::Error> {
    let done = sqlx::query(
        "UPDATE failed_releases
         SET search = $2, search_reason = $3, retry_at = NULL,
             searched_at = CASE WHEN $2 = 'started' THEN now() END
         WHERE id = $1 AND search = 'due' AND allowed_at IS NULL
           AND (retry_at IS NULL OR retry_at <= now())",
    )
    .bind(id)
    .bind(search)
    .bind(reason)
    .execute(pool)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// The scope carried forward by a failed grab. A key's grant to one client
/// must not acquire the worker's reach, even on a later replacement.
#[derive(Clone)]
pub struct Retry {
    pub failure: i64,
    pub request: Option<i64>,
    pub only_client: Option<String>,
    /// Even an owner with several routes must recheck the client that failed.
    pub(crate) delayed_client: Option<String>,
    /// The act, including any later placement check, keeps the original key.
    pub key_actor: Option<String>,
}

pub async fn retry_of(pool: &PgPool, f: &Failure, worker: &str) -> Result<Retry, sqlx::Error> {
    let (request, actor, owner_retry, delayed): (Option<i64>, String, bool, bool) = sqlx::query_as(
        "SELECT g.intent_id, a.actor, (a.request->'owner_retry' = 'true'::jsonb) IS TRUE,
                f.retry_at IS NOT NULL
         FROM native_grabs g JOIN acts a ON a.id = g.act_id
         JOIN failed_releases f ON f.act_id = g.act_id WHERE g.act_id = $1",
    )
    .bind(f.act_id)
    .fetch_one(pool)
    .await?;
    // A worker act predating this marker cannot prove its owner's reach.
    let owner = if actor == worker {
        owner_retry
    } else {
        crate::core::auth::acts_as_owner(&actor)
    };
    Ok(Retry {
        failure: f.id,
        request,
        only_client: (!owner).then(|| f.client.clone()),
        delayed_client: delayed.then(|| f.client.clone()),
        key_actor: crate::core::auth::key_of_actor(&actor)
            .is_some()
            .then_some(actor),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAME: &str = "Fixture.Film.1999.1080p.WEB-DL.x265-GRP";
    const HASH: &str = "C12FE1C06BBA254A9DC9F519B335AA7C1367A88A";
    const OTHER_HASH: &str = "D23FE1C06BBA254A9DC9F519B335AA7C1367A88B";

    /// The failure of the offer `rel-1` at `feed-1`, named [`NAME`].
    fn failure(protocol: &str, info_hash: Option<&str>) -> Failure {
        Failure {
            id: 1,
            act_id: 7,
            open_key: "films/movie/603".into(),
            library_id: "films".into(),
            kind: "movie".into(),
            tmdb_id: 603,
            title_id: None,
            title: "Fixture Film".into(),
            season: None,
            episodes: Vec::new(),
            edition: None,
            source: "feed-1".into(),
            indexer_id: 1,
            indexer: "Fixture feed".into(),
            release_key: "rel-1".into(),
            info_hash: info_hash.map(str::to_string),
            download_id: "JOB-1".into(),
            release: NAME.into(),
            protocol: protocol.into(),
            client: "client".into(),
            client_name: "Client".into(),
            message: None,
            stuck_hours: None,
            failed_at: Utc::now(),
            search: "due".into(),
            search_reason: None,
            searched_at: None,
            allowed_at: None,
            allowed_by: None,
            refused: false,
        }
    }

    /// An offer at `feed-1`.
    fn offered<'a>(
        key: &'a str,
        name: &'a str,
        protocol: Option<&'a str>,
        info_hash: Option<&'a str>,
    ) -> Offered<'a> {
        Offered {
            source: "feed-1",
            indexer: 1,
            key,
            name,
            protocol,
            info_hash,
        }
    }

    #[test]
    fn the_same_offer_is_the_release_that_failed_whatever_it_names() {
        let usenet = failure("usenet", None);
        assert!(usenet.matches(&offered("rel-1", "Renamed", None, None)));
        assert!(usenet.matches(&offered("rel-1", NAME, Some("torrent"), Some(HASH))));
        let other_source = Offered {
            source: "feed-2",
            ..offered("rel-1", "Renamed", Some("usenet"), None)
        };
        assert!(!usenet.matches(&other_source));
    }

    #[test]
    fn when_both_name_an_info_hash_the_hashes_decide() {
        let torrent = failure("torrent", Some(HASH));
        assert!(!torrent.matches(&offered("rel-2", NAME, Some("torrent"), Some(OTHER_HASH))));
        let lower = HASH.to_ascii_lowercase();
        assert!(torrent.matches(&offered(
            "rel-2",
            "Renamed",
            Some("torrent"),
            Some(lower.as_str())
        )));
        // Without the offer's hash, its name of the same protocol.
        assert!(torrent.matches(&offered("rel-2", NAME, Some("torrent"), None)));
    }

    #[test]
    fn only_a_torrent_uses_its_job_id_as_a_missing_hash() {
        let renamed = offered("rel-2", "Renamed", Some("torrent"), Some(HASH));
        let mut old = failure("torrent", None);
        let same_name = offered("rel-2", NAME, Some("torrent"), Some(HASH));
        assert!(old.matches(&same_name));
        old.download_id = "Z".repeat(40);
        assert!(old.matches(&same_name));
        old.download_id = HASH.into();
        assert!(old.matches(&renamed));
        assert!(!old.matches(&offered("rel-2", NAME, Some("torrent"), Some(OTHER_HASH))));
        old.info_hash = Some(OTHER_HASH.into());
        assert!(!old.matches(&renamed));
        let mut job = failure("usenet", None);
        job.download_id = HASH.into();
        assert!(!job.matches(&renamed));
    }

    #[test]
    fn by_name_only_a_release_of_the_same_protocol_is_the_one_that_failed() {
        let usenet = failure("usenet", None);
        let upper = NAME.to_ascii_uppercase();
        assert!(usenet.matches(&offered("nzb-2", &upper, Some("usenet"), None)));
        assert!(!usenet.matches(&offered("rel-2", NAME, Some("torrent"), None)));
        // An offer whose protocol is not known is not refused by its name alone.
        assert!(!usenet.matches(&offered("rel-2", NAME, None, None)));
        assert!(!failure("torrent", None).matches(&offered("rel-2", NAME, None, None)));
        assert!(!usenet.matches(&offered("nzb-2", "Other.Name", Some("usenet"), None)));
    }
}
