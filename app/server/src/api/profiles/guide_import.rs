use super::*;
use singularr_core::guide::{App, Kind, import};

#[derive(Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GuideImport {
    /// The exact revision shown in the catalog.
    revision: String,
    /// radarr for movies or sonarr for shows.
    app: String,
    /// custom_format or quality_profile.
    kind: String,
    keys: Vec<String>,
    /// Existing Singularr profile to receive selected formats. Omit to add reusable rules.
    profile: Option<String>,
    score_set: Option<String>,
    /// Preview is the default. Apply with the policy version returned by preview.
    #[serde(default)]
    apply: bool,
    policy_version: Option<i64>,
}

#[derive(Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GuideImportResult {
    revision: String,
    version: i64,
    changed: usize,
    items: Vec<GuideImportItem>,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct GuideImportItem {
    id: String,
    name: String,
    changed: bool,
    formats: usize,
    points: Option<i32>,
}

impl From<import::Imported> for GuideImportItem {
    fn from(item: import::Imported) -> Self {
        Self {
            id: item.id,
            name: item.name,
            changed: item.changed,
            formats: item.formats,
            points: item.points,
        }
    }
}

#[utoipa::path(post,path="/api/v1/profiles/guide-import",tag="policy",
    request_body=GuideImport, responses((status=200,body=GuideImportResult),
    (status=400,body=ProblemDoc),(status=401,body=ProblemDoc),(status=403,body=ProblemDoc),(status=409,body=ProblemDoc)))]
pub(super) async fn guide_import(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiJson(req): ApiJson<GuideImport>,
) -> Answer {
    let held = state.guides.current();
    if held.revision.as_deref() != Some(req.revision.as_str()) {
        return Err(problem(
            StatusCode::CONFLICT,
            "singularr.catalog_changed",
            "Guide catalog changed",
            "Reload the guide selection to review the new revision.",
        ));
    }
    let app = App::from_key(&req.app)
        .ok_or_else(|| fail(AppError::BadRequest("Choose radarr or sonarr".into())))?;
    let kind = match req.kind.as_str() {
        "custom_format" => Kind::CustomFormat,
        "quality_profile" => Kind::QualityProfile,
        _ => {
            return Err(fail(AppError::BadRequest(
                "Choose custom formats or quality profiles".into(),
            )));
        }
    };
    let cur = current(&state).await?;
    if !cur.editable() {
        return Err(pinned(&state));
    }
    let version = cur.latest.as_ref().map_or(0, |s| s.version);
    if req.apply && req.policy_version != Some(version) {
        return Err(save_failed(SaveError::Conflict(
            "The policy changed. Preview this import again.".into(),
        )));
    }
    let set = req.score_set.as_deref().unwrap_or("default");
    if kind == Kind::CustomFormat
        && set != "default"
        && !held.catalog.score_sets(app).iter().any(|s| s == set)
    {
        return Err(fail(AppError::BadRequest("Unknown guide score set".into())));
    }
    let mut updated = cur.model.clone();
    let items = import::apply(
        &mut updated,
        &held.catalog,
        app,
        kind,
        &req.keys,
        req.profile.as_deref(),
        set,
    )
    .map_err(|e| fail(AppError::BadRequest(e)))?;
    let changed = items.iter().filter(|i| i.changed).count();
    let saved_version = if req.apply && changed > 0 {
        let actor = caller.actor();
        let what = Change {
            action: "guide_import",
            subject: "TRaSH Guides",
            actor: &actor,
        };
        let (_, saved, active) = saved::change_at(
            &state.pool,
            &state.journal,
            what,
            Some(version),
            || cur.model,
            |model| {
                *model = updated;
                Ok(())
            },
        )
        .await
        .map_err(save_failed)?;
        activate(&state, active).await?;
        saved.version
    } else {
        version
    };
    Ok(Json(GuideImportResult {
        revision: req.revision,
        version: saved_version,
        changed,
        items: items.into_iter().map(Into::into).collect(),
    })
    .into_response())
}
