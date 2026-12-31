//! Download cleanup (#671): a stuck download given up on, a failed or finished one taken out of its
//! client.
//!
//! - **Only a grab's own download.** A download is touched only while its client lists it as the
//!   grab recorded it: the id, the time it was added and the category. One another program added,
//!   moved or added again is not Singularr's.
//! - **Stuck.** The downloads pass counts the time a torrent's client tries and gains nothing
//!   ([`count_idle`]): not while it is paused or queued, nor while the client has no network, and
//!   two minutes at most for one read, so a client or a Singularr that was away makes nothing
//!   stuck. Less than half a percent of its size gained is nothing. Past the set hours the pass
//!   hands it to `acquire::failed` as failed: the release is refused, the title searched again.
//! - **Removed** ([`pass`]): a failed or stuck download once its search was settled, never while its
//!   client is in trouble (`failed_releases.client_hold`); a finished one once every grab it serves
//!   is in the library, and it seeded for the set days or to the set ratio, or its client stopped
//!   seeding it. Never while the library links to it ([`linked`]). One act each, `remove-download`, at most once a day, with a last look at the client
//!   before it goes out.
//! - **Refused for what it held** (`acquire::failed::refused`): one that held no playable video goes
//!   by the switch of the failed ones, a disc, an archive or another container by the same switch
//!   once it seeded as a finished one does; never once its import was opened again.
//! - Off by default, each by its own switch, and by the permission `remove-download`.

use crate::acquire::failed::{FAKE, IMPORT_DONE};
use crate::acquire::grabs::{ActCheck, KIND, failure_words};
use crate::core::journal::{Journal, JournalTx};
use crate::core::model::Area;
use crate::core::outbox::{
    ACCESS, Act, CONFIRMED, ConfirmBy, Confirmation, Deliver, Delivered, EnqueueError, Held, Hold,
    NewAct, Outbox, Plan, REFUSED, Resend, UNAVAILABLE,
};
use crate::engines::service::EngineSet;
use crate::engines::{ClientDownload, DownloadClient, DownloadStatus};
use crate::processing::sends::{NO_SYNC, SYNC_IS_OFF};
use crate::settings::Settings;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde_json::{Map, Value, json};
use singularr_sdk::kinds::Protocol;
use sqlx::PgPool;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

/// The action: a download taken out of its client with its files.
pub const REMOVE: &str = "remove-download";

pub const STUCK: &str = "integrations.downloads.giveUp";
pub const STUCK_HOURS: &str = "integrations.downloads.giveUpHours";
pub const FAILED: &str = "integrations.downloads.removeFailed";
pub const FINISHED: &str = "integrations.downloads.removeFinished";
pub const SEED_DAYS: &str = "integrations.downloads.seedDays";
pub const SEED_RATIO: &str = "integrations.downloads.seedRatio";

pub const STUCK_HOURS_DEFAULT: i64 = 12;
pub const SEED_DAYS_DEFAULT: i64 = 7;

/// What one read adds to a download's idle time at most: a read is due every 30 seconds.
const READ_SECONDS: i32 = 120;
/// The downloads one pass takes out of one client at most.
const PER_PASS: i64 = 20;
/// How long an import placed but not seen in the media server keeps its download.
const UNSEEN_HOURS: i32 = 24;

/// The rules as saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rules {
    /// The hours without progress a torrent is given up after. None: never.
    pub stuck_hours: Option<i32>,
    pub failed: bool,
    pub finished: bool,
    pub seed_days: i32,
    /// None: the days alone count.
    pub seed_ratio: Option<i32>,
}

impl Rules {
    pub fn of(settings: &Settings) -> Rules {
        let flag = |key: &str| settings.value(key).as_bool().unwrap_or(false);
        let number = |key: &str, default: i64| {
            i32::try_from(settings.value(key).as_i64().unwrap_or(default)).unwrap_or(i32::MAX)
        };
        Rules {
            stuck_hours: flag(STUCK).then(|| number(STUCK_HOURS, STUCK_HOURS_DEFAULT).max(1)),
            failed: flag(FAILED),
            finished: flag(FINISHED),
            seed_days: number(SEED_DAYS, SEED_DAYS_DEFAULT).max(0),
            seed_ratio: Some(number(SEED_RATIO, 0)).filter(|r| *r > 0),
        }
    }

    fn removes(&self) -> bool {
        self.stuck_hours.is_some() || self.failed || self.finished
    }
}

/// Whether the client tries to fetch a download now: it runs, it waits for seeds, or it asks for
/// the torrent's own description.
fn trying(d: &ClientDownload) -> bool {
    d.protocol == Protocol::Torrent
        && (matches!(
            d.status,
            DownloadStatus::Downloading | DownloadStatus::Stalled
        ) || d.state == "metaDL")
}

fn id_of(d: &ClientDownload) -> String {
    d.download_id.trim().to_ascii_uppercase()
}

/// One read of a client: the idle time of its grabs' torrents. A client that says it has no network
/// counts nothing.
pub async fn count_idle(
    pool: &PgPool,
    client: &Arc<dyn DownloadClient>,
    downloads: &[ClientDownload],
) -> Result<(), sqlx::Error> {
    let open: Vec<&ClientDownload> = downloads.iter().filter(|d| trying(d)).collect();
    if open.is_empty() {
        return Ok(());
    }
    // Asked only when a torrent waits: a listing that moves says it all.
    let waits = open.iter().any(|d| d.speed.unwrap_or(0) == 0);
    if waits && !matches!(client.connected().await, Ok(None | Some(true))) {
        return Ok(());
    }
    let ids: Vec<String> = open.iter().map(|d| id_of(d)).collect();
    let added: Vec<Option<DateTime<Utc>>> = open.iter().map(|d| d.added_at).collect();
    let bytes: Vec<i64> = open
        .iter()
        .map(|d| {
            d.downloaded_bytes
                .unwrap_or((d.progress * d.size_bytes as f64) as i64)
        })
        .collect();
    let sizes: Vec<i64> = open.iter().map(|d| d.size_bytes.max(0)).collect();
    // Gained: the first read, half a percent of its size more than the last progress, or fewer
    // bytes than then (a check of its data found some missing).
    const GAINED: &str = "(g.progress_bytes IS NULL OR d.bytes < g.progress_bytes
        OR d.bytes >= g.progress_bytes + greatest(d.size / 200, 1))";
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE native_grabs g
         SET progress_bytes = CASE WHEN {GAINED} THEN d.bytes ELSE g.progress_bytes END,
             idle_seconds = CASE WHEN {GAINED} THEN 0 ELSE g.idle_seconds
                 + least($6, greatest(0, extract(epoch FROM now() - g.idle_seen_at)))::int END,
             idle_seen_at = now()
         FROM unnest($2::text[], $3::timestamptz[], $4::bigint[], $5::bigint[])
                  AS d(id, added_at, bytes, size), acts a
         WHERE g.client = $1 AND g.download_id = d.id AND a.id = g.act_id
           AND a.state = 'confirmed' AND g.removed_at IS NULL
           AND (g.download_added_at IS NULL OR g.download_added_at = d.added_at)"
    )))
    .bind(client.id())
    .bind(&ids)
    .bind(&added)
    .bind(&bytes)
    .bind(&sizes)
    .bind(READ_SECONDS)
    .execute(pool)
    .await?;
    Ok(())
}

/// The downloads of a listing that went without progress for the set hours, by id.
pub async fn stuck(
    pool: &PgPool,
    client: &str,
    downloads: &[ClientDownload],
    hours: Option<i32>,
) -> Result<HashSet<String>, sqlx::Error> {
    let ids: Vec<String> = downloads.iter().filter(|d| trying(d)).map(id_of).collect();
    let (Some(hours), false) = (hours, ids.is_empty()) else {
        return Ok(HashSet::new());
    };
    let found: Vec<String> = sqlx::query_scalar(
        "SELECT download_id FROM native_grabs
         WHERE client = $1 AND download_id = ANY($2) AND removed_at IS NULL
           AND idle_seconds >= $3::bigint * 3600",
    )
    .bind(client)
    .bind(&ids)
    .bind(i64::from(hours))
    .fetch_all(pool)
    .await?;
    Ok(found.into_iter().collect())
}

/// What a client's word for a stuck download is replaced with.
pub fn stuck_words(hours: i32) -> String {
    match hours {
        1 => "No progress for an hour".to_string(),
        n => format!("No progress for {n} hours"),
    }
}

/// Whether a finished download has seeded enough: the set days, or the set ratio, or its client
/// stopped it. A usenet job seeds nothing.
fn seeded(d: &ClientDownload, rules: &Rules) -> bool {
    match d.status {
        DownloadStatus::Completed => true,
        DownloadStatus::Seeding => {
            d.seeding_seconds >= i64::from(rules.seed_days) * 86_400
                || rules
                    .seed_ratio
                    .is_some_and(|r| d.ratio.is_some_and(|now| now >= f64::from(r)))
        }
        _ => false,
    }
}

/// Why a download stays: an import placed a link to it, not a file.
const LINKED: &str = "The library links to it";

/// The downloads, of those with these ids and contents, whose files the library still needs, for
/// it holds links to them: one of its files leads there, was placed so within a day and is not
/// read yet, or was, and is kept to come back.
async fn linked(
    pool: &PgPool,
    client: &str,
    ids: &[String],
    contents: &[Option<String>],
) -> Result<HashSet<String>, sqlx::Error> {
    let found: Vec<String> = sqlx::query_scalar(
        "SELECT d.id FROM unnest($2::text[], $3::text[]) AS d(id, content)
         WHERE EXISTS (SELECT FROM library_files l
                       WHERE l.link = rtrim(d.content, '/')
                          OR starts_with(l.link, rtrim(d.content, '/') || '/'))
            OR EXISTS (
               SELECT FROM native_imports i JOIN native_import_files f ON f.import_id = i.id
               WHERE ((i.client = $1 AND i.download_id = d.id)
                      -- Files of it taken as a folder's.
                      OR (i.client = 'folder' AND (f.source = rtrim(d.content, '/')
                          OR starts_with(f.source, rtrim(d.content, '/') || '/'))))
                 AND f.placement->>'method' = 'symlink' AND f.act_id IS NOT NULL
                 AND (f.state = 'placing'
                      OR f.placed_at > now() - interval '1 day'
                      OR EXISTS (SELECT FROM library_files l WHERE l.link = f.source)
                      OR EXISTS (SELECT FROM native_replacements r
                                 WHERE r.library_id = i.library_id AND r.kind = i.kind
                                   AND r.tmdb_id = i.tmdb_id AND r.released_at IS NULL)
                      OR EXISTS (SELECT FROM native_file_changes c
                                 WHERE c.library_id = i.library_id AND c.kind = i.kind
                                   AND c.tmdb_id = i.tmdb_id AND c.action = 'delete'
                                   AND c.purged_at IS NULL AND c.undone_at IS NULL)))",
    )
    .bind(client)
    .bind(ids)
    .bind(contents)
    .fetch_all(pool)
    .await?;
    Ok(found.into_iter().collect())
}

/// One download to take out of its client, and the grab that names it.
#[derive(Debug, sqlx::FromRow)]
struct Due {
    act_id: i64,
    title_id: Option<i64>,
    title: String,
    library_id: String,
    release: String,
    download_id: String,
    added_at: Option<DateTime<Utc>>,
    category: Option<String>,
    client_name: String,
    why: String,
}

/// The downloads of a listing to take out of their client now.
async fn due(
    pool: &PgPool,
    client: &str,
    downloads: &[ClientDownload],
    rules: &Rules,
) -> Result<Vec<Due>, sqlx::Error> {
    let ids: Vec<String> = downloads.iter().map(id_of).collect();
    let added: Vec<Option<DateTime<Utc>>> = downloads.iter().map(|d| d.added_at).collect();
    let categories: Vec<Option<String>> = downloads.iter().map(|d| d.category.clone()).collect();
    let failed: Vec<bool> = downloads
        .iter()
        .map(|d| d.status == DownloadStatus::Failed)
        .collect();
    let tries: Vec<bool> = downloads.iter().map(trying).collect();
    let contents: Vec<Option<String>> = downloads.iter().map(|d| d.content_path.clone()).collect();
    let held: Vec<String> = linked(pool, client, &ids, &contents)
        .await?
        .into_iter()
        .collect();
    let done: Vec<bool> = downloads.iter().map(|d| seeded(d, rules)).collect();
    // One download can serve several grabs (a season pack): it goes once each of them is done.
    sqlx::query_as(
        "WITH listing AS (
             SELECT * FROM unnest($2::text[], $3::timestamptz[], $4::text[], $5::bool[],
                                  $6::bool[], $7::bool[])
                      AS d(id, added_at, category, failed, trying, seeded)
         ), named AS (
             SELECT g.act_id, g.title_id, g.title, g.library_id, g.release, g.download_id,
                    d.added_at, d.category,
                    coalesce(nullif(a.request->>'client_name', ''), g.client) AS client_name,
                    CASE
                      WHEN f.act_id IS NOT NULL AND (f.allowed_at IS NOT NULL OR f.client_hold
                           OR f.search = 'due') THEN NULL
                      WHEN f.refused THEN
                           CASE WHEN $9 AND (f.message = ANY($14) OR d.seeded)
                                     AND EXISTS (SELECT FROM native_imports i
                                                 WHERE i.grab_act_id = g.act_id
                                                   AND i.state = 'refused')
                                THEN 'refused' END
                      WHEN f.stuck_hours IS NOT NULL THEN
                           CASE WHEN $8 AND d.trying
                                     AND g.idle_seconds >= f.stuck_hours::bigint * 3600
                                THEN 'stuck' END
                      WHEN f.act_id IS NOT NULL THEN CASE WHEN $9 AND d.failed THEN 'failed' END
                      WHEN $10 AND d.seeded AND EXISTS (
                           SELECT FROM native_imports i WHERE i.grab_act_id = g.act_id
                             AND (i.state IN ('imported', 'not_needed')
                                  OR (i.state = ANY($11)
                                      AND i.updated_at < now() - make_interval(hours => $12))))
                           THEN 'finished'
                    END AS why
             FROM listing d
             JOIN native_grabs g ON g.client = $1 AND g.download_id = d.id
              AND g.download_added_at IS NOT DISTINCT FROM d.added_at
              AND lower(g.category) IS NOT DISTINCT FROM lower(d.category)
             JOIN acts a ON a.id = g.act_id AND a.state = 'confirmed'
             LEFT JOIN failed_releases f ON f.act_id = g.act_id
             WHERE g.protocol = 'torrent' AND g.removed_at IS NULL AND NOT (d.id = ANY($15))
         ), judged AS (
             SELECT *, bool_and(why IS NOT NULL) OVER (PARTITION BY download_id) AS every FROM named
         )
         SELECT DISTINCT ON (download_id) act_id, title_id, title, library_id, release,
                download_id, added_at, category, client_name, why
         FROM judged WHERE every ORDER BY download_id, act_id LIMIT $13",
    )
    .bind(client)
    .bind(&ids)
    .bind(&added)
    .bind(&categories)
    .bind(&failed)
    .bind(&tries)
    .bind(&done)
    .bind(rules.stuck_hours.is_some())
    .bind(rules.failed)
    .bind(rules.finished)
    .bind(IMPORT_DONE.as_slice())
    .bind(UNSEEN_HOURS)
    .bind(PER_PASS)
    .bind(FAKE.as_slice())
    .bind(&held)
    .fetch_all(pool)
    .await
}

/// Ask for the removal of each download that is due, once a day at most. How many were asked.
pub async fn pass(
    pool: &PgPool,
    journal: &Journal,
    outbox: &Outbox,
    engines: &EngineSet,
    client: &Arc<dyn DownloadClient>,
    downloads: &[ClientDownload],
    rules: &Rules,
) -> Result<usize, sqlx::Error> {
    let id = client.id();
    if !rules.removes() || !client.removes() || !engines.access.allows(id, REMOVE) {
        return Ok(0);
    }
    let due = due(pool, id, downloads, rules).await?;
    if due.is_empty() {
        return Ok(0);
    }
    let mut tx = journal.begin(pool).await?;
    let mut asked = 0;
    for d in due {
        let act = NewAct {
            integration: id.to_string(),
            kind: KIND.to_string(),
            action: REMOVE.to_string(),
            key: format!(
                "download:{}:remove:{}",
                d.act_id,
                Utc::now().format("%Y-%m-%d")
            ),
            ask: None,
            open_key: Some(format!("remove:{id}:{}", d.download_id)),
            request: json!({
                "grab": d.act_id, "download": d.download_id, "added_at": d.added_at,
                "category": d.category, "why": d.why, "release": d.release, "title": d.title,
                "title_id": d.title_id, "library": d.library_id, "client_name": d.client_name,
            }),
            subject: d.title_id.map(|id| ("title".to_string(), id.to_string())),
            actor: format!("sync:{id}"),
            caused_by: Some(d.act_id),
        };
        match outbox.enqueue(&mut tx, act).await {
            Ok(crate::core::outbox::Enqueued::New(_)) => asked += 1,
            Ok(_) | Err(EnqueueError::Mismatch(_)) => {}
            Err(EnqueueError::Db(e)) => return Err(e),
        }
    }
    tx.commit().await?;
    Ok(asked)
}

/// The delivery of the acts `remove-download`.
struct Removals {
    pool: PgPool,
    engines: Arc<EngineSet>,
    sync: bool,
}

pub fn with(outbox: Outbox, pool: &PgPool, engines: &Arc<EngineSet>, sync: bool) -> Outbox {
    outbox.deliver(
        KIND,
        REMOVE,
        Arc::new(Removals {
            pool: pool.clone(),
            engines: engines.clone(),
            sync,
        }),
    )
}

/// Asked once. A read that no longer lists the download confirms it.
const PLAN: Plan = Plan {
    confirm: ConfirmBy::Read {
        first: Duration::from_secs(3),
        every: Duration::from_secs(20),
        window: Duration::from_secs(600),
    },
    resend: Resend::Never,
    hold: Hold::UntilSettled,
};

fn text<'a>(act: &'a Act, key: &str) -> &'a str {
    act.request[key].as_str().unwrap_or_default()
}

/// The download an act names, as its client lists it now.
fn listed<'a>(act: &Act, downloads: &'a [ClientDownload]) -> Option<&'a ClientDownload> {
    let id = text(act, "download");
    downloads
        .iter()
        .find(|d| !id.is_empty() && id_of(d) == id && json!(d.added_at) == act.request["added_at"])
}

/// Whether the import that refused the download still stands so: one opened again by hand needs it.
async fn still_refused(pool: &PgPool, act: &Act) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM native_imports WHERE grab_act_id = $1 AND state = 'refused')",
    )
    .bind(act.request["grab"].as_i64())
    .fetch_one(pool)
    .await
}

/// Why the download is not to be removed after all, as it is listed now.
fn changed_since(act: &Act, d: &ClientDownload) -> Option<&'static str> {
    if json!(d.category) != act.request["category"] {
        return Some("Its category changed");
    }
    let stands = match text(act, "why") {
        "failed" => d.status == DownloadStatus::Failed,
        "stuck" => trying(d),
        // What it holds does not change with its state in the client.
        "refused" => true,
        "finished" => matches!(
            d.status,
            DownloadStatus::Seeding | DownloadStatus::Completed
        ),
        _ => false,
    };
    (!stands).then_some("The download went on")
}

#[async_trait]
impl Deliver for Removals {
    fn plan(&self, _act: &Act) -> Plan {
        PLAN
    }

    fn held(&self, act: &Act) -> Option<Held> {
        if !self.engines.access.allows(&act.integration, REMOVE) {
            return Some(Held::new("Read-only", ACCESS));
        }
        (!self.sync).then(|| Held::new(SYNC_IS_OFF, NO_SYNC))
    }

    fn area(&self, _act: &Act) -> Area {
        Area::Acquire
    }

    async fn send(&self, act: &Act) -> Delivered {
        let no = |error: &str, class: &str| Delivered::No {
            error: error.to_string(),
            class: class.to_string(),
            result: None,
        };
        let Some(client) = self.engines.download_client(&act.integration) else {
            return no("Not configured", UNAVAILABLE);
        };
        // The last look: the same download, in the same category, still as it was.
        let downloads = match client.downloads().await {
            Ok(downloads) => downloads,
            Err(e) => return no(&failure_words(&e), UNAVAILABLE),
        };
        let Some(d) = listed(act, &downloads) else {
            return Delivered::Answered(json!({"gone": true}));
        };
        if let Some(why) = changed_since(act, d) {
            return no(why, REFUSED);
        }
        let ids = [id_of(d)];
        let paths = std::slice::from_ref(&d.content_path);
        match linked(&self.pool, &act.integration, &ids, paths).await {
            Ok(held) if held.is_empty() => {}
            Ok(_) => return no(LINKED, REFUSED),
            Err(_) => return no("Database unavailable", UNAVAILABLE),
        }
        if text(act, "why") == "refused" {
            match still_refused(&self.pool, act).await {
                Ok(true) => {}
                Ok(false) => return no("Its import was opened again", REFUSED),
                Err(_) => return no("Database unavailable", UNAVAILABLE),
            }
        }
        let check = ActCheck::new(&self.pool, &self.engines, &act.integration, REMOVE, None);
        let removed = client.remove(&d.id, &check).await;
        let refused = check.release().await;
        match removed {
            Ok(()) => Delivered::Answered(json!({"bytes": d.size_bytes})),
            Err(_) if refused.is_some() => {
                let (words, class) = refused.unwrap_or_default();
                no(&words, class)
            }
            Err(e) if e.act_settled_no() => no(&failure_words(&e), REFUSED),
            Err(_) => Delivered::Unknown {
                error: crate::processing::sends::NO_CLEAR_ANSWER.to_string(),
                result: None,
            },
        }
    }

    async fn confirm(&self, act: &Act) -> Result<Confirmation, String> {
        let client = self
            .engines
            .download_client(&act.integration)
            .ok_or_else(|| format!("{} is not configured", act.integration))?;
        let downloads = client.downloads().await.map_err(|e| failure_words(&e))?;
        Ok(match listed(act, &downloads) {
            None => Confirmation::Done(Value::Null),
            Some(_) => Confirmation::NotYet,
        })
    }

    fn words(&self, act: &Act) -> Map<String, Value> {
        let mut words = Map::new();
        for key in [
            "title_id",
            "title",
            "release",
            "library",
            "client_name",
            "why",
        ] {
            words.insert(key.to_string(), act.request[key].clone());
        }
        words.insert("client".to_string(), json!(act.integration));
        words.insert(
            "label".to_string(),
            json!(format!("Removal of {}", text(act, "release"))),
        );
        words
    }

    fn not_done(&self, _act: &Act) -> String {
        "Still in client".to_string()
    }

    async fn changed(&self, tx: &mut JournalTx, act: &Act) -> Result<(), sqlx::Error> {
        if act.state != CONFIRMED {
            return Ok(());
        }
        sqlx::query(
            "UPDATE native_grabs SET removed_at = now(), removed_why = $3
             WHERE client = $1 AND download_id = $2 AND removed_at IS NULL
               AND download_added_at IS NOT DISTINCT FROM $4",
        )
        .bind(&act.integration)
        .bind(text(act, "download"))
        .bind(text(act, "why"))
        .bind(
            serde_json::from_value::<Option<DateTime<Utc>>>(act.request["added_at"].clone())
                .ok()
                .flatten(),
        )
        .execute(tx.conn())
        .await
        .map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn torrent(status: DownloadStatus, seconds: i64, ratio: Option<f64>) -> ClientDownload {
        ClientDownload {
            id: "ab".repeat(20),
            download_id: "AB".repeat(20),
            protocol: Protocol::Torrent,
            name: "Example".to_string(),
            category: Some("singularr".to_string()),
            status,
            state: String::new(),
            progress: 1.0,
            size_bytes: 1000,
            downloaded_bytes: Some(1000),
            added_at: None,
            completed_at: None,
            save_path: None,
            content_path: None,
            speed: None,
            upload_speed: None,
            eta: None,
            tracker: None,
            seeds: None,
            peers: None,
            ratio,
            seeding_seconds: seconds,
        }
    }

    #[test]
    fn a_finished_torrent_seeds_for_its_days_or_to_its_ratio() {
        let rules = Rules {
            seed_days: 2,
            seed_ratio: Some(1),
            finished: true,
            ..Rules::default()
        };
        let day = 86_400;
        let seeding = DownloadStatus::Seeding;
        assert!(!seeded(&torrent(seeding, 2 * day - 1, Some(0.99)), &rules));
        assert!(seeded(&torrent(seeding, 2 * day, None), &rules));
        assert!(seeded(&torrent(seeding, 0, Some(1.0)), &rules));
        // Its client stopped it: the client's own limit, or a person.
        assert!(seeded(&torrent(DownloadStatus::Completed, 0, None), &rules));
        assert!(!seeded(
            &torrent(DownloadStatus::Downloading, 9 * day, Some(3.0)),
            &rules
        ));
        let days = Rules {
            seed_ratio: None,
            ..rules
        };
        assert!(!seeded(&torrent(seeding, day, Some(40.0)), &days));
    }

    #[test]
    fn only_a_torrent_its_client_fetches_can_be_stuck() {
        for (status, state, counts) in [
            (DownloadStatus::Stalled, "stalledDL", true),
            (DownloadStatus::Downloading, "downloading", true),
            (DownloadStatus::Queued, "metaDL", true),
            (DownloadStatus::Queued, "queuedDL", false),
            (DownloadStatus::Paused, "pausedDL", false),
            (DownloadStatus::Checking, "checkingResumeData", false),
            (DownloadStatus::Seeding, "stalledUP", false),
        ] {
            let mut d = torrent(status, 0, None);
            d.state = state.to_string();
            assert_eq!(trying(&d), counts, "{state}");
            d.protocol = Protocol::Usenet;
            assert!(!trying(&d), "{state}");
        }
    }
}
