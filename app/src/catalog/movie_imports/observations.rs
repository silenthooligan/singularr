//! Observation records for the owner. A successful automatic check is
//! evidence of one read. Neither a week nor a preview authorizes a write.
use super::{
    APPROVAL, EDITIONS, FIELDS, GROUPS, MINIMUM, PERCENT, PROFILES, RUNTIME, approval_target,
    configured,
};
use crate::catalog::ingest::hash_json;
use crate::core::config::ArrKind;
use crate::settings::Settings;
use chrono::{DateTime, Utc};
use sqlx::{PgConnection, PgPool};
use std::collections::BTreeMap;

type Changes = BTreeMap<String, (i64, Option<DateTime<Utc>>)>;
type Inventories = BTreeMap<String, i64>;

async fn inventories(conn: &mut PgConnection) -> Result<Inventories, sqlx::Error> {
    Ok(sqlx::query_as::<_, (String, i64)>(
        "SELECT identity_hash,generation FROM movie_rule_sources",
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .collect())
}

fn manager_identity(manager: &crate::core::config::ArrConfig) -> String {
    hash_json(&("movies", &manager.id, &manager.url, &manager.library))
}

fn site_identity(id: &str, url: &str) -> String {
    hash_json(&("requests", id, url))
}

/// Include the last change even when a reset removed the settings row.
/// This prevents enabling an identical choice from reviving earlier counts.
async fn changes(conn: &mut PgConnection) -> Result<Changes, sqlx::Error> {
    let rows = sqlx::query_as::<_, (String, i64, Option<DateTime<Utc>>)>(
        "SELECT field, COALESCE((SELECT max(id) FROM events WHERE subject_type='setting'
             AND subject_id=field AND kind='setting_changed'),0),s.saved_at
         FROM unnest($1::text[]) AS keys(field)
         LEFT JOIN settings s ON s.scope='instance' AND s.key=field",
    )
    .bind(&FIELDS[..])
    .fetch_all(conn)
    .await?;
    Ok(rows.into_iter().map(|(k, id, at)| (k, (id, at))).collect())
}

struct Check {
    source: String,
    manager: String,
    catalog: String,
    requests: Option<String>,
    rule: &'static str,
    keys: &'static [&'static str],
    settings: String,
}
impl Check {
    fn revision(&self, changes: &Changes, inventories: &Inventories) -> Option<String> {
        // An approval compares a request with the selected movie catalog.
        // Both inventories must be current for the whole read.
        let catalog = inventories.get(&self.catalog)?;
        let requests = match &self.requests {
            Some(site) => Some(inventories.get(site)?),
            None => None,
        };
        let saves: Vec<_> = self.keys.iter().map(|k| changes.get(*k)).collect();
        Some(hash_json(&(&self.settings, saves, catalog, requests)))
    }
}

/// Build identities from effective choices, including the manager's library
/// and the configured endpoints. No address, mapping or folder is returned.
fn configured_checks(s: &Settings) -> Vec<Check> {
    let mut checks = Vec::new();
    let config = s.config();
    let approval = approval_target(config, &s.value(APPROVAL)).ok().flatten();
    let movies = configured(s).is_some();
    let mapped = |k| s.value(k).as_array().is_some_and(|v| !v.is_empty());
    for m in config
        .arrs
        .iter()
        .filter(|m| m.kind == ArrKind::Radarr && m.configured())
    {
        let mut add = |source: &str,
                       site: Option<&str>,
                       rule: &'static str,
                       keys: &'static [&'static str]| {
            let values: Vec<_> = keys.iter().map(|k| s.value(k)).collect();
            let settings = hash_json(&(&m.url, &m.library, site, values));
            checks.push(Check {
                source: source.to_owned(),
                manager: m.id.clone(),
                catalog: manager_identity(m),
                requests: site.map(|url| site_identity(source, url)),
                rule,
                keys,
                settings,
            });
        };
        if movies {
            if s.value(RUNTIME) == true {
                add(&m.id, None, "runtime", &[RUNTIME, MINIMUM, PERCENT]);
            }
            if mapped(PROFILES) {
                add(&m.id, None, "folder", &[PROFILES]);
            }
            if mapped(GROUPS) || mapped(EDITIONS) {
                add(&m.id, None, "tags", &[GROUPS, EDITIONS]);
            }
        }
        if approval.as_ref().is_some_and(|a| a.manager == m.id) {
            for site in config.seerr.iter().filter(|x| x.configured()) {
                add(&site.id, Some(&site.url), "approval4k", &[APPROVAL]);
            }
        }
    }
    checks
}

pub(crate) struct Pass {
    source: String,
    identity: String,
    approval: bool,
    pub initial: bool,
    changes: Changes,
    inventories: Inventories,
    checks: Vec<Check>,
    pub previews: usize,
}

impl Pass {
    /// Snapshot the effective settings before the scheduled read. Manual jobs
    /// still preview the usual changes but cannot extend a period.
    pub async fn start(
        pool: &PgPool,
        settings: &Settings,
        job: i64,
        source: &str,
        approval: bool,
        inventoried: bool,
    ) -> Result<Option<Self>, sqlx::Error> {
        let config = settings.config();
        let identity = if approval {
            config
                .seerr
                .iter()
                .find(|s| s.id == source && s.configured())
                .map(|s| site_identity(&s.id, &s.url))
        } else {
            config
                .arrs
                .iter()
                .find(|m| m.id == source && m.kind == ArrKind::Radarr && m.configured())
                .map(manager_identity)
        };
        let Some(identity) = identity else {
            return Ok(None);
        };
        let mut pass = Self {
            source: source.to_owned(),
            identity,
            approval,
            initial: !inventoried,
            changes: Changes::new(),
            inventories: Inventories::new(),
            checks: Vec::new(),
            previews: 0,
        };
        let mut conn = pool.acquire().await?;
        if !inventoried
            || !sqlx::query_scalar::<_, bool>(
                "SELECT automatic FROM jobs WHERE id=$1 AND state='running'",
            )
            .bind(job)
            .fetch_optional(&mut *conn)
            .await?
            .unwrap_or(false)
        {
            return Ok(Some(pass));
        }
        pass.changes = changes(&mut conn).await?;
        pass.inventories = inventories(&mut conn).await?;
        drop(conn);
        pass.checks = settings
            .with_fresh_instance(pool, configured_checks)
            .await?
            .into_iter()
            .filter(|c| c.source == source && (c.rule == "approval4k") == approval)
            .collect();
        Ok(Some(pass))
    }

    /// Commit with the successful job under its lease. If one setting changed
    /// during the read, only the unaffected rules can keep their evidence.
    pub async fn finish(&self, conn: &mut PgConnection) -> Result<(), sqlx::Error> {
        // The first complete inventory identifies the service. Returning to
        // an old endpoint starts a new period too. A manual inventory can
        // establish this baseline but cannot earn a read.
        // The app has one request inventory and a distinct title inventory
        // for each movie manager. Changing the active request connector
        // invalidates its predecessor, even when the addresses match.
        let inventory = if self.approval {
            "requests".to_owned()
        } else {
            format!("titles:{}", self.source)
        };
        let initialized = sqlx::query(
            "INSERT INTO movie_rule_sources AS prior
                 (inventory,source,identity_hash,marker,site,pass)
             VALUES ($1,$2,$3,$4,$5,$6)
             ON CONFLICT (inventory) DO UPDATE SET source=EXCLUDED.source,
                 identity_hash=EXCLUDED.identity_hash, generation=EXCLUDED.generation
             WHERE prior.identity_hash<>EXCLUDED.identity_hash OR $7",
        )
        .bind(&inventory)
        .bind(&self.source)
        .bind(&self.identity)
        .bind((!self.approval).then_some(crate::lifecycle::claims::FILES_FULL_AT))
        .bind(self.approval.then_some(crate::engines::seerr::SITE))
        .bind(self.approval.then_some(crate::requests::store::REQUESTS))
        .bind(self.initial)
        .execute(&mut *conn)
        .await?
        .rows_affected();
        if initialized > 0 || self.checks.is_empty() {
            return Ok(());
        }
        let current = inventories(conn).await?;
        let now = changes(conn).await?;
        for c in &self.checks {
            let Some(revision) = c.revision(&self.changes, &self.inventories) else {
                continue;
            };
            if c.revision(&now, &current).as_ref() != Some(&revision) {
                continue;
            }
            sqlx::query(
                "INSERT INTO movie_rule_observations AS previous
                 (source,manager,rule,revision,first_at,last_at,largest_gap_seconds,passes,previews)
                 VALUES ($1,$2,$3,$4,now(),now(),0,1,$5)
                 ON CONFLICT (source,manager,rule) DO UPDATE SET
                   revision=EXCLUDED.revision,
                   first_at=CASE WHEN previous.revision=$4 THEN previous.first_at ELSE now() END,
                   last_at=now(),
                   largest_gap_seconds=CASE WHEN previous.revision=$4
                     THEN greatest(previous.largest_gap_seconds,ceil(extract(epoch FROM now()-previous.last_at))::bigint)
                     ELSE 0 END,
                   passes=CASE WHEN previous.revision=$4 THEN previous.passes+1 ELSE 1 END,
                   previews=CASE WHEN previous.revision=$4 THEN previous.previews+$5 ELSE $5 END
                 WHERE previous.last_at<now()"
            ).bind(&c.source).bind(&c.manager).bind(c.rule).bind(&revision)
            .bind(self.previews as i64).execute(&mut *conn).await?;
        }
        Ok(())
    }
}

#[derive(serde::Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Observation {
    source: String,
    manager: String,
    rule: String,
    first_at: Option<DateTime<Utc>>,
    last_at: Option<DateTime<Utc>>,
    largest_gap_seconds: i64,
    passes: i64,
    previews: i64,
}

#[derive(sqlx::FromRow)]
struct Recorded {
    first_at: DateTime<Utc>,
    last_at: DateTime<Utc>,
    largest_gap_seconds: i64,
    passes: i64,
    previews: i64,
}

/// Only show active rules for currently configured integrations. Older
/// evidence cannot count for a new revision even before its first pass.
pub(crate) async fn current(
    pool: &PgPool,
    settings: &Settings,
) -> Result<Vec<Observation>, sqlx::Error> {
    let before = changes(&mut *pool.acquire().await?).await?;
    let checks = settings
        .with_fresh_instance(pool, configured_checks)
        .await?;
    let mut conn = pool.acquire().await?;
    let current = inventories(&mut conn).await?;
    let mut rows = Vec::new();
    for c in checks {
        let recorded=sqlx::query_as::<_,Recorded>(
            "SELECT first_at,last_at,largest_gap_seconds,passes,previews FROM movie_rule_observations
             WHERE source=$1 AND manager=$2 AND rule=$3 AND revision=$4"
        ).bind(&c.source).bind(&c.manager).bind(c.rule).bind(c.revision(&before, &current))
        .fetch_optional(&mut *conn).await?;
        rows.push(Observation {
            source: c.source,
            manager: c.manager,
            rule: c.rule.into(),
            first_at: recorded.as_ref().map(|r| r.first_at),
            last_at: recorded.as_ref().map(|r| r.last_at),
            largest_gap_seconds: recorded.as_ref().map_or(0, |r| r.largest_gap_seconds),
            passes: recorded.as_ref().map_or(0, |r| r.passes),
            previews: recorded.as_ref().map_or(0, |r| r.previews),
        });
    }
    if before != changes(&mut conn).await? || current != inventories(&mut conn).await? {
        return Err(sqlx::Error::Protocol(
            "Movie import settings or inventories changed during the read".into(),
        ));
    }
    Ok(rows)
}
