use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::Url;

// Types and their fields -----------------------------------------------------------------------

/// How the panel draws a field: one of the settings kit's types.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    Url,
    Text,
    Secret,
    Number,
    Select,
    List,
}

impl Input {
    pub fn as_str(self) -> &'static str {
        match self {
            Input::Url => "url",
            Input::Text => "text",
            Input::Secret => "secret",
            Input::Number => "number",
            Input::Select => "select",
            Input::List => "list",
        }
    }
}

/// How the server reads a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    /// An `http` or `https` address with a host.
    Url,
    /// A host name or an IP address.
    Host,
    /// A port, 1 to 65535.
    Port,
    /// One of the field's options.
    Choice,
    /// `Name <address>`, or an address.
    Mailbox,
    /// One address or more.
    Mailboxes,
    /// Letters, digits, `-` and `_`, at most 64: an ntfy topic.
    Topic,
    /// Text without spaces: a token, a key, a chat.
    Word,
    /// A Matrix room's own ID, which starts with `!`. An alias (`#room`) takes no message.
    Room,
    /// An Apprise server's address up to a configuration's key: `.../notify/<key>`.
    Notify,
    /// A user-managed HMAC key, independent of the bearer credential.
    SigningKey,
}

/// A value a field holds when nothing was given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fallback {
    Text(&'static str),
    Int(i64),
}

impl Fallback {
    pub fn json(self) -> Value {
        match self {
            Fallback::Text(text) => json!(text),
            Fallback::Int(n) => json!(n),
        }
    }
}

/// One field of a type of channel.
#[derive(Debug, Clone, Copy)]
pub struct Field {
    pub key: &'static str,
    pub label: &'static str,
    pub input: Input,
    pub shape: Shape,
    pub required: bool,
    pub placeholder: Option<&'static str>,
    pub help: Option<&'static str>,
    /// For a select: each value with its label.
    pub options: &'static [(&'static str, &'static str)],
    pub default: Option<Fallback>,
    /// Part of where the channel sends: a stored secret goes there only while it stays.
    pub destination: bool,
    /// Who sends the message or who it is for (an email's user, sender and recipients, ntfy's
    /// topic, Telegram's chat, Pushover's user key): for a key's change or test, part of the
    /// destination as well.
    pub recipient: bool,
}

impl Field {
    const fn new(key: &'static str, label: &'static str, input: Input, shape: Shape) -> Field {
        Field {
            key,
            label,
            input,
            shape,
            required: false,
            placeholder: None,
            help: None,
            options: &[],
            default: None,
            destination: false,
            recipient: false,
        }
    }

    const fn required(mut self) -> Field {
        self.required = true;
        self
    }

    const fn placeholder(mut self, text: &'static str) -> Field {
        self.placeholder = Some(text);
        self
    }

    const fn help(mut self, text: &'static str) -> Field {
        self.help = Some(text);
        self
    }

    const fn options(mut self, options: &'static [(&'static str, &'static str)]) -> Field {
        self.options = options;
        self
    }

    const fn default(mut self, value: Fallback) -> Field {
        self.default = Some(value);
        self
    }

    const fn destination(mut self) -> Field {
        self.destination = true;
        self
    }

    const fn recipient(mut self) -> Field {
        self.recipient = true;
        self
    }

    /// Write-only: never in an answer, a journal event or a log line.
    pub fn is_secret(&self) -> bool {
        self.input == Input::Secret
    }
}

const SECURITY: &[(&str, &str)] = &[("none", "None"), ("starttls", "STARTTLS"), ("tls", "TLS")];

const SLACK: &[Field] = &[Field::new("url", "Webhook URL", Input::Secret, Shape::Url)
    .required()
    .destination()
    .placeholder("https://hooks.slack.com/services/...")];

const DISCORD: &[Field] = &[Field::new("url", "Webhook URL", Input::Secret, Shape::Url)
    .required()
    .destination()
    .placeholder("https://discord.com/api/webhooks/...")];

const EMAIL: &[Field] = &[
    Field::new("host", "SMTP host", Input::Text, Shape::Host)
        .required()
        .destination()
        .placeholder("smtp.example.com"),
    Field::new("port", "Port", Input::Number, Shape::Port)
        .required()
        .destination()
        .default(Fallback::Int(587)),
    Field::new("security", "Security", Input::Select, Shape::Choice)
        .required()
        .destination()
        .options(SECURITY)
        .default(Fallback::Text("starttls")),
    Field::new("user", "User", Input::Text, Shape::Word).recipient(),
    Field::new("password", "Password", Input::Secret, Shape::Word),
    Field::new("from", "From", Input::Text, Shape::Mailbox)
        .required()
        .recipient()
        .placeholder("Singularr <singularr@example.com>"),
    Field::new("to", "Recipients", Input::List, Shape::Mailboxes)
        .required()
        .recipient()
        .placeholder("name@example.com"),
];

const WEBHOOK: &[Field] = &[
    Field::new("url", "URL", Input::Secret, Shape::Url)
        .required()
        .destination()
        .placeholder("https://example.com/hooks/singularr"),
    Field::new("secret", "Bearer token", Input::Secret, Shape::Word)
        .help("Sent as a bearer token in the Authorization header"),
    Field::new(
        "signingSecret",
        "Signing secret",
        Input::Secret,
        Shape::SigningKey,
    )
    .help("Use a separate random key of at least 32 bytes to sign each delivery with HMAC-SHA256"),
];

const NTFY: &[Field] = &[
    Field::new("server", "Server", Input::Url, Shape::Url)
        .required()
        .destination()
        .default(Fallback::Text("https://ntfy.sh")),
    Field::new("topic", "Topic", Input::Text, Shape::Topic)
        .required()
        .recipient(),
    Field::new("token", "Access token", Input::Secret, Shape::Word),
];

const TELEGRAM: &[Field] = &[
    Field::new("token", "Bot token", Input::Secret, Shape::Word).required(),
    Field::new("chat", "Chat ID", Input::Text, Shape::Word)
        .required()
        .recipient()
        .placeholder("-1001234567890"),
];

const PUSHOVER: &[Field] = &[
    Field::new("token", "Application token", Input::Secret, Shape::Word).required(),
    Field::new("user", "User key", Input::Secret, Shape::Word)
        .required()
        .recipient(),
];

const GOTIFY: &[Field] = &[
    Field::new("server", "Server", Input::Url, Shape::Url)
        .required()
        .destination()
        .placeholder("https://gotify.example.com"),
    Field::new("token", "Application token", Input::Secret, Shape::Word).required(),
];

const TEAMS: &[Field] = &[
    Field::new("url", "Workflow address", Input::Secret, Shape::Url)
        .required()
        .destination()
        .placeholder("https://...")
        .help("Make a workflow in Teams that posts to a channel when a webhook request arrives"),
];

const MATRIX: &[Field] = &[
    Field::new("server", "Homeserver", Input::Url, Shape::Url)
        .required()
        .destination()
        .placeholder("https://matrix.example.org"),
    Field::new("room", "Room ID", Input::Text, Shape::Room)
        .required()
        .recipient()
        .placeholder("!abcdef:example.org")
        .help("In the room's settings, under Advanced. The account has to be in the room"),
    Field::new("token", "Access token", Input::Secret, Shape::Word).required(),
];

const PUSHBULLET: &[Field] = &[
    Field::new("token", "Access token", Input::Secret, Shape::Word).required(),
    Field::new("tag", "Channel tag", Input::Text, Shape::Word)
        .recipient()
        .help("Empty: every device of the account"),
];

const APPRISE: &[Field] = &[
    Field::new("url", "Notify address", Input::Secret, Shape::Notify)
        .required()
        .destination()
        .placeholder("https://apprise.example.com/notify/media")
        .help("A server of your own that passes messages on to any service it knows"),
    Field::new("tag", "Tag", Input::Text, Shape::Word)
        .recipient()
        .help("Empty: every service of the configuration"),
    Field::new("user", "User", Input::Text, Shape::Word).recipient(),
    Field::new("password", "Password", Input::Secret, Shape::Word),
];

/// A device that turned its notices on (Web Push). Its browser gives these: nobody types them.
const PUSH: &[Field] = &[
    Field::new("endpoint", "Address", Input::Secret, Shape::Url)
        .required()
        .destination(),
    Field::new("p256dh", "Key", Input::Secret, Shape::Word).required(),
    Field::new("auth", "Secret", Input::Secret, Shape::Word).required(),
    // The address of the page it was turned on from.
    Field::new("origin", "Turned on at", Input::Text, Shape::Word).required(),
    // The SHA-256 of `endpoint`: how a browser finds itself in the list.
    Field::new("mark", "Mark", Input::Text, Shape::Word).required(),
];

/// The hosts the page's content policy allows artwork from (`img-src` in `client.rs`). An image
/// a message shows is kept only from these.
pub const ARTWORK_HOSTS: [&str; 2] = ["image.tmdb.org", "artworks.thetvdb.com"];

/// Whether a message may show an image from this address: `https` on an artwork host.
pub fn artwork(url: &str) -> bool {
    Url::parse(url).is_ok_and(|u| {
        u.scheme() == "https"
            && u.port().is_none()
            && u.host_str().is_some_and(|h| ARTWORK_HOSTS.contains(&h))
    })
}

/// Where Telegram's bots post.
pub const TELEGRAM_API: &str = "https://api.telegram.org";
/// Where Pushover takes a message.
pub const PUSHOVER_MESSAGES: &str = "https://api.pushover.net/1/messages.json";
/// Where Pushbullet takes a message.
pub const PUSHBULLET_PUSHES: &str = "https://api.pushbullet.com/v2/pushes";

/// A type of channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ChannelType {
    Slack,
    Discord,
    Email,
    Webhook,
    Ntfy,
    Telegram,
    Pushover,
    Gotify,
    /// Microsoft Teams, through a workflow that starts from a webhook.
    Teams,
    Matrix,
    Pushbullet,
    /// An Apprise server of one's own, which passes the message on.
    Apprise,
    /// One device: a browser, or Singularr installed as an app.
    Push,
}

impl ChannelType {
    /// In the order the panel lists them.
    pub const ALL: [ChannelType; 13] = [
        ChannelType::Slack,
        ChannelType::Discord,
        ChannelType::Email,
        ChannelType::Webhook,
        ChannelType::Ntfy,
        ChannelType::Telegram,
        ChannelType::Pushover,
        ChannelType::Gotify,
        ChannelType::Teams,
        ChannelType::Matrix,
        ChannelType::Pushbullet,
        ChannelType::Apprise,
        ChannelType::Push,
    ];

    /// Added by the device itself, from its own browser: no form adds one, and its address and
    /// keys never change.
    pub fn is_device(self) -> bool {
        self == ChannelType::Push
    }

    pub fn as_str(self) -> &'static str {
        self.registration().id
    }

    pub fn parse(text: &str) -> Option<ChannelType> {
        let text = text.trim();
        ChannelType::ALL
            .into_iter()
            .find(|t| t.as_str().eq_ignore_ascii_case(text))
    }

    pub fn label(self) -> &'static str {
        self.registration().label
    }

    pub fn fields(self) -> &'static [Field] {
        self.registration().fields
    }
}

// Events ---------------------------------------------------------------------------------------

/// How an event reads: the color a message carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Ok,
    Info,
    Warn,
    Bad,
    Proc,
}

impl Tone {
    /// The theme's color of the tone, as a number: Discord's embed color.
    pub fn color(self) -> u32 {
        match self {
            Tone::Ok => 0xa9b665,
            Tone::Info => 0x5daeff,
            Tone::Warn => 0xd8a657,
            Tone::Bad => 0xe66e6e,
            Tone::Proc => 0xb4a0dc,
        }
    }
}

/// One event a channel can subscribe to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EventSpec {
    /// The journal's page word where it has one: `file.upgraded`.
    pub id: &'static str,
    pub group: &'static str,
    pub label: &'static str,
    pub tone: Tone,
}

const fn ev(id: &'static str, group: &'static str, label: &'static str, tone: Tone) -> EventSpec {
    EventSpec {
        id,
        group,
        label,
        tone,
    }
}

/// The groups of events, in the panel's order.
pub const GROUPS: &[(&str, &str)] = &[
    ("requests", "Requests"),
    ("downloads", "Downloads"),
    ("library", "Library"),
    ("processing", "Processing"),
    ("system", "System"),
];

/// Every event a channel can subscribe to, by group.
pub const EVENTS: &[EventSpec] = &[
    ev(
        "request.updates",
        "requests",
        "Singularr request updates",
        Tone::Info,
    ),
    ev("request.created", "requests", "Request created", Tone::Info),
    ev(
        "request.approved",
        "requests",
        "Request approved",
        Tone::Info,
    ),
    ev(
        "request.declined",
        "requests",
        "Request declined",
        Tone::Warn,
    ),
    ev(
        "request.available",
        "requests",
        "Request available",
        Tone::Ok,
    ),
    ev("request.failed", "requests", "Request failed", Tone::Bad),
    ev("download.added", "downloads", "Download added", Tone::Info),
    ev(
        "download.completed",
        "downloads",
        "Download completed",
        Tone::Ok,
    ),
    ev(
        "download.attention",
        "downloads",
        "Download needs attention",
        Tone::Bad,
    ),
    ev(
        "download.failed",
        "downloads",
        "Download failed",
        Tone::Warn,
    ),
    ev(
        "download.orphaned",
        "downloads",
        "Download orphaned",
        Tone::Warn,
    ),
    ev("title.added", "library", "Title added", Tone::Ok),
    ev("file.added", "library", "File imported", Tone::Ok),
    ev("file.upgraded", "library", "File upgraded", Tone::Ok),
    ev("file.removed", "library", "File removed", Tone::Warn),
    ev(
        "demand.reported",
        "processing",
        "Title demand reported",
        Tone::Info,
    ),
    ev("processing.sent", "processing", "Run sent", Tone::Proc),
    ev(
        "processing.finished",
        "processing",
        "Run finished",
        Tone::Proc,
    ),
    ev(
        "processing.failed",
        "processing",
        "Run failed or refused",
        Tone::Bad,
    ),
    ev("processing.stuck", "processing", "Run stuck", Tone::Bad),
    ev(
        "integration.down",
        "system",
        "Integration offline",
        Tone::Bad,
    ),
    ev(
        "integration.up",
        "system",
        "Integration back online",
        Tone::Ok,
    ),
    ev("integration.access", "system", "Access changed", Tone::Warn),
    ev(
        "act.unconfirmed",
        "system",
        "Action unconfirmed",
        Tone::Warn,
    ),
    ev("act.failed", "system", "Action failed", Tone::Bad),
];

/// What a device is told until its owner chooses: what waits for someone, and what broke.
pub const DEVICE_EVENTS: [&str; 7] = [
    "request.created",
    "request.failed",
    "download.attention",
    "processing.stuck",
    "processing.failed",
    "integration.down",
    "act.failed",
];

/// The event of a test message: no channel subscribes to it.
pub const TEST: &str = "test";
/// The event of a message that stands for several held ones: no channel subscribes to it.
pub const SUMMARY: &str = "summary";

/// The kinds a channel may narrow to.
pub const KINDS: &[(&str, &str)] = &[("movie", "Movies"), ("show", "Shows")];

pub fn event(id: &str) -> Option<&'static EventSpec> {
    EVENTS.iter().find(|e| e.id == id)
}

/// The words of an event: its label, `Summary`, or `Test message`.
pub fn label_of(id: &str) -> &'static str {
    event(id).map(|e| e.label).unwrap_or(if id == SUMMARY {
        "Summary"
    } else {
        "Test message"
    })
}

/// The label of the group an event is in.
pub fn group_of(id: &str) -> &'static str {
    event(id)
        .and_then(|e| GROUPS.iter().find(|(g, _)| *g == e.group))
        .map(|(_, label)| *label)
        .unwrap_or(if id == SUMMARY { "All groups" } else { "Test" })
}

pub fn tone_of(id: &str) -> Tone {
    event(id).map(|e| e.tone).unwrap_or(Tone::Info)
}

// What a message is made from ------------------------------------------------------------------

/// A title as a message shows it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Card {
    /// The pages' id: `movie-603`, `show-1396`.
    pub id: Option<String>,
    /// `movie` or `show`.
    pub kind: String,
    pub title: String,
    pub year: Option<i32>,
    /// The poster's whole address.
    pub poster: Option<String>,
}

/// One fact a message names: `Quality`, `WEBDL-1080p`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Fact {
    pub label: String,
    pub value: String,
}

impl Fact {
    pub fn new(label: &str, value: impl Into<String>) -> Fact {
        Fact {
            label: label.to_string(),
            value: value.into(),
        }
    }
}

/// What every type's message is made from: one event, described. It holds no secret, so it
/// is kept with each delivery.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Notice {
    /// The event ([`EVENTS`]), or [`TEST`].
    pub event: String,
    /// The journal event's number. `None` for a test.
    #[serde(default)]
    pub seq: Option<i64>,
    pub at: DateTime<Utc>,
    /// `movie` or `show`, when the event is about one.
    #[serde(default)]
    pub kind: Option<String>,
    /// What happened, in one line: the journal's summary.
    pub summary: String,
    /// What it is about: `Breaking Bad S01E03`, an integration's name.
    pub subject: String,
    #[serde(default)]
    pub title: Option<Card>,
    #[serde(default)]
    pub facts: Vec<Fact>,
    /// The title's page, when the workspace address is set.
    #[serde(default)]
    pub link: Option<String>,
    /// The event as `GET /api/v1/journal` gives it. Null for a test.
    #[serde(default)]
    pub journal: Value,
    #[serde(default)]
    pub test: bool,
}

/// The notice of a test message to a channel.
pub fn test_notice(channel: &str, kind: ChannelType, at: DateTime<Utc>) -> Notice {
    Notice {
        event: TEST.to_string(),
        seq: None,
        at,
        kind: None,
        summary: String::new(),
        subject: channel.to_string(),
        title: None,
        facts: vec![
            Fact::new("Channel", channel),
            Fact::new("Type", kind.label()),
        ],
        link: None,
        journal: Value::Null,
        test: true,
    }
}

/// The titles or subjects a summary names of one event before it counts the rest.
const NAMED: usize = 5;
/// The lines a summary has: as many as Slack shows of a message's facts.
const LINES: usize = 10;

/// One message for several: how many there were, and for each kind of event what it was about.
/// Its number is the last event's. `link` is the workspace's own page.
pub fn summary_notice(held: &[Notice], at: DateTime<Utc>, link: Option<String>) -> Notice {
    let mut facts: Vec<Fact> = Vec::new();
    for spec in EVENTS {
        let of: Vec<&Notice> = held.iter().filter(|n| n.event == spec.id).collect();
        if of.is_empty() {
            continue;
        }
        let mut names: Vec<String> = Vec::new();
        for name in of.iter().map(|n| crate::message::about(n)) {
            if !name.is_empty() && !names.contains(&name) {
                names.push(name);
            }
        }
        let more = names.len().saturating_sub(NAMED);
        names.truncate(NAMED);
        let mut value = names.join(", ");
        if more > 0 {
            value.push_str(&format!(" and {more} more"));
        }
        facts.push(Fact {
            label: match of.len() {
                1 => spec.label.to_string(),
                n => format!("{} ({n})", spec.label),
            },
            value,
        });
    }
    if facts.len() > LINES {
        let rest = facts.split_off(LINES - 1);
        facts.push(Fact::new(
            "And",
            format!("{} other kinds of events", rest.len()),
        ));
    }
    Notice {
        event: SUMMARY.to_string(),
        seq: held.iter().filter_map(|n| n.seq).max(),
        at,
        kind: None,
        summary: String::new(),
        subject: format!("{} notifications", held.len()),
        title: None,
        facts,
        link,
        journal: Value::Null,
        test: false,
    }
}

pub struct Registration {
    pub kind: ChannelType,
    pub id: &'static str,
    pub label: &'static str,
    pub fields: &'static [Field],
    pub render: fn(&Notice) -> crate::Draft,
}

impl ChannelType {
    pub fn registration(self) -> &'static Registration {
        match self {
            Self::Slack => &Registration {
                kind: Self::Slack,
                id: "slack",
                label: "Slack",
                fields: SLACK,
                render: crate::message::slack_draft,
            },
            Self::Discord => &Registration {
                kind: Self::Discord,
                id: "discord",
                label: "Discord",
                fields: DISCORD,
                render: crate::message::discord_draft,
            },
            Self::Email => &Registration {
                kind: Self::Email,
                id: "email",
                label: "Email",
                fields: EMAIL,
                render: crate::message::email_draft,
            },
            Self::Webhook => &Registration {
                kind: Self::Webhook,
                id: "webhook",
                label: "Webhook",
                fields: WEBHOOK,
                render: crate::message::webhook_draft,
            },
            Self::Ntfy => &Registration {
                kind: Self::Ntfy,
                id: "ntfy",
                label: "ntfy",
                fields: NTFY,
                render: crate::message::ntfy_draft,
            },
            Self::Telegram => &Registration {
                kind: Self::Telegram,
                id: "telegram",
                label: "Telegram",
                fields: TELEGRAM,
                render: crate::message::telegram_draft,
            },
            Self::Pushover => &Registration {
                kind: Self::Pushover,
                id: "pushover",
                label: "Pushover",
                fields: PUSHOVER,
                render: crate::message::pushover_draft,
            },
            Self::Gotify => &Registration {
                kind: Self::Gotify,
                id: "gotify",
                label: "Gotify",
                fields: GOTIFY,
                render: crate::message::gotify_draft,
            },
            Self::Teams => &Registration {
                kind: Self::Teams,
                id: "teams",
                label: "Microsoft Teams",
                fields: TEAMS,
                render: crate::message::teams_draft,
            },
            Self::Matrix => &Registration {
                kind: Self::Matrix,
                id: "matrix",
                label: "Matrix",
                fields: MATRIX,
                render: crate::message::matrix_draft,
            },
            Self::Pushbullet => &Registration {
                kind: Self::Pushbullet,
                id: "pushbullet",
                label: "Pushbullet",
                fields: PUSHBULLET,
                render: crate::message::pushbullet_draft,
            },
            Self::Apprise => &Registration {
                kind: Self::Apprise,
                id: "apprise",
                label: "Apprise",
                fields: APPRISE,
                render: crate::message::apprise_draft,
            },
            Self::Push => &Registration {
                kind: Self::Push,
                id: "push",
                label: "Device",
                fields: PUSH,
                render: crate::message::push_draft,
            },
        }
    }
}
