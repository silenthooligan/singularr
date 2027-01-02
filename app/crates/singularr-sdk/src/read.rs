//! Readers an adapter reads a service's answer with: lenient where a field may have another
//! shape, and silent where a value means nothing.

use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use url::Url;

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Base64 (RFC 4648), with padding.
pub fn base64(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(ALPHABET[(n >> 18) as usize & 63] as char);
        out.push(ALPHABET[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            ALPHABET[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ALPHABET[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// A usenet job's name as it is stored. A name that holds an address or a magnet link (a job
/// named after the link its NZB comes from) keeps of each address its scheme and its host alone,
/// and of a magnet link `magnet:` alone. An indexer's link can carry its key anywhere after the
/// host (`/getnzb/<id>.nzb&r=<key>`, `/fetch/<id>/<key>`, a query) and in a user and password
/// before it.
pub fn safe_name(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    if !(lower.contains("://") || lower.contains("magnet:")) {
        return name.to_string();
    }
    name.split_whitespace()
        .map(safe_word)
        .collect::<Vec<_>>()
        .join(" ")
}

/// One word of a name, cut after the host of its first address (or after `magnet:`): what
/// follows in the word is the address's own, a second address in it included.
fn safe_word(word: &str) -> String {
    let lower = word.to_ascii_lowercase();
    let magnet = lower.find("magnet:");
    match lower.find("://") {
        Some(at) if magnet.is_none_or(|m| at < m) => {
            let authority = word[at + 3..]
                .split(['/', '?', '#', '\\'])
                .next()
                .unwrap_or_default();
            // The host follows the last `@`; a port follows the host.
            let host = authority.rsplit('@').next().unwrap_or_default();
            let host = if host.starts_with('[') {
                host.split_inclusive(']').next().unwrap_or_default()
            } else {
                host.split(':').next().unwrap_or_default()
            };
            format!("{}{host}", &word[..at + 3])
        }
        _ => match magnet {
            Some(m) => word[..m + "magnet:".len()].to_string(),
            None => word.to_string(),
        },
    }
}

/// A Unix time as a client writes it. Zero, negative and the 32-bit "never" are no date.
pub fn unix(seconds: Option<i64>) -> Option<DateTime<Utc>> {
    let s = seconds.filter(|s| *s > 0 && *s < 4_000_000_000)?;
    DateTime::from_timestamp(s, 0)
}

/// A count or a rate as a client reports it: negative is none.
pub fn count(v: Option<i64>) -> Option<i32> {
    v.filter(|n| *n >= 0)
        .map(|n| i32::try_from(n).unwrap_or(i32::MAX))
}

/// The host of a tracker's announce address: `tracker.example.org`. A value that is no
/// address is taken as a host already, as Deluge gives it.
pub fn tracker_host(announce: &str) -> Option<String> {
    let text = announce.trim();
    if text.is_empty() {
        return None;
    }
    match Url::parse(text) {
        Ok(url) => url.host_str().map(str::to_ascii_lowercase),
        Err(_) if !text.contains(['/', ' ']) => Some(text.to_ascii_lowercase()),
        Err(_) => None,
    }
}

/// A number a JSON answer holds as a number or as text: `"4.39"`, `4.39`, `"7"`.
pub fn number(v: &serde_json::Value) -> Option<f64> {
    match v {
        serde_json::Value::Number(n) => n.as_f64(),
        serde_json::Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// A name or a title a service sent, fit to keep: its control characters out (a line break or a
/// tab becomes a space), the space around it trimmed, at most `max` characters. PostgreSQL
/// refuses U+0000 in text, so one such name would fail every write of the row that carries it,
/// and an escape sequence garbles each page and log line it reaches. Every pass that keeps a
/// service's names and titles reads them through this.
pub fn plain_text(text: &str, max: usize) -> String {
    let kept: String = text
        .chars()
        .filter_map(|c| match c {
            c if c.is_control() && c.is_whitespace() => Some(' '),
            c if c.is_control() => None,
            c => Some(c),
        })
        .collect();
    kept.trim()
        .chars()
        .take(max)
        .collect::<String>()
        .trim_end()
        .to_string()
}

/// Text that is not empty, trimmed.
pub fn text(v: Option<&serde_json::Value>) -> Option<String> {
    v?.as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// A field that is missing or `null` reads as its default. The arrs send `null` where a
/// list is empty in some answers (a movie's `customFormats` in the movie list).
pub fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// A descriptive field, read leniently: a value of an unexpected shape is no value. What a
/// title is called or rated must never fail the listing that carries its files.
pub fn lenient<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: DeserializeOwned,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).ok())
}

/// A TMDB image path as Seerr or TMDB gives it (`/abc123.jpg`), or nothing. Anything else is
/// dropped, so a URL built from it always points at TMDB's image host.
pub fn tmdb_path(path: Option<String>) -> Option<String> {
    let p = path?.trim().to_string();
    let ok = p.len() > 1
        && p.len() <= 200
        && p.starts_with('/')
        && !p.contains("..")
        && p[1..]
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    ok.then_some(p)
}

use std::net::{IpAddr, SocketAddr};

/// The address in a text as the servers write it: an IPv4 or IPv6 address, with or without a
/// port and brackets. An IPv4 address mapped into IPv6 is read as the IPv4 address.
pub fn plain_address(text: &str) -> Option<IpAddr> {
    let t = text.trim();
    let ip = t
        .parse::<IpAddr>()
        .ok()
        .or_else(|| t.parse::<SocketAddr>().ok().map(|s| s.ip()))
        .or_else(|| {
            t.strip_prefix('[')
                .and_then(|rest| rest.split(']').next())
                .and_then(|inner| inner.parse::<IpAddr>().ok())
        })?;
    Some(match ip {
        IpAddr::V6(v6) => v6
            .to_ipv4_mapped()
            .map(IpAddr::V4)
            .unwrap_or(IpAddr::V6(v6)),
        v4 => v4,
    })
}

/// An address as the servers write it, in one form: the address alone when the text holds one
/// ([`plain_address`]). `::ffff:198.51.100.7` and `198.51.100.7` are then one address. Other
/// text stays as it is.
pub fn address_text(text: String) -> String {
    plain_address(&text)
        .map(|ip| ip.to_string())
        .unwrap_or(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_keeps_no_control_character() {
        assert_eq!(plain_text("maple\u{0}reed\n", 80), "maplereed");
        assert_eq!(
            plain_text(" Fight\u{0} Club\u{1b}[31m ", 80),
            "Fight Club[31m"
        );
        assert_eq!(plain_text("a\tb\r\nc", 80), "a b  c");
        assert_eq!(plain_text("\u{85}x\u{9f}", 80), "x");
        assert_eq!(
            plain_text("Am\u{e9}lie \u{6771}\u{4eac}", 80),
            "Am\u{e9}lie \u{6771}\u{4eac}"
        );
        assert_eq!(plain_text("abcdef", 3), "abc");
        assert_eq!(plain_text("ab cdef", 3), "ab");
        assert_eq!(plain_text("\u{0}\u{7}", 80), "");
    }
}
