//! What the way out says of a call it refused, or of a call that got no usable answer.

use crate::http::CallKind;

/// What a transport says of a call that got no answer in time.
pub const TIMED_OUT: &str = "timed out";
const AUTHORITY_UNAVAILABLE: &str = "The current connection could not be verified before sending.";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OutboundError {
    #[error("{AUTHORITY_UNAVAILABLE}")]
    AuthorityUnavailable,
    #[error("`{0}` is not a URL Singularr can call")]
    BadUrl(String),
    #[error(
        "{host} is not on the outbound allowlist; Singularr calls only its configured engines and metadata providers"
    )]
    HostNotAllowed { host: String },
    /// The call is neither a GET nor one of the calls the host's rule lists.
    #[error(
        "{method} {path} on {label} ({host}) is refused: it is not a listed call. An integration is sent GET and the calls its adapter lists, nothing else"
    )]
    NotListed {
        method: &'static str,
        host: String,
        label: String,
        path: String,
    },
    /// The call is a listed act, and the integration's access is `read`.
    #[error(
        "{method} {path} on {label} ({host}) is refused: Singularr may only read {label}, not act on it"
    )]
    NotAllowed {
        method: &'static str,
        host: String,
        label: String,
        path: String,
    },
    #[error("{host} did not answer: {message}")]
    Transport { host: String, message: String },
    #[error("{host} answered {status} for {path}")]
    Status {
        host: String,
        path: String,
        status: u16,
    },
    #[error("the answer could not be read: {0}")]
    Decode(String),
    /// The integration's calls of this kind pause after repeated failures. Nothing was sent.
    /// The cause is what the last failure said. A kind of its own is named after the
    /// integration: `seerr ratings reads are paused for 60 s ...`; the calls without one name the
    /// integration alone: `radarr is paused for 60 s ...`.
    #[error(
        "{} paused for {seconds} s after repeated failures: {cause}",
        paused(.integration, .kind)
    )]
    CircuitOpen {
        integration: String,
        kind: CallKind,
        seconds: u64,
        cause: String,
    },
    /// The answer was larger than the profile allows. It was not read further.
    #[error("{host} sent an answer larger than {} MB", .limit >> 20)]
    TooLarge { host: String, limit: usize },
}

/// Who a pause holds: the integration, and the kind of its calls when it has words of its own.
fn paused(integration: &str, kind: &CallKind) -> String {
    match kind.words() {
        Some(words) => format!("{integration} {words} are"),
        None => format!("{integration} is"),
    }
}

/// What a transport says of an answer it stopped reading at the profile's limit.
pub const TOO_LARGE: &str = "answer too large";

/// What a transport says of a call that made no connection.
pub const UNREACHABLE: &str = "connection refused or unreachable";

/// One short sentence for a failed call, for a line a person reads: from the text of an error of
/// the way out ([`OutboundError`], [`crate::kinds::EngineError`]), which names a host, a status
/// or a path (`docs/copy.md`, rule 5). `None` for a text that is no such error: the caller's own
/// words stand then. The text itself stays for the log and for a disclosure.
pub fn short_reason(error: &str) -> Option<&'static str> {
    let text = error.trim();
    // An act not sent because a read before it failed: the read's words.
    if let Some(rest) = text.strip_prefix("the act was not sent to ") {
        let read = rest
            .split_once(": ")
            .and_then(|(_, read)| short_reason(read));
        return Some(read.unwrap_or("Not sent"));
    }
    let paused = (text.contains(" is paused for ") || text.contains(" are paused for "))
        && text.contains(" s after repeated failures");
    let words = if text == AUTHORITY_UNAVAILABLE {
        "Connection unconfirmed"
    } else if paused {
        "Paused after failures"
    } else if text.contains(" sent an answer larger than ") {
        "Answer too large"
    } else if text.contains(" sent an answer that could not be read (")
        || text.starts_with("the answer could not be read: ")
    {
        "Unreadable answer"
    } else if text.contains(" refused the sign-in: ") {
        "Sign-in refused"
    } else if text.contains(" is refused: Singularr may only read ") {
        "Read-only"
    } else if text.contains(" is refused: it is not a listed call")
        || text.contains(" is not on the outbound allowlist")
    {
        "Not allowed"
    } else if text.contains("` is not a URL Singularr can call") {
        "Invalid address"
    } else if let Some(status) = answered_status(text) {
        match status {
            401 | 403 => "Unauthorized",
            404 => "Not found",
            429 => "Rate limited",
            500..=599 => "Service error",
            400..=499 => "Refused",
            _ => "Unexpected answer",
        }
    } else if let Some((_, said)) = text.split_once(" did not answer: ") {
        match said {
            TIMED_OUT => "No answer in time",
            UNREACHABLE => "No connection",
            _ => "Connection lost",
        }
    } else {
        return None;
    };
    Some(words)
}

/// The status of a text `{host} answered {status} for {path}`.
fn answered_status(text: &str) -> Option<u16> {
    let (_, after) = text.split_once(" answered ")?;
    let (code, rest) = after.split_at_checked(3)?;
    if !rest.starts_with(" for ") {
        return None;
    }
    code.parse().ok().filter(|c| (100..=599).contains(c))
}

impl OutboundError {
    /// The call went out and no answer came in time. That is not a refusal: whatever was
    /// asked for may still happen.
    pub fn timed_out(&self) -> bool {
        matches!(self, OutboundError::Transport { message, .. } if message == TIMED_OUT)
    }

    /// Its class in the taxonomy.
    pub fn taxonomy(&self) -> ConnectorError {
        ConnectorError::from(self)
    }
}

/// Every way a call to a service can fail, by what it means for the call. It says whether a read
/// may be sent again. It says whether an act took place.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConnectorError {
    /// The way out refused the call. Nothing was sent.
    #[error("refused before sending: {0}")]
    Refused(Refusal),
    /// No connection was made. Nothing reached the service.
    #[error("{host} could not be reached: {detail}")]
    Unreachable { host: String, detail: String },
    /// The call went out and no answer came in time. What it asked for may have happened.
    #[error("{host} did not answer in time")]
    Timeout { host: String },
    /// The connection broke after the call went out. It may have happened.
    #[error("{host} broke off: {detail}")]
    Interrupted { host: String, detail: String },
    #[error("{0}")]
    Auth(String),
    #[error("rate limited")]
    RateLimited {
        retry_after: Option<std::time::Duration>,
    },
    #[error("not found")]
    NotFound,
    /// The service said no: a 4xx with its own words.
    #[error("{status}: {detail}")]
    Rejected { status: u16, detail: String },
    #[error("server error {status}")]
    Server { status: u16 },
    #[error("{what} could not be read: {detail}")]
    Decode { what: String, detail: String },
    #[error("paused after repeated failures for {seconds} s")]
    CircuitOpen { seconds: u64 },
    #[error("not offered")]
    NotOffered,
    #[error("{0}")]
    Config(String),
}

/// Why the way out refused a call.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("the current connection could not be verified")]
    AuthorityUnavailable,
    #[error("not a URL that can be called")]
    BadUrl,
    #[error("{host} is not listed")]
    HostNotListed { host: String },
    #[error("{method} {path} is not a listed call")]
    CallNotListed { method: String, path: String },
    #[error("{method} {path} is an act and the access is read")]
    NotAllowed { method: String, path: String },
    #[error("the answer is larger than {limit} bytes")]
    TooLarge { limit: usize },
}

impl ConnectorError {
    /// The class of a status outside 2xx.
    pub fn from_status(status: u16, detail: &str) -> ConnectorError {
        match status {
            401 | 403 => ConnectorError::Auth(format!("{status}: {detail}")),
            404 => ConnectorError::NotFound,
            429 => ConnectorError::RateLimited { retry_after: None },
            400..=499 => ConnectorError::Rejected {
                status,
                detail: detail.to_string(),
            },
            _ => ConnectorError::Server { status },
        }
    }

    /// A read may be sent again: no connection, a broken one, rate limited, 502 to 504.
    pub fn retry_read(&self) -> bool {
        match self {
            ConnectorError::Unreachable { .. }
            | ConnectorError::Interrupted { .. }
            | ConnectorError::RateLimited { .. } => true,
            ConnectorError::Server { status } => matches!(status, 502..=504),
            _ => false,
        }
    }

    /// An act surely did not take place: it was refused, it reached nothing, or the service
    /// said no.
    pub fn act_settled_no(&self) -> bool {
        matches!(
            self,
            ConnectorError::Refused(_)
                | ConnectorError::Unreachable { .. }
                | ConnectorError::CircuitOpen { .. }
                | ConnectorError::RateLimited { .. }
                | ConnectorError::Auth(_)
                | ConnectorError::NotFound
                | ConnectorError::Rejected { .. }
        )
    }

    /// An act may have taken place: the call went out and no clear answer came. A read
    /// settles it.
    pub fn act_unknown(&self) -> bool {
        matches!(
            self,
            ConnectorError::Timeout { .. }
                | ConnectorError::Interrupted { .. }
                | ConnectorError::Server { .. }
        )
    }

    /// The word stored with a failure: `refused`, `unreachable`, `timeout`, `auth`.
    pub fn class(&self) -> &'static str {
        match self {
            ConnectorError::Refused(_) => "refused",
            ConnectorError::Unreachable { .. } => "unreachable",
            ConnectorError::Timeout { .. } => "timeout",
            ConnectorError::Interrupted { .. } => "interrupted",
            ConnectorError::Auth(_) => "auth",
            ConnectorError::RateLimited { .. } => "rate_limited",
            ConnectorError::NotFound => "not_found",
            ConnectorError::Rejected { .. } => "rejected",
            ConnectorError::Server { .. } => "server",
            ConnectorError::Decode { .. } => "decode",
            ConnectorError::CircuitOpen { .. } => "circuit_open",
            ConnectorError::NotOffered => "not_offered",
            ConnectorError::Config(_) => "config",
        }
    }
}

/// Today's errors in the taxonomy.
impl From<&OutboundError> for ConnectorError {
    fn from(e: &OutboundError) -> ConnectorError {
        match e {
            OutboundError::AuthorityUnavailable => {
                ConnectorError::Refused(Refusal::AuthorityUnavailable)
            }
            OutboundError::BadUrl(_) => ConnectorError::Refused(Refusal::BadUrl),
            OutboundError::HostNotAllowed { host } => {
                ConnectorError::Refused(Refusal::HostNotListed { host: host.clone() })
            }
            OutboundError::NotListed { method, path, .. } => {
                ConnectorError::Refused(Refusal::CallNotListed {
                    method: method.to_string(),
                    path: path.clone(),
                })
            }
            OutboundError::NotAllowed { method, path, .. } => {
                ConnectorError::Refused(Refusal::NotAllowed {
                    method: method.to_string(),
                    path: path.clone(),
                })
            }
            OutboundError::Transport { host, message } if message == TIMED_OUT => {
                ConnectorError::Timeout { host: host.clone() }
            }
            OutboundError::Transport { host, message } if message == UNREACHABLE => {
                ConnectorError::Unreachable {
                    host: host.clone(),
                    detail: message.clone(),
                }
            }
            OutboundError::Transport { host, message } => ConnectorError::Interrupted {
                host: host.clone(),
                detail: message.clone(),
            },
            OutboundError::Status { status, path, .. } => {
                ConnectorError::from_status(*status, path)
            }
            OutboundError::Decode(detail) => ConnectorError::Decode {
                what: "the answer".to_string(),
                detail: detail.clone(),
            },
            OutboundError::CircuitOpen { seconds, .. } => {
                ConnectorError::CircuitOpen { seconds: *seconds }
            }
            OutboundError::TooLarge { limit, .. } => {
                ConnectorError::Refused(Refusal::TooLarge { limit: *limit })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kinds::EngineError;

    /// Every error of the way out reads as one short sentence, whatever host, status or path its
    /// text names. A text that is no such error is none.
    #[test]
    fn every_error_of_the_way_out_reads_as_a_short_reason() {
        let host = || "10.0.0.61:7878".to_string();
        let path = || "/api/v3/queue".to_string();
        let transport = |message: &str| OutboundError::Transport {
            host: host(),
            message: message.to_string(),
        };
        let status = |status: u16| OutboundError::Status {
            host: host(),
            path: path(),
            status,
        };
        let cases: Vec<(String, &str)> = vec![
            (
                OutboundError::AuthorityUnavailable.to_string(),
                "Connection unconfirmed",
            ),
            (transport(UNREACHABLE).to_string(), "No connection"),
            (transport(TIMED_OUT).to_string(), "No answer in time"),
            (
                transport("connection reset by peer").to_string(),
                "Connection lost",
            ),
            (status(401).to_string(), "Unauthorized"),
            (status(403).to_string(), "Unauthorized"),
            (status(404).to_string(), "Not found"),
            (status(429).to_string(), "Rate limited"),
            (status(400).to_string(), "Refused"),
            (status(503).to_string(), "Service error"),
            (status(302).to_string(), "Unexpected answer"),
            (
                OutboundError::Decode("expected value at line 1".into()).to_string(),
                "Unreadable answer",
            ),
            (
                OutboundError::CircuitOpen {
                    integration: "radarr".into(),
                    kind: CallKind::Other,
                    seconds: 30,
                    cause: transport(TIMED_OUT).to_string(),
                }
                .to_string(),
                "Paused after failures",
            ),
            (
                OutboundError::CircuitOpen {
                    integration: "seerr".into(),
                    kind: CallKind::Ratings,
                    seconds: 30,
                    cause: status(503).to_string(),
                }
                .to_string(),
                "Paused after failures",
            ),
            (
                OutboundError::TooLarge {
                    host: host(),
                    limit: 64 << 20,
                }
                .to_string(),
                "Answer too large",
            ),
            (
                OutboundError::HostNotAllowed { host: host() }.to_string(),
                "Not allowed",
            ),
            (
                OutboundError::NotListed {
                    method: "POST",
                    host: host(),
                    label: "radarr".into(),
                    path: path(),
                }
                .to_string(),
                "Not allowed",
            ),
            (
                OutboundError::NotAllowed {
                    method: "POST",
                    host: host(),
                    label: "radarr".into(),
                    path: path(),
                }
                .to_string(),
                "Read-only",
            ),
            (
                OutboundError::BadUrl("http//nowhere".into()).to_string(),
                "Invalid address",
            ),
            (
                EngineError::Outbound(status(500)).to_string(),
                "Service error",
            ),
            (
                EngineError::Decode {
                    engine: "radarr".into(),
                    what: "queue",
                    message: "missing field `id`".into(),
                }
                .to_string(),
                "Unreadable answer",
            ),
            (
                EngineError::Login {
                    engine: "qbittorrent".into(),
                    message: "Fails.".into(),
                }
                .to_string(),
                "Sign-in refused",
            ),
            (
                EngineError::NotSent {
                    engine: "tdarr".into(),
                    message: transport(UNREACHABLE).to_string(),
                }
                .to_string(),
                "No connection",
            ),
            (
                EngineError::NotSent {
                    engine: "tdarr".into(),
                    message: "the node is gone".into(),
                }
                .to_string(),
                "Not sent",
            ),
            (format!("  {}\n", transport(UNREACHABLE)), "No connection"),
        ];
        for (text, words) in cases {
            assert_eq!(short_reason(&text), Some(words), "{text}");
        }
        for text in [
            "",
            "connection refused",
            "Not configured",
            "the downloads could not be stored: pool timed out",
            "10.0.0.61 answered 5xx for /api",
        ] {
            assert_eq!(short_reason(text), None, "{text}");
        }
    }
}
