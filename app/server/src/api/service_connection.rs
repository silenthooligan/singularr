//! Services connected on the page (#757): OpenSubtitles.com, a Whisper service, an AI service, those
//! that do one of Singularr's own jobs (#834), the programs it works with: download clients, indexer
//! managers, Tdarr and media servers (#845), and TMDB and TVDB (#858). The owner alone reads and
//! changes them. Each is tried before it is saved, and nothing it answers is repeated but the names
//! of an AI service's models.
use super::{routes::ApiPath, state::AppState};
use crate::core::auth::Caller;
use crate::core::checks::Check;
use crate::core::config::{IntegrationType, given_service_url};
use crate::core::error::{AppError, AppResult};
use crate::core::journal::event;
use crate::core::outbound::OutboundError;
use crate::core::schema::ProblemDoc;
use crate::core::units;
use crate::engines::manager_connection::installation_key;
use crate::engines::service::EngineSet;
use crate::engines::service_connection::{self as services, Saved, Secrets, ServiceConnection};
use crate::engines::{connection, finder, service};
use crate::metadata::{MetadataError, service as metadata};
use crate::settings::model::SettingsRefused;
use crate::subtitles::{Subtitles, provider, schedule};
use axum::extract::{State, rejection::JsonRejection};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::json;
use singularr_sdk::ai::{AI_NAME, AiError};
use singularr_sdk::kinds::{EngineError, EngineInfo};
use singularr_sdk::manifest::Kind;
use singularr_sdk::metadata::{TMDB, TVDB};
use singularr_sdk::subtitles::{Allowance, OPENSUBTITLES, OPENSUBTITLES_NAME, SubtitleError};
use singularr_sdk::whisper::{WHISPER, WHISPER_NAME, WhisperError};
use std::collections::BTreeMap;
use utoipa::{OpenApi, ToSchema};

/// The most model names a refusal lists.
const MODELS_NAMED: usize = 12;

#[derive(Default, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SaveService {
    /// The revision the change is made over: 0 while nothing was ever saved.
    revision: i64,
    /// The address the server reaches the service at. OpenSubtitles.com, TMDB and TVDB have none.
    address: Option<String>,
    /// The user name, for a service that signs in with one. OpenSubtitles.com: omit it to use only
    /// a key of its own.
    user: Option<String>,
    /// The password. Omit it to keep the one saved for this address and user. Leave it empty to
    /// remove a download client's.
    #[schema(write_only)]
    password: Option<String>,
    /// An API key. Omit it to keep the one saved for this address, and leave it empty to remove it.
    #[schema(write_only)]
    key: Option<String>,
    /// A Whisper or an AI service: the model to ask for.
    model: Option<String>,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct DisconnectService {
    revision: i64,
}

/// The services that run beside Singularr and are not connected yet.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct FoundServices {
    /// Those that answered as themselves.
    found: Vec<finder::FoundService>,
    /// Those a connected service names, at the address it has them at. They were not asked.
    named: Vec<finder::FoundService>,
}

/// A field that is refused, and why.
type Refused = (&'static str, String);

fn refuse(field: &'static str, why: &str) -> Refused {
    (field, why.to_string())
}

fn reply(status: StatusCode, view: ServiceConnection) -> Response {
    (status, [(header::CACHE_CONTROL, "no-store")], Json(view)).into_response()
}

fn malformed(_: JsonRejection) -> AppError {
    // What the parser says can quote a credential.
    AppError::bad_request("Invalid service connection request.")
}

fn known(id: &str) -> AppResult<&'static str> {
    services::known(id).ok_or_else(|| AppError::not_found("There is no such service to connect."))
}

fn name_of(id: &str) -> &'static str {
    match id {
        OPENSUBTITLES => OPENSUBTITLES_NAME,
        WHISPER => WHISPER_NAME,
        _ if id == TMDB.id => "TMDB",
        _ if id == TVDB.id => "TVDB",
        _ => services::integration(id).map_or(AI_NAME, |kind| kind.label()),
    }
}

/// A name as it is typed. `Some("")`, and nothing but spaces, is none.
fn name(field: &'static str, given: Option<&str>) -> Result<Option<String>, Refused> {
    let Some(name) = given.map(str::trim).filter(|n| !n.is_empty()) else {
        return Ok(None);
    };
    if name.chars().count() > 200 || name.chars().any(char::is_control) {
        return Err(refuse(field, "Enter up to 200 printable characters."));
    }
    Ok(Some(name.to_string()))
}

/// What is asked for as a row, without its seal, and its secrets: those given, and those kept where
/// the address or the account they were given for is the same.
fn checked(
    id: &'static str,
    change: SaveService,
    before: Option<(&Saved, Secrets)>,
) -> Result<(Saved, Secrets), Refused> {
    let mut row = Saved {
        installation: String::new(),
        service: id.to_string(),
        address: None,
        account: None,
        model: None,
        revision: 0,
        sealed: None,
    };
    let was = before.as_ref().map(|(row, _)| *row);
    let kept = before.as_ref().map(|(_, secrets)| secrets.clone());
    let kept = kept.unwrap_or_default();
    let key = match change.key.as_deref().map(str::trim) {
        Some("") => None,
        Some(key) if key.len() > 1024 || !key.bytes().all(|b| b.is_ascii_graphic()) => {
            return Err(refuse("key", "Enter the key without spaces."));
        }
        Some(key) => Some(key.to_string()),
        None => kept.key,
    };
    if services::describes(id) {
        let other = [change.address, change.user, change.password, change.model];
        if other.iter().any(Option::is_some) {
            return Err(refuse("key", "This service takes a key alone."));
        }
        let Some(key) = key else {
            return Err(refuse("key", lacking_key(id)));
        };
        // The shorter of the two TMDB gives an account: it does not open the interface used here.
        if id == TMDB.id && key.len() == 32 && key.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(refuse(
                "key",
                "This is the API key. Enter the API Read Access Token, the longer of the two.",
            ));
        }
        return Ok((
            row,
            Secrets {
                key: Some(key),
                password: None,
            },
        ));
    }
    if id == OPENSUBTITLES {
        if change.address.is_some() || change.model.is_some() {
            return Err(refuse(
                "address",
                "OpenSubtitles.com has one address and no model.",
            ));
        }
        row.account = name("user", change.user.as_deref())?;
        let password = match change.password.filter(|p| !p.is_empty()) {
            Some(p) if p.len() > 1024 || p.chars().any(char::is_control) => {
                return Err(refuse(
                    "password",
                    "Enter the password without line breaks.",
                ));
            }
            Some(p) => Some(p),
            None => kept
                .password
                .filter(|_| was.is_some_and(|w| w.account == row.account)),
        };
        return match (&row.account, password) {
            (Some(_), Some(password)) => Ok((
                row,
                Secrets {
                    key,
                    password: Some(password),
                },
            )),
            (Some(_), None) => Err(refuse("password", "Enter the password of this account.")),
            (None, Some(_)) => Err(refuse("user", "Enter the user name of this account.")),
            (None, None) if key.is_some() => Ok((
                row,
                Secrets {
                    key,
                    password: None,
                },
            )),
            (None, None) => Err(refuse("user", "Enter a user name, or an API key.")),
        };
    }
    let signs_in = services::integration(id).filter(|kind| services::takes_password(*kind));
    if signs_in.is_none() && (change.user.is_some() || change.password.is_some()) {
        return Err(refuse("user", "This service takes a key, and no account."));
    }
    let given = change.address.unwrap_or_default();
    let address = given_service_url(&given).ok_or_else(|| {
        refuse(
            "address",
            "Enter an http or https address without credentials.",
        )
    })?;
    if let Some(kind) = signs_in {
        if change.key.is_some() {
            return Err(refuse("key", "This service takes a password, and no key."));
        }
        if change.model.is_some() {
            return Err(refuse("model", "This service has no model."));
        }
        row.account = name("user", change.user.as_deref())?;
        if row.account.is_some() && !kind.takes_user() {
            return Err(refuse("user", "This service asks for a password alone."));
        }
        let same = was.is_some_and(|w| w.address.as_ref() == Some(&address));
        let password = match change.password {
            Some(p) if p.len() > 1024 || p.chars().any(char::is_control) => {
                return Err(refuse(
                    "password",
                    "Enter the password without line breaks.",
                ));
            }
            Some(p) => Some(p).filter(|p| !p.is_empty()),
            None if kept.password.is_some() && !same => {
                return Err(refuse(
                    "password",
                    "Enter the password again for this address.",
                ));
            }
            None => kept
                .password
                .filter(|_| was.is_some_and(|w| w.account == row.account)),
        };
        return match (&row.account, &password) {
            (_, None) if row.account.is_some() || !kind.secret_optional() => {
                Err(refuse("password", "Enter its password."))
            }
            (None, Some(_)) if kind.takes_user() => Err(refuse("user", "Enter its user name.")),
            _ => {
                row.address = Some(address);
                Ok((
                    row,
                    Secrets {
                        key: None,
                        password,
                    },
                ))
            }
        };
    }
    if change.key.is_none()
        && key.is_some()
        && was.and_then(|w| w.address.as_ref()) != Some(&address)
    {
        return Err(refuse("key", "Enter the key again for this address."));
    }
    if key.as_ref().is_some_and(|key| address.contains(key)) {
        return Err(refuse("address", "Enter the address without the key."));
    }
    if let Some(kind) = services::integration(id) {
        if change.model.is_some() {
            return Err(refuse("model", "This service has no model."));
        }
        if key.is_none() && !kind.secret_optional() {
            return Err(refuse("key", "Enter its API key."));
        }
    }
    row.address = Some(address);
    row.model = name("model", change.model.as_deref())?;
    Ok((
        row,
        Secrets {
            key,
            password: None,
        },
    ))
}

/// Whether a service refused the key it was called with.
fn refused_key(e: &OutboundError) -> bool {
    matches!(
        e,
        OutboundError::Status {
            status: 401 | 403,
            ..
        }
    )
}

fn no_answer(e: &OutboundError) -> Refused {
    match e {
        _ if refused_key(e) => refuse("key", "The service refused this key."),
        OutboundError::Status { status: 404, .. } => {
            refuse("address", "Another service answers at this address.")
        }
        _ => refuse("address", "Nothing answers at this address."),
    }
}

/// What a service of this type was refused with, for the field it was entered in.
fn refused_sign_in(kind: IntegrationType) -> Refused {
    if services::takes_password(kind) {
        refuse("password", "The service refused this sign-in.")
    } else {
        refuse("key", "The service refused this key.")
    }
}

fn lacking_key(id: &str) -> &'static str {
    if id == TMDB.id {
        "Enter its API Read Access Token."
    } else {
        "Enter its API key."
    }
}

/// What TMDB or TVDB said to the key, for the field it was entered in.
fn refused_source(id: &'static str, e: &MetadataError) -> Refused {
    match e {
        MetadataError::Refused(_) => refuse(
            "key",
            if id == TMDB.id {
                "TMDB refused this token."
            } else {
                "TVDB refused this key."
            },
        ),
        _ => (
            "key",
            format!("{} does not answer. Try again later.", name_of(id)),
        ),
    }
}

/// Call the service the way it will be called. Nothing is made, translated or downloaded.
async fn tried(
    s: &AppState,
    id: &'static str,
    row: &Saved,
    secrets: &Secrets,
) -> Result<Option<Allowance>, Refused> {
    let mut config = services::without(&s.config, id);
    if let Some(address) = &row.address
        && !services::free(&config, id, address)
    {
        return Err(refuse("address", "Another connection has this address."));
    }
    services::lay(&mut config, id, row, secrets.clone());
    let unready = || refuse("address", "It could not be tried. Try again.");
    let running = s.engines.out.as_ref().ok_or_else(unready)?;
    let allow = service::allowlist(&config).map_err(|_| unready())?;
    let out = connection::direct(running.relisted(allow), &config).map_err(|_| unready())?;
    if services::describes(id) {
        return metadata::accepts(&config, &out, id)
            .await
            .map(|()| None)
            .map_err(|e| refused_source(id, &e));
    }
    if let Some(kind) = services::integration(id) {
        return answers(&EngineSet::from_config(&config, &out), kind)
            .await
            .map(|()| None);
    }
    let connected = Subtitles::connect(&config, &out).ok_or_else(unready)?;
    if let Some(provider) = connected.provider.filter(|_| id == OPENSUBTITLES) {
        return provider.check().await.map_err(|e| match e {
            SubtitleError::Refused(why) if why == provider::REFUSED_KEY => refuse("key", &why),
            SubtitleError::Refused(why) => refuse("password", &why),
            SubtitleError::Pause(_) => refuse(
                "user",
                "OpenSubtitles.com asks for a pause. Try again later.",
            ),
            _ => refuse(
                "user",
                "OpenSubtitles.com does not answer. Try again later.",
            ),
        });
    }
    if let Some(whisper) = connected.whisper.filter(|_| id == WHISPER) {
        whisper.check().await.map_err(|e| match e {
            WhisperError::Outbound(e) => no_answer(&e),
            _ => refuse("address", "Another service answers at this address."),
        })?;
    } else if let Some(ai) = connected.ai {
        ai.check().await.map_err(|e| match e {
            AiError::Outbound(e) => no_answer(&e),
            AiError::Model(names) => ("model", one_of(&names)),
            _ => refuse("address", "Another service answers at this address."),
        })?;
    }
    Ok(None)
}

/// Whether a service answers as itself and takes its key or its sign-in.
async fn answers(engines: &EngineSet, kind: IntegrationType) -> Result<(), Refused> {
    let id = kind.as_str();
    let unready = || refuse("address", "It could not be tried. Try again.");
    let unnamed = || EngineInfo {
        app: None,
        version: None,
    };
    let asked = match kind {
        _ if kind.client().is_some() => {
            let client = engines.download_client(id).ok_or_else(unready)?;
            client.downloads().await.map(|_| unnamed())
        }
        _ if kind.manages_indexers() => {
            let source = engines.indexers.iter().find(|s| s.id() == id);
            let source = source.ok_or_else(unready)?;
            source.inventory().await.map(|_| unnamed())
        }
        _ if kind.serves_media() => {
            let mut servers = engines.media_servers.iter();
            let server = servers.find(|s| s.id() == id).ok_or_else(unready)?;
            match server.identity().await {
                Ok(server) if server.machine_id.is_none() => {
                    return Err(refuse(
                        "address",
                        "Another service answers at this address.",
                    ));
                }
                asked => asked.map(|_| unnamed()),
            }
        }
        IntegrationType::Tdarr => {
            let worker = engines.processor(id).ok_or_else(unready)?;
            worker.status().await.map(|_| unnamed())
        }
        IntegrationType::Radarr | IntegrationType::Sonarr => {
            engines.arr(id).ok_or_else(unready)?.status().await
        }
        IntegrationType::Seerr => {
            let site = engines.request_sites.first().ok_or_else(unready)?;
            // Its version is told to everyone. The count asks for the key.
            match site.status().await {
                Ok(info) => site.count().await.map(|_| info),
                Err(e) => Err(e),
            }
        }
        IntegrationType::Tautulli => {
            let history = engines.play_history.as_ref().ok_or_else(unready)?;
            history.status().await
        }
        _ => engines.upkeep(id).ok_or_else(unready)?.status().await,
    };
    let another = || refuse("address", "Another service answers at this address.");
    match asked {
        Ok(info) => match info.app {
            Some(app) if !app.eq_ignore_ascii_case(id) => Err(another()),
            _ => Ok(()),
        },
        Err(EngineError::Outbound(e)) if refused_key(&e) => Err(refused_sign_in(kind)),
        // Radarr, Sonarr and Prowlarr answer a name they were not told of with this.
        Err(EngineError::Outbound(OutboundError::Status { status: 400, .. })) => Err((
            "address",
            format!(
                "{} refuses the name in this address. Enter its IP address, or add the name to its allowed hosts.",
                kind.label()
            ),
        )),
        Err(EngineError::Outbound(e)) => Err(no_answer(&e)),
        Err(EngineError::Login { .. }) => Err(refused_sign_in(kind)),
        Err(_) => Err(another()),
    }
}

/// Which of a service's models to name.
fn one_of(names: &[String]) -> String {
    let fit = |n: &&String| n.chars().count() <= 100 && !n.chars().any(char::is_control);
    let shown: Vec<&str> = names
        .iter()
        .filter(fit)
        .take(MODELS_NAMED)
        .map(String::as_str)
        .collect();
    if shown.is_empty() {
        return "The service has no model.".to_string();
    }
    let more = if names.len() > shown.len() {
        " and others"
    } else {
        ""
    };
    format!("Enter one of its models: {}{more}.", shown.join(", "))
}

async fn current(s: &AppState, id: &'static str) -> AppResult<Response> {
    let row = services::read(&mut *s.connection_pool().acquire().await?, id).await?;
    Ok(reply(
        StatusCode::OK,
        services::view(s.bootstrap_config(), id, row.as_ref()),
    ))
}

/// One service, as it is connected
#[utoipa::path(get, path = "/api/v1/service-connections/{id}", tag = "settings",
    params(("id" = String, Path, description = "`opensubtitles`, `whisper`, `ai`, `tmdb`, `tvdb`, or the type of an integration: `radarr`, `qbittorrent`, `prowlarr`, `tdarr`")),
    responses((status = 200, body = ServiceConnection), (status = 401, body = ProblemDoc),
        (status = 403, body = ProblemDoc), (status = 404, body = ProblemDoc)))]
async fn read(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
) -> AppResult<Response> {
    caller.owner_only("Service connection")?;
    current(&s, known(&id)?).await
}

/// Connect a service, or change how it is connected. It is tried first
#[utoipa::path(put, path = "/api/v1/service-connections/{id}", tag = "settings",
    params(("id" = String, Path, description = "`opensubtitles`, `whisper`, `ai`, `tmdb`, `tvdb`, or the type of an integration: `radarr`, `qbittorrent`, `prowlarr`, `tdarr`")),
    request_body = SaveService,
    responses((status = 200, body = ServiceConnection), (status = 400, body = ProblemDoc),
        (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc),
        (status = 404, body = ProblemDoc),
        (status = 409, description = "It changed since it was read", body = ServiceConnection),
        (status = 422, description = "A field is wrong, or the service does not take it. Nothing is saved", body = SettingsRefused),
        (status = 502, description = "It is saved and not in use yet", body = ProblemDoc)))]
async fn save(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
    input: Result<Json<SaveService>, JsonRejection>,
) -> AppResult<Response> {
    caller.owner_only("Service connection")?;
    let id = known(&id)?;
    let Json(change) = input.map_err(malformed)?;
    let config = s.bootstrap_config();
    let before = services::read(&mut *s.connection_pool().acquire().await?, id).await?;
    let shown = services::view(config, id, before.as_ref());
    if !shown.editable {
        return Err(AppError::Forbidden(
            "The environment connects this service. Change it there.".into(),
        ));
    }
    if shown.revision != change.revision {
        return Ok(reply(StatusCode::CONFLICT, shown));
    }
    let sealer = &s.engines.sealer;
    let was = before
        .as_ref()
        .and_then(|row| row.open(sealer).map(|secrets| (row, secrets)));
    let started = std::time::Instant::now();
    let tested = match checked(id, change, was) {
        Ok((row, secrets)) => tried(&s, id, &row, &secrets)
            .await
            .map(|allowance| (row, secrets, allowance)),
        Err(e) => Err(e),
    };
    let (row, secrets, allowance) = match tested {
        Ok(tested) => tested,
        Err((field, why)) => {
            let errors = BTreeMap::from([(field.to_string(), why)]);
            return Ok((
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(SettingsRefused { errors }),
            )
                .into_response());
        }
    };
    let took = started.elapsed();
    // Nothing is locked while a service is asked.
    let next = Some((row, secrets));
    write(
        &s,
        &caller,
        id,
        shown.revision,
        next,
        Some((allowance, took)),
    )
    .await
}

/// Disconnect a service. Its key and password are removed
#[utoipa::path(delete, path = "/api/v1/service-connections/{id}", tag = "settings",
    params(("id" = String, Path, description = "`opensubtitles`, `whisper`, `ai`, `tmdb`, `tvdb`, or the type of an integration: `radarr`, `qbittorrent`, `prowlarr`, `tdarr`")),
    request_body = DisconnectService,
    responses((status = 200, body = ServiceConnection), (status = 400, body = ProblemDoc),
        (status = 401, body = ProblemDoc), (status = 403, body = ProblemDoc),
        (status = 404, body = ProblemDoc),
        (status = 409, description = "It changed since it was read", body = ServiceConnection),
        (status = 502, description = "It is saved and not in use yet", body = ProblemDoc)))]
async fn disconnect(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<String>,
    input: Result<Json<DisconnectService>, JsonRejection>,
) -> AppResult<Response> {
    caller.owner_only("Service connection")?;
    let id = known(&id)?;
    let Json(change) = input.map_err(malformed)?;
    write(&s, &caller, id, change.revision, None, None).await
}

/// Look for services that run beside Singularr
///
/// Asks the usual names and ports of the services that can be connected, on the owner's own network:
/// one GET each, without a key. Nothing is saved.
#[utoipa::path(post, path = "/api/v1/service-connections/find", tag = "settings",
    responses((status = 200, body = FoundServices), (status = 401, body = ProblemDoc),
        (status = 403, body = ProblemDoc), (status = 502, body = ProblemDoc)))]
async fn find(
    State(s): State<AppState>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
) -> AppResult<Json<FoundServices>> {
    caller.owner_only("Service connection")?;
    let out = s.engines.out.as_ref();
    let out = out.ok_or_else(|| AppError::Upstream("It could not look. Try again.".into()))?;
    let page = headers.get(header::HOST).and_then(|h| h.to_str().ok());
    let hosts = finder::shared_hosts(&s.config, page);
    let (found, mut named) = tokio::join!(
        finder::look(&s.config, out, &hosts),
        finder::named(&s.config, out)
    );
    // One that answered itself needs nobody's word.
    named.retain(|n| found.iter().all(|f| f.id != n.id));
    Ok(Json(FoundServices { found, named }))
}

/// Save the row over the revision it was read at, or disconnect it with none, and wait until the
/// running server has it.
async fn write(
    s: &AppState,
    caller: &Caller,
    id: &'static str,
    expected: i64,
    next: Option<(Saved, Secrets)>,
    tested: Option<(Option<Allowance>, std::time::Duration)>,
) -> AppResult<Response> {
    let config = s.bootstrap_config();
    let mut tx = s.journal.begin(s.connection_pool()).await?;
    sqlx::query("LOCK TABLE service_connections IN SHARE ROW EXCLUSIVE MODE")
        .execute(tx.conn())
        .await?;
    let now = services::read(tx.conn(), id).await?;
    let shown = services::view(config, id, now.as_ref());
    if shown.revision != expected {
        return Ok(reply(StatusCode::CONFLICT, shown));
    }
    let connects = next.is_some();
    if !connects && now.as_ref().is_none_or(|row| row.sealed.is_none()) {
        return Ok(reply(StatusCode::OK, shown));
    }
    let revision = expected
        .checked_add(1)
        .ok_or_else(|| AppError::Internal("Connection revision exhausted.".into()))?;
    let (mut row, secrets) = next.unzip();
    if let (Some(row), Some(secrets)) = (&mut row, &secrets) {
        row.revision = revision;
        row.installation =
            sqlx::query_scalar("SELECT installation::text FROM plex_connection WHERE singleton")
                .fetch_one(tx.conn())
                .await?;
        let key = installation_key(tx.conn(), &s.engines.sealer).await?;
        let plain = serde_json::to_vec(secrets).map_err(|e| AppError::Internal(e.to_string()))?;
        let sealed = key.seal(row.context().as_bytes(), &plain);
        row.sealed = Some(sealed.map_err(|_| {
            AppError::Internal("Could not protect what the service is called with.".into())
        })?);
    }
    let of = |pick: fn(&Saved) -> Option<&String>| row.as_ref().and_then(pick);
    sqlx::query(
        "INSERT INTO service_connections(service,address,account,model,revision,sealed)
         VALUES($1,$2,$3,$4,$5,$6)
         ON CONFLICT(service) DO UPDATE SET address=excluded.address,account=excluded.account,
            model=excluded.model,revision=excluded.revision,sealed=excluded.sealed,changed_at=now()",
    )
    .bind(id)
    .bind(of(|r| r.address.as_ref()))
    .bind(of(|r| r.account.as_ref()))
    .bind(of(|r| r.model.as_ref()))
    .bind(revision)
    .bind(row.as_ref().and_then(|r| r.sealed.as_ref()))
    .execute(tx.conn())
    .await?;
    if id == OPENSUBTITLES {
        // What was known of the day's downloads was another account's.
        schedule::forget_provider(tx.conn()).await?;
        if let Some((Some(allowance), _)) = &tested {
            schedule::allowance(tx.conn(), allowance).await?;
        }
    }
    if !connects {
        crate::engines::store::forget_server(tx.conn(), id).await?;
    } else if config.sync.enabled
        && let Some(kind) = services::integration(id)
        && !matches!(kind.manifest().kinds, [Kind::Indexer])
    {
        // It has just answered. An indexer manager has no pass of its own: what is read through
        // it speaks for it.
        crate::engines::store::answered(tx.conn(), id, kind.as_str()).await?;
    }
    let all = services::revision(&mut *tx.conn()).await?;
    tx.append_one(event(
        "service_connection_changed",
        "integration",
        id,
        &caller.actor(),
        json!({"name": name_of(id), "revision": revision, "connected": connects}),
    ))
    .await?;
    tx.commit().await?;
    // The last tries were of what was connected before.
    let checks = crate::core::checks::recent();
    checks.forget(id);
    if let Some((allowance, took)) = &tested {
        checks.record(id, passed(allowance.as_ref(), *took));
    }
    s.services_changed(all).await?;
    current(s, id).await
}

/// The try before the save, as the service's first check.
fn passed(allowance: Option<&Allowance>, took: std::time::Duration) -> Check {
    Check {
        at: chrono::Utc::now(),
        ok: true,
        via: "test".to_string(),
        ms: i64::try_from(took.as_millis()).unwrap_or(i64::MAX),
        detail: allowance.map_or_else(
            || "Connected".to_string(),
            |a| {
                let left = units::counted(a.remaining, "download", "downloads");
                format!("{left} left")
            },
        ),
    }
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/service-connections/find", post(find))
        .route(
            "/service-connections/{id}",
            get(read).put(save).delete(disconnect),
        )
}

#[derive(OpenApi)]
#[openapi(
    paths(read, save, disconnect, find),
    components(schemas(ServiceConnection, SaveService, DisconnectService, FoundServices))
)]
struct ServiceConnectionApi;
pub fn openapi() -> utoipa::openapi::OpenApi {
    ServiceConnectionApi::openapi()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(address: Option<&str>, account: Option<&str>) -> Saved {
        Saved {
            installation: "i".into(),
            service: String::new(),
            address: address.map(str::to_string),
            account: account.map(str::to_string),
            model: None,
            revision: 1,
            sealed: Some(vec![]),
        }
    }

    fn text(value: &str) -> Option<String> {
        Some(value.to_string())
    }

    #[test]
    fn a_password_stays_with_its_user_and_a_key_with_its_address() {
        let account = row(None, Some("anna"));
        let kept = || Secrets {
            key: text("own"),
            password: text("old"),
        };
        let user = |name: &str| SaveService {
            user: text(name),
            ..SaveService::default()
        };
        let (_, same) = checked(OPENSUBTITLES, user(" anna "), Some((&account, kept()))).unwrap();
        assert!(same == kept());
        let other = checked(OPENSUBTITLES, user("ben"), Some((&account, kept())));
        assert_eq!(other.err().unwrap().0, "password");

        let service = row(Some("http://w:9000"), None);
        let to = |address: &str, key: Option<&str>| SaveService {
            address: text(address),
            key: key.map(str::to_string),
            ..SaveService::default()
        };
        let keyed = || Secrets {
            key: text("own"),
            password: None,
        };
        let (at, same) = checked(
            WHISPER,
            to("http://w:9000/v1/", None),
            Some((&service, keyed())),
        )
        .unwrap();
        assert_eq!(at.address.as_deref(), Some("http://w:9000"));
        assert!(same == keyed());
        let moved = checked(
            WHISPER,
            to("http://x:9000", None),
            Some((&service, keyed())),
        );
        assert_eq!(moved.err().unwrap().0, "key");
        let (_, none) = checked(
            WHISPER,
            to("http://x:9000", Some("")),
            Some((&service, keyed())),
        )
        .unwrap();
        assert!(none == Secrets::default());
    }

    #[test]
    fn what_cannot_be_a_connection_names_its_field() {
        let of = |id, change| checked(id, change, None).err().map(|(field, _)| field);
        let none = SaveService::default;
        assert_eq!(of(OPENSUBTITLES, none()), Some("user"));
        let password = SaveService {
            password: text("p"),
            ..none()
        };
        assert_eq!(of(OPENSUBTITLES, password), Some("user"));
        let key = SaveService {
            key: text("k"),
            ..none()
        };
        assert_eq!(of(OPENSUBTITLES, key), None);
        for (address, key, field) in [
            ("", None, Some("address")),
            ("ftp://w", None, Some("address")),
            ("http://me:pw@w:9000", None, Some("address")),
            ("http://169.254.169.254", None, Some("address")),
            ("http://w:9000/secret", Some("secret"), Some("address")),
            ("http://w:9000", Some("two words"), Some("key")),
            ("http://w:9000", Some("one"), None),
        ] {
            let change = SaveService {
                address: text(address),
                key: key.map(str::to_string),
                ..none()
            };
            assert_eq!(of(WHISPER, change), field, "{address}");
        }
        let account = SaveService {
            address: text("http://w:9000"),
            user: text("me"),
            ..none()
        };
        assert_eq!(of(WHISPER, account), Some("user"));
    }

    #[test]
    fn a_service_with_several_models_has_them_named() {
        let names = |n: usize| (0..n).map(|i| format!("m{i}")).collect::<Vec<_>>();
        assert_eq!(one_of(&names(2)), "Enter one of its models: m0, m1.");
        assert!(one_of(&names(40)).ends_with("m11 and others."));
        assert_eq!(one_of(&[]), "The service has no model.");
        assert_eq!(one_of(&["a\nb".to_string()]), "The service has no model.");
    }
}
