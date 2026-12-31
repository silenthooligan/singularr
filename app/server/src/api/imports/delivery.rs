//! Evidence for a single Native grab, even after the client removes the job.
//! Never join a request by title or a placement by release name.
use super::*;
use crate::acquire::grabs::store::{APPROVED, UNIQUE_JOB};
use crate::core::outbox::DONE_BY_HAND;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(super) struct DeliveryQuery {
    act: Option<i64>,
    intent: Option<i64>,
    import: Option<i64>,
    library: Option<String>,
    page: Option<u32>,
    per_page: Option<u32>,
}

#[derive(Serialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub(super) struct Delivery {
    act: i64,
    intent: Option<i64>,
    import_id: Option<i64>,
    kind: String,
    tmdb_id: i64,
    title: String,
    season: Option<i32>,
    episodes: Vec<i32>,
    edition: Option<String>,
    library_id: String,
    library_name: String,
    release: String,
    client: String,
    download_id: Option<String>,
    requested_at: Option<DateTime<Utc>>,
    decided_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    sent_at: Option<DateTime<Utc>>,
    accepted_at: Option<DateTime<Utc>>,
    listed_at: Option<DateTime<Utc>>,
    command: String,
    settled_at: Option<DateTime<Utc>>,
    client_state: Option<String>,
    reported_at: Option<DateTime<Utc>>,
    client_ok: Option<bool>,
    checked_at: Option<DateTime<Utc>>,
    stalled: bool,
    conflict: bool,
    failed_at: Option<DateTime<Utc>>,
    completed_at: Option<DateTime<Utc>>,
    found_at: Option<DateTime<Utc>>,
    import_state: Option<String>,
    reason: Option<String>,
    updated_at: Option<DateTime<Utc>>,
    placed_at: Option<DateTime<Utc>>,
    available_at: Option<DateTime<Utc>>,
    #[sqlx(json)]
    events: Vec<Step>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub(super) struct Step {
    at: DateTime<Utc>,
    stage: String,
}

/// One row per delivery attempt. The command and client observations are
/// separate from worker receipts and media server confirmation.
#[utoipa::path(get, path = "/api/v1/activity/deliveries", tag = "acquire", params(DeliveryQuery),
    responses((status = 200, body = Page<Delivery>), (status = 401, body = ProblemDoc),
              (status = 403, body = ProblemDoc)))]
pub(super) async fn deliveries(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiQuery(q): ApiQuery<DeliveryQuery>,
) -> AppResult<Json<Page<Delivery>>> {
    caller.owner_only("Delivery history")?;
    let paging = Paging::new(q.page, q.per_page);
    let total: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM native_grabs g LEFT JOIN native_imports i ON i.grab_act_id=g.act_id
         WHERE ($1::bigint IS NULL OR g.act_id=$1) AND ($2::bigint IS NULL OR g.intent_id=$2)
           AND ($3::bigint IS NULL OR i.id=$3) AND ($4::text IS NULL OR g.library_id=$4)",
    )
    .bind(q.act)
    .bind(q.intent)
    .bind(q.import)
    .bind(q.library.as_deref())
    .fetch_one(&state.pool)
    .await?;
    let rows = sqlx::query_as::<_, Delivery>(
        sqlx::AssertSqlSafe(format!(r#"WITH attempts AS (
            SELECT g.*, ({UNIQUE_JOB}) AS unique_job
            FROM native_grabs g LEFT JOIN native_imports i ON i.grab_act_id=g.act_id
            WHERE ($1::bigint IS NULL OR g.act_id=$1) AND ($2::bigint IS NULL OR g.intent_id=$2)
              AND ($3::bigint IS NULL OR i.id=$3) AND ($7::text IS NULL OR g.library_id=$7)
            ORDER BY g.act_id DESC LIMIT $4 OFFSET $5
        )
        SELECT g.act_id AS act, r.id AS intent, i.id AS import_id, g.kind, g.tmdb_id, g.title,
               g.season, g.episodes, g.edition, g.library_id, g.library_name, g.release,
               g.client, g.download_id, r.created_at AS requested_at, nr.decided_at,
               g.created_at, a.sent_at,
               CASE WHEN a.state='confirmed' AND a.error_class IS DISTINCT FROM $6
                    THEN a.settled_at END AS accepted_at,
               g.listed_at, CASE WHEN a.state='confirmed' AND a.error_class=$6 THEN 'manual'
                                 ELSE a.state END AS command, a.settled_at,
               d.status AS client_state, d.updated_at AS reported_at,
               es.ok AS client_ok, es.last_sync_at AS checked_at, coalesce(d.stuck,false) AS stalled,
               (NOT g.unique_job OR (raw.id IS NOT NULL AND i.id IS NULL)
                 OR (r.id IS NULL AND g.intent_id IS NOT NULL)
                 OR (job.hash IS NOT NULL AND d.hash IS NULL)) AS conflict,
               f.failed_at, d.completed_at, i.created_at AS found_at, i.state AS import_state,
               coalesce(i.wait_reason,i.closed_why) AS reason, i.updated_at,
               files.placed_at, files.available_at,
               coalesce((SELECT jsonb_agg(jsonb_build_object('at',e.at,'stage',
                   CASE WHEN e.body->>'detail'='Retry' THEN 'retry'
                        WHEN e.kind='import_waiting' THEN 'waiting'
                        ELSE coalesce(e.body->>'to',e.kind) END) ORDER BY e.id)
                 FROM events e WHERE e.subject_type='download' AND e.subject_id=i.download_id
                    AND e.body->>'client'=i.client AND e.body->>'import'=i.id::text
                    AND e.kind LIKE 'import%'), '[]'::jsonb) AS events
        FROM attempts g JOIN acts a ON a.id=g.act_id
        {APPROVED}
        LEFT JOIN native_imports raw ON raw.grab_act_id=g.act_id
        LEFT JOIN native_imports i ON i.id=raw.id AND (g.intent_id IS NULL OR r.id IS NOT NULL)
            AND i.client=g.client AND i.download_id=g.download_id
            AND i.library_id=g.library_id AND i.protocol=g.protocol AND i.kind=g.kind AND i.tmdb_id=g.tmdb_id
            AND i.intent_id IS NOT DISTINCT FROM g.intent_id AND i.season IS NOT DISTINCT FROM g.season
            AND i.episodes=g.episodes AND i.release=g.release AND i.edition IS NOT DISTINCT FROM g.edition
        LEFT JOIN downloads job ON job.client=g.client AND job.hash=g.download_id AND job.absent_since IS NULL
        LEFT JOIN downloads d ON d.client=job.client AND d.hash=job.hash AND d.protocol=g.protocol
            AND (d.protocol='usenet' OR d.added_at IS NOT DISTINCT FROM g.download_added_at)
            AND d.owner IS NULL AND (d.title_id IS NULL OR d.title_id=g.title_id)
            AND lower(nullif(d.category,'')) IS NOT DISTINCT FROM lower(nullif(g.category,''))
            AND g.unique_job
        LEFT JOIN engine_state es ON es.engine=g.client
        LEFT JOIN failed_releases f ON f.act_id=g.act_id AND f.client=g.client AND f.download_id=g.download_id
        LEFT JOIN LATERAL (
            SELECT max(placed_at) AS placed_at,
                   CASE WHEN i.state='imported' AND bool_and(in_server_at IS NOT NULL)
                        THEN max(in_server_at) END AS available_at
            FROM native_import_files WHERE import_id=i.id AND receipt IS NOT NULL AND placed_at IS NOT NULL
        ) files ON true
        ORDER BY g.act_id DESC"#)),
    )
    .bind(q.act).bind(q.intent).bind(q.import).bind(paging.limit()).bind(paging.offset()).bind(DONE_BY_HAND).bind(q.library.as_deref())
    .fetch_all(&state.pool).await?;
    Ok(Json(Page::new(rows, paging, total)))
}
