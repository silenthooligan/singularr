//! Whether files score here as in the manager that was taken over: a file that scores lower here
//! is replaced by a release the manager would have left alone.
use super::{ApiPath, AppState, service, shown};
use crate::core::{auth::Caller, error::AppResult, schema::ProblemDoc};
use crate::policy::saved::{self, Origin};
use axum::{Extension, Json, extract::State, http::header, response::IntoResponse};
use serde::Serialize;
use singularr_core::guide::{import, service::ServiceProfiles};
use utoipa::ToSchema;

/// How many files that score differently are named.
const NAMED: i64 = 12;

/// A file that scores differently here, with both scores and what only one side counts.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct TakeoverScored {
    title: String,
    season: Option<i32>,
    episodes: Vec<i32>,
    there: i32,
    here: i32,
    /// Custom formats of the service with no like in Singularr's profile. With none on either side,
    /// both count the same with other points.
    only_there: Vec<String>,
    only_here: Vec<String>,
}

/// The files the service scored, beside their scores here.
#[derive(Serialize, ToSchema)]
pub(super) struct TakeoverScores {
    files: i64,
    same: i64,
    /// Files not scored again since the quality profiles last changed.
    waiting: i64,
    /// The largest differences.
    others: Vec<TakeoverScored>,
}

#[derive(sqlx::FromRow)]
struct Row {
    title: String,
    season_number: Option<i32>,
    episode_numbers: Vec<i32>,
    there: i32,
    here: i32,
    arr_only_formats: Vec<String>,
    mq_only_traits: Vec<String>,
}

/// The same file as Singularr reads it itself, where the library is its own already, and else as
/// the service tells of it. `$2` is how the policy in force stamps what it scored.
const SIDES: &str = "WITH sides AS (
    SELECT t.title, c.season_number, c.episode_numbers, c.arr_score AS there,
           coalesce(own.mq_score, c.mq_score) AS here,
           coalesce(own.assessed_with, c.assessed_with, '') NOT LIKE $2 AS waiting,
           c.arr_only_formats, c.mq_only_traits
    FROM copies c JOIN titles t ON t.id = c.title_id
    LEFT JOIN LATERAL (
        SELECT o.mq_score, o.assessed_with FROM copies o
        WHERE o.title_id = c.title_id AND o.engine = 'singularr' AND o.mq_score IS NOT NULL
          AND o.season_number IS NOT DISTINCT FROM c.season_number
          AND regexp_replace(o.relative_path, '^.*/', '') = regexp_replace(c.relative_path, '^.*/', '')
        LIMIT 1) own ON true
    WHERE c.engine = $1 AND c.arr_score IS NOT NULL)";

/// Whether the files of a connected Radarr or Sonarr score here as they do there. The service is
/// not asked: its scores are the ones it gave at the last read.
#[utoipa::path(get, path = "/api/v1/takeovers/{id}/scores", tag = "settings",
    params(("id" = String, Path, description = "The service's integration id")),
    responses((status = 200, body = TakeoverScores), (status = 401, body = ProblemDoc),
        (status = 403, body = ProblemDoc), (status = 404, body = ProblemDoc)))]
pub(super) async fn scores(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
) -> AppResult<impl IntoResponse> {
    caller.owner_only("Takeovers")?;
    let (i, _) = service(&s, &id)?;
    let policy = s.policy.current();
    let stamp = format!("{}:%", &policy.hash[..16.min(policy.hash.len())]);
    let (files, same, waiting): (i64, i64, i64) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{SIDES} SELECT count(*), count(*) FILTER (WHERE here = there), count(*) FILTER (WHERE waiting)
         FROM sides WHERE here IS NOT NULL"
    )))
    .bind(&id)
    .bind(&stamp)
    .fetch_one(&s.pool)
    .await?;
    let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{SIDES} SELECT title, season_number, episode_numbers, there, here, arr_only_formats,
                mq_only_traits
         FROM sides WHERE here <> there
         ORDER BY abs(here::bigint - there) DESC, title, season_number, episode_numbers LIMIT $3"
    )))
    .bind(&id)
    .bind(&stamp)
    .bind(NAMED)
    .fetch_all(&s.pool)
    .await?;
    let label = |id: String| {
        let rule = policy.policy.traits.iter().find(|t| t.id == id);
        rule.map_or(id, |t| t.label.clone())
    };
    let others = rows
        .into_iter()
        .map(|r| TakeoverScored {
            title: r.title,
            season: r.season_number,
            episodes: r.episode_numbers,
            there: r.there,
            here: r.here,
            only_there: r
                .arr_only_formats
                .into_iter()
                .map(|n| shown(i, n))
                .collect(),
            only_here: r.mq_only_traits.into_iter().map(label).collect(),
        })
        .collect();
    let view = TakeoverScores {
        files,
        same,
        waiting,
        others,
    };
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(view)))
}

/// Which of the service's profiles the one that stands for it here scores like, rule by rule.
pub(super) async fn exact(
    s: &AppState,
    id: &str,
    held: &ServiceProfiles,
) -> AppResult<Vec<String>> {
    if saved::origin(&s.settings) == Origin::File {
        return Ok(Vec::new());
    }
    let Some(mut model) = saved::latest(&s.pool)
        .await
        .map_err(|e| crate::core::error::AppError::Internal(e.to_string()))?
        .map(|v| v.model)
    else {
        return Ok(Vec::new());
    };
    model.fill();
    let names = held.profiles.iter().map(|p| &p.name);
    Ok(names
        .filter(|name| import::stands_exactly(&model, held, id, name))
        .cloned()
        .collect())
}
