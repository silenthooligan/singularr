//! Durable account allowances and a replayable inbox of provider evidence.
use super::native::{self, Judge, Results, SourceResult};
use crate::core::{
    config::Config,
    error::{AppError, AppResult},
    runtime::{Cx, Done, Failed, Handler},
};
use crate::engines::feeds;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use singularr_core::{decision, release};
use singularr_sdk::{
    error::OutboundError,
    http::{OutResponse, QueryEndpoint},
    indexers::IndexerOffer,
};
use sqlx::{PgPool, Postgres, Row, Transaction};
use std::sync::Arc;
use utoipa::ToSchema;

pub struct Budgeted {
    pub pool: PgPool,
    pub source: String,
    pub endpoint: Arc<dyn QueryEndpoint>,
    /// A standalone owner check needs only its capabilities request.
    pub standalone: bool,
}
fn throttled() -> OutboundError {
    OutboundError::Status {
        host: "indexer".into(),
        path: "feed allowance".into(),
        status: 429,
    }
}

/// The same shared account window is used for a read-only rehearsal and a
/// reservation under the account lock. A read never claims part of the window.
/// The stricter allowance of all sources on an account applies to all of them.
const WINDOWS: &str = "
WITH limits AS (
    SELECT account_key, min(daily_limit) AS daily,
           min(daily_limit-CASE WHEN manual_reserve>0 THEN greatest(manual_reserve,2) ELSE 0 END) AS background,
           coalesce(min(nullif(hourly_limit,0)),2147483647) AS hourly,
           CASE WHEN bool_or(manual_reserve>0) THEN 2 ELSE 0 END AS hourly_reserve
    FROM release_collectors
    WHERE $1::text IS NULL OR account_key=$1
    GROUP BY account_key
), windows AS (
    SELECT l.account_key,
           u.day_used,u.hour_used,
           remaining.interactive>0 AND d.until_at IS NULL AS manual_ok,
           remaining.scheduled>0 AND d.until_at IS NULL AS background_ok,
           CASE WHEN d.until_at IS NULL THEN greatest(0,remaining.interactive) ELSE 0 END AS live_left,
           CASE WHEN d.until_at IS NULL THEN greatest(0,remaining.scheduled) ELSE 0 END AS poll_left,
           d.until_at AS cooldown
    FROM limits l
    CROSS JOIN LATERAL (
        SELECT count(*) AS day_used,
               count(*) FILTER (WHERE requested_at>now()-interval '1 hour') AS hour_used
        FROM release_query_usage u
        WHERE u.account_key=l.account_key AND requested_at>now()-interval '24 hours'
    ) u
    CROSS JOIN LATERAL (
        SELECT least(l.daily-u.day_used,l.hourly-u.hour_used) AS interactive,
               least(l.background-u.day_used,l.hourly-l.hourly_reserve-u.hour_used) AS scheduled
    ) remaining
    LEFT JOIN release_cooldowns d ON d.account_key=l.account_key AND d.until_at>now()
)";

/// Direct source facts. Budget, collection and live searches are independent.
/// A successful collection does not prove the provider will accept a live search.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SourceRoute {
    pub source: String,
    pub revision: i64,
    pub protocol: String,
    pub enabled: bool,
    pub accepts_kind: bool,
    /// Configuration, media choice, endpoint and remaining account budget only.
    pub configured_for_search: bool,
    /// False when blocked. Without a fresh capability read and a slot the result is unknown.
    pub live_search: Option<bool>,
    /// Limit across all sources. A rehearsal does not claim a slot.
    pub search_job_limit: usize,
    pub live_block: Option<&'static str>,
    pub collection: String,
    pub background_budget: Option<bool>,
    pub cooldown_until: Option<chrono::DateTime<chrono::Utc>>,
    pub last_collection: Option<chrono::DateTime<chrono::Utc>>,
    pub collection_gap: Option<chrono::DateTime<chrono::Utc>>,
}

/// The sources with an address of their own. Validate the endpoint locally. The response excludes endpoint, credential, options,
/// account name, item data and upstream error text from the result.
pub async fn source_routes(
    pool: &PgPool,
    config: &Config,
    movie: bool,
) -> AppResult<Vec<SourceRoute>> {
    let sql = format!(
        "{WINDOWS}
        SELECT n.id::text,n.revision,n.protocol,n.enabled,n.preferences,n.endpoint,
               c.mode,c.last_ok,c.gap_at,w.manual_ok,w.background_ok,w.cooldown
        FROM native_indexers n
        LEFT JOIN release_collectors c ON c.source_id=n.id
        LEFT JOIN windows w ON w.account_key=c.account_key
        WHERE n.connector IS NULL ORDER BY n.id"
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(None::<String>)
        .fetch_all(pool)
        .await?;
    let mut routes = Vec::with_capacity(rows.len());
    for row in rows {
        let prefs: sqlx::types::Json<singularr_sdk::indexers::IndexerPreferences> =
            row.try_get("preferences")?;
        let enabled: bool = row.try_get("enabled")?;
        let budget: Option<bool> = row.try_get("manual_ok")?;
        let block = if !enabled {
            Some("Source disabled")
        } else if let Some(reason) = feeds::live_block(&prefs, movie) {
            Some(reason)
        } else if feeds::address(config, row.try_get::<&str, _>("endpoint")?).is_err() {
            Some("Connection settings unavailable")
        } else if budget == Some(false) {
            Some("Account limit or cooldown")
        } else {
            None
        };
        routes.push(SourceRoute {
            source: format!("feed-{}", row.try_get::<String, _>("id")?),
            revision: row.try_get("revision")?,
            protocol: row.try_get("protocol")?,
            enabled,
            accepts_kind: if movie { prefs.movies } else { prefs.episodes },
            configured_for_search: block.is_none(),
            live_search: block.map(|_| false),
            search_job_limit: super::native::SOURCE_LIMIT,
            live_block: block,
            collection: row
                .try_get::<Option<String>, _>("mode")?
                .unwrap_or_else(|| "off".into()),
            background_budget: row.try_get("background_ok")?,
            cooldown_until: row.try_get("cooldown")?,
            last_collection: row.try_get("last_ok")?,
            collection_gap: row.try_get("gap_at")?,
        });
    }
    Ok(routes)
}

pub(crate) async fn reserve(
    pool: &PgPool,
    source: &str,
    background: bool,
    capabilities: bool,
) -> Result<Option<String>, OutboundError> {
    async fn run(
        pool: &PgPool,
        source: &str,
        bg: bool,
        caps: bool,
    ) -> Result<Result<Option<String>, OutboundError>, sqlx::Error> {
        let mut tx = pool.begin().await?;
        let row =
            sqlx::query("SELECT account_key FROM release_collectors WHERE source_id::text=$1")
                .bind(source)
                .fetch_optional(&mut *tx)
                .await?;
        let Some(r) = row else { return Ok(Ok(None)) };
        let key: String = r.get("account_key");
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,41))")
            .bind(&key)
            .execute(&mut *tx)
            .await?;
        let current: Option<String> = sqlx::query_scalar(
            "SELECT account_key FROM release_collectors WHERE source_id::text=$1 FOR SHARE",
        )
        .bind(source)
        .fetch_optional(&mut *tx)
        .await?;
        if current.as_deref() != Some(&key) {
            return Ok(Err(OutboundError::AuthorityUnavailable));
        }
        let sql = format!(
            "{WINDOWS} SELECT CASE WHEN $2 THEN background_ok WHEN $3 THEN live_left>=2 ELSE manual_ok END FROM windows"
        );
        let available: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(&key)
            .bind(bg)
            .bind(caps)
            .fetch_one(&mut *tx)
            .await?;
        if !available {
            return Ok(Err(throttled()));
        }
        sqlx::query("INSERT INTO release_query_usage(account_key) VALUES($1)")
            .bind(&key)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(Ok(Some(key)))
    }
    run(pool, source, background, capabilities)
        .await
        .map_err(|_| OutboundError::AuthorityUnavailable)?
}
/// Rate limits apply to the saved account, including a worker login check.
pub(crate) async fn cooldown(
    pool: &PgPool,
    key: &str,
    retry_after: Option<&str>,
) -> Result<(), OutboundError> {
    let wait = retry_after
        .and_then(|s| {
            s.parse::<i64>().ok().or_else(|| {
                chrono::DateTime::parse_from_rfc2822(s)
                    .ok()
                    .map(|t| t.timestamp() - chrono::Utc::now().timestamp())
            })
        })
        .unwrap_or(900)
        .clamp(1, 315360000);
    sqlx::query("INSERT INTO release_cooldowns VALUES($1,now()+make_interval(secs=>$2)) ON CONFLICT(account_key) DO UPDATE SET until_at=greatest(release_cooldowns.until_at,excluded.until_at)").bind(key).bind(wait as f64).execute(pool).await.map_err(|_|OutboundError::AuthorityUnavailable)?;
    Ok(())
}

#[async_trait]
impl QueryEndpoint for Budgeted {
    async fn get(&self, params: &[(&str, String)]) -> Result<OutResponse, OutboundError> {
        let bg = params
            .iter()
            .any(|(key, _)| matches!(*key, "offset" | "since"));
        let spool = params
            .iter()
            .any(|(k, v)| *k == "t" && v == "announcements");
        let key = if spool {
            None
        } else {
            // Inventory is fetched across sources before their searches.
            // Leave the last query for one of the ready sources.
            let caps = !self.standalone && params.iter().any(|(k, v)| *k == "t" && v == "caps");
            reserve(&self.pool, &self.source, bg, caps).await?
        };
        let res = self.endpoint.once(params).await?;
        if res.status == 429
            && let Some(key) = key
        {
            cooldown(&self.pool, &key, res.header("retry-after")).await?;
        }
        singularr_platform::outbound::expect_ok("https://indexer.invalid/feed", &res)?;
        Ok(res)
    }
}

#[derive(Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CollectorSettings {
    pub mode: String,
    pub account: String,
    pub daily_limit: i32,
    /// Zero removes the hourly cap. Omit to keep the current cap.
    pub hourly_limit: Option<i32>,
    pub manual_reserve: i32,
    pub interval_minutes: i32,
    pub revision: i64,
}

pub async fn configure(pool: &PgPool, id: &str, s: CollectorSettings) -> AppResult<bool> {
    if !matches!(s.mode.as_str(), "off" | "recent" | "announce")
        || s.hourly_limit.is_some_and(|n| !(0..=100000).contains(&n))
        || !(1..=100000).contains(&s.daily_limit)
        || !(0..s.daily_limit).contains(&s.manual_reserve)
        || !(1..=1440).contains(&s.interval_minutes)
        || s.account.len() > 100
        || !s
            .account
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
    {
        return Err(AppError::bad_request(
            "Check collection mode, allowance, reserve and polling interval.",
        ));
    }
    let _ = feeds::one(pool, id).await?;
    let key = if s.account.is_empty() { id } else { &s.account };
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,42))")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,41))")
        .bind(key)
        .execute(&mut *tx)
        .await?;
    let hourly = match s.hourly_limit {
        Some(cap) => cap,
        None => sqlx::query_scalar::<_, i32>(
            "SELECT hourly_limit FROM release_collectors WHERE source_id::text=$1",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .unwrap_or(0),
    };
    if sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM release_collectors WHERE account_key=$1 AND source_id::text<>$2 AND (daily_limit<>$3 OR manual_reserve<>$4 OR hourly_limit<>$5))").bind(key).bind(id).bind(s.daily_limit).bind(s.manual_reserve).bind(hourly).fetch_one(&mut *tx).await?{
        return Err(AppError::bad_request("Sources sharing an account must use the same allowance and manual reserve."))
    }
    let rev: Option<i64> = sqlx::query_scalar(
        "SELECT revision FROM release_collectors WHERE source_id::text=$1 FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    if rev.unwrap_or(0) != s.revision {
        return Ok(false);
    }
    sqlx::query("INSERT INTO release_collectors(source_id,mode,account_key,daily_limit,manual_reserve,interval_minutes,hourly_limit) VALUES($1::text::uuid,$2,$3,$4,$5,$6,$7)
      ON CONFLICT(source_id) DO UPDATE SET mode=excluded.mode,account_key=excluded.account_key,daily_limit=excluded.daily_limit,manual_reserve=excluded.manual_reserve,interval_minutes=excluded.interval_minutes,hourly_limit=excluded.hourly_limit,revision=release_collectors.revision+1,next_at=now(),pending_head=NULL,page_offset=0,scan_started=NULL,anchor=CASE WHEN release_collectors.mode=excluded.mode THEN release_collectors.anchor END,coverage=CASE WHEN release_collectors.mode=excluded.mode THEN release_collectors.coverage ELSE 'Awaiting first collection' END")
      .bind(id).bind(s.mode).bind(key).bind(s.daily_limit).bind(s.manual_reserve).bind(s.interval_minutes).bind(hourly).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(true)
}
pub async fn status(pool: &PgPool) -> AppResult<Vec<Value>> {
    let sql = format!("{WINDOWS}
        SELECT jsonb_build_object(
            'id',n.id,'name',n.name,'mode',coalesce(c.mode,'off'),'account',coalesce(c.account_key,''),
            'dailyLimit',coalesce(c.daily_limit,120),'hourlyLimit',coalesce(c.hourly_limit,0),
            'hourlyUsed',coalesce(w.hour_used,0),'manualReserve',coalesce(c.manual_reserve,12),
            'liveRemaining',w.live_left,'collectionRemaining',w.poll_left,'cooldownUntil',w.cooldown,
            'intervalMinutes',coalesce(c.interval_minutes,30),'revision',coalesce(c.revision,0),
            'used',coalesce(w.day_used,0),'lastSuccess',c.last_ok,'nextCheck',greatest(c.next_at,w.cooldown),
            'coverage',coalesce(c.coverage,'Collection off'),'gapSince',c.gap_at,
            'quietSince',{QUIET},
            'downloads',CASE WHEN EXISTS(SELECT FROM release_observations o
                    WHERE o.source_id=n.id AND o.last_seen>now()-interval '1 day')
                THEN EXISTS(SELECT FROM release_links l WHERE l.source='feed-'||n.id) END)
        FROM native_indexers n LEFT JOIN release_collectors c ON c.source_id=n.id
        LEFT JOIN windows w ON w.account_key=c.account_key
        WHERE n.connector IS NULL ORDER BY lower(n.name)");
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(None::<String>)
        .fetch_all(pool)
        .await?)
}

async fn record(
    tx: &mut Transaction<'_, Postgres>,
    id: &str,
    offer: &IndexerOffer,
) -> AppResult<()> {
    let evidence = json!(offer);
    let parsed = release::parse(&offer.name);
    let title = decision::title_key(parsed.title.as_deref().unwrap_or(&offer.name));
    // The caller holds the global release-change lock. Thus sequence order also follows commit order.
    let changed:Option<bool>=sqlx::query_scalar("INSERT INTO release_observations(source_id,item_key,title_key,tmdb,imdb,tvdb,evidence) VALUES($1::text::uuid,$2,$3,$4,$5,$6,$7)
      ON CONFLICT(source_id,item_key) DO UPDATE SET title_key=excluded.title_key,tmdb=excluded.tmdb,imdb=excluded.imdb,tvdb=excluded.tvdb,evidence=excluded.evidence,last_seen=now()
      WHERE release_observations.evidence IS DISTINCT FROM excluded.evidence RETURNING true")
        .bind(id).bind(&offer.item_key).bind(title).bind(offer.tmdb).bind(offer.imdb).bind(offer.tvdb).bind(&evidence).fetch_optional(&mut **tx).await?;
    if changed.is_some() {
        sqlx::query(
            "INSERT INTO release_changes(source_id,item_key,evidence) VALUES($1::text::uuid,$2,$3)",
        )
        .bind(id)
        .bind(&offer.item_key)
        .bind(evidence)
        .execute(&mut **tx)
        .await?;
    } else {
        sqlx::query("UPDATE release_observations SET last_seen=now() WHERE source_id=$1::text::uuid AND item_key=$2").bind(id).bind(&offer.item_key).execute(&mut **tx).await?;
    }
    Ok(())
}

/// The links of a feed's offers, sealed beside its observations: a grab of one finds its link.
async fn keep_links(
    tx: &mut Transaction<'_, Postgres>,
    key: &singularr_platform::credentials::CredentialKey,
    id: &str,
    name: &str,
    offers: &[IndexerOffer],
) -> AppResult<()> {
    let source = format!("feed-{id}");
    super::grabs::store::keep_links(tx, key, &source, 1, name, offers).await?;
    Ok(())
}

pub async fn changes(pool: &PgPool, after: i64) -> AppResult<Value> {
    if after < 0 {
        return Err(AppError::bad_request(
            "The cursor must be zero or positive.",
        ));
    }
    let rows:Vec<Value>=sqlx::query_scalar("SELECT jsonb_build_object('cursor',seq,'source',source_id,'observedAt',observed_at,'release',evidence) FROM release_changes JOIN native_indexers n ON n.id=source_id WHERE seq>$1 AND n.enabled ORDER BY seq LIMIT 250").bind(after).fetch_all(pool).await?;
    let oldest: Option<i64> = sqlx::query_scalar("SELECT min(seq) FROM release_changes")
        .fetch_one(pool)
        .await?;
    Ok(
        json!({"next":rows.last().and_then(|r|r["cursor"].as_i64()).unwrap_or(after),"earliest":oldest,"outsideRetention":after>0 && oldest.is_some_and(|n|after<n-1),"changes":rows}),
    )
}

/// The collected releases of a title, each judged as a live offer would be.
pub async fn scored(pool: &PgPool, judge: &Judge<'_>) -> AppResult<Results> {
    use futures::TryStreamExt;
    let target = judge.wanted;
    let mut keys = target.keys();
    // Releases collected before 0.4.4 are kept by the words of their name.
    keys.push(decision::title_words(&target.title));
    let mut rows=sqlx::query("SELECT n.id::text,n.name,n.preferences,o.evidence FROM release_observations o JOIN native_indexers n ON n.id=o.source_id WHERE n.enabled AND coalesce((n.preferences->>CASE WHEN $5 THEN 'episodes' ELSE 'movies' END)::boolean,true) AND (title_key=ANY($1) OR tmdb=$2 OR tvdb=$3 OR imdb=$4) ORDER BY n.id,item_key").bind(keys).bind(target.tmdb).bind(target.tvdb).bind(target.imdb).bind(target.episode.is_some()).fetch(pool);
    let mut results = Results::default();
    while let Some(row) = rows.try_next().await? {
        let offer: IndexerOffer = serde_json::from_value(row.get("evidence"))
            .map_err(|_| AppError::Internal("Unreadable collected release".into()))?;
        let id = format!("feed-{}", row.get::<String, _>("id"));
        let name: String = row.get("name");
        let prefs = row.get::<sqlx::types::Json<singularr_sdk::indexers::IndexerPreferences>, _>(
            "preferences",
        );
        if results.sources.last().is_none_or(|s| s.connector != id) {
            results.sources.push(SourceResult {
                connector: id.clone(),
                indexer: Some(1),
                name: name.clone(),
                status: "Answered".into(),
                returned: 0,
                omitted: 0,
            });
        }
        results
            .sources
            .last_mut()
            .expect("source just inserted")
            .returned += 1;
        results
            .offers
            .push(native::score_offer(offer, (&name, &id, 1, &prefs.0), judge));
        if results.offers.len() >= 512 {
            native::rank(&mut results, 250);
        }
    }
    native::rank(&mut results, 250);
    Ok(results)
}

pub struct Collector {
    pub pool: PgPool,
    pub config: Config,
    pub sources: feeds::Sources,
}
#[async_trait]
impl Handler for Collector {
    async fn run(&self, _cx: Cx) -> Result<Done, Failed> {
        self.collect()
            .await
            .map(|n| Done::from(format!("{n} feed pages collected")))
            .map_err(|e| Failed::from(e.to_string()))
    }
}
impl Collector {
    /// One round of the collection job: a page of each feed that is due, then the old
    /// observations, changes and links go. How many pages were collected.
    pub async fn collect(&self) -> AppResult<usize> {
        let due:Vec<String>=sqlx::query_scalar("SELECT n.id::text FROM release_collectors c JOIN native_indexers n ON n.id=c.source_id WHERE n.enabled AND c.mode<>'off' AND c.next_at<=now() ORDER BY next_at LIMIT 12").fetch_all(&self.pool).await?;
        let mut done = 0;
        for id in due {
            if self.page(&id).await? {
                done += 1
            }
        }
        sqlx::query("DELETE FROM release_query_usage WHERE requested_at<now()-interval '24 hours'")
            .execute(&self.pool)
            .await?;
        sqlx::query("DELETE FROM release_changes WHERE observed_at<now()-interval '30 days'")
            .execute(&self.pool)
            .await?;
        sqlx::query("DELETE FROM release_observations WHERE last_seen<now()-interval '30 days'")
            .execute(&self.pool)
            .await?;
        // What a gap missed would have left by now.
        sqlx::query(
            "UPDATE release_collectors SET gap_at=NULL WHERE gap_at<now()-interval '30 days'",
        )
        .execute(&self.pool)
        .await?;
        super::grabs::store::forget_old_links(&self.pool).await?;
        Ok(done)
    }
    async fn page(&self, id: &str) -> AppResult<bool> {
        // Claim with a bounded lease before network I/O; a stale reader cannot commit a newer pass.
        let row=sqlx::query("UPDATE release_collectors c SET next_at=now()+interval '2 minutes',scan_started=coalesce(scan_started,now()) FROM native_indexers n WHERE c.source_id=n.id AND n.enabled AND c.source_id::text=$1 AND next_at<=now() AND mode<>'off' RETURNING c.*,n.revision AS source_revision").bind(id).fetch_optional(&self.pool).await?;
        let Some(row) = row else { return Ok(false) };
        let offset: i32 = row.get("page_offset");
        let saved = feeds::one(&self.pool, id).await?;
        let source_name = saved.view().name;
        let links = feeds::Sealer::of(&self.config).key(true);
        let through = saved.through();
        let Ok(source) = self.sources.get(&self.pool, &self.config, &saved) else {
            // Its settings are at fault, not the feed: the others go on.
            let state = if through {
                "Indexer manager not connected"
            } else {
                "Connection settings unavailable"
            };
            sqlx::query("UPDATE release_collectors SET coverage=$2,next_at=now()+make_interval(mins=>interval_minutes) WHERE source_id::text=$1").bind(id).bind(state).execute(&self.pool).await?;
            return Ok(false);
        };
        let mode: String = row.get("mode");
        let rss_due: chrono::DateTime<chrono::Utc> = row.get("rss_due");
        let push = mode == "announce"
            && (row.get::<Option<String>, _>("push_epoch").is_none()
                || rss_due > chrono::Utc::now());
        let page = if push {
            source.announcements(row.get("push_cursor"), 200).await
        } else {
            source.recent(offset as usize, 50).await
        };
        let mut tx = self.pool.begin().await?;
        let fenced:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM release_collectors c JOIN native_indexers n ON n.id=c.source_id WHERE n.enabled AND c.source_id::text=$1 AND c.revision=$2 AND c.next_at=$3 AND n.revision=$4 FOR UPDATE OF c,n)").bind(id).bind(row.get::<i64,_>("revision")).bind(row.get::<chrono::DateTime<chrono::Utc>,_>("next_at")).bind(row.get::<i64,_>("source_revision")).fetch_one(&mut *tx).await?;
        if !fenced {
            return Ok(false);
        }
        let interval: i32 = row.get("interval_minutes");
        let budget =
            i64::from(row.get::<i32, _>("daily_limit") - row.get::<i32, _>("manual_reserve"));
        let cadence = if push { 60 } else { i64::from(interval) * 60 }.max(if push {
            0
        } else {
            (86400 + budget - 1) / budget
        });
        let started: Option<chrono::DateTime<chrono::Utc>> = row.get("scan_started");
        let too_long = offset > 0
            && started.is_some_and(|at| {
                chrono::Utc::now() - at > chrono::Duration::hours(CATCH_UP_HOURS)
            });
        // A manager answers for an indexer that failed, too: with nothing. Further back, nothing is
        // the end of what it has.
        let page = match page {
            Ok(page) if through && offset == 0 && page.offers.is_empty() => Err("Nothing returned"),
            Ok(page) => Ok(page),
            Err(singularr_sdk::kinds::EngineError::Outbound(OutboundError::Status {
                status: 429,
                ..
            })) => Err("Allowance or tracker cooldown"),
            Err(singularr_sdk::kinds::EngineError::Outbound(OutboundError::Status {
                status: 400,
                ..
            })) if through => Err("Off or paused in the indexer manager"),
            Err(_) => Err("Feed unavailable"),
        };
        let page = match page {
            Ok(page) => page,
            Err(state) => {
                sqlx::query("UPDATE release_collectors SET coverage=$2,next_at=CASE WHEN mode='announce' THEN now()+interval '60 seconds' ELSE now()+make_interval(secs=>$3) END,rss_due=CASE WHEN mode='announce' THEN now()+make_interval(secs=>$3) ELSE rss_due END,scan_started=CASE WHEN page_offset>0 THEN scan_started END WHERE source_id::text=$1").bind(id).bind(state).bind(cadence as f64).execute(&mut *tx).await?;
                if too_long {
                    // A page further back that never answers: on from the newest again.
                    sqlx::query("UPDATE release_collectors SET page_offset=0,anchor=coalesce(pending_head,anchor),pending_head=NULL,gap_at=coalesce(gap_at,scan_started,now()),scan_started=NULL WHERE source_id::text=$1").bind(id).execute(&mut *tx).await?;
                }
                tx.commit().await?;
                return Ok(false);
            }
        };
        sqlx::query("SELECT pg_advisory_xact_lock(47500381)")
            .execute(&mut *tx)
            .await?;
        if let Some(delivery) = page.delivery {
            let prior: Option<String> = row.get("push_epoch");
            let reset = prior.as_deref().is_some_and(|old| old != delivery.epoch);
            if !reset {
                for offer in &page.offers {
                    record(&mut tx, id, offer).await?;
                }
                if let Some(key) = &links {
                    keep_links(&mut tx, key, id, &source_name, &page.offers).await?;
                }
            }
            sqlx::query("UPDATE release_collectors SET push_epoch=$2,push_cursor=$3,coverage=$4,rss_due=CASE WHEN $5 AND (last_snapshot IS NULL OR last_snapshot < now()-make_interval(mins=>interval_minutes)) THEN now() ELSE rss_due END,last_ok=now(),next_at=now()+interval '60 seconds',scan_started=NULL,gap_at=CASE WHEN $5 THEN coalesce(gap_at,now()) ELSE gap_at END WHERE source_id::text=$1").bind(id).bind(delivery.epoch).bind(if reset{0}else{delivery.cursor}).bind(delivery.state).bind(reset||delivery.gap).execute(&mut *tx).await?;
            tx.commit().await?;
            return Ok(true);
        }
        let old: Option<String> = row.get("anchor");
        let previous_head: Option<String> = row.get("pending_head");
        let head = previous_head.or_else(|| page.offers.first().map(|o| o.item_key.clone()));
        let overlap = old
            .as_ref()
            .is_some_and(|key| page.offers.iter().any(|o| &o.item_key == key));
        let full = page.has_more.unwrap_or(page.offers.len() >= 50);
        // The newest of all again, on a page further back: the indexer gives its first page whatever
        // is asked. A page with nothing on it is the end, whatever total the indexer names.
        let repeated = offset > 0
            && head
                .as_ref()
                .is_some_and(|key| page.offers.iter().any(|o| &o.item_key == key));
        let recover = old.is_some()
            && !overlap
            && full
            && !repeated
            && !page.offers.is_empty()
            && !too_long
            && offset < 5000
            && page.omitted == 0;
        let gap = old.is_some() && !overlap && !recover || page.omitted > 0 || page.malformed > 0;
        for offer in &page.offers {
            record(&mut tx, id, offer).await?
        }
        if let Some(key) = &links {
            keep_links(&mut tx, key, id, &source_name, &page.offers).await?;
        }
        let status = if gap {
            "Coverage gap"
        } else if recover {
            "Catching up"
        } else if overlap {
            "Overlap observed"
        } else {
            "Initial snapshot"
        };
        let fresh = old
            .as_ref()
            .and_then(|key| page.offers.iter().position(|o| &o.item_key == key));
        let last: Option<chrono::DateTime<chrono::Utc>> = row.get("last_snapshot");
        let next = match (fresh, last) {
            (Some(n), Some(last)) if !recover && !through => {
                let elapsed = (chrono::Utc::now() - last).num_seconds().max(1);
                (elapsed.saturating_mul(25) / i64::try_from(n.max(1)).unwrap_or(50))
                    .clamp(cadence, cadence.saturating_mul(4))
            }
            _ => cadence,
        };
        sqlx::query("UPDATE release_collectors SET coverage=$2,last_ok=now(),last_snapshot=now(),rss_due=now()+make_interval(secs=>CASE WHEN $4 THEN $3 ELSE greatest($3,21600::float8) END),next_at=CASE WHEN mode='announce' THEN now()+interval '60 seconds' ELSE now()+make_interval(secs=>$3) END,pending_head=CASE WHEN $4 THEN $5 END,anchor=CASE WHEN $4 THEN anchor WHEN $8 THEN anchor ELSE coalesce($5,anchor) END,page_offset=CASE WHEN $4 THEN $6 ELSE 0 END,scan_started=CASE WHEN $4 THEN scan_started END,gap_at=CASE WHEN $7 THEN coalesce(gap_at,scan_started,now()) ELSE gap_at END WHERE source_id::text=$1")
            .bind(id).bind(status).bind(next as f64).bind(recover).bind(head).bind(offset+page.offers.len() as i32).bind(gap).bind(page.malformed>0 || page.omitted>0).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(true)
    }
}

pub struct Projection(pub Arc<crate::search::Search>);
#[async_trait]
impl Handler for Projection {
    async fn run(&self, _: Cx) -> Result<Done, Failed> {
        self.0
            .index_releases()
            .await
            .map(|()| Done::from("Release search index updated"))
            .map_err(|e| Failed::from(e.to_string()))
    }
}

/// How long a feed may take to read back to where it stopped. What is older then is a gap.
const CATCH_UP_HOURS: i64 = 24;

/// Since when a feed that is read has brought nothing new (`c` its collector, `n` its source): a
/// day at least, and NULL for one read for less than a day. Such a feed answers every time and may
/// still be read at the wrong place, or its indexer stands still.
pub(crate) const QUIET: &str =
    "(SELECT CASE WHEN c.mode<>'off' AND c.last_ok>now()-interval '1 day'
      AND max(o.first_seen)<now()-interval '1 day' THEN max(o.first_seen) END
     FROM release_observations o WHERE o.source_id=n.id)";

/// Manual direct searches also contribute evidence to local replay, including rejected releases.
pub struct Remember {
    pub pool: PgPool,
    pub id: String,
    pub revision: i64,
    /// The source's name, as its offers show it.
    pub name: String,
    /// The key the offers' links are sealed with.
    pub sealer: feeds::Sealer,
    pub inner: Arc<dyn singularr_sdk::indexers::IndexerSource>,
}
#[async_trait]
impl singularr_sdk::indexers::IndexerSource for Remember {
    fn id(&self) -> &str {
        self.inner.id()
    }
    fn preferences(&self) -> singularr_sdk::indexers::IndexerPreferences {
        self.inner.preferences()
    }
    fn name(&self) -> &str {
        self.inner.name()
    }
    async fn inventory(
        &self,
    ) -> Result<singularr_sdk::indexers::IndexerInventory, singularr_sdk::kinds::EngineError> {
        self.inner.inventory().await
    }
    async fn recent(
        &self,
        offset: usize,
        limit: usize,
    ) -> Result<singularr_sdk::indexers::IndexerPage, singularr_sdk::kinds::EngineError> {
        self.inner.recent(offset, limit).await
    }
    async fn announcements(
        &self,
        after: i64,
        limit: usize,
    ) -> Result<singularr_sdk::indexers::IndexerPage, singularr_sdk::kinds::EngineError> {
        self.inner.announcements(after, limit).await
    }
    async fn search(
        &self,
        query: &singularr_sdk::indexers::IndexerQuery,
    ) -> Result<singularr_sdk::indexers::IndexerPage, singularr_sdk::kinds::EngineError> {
        let page = self.inner.search(query).await?;
        if !page.offers.is_empty() {
            self.save(&page.offers).await.map_err(|_| {
                singularr_sdk::kinds::EngineError::Outbound(OutboundError::AuthorityUnavailable)
            })?;
        }
        Ok(page)
    }
}
impl Remember {
    async fn save(&self, offers: &[IndexerOffer]) -> AppResult<()> {
        let mut tx = self.pool.begin().await?;
        let valid:Option<i64>=sqlx::query_scalar("SELECT revision FROM native_indexers WHERE id::text=$1 AND enabled AND revision=$2 FOR SHARE").bind(&self.id).bind(self.revision).fetch_optional(&mut *tx).await?;
        if valid.is_none() {
            return Err(AppError::bad_request(
                "Source settings changed during the search.",
            ));
        }
        sqlx::query("SELECT pg_advisory_xact_lock(47500381)")
            .execute(&mut *tx)
            .await?;
        for offer in offers {
            record(&mut tx, &self.id, offer).await?
        }
        if let Some(key) = self.sealer.key(true) {
            keep_links(&mut tx, &key, &self.id, &self.name, offers).await?;
        }
        tx.commit().await?;
        Ok(())
    }
}
