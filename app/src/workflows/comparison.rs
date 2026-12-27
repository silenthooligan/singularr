//! Read one manager catalog against one explicitly selected media server section.
//! Never infer a section from its path or a policy from its display name.
use super::Runtime;
use crate::{
    acquire::readiness::{Context, LibraryIdentity, LibraryReadiness, ReadinessState, SectionLink},
    catalog::defined,
    core::{
        auth::Caller,
        error::{AppError, AppResult},
    },
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use utoipa::ToSchema;

mod items;
mod scores;

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in=Query,rename_all="camelCase")]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct ComparisonQuery {
    pub manager: String,
    pub library: String,
    /// A media server library id, selected separately from the manager library.
    pub section: Option<String>,
    pub group: Option<String>,
    pub page: Option<u32>,
    pub title_id: Option<i64>,
    pub copy_id: Option<i64>,
    pub season: Option<i32>,
    pub episode: Option<i32>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LibraryComparison {
    observed_at: DateTime<Utc>,
    titles_at: Option<DateTime<Utc>>,
    manager_current: bool,
    listing_complete: bool,
    prune_on_removal: bool,
    native_profile: Option<String>,
    manager: String,
    library: String,
    policy_hash: String,
    sections: Vec<ComparisonSection>,
    section: Option<LibraryReadiness>,
    roots: Vec<String>,
    destinations: Vec<String>,
    category: Option<String>,
    counts: Vec<items::ComparisonCount>,
    page: u32,
    page_size: i64,
    titles: Vec<items::ComparisonTitle>,
    files: Vec<items::ComparisonFile>,
    files_truncated: bool,
    scopes: Vec<items::ComparisonScope>,
    scopes_truncated: bool,
    scoring: Option<scores::ScoreComparison>,
    queue: Vec<QueueRisk>,
    queue_truncated: bool,
    schedules: Vec<ComparisonSchedule>,
    mapping: Vec<MappingReview>,
    recovery: Vec<&'static str>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct ComparisonSection {
    library: String,
    name: String,
    observed_at: DateTime<Utc>,
    manager: Option<String>,
    definition: Option<String>,
}

#[derive(Serialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
struct QueueRisk {
    title: Option<String>,
    client: Option<String>,
    category: Option<String>,
    status: Option<String>,
    observed_at: DateTime<Utc>,
    competing: bool,
    unresolved: bool,
    native: bool,
}

#[derive(Serialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
struct ComparisonSchedule {
    key: String,
    enabled: bool,
    pending: bool,
    next_run_at: Option<DateTime<Utc>>,
}

#[derive(Serialize, ToSchema)]
struct MappingReview {
    subject: &'static str,
    state: &'static str,
    reason: &'static str,
}

fn mappings(
    roots: &[String],
    destinations: &[String],
    category: Option<&str>,
) -> Vec<MappingReview> {
    let exact = !roots.is_empty()
        && !destinations.is_empty()
        && roots.iter().all(|p| destinations.contains(p))
        && destinations.iter().all(|p| roots.contains(p));
    [
        ("Root folders",if exact {"samePaths"} else {"review"},"Compare mounts and write access. Matching path text alone cannot establish storage identity."),
        ("Download category",if category.is_some() {"review"}else{"unknown"},"Verify the client and category against the original manager. Keep only one importer."),
        ("Monitoring","review","Each recorded on or off choice needs an explicit Native scope. An unmonitored title is not a do-not-add exclusion."),
        ("Quality profiles","review","Only explicit manager profile bindings select local rules. A binding does not prove identical scoring."),
        ("Custom formats","review","Compare recorded format names and totals. Unreported manager points are unknown."),
        ("Cutoffs","review","Compare the local quality and score stopping rules to the original profile."),
        ("Lists and exclusions","unsupported","Manager list subscriptions, exclusions and per-episode overrides cannot be inferred from a title read."),
        ("Naming","unsupported","Original naming templates do not transfer with existing file names."),
    ].into_iter().map(|(subject,state,reason)|MappingReview{subject,state,reason}).collect()
}

async fn work(
    conn: &mut PgConnection,
    manager: &str,
    library: &str,
    definition: Option<&str>,
    category: Option<&str>,
) -> AppResult<(Vec<QueueRisk>, bool, Vec<ComparisonSchedule>)> {
    // Do not join downloads by title. A queue claim without a client row is
    // evidence too. A category collision alone never establishes ownership.
    let mut rows:Vec<QueueRisk>=sqlx::query_as(
        "WITH claims AS (
           SELECT q.*, t.title_id FROM download_claims q LEFT JOIN title_engines t
             ON t.engine=q.manager AND t.engine_title_id=q.engine_title_id AND t.library_id=$2
           WHERE q.manager=$1 AND q.source='queue'
         ), active AS (SELECT * FROM downloads WHERE absent_since IS NULL),
         scope AS (
           SELECT q.download_id,q.title_id,q.seen_at,q.status,q.queue_id,
             d.client,d.hash,d.category,d.owner,d.updated_at,d.title_id AS local_title
           FROM claims q FULL JOIN active d ON upper(d.hash)=q.download_id
           WHERE q.queue_id IS NOT NULL OR d.owner=$1 OR ($4::text IS NOT NULL AND d.category=$4)
             OR EXISTS(SELECT FROM native_grabs g WHERE g.library_id=$3 AND g.client=d.client AND g.download_id=d.hash)
         )
         SELECT t.title,s.client,s.category,s.status,least(s.updated_at,s.seen_at) AS observed_at,
           (EXISTS(SELECT FROM download_claims other WHERE other.source='queue'
             AND other.manager<>$1 AND other.download_id=coalesce(s.download_id,upper(s.hash)))
            OR (s.owner IS NOT NULL AND s.owner<>$1)
            OR (s.queue_id IS NOT NULL AND EXISTS(SELECT FROM native_grabs g JOIN acts a ON a.id=g.act_id
              WHERE g.client=s.client AND g.download_id=s.hash AND a.state='confirmed'
              AND NOT EXISTS(SELECT FROM native_imports i WHERE i.grab_act_id=g.act_id)
              AND NOT EXISTS(SELECT FROM failed_releases f WHERE f.act_id=g.act_id)))
            OR EXISTS(SELECT FROM native_imports i WHERE i.client=s.client AND i.download_id=s.hash
             AND i.state<>ALL($5))) AS competing,
           (s.client IS NULL OR s.queue_id IS NULL OR s.title_id IS NULL
            OR (s.local_title IS NOT NULL AND s.local_title<>s.title_id)
            OR count(*) OVER (PARTITION BY s.download_id)>1) AS unresolved,
           EXISTS(SELECT FROM native_grabs g WHERE g.client=s.client AND g.download_id=s.hash) AS native
         FROM scope s LEFT JOIN titles t ON t.id=coalesce(s.title_id,s.local_title)
         ORDER BY competing DESC,unresolved DESC,observed_at DESC,s.queue_id,s.client,s.hash LIMIT 101")
        .bind(manager).bind(library).bind(definition).bind(category)
        .bind(crate::import::model::CLOSED.as_slice()).fetch_all(&mut *conn).await?;
    let extra = rows.len() > 100;
    rows.truncate(100);
    let schedules=sqlx::query_as(
        "SELECT s.key,s.enabled,s.next_run_at,EXISTS (SELECT FROM jobs j WHERE j.schedule_key=s.key
         AND j.state IN ('queued','running')) AS pending FROM job_schedules s WHERE
         (s.integration=$1 AND s.kind LIKE 'manager.%') OR s.kind IN ('import.pass','acquire.collect','requests.fulfill')
         ORDER BY s.key").bind(manager).fetch_all(&mut *conn).await?;
    Ok((rows, extra, schedules))
}

pub(crate) async fn compare(
    s: &impl Runtime,
    caller: &Caller,
    q: ComparisonQuery,
) -> AppResult<LibraryComparison> {
    caller.owner_only("Library comparison")?;
    let invalid = || {
        AppError::bad_request(
            "Choose a configured manager, its own library and a matching section.",
        )
    };
    let engine = s
        .engines()
        .arrs
        .iter()
        .map(|a| a.engine())
        .find(|e| e.id == q.manager && e.library == q.library)
        .ok_or_else(invalid)?;
    let kind = engine.kind.as_str();
    let page = q.page.unwrap_or(1);
    if page == 0
        || q.title_id.is_some_and(|i| i <= 0)
        || q.copy_id.is_some_and(|i| i <= 0)
        || (q.copy_id.is_some() || q.season.is_some()) && q.title_id.is_none()
        || q.season.is_some() != q.episode.is_some()
        || q.season.is_some_and(|n| n < 0 || kind != "show")
        || q.episode.is_some_and(|n| n <= 0)
        || q.group
            .as_deref()
            .is_some_and(|g| !items::GROUPS.contains(&g))
    {
        return Err(AppError::bad_request(
            "Choose a valid comparison group and scope.",
        ));
    }
    let mut tx = s.pool().begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let data = defined::inventory_in(&mut tx).await?;
    let active = s.policy().current();
    let context = Context {
        config: s.config(),
        engines: s.engines(),
        caller,
        policy: &active.policy,
    };
    let report = context.report(&data, None, None);
    let mut sections = Vec::new();
    let mut section = None;
    for record in report.records {
        if record.identity == LibraryIdentity::Archived
            || record.kind.as_deref() != Some(kind)
            || record.link != SectionLink::Matched
        {
            continue;
        }
        let Some(id) = record.source_library.as_deref() else {
            continue;
        };
        let Some(row) = data.sections.iter().find(|r| r.section.library == id) else {
            continue;
        };
        if !row.linkable {
            continue;
        }
        let name = row
            .section
            .display_name
            .clone()
            .unwrap_or_else(|| row.section.observed_name.clone());
        sections.push(ComparisonSection {
            library: id.into(),
            name,
            observed_at: row.observed_at,
            manager: record
                .manager
                .clone()
                .or_else(|| row.section.discovered_manager.clone()),
            definition: record.definition_id.clone(),
        });
        if q.section.as_deref() == Some(id) {
            section = Some(record)
        }
    }
    if q.section.is_some() && section.is_none() {
        return Err(invalid());
    }
    let server = section
        .as_ref()
        .and_then(|r| r.observed.as_ref())
        .map(|b| b.source.as_str());
    let definition = section.as_ref().and_then(|r| r.definition_id.as_deref());
    let target = data
        .definitions
        .iter()
        .find(|d| Some(d.id.as_str()) == definition && !d.archived);
    let native_profile = target
        .filter(|d| d.definition.choices.mode == crate::catalog::configuration::Mode::Native)
        .and_then(|d| d.definition.choices.profile.clone());
    let destinations: Vec<_> = target
        .into_iter()
        .flat_map(|d| &d.definition.destinations)
        .map(|f| {
            if f.relative.is_empty() {
                f.root.clone()
            } else {
                format!("{}/{}", f.root.trim_end_matches('/'), f.relative)
            }
        })
        .collect();
    let category = target.and_then(|d| d.definition.download_category.clone());
    let (roots,titles_at,complete):(Vec<String>,Option<DateTime<Utc>>,bool)=sqlx::query_as(
        "SELECT coalesce(l.root_folders,'{}'),h.last_ok_at,
          coalesce(h.ok,false) AND coalesce((e.counts->>'shows_failed')::bigint,0)=0
          AND NOT coalesce(j.last_run_at>=h.last_run_at AND (j.failures>0 OR j.last_error IS NOT NULL),false)
          AND NOT EXISTS (SELECT FROM jobs job WHERE job.schedule_key=j.key AND job.state IN ('queued','running'))
         FROM (SELECT 1) anchor
         LEFT JOIN libraries l ON l.id=$2 AND coalesce(l.integration,l.id)=$1
         LEFT JOIN integration_health h ON h.integration=$1 AND h.pass='titles'
         LEFT JOIN engine_state e ON e.engine=$1
         LEFT JOIN job_schedules j ON j.key=$1||':titles' AND j.integration=$1 AND j.kind='manager.titles'")
        .bind(&q.manager).bind(&q.library).fetch_one(&mut *tx).await?;
    let sync = &s.config().sync;
    let manager_current = sync.enabled
        && complete
        && titles_at.is_some_and(|at| {
            (report.evaluated_at - at)
                .to_std()
                .is_ok_and(|age| age <= sync.titles.saturating_mul(2).saturating_add(sync.jitter))
        });
    let verified = manager_current
        && section
            .as_ref()
            .is_some_and(|r| r.discovery.state == ReadinessState::Ready);
    let keep = s.config().catalog_keep(Some(&q.manager));
    let listing_complete:bool=sqlx::query_scalar("SELECT EXISTS(
        SELECT FROM section_evidence x JOIN libraries l ON l.id=x.library AND x.observed_at=l.updated_at
        WHERE l.id=$1 AND l.integration=$2 AND x.total=jsonb_array_length(x.unmatched)+
           (SELECT count(*) FROM title_server t WHERE t.server=$2 AND t.library_id=$1 AND t.server_kind='plex')
        AND NOT EXISTS (SELECT FROM jsonb_array_elements(x.unmatched) u WHERE coalesce((u->>'tmdb')::bigint,0)<=0
             OR coalesce((u->>'conflict')::bool,false)
             OR EXISTS(SELECT FROM titles t WHERE t.kind=l.kind AND (t.tmdb_id=(u->>'tmdb')::bigint
                 OR t.tvdb_id=(u->>'tvdb')::bigint OR t.imdb_id=u->>'imdb'))))")
        .bind(&q.section).bind(server).fetch_one(&mut *tx).await?;
    let scope = items::Selection {
        keep: keep.as_deref(),
        coverage: listing_complete,
        q: &q,
        kind,
        server,
        definition,
        verified,
    };
    let (counts, titles) = scope.list(&mut tx, &active.policy, page).await?;
    let ids = titles.iter().map(|t| t.id).collect::<Vec<_>>();
    let (files, files_truncated, scopes, scopes_truncated) = scope.details(&mut tx, &ids).await?;
    let scoring = if let Some(id) = q.title_id {
        let title = titles.iter().find(|t| t.id == id).ok_or_else(invalid)?;
        scores::compare(&mut tx, s, &active, &q, title, native_profile.as_deref()).await?
    } else {
        None
    };
    let (queue, queue_truncated, schedules) = work(
        &mut tx,
        &q.manager,
        &q.library,
        definition,
        category.as_deref(),
    )
    .await?;
    tx.commit().await?;
    Ok(LibraryComparison {
        observed_at: report.evaluated_at,
        manager: q.manager,
        library: q.library,
        titles_at,
        manager_current,
        listing_complete,
        prune_on_removal: keep.is_some(),
        native_profile,
        sections,
        section,
        mapping: mappings(&roots, &destinations, category.as_deref()),
        roots,
        destinations,
        category,
        counts,
        page,
        page_size: items::PAGE,
        titles,
        files,
        files_truncated,
        scopes,
        scopes_truncated,
        scoring,
        queue,
        queue_truncated,
        schedules,
        policy_hash: active.hash.clone(),
        recovery: vec![
            "Save a backup and export manager settings, watch lists, history and exclusions.",
            "Pause automatic searches, lists and imports in the original manager. Drain or reconcile each queue entry.",
            "Keep a single importer for each folder and category. Verify placements and Plex listings before retiring anything.",
            "To return, pause Native work, compare changed files and monitoring, then restore the previous manager configuration and rescan.",
        ],
    })
}
