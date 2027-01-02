//! The act outbox (platform design, sections 4.5 to 4.7). An act is what Singularr asks a
//! service to do: hand a file to a flow, grab a release. It is a row of `acts` before it is sent.
//!
//! - The caller enqueues it in its own transaction ([`Outbox::enqueue`]). The row, the job of its
//!   send on the `acts` queue, the wake-up and the `act_requested` event commit together. Its key
//!   names the request: a second request with the key is the same act. The key with another
//!   request is refused ([`EnqueueError::Mismatch`]). An open key holds until the act is
//!   confirmed, failed or cancelled: pending, sending, sent or unknown. A second act with it is
//!   that act. An action whose service refuses a repeat itself gives its key up at the 2xx
//!   ([`Hold::UntilAnswered`]) when it is never sent again. No act is sent again under a key a
//!   newer act holds.
//! - A worker of the `acts` queue sends it by compare and set: `pending` becomes `sending` before
//!   the call. An act is sent once. Its delivery says then whether it may go out
//!   ([`Deliver::held`]). An act goes out only while the integration's access for its action is
//!   `act`. An act held back fails before anything is sent.
//! - The answer settles it: `sent` for a 2xx, `confirmed` at once where the answer is the
//!   confirmation, `failed` for a clear no, `unknown` without a clear answer. An act its send's
//!   job finds `sending` has no answer recorded: it is `unknown`, never `pending`.
//! - A read confirms an act that was sent or is unknown ([`Deliver::confirm`]), in a job of its
//!   own: six reads at most, the first after its wait, each next wait twice the last, none past
//!   the window. A read that finds it confirms it. A read that finds the service's no fails it at
//!   once. A read that proves it absent at the last read fails it. An action sent again when
//!   absent is sent again instead, three sends at most. A read that cannot tell decides nothing:
//!   a sent act that holds its key and is not seen by its last read is unknown, its key held
//!   (class [`UNSEEN`]). Reads that never find an unknown act leave it as it is: the owner
//!   settles it by hand.
//! - The sweep settles an open act that no job of its own will move ([`Outbox::sweep`]): a
//!   pending act whose send's job is gone fails before anything went out ([`STRANDED`]). A
//!   sending act is unknown, its answer unrecorded. A sent act that holds its key is unknown.
//! - Every change of state is an event: `act_requested`, `act_sent`, `act_unknown`,
//!   `act_confirmed`, `act_failed`, `act_cancelled`, `act_resent`. The move to `sending` is none:
//!   the move after it carries the answer. The domain hears of each change in the transaction that
//!   makes it ([`Deliver::changed`]).
//! - An act names the kind of integration it is for (`bridge`, `manager`, `worker`). Its
//!   delivery is the one of its kind and its action ([`Outbox::deliver`]): one action word of two
//!   kinds is two deliveries.
//! - An action its answer confirms is confirmed at its 2xx ([`ConfirmBy::Answer`]). One of
//!   [`ConfirmBy::AnswerOrRead`] is too. Without a clear answer it is read as a read confirms.
//! - The reads run on a queue of their own ([`READ_QUEUE`]): a slow read delays no send.

pub mod store;

use crate::store as store_keys;

use crate::journal::{Journal, JournalTx, NewEvent, event};
use crate::model::{Area, Need, covers};
use crate::runtime::{Cx, Done, Failed, Handler, LeaseError, Retry};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use store::Move;

/// The kind of the job that sends an act.
pub const SEND_KIND: &str = "act.send";
/// The kind of the job that reads whether an act took place.
pub const CONFIRM_KIND: &str = "act.confirm";
/// The queue of the sends.
pub const QUEUE: &str = "acts";
/// The workers of the `acts` queue (section 4.2).
pub const WORKERS: usize = 2;
/// The queue of the reads: a slow read delays no send.
pub const READ_QUEUE: &str = "acts.read";
/// The workers of the reads' queue.
pub const READ_WORKERS: usize = 2;
/// The jobs of one integration that run on the `acts` queue at once at most: a slow or silent
/// service holds one worker. The others keep sending the acts of the rest.
pub const PER_INTEGRATION: usize = 1;
/// Reads after a send, at most (section 4.4).
pub const READS: u32 = 6;
/// Sends of an act at most, for an action sent again when a read proves it absent.
pub const SENDS: i32 = 3;
/// Runs of the job of a send or of a read at most. A run cut short is one.
pub(crate) const SEND_ATTEMPTS: i32 = 5;
/// The window of a key made without the caller's: a double click within it is one act.
pub const BUCKET_SECS: i64 = 300;
/// The acts of one bucket that may fail before the last failure answers a repeat: until the
/// bucket rolls nothing more is sent.
pub const BUCKET_FAILS: usize = 8;
/// The longest a service's own words run on a surface: a toast, a journal line, an item.
pub const SAID_MAX: usize = 160;

pub const PENDING: &str = "pending";
pub const SENDING: &str = "sending";
pub const SENT: &str = "sent";
pub const UNKNOWN: &str = "unknown";
pub const CONFIRMED: &str = "confirmed";
pub const FAILED: &str = "failed";
pub const CANCELLED: &str = "cancelled";
/// The states of an act that is open: neither confirmed nor failed nor cancelled.
pub const OPEN: [&str; 4] = [PENDING, SENDING, SENT, UNKNOWN];
/// The states in which an act holds its open key: every open one. An act of [`Hold::UntilAnswered`]
/// has its key cleared at its 2xx.
pub const HOLDING: [&str; 4] = [PENDING, SENDING, SENT, UNKNOWN];

/// The class of a failed act whose action's access was taken back before its send.
pub const ACCESS: &str = "access";
/// The class of a failed act a key asked for that the key may no longer ask at its send: the key
/// is gone or revoked, or its grants leave the act out.
pub const GRANT: &str = "grant";
/// The class of a failed act of an action this process delivers no act of.
pub const UNAVAILABLE: &str = "unavailable";
/// The class of a failed act a read proved absent.
pub const ABSENT: &str = "absent";
/// The class of a failed act the service said no to: at its answer or at a read.
pub const REFUSED: &str = "refused";
/// The class of an unknown act the owner settled as not sent.
pub const BY_HAND: &str = "by_hand";
/// The class of an unknown act the owner settled as done: confirmed by hand.
pub const DONE_BY_HAND: &str = "done_by_hand";
/// The class of an unknown act whose send has no answer recorded: its run's lease ran out, its
/// process stopped or the write of its answer failed.
pub const UNRECORDED: &str = "unrecorded";
/// The class of an unknown act its reads could not see: the service took it with a 2xx, then no
/// read could tell whether it took place.
pub const UNSEEN: &str = "unseen";
/// The class of a failed act whose send's job ended without sending it: nothing went out.
pub const STRANDED: &str = "stranded";
/// The class of an unknown act that was pending or sending in the backup a restore loaded: it
/// may have gone out after the backup was taken ([`restored`]).
pub const RESTORED: &str = "restored";

/// The kind of the job that settles the open acts no job of their own will move.
pub const SWEEP_KIND: &str = "act.sweep";
/// How often the sweep runs.
pub const SWEEP_EVERY: Duration = Duration::from_secs(300);
/// How long an open act stays unchanged without a job of its own before the sweep settles it.
pub const SWEEP_AFTER: Duration = Duration::from_secs(600);
/// The acts one sweep settles at most.
pub const SWEEP_MAX: i64 = 100;

/// The line of a send's job that found the workspace held after a restore (`crate::hold`): the
/// act stays pending and its job waits on its queue.
pub const HELD: &str = "Held after a restore: the act waits for the owner's resume";
/// How long a held send's job waits before it looks again. A resume brings it forward at once.
pub const HELD_WAIT: Duration = Duration::from_secs(60);

/// The events of an act's changes.
pub const ACT_REQUESTED: &str = "act_requested";
pub const ACT_SENT: &str = "act_sent";
pub const ACT_UNKNOWN: &str = "act_unknown";
pub const ACT_CONFIRMED: &str = "act_confirmed";
pub const ACT_FAILED: &str = "act_failed";
pub const ACT_CANCELLED: &str = "act_cancelled";
pub const ACT_RESENT: &str = "act_resent";

/// One act as stored.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct Act {
    pub id: i64,
    pub integration: String,
    /// The kind of integration it is for: `bridge`, `manager`, `worker`.
    pub kind: String,
    pub action: String,
    pub idempotency_key: String,
    pub open_key: Option<String>,
    pub request_hash: String,
    /// What is sent, secrets left out.
    pub request: Value,
    pub subject_type: Option<String>,
    pub subject_id: Option<String>,
    pub state: String,
    /// Its sends so far.
    pub attempts: i32,
    /// What the service answered. A read's finding is under `confirmed`.
    pub result: Option<Value>,
    pub error: Option<String>,
    pub error_class: Option<String>,
    pub actor: String,
    pub caused_by: Option<i64>,
    pub created_at: DateTime<Utc>,
    /// When its last send went out.
    pub sent_at: Option<DateTime<Utc>>,
    /// When it was confirmed, failed or cancelled.
    pub settled_at: Option<DateTime<Utc>>,
}

impl Act {
    /// Pending, sending, sent or unknown.
    pub fn is_open(&self) -> bool {
        OPEN.contains(&self.state.as_str())
    }

    /// No worker has it in hand: neither pending nor sending.
    pub fn rests(&self) -> bool {
        self.state != PENDING && self.state != SENDING
    }

    /// A text of its request.
    pub fn asked(&self, key: &str) -> Option<&str> {
        self.request.get(key).and_then(Value::as_str)
    }

    /// A text of its result.
    pub fn answered(&self, key: &str) -> Option<&str> {
        self.result.as_ref()?.get(key).and_then(Value::as_str)
    }
}

/// An act to enqueue.
#[derive(Debug, Clone, PartialEq)]
pub struct NewAct {
    pub integration: String,
    /// The kind of integration it is for: its delivery is the one of its kind and its action.
    pub kind: String,
    /// An action the integration's type declares: `send`.
    pub action: String,
    /// What names the request: `api:<actor>:<key>`, `bucket:<actor>:<hash>:<bucket>`,
    /// `rule:<rule>:<file>:<claim>`.
    pub key: String,
    /// What the caller asked and what it targets: the request's identity, hashed. What the
    /// route merely saw (names, the values before the change) stays out of it, in `request`
    /// alone. `None`: the request is its own identity.
    pub ask: Option<Value>,
    /// What holds while the act is pending, sending or unknown ([`HOLDING`]):
    /// `send:<integration>:<path>:<flow>`.
    pub open_key: Option<String>,
    /// What is sent, secrets left out.
    pub request: Value,
    /// What it is about: (`title`, its id).
    pub subject: Option<(String, String)>,
    /// Who asks: `user:<address>`, `key:<id>:<name>`, `rule:<id>`.
    pub actor: String,
    /// The event that led to it.
    pub caused_by: Option<i64>,
}

/// What an enqueue found or did.
#[derive(Debug, Clone, PartialEq)]
pub enum Enqueued {
    /// A new act, its send queued.
    New(Act),
    /// The key named an act of the same request already: that act.
    Same(Act),
    /// Another act holds the open key ([`HOLDING`]): that act.
    Open(Act),
}

impl Enqueued {
    pub fn act(&self) -> &Act {
        match self {
            Enqueued::New(a) | Enqueued::Same(a) | Enqueued::Open(a) => a,
        }
    }

    pub fn into_act(self) -> Act {
        match self {
            Enqueued::New(a) | Enqueued::Same(a) | Enqueued::Open(a) => a,
        }
    }
}

/// Why an act was not enqueued.
#[derive(Debug, thiserror::Error)]
pub enum EnqueueError {
    /// The key names an act of another request.
    #[error("the key names another request")]
    Mismatch(Box<Act>),
    #[error(transparent)]
    Db(#[from] sqlx::Error),
}

/// How an act is confirmed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmBy {
    /// Its answer: a 2xx confirms it at once.
    Answer,
    /// A read: the first `first` after the send, then after `every`, twice that, four times and
    /// on, [`READS`] at most, none later than `window` after the send.
    Read {
        first: Duration,
        every: Duration,
        window: Duration,
    },
    /// Its answer: a 2xx confirms it at once. One without a clear answer is read as
    /// [`ConfirmBy::Read`] reads.
    AnswerOrRead {
        first: Duration,
        every: Duration,
        window: Duration,
    },
}

impl ConfirmBy {
    /// A 2xx confirms the act at once.
    pub fn by_answer(&self) -> bool {
        !matches!(self, ConfirmBy::Read { .. })
    }

    /// The reads of an act: the first wait, the wait after it and the window. `None` for an act
    /// its answer alone confirms.
    pub fn reads(&self) -> Option<(Duration, Duration, Duration)> {
        match *self {
            ConfirmBy::Answer => None,
            ConfirmBy::Read {
                first,
                every,
                window,
            }
            | ConfirmBy::AnswerOrRead {
                first,
                every,
                window,
            } => Some((first, every, window)),
        }
    }
}

/// Whether an act a read proved absent is sent again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resend {
    /// It fails.
    Never,
    /// It is sent again, [`SENDS`] sends at most.
    WhenAbsent,
}

/// How long an act holds its open key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hold {
    /// Until it is confirmed, failed or cancelled.
    UntilSettled,
    /// Until its 2xx: the service refuses a repeat itself.
    UntilAnswered,
}

/// How one action's acts are confirmed, whether they are sent again and how long they hold their
/// open key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Plan {
    pub confirm: ConfirmBy,
    pub resend: Resend,
    pub hold: Hold,
}

/// What a send's answer said.
#[derive(Debug, Clone, PartialEq)]
pub enum Delivered {
    /// A 2xx. The value is what the service returned: ids, a command.
    Answered(Value),
    /// A clear no: nothing took place. `class` sorts it. `result` keeps what the service said.
    No {
        error: String,
        class: String,
        result: Option<Value>,
    },
    /// No clear answer: it may have taken place. `result` keeps what it is known to have done:
    /// the steps of a change taken before the call that got no answer.
    Unknown {
        error: String,
        result: Option<Value>,
    },
}

/// What a read found.
#[derive(Debug, Clone, PartialEq)]
pub enum Confirmation {
    /// It took place. The value is what the read found: a run, a download id.
    Done(Value),
    /// Not to be seen yet.
    NotYet,
    /// It did not take place.
    Absent,
    /// The read saw it, other than asked: absent, in these words (`Stopped at 3`). An act that
    /// fails at its last read fails in them.
    Differs(String),
    /// The service said no, in its words: it fails at once. It is never sent again.
    Failed(String),
}

/// Why an act may not go out now. It fails before anything is sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Held {
    pub error: String,
    /// What sorts it: [`ACCESS`] or a class of the domain's.
    pub class: String,
}

impl Held {
    pub fn new(error: &str, class: &str) -> Held {
        Held {
            error: error.to_string(),
            class: class.to_string(),
        }
    }
}

/// The delivery of one action's acts, from the domain that knows the action.
#[async_trait]
pub trait Deliver: Send + Sync + 'static {
    /// How its acts are confirmed and whether they are sent again.
    fn plan(&self, act: &Act) -> Plan;

    /// Why the act may not go out now: the integration's access for its action is not `act`. A
    /// domain holds its acts back for reasons of its own too: a processing send while the sync is
    /// off. `None` when it may go out.
    fn held(&self, act: &Act) -> Option<Held>;

    /// The area of a key's grants its acts fall in: processing unless the domain says otherwise
    /// (a manager's search, grab, import and removal are acquire's).
    fn area(&self, _act: &Act) -> Area {
        Area::Processing
    }

    /// The grant a key's act needs when it goes out: its integration and action in its area. An act a
    /// route lets a key ask for under a change of the app's own needs that change.
    fn need<'a>(&self, act: &'a Act) -> Need<'a> {
        Need::act(self.area(act), &act.integration, &act.action)
    }

    /// Some domain receipts require independent native evidence.
    fn accepts_manual_confirmation(&self, _act: &Act) -> bool {
        true
    }

    /// Whether a person may settle the act as not sent. A domain whose act can still take place
    /// after a person's word (a queued manager command) refuses.
    fn accepts_manual_failure(&self, _act: &Act) -> bool {
        true
    }

    /// Whether a person may settle the act by hand while a send or a read of it is queued or
    /// running. A domain whose read decides what follows waits for it.
    fn settles_by_hand_while_checking(&self, _act: &Act) -> bool {
        true
    }

    /// Send it once. The sender never retries an act.
    async fn send(&self, act: &Act) -> Delivered;

    /// Read whether it took place. An error counts as not seen yet.
    async fn confirm(&self, act: &Act) -> Result<Confirmation, String>;

    /// Words for its events, merged into each event's body: what the act is about.
    fn words(&self, _act: &Act) -> Map<String, Value> {
        Map::new()
    }

    /// Why an act a read proved absent at its last read did not take place: its error when it
    /// fails then, a label such as `Not in queue`.
    fn not_done(&self, _act: &Act) -> String {
        "Not done".to_string()
    }

    /// What an act its last read did not see says, when the domain knows more.
    fn not_seen(&self, _act: &Act) -> String {
        "Not seen".to_string()
    }

    /// A change of its state, in the transaction that makes it.
    async fn changed(&self, _tx: &mut JournalTx, _act: &Act) -> Result<(), sqlx::Error> {
        Ok(())
    }
}

/// The acts of one process: the deliveries of the actions it sends acts of.
#[derive(Clone)]
pub struct Outbox {
    pool: PgPool,
    journal: Journal,
    /// The delivery of each kind of integration and action.
    by_kind: BTreeMap<(String, String), Arc<dyn Deliver>>,
}

/// A key of an act asked for with the caller's own key (an `Idempotency-Key` header).
pub fn api_key(actor: &str, given: &str) -> String {
    format!("api:{actor}:{given}")
}

/// A key of an act asked for without the caller's key: the request's hash and its 5 min bucket.
/// An act of it that failed or was cancelled answers no repeat: the repeat is a new act.
pub fn bucket_key(actor: &str, hash: &str, at: DateTime<Utc>) -> String {
    format!(
        "{BUCKET}{actor}:{hash}:{}",
        at.timestamp().div_euclid(BUCKET_SECS)
    )
}

/// What a bucket's key starts with.
const BUCKET: &str = "bucket:";

/// A service's own words fit for a surface: one line, no control character, [`SAID_MAX`]
/// characters at most. `None` when nothing is left.
pub fn said(text: &str) -> Option<String> {
    let line = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if line.is_empty() {
        return None;
    }
    if line.chars().count() <= SAID_MAX {
        return Some(line);
    }
    let cut: String = line.chars().take(SAID_MAX - 1).collect();
    Some(format!("{}\u{2026}", cut.trim_end()))
}

/// Why an act failed, in a word or two, for every surface (the Jobs page, the attention list,
/// the journal, a notification): a refusal in the service's own words, Singularr's words for an
/// act a read proved absent, one short sentence for every other class. A connection's error stays
/// on the act: it may name a host, a status or a path.
pub fn reason(class: Option<&str>, error: Option<&str>) -> String {
    let own = || error.and_then(said);
    // An act without a class is open: its error is Singularr's (`No clear answer`).
    let Some(class) = class else {
        return own().unwrap_or_else(|| "Failed".to_string());
    };
    let word = match class {
        ABSENT => return own().unwrap_or_else(|| "Not done".to_string()),
        // A service's refusal: the bridge's words of it too.
        REFUSED | "failed" => return own().unwrap_or_else(|| "Refused".to_string()),
        "not_found" => return own().unwrap_or_else(|| "Not found".to_string()),
        "already_staged" => return own().unwrap_or_else(|| "Already staged".to_string()),
        "unauthorized" => return own().unwrap_or_else(|| "Unauthorized".to_string()),
        ACCESS => "Read-only",
        GRANT => return own().unwrap_or_else(|| "Not granted".to_string()),
        UNAVAILABLE => "Not configured",
        STRANDED => "Never sent",
        BY_HAND => "Marked not sent",
        DONE_BY_HAND => "Marked done",
        CANCELLED => "Cancelled",
        UNRECORDED => "No answer recorded",
        UNSEEN => return own().unwrap_or_else(|| "Not seen".to_string()),
        RESTORED => "Open at backup",
        "sync_off" => "Sync off",
        "not_offered" => "Not supported",
        "link_gone" => "Link expired",
        "no_file" => return own().unwrap_or_else(|| "No download file".to_string()),
        "unreachable" => "No connection",
        "moved_on" => "Worker moved on",
        "gone" => "Node gone",
        "not_owned" => "Not Singularr's",
        "outside" => "Outside the library",
        "open_run" => "Run open",
        "in_use" => "Flow in use",
        "no_library" => "No such library",
        "stopped" => "Apply stopped",
        "recorded" => "Already recorded",
        "flows_own" => "Singularr's own",
        "error" => "Not sent",
        _ => "Failed",
    };
    word.to_string()
}

/// An event of an act's change with its words, about the act's subject when it has one.
fn act_event(kind: &str, act: &Act, actor: &str, mut body: Map<String, Value>) -> NewEvent {
    body.insert("act".to_string(), json!(act.id));
    body.insert("integration".to_string(), json!(act.integration));
    body.insert("action".to_string(), json!(act.action));
    body.insert("state".to_string(), json!(act.state));
    if let Some(error) = &act.error {
        body.insert("error".to_string(), json!(error));
    }
    if let Some(class) = &act.error_class {
        body.insert("error_class".to_string(), json!(class));
    }
    let (kind_of, id) = match (&act.subject_type, &act.subject_id) {
        (Some(t), Some(id)) => (t.clone(), id.clone()),
        _ => ("act".to_string(), act.id.to_string()),
    };
    event(kind, &kind_of, id, actor, Value::Object(body))
}

/// After a restore: every act pending or sending in the backup becomes unknown, class
/// [`RESTORED`], each with its `act_unknown` event, in the restore's transaction. It may have
/// gone out after the backup was taken: a read settles it as it settles any unknown act, or the
/// owner does. It keeps its open key. A restore builds no delivery, so the events carry no
/// words of one. The acts moved, oldest first.
pub async fn restored(tx: &mut JournalTx, actor: &str) -> Result<Vec<Act>, sqlx::Error> {
    let error = reason(Some(RESTORED), None);
    let ids = store::ids_in(tx.conn(), &[PENDING, SENDING]).await?;
    let mut moved = Vec::with_capacity(ids.len());
    for id in ids {
        let after = store::moved(
            tx.conn(),
            id,
            &[PENDING, SENDING],
            UNKNOWN,
            Move {
                result: None,
                error: Some(&error),
                class: Some(RESTORED),
                free_key: false,
            },
        )
        .await?;
        if let Some(after) = after {
            tx.append_one(act_event(ACT_UNKNOWN, &after, actor, Map::new()))
                .await?;
            moved.push(after);
        }
    }
    Ok(moved)
}

/// A value with every object's keys in order.
fn canonical(v: &Value) -> Value {
    match v {
        Value::Object(m) => {
            let sorted: BTreeMap<&String, Value> =
                m.iter().map(|(k, v)| (k, canonical(v))).collect();
            Value::Object(sorted.into_iter().map(|(k, v)| (k.clone(), v)).collect())
        }
        Value::Array(items) => Value::Array(items.iter().map(canonical).collect()),
        other => other.clone(),
    }
}

/// The SHA-256 of a request's canonical form. The document hashed holds its integration and its
/// action too.
pub fn request_hash(integration: &str, action: &str, request: &Value) -> String {
    let doc = json!({"integration": integration, "action": action, "request": canonical(request)});
    hex::encode(Sha256::digest(doc.to_string().as_bytes()))
}

/// When the read after read `read` comes, from the send: `first + every x (2^read - 1)`.
fn next_read(first: Duration, every: Duration, read: u32) -> Duration {
    first.saturating_add(every.saturating_mul((1u32 << read.min(20)) - 1))
}

/// An act's line on the Jobs page: why it failed in [`reason`]'s words, never a raw error.
fn line(act: &Act) -> String {
    match (act.state.as_str(), act.error_class.as_deref()) {
        (FAILED, class) => format!("Failed: {}", reason(class, act.error.as_deref())),
        (CONFIRMED, Some(DONE_BY_HAND)) => "Marked done".to_string(),
        (UNKNOWN, _) => "Unconfirmed".to_string(),
        (state, _) => {
            let mut c = state.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect())
                .unwrap_or_default()
        }
    }
}

fn db(e: sqlx::Error) -> String {
    e.to_string()
}

/// Wait for an act to rest: neither pending nor sending. A sent one is waited for `settle` more,
/// for the read that confirms it. `wait` at most in all. The act as it stands then. `None` when
/// there is no such act.
pub async fn rested(
    pool: &PgPool,
    id: i64,
    settle: Duration,
    wait: Duration,
) -> Result<Option<Act>, sqlx::Error> {
    let began = Instant::now();
    let mut delay = Duration::from_millis(25);
    let mut sent: Option<Instant> = None;
    let mut first = true;
    loop {
        let Some(act) = store::get(pool, id).await? else {
            return Ok(None);
        };
        // Held after a restore, a pending act stays so until the owner resumes: no wait ends it.
        // A hold never begins while the process runs, so one look is enough.
        if std::mem::take(&mut first)
            && act.state == PENDING
            && crate::hold::held(pool).await?.is_some()
        {
            return Ok(Some(act));
        }
        let rested = match act.state.as_str() {
            PENDING | SENDING => false,
            SENT => sent.get_or_insert_with(Instant::now).elapsed() >= settle,
            _ => true,
        };
        if rested || began.elapsed() >= wait {
            return Ok(Some(act));
        }
        tokio::time::sleep(delay).await;
        delay = (delay * 2).min(Duration::from_millis(250));
    }
}

/// One act.
pub async fn act(pool: &PgPool, id: i64) -> Result<Option<Act>, sqlx::Error> {
    store::get(pool, id).await
}

/// An act its jobs still work on: a send or a read of it is queued or running. An unknown one
/// may yet settle by itself.
pub async fn checking(pool: &PgPool, id: i64) -> Result<bool, sqlx::Error> {
    store::worked_on(pool, id).await
}

impl Outbox {
    /// The outbox of a process. It has no delivery yet.
    pub fn new(pool: PgPool, journal: Journal) -> Outbox {
        Outbox {
            pool,
            journal,
            by_kind: BTreeMap::new(),
        }
    }

    /// The delivery of one action's acts to one kind of integration.
    pub fn deliver(mut self, kind: &str, action: &str, delivery: Arc<dyn Deliver>) -> Outbox {
        self.by_kind
            .insert((kind.to_string(), action.to_string()), delivery);
        self
    }

    /// The process delivers acts of this action to this kind of integration.
    pub fn delivers(&self, kind: &str, action: &str) -> bool {
        self.by_kind
            .contains_key(&(kind.to_string(), action.to_string()))
    }

    /// The delivery of an act: the one of its kind and its action.
    fn of(&self, act: &Act) -> Option<Arc<dyn Deliver>> {
        self.by_kind
            .get(&(act.kind.clone(), act.action.clone()))
            .cloned()
    }

    /// A hand on the act waits: its delivery settles it by its own read, and a send or a read of
    /// it is queued or running.
    async fn waits_for_reads(
        &self,
        conn: &mut PgConnection,
        act: &Act,
    ) -> Result<bool, sqlx::Error> {
        if self
            .of(act)
            .is_none_or(|delivery| delivery.settles_by_hand_while_checking(act))
        {
            return Ok(false);
        }
        store::worked_on(conn, act.id).await
    }

    /// The area of a key's grants an act falls in: its delivery's word, processing for an action
    /// this process delivers no act of.
    pub fn area(&self, act: &Act) -> Area {
        self.of(act).map_or(Area::Processing, |d| d.area(act))
    }

    /// Why an act a key asked for may not go out now: the key is gone or revoked, cannot read,
    /// its grants do not read, or they leave the act out (its area, its integration and action).
    /// An act of the owner, a rule or a job is never held here.
    pub async fn key_hold(
        pool: &PgPool,
        actor: &str,
        need: Need<'_>,
    ) -> Result<Option<Held>, sqlx::Error> {
        Ok(Self::first_key_hold(pool, actor, &[need])
            .await?
            .map(|(_, held)| held))
    }

    /// Check one decision against one current key record. Fetch again for the
    /// next decision, so a revoked key or a changed grant takes effect.
    pub async fn first_key_hold<'a>(
        pool: &PgPool,
        actor: &str,
        needs: &[Need<'a>],
    ) -> Result<Option<(Need<'a>, Held)>, sqlx::Error> {
        let Some(first) = needs.first().copied() else {
            return Ok(None);
        };
        let Some((id, _)) = crate::auth::key_of_actor(actor) else {
            return Ok(None);
        };
        let row = match id {
            Some(id) => store_keys::api_key(pool, id).await?,
            None => None,
        };
        let held = match row {
            None => Some((first, "Key gone")),
            Some(r) if r.revoked_at.is_some() => Some((first, "Key revoked")),
            Some(r) => match r.grants().filter(|_| r.reads()) {
                None => Some((first, "Key refused")),
                Some(grants) => needs
                    .iter()
                    .copied()
                    .find(|need| !covers(&grants, need))
                    .map(|need| (need, "Not in the key's grants")),
            },
        };
        Ok(held.map(|(need, w)| (need, Held::new(w, GRANT))))
    }

    /// The words of an act: what it is about, from its action's delivery. None for an action this
    /// process delivers no act of.
    pub fn words(&self, act: &Act) -> Map<String, Value> {
        self.of(act).map(|d| d.words(act)).unwrap_or_default()
    }

    /// An event of an act's change, about the act's subject when it has one.
    fn event(&self, kind: &str, act: &Act, actor: &str) -> NewEvent {
        act_event(kind, act, actor, self.words(act))
    }

    /// Enqueue an act in the caller's transaction: the row, the job of its send, the wake-up and
    /// the `act_requested` event. A key taken by an act of the same request is that act. One
    /// taken by an act of another request is refused. An open key another act holds is that act.
    pub async fn enqueue(
        &self,
        tx: &mut JournalTx,
        mut new: NewAct,
    ) -> Result<Enqueued, EnqueueError> {
        let hash = request_hash(
            &new.integration,
            &new.action,
            new.ask.as_ref().unwrap_or(&new.request),
        );
        // The act that holds the open key may settle between the insert and the read: once more.
        // A bucket's act that failed or was cancelled hands its key on (`<key>:1`, `<key>:2`):
        // once more each time, [`BUCKET_FAILS`] acts at most. Then the last failure answers.
        let base = new.key.clone();
        let mut hops = 0;
        let mut tries = 0;
        while tries < 3 {
            tries += 1;
            if let Some(act) = store::insert(tx.conn(), &new, &hash).await? {
                store::queue_send(tx.conn(), &act, 1).await?;
                tx.append_one(self.event(ACT_REQUESTED, &act, &act.actor))
                    .await?;
                return Ok(Enqueued::New(act));
            }
            if let Some(act) = store::by_key(tx.conn(), &new.key).await? {
                if new.key.starts_with(BUCKET)
                    && (act.state == FAILED || act.state == CANCELLED)
                    && hops + 1 < BUCKET_FAILS
                {
                    hops += 1;
                    new.key = format!("{base}:{hops}");
                    tries -= 1;
                    continue;
                }
                return if act.request_hash == hash {
                    Ok(Enqueued::Same(act))
                } else {
                    Err(EnqueueError::Mismatch(Box::new(act)))
                };
            }
            if let Some(open) = &new.open_key
                && let Some(act) = store::open_by_key(tx.conn(), open).await?
            {
                return Ok(Enqueued::Open(act));
            }
        }
        Err(EnqueueError::Db(sqlx::Error::Protocol(
            "the act's keys changed hands three times in a row".to_string(),
        )))
    }

    /// The work of a send's job: send a pending act once. An act its job finds `sending` was in
    /// hand of a run that lost its lease: it is unknown now. Returns the job's line. While the
    /// workspace is held after a restore a pending act is not taken: it stays pending
    /// ([`HELD`]).
    pub async fn send(&self, id: i64) -> Result<String, String> {
        self.send_unless_held(id).await.map(|(line, _)| line)
    }

    /// [`Outbox::send`], and whether the act was left pending because the workspace is held.
    async fn send_unless_held(&self, id: i64) -> Result<(String, bool), String> {
        let Some(act) = store::get(&self.pool, id).await.map_err(db)? else {
            return Ok(("No such act".to_string(), false));
        };
        match act.state.as_str() {
            PENDING => {
                if crate::hold::held(&self.pool).await.map_err(db)?.is_some() {
                    return Ok((HELD.to_string(), true));
                }
                self.deliver_now(act).await.map(|line| (line, false))
            }
            SENDING => self.lost(&act).await.map(|line| (line, false)),
            state => Ok((format!("Already {state}"), false)),
        }
    }

    /// A held send's job back on its queue, its attempt returned, due after [`HELD_WAIT`]; due
    /// at once when a resume committed meanwhile. The hold is read under a share lock in the same
    /// transaction: a resume that commits after it waits for this commit, then brings the job
    /// forward ([`crate::hold::resume`]). The job stays queued, so the sweep leaves its act.
    async fn wait_for_resume(&self, cx: &Cx) -> Result<(), String> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let still = crate::hold::held_locked(&mut *tx).await.map_err(db)?;
        let wait = if still.is_some() {
            HELD_WAIT
        } else {
            Duration::ZERO
        };
        match cx
            .lease
            .defer_and_commit(tx, wait, HELD, crate::hold::WAITING)
            .await
        {
            Ok(()) => Ok(()),
            // The job is not this run's any more: its next run looks again.
            Err(LeaseError::Lost) => Ok(()),
            Err(LeaseError::Db(e)) => Err(db(e)),
        }
    }

    async fn deliver_now(&self, act: Act) -> Result<String, String> {
        let Some(d) = self.of(&act) else {
            return self
                .refuse(&act, "No delivery for this action", UNAVAILABLE)
                .await;
        };
        if let Some(held) = d.held(&act) {
            return self.refuse(&act, &held.error, &held.class).await;
        }
        // A key's act goes out only while the key may still ask it: it was granted at its route,
        // and is asked again here for every act it set off (a run's hand-off, its hand-back).
        if let Some(held) = Self::key_hold(&self.pool, &act.actor, d.need(&act))
            .await
            .map_err(db)?
        {
            return self.refuse(&act, &held.error, &held.class).await;
        }
        // The compare and set: one worker sends it.
        let Some(taken) = store::take(&self.pool, act.id).await.map_err(db)? else {
            return Ok("Taken elsewhere".to_string());
        };
        let delivered = d.send(&taken).await;
        let plan = d.plan(&taken);
        let (to, result, error, class) = match delivered {
            Delivered::Answered(v) => {
                let to = if plan.confirm.by_answer() {
                    CONFIRMED
                } else {
                    SENT
                };
                (to, Some(v), None, None)
            }
            Delivered::No {
                error,
                class,
                result,
            } => (FAILED, result, Some(error), Some(class)),
            Delivered::Unknown { error, result } => {
                (UNKNOWN, result, Some(error), Some(UNKNOWN.to_string()))
            }
        };
        let mut tx = self.journal.begin(&self.pool).await.map_err(db)?;
        let moved = store::moved(
            tx.conn(),
            taken.id,
            &[SENDING],
            to,
            Move {
                result: result.as_ref(),
                error: error.as_deref(),
                class: class.as_deref(),
                // A service that refuses a repeat itself holds the act now: its key is free. An
                // act sent again when absent keeps it: a resend meets no newer act.
                free_key: to == SENT
                    && plan.hold == Hold::UntilAnswered
                    && plan.resend == Resend::Never,
            },
        )
        .await
        .map_err(db)?;
        let Some(after) = moved else {
            tracing::warn!(target: "singularr::outbox", act = taken.id, "the answer came after the act left sending: a read settles it");
            return Ok("Answer came late".to_string());
        };
        let kinds: &[&str] = match to {
            CONFIRMED => &[ACT_SENT, ACT_CONFIRMED],
            SENT => &[ACT_SENT],
            FAILED => &[ACT_FAILED],
            _ => &[ACT_UNKNOWN],
        };
        for kind in kinds {
            tx.append_one(self.event(kind, &after, &after.actor))
                .await
                .map_err(db)?;
        }
        if to == SENT || to == UNKNOWN {
            first_read(tx.conn(), &after, &plan).await.map_err(db)?;
        }
        d.changed(&mut tx, &after).await.map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(line(&after))
    }

    /// A pending act that is not sent: failed with why, before anything went out.
    async fn refuse(&self, act: &Act, why: &str, class: &str) -> Result<String, String> {
        let mut tx = self.journal.begin(&self.pool).await.map_err(db)?;
        let moved = store::moved(
            tx.conn(),
            act.id,
            &[PENDING],
            FAILED,
            Move {
                result: None,
                error: Some(why),
                class: Some(class),
                free_key: false,
            },
        )
        .await
        .map_err(db)?;
        let Some(after) = moved else {
            return Ok("Taken elsewhere".to_string());
        };
        tx.append_one(self.event(ACT_FAILED, &after, &after.actor))
            .await
            .map_err(db)?;
        if let Some(d) = self.of(&after) {
            d.changed(&mut tx, &after).await.map_err(db)?;
        }
        tx.commit().await.map_err(db)?;
        Ok(line(&after))
    }

    /// An act its send's job finds `sending`: a run took it and recorded no answer. Its lease ran
    /// out, its process stopped or the write of its answer failed. The call may have gone out: the
    /// act is unknown. Reads follow.
    async fn lost(&self, act: &Act) -> Result<String, String> {
        let mut tx = self.journal.begin(&self.pool).await.map_err(db)?;
        let moved = store::moved(
            tx.conn(),
            act.id,
            &[SENDING],
            UNKNOWN,
            Move {
                result: None,
                error: Some("No answer recorded"),
                class: Some(UNRECORDED),
                free_key: false,
            },
        )
        .await
        .map_err(db)?;
        let Some(after) = moved else {
            return Ok("Settled meanwhile".to_string());
        };
        tx.append_one(self.event(ACT_UNKNOWN, &after, &after.actor))
            .await
            .map_err(db)?;
        if let Some(d) = self.of(&after) {
            first_read(tx.conn(), &after, &d.plan(&after))
                .await
                .map_err(db)?;
            d.changed(&mut tx, &after).await.map_err(db)?;
        }
        tx.commit().await.map_err(db)?;
        Ok("Unconfirmed: no answer recorded".to_string())
    }

    /// The work of a read's job: the `read`th read after the act's `send`th send, its waits
    /// counted from the send's start.
    pub async fn confirm(&self, id: i64, send: i32, read: u32) -> Result<String, String> {
        self.confirm_from(id, send, read, None).await
    }

    /// [`Outbox::confirm`] with its waits counted from `base`: the end of the send, as the read's
    /// job carries it. `None`: from the send's start.
    pub async fn confirm_from(
        &self,
        id: i64,
        send: i32,
        read: u32,
        base: Option<DateTime<Utc>>,
    ) -> Result<String, String> {
        let Some(act) = store::get(&self.pool, id).await.map_err(db)? else {
            return Ok("No such act".to_string());
        };
        if act.state != SENT && act.state != UNKNOWN {
            return Ok(format!("Already {}", act.state));
        }
        if act.attempts != send {
            return Ok("A later send has reads of its own".to_string());
        }
        let Some(d) = self.of(&act) else {
            return Ok("No delivery for this action".to_string());
        };
        let plan = d.plan(&act);
        let Some((first, every, window)) = plan.confirm.reads() else {
            return Ok("Confirmed by its answer".to_string());
        };
        let found = match d.confirm(&act).await {
            Ok(found) => found,
            Err(e) => {
                tracing::warn!(target: "singularr::outbox", act = id, error = %e, "a read of an act failed: it counts as not seen yet");
                Confirmation::NotYet
            }
        };
        match found {
            Confirmation::Done(value) => {
                return match self.found(id, value).await.map_err(db)? {
                    Some(after) => Ok(line(&after)),
                    None => Ok("Settled meanwhile".to_string()),
                };
            }
            // A clear no at a read: never sent again.
            Confirmation::Failed(why) => return self.fail_open(&act, &d, &why, REFUSED).await,
            _ => {}
        }
        let since = base.unwrap_or(act.sent_at.unwrap_or(act.created_at));
        let elapsed = (Utc::now() - since).to_std().unwrap_or_default();
        let next = next_read(first, every, read);
        if read < READS && next <= window {
            let mut tx = self.journal.begin(&self.pool).await.map_err(db)?;
            store::queue_read(
                tx.conn(),
                &act,
                send,
                read + 1,
                next.saturating_sub(elapsed),
                since,
            )
            .await
            .map_err(db)?;
            tx.commit().await.map_err(db)?;
            return Ok(format!("Not seen yet: read {read} of {READS}"));
        }
        // A read that cannot tell decides nothing: a sent act that holds its key is unknown now,
        // its key held. An unknown one waits for the owner. A sent act without a key stays sent.
        if found == Confirmation::NotYet && act.state == SENT && act.open_key.is_some() {
            return self.unseen(&act, Some(&d)).await;
        }
        match (found, plan.resend) {
            (Confirmation::Absent, Resend::WhenAbsent) if act.attempts < SENDS => {
                self.again(&act, &d).await
            }
            (Confirmation::Absent, _) => {
                let why = d.not_done(&act);
                self.fail_open(&act, &d, &why, ABSENT).await
            }
            (Confirmation::Differs(_), Resend::WhenAbsent) if act.attempts < SENDS => {
                self.again(&act, &d).await
            }
            (Confirmation::Differs(why), _) => self.fail_open(&act, &d, &why, ABSENT).await,
            _ => Ok(format!(
                "Not seen after {read} reads: it stays {}",
                act.state
            )),
        }
    }

    /// An act a read proved absent at its last read, of an action sent again when absent: pending
    /// again, its next send queued. It held its open key all along: no newer act took it.
    async fn again(&self, act: &Act, d: &Arc<dyn Deliver>) -> Result<String, String> {
        let mut tx = self.journal.begin(&self.pool).await.map_err(db)?;
        let moved = store::moved(
            tx.conn(),
            act.id,
            &[SENT, UNKNOWN],
            PENDING,
            Move::default(),
        )
        .await
        .map_err(db)?;
        let Some(after) = moved else {
            return Ok("Settled meanwhile".to_string());
        };
        store::queue_send(tx.conn(), &after, after.attempts + 1)
            .await
            .map_err(db)?;
        tx.append_one(self.event(ACT_RESENT, &after, &after.actor))
            .await
            .map_err(db)?;
        d.changed(&mut tx, &after).await.map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok("Absent: sent again".to_string())
    }

    /// A sent act that holds its key, unknown now: its last read did not see it. The sweep makes
    /// one unknown too when no job of its own will move it. Its key holds. It needs the owner's
    /// look.
    async fn unseen(&self, act: &Act, d: Option<&Arc<dyn Deliver>>) -> Result<String, String> {
        let words = d.map_or_else(|| "Not seen".to_string(), |d| d.not_seen(act));
        let mut tx = self.journal.begin(&self.pool).await.map_err(db)?;
        let moved = store::moved(
            tx.conn(),
            act.id,
            &[SENT],
            UNKNOWN,
            Move {
                result: None,
                error: Some(&words),
                class: Some(UNSEEN),
                free_key: false,
            },
        )
        .await
        .map_err(db)?;
        let Some(after) = moved else {
            return Ok("Settled meanwhile".to_string());
        };
        tx.append_one(self.event(ACT_UNKNOWN, &after, &after.actor))
            .await
            .map_err(db)?;
        if let Some(d) = d {
            d.changed(&mut tx, &after).await.map_err(db)?;
        }
        tx.commit().await.map_err(db)?;
        Ok("Unconfirmed: not seen".to_string())
    }

    /// Settle the open acts no job of their own will move: unchanged for `after`, without a
    /// queued or running send or read. A pending one fails before anything went out. A sending
    /// one has no answer recorded: unknown. A sent one that holds its key is unknown, its key
    /// held. `limit` acts at most. How many it settled.
    pub async fn sweep(&self, after: Duration, limit: i64) -> Result<u64, String> {
        let left = store::stranded(&self.pool, after, limit)
            .await
            .map_err(db)?;
        let mut settled = 0;
        for act in left {
            let d = self.of(&act);
            let line = match act.state.as_str() {
                PENDING => self.refuse(&act, "Never sent", STRANDED).await?,
                SENDING => self.lost(&act).await?,
                _ => self.unseen(&act, d.as_ref()).await?,
            };
            tracing::warn!(target: "singularr::outbox", act = act.id, state = %act.state, line = %line, "an open act without a job of its own was settled");
            settled += 1;
        }
        Ok(settled)
    }

    /// An act a read proved absent at its last read: failed. `why` and `class` say why.
    async fn fail_open(
        &self,
        act: &Act,
        d: &Arc<dyn Deliver>,
        why: &str,
        class: &str,
    ) -> Result<String, String> {
        let mut tx = self.journal.begin(&self.pool).await.map_err(db)?;
        let moved = store::moved(
            tx.conn(),
            act.id,
            &[SENT, UNKNOWN],
            FAILED,
            Move {
                result: None,
                error: Some(why),
                class: Some(class),
                free_key: false,
            },
        )
        .await
        .map_err(db)?;
        let Some(after) = moved else {
            return Ok("Settled meanwhile".to_string());
        };
        tx.append_one(self.event(ACT_FAILED, &after, &after.actor))
            .await
            .map_err(db)?;
        d.changed(&mut tx, &after).await.map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(line(&after))
    }

    /// An act that was sent or is unknown, found done by a read: confirmed. What the read found
    /// goes under its result's `confirmed`. A read made elsewhere confirms it the same way: the
    /// processing pass reads the services' runs. `None` when the act was neither sent nor unknown.
    pub async fn found(&self, id: i64, value: Value) -> Result<Option<Act>, sqlx::Error> {
        let mut tx = self.journal.begin(&self.pool).await?;
        let Some(act) = store::get(tx.conn(), id).await? else {
            return Ok(None);
        };
        let mut result = match act.result.clone() {
            Some(Value::Object(m)) => m,
            _ => Map::new(),
        };
        result.insert("confirmed".to_string(), value);
        let result = Value::Object(result);
        let moved = store::moved(
            tx.conn(),
            id,
            &[SENT, UNKNOWN],
            CONFIRMED,
            Move {
                result: Some(&result),
                error: None,
                class: None,
                free_key: false,
            },
        )
        .await?;
        let Some(after) = moved else {
            return Ok(None);
        };
        tx.append_one(self.event(ACT_CONFIRMED, &after, &after.actor))
            .await?;
        if let Some(d) = self.of(&after) {
            d.changed(&mut tx, &after).await?;
        }
        tx.commit().await?;
        Ok(Some(after))
    }

    /// Cancel a pending act before a worker takes it: the owner's. `None` when it is not pending.
    pub async fn cancel(&self, id: i64, actor: &str) -> Result<Option<Act>, sqlx::Error> {
        let mut tx = self.journal.begin(&self.pool).await?;
        let moved = store::moved(
            tx.conn(),
            id,
            &[PENDING],
            CANCELLED,
            Move {
                result: None,
                error: Some("Cancelled"),
                class: Some(CANCELLED),
                free_key: false,
            },
        )
        .await?;
        let Some(after) = moved else {
            return Ok(None);
        };
        store::cancel_sends(tx.conn(), id).await?;
        tx.append_one(self.event(ACT_CANCELLED, &after, actor))
            .await?;
        if let Some(d) = self.of(&after) {
            d.changed(&mut tx, &after).await?;
        }
        tx.commit().await?;
        Ok(Some(after))
    }

    /// Settle an unknown act by hand as done: the owner's word that the service took it. It is
    /// confirmed (class [`DONE_BY_HAND`]), its key is free and its delivery hears of it like of
    /// any confirmation. The event names the owner. `None` when it is not unknown.
    pub async fn done_by_hand(&self, id: i64, actor: &str) -> Result<Option<Act>, sqlx::Error> {
        let mut tx = self.journal.begin(&self.pool).await?;
        let Some(act) = store::get(tx.conn(), id).await? else {
            return Ok(None);
        };
        if self
            .of(&act)
            .is_some_and(|delivery| !delivery.accepts_manual_confirmation(&act))
            || self.waits_for_reads(tx.conn(), &act).await?
        {
            return Ok(None);
        }
        let mut result = match act.result.clone() {
            Some(Value::Object(m)) => m,
            _ => Map::new(),
        };
        result.insert("confirmed".to_string(), json!({"by": actor}));
        let result = Value::Object(result);
        let moved = store::moved(
            tx.conn(),
            id,
            &[UNKNOWN],
            CONFIRMED,
            Move {
                result: Some(&result),
                error: None,
                class: Some(DONE_BY_HAND),
                free_key: false,
            },
        )
        .await?;
        let Some(after) = moved else {
            return Ok(None);
        };
        tx.append_one(self.event(ACT_CONFIRMED, &after, actor))
            .await?;
        if let Some(d) = self.of(&after) {
            d.changed(&mut tx, &after).await?;
        }
        tx.commit().await?;
        Ok(Some(after))
    }

    /// Settle an unknown act by hand as not sent: the owner's. It fails. `None` when it is not
    /// unknown.
    pub async fn not_sent(&self, id: i64, actor: &str) -> Result<Option<Act>, sqlx::Error> {
        let mut tx = self.journal.begin(&self.pool).await?;
        let Some(act) = store::get(tx.conn(), id).await? else {
            return Ok(None);
        };
        if self
            .of(&act)
            .is_some_and(|delivery| !delivery.accepts_manual_failure(&act))
            || self.waits_for_reads(tx.conn(), &act).await?
        {
            return Ok(None);
        }
        let moved = store::moved(
            tx.conn(),
            id,
            &[UNKNOWN],
            FAILED,
            Move {
                result: None,
                error: Some("Not sent"),
                class: Some(BY_HAND),
                free_key: false,
            },
        )
        .await?;
        let Some(after) = moved else {
            return Ok(None);
        };
        tx.append_one(self.event(ACT_FAILED, &after, actor)).await?;
        if let Some(d) = self.of(&after) {
            d.changed(&mut tx, &after).await?;
        }
        tx.commit().await?;
        Ok(Some(after))
    }
}

/// Queue the first read after a send, for an act confirmed by a read. The reads count from now:
/// the end of the send.
async fn first_read(conn: &mut PgConnection, act: &Act, plan: &Plan) -> Result<(), sqlx::Error> {
    if let Some((first, _, _)) = plan.confirm.reads() {
        store::queue_read(conn, act, act.attempts, 1, first, Utc::now()).await?;
    }
    Ok(())
}

/// How the jobs of the acts are tried again after a run that failed (a database that did not
/// answer): soon. A send is never made twice: its compare and set holds.
fn retry() -> Retry {
    Retry {
        base: Duration::from_secs(5),
        cap: Duration::from_secs(300),
        attempts: SEND_ATTEMPTS,
    }
}

fn payload_number(cx: &Cx, key: &str) -> Option<i64> {
    cx.job.payload.get(key).and_then(Value::as_i64)
}

/// `act.send`: one act's send ([`Outbox::send`]).
pub struct SendJob(pub Arc<Outbox>);

#[async_trait]
impl Handler for SendJob {
    async fn run(&self, cx: Cx) -> Result<Done, Failed> {
        let id = payload_number(&cx, "act").ok_or_else(|| Failed::from("the job names no act"))?;
        let (line, held) = self.0.send_unless_held(id).await.map_err(Failed::from)?;
        if held {
            self.0.wait_for_resume(&cx).await.map_err(Failed::from)?;
        }
        Ok(Done::from(line))
    }

    fn retry(&self) -> Retry {
        retry()
    }
}

/// `act.sweep`: the open acts no job of their own will move, settled ([`Outbox::sweep`]).
pub struct SweepJob(pub Arc<Outbox>);

#[async_trait]
impl Handler for SweepJob {
    async fn run(&self, _cx: Cx) -> Result<Done, Failed> {
        self.0
            .sweep(SWEEP_AFTER, SWEEP_MAX)
            .await
            .map(|n| Done::from(format!("Settled {n}")))
            .map_err(Failed::from)
    }
}

/// `act.confirm`: one read of an act ([`Outbox::confirm`]).
pub struct ConfirmJob(pub Arc<Outbox>);

#[async_trait]
impl Handler for ConfirmJob {
    async fn run(&self, cx: Cx) -> Result<Done, Failed> {
        let id = payload_number(&cx, "act").ok_or_else(|| Failed::from("the job names no act"))?;
        let send = payload_number(&cx, "send").unwrap_or(1);
        let read = payload_number(&cx, "read").unwrap_or(1);
        let base = payload_number(&cx, "base").and_then(DateTime::<Utc>::from_timestamp_millis);
        self.0
            .confirm_from(
                id,
                i32::try_from(send).unwrap_or(1),
                u32::try_from(read).unwrap_or(1),
                base,
            )
            .await
            .map(Done::from)
            .map_err(Failed::from)
    }

    fn retry(&self) -> Retry {
        retry()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_hashes_the_same_whatever_the_order_of_its_keys() {
        let a = request_hash(
            "bridge",
            "send",
            &json!({"path": "/a.mkv", "flow": "audio"}),
        );
        let b = request_hash(
            "bridge",
            "send",
            &json!({"flow": "audio", "path": "/a.mkv"}),
        );
        assert_eq!(a, b);
        assert_eq!(a.len(), 64);
        assert_ne!(
            a,
            request_hash(
                "bridge",
                "send",
                &json!({"path": "/b.mkv", "flow": "audio"})
            )
        );
        assert_ne!(
            a,
            request_hash("tdarr", "send", &json!({"path": "/a.mkv", "flow": "audio"}))
        );
    }

    #[test]
    fn a_key_without_the_caller_s_holds_for_five_minutes() {
        let at = |secs: i64| DateTime::from_timestamp(1_795_000_200 + secs, 0).unwrap();
        assert_eq!(api_key("user:o@x", "k1"), "api:user:o@x:k1");
        assert_eq!(
            bucket_key("user:o@x", "h", at(0)),
            bucket_key("user:o@x", "h", at(99))
        );
        assert_ne!(
            bucket_key("user:o@x", "h", at(0)),
            bucket_key("user:o@x", "h", at(300))
        );
    }

    #[test]
    fn the_reads_wait_twice_as_long_each_time() {
        let s = Duration::from_secs;
        let at: Vec<u64> = (0..6)
            .map(|r| next_read(s(10), s(30), r).as_secs())
            .collect();
        assert_eq!(at, vec![10, 40, 100, 220, 460, 940]);
        assert_eq!(next_read(Duration::ZERO, s(30), 1).as_secs(), 30);
    }
}
