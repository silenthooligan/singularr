//! The notification routes: the types of channel with their fields, the events with their
//! groups, the channels and what was sent to them; adding, changing, removing and testing a
//! channel. `routes::router` merges them with one line.
//!
//! Every route requires a caller. The owner or a key with the appropriate settings
//! grant can change channels and send tests. Only the owner can replay a delivery.
//! Answers indicate whether a webhook address, token or password is set and keep
//! those values private.
//!
//! The dispatcher in `notify` is handed a [`Describer`] from here: it turns journal events into
//! notices with the journal route's words and the title cards.

use super::journal::{self, JournalEvent, Names};
use super::pages::labels;
use super::routes::{ApiJson, ApiPath, ApiQuery};
use super::state::AppState;
use crate::catalog::store as catalog_store;
use crate::core::auth::Caller;
use crate::core::config::Config;
use crate::core::error::{AppError, AppResult};
use crate::core::http::Problem;
use crate::core::model::Event;
use crate::core::schema::ProblemDoc;
use crate::notify::address::Scope;
use crate::notify::device::DeviceInput;
use crate::notify::message;
use crate::notify::model::{
    self, Card, ChannelType, EVENTS, Fact, GROUPS, KINDS, Notice, label_of,
};
use crate::notify::rules::Rules;
use crate::notify::service::{
    ChangeError, ChannelInput, ChannelPatch, Describe, ReplayDelivery, TestInput, TestOutcome,
    Workspace, checked_of,
};
use crate::notify::store::{ChannelRow, DeliveryRow};
use crate::settings::Settings;
use async_trait::async_trait;
use axum::extract::State;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Extension, Json, Router};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use utoipa::OpenApi;

/// Deliveries the page lists at first.
const NEWEST: i64 = 50;
/// Deliveries one page of `GET /api/v1/notifications/deliveries` holds at most.
const MAX_LIMIT: u32 = 500;

/// One field of a type of channel, as the settings kit draws it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct FieldView {
    pub key: String,
    pub label: String,
    /// How it is entered: `url`, `text`, `secret`, `number`, `select` or `list`.
    #[serde(rename = "type")]
    pub kind: String,
    pub required: bool,
    /// Write-only: an answer says whether it is set, never what it is.
    pub secret: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<OptionView>,
    /// The value it holds when nothing is given.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    #[schema(value_type = Object)]
    pub default: Value,
    /// Part of where the channel sends: once it moves, a saved channel's secrets are given
    /// again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub destination: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct OptionView {
    pub value: String,
    pub label: String,
}

/// A type of channel with the fields its form is drawn from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct TypeView {
    /// `slack`, `discord`, `teams`, `matrix`, `email`, `webhook`, `ntfy`, `telegram`, `pushover`,
    /// `pushbullet`, `gotify`, `apprise`, `push`.
    #[serde(rename = "type")]
    pub kind: String,
    pub label: String,
    pub fields: Vec<FieldView>,
    /// Turned on from the device itself (`POST /api/v1/notifications/devices`), by no form.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub device: bool,
}

/// What a browser subscribes a device with.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeviceKeyView {
    /// The installation's public push key (`applicationServerKey`): 65 bytes in base64url.
    pub public_key: String,
}

/// A group of events, or a kind a channel may narrow to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct Named {
    pub id: String,
    pub label: String,
}

/// An event a channel can subscribe to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct EventView {
    /// `request.created`, `file.upgraded`.
    pub id: String,
    /// The group's id: `requests`, `downloads`, `library`, `processing`, `system`.
    pub group: String,
    pub label: String,
}

/// One message to one channel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeliveryView {
    pub id: i64,
    pub channel: i64,
    pub channel_name: Option<String>,
    /// The event (`file.upgraded`), `summary` (several events in one message), or `test`.
    pub event: String,
    pub label: String,
    /// The first line of the message.
    pub headline: String,
    /// The journal event it is for (`e-123`); none for a test.
    pub journal_event: Option<String>,
    /// `pending` (waiting for its next attempt), `sending`, `sent` or `failed`.
    pub state: String,
    pub attempts: i32,
    pub at: DateTime<Utc>,
    /// When the next attempt is made, while it waits.
    pub next_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    /// The destination's status (HTTP), when it answered.
    pub status: Option<i32>,
    /// The destination's own words, or why nothing reached it.
    pub detail: Option<String>,
    pub test: bool,
    /// Owner confirmation for one replay of this signed delivery. Absent when unavailable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay: Option<ReplayDelivery>,
}

/// The messages that wait for a channel's own time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct HeldView {
    pub count: i64,
    /// When they go, as one message. None while it is reckoned again.
    pub until: Option<DateTime<Utc>>,
}

/// A channel as an answer shows it: its settings without its secrets, and which secrets are
/// set.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChannelView {
    /// A dedicated recipient channel. Only returned to the owner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requester_mail: Option<bool>,
    pub id: i64,
    #[serde(rename = "type")]
    pub kind: String,
    pub type_label: String,
    pub name: String,
    pub enabled: bool,
    /// The values of its fields that are no secret.
    #[schema(value_type = Object)]
    pub settings: Map<String, Value>,
    /// Each secret field, and whether it is set.
    pub secrets: BTreeMap<String, bool>,
    pub events: Vec<String>,
    /// `movie`, `show`; none: both.
    pub kinds: Vec<String>,
    /// What else narrows it, and when it is told. Without the people when a key asks.
    pub rules: Rules,
    /// What waits for the end of its quiet hours or for its daily message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held: Option<HeldView>,
    /// Where it sends, in words that hold no secret.
    pub destination: String,
    /// `ok` (its last delivery was sent), `failing` (its last delivery failed), `off`
    /// (disabled) or `new` (nothing sent yet).
    pub state: String,
    pub last_delivery: Option<DeliveryView>,
    pub created_at: DateTime<Utc>,
    #[serde(serialize_with = "singularr_platform::auth::serialize_actor")]
    pub created_by: String,
    pub updated_at: DateTime<Utc>,
    #[serde(serialize_with = "singularr_platform::auth::serialize_actor")]
    pub updated_by: String,
    /// Who set where it sends (`user:` the owner, else a key). Only a destination the owner
    /// set may be a private address; the owner takes one by saving the destination.
    #[serde(serialize_with = "singularr_platform::auth::serialize_actor")]
    pub destination_by: String,
}

/// `GET /api/v1/notifications`: the types, the events, the channels and the newest
/// deliveries.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct NotificationsView {
    pub types: Vec<TypeView>,
    pub groups: Vec<Named>,
    pub events: Vec<EventView>,
    /// The kinds a channel may narrow to.
    pub kinds: Vec<Named>,
    /// The libraries a channel may narrow to.
    pub libraries: Vec<Named>,
    /// The people a channel may narrow the requests to, by the name on their requests. Only
    /// returned to the owner.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub people: Vec<String>,
    pub channels: Vec<ChannelView>,
    /// The newest deliveries, newest first.
    pub deliveries: Vec<DeliveryView>,
}

/// One page of deliveries, newest first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct DeliveriesPage {
    pub deliveries: Vec<DeliveryView>,
    /// The `before` of the next, older page; absent on the last page.
    pub next: Option<i64>,
}

/// A channel that was not taken, nothing of it stored: why, by key (`name`, `events`,
/// `settings.url`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ChannelRefused {
    pub errors: BTreeMap<String, String>,
}

/// The document a webhook receives (`POST`, `application/json`), with the headers
/// `Singularr-Event` (the event), `Singularr-Delivery` (the delivery's id) and, when the channel
/// has a bearer token, `Authorization: Bearer <secret>`. A channel with a separate signing secret
/// also sends `Singularr-Timestamp` (Unix seconds) and `Singularr-Signature` (`v1=<hex>`).
/// HMAC-SHA256 covers the UTF-8 bytes of `v1.<delivery>.<timestamp>.` followed by the raw
/// JSON body. Retries keep their delivery ID. An unsaved signed test uses `test-<uuid>`.
#[derive(utoipa::ToSchema)]
#[allow(dead_code)]
pub struct WebhookDocument {
    /// Webhook body format. Version 1 allows additional fields.
    #[schema(rename = "schemaVersion")]
    pub schema_version: u32,
    /// Journal event ID shared by deliveries of this event on the same installation.
    /// Null for a test or a stored notice with no event sequence.
    #[schema(rename = "eventId")]
    pub event_id: Option<String>,
    /// The event: `file.upgraded`, `summary` for several events in one message, or `test`.
    pub event: String,
    pub label: String,
    /// The group's id, `summary` or `test`.
    pub group: String,
    pub test: bool,
    pub at: DateTime<Utc>,
    /// `movie` or `show`, when the event is about one.
    pub kind: Option<String>,
    /// What happened, in one line.
    pub summary: String,
    /// What it is about.
    pub subject: String,
    pub title: Option<Card>,
    pub facts: Vec<Fact>,
    /// The title's page, when the workspace address is set.
    pub link: Option<String>,
    /// The journal event, or null for a test and for a summary. Demand reports use a system actor to keep the reporter private.
    pub journal: Option<JournalEvent>,
}

/// Filters of `GET /api/v1/notifications/deliveries`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct DeliveryQuery {
    /// One channel's deliveries.
    pub channel: Option<i64>,
    /// Deliveries on the page, 1 to 500. Default 100.
    pub limit: Option<u32>,
    /// Only deliveries older than this one: the `next` of the page before.
    pub before: Option<i64>,
}

// Views ------------------------------------------------------------------------------------------

fn type_view(kind: ChannelType) -> TypeView {
    TypeView {
        kind: kind.as_str().to_string(),
        label: kind.label().to_string(),
        device: kind.is_device(),
        fields: kind
            .fields()
            .iter()
            .filter(|_| !kind.is_device())
            .map(|f| FieldView {
                key: f.key.to_string(),
                label: f.label.to_string(),
                kind: f.input.as_str().to_string(),
                required: f.required,
                secret: f.is_secret(),
                placeholder: f.placeholder.map(str::to_string),
                help: f.help.map(str::to_string),
                options: f
                    .options
                    .iter()
                    .map(|(value, label)| OptionView {
                        value: value.to_string(),
                        label: label.to_string(),
                    })
                    .collect(),
                default: match f.default {
                    Some(model::Fallback::Text(text)) => Value::from(text),
                    Some(model::Fallback::Int(n)) => Value::from(n),
                    None => Value::Null,
                },
                destination: f.destination,
            })
            .collect(),
    }
}

/// Every type of channel, every group, event and kind: what the panel draws its forms from.
pub fn catalog() -> (Vec<TypeView>, Vec<Named>, Vec<EventView>, Vec<Named>) {
    let named = |list: &[(&str, &str)]| {
        list.iter()
            .map(|(id, label)| Named {
                id: id.to_string(),
                label: label.to_string(),
            })
            .collect::<Vec<_>>()
    };
    (
        ChannelType::ALL.into_iter().map(type_view).collect(),
        named(GROUPS),
        EVENTS
            .iter()
            .map(|e| EventView {
                id: e.id.to_string(),
                group: e.group.to_string(),
                label: e.label.to_string(),
            })
            .collect(),
        named(KINDS),
    )
}

/// Whether a caller reads a delivery's answer in the destination's words: the owner does; a key
/// reads its outcome and its time, of a test and of any delivery.
fn reads_words(caller: &Caller) -> bool {
    Scope::of(&caller.actor()) == Scope::Owner
}

/// A delivery as an answer shows it. `words`: its status and the destination's words are shown.
fn delivery_view(d: &DeliveryRow, channel: Option<&ChannelRow>, words: bool) -> DeliveryView {
    let shown = words;
    // A summary may name what a private event is about.
    let private = !words && matches!(d.event.as_str(), "request.updates" | model::SUMMARY);
    let notice: Option<Notice> = if private {
        None
    } else {
        serde_json::from_value(d.notice.clone()).ok()
    };
    DeliveryView {
        id: d.id,
        channel: d.channel_id,
        channel_name: channel.map(|c| c.name.clone()),
        event: d.event.clone(),
        label: label_of(&d.event).to_string(),
        headline: notice
            .as_ref()
            .map(message::headline)
            .unwrap_or_else(|| label_of(&d.event).to_string()),
        journal_event: d.event_id.filter(|_| !private).map(|id| format!("e-{id}")),
        state: d.state.clone(),
        attempts: d.attempts,
        at: d.created_at,
        next_at: (d.state == "pending").then_some(d.next_at),
        finished_at: d.finished_at,
        status: d.status.filter(|_| shown),
        detail: d.detail.clone().filter(|_| shown),
        test: d.test,
        replay: if words {
            channel.and_then(|c| ReplayDelivery::offered(c, d))
        } else {
            None
        },
    }
}

/// A channel's messages that wait, as the store counts them.
type Waiting = (i64, Option<DateTime<Utc>>);

fn channel_view(
    row: &ChannelRow,
    last: Option<&DeliveryRow>,
    held: Option<&Waiting>,
    words: bool,
) -> ChannelView {
    let kind = ChannelType::parse(&row.kind);
    let checked = checked_of(row);
    let state = match last {
        _ if !row.enabled => "off",
        None => "new",
        Some(d) if d.state == "failed" => "failing",
        Some(_) => "ok",
    };
    let hide_mail = !words && kind == Some(ChannelType::Email);
    let mut settings = row.settings.clone();
    if hide_mail {
        settings.remove("to");
    }
    ChannelView {
        requester_mail: words.then(|| crate::notify::service::dedicated(row)),
        id: row.id,
        kind: row.kind.clone(),
        type_label: kind.map(|k| k.label()).unwrap_or("Unknown").to_string(),
        name: row.name.clone(),
        enabled: row.enabled,
        settings,
        secrets: kind.map(|k| checked.set(k)).unwrap_or_default(),
        events: row.events.clone(),
        kinds: row.kinds.clone(),
        rules: Rules {
            people: if words {
                row.rules.people.clone()
            } else {
                Vec::new()
            },
            ..row.rules.clone()
        },
        held: held.map(|&(count, until)| HeldView { count, until }),
        destination: kind
            .filter(|_| !hide_mail)
            .map(|k| model::destination(k, &checked))
            .unwrap_or_default(),
        state: state.to_string(),
        last_delivery: last.map(|d| delivery_view(d, Some(row), words)),
        created_at: row.created_at,
        created_by: row.created_by.clone(),
        updated_at: row.updated_at,
        updated_by: row.updated_by.clone(),
        destination_by: row.destination_by.clone(),
    }
}

async fn channels_by_id(state: &AppState) -> AppResult<HashMap<i64, ChannelRow>> {
    Ok(state
        .notify
        .channels()
        .await?
        .into_iter()
        .map(|c| (c.id, c))
        .collect())
}

/// One channel's record, with its last delivery.
async fn one(state: &AppState, row: &ChannelRow, caller: &Caller) -> AppResult<ChannelView> {
    let last = state.notify.last_ended().await?;
    let held = state.notify.held().await?;
    Ok(channel_view(
        row,
        last.get(&row.id),
        held.get(&row.id),
        reads_words(caller),
    ))
}

// Routes -----------------------------------------------------------------------------------------

/// A change that was not made, as its answer.
pub(super) fn refused(e: ChangeError) -> Result<Response, AppError> {
    match e {
        ChangeError::Invalid(errors) => Ok((
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(ChannelRefused { errors }),
        )
            .into_response()),
        ChangeError::NotFound => Err(AppError::not_found(
            "There is no such notification channel.",
        )),
        ChangeError::Busy(wait) => {
            let mut p = Problem::new(StatusCode::TOO_MANY_REQUESTS, "singularr.busy", "Busy");
            p.detail = Some("Too many test messages this minute. Try again shortly.".to_string());
            let mut res = p.into_response();
            if let Ok(value) = HeaderValue::from_str(&wait.as_secs().max(1).to_string()) {
                res.headers_mut().insert(header::RETRY_AFTER, value);
            }
            Ok(res)
        }
        ChangeError::Held(why) => Err(AppError::Held(why)),
        ChangeError::Db(e) => Err(AppError::Db(e)),
    }
}

/// The types of channel with their fields, the events with their groups, the channels (their
/// settings without secrets, which secrets are set, their state and last delivery) and the
/// newest deliveries.
#[utoipa::path(get, path = "/api/v1/notifications", tag = "notifications",
    responses((status = 200, body = NotificationsView), (status = 401, body = ProblemDoc)))]
async fn overview(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> AppResult<Json<NotificationsView>> {
    let words = reads_words(&caller);
    let rows = state.notify.channels().await?;
    let last = state.notify.last_ended().await?;
    let channels: HashMap<_, _> = rows.iter().map(|c| (c.id, c)).collect();
    let newest = state.notify.deliveries(None, None, NEWEST).await?;
    let held = state.notify.held().await?;
    let libraries = catalog_store::library_names(&state.pool)
        .await?
        .into_iter()
        .map(|l| Named {
            id: l.id,
            label: l.name,
        })
        .collect();
    let people = if words {
        crate::requests::store::requester_names(&state.pool).await?
    } else {
        Vec::new()
    };
    let (types, groups, events, kinds) = catalog();
    Ok(Json(NotificationsView {
        types,
        groups,
        events,
        kinds,
        libraries,
        people,
        channels: rows
            .iter()
            .map(|r| channel_view(r, last.get(&r.id), held.get(&r.id), words))
            .collect(),
        deliveries: newest
            .iter()
            .map(|d| delivery_view(d, channels.get(&d.channel_id).copied(), words))
            .collect(),
    }))
}

/// Add a channel. It is told about what happens from now on. 422 with the reason per key when
/// what was given makes no channel.
#[utoipa::path(post, path = "/api/v1/notifications/channels", tag = "notifications", request_body = ChannelInput,
    responses((status = 201, body = ChannelView), (status = 422, description = "Nothing was saved: why, by key", body = ChannelRefused),
        (status = 400, body = ProblemDoc), (status = 403, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn create(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiJson(input): ApiJson<ChannelInput>,
) -> Result<Response, AppError> {
    match state.notify.create(&input, &caller.actor()).await {
        Ok(row) => {
            Ok((StatusCode::CREATED, Json(one(&state, &row, &caller).await?)).into_response())
        }
        Err(e) => refused(e),
    }
}

/// The key a browser subscribes a device with. The installation has one, made when it is first
/// asked for.
#[utoipa::path(get, path = "/api/v1/notifications/devices/key", tag = "notifications",
    responses((status = 200, body = DeviceKeyView), (status = 403, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn device_key(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> AppResult<Json<DeviceKeyView>> {
    super::gates::device_owner(&caller)?;
    Ok(Json(DeviceKeyView {
        public_key: state.notify.push_public_key().await?,
    }))
}

/// Turn a device's notices on, from its own browser: `endpoint` and `keys` are its push
/// subscription's. The device becomes a channel of the type `push`: its events are changed, it
/// is tested and it is removed as any other. 200 for a device that is on already: it keeps its
/// name and its events.
#[utoipa::path(post, path = "/api/v1/notifications/devices", tag = "notifications", request_body = DeviceInput,
    responses((status = 201, body = ChannelView), (status = 200, description = "It was on already", body = ChannelView),
        (status = 422, description = "Nothing was saved: why, by key", body = ChannelRefused),
        (status = 400, body = ProblemDoc), (status = 403, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn add_device(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiJson(input): ApiJson<DeviceInput>,
) -> Result<Response, AppError> {
    super::gates::device_owner(&caller)?;
    match state.notify.add_device(&input, &caller.actor()).await {
        Ok((row, new)) => {
            let status = if new {
                StatusCode::CREATED
            } else {
                StatusCode::OK
            };
            Ok((status, Json(one(&state, &row, &caller).await?)).into_response())
        }
        Err(e) => refused(e),
    }
}

/// Change a channel: what the body leaves out stays. In `settings`, a field left out stays, a
/// secret given as empty text stays, and `null` empties a field. Disabled, it is sent nothing,
/// and enabled again, nothing from while it was off.
#[utoipa::path(patch, path = "/api/v1/notifications/channels/{id}", tag = "notifications", request_body = ChannelPatch,
    params(("id" = i64, Path, description = "The channel's id")),
    responses((status = 200, body = ChannelView), (status = 422, description = "Nothing was saved: why, by key", body = ChannelRefused),
        (status = 404, body = ProblemDoc), (status = 403, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn change(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<i64>,
    ApiJson(patch): ApiJson<ChannelPatch>,
) -> Result<Response, AppError> {
    match state.notify.change(id, &patch, &caller.actor()).await {
        Ok(row) => Ok(Json(one(&state, &row, &caller).await?).into_response()),
        Err(e) => refused(e),
    }
}

/// Remove a channel and what was sent to it. The answer is the channel as it was.
#[utoipa::path(delete, path = "/api/v1/notifications/channels/{id}", tag = "notifications",
    params(("id" = i64, Path, description = "The channel's id")),
    responses((status = 200, body = ChannelView), (status = 404, body = ProblemDoc), (status = 403, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn remove(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<i64>,
) -> Result<Response, AppError> {
    match state.notify.remove(id, &caller.actor()).await {
        Ok(row) => Ok(Json(channel_view(&row, None, None, reads_words(&caller))).into_response()),
        Err(e) => refused(e),
    }
}

/// Send one test message to a channel now. The answer says whether the destination took it,
/// in its own words when it did not to the owner; a key reads the outcome and its time. The
/// delivery log and the journal keep it.
#[utoipa::path(post, path = "/api/v1/notifications/channels/{id}/test", tag = "notifications",
    params(("id" = i64, Path, description = "The channel's id")),
    responses((status = 200, body = TestOutcome), (status = 404, body = ProblemDoc), (status = 403, body = ProblemDoc), (status = 401, body = ProblemDoc),
        (status = 409, description = "Held after a restore until the owner resumes (`singularr.held`)", body = ProblemDoc),
        (status = 429, description = "Too many tests this minute: `Retry-After` says when", body = ProblemDoc)))]
async fn test_saved(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<i64>,
) -> Result<Response, AppError> {
    match state.notify.test_saved(id, &caller.actor()).await {
        Ok(outcome) => Ok(Json(outcome).into_response()),
        Err(e) => refused(e),
    }
}

/// Send one test message to a channel that is not saved yet: a form is tested before it is
/// saved. With `channel`, a saved channel's secrets fill the ones the form left empty while its
/// destination stays; a moved destination needs every secret again (422). An address refused
/// for the caller sends nothing (422).
#[utoipa::path(post, path = "/api/v1/notifications/test", tag = "notifications", request_body = TestInput,
    responses((status = 200, body = TestOutcome), (status = 422, description = "Not a channel: why, by key", body = ChannelRefused),
        (status = 404, body = ProblemDoc), (status = 403, body = ProblemDoc), (status = 401, body = ProblemDoc),
        (status = 409, description = "Held after a restore until the owner resumes (`singularr.held`)", body = ProblemDoc),
        (status = 429, description = "Too many tests this minute: `Retry-After` says when", body = ProblemDoc)))]
async fn test_unsaved(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiJson(input): ApiJson<TestInput>,
) -> Result<Response, AppError> {
    match state.notify.test_unsaved(&input, &caller.actor()).await {
        Ok(outcome) => Ok(Json(outcome).into_response()),
        Err(e) => refused(e),
    }
}

/// Queue one additional attempt for a completed signed webhook. Use the replay
/// confirmation from the delivery log. A stale or repeated confirmation cannot send twice.
#[utoipa::path(post, path = "/api/v1/notifications/deliveries/{id}/replay", tag = "notifications",
    params(("id" = i64, Path, description = "The original delivery ID")), request_body = ReplayDelivery,
    responses((status = 202, description = "Queued for the original subscription"),
        (status = 400, body = ProblemDoc), (status = 401, body = ProblemDoc),
        (status = 403, body = ProblemDoc), (status = 409, body = ProblemDoc)))]
async fn replay(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiPath(id): ApiPath<i64>,
    ApiJson(input): ApiJson<ReplayDelivery>,
) -> Result<Response, AppError> {
    super::gates::replay_owner(&caller)?;
    match state.notify.replay(id, &input, &caller.actor()).await {
        Ok(true) => Ok(StatusCode::ACCEPTED.into_response()),
        Ok(false) => {
            let mut problem = Problem::new(
                StatusCode::CONFLICT,
                "singularr.replay_unavailable",
                "Replay unavailable",
            );
            problem.detail =
                Some("The delivery or its subscription changed. Refresh the delivery log.".into());
            Ok(problem.into_response())
        }
        Err(e) => refused(e),
    }
}

/// What was sent, newest first: of one channel or of all, a page at a time.
#[utoipa::path(get, path = "/api/v1/notifications/deliveries", tag = "notifications", params(DeliveryQuery),
    responses((status = 200, body = DeliveriesPage), (status = 400, body = ProblemDoc), (status = 401, body = ProblemDoc)))]
async fn deliveries(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    ApiQuery(q): ApiQuery<DeliveryQuery>,
) -> AppResult<Json<DeliveriesPage>> {
    let words = reads_words(&caller);
    let limit = i64::from(q.limit.unwrap_or(100).clamp(1, MAX_LIMIT));
    let mut rows = state
        .notify
        .deliveries(q.channel, q.before, limit + 1)
        .await?;
    let more = rows.len() as i64 > limit;
    rows.truncate(limit as usize);
    let channels = channels_by_id(&state).await?;
    Ok(Json(DeliveriesPage {
        next: if more {
            rows.last().map(|d| d.id)
        } else {
            None
        },
        deliveries: rows
            .iter()
            .map(|d| delivery_view(d, channels.get(&d.channel_id), words))
            .collect(),
    }))
}

/// The notification routes, relative to `/api/v1`.
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/notifications", get(overview))
        .route("/notifications/channels", post(create))
        .route("/notifications/devices", post(add_device))
        .route("/notifications/devices/key", get(device_key))
        .route("/notifications/channels/{id}", patch(change).delete(remove))
        .route("/notifications/channels/{id}/test", post(test_saved))
        .route("/notifications/test", post(test_unsaved))
        .route("/notifications/deliveries", get(deliveries))
        .route("/notifications/deliveries/{id}/replay", post(replay))
}

#[derive(OpenApi)]
#[openapi(
    paths(overview, create, device_key, add_device, change, remove, test_saved, test_unsaved, deliveries, replay),
    components(schemas(WebhookDocument)),
    tags((name = "notifications", description = "Channels (Slack, Discord, Microsoft Teams, Matrix, email, webhooks, ntfy, Telegram, Pushover, Pushbullet, Gotify, Apprise, devices), the events they subscribe to, the rules they follow, and what was sent to them"))
)]
struct NotificationsDoc;

/// The notification routes' part of the OpenAPI document.
pub fn openapi() -> utoipa::openapi::OpenApi {
    NotificationsDoc::openapi()
}

// The describer ----------------------------------------------------------------------------------

use super::artwork::provider_url as image;

/// The catalog id of the title an event is about.
fn title_of(e: &Event) -> Option<i64> {
    // Demand belongs to the reported public title, even after a catalog correction.
    if e.kind == "demand_reported" {
        return None;
    }
    e.body.get("title_id").and_then(Value::as_i64).or_else(|| {
        (e.subject_type == "title")
            .then(|| e.subject_id.parse().ok())
            .flatten()
    })
}

/// Journal events as notices: the event as the journal route gives it, its line in words, its
/// facts, its title card with the poster, and the link to the title's page when the workspace
/// address is set.
pub struct Describer {
    pool: PgPool,
    integrations: BTreeMap<String, String>,
    settings: Arc<Settings>,
}

impl Describer {
    pub fn new(pool: PgPool, config: &Config, settings: Arc<Settings>) -> Describer {
        Describer {
            pool,
            integrations: config
                .integrations
                .iter()
                .map(|i| (i.id.clone(), i.name.clone()))
                .collect(),
            settings,
        }
    }
}

impl Describer {
    /// The workspace's address, when it is set, without its last slash.
    fn base(&self) -> Option<String> {
        self.settings
            .text("general.url")
            .map(|u| u.trim().trim_end_matches('/').to_string())
            .filter(|u| !u.is_empty())
    }
}

#[async_trait]
impl Describe for Describer {
    fn workspace(&self) -> Workspace {
        Workspace {
            zone: self
                .settings
                .text("general.timeZone")
                .map(|zone| zone.trim().to_string())
                .filter(|zone| !zone.is_empty())
                .unwrap_or_else(|| Workspace::default().zone),
            page: self.base().map(|base| format!("{base}/journal")),
        }
    }

    async fn describe(&self, events: &[(Event, &'static str)]) -> Result<Vec<Notice>, String> {
        let mut ids: Vec<i64> = events.iter().filter_map(|(e, _)| title_of(e)).collect();
        ids.sort_unstable();
        ids.dedup();
        let refs = catalog_store::title_refs(&self.pool, &ids)
            .await
            .map_err(|e| e.to_string())?;
        let cards: HashMap<i64, Card> = catalog_store::title_cards(&self.pool, &ids)
            .await
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|r| {
                let card = Card {
                    id: labels::title_id(&r.kind, r.tmdb_id),
                    kind: r.kind.clone(),
                    title: r.title.clone(),
                    year: r.year,
                    poster: labels::poster(r.poster_url.as_deref()).and_then(|p| image(&p)),
                };
                (r.id, card)
            })
            .collect();
        let names = Names {
            integrations: self.integrations.clone(),
            titles: refs.into_iter().map(|t| (t.id, t)).collect(),
            portal: self
                .settings
                .text("portal.name")
                .unwrap_or_else(|| "the portal".to_string()),
        };
        let base = self.base();
        Ok(events
            .iter()
            .map(|(e, id)| {
                let mut j = journal::journal_event(e, &names);
                if e.kind == "demand_reported" {
                    // A delegated destination cannot read other keys or the owner's identity.
                    j.actor = journal::JournalActor {
                        kind: "system".into(),
                        id: "system:demand".into(),
                        name: "Demand reporting".into(),
                    };
                }
                let text = |key: &str| e.body.get(key).and_then(Value::as_str).map(str::to_string);
                // A title the catalog does not hold is named as its event names it.
                let card = title_of(e)
                    .and_then(|t| cards.get(&t).cloned())
                    .or_else(|| {
                        let kind = text("kind").filter(|k| k == "movie" || k == "show")?;
                        Some(Card {
                            id: labels::title_id(
                                &kind,
                                e.body.get("tmdb_id").and_then(Value::as_i64),
                            ),
                            title: text("title")?,
                            year: e
                                .body
                                .get("year")
                                .and_then(Value::as_i64)
                                .and_then(|y| i32::try_from(y).ok()),
                            poster: None,
                            kind,
                        })
                    });
                let link = match (&base, card.as_ref().and_then(|c| c.id.as_ref())) {
                    (Some(base), Some(page)) => Some(format!("{base}/title?id={page}")),
                    _ => None,
                };
                Notice {
                    event: id.to_string(),
                    seq: Some(e.id),
                    at: e.at,
                    kind: card
                        .as_ref()
                        .map(|c| c.kind.clone())
                        .or_else(|| text("kind").filter(|k| k == "movie" || k == "show")),
                    summary: j.summary.clone(),
                    subject: j.subject.label.clone(),
                    title: card,
                    facts: model::facts(&e.kind, &e.body),
                    link,
                    journal: serde_json::to_value(&j).unwrap_or(Value::Null),
                    test: false,
                }
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_poster_is_a_whole_address_or_none() {
        assert_eq!(
            image("/abc123.jpg").as_deref(),
            Some("https://image.tmdb.org/t/p/w342/abc123.jpg")
        );
        assert_eq!(
            image("https://example.org/p.png").as_deref(),
            Some("https://example.org/p.png")
        );
        assert_eq!(image("/MediaCover/1/poster.jpg"), None);
        assert_eq!(image("poster.jpg"), None);
    }

    #[test]
    fn every_type_s_form_and_every_event_are_described() {
        let (types, groups, events, kinds) = catalog();
        assert_eq!(types.len(), 13);
        let email = types.iter().find(|t| t.kind == "email").unwrap();
        let port = email.fields.iter().find(|f| f.key == "port").unwrap();
        assert_eq!(
            (port.kind.as_str(), port.default.clone()),
            ("number", Value::from(587))
        );
        let password = email.fields.iter().find(|f| f.key == "password").unwrap();
        assert!(password.secret && password.kind == "secret" && !password.required);
        let security = email.fields.iter().find(|f| f.key == "security").unwrap();
        assert_eq!(security.options.len(), 3);
        // A device is turned on from its own browser: no form asks for its address.
        let device = types.iter().find(|t| t.kind == "push").unwrap();
        assert!(device.device && device.fields.is_empty());
        assert_eq!(types.iter().filter(|t| t.device).count(), 1);
        assert_eq!(groups.len(), 5);
        assert_eq!(events.len(), EVENTS.len());
        assert_eq!(kinds.len(), 2);
        // The demo's sample (web/data/notify.json, copied to the fixture) holds the same types and events.
        let sample: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/contract_notify.json"))
                .unwrap();
        assert_eq!(sample["types"], serde_json::to_value(&types).unwrap());
        assert_eq!(sample["groups"], serde_json::to_value(&groups).unwrap());
        assert_eq!(sample["events"], serde_json::to_value(&events).unwrap());
        assert_eq!(sample["kinds"], serde_json::to_value(&kinds).unwrap());
        assert_eq!(sample["libraries"], Value::Array(Vec::new()));
        assert_eq!(sample["channels"], Value::Array(Vec::new()));
    }
}
