//! The quality profiles of a connected Radarr or Sonarr taken over, with their custom formats.
use super::*;
use crate::api::takeover;
use singularr_core::guide::import;

#[derive(Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct TakeoverProfiles {
    /// The names of the service's quality profiles.
    profiles: Vec<String>,
    /// Write each over the profile that stands for it here, so that its titles score as in the
    /// service now. That profile keeps its name and what it refuses by your own word. Without it, one
    /// that is not here yet comes beside the others.
    #[serde(default)]
    exact: bool,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct TakeoverProfilesResult {
    version: i64,
    profiles: Vec<TakeoverProfileResult>,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct TakeoverProfileResult {
    /// Its name in the service.
    name: String,
    /// The quality profile it is here, and that one's name.
    id: String,
    label: String,
    /// False: it was here already and stays as it is.
    changed: bool,
    rules: usize,
}

/// Take quality profiles of a connected Radarr or Sonarr over: qualities, upgrade limits, language,
/// custom formats with their exact points, and the words its release profiles refuse or need. The
/// service is read, not changed. A profile taken over before stays as it is here, unless `exact`
/// asks for its points again.
#[utoipa::path(post, path = "/api/v1/takeovers/{id}/profiles", tag = "settings",
    params(("id" = String, Path, description = "The service's integration id")),
    request_body = TakeoverProfiles,
    responses((status = 200, body = TakeoverProfilesResult), (status = 400, body = ProblemDoc),
        (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc),
        (status = 404, body = ProblemDoc), (status = 409, body = ProblemDoc),
        (status = 502, description = "The service does not answer", body = ProblemDoc)))]
pub(super) async fn service_import(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
    ApiJson(req): ApiJson<TakeoverProfiles>,
) -> Answer {
    caller.owner_only("Takeovers").map_err(fail)?;
    let (i, client) = takeover::service(&state, &id).map_err(fail)?;
    let judging = client
        .judging()
        .await
        .map_err(|_| fail(takeover::unread(&i.name)))?;
    let held = takeover::theirs(i, &judging);
    let (taken, saved) = edit(&state, &caller, "service_import", &i.name, |model| {
        let mut names = req.profiles.clone();
        names.sort();
        names.dedup();
        let made = import::take_over(model, &held, &id, &i.name, &names, req.exact)
            .map_err(SaveError::Invalid)?;
        Ok(names.into_iter().zip(made).collect::<Vec<_>>())
    })
    .await?;
    if follow(&state.pool, &id, &taken).await.map_err(fail)? > 0 {
        reassess_later(&state, None);
    }
    Ok(Json(TakeoverProfilesResult {
        version: saved.version,
        profiles: taken
            .into_iter()
            .map(|(name, made)| TakeoverProfileResult {
                name,
                id: made.id,
                label: made.name,
                changed: made.changed,
                rules: made.formats,
            })
            .collect(),
    })
    .into_response())
}

/// The service's titles and files go with the profile that stands for theirs now, and are scored
/// again under it, instead of waiting for the next read of the service.
async fn follow(
    pool: &sqlx::PgPool,
    id: &str,
    taken: &[(String, import::Imported)],
) -> Result<u64, AppError> {
    let mut moved = 0;
    let mut tx = pool.begin().await?;
    for (name, made) in taken {
        sqlx::query(
            "UPDATE title_engines SET lane = $3
             WHERE engine = $1 AND lower(profile) = lower($2) AND lane IS DISTINCT FROM $3",
        )
        .bind(id)
        .bind(name)
        .bind(&made.id)
        .execute(&mut *tx)
        .await?;
        moved += sqlx::query(
            "UPDATE copies c SET lane = $3, assessed_with = '', updated_at = now()
             FROM title_engines te
             WHERE te.engine = c.engine AND te.engine_title_id = c.engine_title_id
               AND c.engine = $1 AND lower(te.profile) = lower($2) AND c.lane IS DISTINCT FROM $3",
        )
        .bind(id)
        .bind(name)
        .bind(&made.id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    }
    tx.commit().await?;
    Ok(moved)
}
