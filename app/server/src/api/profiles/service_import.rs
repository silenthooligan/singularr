//! The quality profiles of a connected Radarr or Sonarr taken over, with their custom formats.
use super::*;
use crate::api::takeover;
use singularr_core::guide::import;

#[derive(Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct TakeoverProfiles {
    /// The names of the service's quality profiles.
    profiles: Vec<String>,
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
/// service is read, not changed. A profile taken over before stays as it is here.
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
        let made =
            import::take_over(model, &held, &id, &i.name, &names).map_err(SaveError::Invalid)?;
        Ok(names.into_iter().zip(made).collect::<Vec<_>>())
    })
    .await?;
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
