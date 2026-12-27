//! The Tautulli adapter, read-only, behind [`PlayHistory`]: the media server's plays as
//! Tautulli kept them, for years, with durations, devices and delivery.
//!
//! Every call is a GET of `/api/v2` with one command from a closed list of reads
//! ([`Command`]): `get_history` (paged with `start` and `length`, one row per sitting with
//! `grouping=0`, `after` for the newest days), `get_users` (who is the owner) and
//! `get_tautulli_info` (its version). Tautulli's API also has commands that change or delete
//! things; this adapter has no way to name one.
//!
//! The key travels in the query string, as Tautulli wants it. It never reaches a log line, an
//! error or the journal: the host logs the path without the query, and every error this
//! adapter returns has the key replaced ([`Tautulli::scrubbed`]).
//!
//! Answers are read leniently: Tautulli writes numbers as numbers or as text, and an empty
//! field as `""`.

#![forbid(unsafe_code)]

use singularr_sdk::error::OutboundError;
use singularr_sdk::http::{Calls, HttpProfile, QueryEndpoint};
use singularr_sdk::kinds::{
    EngineError, EngineInfo, HistoryPage, HistoryPlay, HistoryUser, PlayHistory,
};
use singularr_sdk::manifest::{CountWords, Group, Kind, Manifest, Maturity, PassSpec, SecretSpec};
use singularr_sdk::{DateTime, NaiveDate, Utc, Value, async_trait};
use std::sync::Arc;

/// Tautulli: the media server's plays, kept for years, with durations and delivery.
pub const MANIFEST: Manifest = Manifest {
    type_id: KIND,
    name: "Tautulli",
    label: "Tautulli",
    kinds: &[Kind::PlayHistory],
    group: Group::Playback,
    role: "plays",
    description: "Play history with durations, devices and delivery",
    reads: &[
        "Play history with durations, devices and delivery",
        "Users",
        "Version",
    ],
    env_prefixes: &["TAUTULLI"],
    secret: SecretSpec {
        key: "apiKey",
        label: "API key",
        env_suffix: "API_KEY",
        optional: false,
        help: None,
    },
    takes_user: false,
    web_url: false,
    default_address: "http://tautulli:8181",
    max_instances: Some(1),
    actions: &[],
    passes: &[PassSpec {
        field: "syncEvery",
        label: "Read it every",
        setting: "jobs.plays.historyEvery",
    }],
    counts: &[CountWords {
        key: "plays",
        one: "play",
        many: "plays",
    }],
    maturity: Maturity::Stable,
    http: HttpProfile::DEFAULT,
};

/// The kind of engine Tautulli is, in the engine list.
pub const KIND: &str = "tautulli";
/// Where Tautulli's API answers, below its address.
pub const API_PATH: &str = "/api/v2";
/// Plays asked for per page, at most.
pub const PAGE_MAX: u32 = 1000;

/// The commands this adapter sends. Every one only reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    History,
    Users,
    Info,
}

impl Command {
    pub const ALL: [Command; 3] = [Command::History, Command::Users, Command::Info];

    pub fn name(self) -> &'static str {
        match self {
            Command::History => "get_history",
            Command::Users => "get_users",
            Command::Info => "get_tautulli_info",
        }
    }
}

/// The calls Tautulli is sent: a GET of its API with one of the read commands, and nothing
/// else. Tautulli's API also takes, as GETs, commands that change or delete things (it ends
/// sessions, deletes history, restarts). The host restricts the endpoint to the listed commands.
pub fn calls() -> Calls {
    let commands: Vec<&str> = Command::ALL.iter().map(|c| c.name()).collect();
    Calls::default().get_when(API_PATH, "cmd", &commands)
}

/// The host authenticates the fixed read endpoint and removes key material from errors.
pub trait Endpoint: QueryEndpoint {
    fn scrubbed(&self, text: &str) -> String;
}

pub struct Registration {
    pub manifest: &'static Manifest,
    pub calls: fn() -> Calls,
    pub connect: fn(String, Arc<dyn Endpoint>) -> Tautulli,
}
pub const REGISTRATION: Registration = Registration {
    manifest: &MANIFEST,
    calls,
    connect: Tautulli::new,
};

pub struct Tautulli {
    id: String,
    endpoint: Arc<dyn Endpoint>,
}

fn text(v: &Value, key: &str) -> Option<String> {
    match v.get(key)? {
        Value::String(s) => Some(s.trim().to_string()).filter(|s| !s.is_empty()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn int(v: &Value, key: &str) -> Option<i64> {
    match v.get(key)? {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn float(v: &Value, key: &str) -> Option<f64> {
    match v.get(key)? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn unix(v: &Value, key: &str) -> Option<DateTime<Utc>> {
    int(v, key)
        .filter(|s| *s > 0 && *s < 4_000_000_000)
        .and_then(|s| DateTime::from_timestamp(s, 0))
}

/// Tautulli's word for how a play was delivered, in the product's words.
pub fn decision_word(raw: &str) -> Option<String> {
    let word = match raw.trim().to_ascii_lowercase().as_str() {
        "direct play" | "directplay" => "direct play",
        "copy" | "direct stream" | "directstream" => "direct stream",
        "transcode" => "transcode",
        _ => return None,
    };
    Some(word.to_string())
}

/// One row of `get_history`. A row without an id or a start is left out.
pub fn history_play(v: &Value) -> Option<HistoryPlay> {
    let id = int(v, "id").or_else(|| int(v, "row_id"))?;
    let kind = text(v, "media_type").unwrap_or_else(|| "other".to_string());
    let episode = kind == "episode";
    let small = |key: &str| int(v, key).and_then(|n| i32::try_from(n).ok());
    let location = text(v, "location").map(|l| l.to_ascii_lowercase());
    let relayed = int(v, "relayed").is_some_and(|r| r != 0);
    Some(HistoryPlay {
        id,
        reference_id: int(v, "reference_id"),
        user_id: int(v, "user_id"),
        user: text(v, "friendly_name").or_else(|| text(v, "user")),
        rating_key: text(v, "rating_key"),
        show_key: text(v, "grandparent_rating_key"),
        title: text(v, "title").or_else(|| text(v, "full_title"))?,
        show: text(v, "grandparent_title"),
        season: if episode {
            small("parent_media_index")
        } else {
            None
        },
        episode: if episode { small("media_index") } else { None },
        year: small("year"),
        started: unix(v, "started").or_else(|| unix(v, "date"))?,
        stopped: unix(v, "stopped"),
        played_secs: int(v, "play_duration").or_else(|| int(v, "duration")),
        paused_secs: int(v, "paused_counter"),
        percent: float(v, "percent_complete"),
        player: text(v, "player"),
        platform: text(v, "platform"),
        product: text(v, "product"),
        device_id: text(v, "machine_id"),
        address: text(v, "ip_address"),
        local: match location.as_deref() {
            Some("lan") => Some(!relayed),
            Some("wan" | "cellular") => Some(false),
            _ => None,
        },
        secure: int(v, "secure").map(|s| s != 0),
        relayed: int(v, "relayed").map(|r| r != 0),
        decision: text(v, "transcode_decision").and_then(|d| decision_word(&d)),
        kind,
        raw: v.clone(),
    })
}

/// The answer of `get_history`: its rows and how many match.
pub fn history_page(v: &Value) -> HistoryPage {
    let data = v
        .get("response")
        .and_then(|r| r.get("data"))
        .unwrap_or(&Value::Null);
    let rows = data.get("data").and_then(Value::as_array);
    HistoryPage {
        plays: rows
            .map(|rows| rows.iter().filter_map(history_play).collect())
            .unwrap_or_default(),
        received: rows.map_or(0, Vec::len),
        total: int(data, "recordsFiltered")
            .or_else(|| int(data, "recordsTotal"))
            .unwrap_or(0),
    }
}

/// The answer of `get_users`.
pub fn users(v: &Value) -> Vec<HistoryUser> {
    v.get("response")
        .and_then(|r| r.get("data"))
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|u| {
                    Some(HistoryUser {
                        id: int(u, "user_id")?,
                        name: text(u, "friendly_name").or_else(|| text(u, "username")),
                        admin: int(u, "is_admin").is_some_and(|a| a != 0),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

impl Tautulli {
    pub fn new(id: String, endpoint: Arc<dyn Endpoint>) -> Self {
        Self { id, endpoint }
    }

    pub fn scrubbed(&self, text: &str) -> String {
        self.endpoint.scrubbed(text)
    }

    /// An error of a call with every text in it scrubbed.
    fn clean(&self, e: OutboundError) -> EngineError {
        let s = |t: String| self.scrubbed(&t);
        EngineError::Outbound(match e {
            OutboundError::AuthorityUnavailable => OutboundError::AuthorityUnavailable,
            OutboundError::BadUrl(u) => OutboundError::BadUrl(s(u)),
            OutboundError::HostNotAllowed { host } => {
                OutboundError::HostNotAllowed { host: s(host) }
            }
            OutboundError::NotListed {
                method,
                host,
                label,
                path,
            } => OutboundError::NotListed {
                method,
                host: s(host),
                label,
                path: s(path),
            },
            OutboundError::NotAllowed {
                method,
                host,
                label,
                path,
            } => OutboundError::NotAllowed {
                method,
                host: s(host),
                label,
                path: s(path),
            },
            OutboundError::Transport { host, message } => OutboundError::Transport {
                host: s(host),
                message: s(message),
            },
            OutboundError::Status { host, path, status } => OutboundError::Status {
                host: s(host),
                path: s(path),
                status,
            },
            OutboundError::Decode(m) => OutboundError::Decode(s(m)),
            OutboundError::CircuitOpen {
                integration,
                kind,
                seconds,
                cause,
            } => OutboundError::CircuitOpen {
                integration,
                kind,
                seconds,
                cause: s(cause),
            },
            OutboundError::TooLarge { host, limit } => OutboundError::TooLarge {
                host: s(host),
                limit,
            },
        })
    }

    /// One command, its answer read as JSON, `response.result` checked.
    async fn ask(
        &self,
        what: &'static str,
        command: Command,
        params: &[(&str, String)],
    ) -> Result<Value, EngineError> {
        let mut query = vec![("cmd", command.name().to_string())];
        query.extend_from_slice(params);
        let res = self.endpoint.get(&query).await.map_err(|e| self.clean(e))?;
        let v: Value = res.json().map_err(|e| EngineError::Decode {
            engine: self.id.clone(),
            what,
            message: match e {
                OutboundError::Decode(message) => self.scrubbed(&message),
                other => self.scrubbed(&other.to_string()),
            },
        })?;
        let response = v.get("response").unwrap_or(&Value::Null);
        match text(response, "result").as_deref() {
            Some("success") => {
                let data = &response["data"];
                let valid = match command {
                    Command::Info => data.is_object(),
                    Command::Users => data.is_array(),
                    Command::History => data["data"].is_array(),
                };
                if valid {
                    Ok(v)
                } else {
                    Err(EngineError::Decode {
                        engine: self.id.clone(),
                        what,
                        message: format!("missing or invalid data in {}", command.name()),
                    })
                }
            }
            _ => {
                let said = text(response, "message").unwrap_or_default();
                if said.to_ascii_lowercase().contains("apikey")
                    || said.to_ascii_lowercase().contains("api key")
                {
                    Err(EngineError::Login {
                        engine: self.id.clone(),
                        message: "invalid API key".to_string(),
                    })
                } else {
                    Err(EngineError::Decode {
                        engine: self.id.clone(),
                        what,
                        message: if said.is_empty() {
                            "result is not success".to_string()
                        } else {
                            self.scrubbed(&said)
                        },
                    })
                }
            }
        }
    }
}

#[async_trait]
impl PlayHistory for Tautulli {
    fn id(&self) -> &str {
        &self.id
    }

    async fn status(&self) -> Result<EngineInfo, EngineError> {
        let v = self.ask("info", Command::Info, &[]).await?;
        let data = v
            .get("response")
            .and_then(|r| r.get("data"))
            .unwrap_or(&Value::Null);
        Ok(EngineInfo {
            app: Some("Tautulli".to_string()),
            version: text(data, "tautulli_version"),
        })
    }

    async fn users(&self) -> Result<Vec<HistoryUser>, EngineError> {
        Ok(users(&self.ask("users", Command::Users, &[]).await?))
    }

    async fn plays(
        &self,
        start: u32,
        length: u32,
        after: Option<NaiveDate>,
    ) -> Result<HistoryPage, EngineError> {
        let mut params = vec![
            ("grouping", "0".to_string()),
            ("start", start.to_string()),
            ("length", length.clamp(1, PAGE_MAX).to_string()),
        ];
        if let Some(day) = after {
            params.push(("after", day.format("%Y-%m-%d").to_string()));
        }
        Ok(history_page(
            &self.ask("history", Command::History, &params).await?,
        ))
    }
}
