//! The message each type of channel is sent for a notice: Slack blocks, a Discord embed, an
//! email with a text and an HTML part, the webhook's JSON document, a Teams card, a Matrix room
//! message, and the forms ntfy, Telegram, Pushover, Gotify, Pushbullet and Apprise take. Pure:
//! the service sends what is built here.
//!
//! The webhook's document is the event as `GET /api/v1/journal` gives it (`journal`), with
//! the title card, the facts, the link and the words of the event beside it. It comes with
//! the headers `Singularr-Event` (the event), `Singularr-Delivery` (the delivery's id, when it
//! has one) and, when the channel has a secret, `Authorization: Bearer <secret>`.

use super::model::{ChannelType, Checked, Notice, target};
use crate::core::smtp::{Mail, Mailbox};
use serde_json::{Value, json};
use singularr_connector_notifications::Draft;
pub use singularr_connector_notifications::{cut, headline, html, webhook};
#[cfg(test)]
use singularr_connector_notifications::{discord, markdown, slack};

/// What one channel is sent.
#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    /// A POST of a JSON document to the channel's one address.
    Post {
        url: String,
        headers: Vec<(String, String)>,
        body: Value,
    },
    /// A PUT of a JSON document under a name of its own below the channel's address. Sent again
    /// it has the same name, so the service keeps one.
    Put {
        url: String,
        headers: Vec<(String, String)>,
        body: Value,
    },
    Mail(Mail),
    /// An encrypted message to a device's push service.
    Push(Box<super::device::Notice>),
}

/// Version 1 authenticates the stable delivery ID, this attempt's Unix timestamp, and the
/// exact UTF-8 JSON bytes placed on the wire. The source event time remains in the body.
pub fn webhook_signature(secret: &str, delivery: &str, timestamp: i64, body: &[u8]) -> String {
    use hmac::{Hmac, KeyInit, Mac};
    use sha2::Sha256;
    let mut mac =
        Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC accepts every key length");
    mac.update(format!("v1.{delivery}.{timestamp}.").as_bytes());
    mac.update(body);
    format!("v1={}", hex::encode(mac.finalize().into_bytes()))
}

pub(super) fn mail(
    checked: &Checked,
    subject: String,
    text: String,
    html: String,
) -> Result<Mail, String> {
    let from = Mailbox::parse(checked.text("from").unwrap_or_default())
        .map_err(|_| "The channel has no sender".to_string())?;
    let to: Vec<Mailbox> = checked
        .list("to")
        .iter()
        .filter_map(|t| Mailbox::parse(t).ok())
        .collect();
    if to.is_empty() {
        return Err("The channel has no recipients".to_string());
    }
    Ok(Mail {
        from,
        to,
        subject,
        text,
        html: Some(html),
        stop: None,
    })
}

/// The message a channel of `kind` with these settings is sent for a notice. `delivery` is
/// the delivery's id, which a webhook is told.
pub fn compose(
    kind: ChannelType,
    checked: &Checked,
    n: &Notice,
    delivery: Option<i64>,
) -> Result<Message, String> {
    let need = |key: &str| {
        checked
            .text(key)
            .map(str::to_string)
            .ok_or_else(|| format!("The channel has no {key}"))
    };
    let mut body = match (kind.registration().render)(n) {
        Draft::Post(body) if kind != ChannelType::Email => body,
        Draft::Email {
            subject,
            text,
            html,
        } if kind == ChannelType::Email => {
            return mail(checked, subject, text, html).map(Message::Mail);
        }
        draft @ Draft::Push { .. } if kind == ChannelType::Push => {
            return super::device::notice(checked, draft, delivery)
                .map(|notice| Message::Push(Box::new(notice)));
        }
        _ => return Err("The message does not match this channel".into()),
    };
    let url = target(kind, checked).ok_or_else(|| "The channel has no address".to_string())?;
    let mut headers: Vec<(String, String)> = Vec::new();
    match kind {
        ChannelType::Slack | ChannelType::Discord => {}
        ChannelType::Webhook => {
            headers.push(("Singularr-Event".to_string(), n.event.clone()));
            if let Some(id) = delivery {
                headers.push(("Singularr-Delivery".to_string(), id.to_string()));
            }
            if let Some(secret) = checked.text("secret") {
                headers.push(("Authorization".to_string(), format!("Bearer {secret}")));
            }
        }
        ChannelType::Ntfy => {
            if let Some(token) = checked.text("token") {
                headers.push(("Authorization".to_string(), format!("Bearer {token}")));
            }
            body["topic"] = json!(need("topic")?);
        }
        ChannelType::Telegram => body["chat_id"] = json!(need("chat")?),
        ChannelType::Pushover => {
            body["token"] = json!(need("token")?);
            body["user"] = json!(need("user")?);
        }
        ChannelType::Gotify => {
            headers.push(("X-Gotify-Key".to_string(), need("token")?));
        }
        ChannelType::Teams => {}
        ChannelType::Matrix => {
            headers.push((
                "Authorization".to_string(),
                format!("Bearer {}", need("token")?),
            ));
            // One name per delivery: the server takes a retry as the message it has. The time
            // keeps the names of an installation put back from a backup apart from the earlier.
            let name = match delivery {
                Some(id) => format!("singularr-{id}-{}", n.at.timestamp_millis()),
                None => format!("singularr-test-{}", uuid::Uuid::new_v4().simple()),
            };
            return Ok(Message::Put {
                url: format!("{url}/{name}"),
                headers,
                body,
            });
        }
        ChannelType::Pushbullet => {
            headers.push(("Access-Token".to_string(), need("token")?));
            if let Some(tag) = checked.text("tag") {
                body["channel_tag"] = json!(tag);
            }
        }
        ChannelType::Apprise => {
            if let Some(user) = checked.text("user") {
                headers.push((
                    "Authorization".to_string(),
                    crate::core::outbound::basic_auth(
                        user,
                        checked.text("password").unwrap_or_default(),
                    ),
                ));
            }
            if let Some(tag) = checked.text("tag") {
                body["tag"] = json!(tag);
            }
        }
        ChannelType::Email | ChannelType::Push => {
            return Err("The message does not match this channel".into());
        }
    }
    Ok(Message::Post { url, headers, body })
}

/// What a destination answered, in its own words, on one line: the message of a JSON answer
/// (Telegram's `description`, Gotify's `errorDescription`, Discord's `message`, ntfy's
/// `error`, Pushover's `errors`), else its text.
pub fn answer_words(body: &[u8]) -> String {
    redacted_answer_words(body, &[])
}

/// Redact the complete response text before normalization or truncation can split a credential.
pub fn redacted_answer_words(body: &[u8], secrets: &[String]) -> String {
    let text = String::from_utf8_lossy(body);
    let from_json = match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(o)) => ["description", "errorDescription", "message", "error"]
            .iter()
            // Pushbullet's `error` is an object with a message of its own; Matrix has a code
            // beside its words.
            .find_map(|k| {
                let v = o.get(*k)?;
                v.as_str().or_else(|| v.get("message")?.as_str())
            })
            .map(str::to_string)
            .or_else(|| {
                o.get("errors")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join("; ")
                    })
                    .filter(|s| !s.is_empty())
            }),
        _ => None,
    };
    let words = scrub(&from_json.unwrap_or_else(|| text.into_owned()), secrets);
    cut(&words.split_whitespace().collect::<Vec<_>>().join(" "), 300)
}

/// `text` with each secret replaced, so a destination that quotes how it was called gives
/// nothing away.
pub fn scrub(text: &str, secrets: &[String]) -> String {
    let mut out = text.to_string();
    for secret in secrets.iter().filter(|s| s.len() >= 4) {
        out = out.replace(secret.as_str(), "(secret)");
    }
    out
}

#[cfg(test)]
mod tests;
