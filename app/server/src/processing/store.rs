//! SQL over `processing_runs`, over the processing rules (`processing_rules`, their versions,
//! their log and the place their pass stands in the journal), and over the processing
//! controller's flows (`processing_flows`, their versions, and what was applied to Tdarr).

use super::model::{
    FlowStat, IMPORTED, MarkRow, Moment, OPEN_STATES, Run, RunFilter, STAGED, StateFilter,
    StoredCounts, WAITING, WORKING,
};
use super::rules::{LogRow, NewLog, RuleBody, RuleRow};
use chrono::{DateTime, Utc};
use sqlx::types::Json;
use sqlx::{PgConnection, PgPool, Postgres, QueryBuilder};

/// A run without the job as the service gave it (`raw`), which only one run at a time is read
/// with.
const SELECT: &str = "SELECT r.id, r.integration, r.job_id, r.flow, r.trigger_text, r.state,
        r.created_at, r.updated_at, r.finished_at, r.queue_path, r.source_path, r.source_size,
        r.output_path, r.output_size, r.result_path, r.result_size, r.manager_file_id,
        r.replaced, r.detail, r.events, r.title_id, r.season_number, r.episode_number,
        r.first_seen_at, r.last_seen_at, r.controller, r.trial, r.flow_key, r.flow_name, r.flow_version, r.class,
        r.run_folder, r.root, r.library, r.requested_by, r.handed_at, r.seen_in_tdarr_at,
        r.failed_step, r.failure, r.act_id, r.cancel_asked_at, r.folder_removed_at,
        r.record_removed_at, r.files_unwanted_at, r.record_first,
        r.plan #> '{frame,recording}' IS NOT NULL AS recording
     FROM processing_runs r";

fn open_states() -> Vec<String> {
    OPEN_STATES.iter().map(|s| s.to_string()).collect()
}

/// What is stored of a run that decides whether a pass writes it again, and whether it closed
/// since.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Known {
    pub id: String,
    pub fingerprint: String,
    pub state: String,
    pub title_id: Option<i64>,
    pub season_number: Option<i32>,
    pub episode_number: Option<i32>,
    pub last_seen_at: DateTime<Utc>,
}

/// The stored runs with these ids.
pub async fn known(pool: &PgPool, ids: &[String]) -> Result<Vec<Known>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as::<_, Known>(
        "SELECT id, fingerprint, state, title_id, season_number, episode_number, last_seen_at
         FROM processing_runs WHERE id = ANY($1)",
    )
    .bind(ids.to_vec())
    .fetch_all(pool)
    .await
}

/// Insert a run, or write again everything a listing says about it. `first_seen_at` stays.
pub async fn upsert(
    conn: &mut PgConnection,
    run: &Run,
    fingerprint: &str,
    raw: &serde_json::Value,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO processing_runs (id, integration, job_id, flow, trigger_text, state,
                                      created_at, updated_at, finished_at, queue_path,
                                      source_path, source_size, output_path, output_size,
                                      result_path, result_size, manager_file_id, replaced,
                                      detail, events, raw, title_id, season_number,
                                      episode_number, fingerprint)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18,
                 $19, $20, $21, $22, $23, $24, $25)
         ON CONFLICT (id) DO UPDATE SET
             flow = EXCLUDED.flow, trigger_text = EXCLUDED.trigger_text, state = EXCLUDED.state,
             created_at = EXCLUDED.created_at, updated_at = EXCLUDED.updated_at,
             finished_at = EXCLUDED.finished_at, queue_path = EXCLUDED.queue_path,
             source_path = EXCLUDED.source_path, source_size = EXCLUDED.source_size,
             output_path = EXCLUDED.output_path, output_size = EXCLUDED.output_size,
             result_path = EXCLUDED.result_path, result_size = EXCLUDED.result_size,
             manager_file_id = EXCLUDED.manager_file_id, replaced = EXCLUDED.replaced,
             detail = EXCLUDED.detail, events = EXCLUDED.events, raw = EXCLUDED.raw,
             title_id = EXCLUDED.title_id, season_number = EXCLUDED.season_number,
             episode_number = EXCLUDED.episode_number, fingerprint = EXCLUDED.fingerprint,
             last_seen_at = now()",
    )
    .bind(&run.id)
    .bind(&run.integration)
    .bind(&run.job_id)
    .bind(&run.flow)
    .bind(&run.trigger)
    .bind(&run.state)
    .bind(run.created_at)
    .bind(run.updated_at)
    .bind(run.finished_at)
    .bind(&run.queue_path)
    .bind(&run.source_path)
    .bind(run.source_size)
    .bind(&run.output_path)
    .bind(run.output_size)
    .bind(&run.result_path)
    .bind(run.result_size)
    .bind(run.manager_file_id)
    .bind(Json(&run.replaced))
    .bind(&run.detail)
    .bind(Json(&run.events))
    .bind(raw)
    .bind(run.title_id)
    .bind(run.season)
    .bind(run.episode)
    .bind(fingerprint)
    .execute(conn)
    .await
    .map(|_| ())
}

/// Say that a pass listed these runs, which it had no reason to write again.
pub async fn touch(conn: &mut PgConnection, ids: &[String]) -> Result<u64, sqlx::Error> {
    if ids.is_empty() {
        return Ok(0);
    }
    sqlx::query("UPDATE processing_runs SET last_seen_at = now() WHERE id = ANY($1)")
        .bind(ids)
        .execute(conn)
        .await
        .map(|r| r.rows_affected())
}

/// How many runs of one integration are stored, and how many of them are open.
pub async fn totals(pool: &PgPool, integration: &str) -> Result<(i64, i64), sqlx::Error> {
    sqlx::query_as::<_, (i64, i64)>(
        "SELECT count(*), count(*) FILTER (WHERE state = ANY($2))
         FROM processing_runs WHERE integration = $1",
    )
    .bind(integration)
    .bind(open_states())
    .fetch_one(pool)
    .await
}

/// A word as an `ILIKE` pattern that matches it anywhere.
fn like(word: &str) -> String {
    format!(
        "%{}%",
        word.replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_")
    )
}

fn filters(qb: &mut QueryBuilder<Postgres>, f: &RunFilter, moment: &Moment) {
    qb.push(" WHERE true");
    if f.hide_recordings {
        qb.push(" AND r.plan #> '{frame,recording}' IS NULL");
    }
    match &f.state {
        None => {}
        Some(StateFilter::Open) => {
            qb.push(" AND r.state = ANY(")
                .push_bind(open_states())
                .push(")");
        }
        Some(StateFilter::Closed) => {
            qb.push(" AND NOT (r.state = ANY(")
                .push_bind(open_states())
                .push("))");
        }
        // A service's staged run a worker is on, or a controller run that stores it.
        Some(StateFilter::Working) => {
            qb.push(" AND ((NOT r.controller AND r.state = ")
                .push_bind(STAGED)
                .push(" AND r.queue_path = ANY(")
                .push_bind(moment.busy_paths.clone())
                .push(")) OR (r.controller AND r.state = ")
                .push_bind(WORKING)
                .push("))");
        }
        // A run without a queue path has no worker on it: the comparison is then unknown,
        // which counts as no. A controller run waits staged, or waiting in Tdarr.
        Some(StateFilter::Waiting) => {
            qb.push(" AND ((NOT r.controller AND r.state = ")
                .push_bind(STAGED)
                .push(" AND NOT COALESCE(r.queue_path = ANY(")
                .push_bind(moment.busy_paths.clone())
                .push("), false)) OR (r.controller AND r.state = ANY(")
                .push_bind(vec![STAGED.to_string(), WAITING.to_string()])
                .push(")))");
        }
        // A controller run is never stuck this way: Tdarr losing it fails it as lost.
        Some(StateFilter::Stuck) => {
            qb.push(" AND NOT r.controller AND r.state = ANY(")
                .push_bind(open_states())
                .push(") AND r.created_at < ")
                .push_bind(moment.stuck_before)
                .push(" AND NOT COALESCE(r.state = ")
                .push_bind(STAGED)
                .push(" AND r.queue_path = ANY(")
                .push_bind(moment.busy_paths.clone())
                .push("), false)");
        }
        Some(StateFilter::Is(state)) => {
            qb.push(" AND r.state = ").push_bind(state.clone());
        }
    }
    if let Some(flows) = &f.flows {
        qb.push(" AND r.flow = ANY(")
            .push_bind(flows.clone())
            .push(")");
    }
    if let Some(integration) = &f.integration {
        qb.push(" AND r.integration = ")
            .push_bind(integration.clone());
    }
    if let Some(titles) = &f.titles {
        qb.push(" AND r.title_id = ANY(")
            .push_bind(titles.clone())
            .push(")");
    }
    // Each word is in the name of the source, of what the worker made, or of the result. The
    // name is the path after its last separator.
    for word in &f.words {
        let pattern = like(word);
        qb.push(" AND (");
        for (i, column) in ["r.source_path", "r.output_path", "r.result_path"]
            .into_iter()
            .enumerate()
        {
            if i > 0 {
                qb.push(" OR ");
            }
            qb.push("regexp_replace(")
                .push(column)
                .push(r", '^.*[/\\]', '') ILIKE ")
                .push_bind(pattern.clone());
        }
        qb.push(")");
    }
}

/// The runs a filter asks for, newest first, with how many there are in all.
pub async fn list(
    pool: &PgPool,
    f: &RunFilter,
    moment: &Moment,
    limit: i64,
    offset: i64,
) -> Result<(Vec<Run>, i64), sqlx::Error> {
    let mut count = QueryBuilder::<Postgres>::new("SELECT count(*) FROM processing_runs r");
    filters(&mut count, f, moment);
    let total: i64 = count.build_query_scalar().fetch_one(pool).await?;

    let mut list = QueryBuilder::<Postgres>::new(SELECT);
    filters(&mut list, f, moment);
    list.push(" ORDER BY r.created_at DESC, r.id DESC LIMIT ")
        .push_bind(limit)
        .push(" OFFSET ")
        .push_bind(offset);
    let rows = list.build_query_as::<Run>().fetch_all(pool).await?;
    Ok((rows, total))
}

/// Keep the worker's projections of the queue private too. A worker can
/// report a path before a pass has linked it to a run or after it closes.
#[derive(Default)]
pub struct RecordingFiles {
    paths: std::collections::HashSet<String>,
    // Tdarr can give the working copy in its cache. Its basename is
    // sufficient to hide a possible match, never to authorize a change.
    recent: std::collections::HashMap<String, Vec<String>>,
}
impl RecordingFiles {
    pub fn private(&self, service: &str, path: Option<&str>) -> bool {
        let recent = self.recent.get(service);
        match path.map(str::trim).filter(|s| !s.is_empty()) {
            Some(p) if std::path::Path::new(p).is_absolute() => {
                self.paths.contains(p)
                    || recent.is_some_and(|paths| {
                        paths
                            .iter()
                            .any(|q| super::model::file_name(q) == super::model::file_name(p))
                    })
            }
            _ => recent.is_some(),
        }
    }

    /// A cache path and container can both change. Unless the worker's
    /// records distinguish these jobs, the key cannot see a busy worker.
    pub fn private_worker(
        &self,
        service: &str,
        worker: &crate::engines::ProcessorWorker,
        files: &[super::model::LiveFile],
    ) -> bool {
        if self.private(service, worker.file.as_deref()) {
            return true;
        }
        self.recent.get(service).is_some_and(|paths| {
            paths.iter().any(|q| {
                let known = files
                    .iter()
                    .find(|f| f.service == service && f.path == *q)
                    .and_then(|f| f.file.as_ref())
                    .and_then(|f| f.footprint.as_deref());
                !matches!((known,worker.footprint.as_deref()),(Some(a),Some(b)) if a!=b)
            })
        })
    }
    pub fn recent(&self, service: &str) -> &[String] {
        self.recent
            .get(service)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }
}

pub async fn recording_files(
    pool: &PgPool,
    paths: Vec<&str>,
    snapshot: Option<DateTime<Utc>>,
) -> Result<RecordingFiles, sqlx::Error> {
    let mut files = RecordingFiles::default();
    // Include every run that could be in the oldest supplied snapshot.
    // Allow a minute for a final delayed worker report and clock skew.
    for (service,path,recent) in sqlx::query_as::<_,(String,String,bool)>(
        "SELECT integration,queue_path,recent FROM (
           SELECT integration,queue_path,state=ANY($1) OR finished_at IS NULL OR
              finished_at >= LEAST(now(),$3::timestamptz) - interval '1 minute' AS recent
           FROM processing_runs WHERE queue_path IS NOT NULL AND plan #> '{frame,recording}' IS NOT NULL
         ) recordings WHERE recent OR queue_path=ANY($2)",
    )
    .bind(open_states())
    .bind(paths.into_iter().map(str::trim).collect::<Vec<_>>())
    .bind(snapshot)
    .fetch_all(pool)
    .await?
    {
        if recent{
            files.recent.entry(service).or_default().push(path.clone());
        }
        files.paths.insert(path);
    }
    Ok(files)
}

/// Every open run, oldest first.
pub async fn open(pool: &PgPool) -> Result<Vec<Run>, sqlx::Error> {
    sqlx::query_as::<_, Run>(sqlx::AssertSqlSafe(format!(
        "{SELECT} WHERE r.state = ANY($1) ORDER BY r.created_at, r.id"
    )))
    .bind(open_states())
    .fetch_all(pool)
    .await
}

/// The closed runs that closed last.
pub async fn recent_closed(pool: &PgPool, limit: i64) -> Result<Vec<Run>, sqlx::Error> {
    sqlx::query_as::<_, Run>(sqlx::AssertSqlSafe(format!(
        "{SELECT} WHERE NOT (r.state = ANY($1))
         ORDER BY COALESCE(r.finished_at, r.updated_at, r.created_at) DESC, r.id DESC LIMIT $2"
    )))
    .bind(open_states())
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// The runs in one of these states that closed at or after `since`, the last to close first.
pub async fn closed_since(
    pool: &PgPool,
    states: &[&str],
    since: DateTime<Utc>,
    limit: i64,
) -> Result<Vec<Run>, sqlx::Error> {
    let states: Vec<String> = states.iter().map(|s| s.to_string()).collect();
    sqlx::query_as::<_, Run>(sqlx::AssertSqlSafe(format!(
        "{SELECT} WHERE r.state = ANY($1) AND r.finished_at >= $2
         ORDER BY r.finished_at DESC, r.id DESC LIMIT $3"
    )))
    .bind(states)
    .bind(since)
    .bind(limit)
    .fetch_all(pool)
    .await
}

pub async fn one(pool: &PgPool, id: &str) -> Result<Option<Run>, sqlx::Error> {
    sqlx::query_as::<_, Run>(sqlx::AssertSqlSafe(format!("{SELECT} WHERE r.id = $1")))
        .bind(id)
        .fetch_optional(pool)
        .await
}

/// The service's own ids of the open runs of one integration, the oldest first, at most
/// `limit`: the jobs a pass asks its service about by id when a listing did not carry them.
pub async fn open_job_ids(
    pool: &PgPool,
    integration: &str,
    limit: i64,
) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar::<_, String>(
        "SELECT job_id FROM processing_runs
         WHERE integration = $1 AND state = ANY($2)
         ORDER BY created_at, id LIMIT $3",
    )
    .bind(integration)
    .bind(open_states())
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// The newest open run of one integration that was staged from this file, by its id.
pub async fn open_of_source(
    pool: &PgPool,
    integration: &str,
    source_path: &str,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar::<_, String>(
        "SELECT id FROM processing_runs
         WHERE integration = $1 AND source_path = $2 AND state = ANY($3)
         ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(integration)
    .bind(source_path)
    .bind(open_states())
    .fetch_optional(pool)
    .await
}

/// The open runs of one integration that started before `before` and were never seen stuck,
/// the oldest first: the runs that may have gone stuck since they were last looked at.
pub async fn stuck_candidates(
    pool: &PgPool,
    integration: &str,
    before: DateTime<Utc>,
    limit: i64,
) -> Result<Vec<Run>, sqlx::Error> {
    sqlx::query_as::<_, Run>(sqlx::AssertSqlSafe(format!(
        "{SELECT} WHERE r.integration = $1 AND r.state = ANY($2) AND r.created_at < $3
           AND r.stuck_noted_at IS NULL AND NOT r.controller
         ORDER BY r.created_at, r.id LIMIT $4"
    )))
    .bind(integration)
    .bind(open_states())
    .bind(before)
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// Mark runs as seen stuck. Returns the ids this marked: a run is marked once.
pub async fn note_stuck(
    conn: &mut PgConnection,
    ids: &[String],
    at: DateTime<Utc>,
) -> Result<Vec<String>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_scalar::<_, String>(
        "UPDATE processing_runs SET stuck_noted_at = $2
         WHERE id = ANY($1) AND stuck_noted_at IS NULL
         RETURNING id",
    )
    .bind(ids)
    .bind(at)
    .fetch_all(conn)
    .await
}

/// A run's job exactly as its service gave it.
pub async fn raw(pool: &PgPool, id: &str) -> Result<Option<serde_json::Value>, sqlx::Error> {
    sqlx::query_scalar::<_, serde_json::Value>("SELECT raw FROM processing_runs WHERE id = $1")
        .bind(id)
        .fetch_optional(pool)
        .await
}

/// The newest runs linked to a title.
pub async fn of_title(pool: &PgPool, title_id: i64, limit: i64) -> Result<Vec<Run>, sqlx::Error> {
    sqlx::query_as::<_, Run>(sqlx::AssertSqlSafe(format!(
        "{SELECT} WHERE r.title_id = $1 ORDER BY r.created_at DESC, r.id DESC LIMIT $2"
    )))
    .bind(title_id)
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// How many runs are linked to a title, and how many of them are open.
pub async fn title_counts(pool: &PgPool, title_id: i64) -> Result<(i64, i64), sqlx::Error> {
    sqlx::query_as::<_, (i64, i64)>(
        "SELECT count(*), count(*) FILTER (WHERE state = ANY($2))
         FROM processing_runs WHERE title_id = $1",
    )
    .bind(title_id)
    .bind(open_states())
    .fetch_one(pool)
    .await
}

/// The runs of a title that mark one of its files, newest first: the imported ones (by their
/// result) and the open ones (by their source).
pub async fn marks(pool: &PgPool, title_id: i64) -> Result<Vec<MarkRow>, sqlx::Error> {
    sqlx::query_as::<_, MarkRow>(
        "SELECT id, state, source_path, result_path FROM processing_runs
         WHERE title_id = $1 AND (state = $2 OR state = ANY($3))
         ORDER BY created_at DESC, id DESC",
    )
    .bind(title_id)
    .bind(IMPORTED)
    .bind(open_states())
    .fetch_all(pool)
    .await
}

pub async fn counts(pool: &PgPool) -> Result<StoredCounts, sqlx::Error> {
    sqlx::query_as::<_, StoredCounts>(
        "SELECT count(*) AS total,
                count(*) FILTER (WHERE state = 'staged') AS staged,
                count(*) FILTER (WHERE state = 'verifying') AS verifying,
                count(*) FILTER (WHERE state IN ('imported', 'placed')) AS imported,
                count(*) FILTER (WHERE state = 'failed') AS failed,
                count(*) FILTER (WHERE state = 'refused') AS refused,
                count(*) FILTER (WHERE state = 'pruned') AS pruned,
                count(*) FILTER (WHERE state = 'superseded') AS superseded,
                COALESCE(sum(source_size - COALESCE(result_size, CASE WHEN controller THEN output_size END))
                         FILTER (WHERE state IN ('imported', 'placed')), 0)::bigint AS saved_bytes,
                min(created_at) AS since
         FROM processing_runs",
    )
    .fetch_one(pool)
    .await
}

/// The runs in numbers, by service and flow. A flow a service runs under several ids of its own
/// is one flow: `groups` gives, in three lists of one length, the integration, each of its
/// modes, and the flow that mode belongs to. A run whose flow no group names counts under its
/// own.
pub async fn flow_stats(
    pool: &PgPool,
    integrations: &[String],
    modes: &[String],
    flows: &[String],
) -> Result<Vec<FlowStat>, sqlx::Error> {
    sqlx::query_as::<_, FlowStat>(
        "SELECT r.integration, COALESCE(g.flow, r.flow) AS flow,
                count(*) AS runs,
                count(*) FILTER (WHERE r.state IN ('imported', 'placed')) AS imported,
                max(r.created_at) AS last_run,
                (sum(r.source_size) FILTER (WHERE r.state IN ('imported', 'placed')
                     AND r.source_size IS NOT NULL AND s.result IS NOT NULL))::bigint
                    AS source_bytes,
                (sum(s.result) FILTER (WHERE r.state IN ('imported', 'placed')
                     AND r.source_size IS NOT NULL AND s.result IS NOT NULL))::bigint
                    AS result_bytes,
                percentile_cont(0.5) WITHIN GROUP (
                    ORDER BY EXTRACT(EPOCH FROM (r.finished_at - r.created_at))::double precision
                ) FILTER (WHERE r.state IN ('imported', 'placed') AND r.finished_at IS NOT NULL)
                    AS median_seconds
         FROM processing_runs r
         CROSS JOIN LATERAL (SELECT COALESCE(r.result_size,
                    CASE WHEN r.controller THEN r.output_size END) AS result) s
         LEFT JOIN unnest($1::text[], $2::text[], $3::text[]) AS g(integration, mode, flow)
                ON g.integration = r.integration AND g.mode = r.flow
         GROUP BY r.integration, COALESCE(g.flow, r.flow)
         ORDER BY r.integration, COALESCE(g.flow, r.flow)",
    )
    .bind(integrations.to_vec())
    .bind(modes.to_vec())
    .bind(flows.to_vec())
    .fetch_all(pool)
    .await
}

// Rules --------------------------------------------------------------------------------------

const RULE: &str = "SELECT id, name, enabled, run_on, at_once, conditions, service, flow, version,
        created_at, created_by, updated_at, updated_by
     FROM processing_rules";

/// The rules that are not removed, oldest first.
pub async fn rules(pool: &PgPool) -> Result<Vec<RuleRow>, sqlx::Error> {
    sqlx::query_as::<_, RuleRow>(sqlx::AssertSqlSafe(format!(
        "{RULE} WHERE removed_at IS NULL ORDER BY id"
    )))
    .fetch_all(pool)
    .await
}

/// Read the current import policies in ID order and prevent edits until their receipts commit.
pub async fn import_rules(conn: &mut PgConnection) -> Result<Vec<RuleRow>, sqlx::Error> {
    sqlx::query_as::<_, RuleRow>(sqlx::AssertSqlSafe(format!(
        "{RULE} WHERE run_on = 'import' AND removed_at IS NULL ORDER BY id FOR SHARE"
    )))
    .fetch_all(conn)
    .await
}

/// The rules that work through a library and are on, oldest first.
pub async fn library_rules(pool: &PgPool) -> Result<Vec<RuleRow>, sqlx::Error> {
    sqlx::query_as::<_, RuleRow>(sqlx::AssertSqlSafe(format!(
        "{RULE} WHERE run_on = 'library' AND enabled AND removed_at IS NULL ORDER BY id"
    )))
    .fetch_all(pool)
    .await
}

/// The files of rules still open, by rule: a send without its answer, and a run that is open. A
/// run the service has not listed yet counts for an hour.
const OPEN_FILES: &str = "SELECT l.rule_id, count(*) FROM processing_rule_log l
      LEFT JOIN processing_runs r ON r.id = l.run_id
     WHERE (l.outcome = 'sending' OR (l.outcome IN ('sent', 'queued')
            AND (r.state = ANY($1) OR (r.id IS NULL AND l.at > now() - interval '1 hour'))))
       AND l.rule_id = ANY($2)
     GROUP BY l.rule_id";

/// How many files each of these rules has open. A rule with none is left out.
pub async fn open_of_rules(pool: &PgPool, rules: &[i64]) -> Result<Vec<(i64, i64)>, sqlx::Error> {
    sqlx::query_as(OPEN_FILES)
        .bind(&crate::processing::model::OPEN_STATES[..])
        .bind(rules)
        .fetch_all(pool)
        .await
}

/// How many files a rule has open.
pub async fn open_of_rule(conn: &mut PgConnection, rule: i64) -> Result<i64, sqlx::Error> {
    sqlx::query_as::<_, (i64, i64)>(OPEN_FILES)
        .bind(&crate::processing::model::OPEN_STATES[..])
        .bind(&[rule][..])
        .fetch_optional(conn)
        .await
        .map(|found| found.map_or(0, |(_, open)| open))
}

/// One rule that is not removed.
pub async fn rule(pool: &PgPool, id: i64) -> Result<Option<RuleRow>, sqlx::Error> {
    sqlx::query_as::<_, RuleRow>(sqlx::AssertSqlSafe(format!(
        "{RULE} WHERE id = $1 AND removed_at IS NULL"
    )))
    .bind(id)
    .fetch_optional(pool)
    .await
}

async fn save_version(
    conn: &mut PgConnection,
    rule: &RuleRow,
    actor: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO processing_rule_versions (rule_id, version, body, saved_by)
         VALUES ($1, $2, $3, $4)",
    )
    .bind(rule.id)
    .bind(rule.version)
    .bind(Json(rule.body()))
    .bind(actor)
    .execute(conn)
    .await?;
    Ok(())
}

/// The columns of a rule, read from a statement's `RETURNING` rows named `name`.
fn rule_from(name: &str) -> String {
    RULE.replace("FROM processing_rules", &format!("FROM {name}"))
}

/// A new rule, at version 1, with that version kept.
pub async fn insert_rule(
    conn: &mut PgConnection,
    body: &RuleBody,
    actor: &str,
) -> Result<RuleRow, sqlx::Error> {
    let rule = sqlx::query_as::<_, RuleRow>(sqlx::AssertSqlSafe(format!(
        "WITH new AS (
             INSERT INTO processing_rules
                 (name, enabled, run_on, conditions, service, flow, created_by, updated_by,
                  at_once)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $7, $8)
             RETURNING *
         ) {}",
        rule_from("new")
    )))
    .bind(&body.name)
    .bind(body.enabled)
    .bind(&body.when)
    .bind(Json(&body.conditions))
    .bind(&body.service)
    .bind(&body.flow)
    .bind(actor)
    .bind(body.at_once.and_then(|n| i32::try_from(n).ok()))
    .fetch_one(&mut *conn)
    .await?;
    save_version(conn, &rule, actor).await?;
    Ok(rule)
}

/// A rule saved again: its next version, kept beside the ones before. `None` for a rule that
/// is not there or is removed.
pub async fn update_rule(
    conn: &mut PgConnection,
    id: i64,
    body: &RuleBody,
    actor: &str,
) -> Result<Option<RuleRow>, sqlx::Error> {
    let rule = sqlx::query_as::<_, RuleRow>(sqlx::AssertSqlSafe(format!(
        "WITH changed AS (
             UPDATE processing_rules
             SET name = $2, enabled = $3, run_on = $4, conditions = $5, service = $6,
                 flow = $7, version = version + 1, updated_at = now(), updated_by = $8,
                 at_once = $9
             WHERE id = $1 AND removed_at IS NULL
             RETURNING *
         ) {}",
        rule_from("changed")
    )))
    .bind(id)
    .bind(&body.name)
    .bind(body.enabled)
    .bind(&body.when)
    .bind(Json(&body.conditions))
    .bind(&body.service)
    .bind(&body.flow)
    .bind(actor)
    .bind(body.at_once.and_then(|n| i32::try_from(n).ok()))
    .fetch_optional(&mut *conn)
    .await?;
    if let Some(rule) = &rule {
        save_version(conn, rule, actor).await?;
    }
    Ok(rule)
}

/// Remove a rule: it is never evaluated again, and its log and versions stay. `None` for a
/// rule that is not there or is removed already.
pub async fn remove_rule(
    conn: &mut PgConnection,
    id: i64,
    actor: &str,
) -> Result<Option<RuleRow>, sqlx::Error> {
    sqlx::query_as::<_, RuleRow>(sqlx::AssertSqlSafe(format!(
        "WITH gone AS (
             UPDATE processing_rules
             SET removed_at = now(), updated_at = now(), updated_by = $2
             WHERE id = $1 AND removed_at IS NULL
             RETURNING *
         ) {}",
        rule_from("gone")
    )))
    .bind(id)
    .bind(actor)
    .fetch_optional(conn)
    .await
}

/// One version of a rule as it was saved.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct RuleVersion {
    pub version: i32,
    pub body: serde_json::Value,
    pub saved_at: DateTime<Utc>,
    pub saved_by: String,
}

/// Every version of a rule, the newest first.
pub async fn rule_versions(pool: &PgPool, id: i64) -> Result<Vec<RuleVersion>, sqlx::Error> {
    sqlx::query_as::<_, RuleVersion>(
        "SELECT version, body, saved_at, saved_by FROM processing_rule_versions
         WHERE rule_id = $1 ORDER BY version DESC",
    )
    .bind(id)
    .fetch_all(pool)
    .await
}

/// Write entries of the rules' log. A second `sent` entry for one file is not written: a file
/// is sent once.
pub async fn insert_log(conn: &mut PgConnection, entries: &[NewLog]) -> Result<u64, sqlx::Error> {
    let mut written = 0;
    // A claimed entry has its row: the claim wrote it and the answer settled it.
    for e in entries.iter().filter(|e| !e.claimed) {
        written += sqlx::query(
            "INSERT INTO processing_rule_log
                 (rule_id, rule_version, event_id, title_id, copy_id, path, service, flow,
                  outcome, detail, evidence, run_id, import_identity)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
             ON CONFLICT DO NOTHING",
        )
        .bind(e.rule_id)
        .bind(e.rule_version)
        .bind(e.event_id)
        .bind(e.title_id)
        .bind(e.copy_id)
        .bind(&e.path)
        .bind(&e.service)
        .bind(&e.flow)
        .bind(e.outcome)
        .bind(&e.detail)
        .bind(&e.evidence)
        .bind(&e.run_id)
        .bind(&e.import_identity)
        .execute(&mut *conn)
        .await?
        .rows_affected();
    }
    Ok(written)
}

/// Recheck both a saved edit and its actual worker documents under the flow lock.
pub async fn same_worker_apply(
    conn: &mut PgConnection,
    key: &str,
    version: i32,
    worker: &str,
    apply: i64,
) -> Result<bool, sqlx::Error> {
    lock_flow(conn, key).await?;
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM processing_flows WHERE key=$1 AND current_version=$2 AND removed_at IS NULL)
         AND EXISTS (SELECT FROM processing_flow_applies WHERE key=$1 AND id=$3 AND integration=$4 AND state='applied')
         AND NOT EXISTS (SELECT FROM processing_flow_applies WHERE key=$1 AND (id>$3 OR state='pending'))"
    ).bind(key).bind(version).bind(apply).bind(worker).fetch_one(conn).await
}

/// The original import receipt. A retry cannot choose its own title, path or copy.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct HeldImport {
    pub id: i64,
    pub import_identity: serde_json::Value,
    pub event_id: i64,
    pub title_id: i64,
    pub copy_id: i64,
    pub path: String,
}

/// Only the newest decision for this rule and copy can be retried. The caller
/// supplies the ids of a page of log entries or of a single entry to recheck.
pub async fn held_imports(
    conn: &mut PgConnection,
    rule: &RuleRow,
    entries: &[i64],
) -> Result<Vec<HeldImport>, sqlx::Error> {
    if entries.is_empty()
        || !rule.enabled
        || rule.run_on != super::rules::ON_IMPORT
        || !super::triggers::names_a_flow(rule)
    {
        return Ok(Vec::new());
    }
    sqlx::query_as::<_, HeldImport>(
        "SELECT l.id, l.event_id, l.title_id, l.copy_id, l.path, l.import_identity
         FROM processing_rule_log l
         JOIN copies c ON c.id=l.copy_id AND c.title_id=l.title_id
         JOIN titles t ON t.id=c.title_id
         WHERE l.id = ANY($1) AND l.rule_id = $2 AND l.rule_version = $3
           AND l.import_identity = jsonb_build_array(c.engine,c.engine_title_id,c.engine_file_id,t.kind,t.tmdb_id)
           AND l.service = $4 AND l.flow = $5
           AND l.event_id IS NOT NULL AND l.title_id IS NOT NULL AND l.copy_id IS NOT NULL
           AND l.path <> '' AND l.run_id IS NULL AND l.act_id IS NULL
           AND (l.outcome = 'held' OR (l.outcome = 'skipped' AND l.detail = $6))
           AND NOT EXISTS (SELECT FROM processing_rule_log newer
                  WHERE newer.rule_id=l.rule_id AND newer.copy_id=l.copy_id
                    AND newer.event_id IS NOT NULL AND newer.id > l.id)
           AND NOT EXISTS (SELECT FROM processing_rule_log claimed
                  WHERE claimed.path=l.path AND claimed.outcome IN ('sending', 'sent', 'queued'))",
    )
    .bind(entries)
    .bind(rule.id)
    .bind(rule.version)
    .bind(&rule.service)
    .bind(&rule.flow)
    .bind(super::rules::OPEN_RUN)
    .fetch_all(conn)
    .await
}

/// A rule's log, the newest first, at most `limit` entries. A claim needs a look while its act is
/// unknown: its send got no clear answer. No read found the run it opened. A claim whose act the
/// owner marked not sent is failed: its file can be sent again.
pub async fn rule_log(pool: &PgPool, rule: i64, limit: i64) -> Result<Vec<LogRow>, sqlx::Error> {
    rule_log_before(pool, rule, limit, None).await
}

/// Keep the existing time and id order even when more imports arrive.
pub async fn rule_log_before(
    pool: &PgPool,
    rule: i64,
    limit: i64,
    before: Option<i64>,
) -> Result<Vec<LogRow>, sqlx::Error> {
    sqlx::query_as::<_, LogRow>(
        "SELECT l.id, l.rule_id, l.rule_version, l.at, l.event_id, l.title_id, l.copy_id, l.path,
                l.service, l.flow, l.outcome, l.detail, l.evidence, l.run_id, l.act_id,
                COALESCE(l.outcome = 'sending' AND a.state = 'unknown', false) AS attention,
                COALESCE(a.state = 'failed' AND a.error_class = $3, false) AS marked_not_sent
         FROM processing_rule_log l LEFT JOIN acts a ON a.id = l.act_id
         WHERE l.rule_id = $1 AND ($4::bigint IS NULL OR (l.at,l.id) <
             (SELECT at,id FROM processing_rule_log WHERE rule_id=$1 AND id=$4))
         ORDER BY l.at DESC, l.id DESC LIMIT $2",
    )
    .bind(rule)
    .bind(limit)
    .bind(crate::core::outbox::BY_HAND)
    .bind(before)
    .fetch_all(pool)
    .await
}

/// How many entries each rule's log holds of each outcome, and when it last matched.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct LogCount {
    pub rule_id: i64,
    pub outcome: String,
    pub entries: i64,
    pub last: Option<DateTime<Utc>>,
}

pub async fn log_counts(pool: &PgPool) -> Result<Vec<LogCount>, sqlx::Error> {
    sqlx::query_as::<_, LogCount>(
        "SELECT rule_id, outcome, count(*)::bigint AS entries, max(at) AS last
         FROM processing_rule_log GROUP BY rule_id, outcome ORDER BY rule_id, outcome",
    )
    .fetch_all(pool)
    .await
}

/// Of these paths, the ones a rule sent or queued a run of.
pub async fn sent_paths(pool: &PgPool, paths: &[String]) -> Result<Vec<String>, sqlx::Error> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_scalar::<_, String>(
        "SELECT path FROM processing_rule_log
         WHERE outcome IN ('sending', 'sent', 'queued') AND path = ANY($1)",
    )
    .bind(paths.to_vec())
    .fetch_all(pool)
    .await
}

/// Prevent edits or removal of the selected rule until this batch commits.
pub async fn lock_enabled_version(
    conn: &mut PgConnection,
    id: i64,
    version: i32,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar::<_, i64>(
        "SELECT id FROM processing_rules WHERE id=$1 AND version=$2 AND enabled AND removed_at IS NULL FOR UPDATE"
    ).bind(id).bind(version).fetch_optional(conn).await.map(|id| id.is_some())
}

/// Save a manual batch's progress together with its outcomes, while its starting marker is current.
pub async fn advance_manual_batch(
    conn: &mut PgConnection,
    name: &str,
    previous: Option<&serde_json::Value>,
    next: &serde_json::Value,
) -> Result<bool, sqlx::Error> {
    sqlx::query(
        "INSERT INTO markers (scope, name, value) VALUES ('processing', $1, $2)
         ON CONFLICT (scope, name) DO UPDATE SET value = EXCLUDED.value, updated_at = now()
         WHERE markers.value = $3",
    )
    .bind(name)
    .bind(next)
    .bind(previous)
    .execute(conn)
    .await
    .map(|r| r.rows_affected() == 1)
}

/// The marker of where the rules pass stands in the journal: `{"id": <the last event read>}`.
pub const RULES_CURSOR: &str = "rules.cursor";

/// How far a service's clock may run behind the database's for one of its runs to answer for a
/// send: a run that the service says it created up to this long before the act counts.
pub const CLAIM_CLOCK_ALLOWANCE_SECS: f64 = 60.0;

/// The longest after a send's act that a run of the service still answers for it: a day. A later
/// run is another send's.
pub const CLAIM_RUN_WITHIN_SECS: f64 = 86_400.0;

/// The run that answers for a send, as SQL over the send's act `a` and a run `r`: the run the
/// send could have opened. It is a run of the act's service and flow whose source is the act's
/// file. Singularr's send started it through the bridge's route
/// ([`crate::engines::bridge::sent_trigger`]). The service made it from
/// [`CLAIM_CLOCK_ALLOWANCE_SECS`] before the act to [`CLAIM_RUN_WITHIN_SECS`] after it. `$2`, `$3`
/// and `$4` bind the trigger, the allowance and the window.
const SEND_RUN: &str = "r.integration = a.integration AND r.source_path = a.request->>'path'
     AND r.flow = a.request->>'flow' AND r.trigger_text = $2
     AND r.created_at >= a.created_at - make_interval(secs => $3::float8)
     AND r.created_at < a.created_at + make_interval(secs => $4::float8)";

/// The first run that answers for a send's act ([`SEND_RUN`]).
pub async fn run_of_send(
    pool: &PgPool,
    act: &crate::core::outbox::Act,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(format!(
        "SELECT r.id FROM acts a JOIN processing_runs r ON {SEND_RUN}
         WHERE a.id = $1 ORDER BY r.created_at, r.id LIMIT 1"
    )))
    .bind(act.id)
    .bind(crate::engines::bridge::sent_trigger())
    .bind(CLAIM_CLOCK_ALLOWANCE_SECS)
    .bind(CLAIM_RUN_WITHIN_SECS)
    .fetch_optional(pool)
    .await
}

/// The open sends of a service (sent or unknown) that a run answers for now, each with the first
/// such run ([`SEND_RUN`]).
pub async fn sends_with_runs(
    pool: &PgPool,
    service: &str,
) -> Result<Vec<(i64, String)>, sqlx::Error> {
    sqlx::query_as::<_, (i64, String)>(sqlx::AssertSqlSafe(format!(
        "SELECT a.id, found.id FROM acts a
         CROSS JOIN LATERAL (SELECT r.id FROM processing_runs r WHERE {SEND_RUN}
                             ORDER BY r.created_at, r.id LIMIT 1) found
         WHERE a.integration = $1 AND a.action = 'send' AND a.state IN ('sent', 'unknown')
         ORDER BY a.id"
    )))
    .bind(service)
    .bind(crate::engines::bridge::sent_trigger())
    .bind(CLAIM_CLOCK_ALLOWANCE_SECS)
    .bind(CLAIM_RUN_WITHIN_SECS)
    .fetch_all(pool)
    .await
}

/// Claim a file before a rule sends it: its log row in `sending`, without a detail, in the
/// caller's transaction. The send's act is enqueued in it too ([`name_act`]). `None` back when
/// another claim or a send holds the file (`processing_rule_log_sent_once`).
pub async fn claim_send(
    conn: &mut PgConnection,
    e: &crate::processing::rules::NewLog,
) -> Result<Option<i64>, sqlx::Error> {
    sqlx::query_scalar::<_, i64>(
        "INSERT INTO processing_rule_log
             (rule_id, rule_version, event_id, title_id, copy_id, path, service, flow,
              outcome, evidence)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'sending', $9)
         ON CONFLICT DO NOTHING
         RETURNING id",
    )
    .bind(e.rule_id)
    .bind(e.rule_version)
    .bind(e.event_id)
    .bind(e.title_id)
    .bind(e.copy_id)
    .bind(&e.path)
    .bind(&e.service)
    .bind(&e.flow)
    .bind(&e.evidence)
    .fetch_optional(conn)
    .await
}

/// A competing claim can block the insert. Keep the evidence observed after
/// winning it, before an act or run is attached to this transaction's row.
pub async fn claim_evidence(
    conn: &mut PgConnection,
    claim: i64,
    evidence: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE processing_rule_log SET evidence=$2 WHERE id=$1 AND act_id IS NULL AND run_id IS NULL")
        .bind(claim).bind(evidence).execute(conn).await.map(|_| ())
}

/// Another open act already owns the send. Drop only this transaction's tentative claim.
pub async fn release_unqueued_claim(
    conn: &mut PgConnection,
    claim: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "DELETE FROM processing_rule_log WHERE id = $1 AND act_id IS NULL AND outcome='sending'",
    )
    .bind(claim)
    .execute(conn)
    .await
    .map(|_| ())
}

/// Claim a file before a rule queues a run of one of Singularr's flows: its log row in
/// `queued`, with the detail and evidence, in the caller's transaction. The run is stored in it
/// too ([`name_run`]). `None` back when another claim, a send or a queued run holds the file
/// (`processing_rule_log_sent_once`).
pub async fn claim_run(
    conn: &mut PgConnection,
    e: &crate::processing::rules::NewLog,
) -> Result<Option<i64>, sqlx::Error> {
    sqlx::query_scalar::<_, i64>(
        "INSERT INTO processing_rule_log
             (rule_id, rule_version, event_id, title_id, copy_id, path, service, flow,
              outcome, detail, evidence)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'queued', $9, $10)
         ON CONFLICT DO NOTHING
         RETURNING id",
    )
    .bind(e.rule_id)
    .bind(e.rule_version)
    .bind(e.event_id)
    .bind(e.title_id)
    .bind(e.copy_id)
    .bind(&e.path)
    .bind(&e.service)
    .bind(&e.flow)
    .bind(&e.detail)
    .bind(&e.evidence)
    .fetch_optional(conn)
    .await
}

/// A rule's claim when another run holds the file or the check-only graph changed:
/// dropped, so the entry the caller writes says why.
pub async fn release_run_claim(conn: &mut PgConnection, claim: i64) -> Result<(), sqlx::Error> {
    sqlx::query(
        "DELETE FROM processing_rule_log WHERE id = $1 AND run_id IS NULL AND outcome = 'queued'",
    )
    .bind(claim)
    .execute(conn)
    .await
    .map(|_| ())
}

/// A rule's claim names the run it queued.
pub async fn name_run(conn: &mut PgConnection, claim: i64, run: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE processing_rule_log SET run_id = $2 WHERE id = $1")
        .bind(claim)
        .bind(run)
        .execute(conn)
        .await
        .map(|_| ())
}

/// A claim names the act of its send.
pub async fn name_act(conn: &mut PgConnection, claim: i64, act: i64) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE processing_rule_log SET act_id = $2 WHERE id = $1")
        .bind(claim)
        .bind(act)
        .execute(conn)
        .await
        .map(|_| ())
}

/// The claims of a confirmed act: sent. Each names the run a read found.
pub async fn claim_sent(
    conn: &mut PgConnection,
    act: i64,
    run: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE processing_rule_log SET outcome = 'sent', detail = NULL,
                                        run_id = COALESCE($2, run_id)
         WHERE act_id = $1 AND outcome = 'sending'",
    )
    .bind(act)
    .bind(run)
    .execute(conn)
    .await
    .map(|_| ())
}

/// The claims of an act that failed or was cancelled: the outcome and why. The file is free.
pub async fn claim_settled(
    conn: &mut PgConnection,
    act: i64,
    outcome: &str,
    detail: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE processing_rule_log SET outcome = $2, detail = $3
         WHERE act_id = $1 AND outcome = 'sending'",
    )
    .bind(act)
    .bind(outcome)
    .bind(detail)
    .execute(conn)
    .await
    .map(|_| ())
}

/// The claims of an unknown act: they stay in `sending`. `detail` says why.
pub async fn claim_unclear(
    conn: &mut PgConnection,
    act: i64,
    detail: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE processing_rule_log SET detail = $2 WHERE act_id = $1 AND outcome = 'sending'",
    )
    .bind(act)
    .bind(detail)
    .execute(conn)
    .await
    .map(|_| ())
}

/// The claims, sends and queued runs that hold these files: each file with the rule and the
/// import of its row.
pub async fn claims_of(
    conn: &mut PgConnection,
    paths: &[String],
) -> Result<Vec<(String, i64, Option<i64>)>, sqlx::Error> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as::<_, (String, i64, Option<i64>)>(
        "SELECT path, rule_id, event_id FROM processing_rule_log
         WHERE outcome IN ('sending', 'sent', 'queued') AND path = ANY($1)",
    )
    .bind(paths.to_vec())
    .fetch_all(conn)
    .await
}

/// Where the rules pass stands in the journal (the marker `rules.cursor`). `None` before its
/// first pass.
pub async fn rules_cursor(pool: &PgPool) -> Result<Option<i64>, sqlx::Error> {
    sqlx::query_scalar::<_, Option<i64>>(
        "SELECT (value->>'id')::bigint FROM markers WHERE scope = 'singularr' AND name = $1",
    )
    .bind(RULES_CURSOR)
    .fetch_optional(pool)
    .await
    .map(Option::flatten)
}

/// Claim exactly the event interval this pass read. The caller's fenced transaction owns
/// the cursor change, its receipts and its queued acts together.
pub async fn advance_rules_cursor(
    conn: &mut PgConnection,
    previous: Option<i64>,
    next: i64,
) -> Result<bool, sqlx::Error> {
    let changed = match previous {
        None => sqlx::query(
            "INSERT INTO markers (scope,name,value) VALUES ('singularr',$1,jsonb_build_object('id',$2::bigint))
             ON CONFLICT (scope,name) DO NOTHING"
        ).bind(RULES_CURSOR).bind(next).execute(conn).await?,
        Some(after) => sqlx::query(
            "UPDATE markers SET value=jsonb_build_object('id',$2::bigint),updated_at=now()
             WHERE scope='singularr' AND name=$1 AND (value->>'id')::bigint=$3 AND $2 >= $3"
        ).bind(RULES_CURSOR).bind(next).bind(after).execute(conn).await?,
    };
    Ok(changed.rows_affected() == 1)
}

/// The result paths of the runs in `state` of these titles, by title.
pub async fn results_of_titles(
    conn: &mut PgConnection,
    titles: &[i64],
    state: &str,
) -> Result<Vec<(i64, String)>, sqlx::Error> {
    if titles.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as::<_, (i64, String)>(
        "SELECT title_id, result_path FROM processing_runs
         WHERE title_id = ANY($1) AND state = $2 AND result_path IS NOT NULL",
    )
    .bind(titles.to_vec())
    .bind(state)
    .fetch_all(conn)
    .await
}

/// The runs of these titles, the newest first, at most `limit`.
pub async fn of_titles(pool: &PgPool, titles: &[i64], limit: i64) -> Result<Vec<Run>, sqlx::Error> {
    if titles.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as::<_, Run>(sqlx::AssertSqlSafe(format!(
        "{SELECT} WHERE r.title_id = ANY($1) ORDER BY r.created_at DESC, r.id DESC LIMIT $2"
    )))
    .bind(titles.to_vec())
    .bind(limit)
    .fetch_all(pool)
    .await
}

// The controller's flows --------------------------------------------------------------------

/// A flow as stored: its row and its current version.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct FlowRow {
    pub key: String,
    pub name: String,
    pub current_version: i32,
    /// `file`, `import` or `saved`: where the current version came from.
    pub source: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// The current version: the flow in its JSON form, its steps' hash, who saved it and when.
    pub body: serde_json::Value,
    pub steps_hash: String,
    pub author: String,
    pub at: DateTime<Utc>,
}

const FLOW: &str = "SELECT f.key, f.name, f.current_version, f.source, f.created_at, f.updated_at,
        v.body, v.steps_hash, v.author, v.at
     FROM processing_flows f
     JOIN processing_flow_versions v ON v.key = f.key AND v.version = f.current_version";

/// Every flow with its current version, by key. A flow removed is not one of them.
pub async fn flows(pool: &PgPool) -> Result<Vec<FlowRow>, sqlx::Error> {
    sqlx::query_as::<_, FlowRow>(sqlx::AssertSqlSafe(format!(
        "{FLOW} WHERE f.removed_at IS NULL ORDER BY f.key"
    )))
    .fetch_all(pool)
    .await
}

/// One flow with its current version. `None` for a flow removed.
pub async fn flow(pool: &PgPool, key: &str) -> Result<Option<FlowRow>, sqlx::Error> {
    sqlx::query_as::<_, FlowRow>(sqlx::AssertSqlSafe(format!(
        "{FLOW} WHERE f.key = $1 AND f.removed_at IS NULL"
    )))
    .bind(key)
    .fetch_optional(pool)
    .await
}

/// The controller's runs of one flow since a moment, in numbers.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct FlowRunCount {
    pub flow_key: String,
    pub runs: i64,
    /// The sources' sizes less the outputs', over the runs whose output was imported or placed.
    pub saved_bytes: i64,
    /// The runs that failed or were refused.
    pub failed: i64,
}

/// The controller's runs started since `since`, counted by flow.
pub async fn flow_run_counts(
    pool: &PgPool,
    since: DateTime<Utc>,
) -> Result<Vec<FlowRunCount>, sqlx::Error> {
    sqlx::query_as::<_, FlowRunCount>(
        "SELECT flow_key, count(*) AS runs,
                COALESCE(sum(source_size - COALESCE(result_size, output_size))
                    FILTER (WHERE state IN ('imported', 'placed')), 0)::bigint AS saved_bytes,
                count(*) FILTER (WHERE state IN ('failed', 'refused')) AS failed
         FROM processing_runs
         WHERE controller AND flow_key IS NOT NULL AND created_at >= $1
         GROUP BY flow_key
         ORDER BY flow_key",
    )
    .bind(since)
    .fetch_all(pool)
    .await
}

/// Mark a flow removed, by whom: it is no longer in force; its versions and applies are kept. A
/// save of the key brings it back. `false` for a flow there is none of, or removed already.
pub async fn remove_flow(
    conn: &mut PgConnection,
    key: &str,
    by: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query(
        "UPDATE processing_flows SET removed_at = now(), removed_by = $2, updated_at = now()
         WHERE key = $1 AND removed_at IS NULL",
    )
    .bind(key)
    .bind(by)
    .execute(conn)
    .await
    .map(|r| r.rows_affected() == 1)
}

/// The keys of the flows marked removed.
pub async fn removed_flows(pool: &PgPool) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT key FROM processing_flows WHERE removed_at IS NOT NULL ORDER BY key")
        .fetch_all(pool)
        .await
}

/// One version of a flow as it was saved.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct FlowVersion {
    pub version: i32,
    pub body: serde_json::Value,
    pub steps_hash: String,
    pub author: String,
    pub at: DateTime<Utc>,
}

/// Every version of a flow, the newest first.
pub async fn flow_versions(pool: &PgPool, key: &str) -> Result<Vec<FlowVersion>, sqlx::Error> {
    sqlx::query_as::<_, FlowVersion>(
        "SELECT version, body, steps_hash, author, at FROM processing_flow_versions
         WHERE key = $1 ORDER BY version DESC",
    )
    .bind(key)
    .fetch_all(pool)
    .await
}

/// A flow's next version (version 1 for a new key), with the source it came from and its
/// author. The flow's row and the version are written together; a second save of one key at
/// the same time waits for the first. Answers the version.
pub async fn save_flow(
    conn: &mut PgConnection,
    key: &str,
    name: &str,
    body: &serde_json::Value,
    steps_hash: &str,
    source: &str,
    author: &str,
) -> Result<i32, sqlx::Error> {
    let version: i32 = sqlx::query_scalar(
        "INSERT INTO processing_flows (key, name, current_version, source)
         VALUES ($1, $2, 1, $3)
         ON CONFLICT (key) DO UPDATE
         SET name = EXCLUDED.name, current_version = processing_flows.current_version + 1,
             source = EXCLUDED.source, updated_at = now(), removed_at = NULL, removed_by = NULL
         RETURNING current_version",
    )
    .bind(key)
    .bind(name)
    .bind(source)
    .fetch_one(&mut *conn)
    .await?;
    sqlx::query(
        "INSERT INTO processing_flow_versions (key, version, body, steps_hash, author)
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(key)
    .bind(version)
    .bind(Json(body))
    .bind(steps_hash)
    .bind(author)
    .execute(conn)
    .await?;
    Ok(version)
}

/// One apply of a flow to a Tdarr, or a restore: the documents written, their hash, its acts.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct FlowApply {
    pub id: i64,
    pub key: String,
    pub version: i32,
    pub integration: String,
    /// The Tdarr flow written.
    pub flow: serde_json::Value,
    /// The libraries written: `[{root, id, document}]`.
    pub libraries: serde_json::Value,
    pub hash: String,
    /// The first of its acts: the flow's write.
    pub act_id: Option<i64>,
    pub applied_at: DateTime<Utc>,
    pub applied_by: String,
    /// `apply` or `restore`.
    pub kind: String,
    /// `pending` while its acts are on their way, `applied`, `failed`.
    pub state: String,
    pub acts: Vec<i64>,
    pub confirmed: Vec<i64>,
    /// The libraries it removed: of a root the flow no longer serves.
    pub removed: Vec<String>,
    pub settled_at: Option<DateTime<Utc>>,
    /// Why it failed: `{act, label, reason}`, the act left out when another change of one of
    /// its libraries held it.
    pub failure: Option<serde_json::Value>,
    /// The Tdarr version the native form wrote against; `None` for the other forms.
    pub tdarr_version: Option<String>,
    /// The plugin versions the native form wrote, by plugin: `{}` for the other forms.
    pub plugins: serde_json::Value,
    /// The flows of the other variants, in order: `[]` for a flow of one.
    pub more_flows: serde_json::Value,
}

/// Every column `FlowApply` decodes: each read and each `RETURNING` of an apply names them all.
macro_rules! apply_columns {
    () => {
        "id, key, version, integration, flow, libraries, hash, act_id,
        applied_at, applied_by, kind, state, acts, confirmed, removed, settled_at, failure,
        tdarr_version, plugins, more_flows"
    };
}

const APPLY_COLUMNS: &str = apply_columns!();

const APPLY: &str = concat!("SELECT ", apply_columns!(), " FROM processing_flow_applies");

/// The last apply of each flow that went through.
pub async fn last_applies(pool: &PgPool) -> Result<Vec<FlowApply>, sqlx::Error> {
    sqlx::query_as::<_, FlowApply>(sqlx::AssertSqlSafe(format!(
        "SELECT DISTINCT ON (key) * FROM ({APPLY} WHERE state = 'applied') a
         ORDER BY key, applied_at DESC, id DESC"
    )))
    .fetch_all(pool)
    .await
}

/// Serialize applying a graph with admitting a new check-only run that relies on that graph.
pub async fn lock_flow(conn: &mut PgConnection, key: &str) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT key FROM processing_flows WHERE key=$1 FOR NO KEY UPDATE")
        .bind(key)
        .execute(conn)
        .await?;
    Ok(())
}

/// Under the flow lock, reject a second confirmation, a newer edit, a pending
/// write or a run still pinned to the old settings. No version is written on refusal.
pub async fn can_adopt(
    conn: &mut PgConnection,
    key: &str,
    version: i32,
    apply: i64,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM processing_flows WHERE key=$1 AND removed_at IS NULL AND current_version=$2)
            AND EXISTS (SELECT 1 FROM processing_flow_applies WHERE key=$1 AND id=$3 AND version=$2 AND state='applied')
            AND NOT EXISTS (SELECT 1 FROM processing_flow_applies WHERE key=$1 AND (id>$3 OR state='pending'))
            AND NOT EXISTS (SELECT 1 FROM processing_runs WHERE controller AND flow_key=$1 AND state=ANY($4))"
    ).bind(key).bind(version).bind(apply).bind(open_states()).fetch_one(conn).await
}

/// An open check always prevents a new Apply. Only the exact version and documents a
/// never-sent check is waiting for can be restored while it remains staged.
#[derive(sqlx::FromRow)]
pub struct StockUse {
    pub open: bool,
    pub blocks_restore: bool,
}

pub async fn stock_use(
    conn: &mut PgConnection,
    key: &str,
    service: &str,
    target: Option<(i32, &str)>,
) -> Result<StockUse, sqlx::Error> {
    let (version, hash) = target.unzip();
    sqlx::query_as(
        "WITH last_applied AS (
            SELECT version, hash, integration, flow FROM processing_flow_applies
            WHERE key=$1 AND state='applied' ORDER BY applied_at DESC, id DESC LIMIT 1
         )
         SELECT count(*) > 0 AS open, count(*) FILTER (WHERE (
            r.state='staged' AND r.detail=$4 AND r.act_id IS NULL
            AND r.handed_at IS NULL AND r.seen_in_tdarr_at IS NULL
            AND NOT r.record_first AND r.cancel_asked_at IS NULL
            AND EXISTS (
                SELECT 1 FROM last_applied a
                JOIN processing_flow_versions v ON v.key=$1 AND v.version=a.version
                WHERE a.integration=$2 AND a.version=$5 AND a.hash=$6
                AND a.flow->>'_id'=r.flow
                AND EXISTS (SELECT 1 FROM processing_flow_versions saved
                            WHERE saved.key=$1 AND saved.version=r.flow_version
                              AND saved.steps_hash=v.steps_hash)
                AND v.steps_hash=r.plan #>> '{frame,steps_hash}'
            )
         ) IS NOT TRUE) > 0 AS blocks_restore
         FROM processing_runs r WHERE r.controller AND r.flow_key=$1
         AND r.integration=$2 AND r.state=ANY($3) AND r.plan #>> '{output,to}'='check_only'",
    )
    .bind(key)
    .bind(service)
    .bind(open_states())
    .bind(super::controller::CHANGED)
    .bind(version)
    .bind(hash)
    .fetch_one(conn)
    .await
}

/// Saved settings for a run that names a different version from the last apply.
pub async fn version_body(
    pool: &PgPool,
    key: &str,
    version: i32,
) -> Result<Option<serde_json::Value>, sqlx::Error> {
    sqlx::query_scalar("SELECT body FROM processing_flow_versions WHERE key=$1 AND version=$2")
        .bind(key)
        .bind(version)
        .fetch_optional(pool)
        .await
}

/// The native graph pinned by a run. Other runs have their own toolkit evidence.
pub async fn stock_target(
    pool: &PgPool,
    id: &str,
) -> Result<Option<(String, String, String)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT flow_key, root, plan #>> '{frame,steps_hash}' FROM processing_runs
        WHERE id=$1 AND controller AND plan #>> '{output,to}'='check_only'",
    )
    .bind(id)
    .fetch_optional(pool)
    .await
}

/// A partially applied or pending change can already have altered the worker.
pub async fn stock_graph_current(
    conn: &mut PgConnection,
    key: &str,
    service: &str,
    hash: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT a.state='applied' AND v.steps_hash=$3 FROM processing_flow_applies a
        JOIN processing_flow_versions v ON (v.key,v.version)=(a.key,a.version)
        WHERE a.key=$1 AND a.integration=$2 ORDER BY a.id DESC LIMIT 1",
    )
    .bind(key)
    .bind(service)
    .bind(hash)
    .fetch_optional(conn)
    .await
    .map(|v| v.unwrap_or(false))
}

/// The last apply of a flow that went through.
pub async fn last_apply(pool: &PgPool, key: &str) -> Result<Option<FlowApply>, sqlx::Error> {
    sqlx::query_as::<_, FlowApply>(sqlx::AssertSqlSafe(format!(
        "{APPLY} WHERE key = $1 AND state = 'applied' ORDER BY applied_at DESC, id DESC LIMIT 1"
    )))
    .bind(key)
    .fetch_optional(pool)
    .await
}

/// A removal pass can be resumed after the owner has saved the key again.
pub async fn still_removed(conn: &mut PgConnection, key: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM processing_flows WHERE key=$1 AND removed_at IS NOT NULL)",
    )
    .bind(key)
    .fetch_one(conn)
    .await
}

/// The last successful write on this worker. Another worker can have a
/// newer apply without changing the documents in use here.
pub async fn worker_apply(
    pool: &PgPool,
    key: &str,
    service: &str,
) -> Result<Option<FlowApply>, sqlx::Error> {
    sqlx::query_as::<_, FlowApply>(sqlx::AssertSqlSafe(format!(
        "{APPLY} WHERE key = $1 AND integration = $2 AND state = 'applied' ORDER BY applied_at DESC, id DESC LIMIT 1"
    )))
    .bind(key).bind(service).fetch_optional(pool).await
}

/// A pre-variant literal key can own the same documents as a parent's variant.
/// Protect the literal while active, even if a new parent would see it only
/// during cleanup. In the other direction a retired literal must never clean
/// a variant the active parent has written. Include pending and partial writes.
pub async fn overlapping_flow(
    conn: &mut PgConnection,
    key: &str,
    service: &str,
) -> Result<bool, sqlx::Error> {
    use singularr_core::flow::compile::{flow_id, flow_variant};
    let id = flow_id(key);
    let parent = key
        .rsplit_once('-')
        .map(|(k, _)| k)
        .filter(|k| matches!(flow_variant(k, &id), Some(Some(_))));
    let others = sqlx::query_scalar::<_,String>(
        "SELECT f.key FROM processing_flows f
         WHERE f.removed_at IS NULL AND (starts_with(f.key, $1 || '-') OR f.key = $2)
           AND EXISTS (SELECT FROM processing_flow_applies a
                   WHERE a.key=f.key AND a.integration=$3
                     AND (f.key <> $2 OR $2 IS NULL OR a.flow->>'_id'=$4
                          OR a.more_flows @> jsonb_build_array(jsonb_build_object('_id',$4::text))))"
    ).bind(key).bind(parent).bind(service).bind(&id).fetch_all(conn).await?;
    Ok(others.iter().any(|other| {
        parent == Some(other.as_str())
            || matches!(flow_variant(key, &flow_id(other)), Some(Some(_)))
    }))
}

/// The apply of a flow whose acts are on their way, when there is one.
pub async fn open_apply(pool: &PgPool, key: &str) -> Result<Option<FlowApply>, sqlx::Error> {
    sqlx::query_as::<_, FlowApply>(sqlx::AssertSqlSafe(format!(
        "{APPLY} WHERE key = $1 AND state = 'pending' ORDER BY applied_at DESC, id DESC LIMIT 1"
    )))
    .bind(key)
    .fetch_optional(pool)
    .await
}

/// One apply by its id.
pub async fn apply_by_id(pool: &PgPool, id: i64) -> Result<Option<FlowApply>, sqlx::Error> {
    sqlx::query_as::<_, FlowApply>(sqlx::AssertSqlSafe(format!("{APPLY} WHERE id = $1")))
        .bind(id)
        .fetch_optional(pool)
        .await
}

/// One apply by its id, its row held until the transaction ends: two acts of it that settle at
/// once change it one after the other.
pub async fn apply_for_update(
    conn: &mut PgConnection,
    id: i64,
) -> Result<Option<FlowApply>, sqlx::Error> {
    sqlx::query_as::<_, FlowApply>(sqlx::AssertSqlSafe(format!(
        "{APPLY} WHERE id = $1 FOR UPDATE"
    )))
    .bind(id)
    .fetch_optional(conn)
    .await
}

/// The last apply of a flow to a worker that failed, settled after `since` when given.
pub async fn last_failed_apply(
    pool: &PgPool,
    key: &str,
    integration: &str,
    since: Option<DateTime<Utc>>,
) -> Result<Option<FlowApply>, sqlx::Error> {
    sqlx::query_as::<_, FlowApply>(sqlx::AssertSqlSafe(format!(
        "{APPLY} WHERE key = $1 AND integration = $2 AND state = 'failed'
             AND ($3::timestamptz IS NULL OR settled_at > $3)
         ORDER BY settled_at DESC NULLS LAST, id DESC LIMIT 1"
    )))
    .bind(key)
    .bind(integration)
    .bind(since)
    .fetch_optional(pool)
    .await
}

/// Whether any apply of a flow was made to a worker, whatever became of it.
pub async fn ever_applied(
    pool: &PgPool,
    key: &str,
    integration: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM processing_flow_applies WHERE key = $1 AND integration = $2)",
    )
    .bind(key)
    .bind(integration)
    .fetch_one(pool)
    .await
}

/// One of Singularr's libraries in a worker as the last apply that went through wrote it.
pub async fn written_library(
    pool: &PgPool,
    integration: &str,
    id: &str,
) -> Result<Option<serde_json::Value>, sqlx::Error> {
    let found: Option<Option<serde_json::Value>> = sqlx::query_scalar(
        "SELECT e -> 'document'
         FROM processing_flow_applies a, jsonb_array_elements(a.libraries) e
         WHERE a.state = 'applied' AND a.integration = $1 AND e ->> 'id' = $2
         ORDER BY a.applied_at DESC, a.id DESC LIMIT 1",
    )
    .bind(integration)
    .bind(id)
    .fetch_optional(pool)
    .await?;
    Ok(found.flatten())
}

/// An apply about to be written, before its acts.
pub struct NewApply<'a> {
    pub key: &'a str,
    pub version: i32,
    pub integration: &'a str,
    pub flow: &'a serde_json::Value,
    pub libraries: &'a serde_json::Value,
    pub hash: &'a str,
    pub by: &'a str,
    /// `apply` or `restore`.
    pub kind: &'a str,
    pub removed: &'a [String],
    pub tdarr_version: Option<&'a str>,
    pub plugins: &'a serde_json::Value,
    pub more_flows: &'a serde_json::Value,
}

/// Write an apply as `pending`, in the transaction that enqueues its acts. Answers its id.
pub async fn insert_apply(conn: &mut PgConnection, a: &NewApply<'_>) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO processing_flow_applies
             (key, version, integration, flow, libraries, hash, applied_by, kind, state, removed,
              tdarr_version, plugins, more_flows)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'pending', $9, $10, $11, $12)
         RETURNING id",
    )
    .bind(a.key)
    .bind(a.version)
    .bind(a.integration)
    .bind(Json(a.flow))
    .bind(Json(a.libraries))
    .bind(a.hash)
    .bind(a.by)
    .bind(a.kind)
    .bind(a.removed)
    .bind(a.tdarr_version)
    .bind(Json(a.plugins))
    .bind(Json(a.more_flows))
    .fetch_one(conn)
    .await
}

/// Acts named among an apply's after the first: its libraries' writes and removals, enqueued
/// once its flow's write was confirmed.
pub async fn add_apply_acts(
    conn: &mut PgConnection,
    id: i64,
    acts: &[i64],
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE processing_flow_applies SET acts = acts || $2::bigint[] WHERE id = $1")
        .bind(id)
        .bind(acts)
        .execute(conn)
        .await
        .map(|_| ())
}

/// A pending apply failed with no act of its own failing (`failure` says why). Answers the apply
/// after, `None` for one that was not pending.
pub async fn fail_apply(
    conn: &mut PgConnection,
    id: i64,
    failure: &serde_json::Value,
) -> Result<Option<FlowApply>, sqlx::Error> {
    sqlx::query_as::<_, FlowApply>(sqlx::AssertSqlSafe(format!(
        "UPDATE processing_flow_applies SET state = 'failed', settled_at = now(), failure = $2
         WHERE id = $1 AND state = 'pending'
         RETURNING {APPLY_COLUMNS}"
    )))
    .bind(id)
    .bind(Json(failure))
    .fetch_optional(conn)
    .await
}

/// The acts of an apply, in the order they were enqueued: the first is the flow's write.
pub async fn set_apply_acts(
    conn: &mut PgConnection,
    id: i64,
    acts: &[i64],
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE processing_flow_applies SET acts = $2, act_id = ($2::bigint[])[1] WHERE id = $1",
    )
    .bind(id)
    .bind(acts)
    .execute(conn)
    .await
    .map(|_| ())
}

/// One act of a pending apply settled: confirmed, or failed or cancelled (`failure` says why).
/// The apply is `applied` once every one of its acts is confirmed, `failed` the moment one is
/// not. Answers the apply as it is after, when it moved: `None` for an apply that was not pending
/// or holds no such act.
pub async fn apply_act_settled(
    conn: &mut PgConnection,
    id: i64,
    act: i64,
    confirmed: bool,
    failure: Option<&serde_json::Value>,
) -> Result<Option<FlowApply>, sqlx::Error> {
    // The update's own answer: a statement that read the table after it would not see it.
    sqlx::query_as::<_, FlowApply>(sqlx::AssertSqlSafe(format!(
        "UPDATE processing_flow_applies
         SET confirmed = CASE WHEN $3 AND NOT ($2 = ANY (confirmed))
                              THEN array_append(confirmed, $2) ELSE confirmed END,
             state = CASE WHEN NOT $3 THEN 'failed'
                          WHEN acts <@ array_append(confirmed, $2) THEN 'applied'
                          ELSE state END,
             settled_at = CASE WHEN NOT $3 OR acts <@ array_append(confirmed, $2)
                               THEN now() ELSE settled_at END,
             failure = CASE WHEN NOT $3 THEN $4 ELSE failure END
         WHERE id = $1 AND state = 'pending' AND $2 = ANY (acts)
         RETURNING {APPLY_COLUMNS}"
    )))
    .bind(id)
    .bind(act)
    .bind(confirmed)
    .bind(failure.map(Json))
    .fetch_optional(conn)
    .await
}

// The controller's runs ----------------------------------------------------------------------

/// A controller run about to be stored: queued, with its plan.
pub struct NewControllerRun<'a> {
    /// `<worker>:<run id>`.
    pub id: &'a str,
    /// The worker it is handed to.
    pub integration: &'a str,
    /// The run id, in the ledger's form.
    pub job_id: &'a str,
    /// The Tdarr flow it runs: `singularr-<key>`.
    pub flow: &'a str,
    pub flow_key: &'a str,
    pub flow_name: &'a str,
    pub flow_version: i32,
    pub class: &'a str,
    pub trial: bool,
    pub plan: &'a serde_json::Value,
    pub chosen: &'a serde_json::Value,
    pub source_path: &'a str,
    pub source_size: i64,
    pub title_id: Option<i64>,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub requested_by: &'a str,
    pub root: &'a str,
    pub library: &'a str,
    pub run_folder: &'a str,
    pub queue_path: &'a str,
    /// The variant whose flow and library the run is enqueued in (S3 of #254).
    pub variant: Option<&'a str>,
}

/// Store a run queued. `false` when an open run of the controller's holds the source already
/// (`processing_runs_one_open_source`): nothing is stored then.
pub async fn insert_controller_run(
    conn: &mut PgConnection,
    r: &NewControllerRun<'_>,
) -> Result<bool, sqlx::Error> {
    let stored: Option<String> = sqlx::query_scalar(
        "INSERT INTO processing_runs (id, integration, job_id, flow, trigger_text, state,
                                      created_at, updated_at, queue_path, source_path,
                                      source_size, raw, title_id, season_number,
                                      episode_number, controller, flow_key, flow_version,
                                      class, plan, chosen, run_folder, root, library,
                                      requested_by, flow_name, variant, trial)
         VALUES ($1, $2, $3, $4, $6, 'queued', now(), now(), $5, $7, $8, '{}', $9, $10, $11,
                 true, $12, $13, $6, $14, $15, $16, $17, $18, $19, $20, $21, $22)
         ON CONFLICT DO NOTHING
         RETURNING id",
    )
    .bind(r.id)
    .bind(r.integration)
    .bind(r.job_id)
    .bind(r.flow)
    .bind(r.queue_path)
    .bind(r.class)
    .bind(r.source_path)
    .bind(r.source_size)
    .bind(r.title_id)
    .bind(r.season)
    .bind(r.episode)
    .bind(r.flow_key)
    .bind(r.flow_version)
    .bind(Json(r.plan))
    .bind(Json(r.chosen))
    .bind(r.run_folder)
    .bind(r.root)
    .bind(r.library)
    .bind(r.requested_by)
    .bind(r.flow_name)
    .bind(r.variant)
    .bind(r.trial)
    .fetch_optional(conn)
    .await?;
    Ok(stored.is_some())
}

/// The open runs of any service, bridge or worker, the controller's included, staged from a
/// source.
pub async fn open_of_any_source(pool: &PgPool, source_path: &str) -> Result<Vec<Run>, sqlx::Error> {
    sqlx::query_as::<_, Run>(sqlx::AssertSqlSafe(format!(
        "{SELECT} WHERE r.source_path = $1 AND r.state = ANY($2) ORDER BY r.created_at"
    )))
    .bind(source_path)
    .bind(open_states())
    .fetch_all(pool)
    .await
}

/// The controller's open runs: the queue, `hand` before `rule` before `batch`, the oldest first
/// in each class.
pub async fn controller_open(pool: &PgPool) -> Result<Vec<Run>, sqlx::Error> {
    sqlx::query_as::<_, Run>(sqlx::AssertSqlSafe(format!(
        "{SELECT} WHERE r.controller AND r.state = ANY($1)
         ORDER BY CASE r.class WHEN 'hand' THEN 0 WHEN 'rule' THEN 1 ELSE 2 END,
                  r.created_at, r.id"
    )))
    .bind(open_states())
    .fetch_all(pool)
    .await
}

// Cleanup and its scheduler share this predicate. Older runs may record the recovery
// output only in a JSON document. Retention expiry never releases that output.
const CLEANABLE: &str = "r.controller AND NOT r.trial AND NOT (r.state = ANY($1))
    AND r.failure IS DISTINCT FROM 'place'
    AND NOT (r.state = 'imported' AND COALESCE(r.plan #>> '{output,to}', 'manager') = 'manager'
             AND jsonb_typeof(r.handback #> '{import,file}') IS DISTINCT FROM 'object'
             AND NOT COALESCE(r.handback #>> '{identity,verdict}' = 'imported'
                 AND jsonb_typeof(r.handback #> '{identity,file}') = 'object', false))
    AND NOT (r.state IN ('failed', 'refused', 'cancelled') AND
        (r.output_path IS NOT NULL OR r.result_path IS NOT NULL
         OR r.result #>> '{output,path}' IS NOT NULL
         OR r.handback #>> '{output,path}' IS NOT NULL
         OR r.handback #>> '{import,act}' IS NOT NULL
         OR COALESCE(r.failure IN ('identity', 'import', 'verify', 'confirm', 'after'), false)))";

/// A closed run whose files the owner no longer wants. Nothing else releases a trial's folder, or
/// one with the output of a run that failed after its encode.
const UNWANTED: &str =
    "r.controller AND r.files_unwanted_at IS NOT NULL AND NOT (r.state = ANY($1))";

/// Re-read eligibility under a lock held until removal and its journal update finish.
pub async fn lock_cleanup(conn: &mut PgConnection, id: &str) -> Result<Option<Run>, sqlx::Error> {
    sqlx::query_as::<_, Run>(sqlx::AssertSqlSafe(format!(
        "{SELECT} WHERE (({CLEANABLE}) OR ({UNWANTED})) AND r.id = $2 FOR UPDATE"
    )))
    .bind(open_states())
    .bind(id)
    .fetch_optional(conn)
    .await
}

/// Closed controller runs with disposable work or queue records left to remove.
pub async fn controller_leftovers(
    pool: &PgPool,
    failed_before: DateTime<Utc>,
    touched_before: DateTime<Utc>,
    limit: i64,
) -> Result<Vec<Run>, sqlx::Error> {
    sqlx::query_as::<_, Run>(sqlx::AssertSqlSafe(format!(
        "{SELECT} WHERE (({CLEANABLE}) OR ({UNWANTED}))
           AND (r.folder_removed_at IS NULL OR r.record_removed_at IS NULL)
           AND (r.trial OR r.state NOT IN ('failed', 'refused') OR r.finished_at < $2)
           AND COALESCE(r.updated_at, r.created_at) < $3
         ORDER BY r.finished_at NULLS FIRST, r.id LIMIT $4"
    )))
    .bind(open_states())
    .bind(failed_before)
    .bind(touched_before)
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// Runs that closed imported or placed before `closed_before` whose placement left an original
/// with the placement worker, not released yet: the run and its placement act, the longest
/// unasked first (a release that could not be asked waits behind the others).
pub async fn retained_originals(
    pool: &PgPool,
    closed_before: DateTime<Utc>,
    limit: i64,
) -> Result<Vec<(String, i64)>, sqlx::Error> {
    sqlx::query_as::<_, (String, i64)>(
        "SELECT r.id, (r.handback->>'writer_act')::bigint FROM processing_runs r
          WHERE r.controller AND r.state IN ('imported', 'placed') AND r.finished_at < $1
            AND jsonb_typeof(r.handback->'writer_act') = 'number'
            AND jsonb_typeof(r.handback->'retained') = 'object'
            AND r.handback->'released' IS NULL
          ORDER BY COALESCE((r.handback->>'release_tried')::timestamptz, r.finished_at), r.id
          LIMIT $2",
    )
    .bind(closed_before)
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// The originals the placement worker keeps for the controller's runs: how many and their bytes.
/// A release the worker refused keeps its original and counts.
pub async fn retained_space(pool: &PgPool) -> Result<(i64, i64), sqlx::Error> {
    sqlx::query_as::<_, (i64, i64)>(
        "SELECT count(*), COALESCE(sum((r.handback->'retained'->>'bytes')::bigint), 0)::bigint
           FROM processing_runs r
          WHERE r.controller AND jsonb_typeof(r.handback->'retained') = 'object'
            AND (r.handback->'released' IS NULL OR r.handback->'released' ? 'held')",
    )
    .fetch_one(pool)
    .await
}

/// Runs of the controller with an import an earlier hand-back sent (a manager import without a
/// placement phase) not yet checked after the upgrade (`handback.earlier`), found by the acts' own
/// run id: an earlier Retry may have emptied the record's reference. The longest unchecked first.
pub async fn unchecked_imports(pool: &PgPool, limit: i64) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar::<_, String>(
        "SELECT r.id FROM processing_runs r
          WHERE r.controller AND r.handback->'earlier' IS NULL
            AND r.id IN (SELECT a.request->>'run' FROM acts a
                          WHERE a.kind = 'manager' AND a.action = 'import-file'
                            AND NOT (a.request ? 'phase'))
          ORDER BY COALESCE((r.handback->>'earlier_tried')::timestamptz, r.created_at), r.id
          LIMIT $1",
    )
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// Every import an earlier hand-back sent for a run, by the run's own id, whatever its record still
/// names: the manager imports without a placement phase, oldest first.
pub async fn earlier_imports_of(pool: &PgPool, run: &str) -> Result<Vec<i64>, sqlx::Error> {
    sqlx::query_scalar::<_, i64>(
        "SELECT a.id FROM acts a
          WHERE a.kind = 'manager' AND a.action = 'import-file' AND a.request->>'run' = $1
            AND NOT (a.request ? 'phase')
          ORDER BY a.id",
    )
    .bind(run)
    .fetch_all(pool)
    .await
}

/// The outputs failed, refused and canceled runs of the controller keep in their run folders: how
/// many runs and their bytes. Nothing releases them; a person does.
pub async fn kept_outputs(pool: &PgPool) -> Result<(i64, i64), sqlx::Error> {
    sqlx::query_as::<_, (i64, i64)>(
        "SELECT count(*), COALESCE(sum(COALESCE(r.output_size,
                    (r.result #>> '{output,size}')::bigint, 0)), 0)::bigint
           FROM processing_runs r
          WHERE r.controller AND (r.state IN ('failed', 'refused', 'cancelled')
                                 OR (r.trial AND r.state = 'checked'))
            AND r.folder_removed_at IS NULL AND r.files_unwanted_at IS NULL
            AND (r.output_path IS NOT NULL OR r.result #>> '{output,path}' IS NOT NULL
                 OR r.handback #>> '{output,path}' IS NOT NULL)",
    )
    .fetch_one(pool)
    .await
}

/// A run closed by an act's settlement: the next sweep closes it, with no wait.
pub async fn sweep_soon(conn: &mut PgConnection, id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE processing_runs SET updated_at = now() - interval '1 day' WHERE id = $1")
        .bind(id)
        .execute(conn)
        .await
        .map(|_| ())
}

/// A run was looked at by the sweep now.
pub async fn touch_run(conn: &mut PgConnection, id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE processing_runs SET updated_at = now() WHERE id = $1")
        .bind(id)
        .execute(conn)
        .await
        .map(|_| ())
}

/// A closed run failed after all, for a person to look at: its class and why. Answers the run
/// after; `None` for a run that is open or not the controller's.
pub async fn fail_closed(
    conn: &mut PgConnection,
    id: &str,
    failure: &str,
    detail: &str,
) -> Result<Option<Run>, sqlx::Error> {
    sqlx::query_as::<_, Run>(sqlx::AssertSqlSafe(format!(
        "WITH failed AS (
             UPDATE processing_runs
             SET state = 'failed', failure = $3, detail = $4, updated_at = now(),
                 finished_at = COALESCE(finished_at, now())
             WHERE id = $1 AND controller AND NOT (state = ANY($2))
             RETURNING *
         ) {}",
        SELECT.replace("FROM processing_runs r", "FROM failed r")
    )))
    .bind(id)
    .bind(open_states())
    .bind(failure)
    .bind(detail)
    .fetch_optional(conn)
    .await
}

/// A run's mark that its record in Tdarr goes before it is handed over again.
pub async fn set_record_first(
    conn: &mut PgConnection,
    id: &str,
    first: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE processing_runs SET record_first = $2 WHERE id = $1")
        .bind(id)
        .bind(first)
        .execute(conn)
        .await
        .map(|_| ())
}

/// One run, its row held until the transaction ends.
pub async fn run_for_update(conn: &mut PgConnection, id: &str) -> Result<Option<Run>, sqlx::Error> {
    sqlx::query_as::<_, Run>(sqlx::AssertSqlSafe(format!(
        "{SELECT} WHERE r.id = $1 FOR UPDATE"
    )))
    .bind(id)
    .fetch_optional(conn)
    .await
}

/// What a controller run carries beside its row: its plan, the settings chosen, run.json as
/// written, result.json as last read and its hand-back so far.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct RunPapers {
    pub plan: Option<serde_json::Value>,
    pub chosen: Option<serde_json::Value>,
    pub run_json: Option<serde_json::Value>,
    pub result: Option<serde_json::Value>,
    pub handback: Option<serde_json::Value>,
}

const PAPERS: &str =
    "SELECT plan, chosen, run_json, result, handback FROM processing_runs WHERE id = $1";

pub async fn papers(pool: &PgPool, id: &str) -> Result<Option<RunPapers>, sqlx::Error> {
    sqlx::query_as::<_, RunPapers>(PAPERS)
        .bind(id)
        .fetch_optional(pool)
        .await
}

/// The same papers inside a transaction.
pub async fn papers_in(
    conn: &mut PgConnection,
    id: &str,
) -> Result<Option<RunPapers>, sqlx::Error> {
    sqlx::query_as::<_, RunPapers>(PAPERS)
        .bind(id)
        .fetch_optional(conn)
        .await
}

/// A run's hand-back as it stands now.
pub async fn set_handback(
    conn: &mut PgConnection,
    id: &str,
    handback: &serde_json::Value,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE processing_runs SET handback = $2, updated_at = now() WHERE id = $1")
        .bind(id)
        .bind(Json(handback))
        .execute(conn)
        .await
        .map(|_| ())
}

/// A run's note while it waits in its hand-back (why it waits), without a move.
pub async fn note_run(
    conn: &mut PgConnection,
    id: &str,
    detail: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE processing_runs SET detail = $2 WHERE id = $1 AND detail IS DISTINCT FROM $2",
    )
    .bind(id)
    .bind(detail)
    .execute(conn)
    .await
    .map(|_| ())
}

/// A run refused at its hand-back: closed `refused`, with the class of the refusal and why.
pub async fn refuse_run(
    conn: &mut PgConnection,
    id: &str,
    failure: &str,
    detail: &str,
) -> Result<Option<Run>, sqlx::Error> {
    let moved = move_run(conn, id, &OPEN_STATES, "refused", Some(detail)).await?;
    if moved.is_some() {
        sqlx::query("UPDATE processing_runs SET failure = $2 WHERE id = $1")
            .bind(id)
            .bind(failure)
            .execute(&mut *conn)
            .await?;
    }
    Ok(moved.map(|mut r| {
        r.failure = Some(failure.to_string());
        r
    }))
}

/// Reopen just the verification of a retained output. Keep the evidence and worker record.
pub async fn retry_trial(
    conn: &mut PgConnection,
    id: &str,
    actor: &str,
) -> Result<Option<Run>, sqlx::Error> {
    sqlx::query_as::<_, Run>(sqlx::AssertSqlSafe(format!(
        "WITH moved AS (
             UPDATE processing_runs
             SET state = 'verifying', updated_at = now(), finished_at = NULL, requested_by = $2,
                 failed_step = NULL, failure = NULL, detail = NULL
             WHERE id = $1 AND trial AND state = 'failed' AND failure = 'verify'
               AND cancel_asked_at IS NULL AND act_id IS NULL AND files_unwanted_at IS NULL
             RETURNING *
         ) {}",
        SELECT.replace("FROM processing_runs r", "FROM moved r")
    )))
    .bind(id)
    .bind(actor)
    .fetch_optional(conn)
    .await
}

/// The owner no longer wants the files of a closed trial, or of a run that failed, was refused or
/// was canceled: the run after. `None` when it is open, has nothing left, was given up before, or
/// its files are still needed: an act of it is on its way, or a placement is half done.
pub async fn give_up_files(conn: &mut PgConnection, id: &str) -> Result<Option<Run>, sqlx::Error> {
    sqlx::query_as::<_, Run>(sqlx::AssertSqlSafe(format!(
        "WITH given AS (
             UPDATE processing_runs SET files_unwanted_at = now()
             WHERE id = $2 AND controller AND NOT (state = ANY($1)) AND files_unwanted_at IS NULL
               AND (trial OR (state IN ('failed', 'refused', 'cancelled') AND act_id IS NULL
                              AND folder_removed_at IS NULL AND failure IS DISTINCT FROM 'place'))
             RETURNING *
         ) {}",
        SELECT.replace("FROM processing_runs r", "FROM given r")
    )))
    .bind(open_states())
    .bind(id)
    .fetch_optional(conn)
    .await
}

/// A run whose hand-back failed, handing back again for a retry: open once more, its failure
/// cleared; its folder, its steps and Tdarr's record kept, no new encode. A unique violation is
/// another open run of its file, started since.
pub async fn hand_back_again(
    conn: &mut PgConnection,
    id: &str,
    actor: &str,
) -> Result<Option<Run>, sqlx::Error> {
    let moved = move_run(conn, id, &["failed"], "handing_back", None).await?;
    if moved.is_some() {
        sqlx::query(
            "UPDATE processing_runs SET requested_by = $2, failed_step = NULL, failure = NULL, cancel_asked_at = NULL
             WHERE id = $1",
        )
        .bind(id)
        .bind(actor)
        .execute(&mut *conn)
        .await?;
    }
    Ok(moved.map(|mut r| {
        r.requested_by = Some(actor.to_string());
        r.failure = None;
        r.failed_step = None;
        r
    }))
}

/// Refresh an unsent run after a worker read. A cancel, handoff or newer read wins.
pub(super) async fn flow_hold_detail(
    pool: &PgPool,
    run: &Run,
    why: &str,
) -> Result<(), sqlx::Error> {
    if run.detail.as_deref() != Some(why) {
        sqlx::query(
            "UPDATE processing_runs SET detail = $3, updated_at = now()
             WHERE id = $1 AND controller AND state = 'staged' AND act_id IS NULL
               AND cancel_asked_at IS NULL AND detail IS NOT DISTINCT FROM $2",
        )
        .bind(&run.id)
        .bind(run.detail.as_deref())
        .bind(why)
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// A controller run moved from one of `from` to `to`, with why when it says. A closed state ends
/// it now. Answers the run after; `None` when it was in no state of `from`.
pub async fn move_run(
    conn: &mut PgConnection,
    id: &str,
    from: &[&str],
    to: &str,
    detail: Option<&str>,
) -> Result<Option<Run>, sqlx::Error> {
    let from: Vec<String> = from.iter().map(|s| s.to_string()).collect();
    let closed = !OPEN_STATES.contains(&to);
    sqlx::query_as::<_, Run>(sqlx::AssertSqlSafe(format!(
        "WITH moved AS (
             UPDATE processing_runs
             SET state = $3, detail = $4, updated_at = now(),
                 finished_at = CASE WHEN $5 THEN now() ELSE NULL END
             WHERE id = $1 AND controller AND state = ANY($2)
             RETURNING *
         ) {}",
        SELECT.replace("FROM processing_runs r", "FROM moved r")
    )))
    .bind(id)
    .bind(from)
    .bind(to)
    .bind(detail)
    .bind(closed)
    .fetch_optional(conn)
    .await
}

/// A run failed: at a step when one says, with the class of its failure and why.
pub async fn fail_run(
    conn: &mut PgConnection,
    id: &str,
    step: Option<i32>,
    failure: &str,
    detail: &str,
) -> Result<Option<Run>, sqlx::Error> {
    let moved = move_run(conn, id, &OPEN_STATES, "failed", Some(detail)).await?;
    if moved.is_some() {
        sqlx::query("UPDATE processing_runs SET failed_step = $2, failure = $3 WHERE id = $1")
            .bind(id)
            .bind(step)
            .bind(failure)
            .execute(&mut *conn)
            .await?;
    }
    Ok(moved.map(|mut r| {
        r.failed_step = step;
        r.failure = Some(failure.to_string());
        r
    }))
}

/// Keep the approved input's measured picture duration independently of Tdarr's files.
pub async fn set_source_video_seconds(
    conn: &mut PgConnection,
    id: &str,
    seconds: f64,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE processing_runs SET plan = jsonb_set(plan, '{frame,source_video_seconds}', to_jsonb($2::float8)) WHERE id = $1")
        .bind(id).bind(seconds).execute(conn).await.map(|_| ())
}

/// Keep the content of a run's source read at its stage, as the source it was given.
pub async fn set_source_content(
    conn: &mut PgConnection,
    id: &str,
    content: &singularr_platform::placement::Content,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE processing_runs SET plan = jsonb_set(plan, '{frame,source_content}', $2)
         WHERE id = $1",
    )
    .bind(id)
    .bind(Json(content))
    .execute(conn)
    .await
    .map(|_| ())
}

/// Keep the approved input's video and audio tracks, as its stage read them: what the hand-back's
/// tracks agree compares the output's with ([`singularr_core::flow::verify`]).
pub async fn set_source_tracks(
    conn: &mut PgConnection,
    id: &str,
    tracks: &serde_json::Value,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE processing_runs SET plan = jsonb_set(plan, '{frame,source_tracks}', $2) WHERE id = $1",
    )
    .bind(id)
    .bind(Json(tracks))
    .execute(conn)
    .await
    .map(|_| ())
}

/// The hand-back's checks of a verify step, into the step's evidence under `handback` beside the
/// node's own record, if any. The step fails when one of them failed, and is done once they pass:
/// again after a retry of the hand-back, and also when the node was given nothing of the step and
/// left it waiting or skipped. A step its node failed stays failed.
pub async fn set_step_handback<'e>(
    pool: impl sqlx::Executor<'e, Database = sqlx::Postgres>,
    run: &str,
    index: i32,
    failed: bool,
    handback: &serde_json::Value,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE processing_run_steps
         SET evidence = jsonb_set(COALESCE(evidence, '{}'::jsonb), '{handback}', $3),
             state = CASE WHEN $4 THEN 'failed'
                          WHEN state = 'failed'
                               AND NOT COALESCE(evidence ? 'handback', false) THEN state
                          ELSE 'done' END
         WHERE run = $1 AND index = $2",
    )
    .bind(run)
    .bind(index)
    .bind(Json(handback))
    .bind(failed)
    .execute(pool)
    .await
    .map(|_| ())
}

/// run.json as written at the stage.
pub async fn set_run_json(
    conn: &mut PgConnection,
    id: &str,
    run_json: &serde_json::Value,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE processing_runs SET run_json = $2, updated_at = now() WHERE id = $1")
        .bind(id)
        .bind(Json(run_json))
        .execute(conn)
        .await
        .map(|_| ())
}

/// The act on its way for a run, or none.
pub async fn set_run_act(
    conn: &mut PgConnection,
    id: &str,
    act: Option<i64>,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE processing_runs SET act_id = $2 WHERE id = $1")
        .bind(id)
        .bind(act)
        .execute(conn)
        .await
        .map(|_| ())
}

/// Tdarr holds a record of the run's file, or a worker is on it: `handed_at` once, the last time
/// seen each time. The record stands again: a close removes it.
pub async fn seen_in_tdarr(conn: &mut PgConnection, id: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE processing_runs
         SET handed_at = COALESCE(handed_at, now()), seen_in_tdarr_at = now(),
             record_removed_at = NULL
         WHERE id = $1",
    )
    .bind(id)
    .execute(conn)
    .await
    .map(|_| ())
}

/// result.json as the toolkit last wrote it, with the output it names.
pub async fn set_result(
    conn: &mut PgConnection,
    id: &str,
    result: &serde_json::Value,
    output: Option<(&str, i64)>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE processing_runs SET result = $2, output_path = $3, output_size = $4 WHERE id = $1",
    )
    .bind(id)
    .bind(Json(result))
    .bind(output.map(|o| o.0))
    .bind(output.map(|o| o.1))
    .execute(conn)
    .await
    .map(|_| ())
}

/// A cancel was asked for the run.
pub async fn cancel_asked(conn: &mut PgConnection, id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE processing_runs SET cancel_asked_at = now() WHERE id = $1")
        .bind(id)
        .execute(conn)
        .await
        .map(|_| ())
}

/// The run folder is gone.
pub async fn folder_removed(conn: &mut PgConnection, id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE processing_runs SET folder_removed_at = now() WHERE id = $1")
        .bind(id)
        .execute(conn)
        .await
        .map(|_| ())
}

/// Tdarr's record of the run's file is gone.
pub async fn record_removed(conn: &mut PgConnection, id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE processing_runs SET record_removed_at = now() WHERE id = $1")
        .bind(id)
        .execute(conn)
        .await
        .map(|_| ())
}

/// A failed run queued again for a retry: open once more, its failure cleared, its folder and
/// the steps it did kept, marked so that its record in Tdarr goes before it is handed over again.
/// A unique violation is another open run of its file, started since.
pub async fn requeue_run(
    conn: &mut PgConnection,
    id: &str,
    actor: &str,
) -> Result<Option<Run>, sqlx::Error> {
    let moved = move_run(conn, id, &["failed"], "queued", None).await?;
    if moved.is_some() {
        sqlx::query(
            "UPDATE processing_runs SET requested_by = $2, failed_step = NULL, failure = NULL, result = NULL,
                    seen_in_tdarr_at = NULL, cancel_asked_at = NULL, record_first = true,
                    record_removed_at = NULL, folder_removed_at = NULL
             WHERE id = $1",
        )
        .bind(id)
        .bind(actor)
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            "UPDATE processing_run_steps SET state = 'waiting', ended = NULL
             WHERE run = $1 AND state IN ('failed', 'working')",
        )
        .bind(id)
        .execute(&mut *conn)
        .await?;
    }
    Ok(moved.map(|mut r| {
        r.requested_by = Some(actor.to_string());
        r
    }))
}

/// One step of a controller run as stored.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct StepRow {
    pub run: String,
    pub index: i32,
    pub kind: String,
    pub state: String,
    pub started: Option<DateTime<Utc>>,
    pub ended: Option<DateTime<Utc>>,
    pub evidence: Option<serde_json::Value>,
    pub tdarr_job: Option<String>,
}

/// A run's steps, each `waiting`, in the order it runs them. A step stored already stays.
pub async fn put_steps(
    conn: &mut PgConnection,
    run: &str,
    steps: &[(i32, String)],
) -> Result<(), sqlx::Error> {
    let indexes: Vec<i32> = steps.iter().map(|s| s.0).collect();
    let kinds: Vec<String> = steps.iter().map(|s| s.1.clone()).collect();
    sqlx::query(
        "INSERT INTO processing_run_steps (run, index, kind)
         SELECT $1, i, k FROM unnest($2::int[], $3::text[]) AS s(i, k)
         ON CONFLICT DO NOTHING",
    )
    .bind(run)
    .bind(indexes)
    .bind(kinds)
    .execute(conn)
    .await
    .map(|_| ())
}

/// A step as the newest evidence says it is. Its evidence and its Tdarr job stay when none is
/// given. Answers whether anything changed.
pub async fn set_step(conn: &mut PgConnection, s: &StepRow) -> Result<bool, sqlx::Error> {
    sqlx::query(
        "UPDATE processing_run_steps
         SET state = $3, started = $4, ended = $5,
             evidence = COALESCE($6, evidence), tdarr_job = COALESCE($7, tdarr_job)
         WHERE run = $1 AND index = $2
           AND (state IS DISTINCT FROM $3 OR started IS DISTINCT FROM $4
                OR ended IS DISTINCT FROM $5
                OR ($6::jsonb IS NOT NULL AND evidence IS DISTINCT FROM $6::jsonb)
                OR ($7::text IS NOT NULL AND tdarr_job IS DISTINCT FROM $7::text))",
    )
    .bind(&s.run)
    .bind(s.index)
    .bind(&s.state)
    .bind(s.started)
    .bind(s.ended)
    .bind(s.evidence.as_ref().map(Json))
    .bind(&s.tdarr_job)
    .execute(conn)
    .await
    .map(|r| r.rows_affected() == 1)
}

/// The Tdarr jobs a run's steps ran in, in their order, each once: the job reports a closing
/// event names. Inside a transaction.
pub async fn run_jobs(conn: &mut PgConnection, run: &str) -> Result<Vec<String>, sqlx::Error> {
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT tdarr_job FROM processing_run_steps
         WHERE run = $1 AND tdarr_job IS NOT NULL ORDER BY index",
    )
    .bind(run)
    .fetch_all(conn)
    .await?;
    let mut jobs: Vec<String> = Vec::new();
    for j in rows {
        if !jobs.contains(&j) {
            jobs.push(j);
        }
    }
    Ok(jobs)
}

/// A run's steps, in order.
pub async fn steps_of(pool: &PgPool, run: &str) -> Result<Vec<StepRow>, sqlx::Error> {
    sqlx::query_as::<_, StepRow>(
        "SELECT run, index, kind, state, started, ended, evidence, tdarr_job
         FROM processing_run_steps WHERE run = $1 ORDER BY index",
    )
    .bind(run)
    .fetch_all(pool)
    .await
}

/// Last time the processing history actually listed an imported output.
/// A queue or a worker heartbeat alone never contributes to this observation.
pub(crate) async fn last_outputs(
    pool: &PgPool,
) -> Result<Vec<(String, DateTime<Utc>)>, sqlx::Error> {
    sqlx::query_as("SELECT integration,max(last_seen_at) FROM processing_runs WHERE state='imported' AND nullif(result_path,'') IS NOT NULL GROUP BY integration")
        .fetch_all(pool).await
}
