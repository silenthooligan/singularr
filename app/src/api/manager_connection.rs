//! Owner-only maintenance of a deployment-approved manager. Never accept a
//! transport destination from the client or return an upstream response body.
use super::{routes::ApiPath, state::AppState};
use crate::core::{
    auth::Caller,
    config::Integration,
    error::{AppError, AppResult},
    journal::event,
    schema::ProblemDoc,
};
use crate::engines::{
    arr, connection,
    manager_connection::{self, Saved},
    service,
};
use axum::{
    Extension, Json, Router,
    extract::{State, rejection::JsonRejection},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use serde::{Deserialize, Serialize};
use utoipa::{OpenApi, ToSchema};

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct ManagerConnection {
    id: String,
    kind: String,
    address: String,
    name: String,
    name_editable: bool,
    key_set: bool,
    key_unavailable: bool,
    revision: i64,
    pending_restart: bool,
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SaveManagerConnection {
    revision: i64,
    /// Expected deployment fields protect a tab opened before reconfiguration.
    address: String,
    kind: String,
    name: Option<String>,
    #[schema(write_only)]
    api_key: Option<String>,
}

fn includes_credential(
    name: &str,
    candidate: &str,
    running: Option<&str>,
    stored: Option<&str>,
) -> bool {
    [Some(candidate), running, stored]
        .into_iter()
        .flatten()
        .any(|k| name.contains(k))
}

#[test]
fn a_pending_rotation_never_allows_the_running_key_in_a_name() {
    for name in ["display-current", "display-stored", "display-new"] {
        assert!(includes_credential(
            name,
            "new",
            Some("current"),
            Some("stored")
        ));
    }
    assert!(!includes_credential(
        "Movies",
        "new",
        Some("current"),
        Some("stored")
    ));
}

fn find<'a>(s: &'a AppState, id: &str) -> AppResult<&'a Integration> {
    s.config
        .integration(id)
        .filter(|i| i.workspace_key.is_some() && i.kind.external_manager())
        .ok_or_else(|| AppError::not_found("This connection is controlled by the installation."))
}

fn view(i: &Integration, row: Option<&Saved>) -> AppResult<ManagerConnection> {
    let pin = i.workspace_key.as_ref().expect("workspace credential");
    if row.is_some_and(|r| !r.matches(i)) {
        return Err(AppError::bad_request(
            "The configured service changed. Restore its original address or declare the new server with a new ID.",
        ));
    }
    let revision = row.map_or(0, |r| r.revision);
    Ok(ManagerConnection {
        id: i.id.clone(),
        kind: i.kind.as_str().to_owned(),
        address: i.url.clone().unwrap_or_default(),
        name: row
            .and_then(|r| r.display_name.clone())
            .filter(|_| pin.name_editable)
            .unwrap_or_else(|| i.name.clone()),
        name_editable: pin.name_editable,
        key_set: row.is_some(),
        key_unavailable: false,
        revision,
        pending_restart: revision != pin.revision,
    })
}

fn reply(status: StatusCode, v: ManagerConnection) -> Response {
    (status, [(header::CACHE_CONTROL, "no-store")], Json(v)).into_response()
}

#[utoipa::path(get,path="/api/v1/manager-connections/{id}",tag="settings",params(("id"=String,Path)),
 responses((status=200,body=ManagerConnection),(status=403,body=ProblemDoc),(status=404,body=ProblemDoc)))]
async fn read(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
) -> AppResult<Response> {
    caller.owner_only("Manager connection")?;
    let i = find(&s, &id)?;
    let mut db = s.pool.acquire().await?;
    let row = manager_connection::read(&mut db, &id).await?;
    let mut summary = view(i, row.as_ref())?;
    if row.is_some_and(|r| r.open(&s.engines.sealer).is_err()) {
        summary.key_unavailable = true;
        summary.pending_restart = false;
    }
    Ok(reply(StatusCode::OK, summary))
}

/// The existing manager adapter checks its path against the service manifest.
/// One GET, without retries on another address, redirects or diagnostic details.
async fn verify(s: &AppState, i: &Integration, key: &str) -> AppResult<()> {
    let refused = || {
        AppError::Upstream(
            "Check the API key, address and manager type. The previous connection is unchanged."
                .into(),
        )
    };
    if !crate::core::config::workspace_addresses_distinct(&s.config.integrations) {
        return Err(refused());
    }
    let mut candidate = s.config.clone();
    let manager = candidate
        .arrs
        .iter_mut()
        .find(|a| a.id == i.id)
        .ok_or_else(refused)?;
    manager.api_key = Some(key.to_owned());
    let config = manager.clone();
    let rules = service::allowlist(&candidate).map_err(|_| refused())?;
    let out = connection::outbound(&candidate, rules).map_err(|_| refused())?;
    let client = arr::adapter(&config, &out).ok_or_else(refused)?;
    let info = client.status().await.map_err(|_| refused())?;
    if !info
        .app
        .is_some_and(|app| app.eq_ignore_ascii_case(i.kind.as_str()))
    {
        return Err(refused());
    }
    Ok(())
}

#[utoipa::path(put,path="/api/v1/manager-connections/{id}",tag="settings",params(("id"=String,Path)),request_body=SaveManagerConnection,
 responses((status=200,body=ManagerConnection),(status=400,body=ProblemDoc),(status=403,body=ProblemDoc),(status=404,body=ProblemDoc),(status=409,body=ManagerConnection),(status=502,body=ProblemDoc)))]
async fn save(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
    input: Result<Json<SaveManagerConnection>, JsonRejection>,
) -> AppResult<Response> {
    caller.owner_only("Manager connection")?;
    let i = find(&s, &id)?;
    let Json(change) =
        input.map_err(|_| AppError::bad_request("Invalid manager connection request."))?;
    let previous = manager_connection::read(&mut *s.pool.acquire().await?, &id).await?;
    let before = view(i, previous.as_ref())?;
    if before.revision != change.revision
        || before.address != change.address
        || before.kind != change.kind
    {
        return Ok(reply(StatusCode::CONFLICT, before));
    }
    if !before.name_editable && change.name.is_some() {
        return Err(AppError::bad_request(
            "The installation controls this name.",
        ));
    }
    let name = change.name.as_deref().unwrap_or(&before.name).trim();
    if name.is_empty() || name.chars().count() > 80 || name.chars().any(char::is_control) {
        return Err(AppError::bad_request(
            "Enter a name of 1 to 80 printable characters.",
        ));
    }
    let sealer = &s.engines.sealer;
    let old = previous.as_ref().map(|r| r.open(sealer)).transpose()?;
    let key = change
        .api_key
        .as_ref()
        .or(old.as_ref())
        .ok_or_else(|| AppError::bad_request("Enter the API key for this manager."))?;
    if key.is_empty()
        || key.len() > 1024
        || !key.bytes().all(|c| c.is_ascii_graphic())
        || includes_credential(name, key, i.secret.as_deref(), old.as_deref())
    {
        return Err(AppError::bad_request(
            "Use a valid key and keep credentials out of the display name.",
        ));
    }
    let duplicate =
        || AppError::bad_request("Another service uses this name. Choose a unique name.");
    if s.config
        .integrations
        .iter()
        .any(|other| other.id != id && other.name.to_lowercase() == name.to_lowercase())
    {
        return Err(duplicate());
    }
    verify(&s, i, key).await?;

    // Serialize name and revision checks after the network read. No slow network
    // call can hold the database lock or replace a newer successful change.
    let mut tx = s.journal.begin(&s.pool).await?;
    sqlx::query("LOCK TABLE manager_connections IN SHARE ROW EXCLUSIVE MODE")
        .execute(tx.conn())
        .await?;
    let current = manager_connection::read(tx.conn(), &id).await?;
    if current.as_ref().map(|r| (&r.revision, &r.sealed_key))
        != previous.as_ref().map(|r| (&r.revision, &r.sealed_key))
    {
        return Ok(reply(StatusCode::CONFLICT, view(i, current.as_ref())?));
    }
    if sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM manager_connections WHERE manager<>$1 AND lower(display_name)=lower($2))")
        .bind(&id).bind(name).fetch_one(tx.conn()).await? { return Err(duplicate()); }
    if before.name == name && Some(key) == old.as_ref() {
        return Ok(reply(StatusCode::OK, before));
    }
    let mut row = Saved {
        installation: sqlx::query_scalar(
            "SELECT installation::text FROM plex_connection WHERE singleton",
        )
        .fetch_one(tx.conn())
        .await?,
        manager: id.clone(),
        kind: before.kind.clone(),
        endpoint: before.address.clone(),
        display_name: before.name_editable.then(|| name.to_owned()),
        revision: before
            .revision
            .checked_add(1)
            .ok_or_else(|| AppError::Internal("Connection revision exhausted.".into()))?,
        sealed_key: vec![],
    };
    // Verify existing ciphertext with the same key used for the replacement.
    // Losing the key after a restore must not silently split the installation.
    let installation_key = sealer.key(false);
    let (opened, total) = crate::backup::open_sealed(tx.conn(), installation_key.as_ref()).await?;
    if opened != total {
        return Err(AppError::Internal(
            "Restore the original installation key before saving.".into(),
        ));
    }
    let credential = installation_key
        .or_else(|| sealer.key(total == 0))
        .ok_or_else(|| AppError::Internal("The installation key is unavailable.".into()))?;
    row.sealed_key = credential
        .seal(row.context().as_bytes(), key.as_bytes())
        .map_err(|_| AppError::Internal("Could not protect the manager credential.".into()))?;
    sqlx::query("INSERT INTO manager_connections(manager,kind,endpoint,display_name,revision,sealed_key)
        VALUES ($1,$2,$3,$4,$5,$6) ON CONFLICT(manager) DO UPDATE
        SET display_name=EXCLUDED.display_name,revision=EXCLUDED.revision,sealed_key=EXCLUDED.sealed_key")
        .bind(&id).bind(&row.kind).bind(&row.endpoint).bind(&row.display_name).bind(row.revision).bind(&row.sealed_key).execute(tx.conn()).await?;
    tx.append_one(event("manager_connection_changed","integration",&id,&caller.actor(),
        serde_json::json!({"revision":row.revision,"keyChanged":Some(key)!=old.as_ref(),"nameChanged":name!=before.name}))).await?;
    tx.commit().await?;
    Ok(reply(StatusCode::OK, view(i, Some(&row))?))
}

pub fn router() -> Router<AppState> {
    Router::new().route("/manager-connections/{id}", get(read).put(save))
}

#[derive(OpenApi)]
#[openapi(
    paths(read, save),
    components(schemas(ManagerConnection, SaveManagerConnection))
)]
struct ManagerConnectionApi;
pub fn openapi() -> utoipa::openapi::OpenApi {
    ManagerConnectionApi::openapi()
}
