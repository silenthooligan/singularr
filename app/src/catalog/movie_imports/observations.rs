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

/// Only identifiers and coarse states belong in the review. Never return
/// a configured path, endpoint, raw setting or scheduler error.
#[derive(serde::Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
enum MovieCheckNotice {
    Off,
    InvalidSettings,
    MissingRadarr,
    MissingSeerr,
    MovieInventory,
    RequestInventory,
    MovieScheduleMissing,
    RequestScheduleMissing,
    MovieSchedulePaused,
    RequestSchedulePaused,
    MovieReadFailed,
    RequestReadFailed,
    RequestReadIncomplete,
}

#[derive(serde::Serialize, utoipa::ToSchema)]
struct MovieCheckRow {
    rule: String,
    notices: Vec<MovieCheckNotice>,
    observation: Option<Observation>,
}

#[derive(serde::Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MovieCheckReview {
    as_of: DateTime<Utc>,
    checks: Vec<MovieCheckRow>,
}

/// Project missing choices under the same settings lock as the active rules.
/// One inactive row per rule, regardless of how many managers are available.
fn inactive(s: &Settings, active: &[Check]) -> Vec<MovieCheckRow> {
    use MovieCheckNotice::*;
    let config = s.config();
    let movies = config
        .arrs
        .iter()
        .any(|m| m.kind == ArrKind::Radarr && m.configured());
    let requests = config.seerr.iter().any(|site| site.configured());
    let empty = |key| s.value(key).as_array().is_some_and(Vec::is_empty);
    let mut rows = Vec::new();
    for (rule, off) in [
        ("runtime", s.value(RUNTIME) == false),
        ("folder", empty(PROFILES)),
        ("tags", empty(GROUPS) && empty(EDITIONS)),
        ("approval4k", empty(APPROVAL)),
    ] {
        if active.iter().any(|c| c.rule == rule) {
            continue;
        }
        let mut notices = Vec::new();
        if off {
            notices.push(Off);
        } else if (rule == "approval4k"
            && movies
            && approval_target(config, &s.value(APPROVAL)).is_err())
            || (rule != "approval4k" && configured(s).is_none())
        {
            notices.push(InvalidSettings);
        }
        if !movies {
            notices.push(MissingRadarr);
        }
        if rule == "approval4k" && !requests {
            notices.push(MissingSeerr);
        }
        rows.push(MovieCheckRow {
            rule: rule.into(),
            notices,
            observation: None,
        });
    }
    rows
}

#[derive(sqlx::FromRow)]
struct Schedule {
    key: String,
    enabled: bool,
    failed: bool,
    incomplete: bool,
}

type Schedules = BTreeMap<String, Schedule>;

fn notices(c: &Check, generations: &Inventories, schedules: &Schedules) -> Vec<MovieCheckNotice> {
    use MovieCheckNotice::*;
    let mut notices = Vec::new();
    let mut inspect = |key: String, inventory: &str, approval: bool| {
        match schedules.get(&key) {
            None => notices.push(if approval {
                RequestScheduleMissing
            } else {
                MovieScheduleMissing
            }),
            Some(s) if !s.enabled => notices.push(if approval {
                RequestSchedulePaused
            } else {
                MovieSchedulePaused
            }),
            Some(s) if s.failed => notices.push(if approval {
                RequestReadFailed
            } else {
                MovieReadFailed
            }),
            Some(s) if approval && s.incomplete => notices.push(RequestReadIncomplete),
            Some(_) => {}
        }
        if !generations.contains_key(inventory) {
            notices.push(if approval {
                RequestInventory
            } else {
                MovieInventory
            });
        }
    };
    inspect(format!("{}:titles", c.manager), &c.catalog, false);
    if let Some(site) = &c.requests {
        inspect(format!("{}:requests", c.source), site, true);
    }
    notices
}

/// Only show active rules for currently configured integrations. Older
/// evidence cannot count for a new revision even before its first pass.
pub(crate) async fn current(
    pool: &PgPool,
    settings: &Settings,
) -> Result<Vec<Observation>, sqlx::Error> {
    Ok(read(pool, settings, false)
        .await?
        .checks
        .into_iter()
        .filter_map(|row| row.observation)
        .collect())
}

pub(crate) async fn review(
    pool: &PgPool,
    settings: &Settings,
) -> Result<MovieCheckReview, sqlx::Error> {
    read(pool, settings, true).await
}

async fn read(
    pool: &PgPool,
    settings: &Settings,
    setup: bool,
) -> Result<MovieCheckReview, sqlx::Error> {
    let before = changes(&mut *pool.acquire().await?).await?;
    let (checks, inactive) = settings
        .with_fresh_instance(pool, |s| {
            let checks = configured_checks(s);
            let inactive = if setup {
                inactive(s, &checks)
            } else {
                Vec::new()
            };
            (checks, inactive)
        })
        .await?;
    // Each row and the schedule beside it must describe the same instant,
    // even if a job commits while the owner is reading several managers.
    let mut conn = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *conn)
        .await?;
    let as_of = sqlx::query_scalar::<_, DateTime<Utc>>("SELECT statement_timestamp()")
        .fetch_one(&mut *conn)
        .await?;
    let current = inventories(&mut conn).await?;
    let mut schedules = Schedules::new();
    if setup && !checks.is_empty() {
        let mut keys = Vec::new();
        for c in &checks {
            keys.push(format!("{}:titles", c.manager));
            if c.requests.is_some() {
                keys.push(format!("{}:requests", c.source));
            }
        }
        // A partial listing can finish successfully. Read only the flag,
        // falling back to the two counters recorded by older installations.
        let states = sqlx::query_as::<_, Schedule>(
            "SELECT j.key,j.enabled,j.failures>0 AS failed,
                    COALESCE(e.counts->>'incomplete_request_reads'='1',
                             e.counts @? '$.unreadable ? (@ > 0)' OR
                             e.counts @? '$.removals_on_hold ? (@ > 0)',false) AS incomplete
             FROM job_schedules j
             LEFT JOIN engine_state e ON e.engine=j.integration AND j.kind='requests.pass'
             WHERE j.key=ANY($1)",
        )
        .bind(&keys)
        .fetch_all(&mut *conn)
        .await?;
        schedules.extend(states.into_iter().map(|s| (s.key.clone(), s)));
    }
    let mut rows = Vec::new();
    for c in checks {
        let recorded = sqlx::query_as::<_, Recorded>(
            "SELECT first_at,last_at,largest_gap_seconds,passes,previews FROM movie_rule_observations
             WHERE source=$1 AND manager=$2 AND rule=$3 AND revision=$4",
        )
        .bind(&c.source)
        .bind(&c.manager)
        .bind(c.rule)
        .bind(c.revision(&before, &current))
        .fetch_optional(&mut *conn)
        .await?;
        let notices = if setup {
            notices(&c, &current, &schedules)
        } else {
            Vec::new()
        };
        rows.push(MovieCheckRow {
            rule: c.rule.into(),
            notices,
            observation: Some(Observation {
                source: c.source,
                manager: c.manager,
                rule: c.rule.into(),
                first_at: recorded.as_ref().map(|r| r.first_at),
                last_at: recorded.as_ref().map(|r| r.last_at),
                largest_gap_seconds: recorded.as_ref().map_or(0, |r| r.largest_gap_seconds),
                passes: recorded.as_ref().map_or(0, |r| r.passes),
                previews: recorded.as_ref().map_or(0, |r| r.previews),
            }),
        });
    }
    conn.commit().await?;
    let mut conn = pool.acquire().await?;
    if before != changes(&mut conn).await? || current != inventories(&mut conn).await? {
        return Err(sqlx::Error::Protocol(
            "Movie import settings or inventories changed during the read".into(),
        ));
    }
    rows.extend(inactive);
    Ok(MovieCheckReview {
        as_of,
        checks: rows,
    })
}
