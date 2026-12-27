//! An incoming demand report is one observation for one existing catalog title.
//! Authorization, replay protection and publication commit together.

use super::routes::ApiJson;
use super::state::AppState;
use crate::core::auth::Caller;
use crate::core::error::{AppError, AppResult};
use crate::core::journal::event;
use crate::core::model::{Area, Need};
use crate::core::schema::ProblemDoc;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::{OpenApi, ToSchema};

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DemandObservation {
    /// The only accepted version is 1.
    schema_version: u8,
    /// A fresh UUID v4 in lowercase hyphenated form. Reuse it for retries.
    delivery_id: String,
    /// The title's public catalog identifier, for example movie-42 or show-12.
    title: String,
    /// Within five minutes of the server clock, to millisecond precision.
    observed_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct DemandReceipt {
    delivery_id: String,
    duplicate: bool,
}

impl DemandObservation {
    fn validate(&self) -> AppResult<(&str, i64)> {
        if self.schema_version != 1 {
            return Err(AppError::bad_request("Use demand schema version 1."));
        }
        if !uuid::Uuid::parse_str(&self.delivery_id).is_ok_and(|id| {
            id.get_version_num() == 4
                && id.get_variant() == uuid::Variant::RFC4122
                && id.to_string() == self.delivery_id
        }) {
            return Err(AppError::bad_request(
                "Use a lowercase UUID v4 as the delivery ID.",
            ));
        }
        if !self
            .observed_at
            .timestamp_subsec_nanos()
            .is_multiple_of(1_000_000)
            || self.observed_at.timestamp_subsec_nanos() >= 1_000_000_000
        {
            return Err(AppError::bad_request(
                "Use at most milliseconds for the observation time.",
            ));
        }
        let (kind, id) = self.title.split_once('-').unwrap_or_default();
        let number = id.parse::<i64>().unwrap_or_default();
        if !matches!(kind, "movie" | "show") || number <= 0 || number.to_string() != id {
            return Err(AppError::bad_request(
                "Choose a catalog title such as movie-42 or show-12.",
            ));
        }
        Ok((kind, number))
    }
}

/// Report demand for one title. An identical retry returns the original delivery ID.
/// Reporting an observation starts no processing work.
#[utoipa::path(post, path = "/api/v1/processing/demand",tag="processing",request_body = DemandObservation,
    responses(
        (status=201,description="Recorded",body=DemandReceipt),
        (status=200,description="Already recorded",body=DemandReceipt),
        (status=400,description="Invalid or stale observation",body=ProblemDoc),
        (status=401,body=ProblemDoc),
        (status=403,body=ProblemDoc),
        (status=404,description="Title unavailable",body=ProblemDoc),
        (status=409,description="Delivery ID already used or title ambiguous or restore on hold",body=ProblemDoc),
        (status=429,description="Reporting limit reached",body=ProblemDoc)
    )
)]
async fn receive(
    State(state): State<AppState>,
    caller: Caller,
    ApiJson(input): ApiJson<DemandObservation>,
) -> AppResult<Response> {
    caller.may(Need::change(Area::Processing, "demand"))?;
    let (kind, tmdb) = input.validate()?;
    let mut tx = state.journal.begin(&state.pool).await?;
    if let Some(hold) = crate::core::hold::held_locked(tx.conn()).await? {
        return Err(AppError::Held(hold.refusal()));
    }
    let sender = match &caller {
        Caller::Owner { .. } => 0,
        Caller::Key { id, grants, .. } => {
            let key = crate::core::store::active_key_locked(tx.conn(), *id)
                .await?
                .ok_or(AppError::Unauthorized)?;
            if !key.reads() || key.grants().as_ref() != Some(grants) {
                return Err(AppError::Unauthorized);
            }
            *id
        }
    };
    // Serialize each sender across instances. Duplicates do not consume
    // budget and keep their receipt even if the catalog entry was removed.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('demand:' || $1::bigint::text, 0))")
        .bind(sender)
        .execute(tx.conn())
        .await?;
    let recent: bool = sqlx::query_scalar(
        "SELECT $1 BETWEEN statement_timestamp() - interval '5 minutes'
                      AND statement_timestamp() + interval '5 minutes'",
    )
    .bind(input.observed_at)
    .fetch_one(tx.conn())
    .await?;
    if !recent {
        return Err(AppError::bad_request(
            "Report demand within five minutes of the observation.",
        ));
    }
    let conflict = || {
        super::processing::problem(
            StatusCode::CONFLICT,
            "singularr.delivery_conflict",
            "Delivery ID already used",
            "Retry the original report unchanged or choose a new ID for a new observation.",
        )
    };
    let prior: Option<bool> = sqlx::query_scalar(
        "SELECT sender = $2 AND title_key = $3 AND observed_at = $4
         FROM demand_events WHERE delivery_id = $1",
    )
    .bind(&input.delivery_id)
    .bind(sender)
    .bind(&input.title)
    .bind(input.observed_at)
    .fetch_optional(tx.conn())
    .await?;
    if let Some(identical) = prior {
        if !identical {
            return Ok(conflict());
        }
        return Ok((
            StatusCode::OK,
            Json(DemandReceipt {
                delivery_id: input.delivery_id,
                duplicate: true,
            }),
        )
            .into_response());
    }
    let limited: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM demand_events
          WHERE sender=$1 AND received_at > statement_timestamp() - interval '1 minute' OFFSET 119)"
    ).bind(sender).fetch_one(tx.conn()).await?;
    if limited {
        return Ok(super::processing::problem(
            StatusCode::TOO_MANY_REQUESTS,
            "singularr.busy",
            "Reporting limit reached",
            "Wait one minute before retrying this report.",
        ));
    }
    let titles: Vec<(i64, String, Option<i32>)> = sqlx::query_as(
        "SELECT id, title, year FROM titles WHERE kind = $1 AND tmdb_id = $2 LIMIT 2 FOR SHARE",
    )
    .bind(kind)
    .bind(tmdb)
    .fetch_all(tx.conn())
    .await?;
    let (title, label, year) = match titles.as_slice() {
        [] => return Err(AppError::not_found("This title is not in the catalog.")),
        [(id, label, year)] => (*id, label, *year),
        _ => {
            return Ok(super::processing::problem(
                StatusCode::CONFLICT,
                "singularr.ambiguous_title",
                "Multiple titles",
                "Resolve the duplicate catalog entries first.",
            ));
        }
    };
    let inserted = sqlx::query(
        "INSERT INTO demand_events (delivery_id, sender, title_id, observed_at, title_key)
        VALUES ($1, $2, $3, $4, $5) ON CONFLICT (delivery_id) DO NOTHING",
    )
    .bind(&input.delivery_id)
    .bind(sender)
    .bind(title)
    .bind(input.observed_at)
    .bind(&input.title)
    .execute(tx.conn())
    .await?
    .rows_affected()
        == 1;
    // Another sender may have used this delivery ID between the read and insert.
    if !inserted {
        return Ok(conflict());
    }
    tx.append_one(event(
        "demand_reported",
        "title",
        title,
        &caller.actor(),
        json!({"title_id":title,"kind":kind,"tmdb_id":tmdb,"title":label,"year":year,"observed_at":input.observed_at}),
    ))
    .await?;
    // Keep 31 days of observations for rules. Trim a bounded batch as new ones arrive.
    sqlx::query(
        "DELETE FROM demand_events WHERE delivery_id IN
        (SELECT delivery_id FROM demand_events WHERE received_at < now()-interval '31 days'
         ORDER BY received_at, delivery_id LIMIT 200 FOR UPDATE SKIP LOCKED)",
    )
    .execute(tx.conn())
    .await?;
    tx.commit().await?;
    Ok((
        StatusCode::CREATED,
        Json(DemandReceipt {
            delivery_id: input.delivery_id,
            duplicate: false,
        }),
    )
        .into_response())
}

pub fn router() -> Router<AppState> {
    Router::new().route("/processing/demand", post(receive))
}

#[derive(OpenApi)]
#[openapi(paths(receive))]
struct DemandDoc;

pub fn openapi() -> utoipa::openapi::OpenApi {
    DemandDoc::openapi()
}
