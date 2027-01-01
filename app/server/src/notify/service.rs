//! Channels as the API changes them, the dispatcher that follows the journal, and the sender.
//!
//! - **Changes.** A channel is added, changed and removed with one journal event each
//!   (`notification_channel_added`, `notification_channel_changed`,
//!   `notification_channel_removed`) that names what changed and never holds a secret. Its HTTP
//!   address is listed in the way out as a target of its own, under `channel:<id>`.
//! - **Dispatch.** The dispatcher is the job `singularr:notify-dispatch` of the runtime. It runs
//!   after each commit (its trigger reads the journal's live channel), when a delivery is due and
//!   at least once a minute. It reads the journal past the channels' cursors. It has the events
//!   that are notification events described ([`Describe`]). It writes one delivery for each
//!   channel that wants each event and moves the cursors, in one transaction. The cursors are
//!   stored, so a restart does not create a second delivery for the same event. A channel's cursor starts at the event of its
//!   own creation: nothing from before it is sent. A disabled channel's cursor moves without a
//!   delivery. A channel enabled again starts at that change.
//! - **Rules.** A channel may be told about some libraries or people only, and at its own times
//!   ([`super::rules`]). What waits for the end of its quiet hours or for its daily message is
//!   kept (`notification_held`) and becomes one delivery when its time comes. What the channel
//!   no longer wants by then is dropped, and so is everything that waits once it is disabled.
//!   When its rules change, the wait is reckoned again.
//! - **Sending.** A delivery is claimed (its attempt counted) before anything is sent. Three
//!   attempts, 30 s and then 2 min apart; after the third it is failed, and the channel shows
//!   it. An attempt a stop cut short counts, and the delivery waits again.
//! - **Tests.** A test message goes out at once, one attempt, and the answer comes back in the
//!   destination's own words to the owner; a key reads the outcome and its time, of a test and
//!   of any delivery. Every test that is sent leaves a journal event
//!   (`notification_channel_tested`): the caller, the type, the destination's host, the number
//!   of recipients and the outcome, even when its caller hung up. A caller sends
//!   [`TESTS_PER_MINUTE`] tests a minute; a key's test names [`KEY_TEST_RECIPIENTS`] recipients
//!   at most.
//! - **Destinations.** A stored secret goes only to the destination it was saved for
//!   ([`model::same_destination_as`]; for a key, who sends the message and who it is for are
//!   part of it). Every address a message goes to is judged as it resolves ([`super::address`]),
//!   by who set the destination, and the message goes to the addresses judged. Who set it
//!   changes only with it: a key that moves it or gives a secret of its own, the owner who names
//!   it. A change is judged only when it moves the destination, changes who set it or turns the
//!   channel on. Each channel is sent under its own target and label: its waits are its own, and
//!   the channels of a round are sent side by side. A destination that asks to wait
//!   (`Retry-After`) has its deliveries wait until then, and the round goes on without it. A
//!   round starts no delivery after [`ROUND_BUDGET`], counted once the integrations' names are
//!   looked up; what is left waits for the next round.
//! - **Devices.** A device that turned its notices on is a channel of the type `push`
//!   ([`Notifier::add_device`]). A message to it is encrypted for it and signed with the
//!   installation's push key. Once its push service says that the device is gone (404, 410), its
//!   channel is removed with a journal event.

mod request_devices;
pub mod request_letters;
mod request_mail;
pub(crate) use request_mail::dedicated;

use super::address::{self, Known, Network, Refusal, Scope};
use super::device::{self, DeviceInput};
use super::message::{self, Message};
use super::model::{self, ChannelType, Checked, Errors, Notice};
use super::push_key;
use super::rules::Rules;
use super::store::{self, ChannelRow, ChannelWrite, DeliveryRow, Ended, NewDelivery, NewHeld};
use crate::core::error::{AppError, AppResult};
use crate::core::journal::{Journal, event};
use crate::core::model::{Event, SINGULARR};
use crate::core::outbound::{Body, OutRequest, Outbound, OutboundError, Target};
use crate::core::runtime::{self, Cx, Done, Failed, Handler};
use crate::core::smtp::{MailError, Mailer, Security, Server};
use crate::core::store as core_store;
use crate::core::units;
use crate::engines::feeds::Sealer;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use singularr_platform::push::{CONTENT_TYPE, SigningKey};
use sqlx::PgPool;
use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use tokio::sync::broadcast::error::{RecvError, TryRecvError};
use tokio::task::JoinHandle;

/// Attempts a message gets before its delivery is failed.
pub const ATTEMPTS: i32 = 3;
/// Seconds after a failed attempt before the next: after the first, after the second.
pub const RETRY_AFTER: [i64; 2] = [30, 120];
/// Journal events one dispatch reads at a time.
const PAGE: i64 = 200;
/// Deliveries one round sends at most.
const ROUND: i64 = 50;
/// How long a round starts deliveries: a destination that answers just inside its time limit
/// holds no other channel's next round for longer.
pub const ROUND_BUDGET: Duration = Duration::from_secs(15);
/// Tests one caller sends a minute.
pub const TESTS_PER_MINUTE: usize = 6;
/// Recipients a key's test of an email names at most.
pub const KEY_TEST_RECIPIENTS: usize = 5;
/// What the owner reads of a private address a key set: both ways out.
pub const KEY_SET: &str =
    "Private address set by an API key. Allow private addresses, or leave the channel off";
/// The key of the dispatcher in the job runtime.
pub const JOB: &str = "singularr:notify-dispatch";
/// The longest the dispatcher waits without a commit.
pub const IDLE: Duration = Duration::from_secs(60);
/// How long a burst of commits is let settle before a round.
const SETTLE: Duration = Duration::from_secs(2);

/// The proxy variable the environment sets, if any (`HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY`, in
/// either case). Other calls may go through it; a notification does not, since a proxy resolves
/// the name itself and the address judged would not be the one reached.
pub fn proxy_variable() -> Option<String> {
    [
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
        "ALL_PROXY",
        "all_proxy",
    ]
    .into_iter()
    .find(|name| std::env::var(name).is_ok_and(|v| !v.trim().is_empty()))
    .map(str::to_string)
}

/// The home's own networks as `SINGULARR_HOME_NETWORKS` lists them: networks such as
/// `2001:db8:5:6::/64`, by commas or spaces.
pub fn home_networks(text: &str) -> Result<Vec<Network>, String> {
    text.split([',', ' ', '\n', '\t'])
        .filter(|part| !part.trim().is_empty())
        .map(Network::parse)
        .collect()
}

/// The key a channel's address is listed under in the way out.
fn target_key(id: i64) -> String {
    format!("channel:{id}")
}

/// The label a channel is sent under: one of its own, so a `Retry-After` of this channel
/// defers this channel only.
fn target_label(kind: ChannelType, id: i64) -> String {
    format!("notify:{}:{id}", kind.as_str())
}

/// A test's address, listed for its one message under a key of its own with waits of its own
/// (counted with its kind, `notify:<type>:test`), and taken off with its waits when it is
/// dropped, however the test ends.
struct Listed {
    out: Outbound,
    key: String,
    waits: String,
}

impl Drop for Listed {
    fn drop(&mut self) {
        self.out.targets().remove(&self.key);
        self.out.forget(&self.waits);
    }
}

/// A test's end, awaited by its caller and run to its end without one: a caller who hangs up
/// leaves the record of what was sent.
async fn to_the_end<T: Send + 'static>(
    task: JoinHandle<Result<T, ChangeError>>,
) -> Result<T, ChangeError> {
    match task.await {
        Ok(result) => result,
        Err(e) if e.is_panic() => std::panic::resume_unwind(e.into_panic()),
        Err(_) => Err(ChangeError::Db(sqlx::Error::PoolClosed)),
    }
}

fn on() -> bool {
    true
}

/// The exact completed delivery the owner saw. Preserve large identifiers as strings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReplayDelivery {
    pub delivery_id: String,
    pub channel_id: String,
    pub event_id: String,
    pub attempts: i32,
}

fn signed_webhook(channel: &ChannelRow) -> bool {
    channel.enabled
        && ChannelType::parse(&channel.kind) == Some(ChannelType::Webhook)
        && channel
            .secrets
            .get("signingSecret")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
}

/// The address of a channel as the way out lists it. Matrix takes each message under a name of
/// its own below it.
fn listed_target(kind: ChannelType, label: &str, checked: &Checked) -> Option<Target> {
    let target = Target::new(label, &model::target(kind, checked)?).ok()?;
    Some(match kind {
        ChannelType::Matrix => target.numbered(),
        _ => target,
    })
}

fn queued_notice(channel: &ChannelRow, notice: &Notice) -> Value {
    let mut value = serde_json::to_value(notice).unwrap_or(Value::Null);
    // Private queue metadata. The sender only serializes the typed notice.
    if (matches!(notice.event.as_str(), "request.updates" | model::SUMMARY)
        || channel.kind == "email")
        && let Some(map) = value.as_object_mut()
    {
        map.insert(
            "channelRevision".into(),
            json!(channel.updated_at.timestamp_micros()),
        );
    }
    if signed_webhook(channel)
        && let Some(map) = value.as_object_mut()
    {
        map.insert(
            "signedRevision".into(),
            json!(channel.updated_at.timestamp_micros()),
        );
    }
    value
}

fn still_subscribed(channel: &ChannelRow, delivery: &DeliveryRow, notice: &Notice) -> bool {
    signed_webhook(channel)
        && channel.id == delivery.channel_id
        && delivery
            .notice
            .get("signedRevision")
            .and_then(Value::as_i64)
            == Some(channel.updated_at.timestamp_micros())
        && !delivery.test
        && !notice.test
        && notice.seq.is_some_and(|seq| seq > 0)
        && notice.seq == delivery.event_id
        && notice.event == delivery.event
        && model::wants(&channel.events, &channel.kinds, notice)
}

impl ReplayDelivery {
    pub(crate) fn offered(channel: &ChannelRow, delivery: &DeliveryRow) -> Option<Self> {
        if !matches!(delivery.state.as_str(), store::SENT | store::FAILED)
            || delivery.finished_at.is_none()
            || !(1..=ATTEMPTS).contains(&delivery.attempts)
            || delivery.notice.get("manualReplay").is_some()
            || !signed_webhook(channel)
        {
            return None;
        }
        let notice = serde_json::from_value(delivery.notice.clone()).ok()?;
        if !still_subscribed(channel, delivery, &notice) {
            return None;
        }
        Some(Self {
            delivery_id: delivery.id.to_string(),
            channel_id: delivery.channel_id.to_string(),
            event_id: format!("e-{}", delivery.event_id?),
            attempts: delivery.attempts,
        })
    }
}

/// A channel to add (`POST /api/v1/notifications/channels`). It holds secrets, so it has no
/// `Debug`.
#[derive(Clone, Deserialize, utoipa::ToSchema)]
pub struct ChannelInput {
    /// `slack`, `discord`, `teams`, `matrix`, `email`, `webhook`, `ntfy`, `telegram`, `pushover`,
    /// `pushbullet`, `gotify` or `apprise`.
    #[serde(rename = "type")]
    pub kind: String,
    pub name: String,
    #[serde(default = "on")]
    pub enabled: bool,
    /// The type's fields by key, its secrets among them.
    #[serde(default)]
    #[schema(value_type = Object)]
    pub settings: Map<String, Value>,
    /// The events it is told about.
    #[serde(default)]
    pub events: Vec<String>,
    /// `movie`, `show`; none: both.
    #[serde(default)]
    pub kinds: Vec<String>,
    /// What else narrows it, and when it is told.
    #[serde(default)]
    pub rules: Rules,
}

/// A change to a channel (`PATCH /api/v1/notifications/channels/{id}`). What it leaves out
/// stays. In `settings`, a field left out stays, a secret given as empty text stays, and
/// `null` empties a field.
#[derive(Clone, Default, Deserialize, utoipa::ToSchema)]
pub struct ChannelPatch {
    pub name: Option<String>,
    pub enabled: Option<bool>,
    #[schema(value_type = Option<Object>)]
    pub settings: Option<Map<String, Value>>,
    pub events: Option<Vec<String>>,
    pub kinds: Option<Vec<String>>,
    /// All of its rules: given, they replace the ones it has.
    pub rules: Option<Rules>,
}

/// A channel to test before it is saved (`POST /api/v1/notifications/test`).
#[derive(Clone, Deserialize, utoipa::ToSchema)]
pub struct TestInput {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    #[schema(value_type = Object)]
    pub settings: Map<String, Value>,
    /// A saved channel of the same type whose secrets fill the ones left empty: a change is
    /// tested before it is saved.
    #[serde(default)]
    pub channel: Option<i64>,
}

/// How a test message went.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct TestOutcome {
    /// The destination took the message.
    pub ok: bool,
    /// Its status (HTTP), when it answered.
    pub status: Option<i32>,
    /// What it said, in its own words, or why nothing reached it.
    pub detail: String,
    /// How long it took, in milliseconds.
    pub ms: i64,
    /// The delivery that records it; none for a channel that is not saved.
    pub delivery: Option<i64>,
}

/// Why a change was not made.
#[derive(Debug)]
pub enum ChangeError {
    /// What was given makes no channel: why, by key (`name`, `settings.url`).
    Invalid(Errors),
    NotFound,
    /// The caller sent as many tests as a minute allows: the wait until the next one may go.
    Busy(Duration),
    /// The workspace is held after a restore (`core::hold`): nothing is sent until the owner
    /// resumes. The words name the backup.
    Held(String),
    Db(sqlx::Error),
}

impl From<sqlx::Error> for ChangeError {
    fn from(e: sqlx::Error) -> Self {
        ChangeError::Db(e)
    }
}

/// What the dispatcher asks the workspace's settings for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workspace {
    /// The time zone the rules' times are in, by its IANA name.
    pub zone: String,
    /// The page a message about several events opens.
    pub page: Option<String>,
}

impl Default for Workspace {
    fn default() -> Workspace {
        Workspace {
            zone: "UTC".to_string(),
            page: None,
        }
    }
}

/// Turns journal events into notices: the event as the journal route gives it, its title
/// card, its facts, the link to its title. The layers above have the words and the cards;
/// the dispatcher is handed one.
#[async_trait]
pub trait Describe: Send + Sync {
    /// One notice for each event, in order. Each comes with the notification event it is.
    async fn describe(&self, events: &[(Event, &'static str)]) -> Result<Vec<Notice>, String>;

    /// The workspace's own clock and page.
    fn workspace(&self) -> Workspace {
        Workspace::default()
    }
}

/// One attempt to send a message.
#[derive(Debug, Clone, PartialEq)]
struct Attempt {
    ok: bool,
    status: Option<i32>,
    detail: String,
    ms: i64,
    /// Nothing was sent: the destination's address is refused.
    refused: bool,
}

impl Attempt {
    fn failed(why: &str) -> Attempt {
        Attempt {
            ok: false,
            status: None,
            detail: why.to_string(),
            ms: 0,
            refused: false,
        }
    }

    /// Refused before anything went: the owner reads a private address a key set as such.
    fn refused(why: &Unjudged) -> Attempt {
        Attempt {
            refused: matches!(why, Unjudged::Refused(_)),
            ..Attempt::failed(why.owner_words())
        }
    }
}

/// A channel's settings and secrets, as checked when they were saved.
pub fn checked_of(row: &ChannelRow) -> Checked {
    Checked {
        settings: row.settings.clone(),
        secrets: row.secrets.clone(),
    }
}

/// The mail server of an email channel.
fn mail_server(checked: &Checked) -> Option<Server> {
    Some(Server {
        host: checked.text("host")?.to_string(),
        port: u16::try_from(checked.int("port")?).ok()?,
        security: Security::parse(checked.text("security").unwrap_or("starttls"))?,
        user: checked.text("user").map(str::to_string),
        password: checked.text("password").map(str::to_string),
        addrs: Vec::new(),
    })
}

/// An IP literal's address (`[::1]` too), else `None` for a name.
fn host_ip(host: &str) -> Option<IpAddr> {
    host.trim_start_matches('[')
        .trim_end_matches(']')
        .parse()
        .ok()
}

/// The host and port an address names.
fn host_port(url: &str) -> Option<(String, u16)> {
    let url = Url::parse(url).ok()?;
    Some((url.host_str()?.to_string(), url.port_or_known_default()?))
}

/// The host and port a channel of `kind` sends to: its address's, or its mail server's.
fn endpoint(kind: ChannelType, checked: &Checked) -> Option<(String, u16)> {
    match kind {
        ChannelType::Email => Some((
            checked.text("host")?.to_string(),
            u16::try_from(checked.int("port")?).ok()?,
        )),
        _ => host_port(&model::target(kind, checked)?),
    }
}

/// Why a destination's addresses were not had.
enum Unjudged {
    /// An address it resolves to is refused.
    Refused(Refusal),
    /// Its name resolves to no address, in the resolver's words.
    NotFound(String),
}

impl Unjudged {
    fn words(&self) -> &str {
        match self {
            Unjudged::Refused(why) => why.words(),
            Unjudged::NotFound(words) => words,
        }
    }

    /// The words the owner reads: a private address is refused only where a key set it.
    fn owner_words(&self) -> &str {
        match self {
            Unjudged::Refused(Refusal::Private) => KEY_SET,
            other => other.words(),
        }
    }
}

/// What a caller reads of a test: the owner the destination's words, a key the outcome and its
/// time.
fn outcome_for(by: &str, attempt: Attempt, delivery: Option<i64>) -> TestOutcome {
    let words = Scope::of(by) == Scope::Owner;
    TestOutcome {
        ok: attempt.ok,
        status: attempt.status.filter(|_| words),
        detail: if words { attempt.detail } else { String::new() },
        ms: attempt.ms,
        delivery,
    }
}

/// Why a device's address and keys are taken from no form.
const FROM_ITSELF: &str = "A device is turned on from its own browser";

/// A channel a form adds or tests: a device adds itself ([`Notifier::add_device`]).
fn from_a_form(kind: &str) -> Result<(), ChangeError> {
    if ChannelType::parse(kind).is_some_and(ChannelType::is_device) {
        return Err(ChangeError::Invalid(Errors::from([(
            "type".to_string(),
            FROM_ITSELF.to_string(),
        )])));
    }
    Ok(())
}

/// The field that holds the address of an HTTP channel, for an error about it.
fn address_field(kind: ChannelType) -> &'static str {
    match kind {
        ChannelType::Ntfy | ChannelType::Gotify | ChannelType::Matrix => "settings.server",
        ChannelType::Telegram | ChannelType::Pushover | ChannelType::Pushbullet => "settings.token",
        ChannelType::Email => "settings.host",
        ChannelType::Push => "endpoint",
        _ => "settings.url",
    }
}

/// What a journal event about a channel says: never a secret, only which secret changed.
fn channel_body(row: &ChannelRow, changed: &[String]) -> Value {
    json!({
        "channel_id": row.id,
        "name": row.name,
        "type": row.kind,
        "enabled": row.enabled,
        "events": row.events,
        "kinds": row.kinds,
        "changed": changed,
    })
}

/// What a change changed, by name: `name`, `enabled`, `events`, `kinds`, `rules`, `settings.<field>`,
/// `secret.<field>` (a secret's name, never its value).
fn changes(old: &ChannelRow, new: &ChannelRow) -> Vec<String> {
    let mut out = Vec::new();
    if old.name != new.name {
        out.push("name".to_string());
    }
    if old.enabled != new.enabled {
        out.push("enabled".to_string());
    }
    if old.events != new.events {
        out.push("events".to_string());
    }
    if old.kinds != new.kinds {
        out.push("kinds".to_string());
    }
    if old.rules != new.rules {
        out.push("rules".to_string());
    }
    changed_keys("settings", &old.settings, &new.settings, &mut out);
    changed_keys("secret", &old.secrets, &new.secrets, &mut out);
    out
}

/// The keys whose values differ between two maps, as `<prefix>.<key>`.
fn changed_keys(
    prefix: &str,
    a: &Map<String, Value>,
    b: &Map<String, Value>,
    out: &mut Vec<String>,
) {
    let mut names: Vec<&String> = a.keys().chain(b.keys()).collect();
    names.sort();
    names.dedup();
    for key in names {
        if a.get(key) != b.get(key) {
            out.push(format!("{prefix}.{key}"));
        }
    }
}

/// Whether a change or a test that leaves the destination where it is makes it its caller's:
/// the owner's that names it, a key's that gives a secret of its own.
fn takes(scope: Scope, kind: ChannelType, sent: Option<&Map<String, Value>>) -> bool {
    match scope {
        Scope::Owner => model::names_destination(kind, sent),
        Scope::Key => model::gives_secret(kind, sent),
    }
}

/// The value of a check, or its error under `key`.
fn keep<T>(errors: &mut Errors, key: &str, checked: Result<T, String>) -> Option<T> {
    match checked {
        Ok(value) => Some(value),
        Err(why) => {
            errors.insert(key.to_string(), why);
            None
        }
    }
}

/// A channel that passed its checks.
struct Valid {
    kind: ChannelType,
    name: String,
    checked: Checked,
    events: Vec<String>,
    kinds: Vec<String>,
    rules: Rules,
}

/// What a channel is checked with, and who asks.
struct Asked<'a> {
    scope: Scope,
    kind: &'a str,
    name: &'a str,
    settings: Option<&'a Map<String, Value>>,
    stored: Option<&'a Checked>,
    events: &'a [String],
    kinds: &'a [String],
    rules: &'a Rules,
}

/// Each caller's tests of the last minute, by the caller's actor. Every clone shares them.
type TestsSent = Arc<Mutex<HashMap<String, VecDeque<Instant>>>>;

/// Channels, their dispatch and their messages. Every clone shares the way out, and with it
/// the channels' addresses.
#[derive(Clone)]
pub struct Notifier {
    pool: PgPool,
    journal: Journal,
    out: Outbound,
    mail: Arc<dyn Mailer>,
    /// Where the workspace listens: no channel sends there.
    listen: SocketAddr,
    /// The home's own networks beyond the private ranges (`SINGULARR_HOME_NETWORKS`).
    home: Vec<Network>,
    /// How many tests a minute a caller may send, and each caller's of the last minute; none: no
    /// limit.
    tests: Option<(usize, TestsSent)>,
    /// The proxy variable set in the environment: notifications do not go through it.
    proxy: Option<String>,
    /// What the push signing key is sealed with. None: no device can be turned on or sent to.
    sealer: Option<Sealer>,
}

/// How a change to a device ended: its channel, and whether it is a new one.
pub type DeviceAdded = (ChannelRow, bool);

impl Notifier {
    pub fn new(pool: PgPool, journal: Journal, out: Outbound, mail: Arc<dyn Mailer>) -> Notifier {
        Notifier {
            pool,
            journal,
            out,
            mail,
            listen: SocketAddr::from(([0, 0, 0, 0], 3000)),
            home: Vec::new(),
            tests: None,
            proxy: None,
            sealer: None,
        }
    }

    /// The key that seals the installation's push signing key.
    pub fn sealing(mut self, sealer: Sealer) -> Notifier {
        self.sealer = Some(sealer);
        self
    }

    /// The installation's push signing key, made when it is first asked for.
    async fn push_key(&self) -> AppResult<SigningKey> {
        let Some(sealer) = &self.sealer else {
            return Err(AppError::Internal("Push is not set up.".into()));
        };
        push_key::signing_key(&self.pool, sealer).await
    }

    /// What a browser subscribes a device with (`applicationServerKey`).
    pub async fn push_public_key(&self) -> AppResult<String> {
        Ok(self.push_key().await?.public())
    }

    /// The workspace's listening address (`SINGULARR_LISTEN`); `0.0.0.0:3000` until it is set.
    pub fn listening(mut self, addr: SocketAddr) -> Notifier {
        self.listen = addr;
        self
    }

    /// The tests one caller may send a minute ([`TESTS_PER_MINUTE`] in the server).
    pub fn test_limit(mut self, per_minute: usize) -> Notifier {
        self.tests = Some((per_minute, Arc::default()));
        self
    }

    /// The home's own networks, counted as the installation's own (`SINGULARR_HOME_NETWORKS`).
    pub fn home_networks(mut self, networks: Vec<Network>) -> Notifier {
        self.home = networks;
        self
    }

    /// The proxy variable the environment sets (`HTTP_PROXY`): a delivery that cannot connect
    /// says that notifications do not go through it.
    pub fn proxy_set(mut self, variable: Option<String>) -> Notifier {
        self.proxy = variable;
        self
    }

    /// Count a test of `by`'s, or say how long until the next may go.
    fn admit_test(&self, by: &str) -> Result<(), ChangeError> {
        let Some((per_minute, sent)) = &self.tests else {
            return Ok(());
        };
        let minute = Duration::from_secs(60);
        let now = Instant::now();
        let mut sent = sent.lock().unwrap_or_else(PoisonError::into_inner);
        sent.retain(|_, times| {
            times.retain(|at| now.duration_since(*at) < minute);
            !times.is_empty()
        });
        let times = sent.entry(by.to_string()).or_default();
        if times.len() >= *per_minute {
            let first = times.front().copied().unwrap_or(now);
            return Err(ChangeError::Busy(
                minute.saturating_sub(now.duration_since(first)),
            ));
        }
        times.push_back(now);
        Ok(())
    }

    /// What the judgment of an address knows: where the workspace listens, and its
    /// integrations, each name resolved now (an address of a metadata provider or of
    /// Singularr's own outside services is none of them).
    async fn known(&self) -> Known {
        let mut known = Known {
            listen: Some(self.listen),
            home: self.home.clone(),
            ..Known::default()
        };
        let hosts: Vec<(String, u16)> = self
            .out
            .allowlist()
            .hosts()
            .filter(|(_, rule)| {
                !rule.label.contains(':')
                    && !matches!(rule.label.as_str(), "tmdb" | "tvdb" | "tvmaze")
            })
            .filter_map(|(key, _)| host_port(key))
            .collect();
        for (host, port) in hosts {
            match host_ip(&host) {
                Some(ip) => known.integrations.push(SocketAddr::new(ip, port)),
                None => {
                    known.integration_names.push((address::bare(&host), port));
                    if let Ok(found) = self.out.resolve(&host, port).await {
                        known
                            .integrations
                            .extend(found.into_iter().filter(|a| !address::public(a.ip())));
                    }
                }
            }
        }
        known
    }

    /// The addresses a destination goes to: its host's, each one judged as `scope` may set it.
    async fn addresses(
        &self,
        host: &str,
        port: u16,
        scope: Scope,
        known: &Known,
    ) -> Result<Vec<SocketAddr>, Unjudged> {
        let addrs = match host_ip(host) {
            Some(ip) => vec![SocketAddr::new(ip, port)],
            None => self
                .out
                .resolve(host, port)
                .await
                .map_err(Unjudged::NotFound)?,
        };
        address::judge(host, &addrs, scope, known).map_err(Unjudged::Refused)?;
        Ok(addrs)
    }

    /// What a send that failed says; when it could not connect and the environment sets a
    /// proxy, that notifications do not go through it.
    fn failure_words(&self, e: &OutboundError) -> String {
        let words = e.to_string();
        match &self.proxy {
            Some(variable) if matches!(e, OutboundError::Transport { .. }) && !e.timed_out() => {
                format!("{words}. Notifications do not go through the proxy ({variable})")
            }
            _ => words,
        }
    }

    /// Judge where a channel sends as `scope` may set it: a refused address is its field's
    /// error, in the words of `by`'s. A name that does not resolve now is judged when a message
    /// goes.
    async fn judge_destination(
        &self,
        kind: ChannelType,
        checked: &Checked,
        scope: Scope,
        by: &str,
    ) -> Result<(), Errors> {
        let Some((host, port)) = endpoint(kind, checked) else {
            return Ok(());
        };
        let known = self.known().await;
        match self.addresses(&host, port, scope, &known).await {
            Err(why @ Unjudged::Refused(_)) => {
                let words = if Scope::of(by) == Scope::Owner {
                    why.owner_words()
                } else {
                    why.words()
                };
                Err(Errors::from([(
                    address_field(kind).to_string(),
                    words.to_string(),
                )]))
            }
            _ => Ok(()),
        }
    }

    /// The journal's record of a test that was sent: who asked, the type, the destination's
    /// host (no path, no query, no secret) and the outcome.
    async fn record_test(
        &self,
        channel: Option<i64>,
        name: &str,
        kind: ChannelType,
        checked: &Checked,
        attempt: &Attempt,
        by: &str,
    ) -> Result<(), sqlx::Error> {
        let host = endpoint(kind, checked)
            .map(|(host, _)| host)
            .unwrap_or_default();
        // How many an email went to, never who.
        let recipients = (kind == ChannelType::Email).then(|| checked.list("to").len());
        let mut tx = self.journal.begin(&self.pool).await?;
        tx.append_one(event(
            "notification_channel_tested",
            "notification_channel",
            channel.map_or_else(|| model::TEST.to_string(), |id| id.to_string()),
            by,
            json!({
                "channel_id": channel,
                "name": name,
                "type": kind.as_str(),
                "host": host,
                "recipients": recipients,
                "outcome": if attempt.ok { "sent" } else { "failed" },
            }),
        ))
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Register channel destinations on startup. The dispatcher recovers expired sends.
    pub async fn load(&self) -> Result<usize, sqlx::Error> {
        let channels = store::channels(&self.pool).await?;
        for c in &channels {
            if let Some(kind) = ChannelType::parse(&c.kind) {
                self.list(c.id, kind, &checked_of(c));
            }
        }
        Ok(channels.len())
    }

    /// List a channel's address in the way out, or take it off when it has none.
    fn list(&self, id: i64, kind: ChannelType, checked: &Checked) {
        let key = target_key(id);
        match listed_target(kind, &target_label(kind, id), checked) {
            Some(t) => self.out.targets().put(&key, t),
            None => self.out.targets().remove(&key),
        }
    }

    /// Check a channel. An address that is an integration's is refused: a channel never gets
    /// more than its one address, and an integration's host is judged by its own rule.
    fn check(&self, asked: Asked<'_>) -> Result<Valid, Errors> {
        let mut errors = Errors::new();
        let name = keep(&mut errors, "name", model::check_name(asked.name));
        let events = keep(&mut errors, "events", model::check_events(asked.events));
        let kinds = keep(&mut errors, "kinds", model::check_kinds(asked.kinds));
        let rules = match asked.rules.check() {
            Ok(rules) => Some(rules),
            Err(e) => {
                errors.extend(e);
                None
            }
        };
        let Some(kind) = ChannelType::parse(asked.kind) else {
            errors.insert("type".to_string(), "Not a type of channel".to_string());
            return Err(errors);
        };
        if kind.is_device() && asked.settings.is_some_and(|s| !s.is_empty()) {
            errors.insert("settings".to_string(), FROM_ITSELF.to_string());
        }
        let checked =
            match model::check_settings_as(kind, asked.settings, asked.stored, asked.scope) {
                Ok(checked) => Some(checked),
                Err(e) => {
                    errors.extend(e);
                    None
                }
            };
        if let Some(url) = checked.as_ref().and_then(|c| model::target(kind, c))
            && self.out.listed(&url).is_some()
        {
            errors.insert(
                address_field(kind).to_string(),
                "An integration's address".to_string(),
            );
        }
        match (name, events, kinds, rules, checked) {
            (Some(name), Some(events), Some(kinds), Some(rules), Some(checked))
                if errors.is_empty() =>
            {
                Ok(Valid {
                    kind,
                    name,
                    checked,
                    events,
                    kinds,
                    rules,
                })
            }
            _ => Err(errors),
        }
    }

    pub async fn channels(&self) -> Result<Vec<ChannelRow>, sqlx::Error> {
        store::channels(&self.pool).await
    }

    pub async fn channel(&self, id: i64) -> Result<Option<ChannelRow>, sqlx::Error> {
        store::channel(&self.pool, id).await
    }

    /// Each channel's newest delivery that ended, by channel.
    pub async fn last_ended(&self) -> Result<HashMap<i64, DeliveryRow>, sqlx::Error> {
        Ok(store::last_ended(&self.pool)
            .await?
            .into_iter()
            .map(|d| (d.channel_id, d))
            .collect())
    }

    /// Deliveries, newest first: of one channel or of all, older than `before`.
    pub async fn deliveries(
        &self,
        channel: Option<i64>,
        before: Option<i64>,
        limit: i64,
    ) -> Result<Vec<DeliveryRow>, sqlx::Error> {
        store::deliveries(&self.pool, channel, before, limit).await
    }

    /// Queue at most one manual attempt for the original signed subscription.
    /// An old confirmation loses to a newer attempt, a change or a second click.
    pub async fn replay(
        &self,
        id: i64,
        expected: &ReplayDelivery,
        by: &str,
    ) -> Result<bool, ChangeError> {
        if Scope::of(by) != Scope::Owner {
            return Ok(false);
        }
        self.not_held().await?;
        let mut tx = self.journal.begin(&self.pool).await?;
        let Some((channel, delivery)) = store::for_replay(tx.conn(), id).await? else {
            return Ok(false);
        };
        if ReplayDelivery::offered(&channel, &delivery).as_ref() != Some(expected)
            || !store::requeue(tx.conn(), id, delivery.attempts).await?
        {
            return Ok(false);
        }
        tx.append_one(event(
            "notification_delivery_requeued",
            "notification_channel",
            channel.id,
            by,
            json!({
                "name": channel.name,
                "delivery_id": expected.delivery_id,
                "event_id": expected.event_id,
                "previous_attempts": delivery.attempts,
                "previous_state": delivery.state,
            }),
        ))
        .await?;
        tx.commit().await?;
        Ok(true)
    }

    /// Turn a device's notices on: a channel of its own, told about what happens from now on. A
    /// device that is on already keeps its name, its events and its log, and takes the keys its
    /// browser gives now.
    pub async fn add_device(
        &self,
        input: &DeviceInput,
        by: &str,
    ) -> Result<DeviceAdded, ChangeError> {
        let v = device::check(input).map_err(ChangeError::Invalid)?;
        self.judge_destination(ChannelType::Push, &v.checked, Scope::of(by), by)
            .await
            .map_err(ChangeError::Invalid)?;
        let mut tx = self.journal.begin(&self.pool).await?;
        store::lock_devices(tx.conn()).await?;
        let known = store::device(tx.conn(), &v.mark).await?;
        let kinds = known.as_ref().map(|k| k.kinds.clone()).unwrap_or_default();
        let rules = known.as_ref().map(|k| k.rules.clone()).unwrap_or_default();
        let write = ChannelWrite {
            kind: ChannelType::Push.as_str(),
            name: known.as_ref().map_or(&v.name, |k| &k.name),
            enabled: true,
            settings: &v.checked.settings,
            secrets: &v.checked.secrets,
            events: known.as_ref().map_or(&v.events, |k| &k.events),
            kinds: &kinds,
            rules: &rules,
            by,
            destination_by: by,
        };
        let row = match &known {
            Some(k) => store::update_channel(tx.conn(), k.id, &write)
                .await?
                .ok_or(ChangeError::NotFound)?,
            None => store::insert_channel(tx.conn(), &write).await?,
        };
        let changed = known.as_ref().map(|k| changes(k, &row));
        let mut last_event = row.last_event;
        if changed.as_ref().is_none_or(|c| !c.is_empty()) {
            let e = tx
                .append_one(event(
                    if known.is_some() {
                        "notification_channel_changed"
                    } else {
                        "notification_channel_added"
                    },
                    "notification_channel",
                    row.id,
                    by,
                    channel_body(&row, changed.as_deref().unwrap_or_default()),
                ))
                .await?;
            if known.as_ref().is_none_or(|k| !k.enabled) {
                store::start_at(tx.conn(), row.id, e.id).await?;
                last_event = e.id;
            }
        }
        tx.commit().await?;
        self.list(row.id, ChannelType::Push, &v.checked);
        Ok((ChannelRow { last_event, ..row }, known.is_none()))
    }

    /// Its push service says a device is gone: its channel is removed. Nothing is said when it
    /// was removed meanwhile.
    async fn forget_device(&self, id: i64) -> Result<(), sqlx::Error> {
        let mut tx = self.journal.begin(&self.pool).await?;
        let Some(row) = store::delete_channel(tx.conn(), id).await? else {
            return Ok(());
        };
        let mut body = channel_body(&row, &[]);
        body["gone"] = json!(true);
        tx.append_one(event(
            "notification_channel_removed",
            "notification_channel",
            id,
            SINGULARR,
            body,
        ))
        .await?;
        tx.commit().await?;
        self.out.targets().remove(&target_key(id));
        Ok(())
    }

    /// Add a channel. It is told about what happens from now on.
    pub async fn create(&self, input: &ChannelInput, by: &str) -> Result<ChannelRow, ChangeError> {
        from_a_form(&input.kind)?;
        let v = self
            .check(Asked {
                scope: Scope::of(by),
                kind: &input.kind,
                name: &input.name,
                settings: Some(&input.settings),
                stored: None,
                events: &input.events,
                kinds: &input.kinds,
                rules: &input.rules,
            })
            .map_err(ChangeError::Invalid)?;
        self.judge_destination(v.kind, &v.checked, Scope::of(by), by)
            .await
            .map_err(ChangeError::Invalid)?;
        let mut tx = self.journal.begin(&self.pool).await?;
        let row = store::insert_channel(
            tx.conn(),
            &ChannelWrite {
                kind: v.kind.as_str(),
                name: &v.name,
                enabled: input.enabled,
                settings: &v.checked.settings,
                secrets: &v.checked.secrets,
                events: &v.events,
                kinds: &v.kinds,
                rules: &v.rules,
                by,
                destination_by: by,
            },
        )
        .await?;
        let added = tx
            .append_one(event(
                "notification_channel_added",
                "notification_channel",
                row.id,
                by,
                channel_body(&row, &[]),
            ))
            .await?;
        store::start_at(tx.conn(), row.id, added.id).await?;
        tx.commit().await?;
        self.list(row.id, v.kind, &v.checked);
        Ok(ChannelRow {
            last_event: added.id,
            ..row
        })
    }

    /// Change a channel. Disabled, what waits for it is dropped; enabled again, it is told
    /// about what happens from then on. A destination that moves (as the changer sees it)
    /// needs every stored secret again. Who set the destination changes with it alone: a key
    /// that moves it or gives a secret of its own, the owner who names it. A toggle, a name,
    /// events and kinds keep it. A change that moves the destination, changes who set it or
    /// turns the channel on is judged as whoever then set it may set it. Any other is never
    /// refused for its address: every send is judged anyway, and a refused one fails at once.
    pub async fn change(
        &self,
        id: i64,
        patch: &ChannelPatch,
        by: &str,
    ) -> Result<ChannelRow, ChangeError> {
        let old = store::channel(&self.pool, id)
            .await?
            .ok_or(ChangeError::NotFound)?;
        let stored = checked_of(&old);
        let scope = Scope::of(by);
        // A key reads the rules without the people: what it writes back leaves them as they are.
        let rules = match &patch.rules {
            Some(given) if scope == Scope::Key && given.people.is_empty() => Rules {
                people: old.rules.people.clone(),
                ..given.clone()
            },
            Some(given) => given.clone(),
            None => old.rules.clone(),
        };
        let v = self
            .check(Asked {
                scope,
                kind: &old.kind,
                name: patch.name.as_deref().unwrap_or(&old.name),
                settings: patch.settings.as_ref(),
                stored: Some(&stored),
                events: patch.events.as_deref().unwrap_or(&old.events),
                kinds: patch.kinds.as_deref().unwrap_or(&old.kinds),
                rules: &rules,
            })
            .map_err(ChangeError::Invalid)?;
        let moved = !model::same_destination_as(v.kind, &v.checked, &stored, scope);
        let destination_by = if moved || takes(scope, v.kind, patch.settings.as_ref()) {
            by
        } else {
            old.destination_by.as_str()
        };
        let enabled = patch.enabled.unwrap_or(old.enabled);
        // Judged only when the change moves the destination, changes who set it or turns the
        // channel on: a channel whose name now resolves where its setter may not send is still
        // turned off, renamed or subscribed, and every send is judged anyway.
        if moved || destination_by != old.destination_by || (enabled && !old.enabled) {
            self.judge_destination(v.kind, &v.checked, Scope::of(destination_by), by)
                .await
                .map_err(ChangeError::Invalid)?;
        }
        let mut tx = self.journal.begin(&self.pool).await?;
        let row = store::update_channel(
            tx.conn(),
            id,
            &ChannelWrite {
                kind: v.kind.as_str(),
                name: &v.name,
                enabled,
                settings: &v.checked.settings,
                secrets: &v.checked.secrets,
                events: &v.events,
                kinds: &v.kinds,
                rules: &v.rules,
                by,
                destination_by,
            },
        )
        .await?
        .ok_or(ChangeError::NotFound)?;
        let changed = changes(&old, &row);
        let mut last_event = row.last_event;
        if !changed.is_empty() {
            let e = tx
                .append_one(event(
                    "notification_channel_changed",
                    "notification_channel",
                    id,
                    by,
                    channel_body(&row, &changed),
                ))
                .await?;
            if enabled && !old.enabled {
                store::start_at(tx.conn(), id, e.id).await?;
                last_event = e.id;
            }
        }
        if !enabled || (row.kind == "email" && row.events.is_empty()) {
            store::drop_waiting(tx.conn(), id).await?;
        } else if row.rules != old.rules {
            store::rejudge(tx.conn(), id).await?;
        }
        tx.commit().await?;
        self.list(id, v.kind, &v.checked);
        Ok(ChannelRow { last_event, ..row })
    }

    /// Remove a channel and what was sent to it.
    pub async fn remove(&self, id: i64, by: &str) -> Result<ChannelRow, ChangeError> {
        let mut tx = self.journal.begin(&self.pool).await?;
        let row = store::delete_channel(tx.conn(), id)
            .await?
            .ok_or(ChangeError::NotFound)?;
        tx.append_one(event(
            "notification_channel_removed",
            "notification_channel",
            id,
            by,
            channel_body(&row, &[]),
        ))
        .await?;
        tx.commit().await?;
        self.out.targets().remove(&target_key(id));
        Ok(row)
    }

    /// Send one message to one channel now, under the target listed at `target` (with its own
    /// label), to the addresses its destination is judged at as `scope` may set it.
    #[allow(clippy::too_many_arguments)]
    async fn deliver(
        &self,
        kind: ChannelType,
        checked: &Checked,
        notice: &Notice,
        delivery: Option<i64>,
        scope: Scope,
        known: &Known,
        target: &str,
    ) -> Attempt {
        let started = Instant::now();
        let mut redact = checked.secret_values();
        let message = message::compose(kind, checked, notice, delivery);
        let named = matches!(message, Ok(Message::Put { .. }));
        let mut attempt = match message {
            Err(why) => Attempt::failed(&why),
            Ok(
                Message::Post {
                    url,
                    mut headers,
                    body,
                }
                | Message::Put {
                    url,
                    mut headers,
                    body,
                },
            ) => match host_port(&url) {
                None => Attempt::failed("Not an http or https address"),
                Some((host, port)) => match self.addresses(&host, port, scope, known).await {
                    Err(why) => Attempt::refused(&why),
                    Ok(addrs) => {
                        let body = body.to_string();
                        if kind == ChannelType::Webhook
                            && let Some(secret) = checked.text("signingSecret")
                        {
                            let id = match delivery {
                                Some(id) => id.to_string(),
                                None => {
                                    let id = format!("test-{}", uuid::Uuid::new_v4().simple());
                                    headers.push(("Singularr-Delivery".into(), id.clone()));
                                    id
                                }
                            };
                            let at = Utc::now().timestamp();
                            let signature =
                                message::webhook_signature(secret, &id, at, body.as_bytes());
                            // A destination may echo its received headers in an error body.
                            redact.push(signature.trim_start_matches("v1=").to_string());
                            headers.push(("Singularr-Timestamp".into(), at.to_string()));
                            headers.push(("Singularr-Signature".into(), signature));
                        }
                        let mut req = if named {
                            OutRequest::put(url, Body::Json(body))
                        } else {
                            OutRequest::post(url, Body::Json(body))
                        };
                        for (name, value) in headers {
                            req = req.header(&name, value);
                        }
                        match self.out.send_pinned(req, &addrs, target).await {
                            Ok(res) => Attempt {
                                ok: res.ok(),
                                status: Some(i32::from(res.status)),
                                detail: message::redacted_answer_words(&res.body, &redact),
                                ms: 0,
                                refused: false,
                            },
                            Err(e) => Attempt::failed(&self.failure_words(&e)),
                        }
                    }
                },
            },
            Ok(Message::Push(notice)) => {
                self.push(&notice, scope, known, target, &mut redact).await
            }
            Ok(Message::Mail(mail)) => match mail_server(checked) {
                None => Attempt::failed("The channel has no mail server"),
                Some(mut server) => match self
                    .addresses(&server.host, server.port, scope, known)
                    .await
                {
                    Err(why) => Attempt::refused(&why),
                    Ok(addrs) => {
                        server.addrs = addrs;
                        match self.mail.send(&server, &mail).await {
                            Ok(words) => Attempt {
                                ok: true,
                                status: None,
                                detail: words,
                                ms: 0,
                                refused: false,
                            },
                            Err(MailError::Refused(words)) => Attempt::failed(&words),
                            Err(e) => Attempt::failed(&e.to_string()),
                        }
                    }
                },
            },
        };
        attempt.detail = message::scrub(&attempt.detail, &redact);
        attempt.ms = i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX);
        attempt
    }

    /// Encrypt a notice for its device, sign it, and send it to the device's push service.
    async fn push(
        &self,
        notice: &device::Notice,
        scope: Scope,
        known: &Known,
        target: &str,
        redact: &mut Vec<String>,
    ) -> Attempt {
        let key = match self.push_key().await {
            Ok(key) => key,
            Err(e) => return Attempt::failed(&e.to_string()),
        };
        let message = match notice.device.message(
            &key,
            &notice.shown,
            notice.urgent,
            device::KEPT_SECS,
            notice.contact.as_deref(),
            Utc::now().timestamp() + device::TOKEN_SECS,
        ) {
            Ok(message) => message,
            Err(e) => return Attempt::failed(&e.to_string()),
        };
        let Some((host, port)) = host_port(&message.endpoint) else {
            return Attempt::failed("Not an http or https address");
        };
        let addrs = match self.addresses(&host, port, scope, known).await {
            Ok(addrs) => addrs,
            Err(why) => return Attempt::refused(&why),
        };
        let body = Body::Bytes {
            content_type: CONTENT_TYPE,
            bytes: message.body,
        };
        let mut req = OutRequest::post(message.endpoint, body);
        for (name, value) in message.headers {
            // A push service may echo the header it refuses.
            if name == "authorization" {
                redact.push(value.clone());
            }
            req = req.header(name, value);
        }
        match self.out.send_pinned(req, &addrs, target).await {
            Ok(res) => Attempt {
                ok: res.ok(),
                status: Some(i32::from(res.status)),
                detail: match res.status {
                    404 | 410 => "Notifications were turned off on the device".to_string(),
                    _ => message::redacted_answer_words(&res.body, redact),
                },
                ms: 0,
                refused: false,
            },
            Err(e) => Attempt::failed(&self.failure_words(&e)),
        }
    }

    /// Send a test message to a saved channel now, and record it with its deliveries and in the
    /// journal, to the end whether its caller waits or not. The destination is judged as
    /// whoever set it may set it; `by` reads the answer as its scope allows.
    pub async fn test_saved(&self, id: i64, by: &str) -> Result<TestOutcome, ChangeError> {
        self.not_held().await?;
        self.admit_test(by)?;
        let me = self.clone();
        let by = by.to_string();
        to_the_end(tokio::spawn(
            async move { me.send_saved_test(id, &by).await },
        ))
        .await
    }

    /// A test is a send at once: refused while the workspace is held after a restore.
    async fn not_held(&self) -> Result<(), ChangeError> {
        match crate::core::hold::held(&self.pool).await? {
            Some(hold) => Err(ChangeError::Held(hold.refusal())),
            None => Ok(()),
        }
    }

    async fn send_saved_test(&self, id: i64, by: &str) -> Result<TestOutcome, ChangeError> {
        let row = store::channel(&self.pool, id)
            .await?
            .ok_or(ChangeError::NotFound)?;
        let Some(kind) = ChannelType::parse(&row.kind) else {
            return Err(ChangeError::Invalid(Errors::from([(
                "type".to_string(),
                "Not a type of channel".to_string(),
            )])));
        };
        let checked = checked_of(&row);
        let now = Utc::now();
        let notice = model::test_notice(&row.name, kind, now);
        let json = serde_json::to_value(&notice).unwrap_or(Value::Null);
        let delivery = store::insert_attempt(&self.pool, id, model::TEST, &json, now).await?;
        self.list(id, kind, &checked);
        let known = self.known().await;
        let scope = Scope::of(&row.destination_by);
        let attempt = self
            .deliver(
                kind,
                &checked,
                &notice,
                Some(delivery),
                scope,
                &known,
                &target_key(id),
            )
            .await;
        let recorded = store::finish(
            &self.pool,
            delivery,
            1,
            &Ended {
                state: if attempt.ok {
                    store::SENT
                } else {
                    store::FAILED
                },
                next_at: None,
                at: Utc::now(),
                status: attempt.status,
                detail: Some(attempt.detail.clone()).filter(|d| !d.is_empty()),
            },
        )
        .await?;
        let attempt = if recorded {
            attempt
        } else {
            Attempt {
                ok: false,
                status: None,
                detail: "This test attempt ended before the reply arrived. Check delivery history."
                    .into(),
                ms: attempt.ms,
                refused: false,
            }
        };
        self.record_test(Some(id), &row.name, kind, &checked, &attempt, by)
            .await?;
        // A device that is gone goes with its log.
        let gone = device::gone(kind, attempt.status);
        if gone {
            self.forget_device(id).await?;
        }
        Ok(outcome_for(by, attempt, (!gone).then_some(delivery)))
    }

    /// Send a test message to a channel that is not saved: its address is listed for this
    /// one message, with waits of its own, and taken off again. A saved channel named with it
    /// fills the secrets left empty while its destination stays (as `by` sees it); its
    /// destination is then judged as whoever set it may set it, unless `by` takes it (the owner
    /// who names it, a key that gives a secret of its own). A new one is judged as `by` may set
    /// it. A refused address sends nothing. The test runs to its end whether its caller waits.
    pub async fn test_unsaved(
        &self,
        input: &TestInput,
        by: &str,
    ) -> Result<TestOutcome, ChangeError> {
        self.not_held().await?;
        let me = self.clone();
        let input = input.clone();
        let by = by.to_string();
        to_the_end(tokio::spawn(async move {
            me.send_unsaved_test(&input, &by).await
        }))
        .await
    }

    async fn send_unsaved_test(
        &self,
        input: &TestInput,
        by: &str,
    ) -> Result<TestOutcome, ChangeError> {
        from_a_form(&input.kind)?;
        let Some(kind) = ChannelType::parse(&input.kind) else {
            return Err(ChangeError::Invalid(Errors::from([(
                "type".to_string(),
                "Not a type of channel".to_string(),
            )])));
        };
        let saved = match input.channel {
            Some(id) => Some(
                store::channel(&self.pool, id)
                    .await?
                    .ok_or(ChangeError::NotFound)?,
            ),
            None => None,
        };
        let saved = saved.filter(|row| row.kind == kind.as_str());
        let stored = saved.as_ref().map(checked_of);
        let name = input
            .name
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .unwrap_or(kind.label())
            .to_string();
        let scope = Scope::of(by);
        let no_events: [String; 0] = [];
        let v = self
            .check(Asked {
                scope,
                kind: kind.as_str(),
                name: &name,
                settings: Some(&input.settings),
                stored: stored.as_ref(),
                events: &no_events,
                kinds: &no_events,
                rules: &Rules::default(),
            })
            .map_err(ChangeError::Invalid)?;
        if scope == Scope::Key
            && kind == ChannelType::Email
            && v.checked.list("to").len() > KEY_TEST_RECIPIENTS
        {
            return Err(ChangeError::Invalid(Errors::from([(
                "settings.to".to_string(),
                format!("At most {KEY_TEST_RECIPIENTS} recipients in a key's test"),
            )])));
        }
        self.admit_test(by)?;
        let judged_as = match (&saved, &stored) {
            (Some(row), Some(stored))
                if model::same_destination_as(kind, &v.checked, stored, scope)
                    && !takes(scope, kind, Some(&input.settings)) =>
            {
                Scope::of(&row.destination_by)
            }
            _ => scope,
        };
        self.judge_destination(kind, &v.checked, judged_as, by)
            .await
            .map_err(ChangeError::Invalid)?;
        let notice = model::test_notice(&v.name, kind, Utc::now());
        let key = format!("test:{}", uuid::Uuid::new_v4().simple());
        let waits = format!("notify:{}:{key}", kind.as_str());
        let label = format!("notify:{}:test", kind.as_str());
        let listed = listed_target(kind, &label, &v.checked).map(|target| {
            self.out.targets().put(&key, target.waiting_as(&waits));
            Listed {
                out: self.out.clone(),
                key: key.clone(),
                waits: waits.clone(),
            }
        });
        let known = self.known().await;
        let attempt = self
            .deliver(kind, &v.checked, &notice, None, judged_as, &known, &key)
            .await;
        drop(listed);
        self.record_test(
            saved.as_ref().map(|row| row.id),
            &v.name,
            kind,
            &v.checked,
            &attempt,
            by,
        )
        .await?;
        Ok(outcome_for(by, attempt, None))
    }

    /// One round of the dispatcher: the journal past the channels' cursors, a page at a time,
    /// into deliveries, and into what waits for a channel's own time. Returns how many
    /// deliveries it wrote.
    pub async fn dispatch(&self, describe: &dyn Describe) -> Result<u64, String> {
        self.dispatch_at(describe, Utc::now()).await
    }

    /// [`Notifier::dispatch`] at a given time: the channels' quiet hours are judged at it, and
    /// what goes at once is due from it.
    pub async fn dispatch_at(
        &self,
        describe: &dyn Describe,
        now: DateTime<Utc>,
    ) -> Result<u64, String> {
        let zone = describe.workspace().zone;
        let mut written = 0;
        loop {
            let channels = store::channels(&self.pool)
                .await
                .map_err(|e| e.to_string())?;
            let Some(from) = channels.iter().map(|c| c.last_event).min() else {
                return Ok(written);
            };
            let page = core_store::events_after(&self.pool, from, PAGE)
                .await
                .map_err(|e| e.to_string())?;
            let Some(last) = page.last().map(|e| e.id) else {
                return Ok(written);
            };
            // Combine all stages of a decision in the one delivery for this journal event.
            // This opt-in projection also covers events with no legacy channel equivalent.
            let ids: Vec<_> = if channels
                .iter()
                .any(|c| c.enabled && c.events.iter().any(|s| s == "request.updates"))
            {
                page.iter()
                    .filter(|e| e.subject_type == "request_intent")
                    .map(|e| e.id)
                    .collect()
            } else {
                Vec::new()
            };
            let updates = request_mail::notices(&self.pool, &ids)
                .await
                .map_err(|e| e.to_string())?;
            // What the channels' rules look at: the event's own library and person.
            let bodies: HashMap<i64, Value> = if channels.iter().any(|c| c.rules.narrows()) {
                page.iter().map(|e| (e.id, e.body.clone())).collect()
            } else {
                HashMap::new()
            };
            let wanted: Vec<(Event, &'static str)> = page
                .into_iter()
                .filter_map(|e| model::event_of(&e.kind, &e.body).map(|id| (e, id)))
                .collect();
            let notices = if wanted.is_empty() {
                Vec::new()
            } else {
                describe.describe(&wanted).await?
            };
            let mut found: Vec<(&ChannelRow, i64, &Notice)> = Vec::new();
            for c in channels.iter().filter(|c| c.enabled) {
                let told = |id: i64, notice: &Notice| {
                    id > c.last_event
                        && model::wants(&c.events, &c.kinds, notice)
                        && bodies
                            .get(&id)
                            .is_none_or(|body| c.rules.lets_through(&notice.event, body))
                };
                let timeline = c.events.iter().any(|id| id == "request.updates");
                if timeline {
                    for (&id, notice) in &updates {
                        if told(id, notice) {
                            found.push((c, id, notice));
                        }
                    }
                }
                for ((e, _), notice) in wanted.iter().zip(&notices) {
                    if timeline && updates.contains_key(&e.id) {
                        continue;
                    }
                    if told(e.id, notice) {
                        found.push((c, e.id, notice));
                    }
                }
            }
            found.sort_by_key(|(c, id, _)| (c.id, *id));
            let ids: Vec<i64> = channels.iter().map(|c| c.id).collect();
            let stored: Result<u64, sqlx::Error> = async {
                let mut tx = self.pool.begin().await?;
                let mut until: HashMap<i64, Option<DateTime<Utc>>> = HashMap::new();
                for (c, _, _) in &found {
                    if c.rules.may_hold() && !until.contains_key(&c.id) {
                        let at = store::held_until(&mut tx, &c.rules, &zone, now).await?;
                        until.insert(c.id, at);
                    }
                }
                let (mut rows, mut held) = (Vec::new(), Vec::new());
                for (c, id, notice) in &found {
                    let wait = until.get(&c.id).copied().flatten();
                    match wait.filter(|_| c.rules.holds(&notice.event)) {
                        Some(due_at) => held.push(NewHeld {
                            channel_id: c.id,
                            event_id: *id,
                            event: notice.event.clone(),
                            notice: serde_json::to_value(notice).unwrap_or(Value::Null),
                            due_at,
                        }),
                        None => rows.push(NewDelivery {
                            channel_id: c.id,
                            event_id: Some(*id),
                            event: notice.event.clone(),
                            notice: queued_notice(c, notice),
                        }),
                    }
                }
                store::insert_held(&mut tx, &held).await?;
                let added = store::insert_deliveries(&mut tx, &rows, now).await?;
                store::advance(&mut tx, &ids, last).await?;
                tx.commit().await?;
                Ok(added)
            }
            .await;
            written += stored.map_err(|e| e.to_string())?;
        }
    }

    /// What waited for a channel's own time and is due at `now`, as one delivery per channel: one
    /// event as itself, several as a summary. An event the channel no longer wants is dropped.
    /// While the workspace is held after a restore everything stays where it is. Returns how
    /// many deliveries it wrote.
    pub async fn release(
        &self,
        workspace: &Workspace,
        now: DateTime<Utc>,
    ) -> Result<u64, sqlx::Error> {
        if crate::core::hold::held(&self.pool).await?.is_some() {
            return Ok(0);
        }
        let mut written = 0;
        for (id, reckon) in store::held_channels(&self.pool, now).await? {
            let mut tx = self.pool.begin().await?;
            // Locked: a change to the channel comes before all of this or after it.
            let Some(c) = store::channel_for_release(&mut tx, id).await? else {
                continue;
            };
            if reckon {
                let until = store::held_until(&mut tx, &c.rules, &workspace.zone, now).await?;
                store::hold_until(&mut tx, id, until.unwrap_or(now)).await?;
            }
            let notices: Vec<Notice> = store::take_held(&mut tx, id, now)
                .await?
                .into_iter()
                .filter_map(|row| {
                    let notice: Notice = serde_json::from_value(row.notice).ok()?;
                    let told = c.enabled
                        && model::wants(&c.events, &c.kinds, &notice)
                        && row
                            .body
                            .is_none_or(|body| c.rules.lets_through(&notice.event, &body));
                    told.then_some(notice)
                })
                .collect();
            let notice = match notices.as_slice() {
                [] => None,
                [one] => Some(one.clone()),
                several => Some(model::summary_notice(several, now, workspace.page.clone())),
            };
            if let Some(notice) = notice {
                let row = NewDelivery {
                    channel_id: id,
                    event_id: notice.seq,
                    event: notice.event.clone(),
                    notice: queued_notice(&c, &notice),
                };
                written += store::insert_deliveries(&mut tx, &[row], now).await?;
            }
            tx.commit().await?;
        }
        Ok(written)
    }

    /// Each channel's messages that wait for its own time: how many, and until when.
    pub async fn held(&self) -> Result<HashMap<i64, (i64, Option<DateTime<Utc>>)>, sqlx::Error> {
        store::held(&self.pool).await
    }

    /// Send what is due at `now`, a round's worth at most. A failed attempt waits
    /// [`RETRY_AFTER`] for the next; the third fails the delivery, and a refused address fails
    /// it at once. Each channel's deliveries go in their order, the channels side by side: one
    /// slow to answer holds no other. A destination that gave no answer is not asked again in
    /// the round; one that asked to wait is asked again once its `Retry-After` ends. No
    /// delivery starts after [`ROUND_BUDGET`]. Returns the attempts made.
    pub async fn send_due(&self, now: DateTime<Utc>) -> Result<usize, String> {
        self.send_due_within(now, ROUND_BUDGET).await
    }

    /// [`Notifier::send_due`] with a time budget for the round, from when the queues start:
    /// once it is spent no queue starts another delivery, and what is left waits for the next
    /// round, with no attempt counted. While the workspace is held after a restore nothing is
    /// claimed or sent: the deliveries wait for the owner's resume.
    pub async fn send_due_within(
        &self,
        now: DateTime<Utc>,
        budget: Duration,
    ) -> Result<usize, String> {
        if crate::core::hold::held(&self.pool)
            .await
            .map_err(|e| e.to_string())?
            .is_some()
        {
            return Ok(0);
        }
        let due = store::due(&self.pool, now, ROUND)
            .await
            .map_err(|e| e.to_string())?;
        if due.is_empty() {
            return Ok(0);
        }
        let channels: HashMap<i64, ChannelRow> = store::channels(&self.pool)
            .await
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|c| (c.id, c))
            .collect();
        let known = self.known().await;
        // The budget starts after the lookups: `known` resolves the integrations' names one
        // after another, with no limit of its own. Counted from the start, a slow name server
        // would spend it before any queue starts, and the next round would pay for the lookups
        // again, so nothing would go while it lasts.
        let until = Instant::now() + budget;
        let mut queues: Vec<Vec<DeliveryRow>> = Vec::new();
        for d in due {
            match queues
                .iter_mut()
                .find(|q| q.first().is_some_and(|f| f.channel_id == d.channel_id))
            {
                Some(queue) => queue.push(d),
                None => queues.push(vec![d]),
            }
        }
        futures::future::join_all(
            queues
                .iter()
                .map(|queue| self.send_queue(queue, &channels, &known, now, until)),
        )
        .await
        .into_iter()
        .sum()
    }

    /// One channel's due deliveries, in order, until one gets no answer, the destination asks
    /// to wait (`Retry-After`: what is left of the channel then waits until it ends, and the
    /// round does not wait for it), or the round's budget is spent at `until`.
    async fn send_queue(
        &self,
        due: &[DeliveryRow],
        channels: &HashMap<i64, ChannelRow>,
        known: &Known,
        now: DateTime<Utc>,
        until: Instant,
    ) -> Result<usize, String> {
        let mut made = 0;
        for d in due {
            if Instant::now() >= until {
                break;
            }
            let asked = channels
                .get(&d.channel_id)
                .and_then(|c| ChannelType::parse(&c.kind))
                .map_or(Duration::ZERO, |kind| {
                    self.out.turn_in(&target_label(kind, d.channel_id))
                });
            if !asked.is_zero() {
                let until = chrono::Duration::from_std(asked)
                    .map_or_else(|_| Utc::now(), |wait| Utc::now() + wait);
                store::postpone(&self.pool, d.channel_id, until)
                    .await
                    .map_err(|e| e.to_string())?;
                break;
            }
            let Some(number) = store::claim(&self.pool, d.id, d.attempts, now)
                .await
                .map_err(|e| e.to_string())?
            else {
                continue;
            };
            made += 1;
            // A delivery can be listed before the owner changes the subscription.
            // Check the current row after claiming the attempt.
            let manual = d.notice.get("manualReplay").is_some();
            let current;
            let private = matches!(d.event.as_str(), "request.updates" | model::SUMMARY)
                || d.notice.get("channelRevision").is_some()
                || channels
                    .get(&d.channel_id)
                    .is_some_and(|c| c.kind == "email");
            let channel = if manual || private {
                current = store::channel(&self.pool, d.channel_id)
                    .await
                    .map_err(|e| e.to_string())?;
                current.as_ref()
            } else {
                channels.get(&d.channel_id)
            };
            let notice: Option<Notice> = serde_json::from_value(d.notice.clone()).ok();
            let kind = channel.and_then(|c| ChannelType::parse(&c.kind));
            // The destination was asked and gave no answer: the rest waits for the next round.
            let mut unanswered = false;
            let attempt = match (channel, kind, notice) {
                (Some(c), _, _) if !c.enabled => Attempt::failed("Disabled"),
                (Some(c), _, Some(ref notice)) if manual && !still_subscribed(c, d, notice) => {
                    Attempt::failed("The webhook subscription changed")
                }
                (Some(c), _, Some(ref notice))
                    if private
                        && (d.notice.get("channelRevision").and_then(Value::as_i64)
                            != Some(c.updated_at.timestamp_micros())
                            || !model::wants(&c.events, &c.kinds, notice)) =>
                {
                    Attempt {
                        refused: true,
                        ..Attempt::failed("The notification destination or subscription changed")
                    }
                }
                (Some(c), Some(kind), Some(notice)) => {
                    let scope = Scope::of(&c.destination_by);
                    let attempt = self
                        .deliver(
                            kind,
                            &checked_of(c),
                            &notice,
                            Some(d.id),
                            scope,
                            known,
                            &target_key(d.channel_id),
                        )
                        .await;
                    unanswered = !attempt.ok && attempt.status.is_none() && !attempt.refused;
                    attempt
                }
                (None, _, _) => Attempt::failed("The channel was removed"),
                (_, None, _) => Attempt::failed("Not a type of channel"),
                (_, _, None) => Attempt::failed("The message could not be read"),
            };
            let at = Utc::now();
            if kind.is_some_and(|kind| device::gone(kind, attempt.status)) {
                // Its log goes with it, and with it what still waits for the device.
                self.forget_device(d.channel_id)
                    .await
                    .map_err(|e| e.to_string())?;
                break;
            }
            let ended = if attempt.ok {
                Ended {
                    state: store::SENT,
                    next_at: None,
                    at,
                    status: attempt.status,
                    detail: Some(attempt.detail).filter(|d| !d.is_empty()),
                }
            } else if !manual
                && number < ATTEMPTS
                && channel.is_some_and(|c| c.enabled)
                && !attempt.refused
            {
                let index = usize::try_from(number - 1)
                    .unwrap_or(0)
                    .min(RETRY_AFTER.len() - 1);
                Ended {
                    state: store::PENDING,
                    next_at: Some(now + chrono::Duration::seconds(RETRY_AFTER[index])),
                    at,
                    status: attempt.status,
                    detail: Some(attempt.detail),
                }
            } else {
                Ended {
                    state: store::FAILED,
                    next_at: None,
                    at,
                    status: attempt.status,
                    detail: Some(attempt.detail),
                }
            };
            let recorded = store::finish(&self.pool, d.id, number, &ended)
                .await
                .map_err(|e| e.to_string())?;
            if !recorded || unanswered {
                break;
            }
        }
        Ok(made)
    }

    /// One round of the dispatcher, as its loop ran each turn: the journal into deliveries, then
    /// what waited for a channel's own time, then the deliveries that are due. The next round comes when the next delivery is due, a minute
    /// at most, after a failed round too. A commit asks for one sooner ([`spawn_trigger`]). An
    /// attempt that outlived its own lease is recovered first.
    pub async fn round(&self, describe: &dyn Describe) -> Result<Done, Failed> {
        match store::reset_stranded(&self.pool, ATTEMPTS).await {
            Ok(0) => {}
            Ok(n) => tracing::warn!(
                deliveries = n,
                "attempts a dropped round left sending were given back"
            ),
            Err(e) => {
                tracing::warn!(error = %e, "the attempts a dropped round left sending could not be given back")
            }
        }
        let dispatched = self.dispatch(describe).await;
        match &dispatched {
            Ok(0) => {}
            Ok(n) => tracing::info!(deliveries = n, "notifications dispatched"),
            Err(e) => tracing::warn!(error = %e, "notifications could not be dispatched"),
        }
        if let Err(e) = self.release(&describe.workspace(), Utc::now()).await {
            tracing::warn!(error = %e, "what waited for a channel's own time could not be taken up");
        }
        let sent = self.send_due(Utc::now()).await;
        // Private request mail and optional administrator notifications are independent queues.
        if let Err(e) = self.send_request_updates().await {
            tracing::warn!(error=%e,"private request mail could not be processed");
        }
        if let Err(e) = self.send_device_notices().await {
            tracing::warn!(error = %e, "the notices for viewers' devices could not be processed");
        }
        if let Err(e) = self.send_letters().await {
            tracing::warn!(error = %e, "the letters to the people who request could not be processed");
        }
        if let Err(e) = &sent {
            tracing::warn!(error = %e, "notifications could not be sent");
        }
        // Held, the deliveries that are due wait for the resume, whose commit asks for a round.
        let held = matches!(crate::core::hold::held(&self.pool).await, Ok(Some(_)));
        let next = match store::next_due(&self.pool).await {
            Ok(channels) => tokio::try_join!(
                crate::requests::store::devices::next_due(&self.pool),
                crate::requests::store::letters::next_due(&self.pool),
            )
            .map(|(devices, letters)| channels.into_iter().chain(devices).chain(letters).min()),
            Err(e) => Err(e),
        };
        let wait = match next {
            Ok(Some(at)) if !held => (at - Utc::now()).to_std().unwrap_or(Duration::ZERO),
            _ => IDLE,
        }
        .clamp(Duration::from_secs(1), IDLE);
        match (dispatched, sent) {
            (Ok(written), Ok(attempts)) => Ok(Done {
                detail: format!(
                    "{} written, {} sent",
                    units::count(i64::try_from(written).unwrap_or(i64::MAX)),
                    units::count(i64::try_from(attempts).unwrap_or(i64::MAX))
                ),
                value: None,
                again: Some(wait),
            }),
            (Err(e), _) | (_, Err(e)) => Err(Failed {
                error: e,
                class: None,
                again: Some(wait),
            }),
        }
    }
}

/// The dispatcher's job: one round. Its deliveries are keyed by channel and event. Each attempt
/// claims its delivery first. A retry keeps the delivery ID for receiver deduplication.
pub struct DispatchJob {
    pub notifier: Notifier,
    pub describe: Arc<dyn Describe>,
}

#[async_trait]
impl Handler for DispatchJob {
    async fn run(&self, _cx: Cx) -> Result<Done, Failed> {
        self.notifier.round(self.describe.as_ref()).await
    }
}

/// The dispatcher's trigger: a round after each commit, once the burst settled. A round going
/// then is let end. The dispatcher runs again after it.
pub fn spawn_trigger(pool: PgPool, journal: &Journal) -> JoinHandle<()> {
    let mut events = journal.subscribe();
    tokio::spawn(async move {
        loop {
            match events.recv().await {
                Ok(_) | Err(RecvError::Lagged(_)) => {
                    tokio::time::sleep(SETTLE).await;
                    while matches!(events.try_recv(), Ok(_) | Err(TryRecvError::Lagged(_))) {}
                }
                Err(RecvError::Closed) => return,
            }
            if let Err(e) = runtime::run_after(&pool, JOB, json!({})).await {
                tracing::warn!(error = %e, "notifications could not be asked for a round");
            }
        }
    })
}
