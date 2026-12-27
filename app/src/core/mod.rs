//! Plumbing: configuration, the database, the journal, the one way out, callers and errors.
//!
//! Most of it is the platform's (`singularr-platform`). Its modules keep their paths here. The
//! app keeps the configuration, its migrations (`db`), the location database, the API's
//! documents and the units.

pub mod model;

#[cfg(feature = "ssr")]
pub use singularr_platform::{
    auth, checks, error, hold, http, identity, journal, markers, media, observe, outbound, outbox,
    runtime, smtp, store,
};

#[cfg(feature = "ssr")]
pub mod config;
#[cfg(feature = "ssr")]
pub mod db;
#[cfg(feature = "ssr")]
pub mod geoip;
#[cfg(feature = "ssr")]
pub mod schema;
#[cfg(feature = "ssr")]
pub mod storage;
#[cfg(feature = "ssr")]
pub mod units;

/// Reject transport details in upstream labels before retaining observations
/// or displaying explanations. Check the full label before any truncation.
#[cfg(feature = "ssr")]
pub(crate) fn safe_label(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    let compact: String = lower.chars().filter(|c| !c.is_whitespace()).collect();
    !s.contains('\0')
        && !s.contains(":/")
        && !s.contains(":\\")
        && !s.contains("\\\\")
        && !s
            .split(|c: char| c.is_whitespace() || "([{'\"=".contains(c))
            .any(|word| word.starts_with('/') && word.len() > 1)
        && !s.split_once('?').is_some_and(|(_, q)| q.contains('='))
        && ![
            "://",
            "magnet:",
            "%2f",
            "%3a",
            "bearer ",
            "token=",
            "token:",
            "passwd",
            "x-api-key",
            "key=",
            "signed=",
            "sig=",
            "basic ",
            "oauth ",
            "cookie=",
            "session=",
            "sessionid=",
            "auth=",
            "jwt=",
            "apikey",
            "api_key",
            "api-key",
            "password",
            "passkey",
            "authorization",
            "secret=",
            "signature=",
            "cookie:",
            "x-amz-",
            "access_token",
            "private key",
        ]
        .iter()
        .any(|part| lower.contains(part) || compact.contains(part))
}
