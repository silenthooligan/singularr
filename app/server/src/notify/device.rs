//! A device that turned its notices on (Web Push): what its browser gives, checked, and the
//! message it is sent.
//!
//! - One device is one channel of the type `push`. Its address and keys are its secrets. The
//!   events, the tests, the attempts and the removal are every channel's.
//! - The address comes from the browser of whoever turns the device on. Only a browser's push
//!   service is taken ([`push::Device::read`]), when it is saved and again at each send.
//! - [`mark`] is how a browser finds itself in the list: the list never shows an address.

use super::model::{self, ChannelType, Checked, DEVICE_EVENTS, Errors};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use singularr_connector_notifications::Draft;
use singularr_platform::push::{self, Shown};

/// How long a push service keeps a notice for a device that is off, in seconds: a day.
pub const KEPT_SECS: u32 = 24 * 60 * 60;
/// How long the token of one message is good for. A push service refuses more than a day.
pub const TOKEN_SECS: i64 = 12 * 60 * 60;

/// The keys of a browser's subscription, as it writes them (base64url).
#[derive(Debug, Clone, PartialEq, Deserialize, utoipa::ToSchema)]
pub struct DeviceKeysInput {
    pub p256dh: String,
    pub auth: String,
}

/// A device to send notices to: what the browser's push subscription holds, and a name.
#[derive(Debug, Clone, PartialEq, Deserialize, utoipa::ToSchema)]
pub struct DeviceInput {
    /// The address its push service gave it (`PushSubscription.endpoint`).
    pub endpoint: String,
    pub keys: DeviceKeysInput,
    /// `Chrome on Windows`.
    pub name: String,
    /// The address of the page it is turned on from (`location.origin`).
    pub origin: String,
    /// The events it is told about. Left out: what waits for someone and what broke. A device
    /// that is on already keeps its own.
    #[serde(default)]
    pub events: Option<Vec<String>>,
}

/// A device that passed its checks.
pub struct Valid {
    pub name: String,
    pub checked: Checked,
    pub events: Vec<String>,
    pub mark: String,
}

/// The SHA-256 of a device's address, in hexadecimal: the device in a list that shows no
/// address.
pub fn mark(endpoint: &str) -> String {
    hex::encode(Sha256::digest(endpoint.as_bytes()))
}

/// The origin of a page a device is turned on from. A browser allows push only over `https`, or
/// on the machine itself.
fn origin(text: &str) -> Option<String> {
    let url = reqwest::Url::parse(text.trim()).ok()?;
    let here = matches!(url.host_str()?, "localhost" | "127.0.0.1" | "[::1]");
    if !(url.scheme() == "https" || (url.scheme() == "http" && here)) {
        return None;
    }
    Some(url.origin().ascii_serialization())
}

/// Check what a browser gave. The reasons are by key, as a channel's.
pub fn check(input: &DeviceInput) -> Result<Valid, Errors> {
    let mut errors = Errors::new();
    let name = model::check_name(&input.name).map_err(|e| errors.insert("name".into(), e));
    let events: Vec<String> = match &input.events {
        Some(events) => events.clone(),
        None => DEVICE_EVENTS.iter().map(|id| id.to_string()).collect(),
    };
    let events = model::check_events(&events).map_err(|e| errors.insert("events".into(), e));
    let origin = origin(&input.origin);
    if origin.is_none() {
        errors.insert("origin".into(), "Not an https address".into());
    }
    let endpoint = input.endpoint.trim();
    if let Err(e) = push::Device::read(endpoint, &input.keys.p256dh, &input.keys.auth) {
        let (key, why) = match e {
            push::PushError::Service => ("endpoint", "Not the address of a browser's push service"),
            push::PushError::DeviceSecret => ("keys.auth", "Not a device's secret"),
            _ => ("keys.p256dh", "Not a device's key"),
        };
        errors.insert(key.into(), why.into());
    }
    match (name, events, origin) {
        (Ok(name), Ok(events), Some(origin)) if errors.is_empty() => {
            let mark = mark(endpoint);
            let map = |value: Value| match value {
                Value::Object(map) => map,
                _ => Map::new(),
            };
            Ok(Valid {
                name,
                events,
                checked: Checked {
                    settings: map(json!({"origin": origin, "mark": mark})),
                    secrets: map(json!({
                        "endpoint": endpoint,
                        "p256dh": input.keys.p256dh.trim(),
                        "auth": input.keys.auth.trim(),
                    })),
                },
                mark,
            })
        }
        _ => Err(errors),
    }
}

/// A message to a device, not yet encrypted.
#[derive(Debug, Clone, PartialEq)]
pub struct Notice {
    pub device: push::Device,
    /// What the device's service worker reads ([`Shown`]).
    pub shown: Vec<u8>,
    pub urgent: bool,
    /// Where the push service's operator finds this installation: the address the device was
    /// turned on at. None on the machine itself.
    pub contact: Option<String>,
}

/// The message a device is sent for a notice. `delivery` makes its tag: another attempt of one
/// delivery replaces the first on the device.
pub fn notice(checked: &Checked, draft: Draft, delivery: Option<i64>) -> Result<Notice, String> {
    let Draft::Push {
        title,
        body,
        path,
        urgent,
    } = draft
    else {
        return Err("The message does not match this channel".into());
    };
    let text = |key: &str| checked.text(key).unwrap_or_default();
    let tag = delivery.map_or_else(|| "test".to_string(), |id| format!("d-{id}"));
    sealed_for(
        To {
            endpoint: text("endpoint"),
            p256dh: text("p256dh"),
            auth: text("auth"),
            origin: text("origin"),
        },
        &Shown {
            title: &title,
            body: &body,
            path: &path,
            tag: &tag,
        },
        urgent,
    )
}

/// A device as it was saved: its address, its keys and the address it was turned on at.
#[derive(Clone, Copy)]
pub struct To<'a> {
    pub endpoint: &'a str,
    pub p256dh: &'a str,
    pub auth: &'a str,
    pub origin: &'a str,
}

/// The message that shows `shown` on a device. Its address is judged again here.
pub fn sealed_for(to: To<'_>, shown: &Shown<'_>, urgent: bool) -> Result<Notice, String> {
    Ok(Notice {
        device: push::Device::read(to.endpoint, to.p256dh, to.auth).map_err(|e| e.to_string())?,
        shown: shown.bytes().map_err(|e| e.to_string())?,
        urgent,
        contact: Some(to.origin)
            .filter(|origin| origin.starts_with("https://"))
            .map(str::to_string),
    })
}

/// Whose push service a device is with, as a person knows it.
pub fn service_name(endpoint: &str) -> &'static str {
    match push::service_of(endpoint).as_deref() {
        Ok(origin) if origin.ends_with("googleapis.com") => "Google",
        Ok(origin) if origin.ends_with("mozilla.com") => "Mozilla",
        Ok(origin) if origin.ends_with("apple.com") => "Apple",
        Ok(_) => "Microsoft",
        Err(_) => "Unknown",
    }
}

/// Whether a push service says that the device is no longer there: its subscription ended, or
/// its owner took the permission back.
pub fn gone(kind: ChannelType, status: Option<i32>) -> bool {
    kind.is_device() && matches!(status, Some(404 | 410))
}

#[cfg(test)]
mod tests;
