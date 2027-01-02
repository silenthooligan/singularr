//! Owner and explicitly granted library configuration. Source integrations are read only here.
use super::panels::profiles_of;
use super::routes::{ApiJson, ApiPath};
use super::state::AppState;
use crate::catalog::configuration::{self as store, Binding, Choices, Mode, Section};
use crate::catalog::model::TitleKind;
use crate::core::auth::Caller;
use crate::core::config::IntegrationType;
use crate::core::error::{AppError, AppResult};
use crate::core::journal::event;
use crate::core::schema::ProblemDoc;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use serde::{Deserialize, Serialize};
use serde_json::json;
use singularr_core::profile;
use utoipa::ToSchema;

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct Manager {
    id: String,
    name: String,
    profiles: Vec<String>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct Configuration {
    configuration_id: Option<String>,
    revision: i64,
    binding: Binding,
    observed_name: String,
    discovered_manager: Option<String>,
    choices: Choices,
    #[serde(flatten)]
    options: LibraryManagementOptions,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct LibraryManagementOptions {
    managers: Vec<Manager>,
    pub(super) native_profiles: Vec<String>,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Update {
    revision: i64,
    binding: Binding,
    choices: Choices,
}

pub(super) fn options(state: &AppState, media_kind: &str) -> LibraryManagementOptions {
    let active = state.policy.current();
    let kind = if media_kind == "movie" {
        IntegrationType::Radarr
    } else {
        IntegrationType::Sonarr
    };
    let managers = state
        .config
        .integrations
        .iter()
        .filter(|i| i.kind == kind && i.configured_manager())
        .map(|i| Manager {
            id: i.id.clone(),
            name: i.name.clone(),
            profiles: profiles_of(&active.policy, &i.id),
        })
        .collect();
    let title_kind = if media_kind == "movie" {
        TitleKind::Movie
    } else {
        TitleKind::Show
    };
    let native_profiles = native_lanes(state, title_kind)
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    LibraryManagementOptions {
        managers,
        native_profiles,
    }
}

/// The quality profiles a Native library of a kind, or a title of it, can have: id and name.
pub(super) fn native_lanes(state: &AppState, kind: TitleKind) -> Vec<(String, String)> {
    let kind_of = crate::policy::saved::kind_of(&state.config);
    let kind = match kind {
        TitleKind::Movie => profile::TitleKind::Movie,
        TitleKind::Show => profile::TitleKind::Show,
    };
    state
        .policy
        .current()
        .policy
        .lanes
        .iter()
        .filter(|l| kind_of(l) == kind)
        .map(|l| (l.id.clone(), l.label.clone()))
        .collect()
}

/// A catalog library's options: no manager and no profile apply.
pub(super) fn catalog_options() -> LibraryManagementOptions {
    LibraryManagementOptions {
        managers: Vec::new(),
        native_profiles: Vec::new(),
    }
}

fn model(state: &AppState, s: &Section) -> Configuration {
    Configuration {
        configuration_id: s.configuration_id.clone(),
        revision: s.revision,
        binding: s.binding(),
        observed_name: s.observed_name.clone(),
        discovered_manager: s.discovered_manager.clone(),
        choices: s.choices(),
        options: options(state, &s.kind),
    }
}

pub(super) fn validate(c: &mut Choices, options: &LibraryManagementOptions) -> AppResult<()> {
    c.display_name = c
        .display_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    if c.display_name
        .as_ref()
        .is_some_and(|s| s.chars().count() > 160 || s.chars().any(char::is_control))
    {
        return Err(AppError::bad_request(
            "Use a display name of up to 160 printable characters.",
        ));
    }
    let profiles = match c.mode {
        Mode::Connected => {
            &options
                .managers
                .iter()
                .find(|m| Some(&m.id) == c.manager.as_ref())
                .ok_or_else(|| {
                    AppError::bad_request("Choose a configured manager for this type of library.")
                })?
                .profiles
        }
        Mode::Native if c.manager.is_none() => &options.native_profiles,
        Mode::Catalog | Mode::Discovery if c.manager.is_none() && c.profile.is_none() => {
            return Ok(());
        }
        _ => {
            return Err(AppError::bad_request(
                "The manager or profile does not apply to this management mode.",
            ));
        }
    };
    if !c.profile.as_ref().is_some_and(|p| profiles.contains(p)) {
        return Err(AppError::bad_request(
            "Choose an available quality profile for this library.",
        ));
    }
    Ok(())
}

#[utoipa::path(get,path="/api/v1/libraries/{id}/configuration",tag="catalog",
 params(("id"=String,Path,description="Discovered library ID")),
 responses((status=200,body=Configuration),(status=403,body=ProblemDoc),(status=404,body=ProblemDoc)))]
pub(super) async fn read(
    State(state): State<AppState>,
    ApiPath(id): ApiPath<String>,
) -> AppResult<Json<Configuration>> {
    let mut conn = state.pool.acquire().await?;
    let section = store::get(&mut conn, &id).await?.ok_or_else(|| {
        AppError::NotFound("This movie or show library has no verified section.".into())
    })?;
    Ok(Json(model(&state, &section)))
}

#[utoipa::path(patch,path="/api/v1/libraries/{id}/configuration",tag="catalog",request_body=Update,
 params(("id"=String,Path,description="Discovered library ID")),
 responses((status=200,body=Configuration),(status=400,body=ProblemDoc),(status=403,body=ProblemDoc),
 (status=409,description="Section identity or revision changed")))]
pub(super) async fn update(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
    ApiJson(mut input): ApiJson<Update>,
) -> AppResult<Response> {
    let mut tx = state.journal.begin(&state.pool).await?;
    crate::catalog::store::lock_inventory(tx.conn()).await?;
    // Lock the observation too: a server replacement must never inherit another server's choice.
    sqlx::query("SELECT id FROM libraries WHERE id=$1 FOR UPDATE")
        .bind(&id)
        .fetch_optional(tx.conn())
        .await?;
    let Some(section) = store::get(tx.conn(), &id).await? else {
        return Ok((StatusCode::CONFLICT,Json(json!({"detail":"The section is unavailable. Sync libraries and reopen its configuration."}))).into_response());
    };
    let mut current = model(&state, &section);
    if input.revision != current.revision || input.binding != current.binding {
        return Ok((StatusCode::CONFLICT,Json(json!({"detail":"This library changed. Reload its configuration before saving.","revision":current.revision}))).into_response());
    }
    validate(&mut input.choices, &current.options)?;
    if current.revision == 0 || input.choices != current.choices {
        let (key, revision) = store::put(tx.conn(), &section, &input.choices).await?;
        if input.choices.visible != current.choices.visible {
            crate::catalog::sidebar::shown(tx.conn(), &id, input.choices.visible).await?;
        }
        tx.append_one(event(
            "library_configuration_saved",
            "library",
            &key,
            &caller.actor(),
            json!({"library":id,"revision":revision,"mode":input.choices.mode}),
        ))
        .await?;
        current.configuration_id = Some(key);
        current.revision = revision;
        current.choices = input.choices;
    }
    tx.commit().await?;
    Ok(Json(current).into_response())
}
