//! Read-only evidence for an owner's management decision. Never contact a manager,
//! schedule work or return queue identifiers or credentials.
use super::{routes::ApiQuery, state::AppState};
use crate::core::{auth::Caller, error::AppResult, schema::ProblemDoc};
use crate::workflows::comparison::{self, ComparisonQuery, LibraryComparison};
use axum::{Extension, Json, Router, extract::State, routing::get};
use serde::Serialize;
use utoipa::{OpenApi, ToSchema};

#[derive(Serialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
struct IdentityCounts {
    manager: String,
    library: String,
    /// Distinct catalog IDs known to the server as well.
    on_server: i64,
    /// No server link or second manager at the time of the read.
    exclusive: i64,
    /// IDs also associated with another manager, including ones on the server.
    shared: i64,
}

#[derive(Serialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
struct PendingWork {
    library: String,
    imports: i64,
    unsettled_grabs: i64,
    active_downloads: i64,
}

#[derive(Serialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
struct LocalSchedule {
    key: String,
    integration: Option<String>,
    enabled: bool,
    pending: bool,
}

#[derive(Serialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
struct ManagerClaims {
    manager: String,
    claims: i64,
    overlapping: i64,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct PathImpact {
    identities: Vec<IdentityCounts>,
    work: Vec<PendingWork>,
    schedules: Vec<LocalSchedule>,
    claims: Vec<ManagerClaims>,
}

/// Recheck only the affected library under the journal lock. The owner preview
/// may predate a new grab or import, and a restricted editor cannot read it.
pub(super) async fn library_busy(
    conn: &mut sqlx::PgConnection,
    library: &str,
) -> Result<bool, sqlx::Error> {
    let (work, _) = pending_work(conn, Some(library)).await?;
    Ok(!work.is_empty())
}

/// Downloads and imports under way for a library, as `library_busy` sees them.
pub(super) async fn under_way(
    conn: &mut sqlx::PgConnection,
    library: &str,
) -> Result<i64, sqlx::Error> {
    let (work, _) = pending_work(conn, Some(library)).await?;
    Ok(work
        .iter()
        .map(|w| w.imports + w.unsettled_grabs + w.active_downloads)
        .sum())
}

async fn pending_work(
    conn: &mut sqlx::PgConnection,
    library: Option<&str>,
) -> Result<(Vec<PendingWork>, Vec<String>), sqlx::Error> {
    // A client can confirm a named transfer before the downloads pass lists it.
    // Use Activity's one-day window for these. An observed absence ends the hold.
    let active: Vec<(String, String)> = sqlx::query_as(
        "SELECT g.library_id,g.download_id FROM native_grabs g
         JOIN acts a ON a.id=g.act_id AND a.state='confirmed'
         LEFT JOIN downloads d ON d.client=g.client AND d.hash=g.download_id
         WHERE ($1::text IS NULL OR g.library_id=$1)
           AND g.download_id IS NOT NULL AND d.absent_since IS NULL
           AND (d.hash IS NOT NULL OR (g.listed_at IS NULL
                AND a.settled_at > now() - interval '1 day'))
           AND NOT EXISTS (SELECT FROM native_imports i WHERE i.grab_act_id=g.act_id)
           AND NOT EXISTS (SELECT FROM failed_releases f WHERE f.act_id=g.act_id)
         ORDER BY g.act_id",
    )
    .bind(library)
    .fetch_all(&mut *conn)
    .await?;
    let (libraries, downloads): (Vec<_>, Vec<_>) = active.into_iter().unzip();
    let closed = crate::import::model::CLOSED.as_slice();
    let work=sqlx::query_as(
        "WITH pending AS (
            SELECT library_id,count(*) AS imports FROM native_imports WHERE state<>ALL($1)
              AND ($3::text IS NULL OR library_id=$3) GROUP BY library_id
         ), unsettled AS (
            SELECT g.library_id,count(*) AS grabs FROM native_grabs g JOIN acts a ON a.id=g.act_id
            WHERE ($3::text IS NULL OR g.library_id=$3)
              AND (a.state IN ('pending','sending','sent','unknown')
               OR (a.state='confirmed' AND g.download_id IS NULL
                   AND COALESCE(a.sent_at,a.created_at) > now() - interval '1 hour'
                   AND NOT EXISTS (SELECT FROM native_imports i WHERE i.grab_act_id=g.act_id)
                   AND NOT EXISTS (SELECT FROM failed_releases f WHERE f.act_id=g.act_id)))
            GROUP BY g.library_id
         ), underway AS (
            SELECT id AS library_id,count(*) AS downloads FROM unnest($2::text[]) l(id) GROUP BY id
         )
         SELECT library_id AS library,coalesce(imports,0) AS imports,coalesce(grabs,0) AS unsettled_grabs,
                coalesce(downloads,0) AS active_downloads
         FROM pending FULL JOIN unsettled USING(library_id) FULL JOIN underway USING(library_id) ORDER BY 1")
        .bind(closed).bind(libraries).bind(library).fetch_all(&mut *conn).await?;
    Ok((work, downloads))
}

#[utoipa::path(get,path="/api/v1/setup/impact",tag="settings",responses(
    (status=200,body=PathImpact),(status=401,body=ProblemDoc),(status=403,body=ProblemDoc)))]
async fn impact(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> AppResult<Json<PathImpact>> {
    caller.owner_only("Management path preview")?;
    let mut tx = state.pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let identities=sqlx::query_as(
        "WITH owners AS (
            SELECT title_id,count(DISTINCT engine)>1 AS shared FROM title_engines GROUP BY title_id
         ), known AS (SELECT DISTINCT title_id FROM title_server)
         SELECT e.engine AS manager,e.library_id AS library,
           count(DISTINCT e.title_id) FILTER (WHERE k.title_id IS NOT NULL) AS on_server,
           count(DISTINCT e.title_id) FILTER (WHERE k.title_id IS NULL AND NOT o.shared) AS exclusive,
           count(DISTINCT e.title_id) FILTER (WHERE o.shared) AS shared
         FROM title_engines e JOIN owners o USING(title_id) LEFT JOIN known k USING(title_id)
         GROUP BY e.engine,e.library_id ORDER BY 1,2")
        .fetch_all(&mut *tx).await?;
    let (work, downloads) = pending_work(&mut tx, None).await?;
    let closed = crate::import::model::CLOSED.as_slice();
    let claims=sqlx::query_as(
        "WITH queue AS (
            SELECT manager,download_id,count(*) OVER (PARTITION BY download_id)>1 AS shared
            FROM download_claims WHERE source='queue'
         ), imports AS (SELECT DISTINCT download_id FROM native_imports WHERE state<>ALL($1))
         SELECT manager,count(*) AS claims,count(*) FILTER (WHERE shared OR i.download_id IS NOT NULL OR q.download_id=ANY($2)) AS overlapping
         FROM queue q LEFT JOIN imports i USING(download_id) GROUP BY manager ORDER BY manager")
        .bind(closed).bind(downloads).fetch_all(&mut *tx).await?;
    let schedules=sqlx::query_as(
        "SELECT s.key,s.integration,s.enabled,
            EXISTS(SELECT FROM jobs j WHERE j.schedule_key=s.key AND j.state IN ('queued','running')) AS pending
         FROM job_schedules s WHERE s.kind LIKE 'manager.%' OR s.kind IN ('import.pass','acquire.collect')
         ORDER BY s.key")
        .fetch_all(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(PathImpact {
        identities,
        work,
        schedules,
        claims,
    }))
}

/// Compare a single manager library with an optional server section. Owner session only.
#[utoipa::path(get,path="/api/v1/setup/comparison",tag="settings",params(ComparisonQuery),responses(
    (status=200,body=LibraryComparison),(status=400,body=ProblemDoc),(status=401,body=ProblemDoc),(status=403,body=ProblemDoc)))]
async fn compare(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiQuery(query): ApiQuery<ComparisonQuery>,
) -> AppResult<impl axum::response::IntoResponse> {
    let report = comparison::compare(&state, &caller, query).await?;
    Ok((
        [(axum::http::header::CACHE_CONTROL, "private, no-store")],
        Json(display_report(serde_json::json!(report))),
    ))
}

// Upstream text can include an address or signed link even in a format name
// or queue status. Keep paths only in the two intentional owner folder fields.
fn display_report(mut value: serde_json::Value) -> serde_json::Value {
    use serde_json::{Value, json};
    fn clean(value: &mut Value, folder: bool) {
        match value {
            Value::Object(map) => map.values_mut().for_each(|v| clean(v, false)),
            Value::Array(items) => items.iter_mut().for_each(|v| clean(v, folder)),
            Value::String(label) => {
                let ok = if folder && !label.contains("://") {
                    crate::acquire::explanation::safe(&json!(label.replace(['/', '\\'], " ")))
                } else {
                    crate::acquire::explanation::safe(&json!(label))
                };
                if !ok {
                    *label = "Hidden".into();
                }
            }
            _ => {}
        }
    }
    if let Some(map) = value.as_object_mut() {
        for (name, item) in map {
            clean(item, matches!(name.as_str(), "roots" | "destinations"));
        }
    }
    value
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/setup/impact", get(impact))
        .route("/setup/comparison", get(compare))
}

#[derive(OpenApi)]
#[openapi(
    paths(impact, compare),
    components(schemas(PathImpact, IdentityCounts, PendingWork, LocalSchedule, ManagerClaims))
)]
struct ImpactApi;
pub fn openapi() -> utoipa::openapi::OpenApi {
    ImpactApi::openapi()
}
