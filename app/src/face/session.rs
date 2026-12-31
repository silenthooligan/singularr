//! Sessions, cookies, the Plex PIN in flight, form reading and rate limits of Singularr
//! Requests.
//!
//! - A session token is 32 random bytes in hex. The browser holds it in
//!   `__Host-mq_session` (host-only: no `Domain`, `Path=/`, `Secure`, `HttpOnly`,
//!   `SameSite=Lax`, 30 days); the database holds only its SHA-256.
//! - The Plex PIN between the sign-in and Plex's return sits in `__Host-mq_pin`, signed with
//!   HMAC-SHA256 under the session secret, 15 minutes, with the client identifier of that one
//!   sign-in ([`new_client_id`]). A PIN whose token was read is spent ([`Spent`]).
//! - Every other cookie the face receives is ignored, the Google gate's included.
//! - The limits count a client ([`client_key`]) in a bounded map ([`Limiter`]).

use axum::http::HeaderMap;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const SESSION_COOKIE: &str = "__Host-mq_session";
pub const RATINGS_COOKIE: &str = "__Host-mq_ratings";
pub const PIN_COOKIE: &str = "__Host-mq_pin";
/// How long a session lives.
pub const SESSION_DAYS: i64 = 30;
/// How long a sign-in may wait for Plex.
pub const PIN_SECS: i64 = 15 * 60;

/// 32 random bytes, hex: a session token.
pub fn new_token() -> String {
    let a = uuid::Uuid::new_v4();
    let b = uuid::Uuid::new_v4();
    let mut bytes = Vec::with_capacity(32);
    bytes.extend_from_slice(a.as_bytes());
    bytes.extend_from_slice(b.as_bytes());
    hex::encode(bytes)
}

/// The hex SHA-256 of a token: what the database stores and compares.
pub fn token_sha256(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

/// A token as the face accepts it from a cookie: 64 lower-case hex characters.
pub fn plausible_token(token: &str) -> bool {
    token.len() == 64
        && token
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// HMAC-SHA256 (RFC 2104).
pub fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    const BLOCK: usize = 64;
    let mut k = [0u8; BLOCK];
    if key.len() > BLOCK {
        k[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    inner.update(k.iter().map(|b| b ^ 0x36).collect::<Vec<u8>>());
    inner.update(message);
    let inner = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(k.iter().map(|b| b ^ 0x5c).collect::<Vec<u8>>());
    outer.update(inner);
    outer.finalize().into()
}

/// Compare two strings in time that does not depend on where they differ.
fn same(a: &str, b: &str) -> bool {
    use subtle::ConstantTimeEq;
    a.len() == b.len() && bool::from(a.as_bytes().ct_eq(b.as_bytes()))
}

/// A client identifier for one Plex sign-in: 128 random bits, 32 lower-case hex characters.
/// Made at each sign-in start, sent to plex.tv with that sign-in's calls alone and kept in its
/// signed PIN cookie, never reused.
pub fn new_client_id() -> String {
    let mut bytes = [0u8; 16];
    // The system's random source, as the session tokens' (uuid) and the role's salt use it.
    if getrandom::fill(&mut bytes).is_err() {
        bytes.copy_from_slice(uuid::Uuid::new_v4().as_bytes());
    }
    hex::encode(bytes)
}

/// A client identifier as [`new_client_id`] makes one.
fn plausible_client_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The sign-in a PIN cookie holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinCookie {
    pub pin_id: i64,
    /// The client identifier of this sign-in ([`new_client_id`]).
    pub client_id: String,
}

/// The PIN cookie's value: `<pin id>.<client identifier>.<expires, unix seconds>.<hmac>`.
pub fn pin_cookie_value(secret: &str, pin_id: i64, client_id: &str, expires_unix: i64) -> String {
    let mac = hmac_sha256(
        secret.as_bytes(),
        format!("pin|{pin_id}|{client_id}|{expires_unix}").as_bytes(),
    );
    format!("{pin_id}.{client_id}.{expires_unix}.{}", hex::encode(mac))
}

/// The sign-in of a PIN cookie whose signature holds and which has not expired. A cookie of an
/// earlier version (no client identifier) holds none.
pub fn read_pin_cookie(secret: &str, value: &str, now_unix: i64) -> Option<PinCookie> {
    let mut parts = value.split('.');
    let (id, client_id, expires, _mac) =
        (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() || !plausible_client_id(client_id) {
        return None;
    }
    let (pin_id, expires_unix): (i64, i64) = (id.parse().ok()?, expires.parse().ok()?);
    let want = pin_cookie_value(secret, pin_id, client_id, expires_unix);
    (same(&want, value) && expires_unix > now_unix && pin_id > 0).then(|| PinCookie {
        pin_id,
        client_id: client_id.to_string(),
    })
}

/// A `Set-Cookie` value for one of the face's cookies: host-only, the whole site, Secure,
/// HttpOnly, SameSite=Lax. `max_age` 0 clears it.
pub fn set_cookie(name: &str, value: &str, max_age: i64) -> String {
    format!("{name}={value}; Path=/; Max-Age={max_age}; Secure; HttpOnly; SameSite=Lax")
}

/// The face's own cookies from a `Cookie` header. Any other cookie is ignored.
pub fn own_cookies(header: Option<&str>) -> HashMap<&'static str, String> {
    let mut out = HashMap::new();
    let Some(header) = header else {
        return out;
    };
    for pair in header.split(';') {
        let Some((name, value)) = pair.trim().split_once('=') else {
            continue;
        };
        for own in [SESSION_COOKIE, PIN_COOKIE, RATINGS_COOKIE] {
            if name.trim() == own && !out.contains_key(own) {
                out.insert(own, value.trim().to_string());
            }
        }
    }
    out
}

/// A change asked for by a page of another site is refused: browsers say where a request
/// comes from in `Sec-Fetch-Site`, and in `Origin`, which must then be the face's own.
/// `Origin: null` is a page whose referrer policy withholds its address, as a proxy in front may
/// set it: it passes only when the browser itself says that the page is of this site.
pub fn same_origin(sec_fetch_site: Option<&str>, origin: Option<&str>, public_url: &str) -> bool {
    match (sec_fetch_site, origin) {
        (Some(site), _) if !matches!(site, "same-origin" | "none") => false,
        (Some("same-origin"), Some("null")) | (_, None) => true,
        (_, Some(o)) => o.trim_end_matches('/') == public_url,
    }
}

/// Read an `application/x-www-form-urlencoded` body (or a query string) into pairs, in order.
pub fn form_pairs(body: &str) -> Vec<(String, String)> {
    fn hex_value(b: u8) -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    }
    fn decode(s: &str) -> String {
        let bytes = s.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'+' => out.push(b' '),
                b'%' if i + 2 < bytes.len() => {
                    match (hex_value(bytes[i + 1]), hex_value(bytes[i + 2])) {
                        (Some(h), Some(l)) => {
                            out.push(h * 16 + l);
                            i += 2;
                        }
                        _ => out.push(b'%'),
                    }
                }
                b => out.push(b),
            }
            i += 1;
        }
        String::from_utf8_lossy(&out).into_owned()
    }
    body.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| match p.split_once('=') {
            Some((k, v)) => (decode(k), decode(v)),
            None => (decode(p), String::new()),
        })
        .collect()
}

/// The client a limit counts. The peer, unless the peer is a listed proxy: then the address
/// that proxy put last in `X-Forwarded-For`, and past each listed proxy before it (a tunnel in
/// front of the proxy). A header from a peer that is not listed is not read. An IPv6 client is
/// its /64, the block one subscriber holds. No peer (a test without a listener) is one client.
pub fn client_key(headers: &HeaderMap, peer: Option<IpAddr>, trusted: &[IpAddr]) -> IpAddr {
    /// Addresses read from the right of the header at most.
    const HOPS: usize = 8;
    let listed = |ip: IpAddr| trusted.iter().any(|t| t.to_canonical() == ip);
    let mut client = peer
        .map(|p| p.to_canonical())
        .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
    if listed(client) {
        let forwarded: Vec<&str> = headers
            .get_all("x-forwarded-for")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(','))
            .map(str::trim)
            .collect();
        for hop in forwarded.iter().rev().take(HOPS) {
            let Ok(ip) = hop.parse::<IpAddr>() else {
                break;
            };
            client = ip.to_canonical();
            if !listed(client) {
                break;
            }
        }
    }
    match client {
        IpAddr::V6(v6) => IpAddr::V6(Ipv6Addr::from(u128::from(v6) & !u128::from(u64::MAX))),
        v4 => v4,
    }
}

/// The IPv6 /48 of a client ([`client_key`]): a site, the block a tunnel broker or a business
/// holds, 65,536 /64s. An IPv4 client has none: its address is its whole share.
pub fn client_site(client: IpAddr) -> Option<IpAddr> {
    match client {
        IpAddr::V6(v6) => Some(IpAddr::V6(Ipv6Addr::from(
            u128::from(v6) & (u128::MAX << 80),
        ))),
        IpAddr::V4(_) => None,
    }
}

/// The clients a limiter keeps in each of its two generations.
pub const LIMITER_KEYS: usize = 8192;

/// One client's allowance: tokens that refill over the window.
#[derive(Clone, Copy)]
struct Bucket {
    tokens: f64,
    at: Instant,
}

/// The two generations of a limiter's clients.
struct Clients {
    current: HashMap<IpAddr, Bucket>,
    previous: HashMap<IpAddr, Bucket>,
    since: Instant,
}

/// A limit per client: `max` events at once, refilled over `window` (one every
/// `window / max`). The clients live in two generations of at most `keys` each. A generation
/// ends after one window (a client untouched that long has its whole allowance again, so
/// forgetting it changes nothing) or when it is full; the one before it is then dropped. A call
/// costs a lookup or two whatever the number of clients, and a flood of new clients can only
/// make others forget their counts sooner, never refuse them.
pub struct Limiter {
    max: f64,
    window: Duration,
    keys: usize,
    clients: Mutex<Clients>,
}

impl Limiter {
    pub fn new(max: usize, window: Duration) -> Limiter {
        Limiter::bounded(max, window, LIMITER_KEYS)
    }

    /// A limiter that keeps at most `keys` clients in each generation.
    pub fn bounded(max: usize, window: Duration, keys: usize) -> Limiter {
        Limiter {
            max: max.max(1) as f64,
            window: window.max(Duration::from_millis(1)),
            keys: keys.max(1),
            clients: Mutex::new(Clients {
                current: HashMap::new(),
                previous: HashMap::new(),
                since: Instant::now(),
            }),
        }
    }

    /// The clients it holds now.
    pub fn len(&self) -> usize {
        let c = self.clients.lock().unwrap_or_else(|e| e.into_inner());
        c.current.len() + c.previous.len()
    }

    /// Whether it holds no client.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Count one event for `key`; false when the key is over its limit (the event is not
    /// counted then).
    pub fn allow(&self, key: IpAddr) -> bool {
        self.allow_at(key, Instant::now())
    }

    /// [`Limiter::allow`] at `now`.
    fn allow_at(&self, key: IpAddr, now: Instant) -> bool {
        let mut c = self.clients.lock().unwrap_or_else(|e| e.into_inner());
        if now.duration_since(c.since) >= self.window
            || (c.current.len() >= self.keys && !c.current.contains_key(&key))
        {
            // A generation of plain values: dropping it frees its table and touches no entry.
            c.previous = std::mem::take(&mut c.current);
            c.since = now;
        }
        let kept = match c.current.get(&key) {
            Some(b) => Some(*b),
            None => c.previous.remove(&key),
        };
        let mut bucket = kept.unwrap_or(Bucket {
            tokens: self.max,
            at: now,
        });
        let refill = now.duration_since(bucket.at).as_secs_f64() / self.window.as_secs_f64();
        bucket.tokens = (bucket.tokens + refill * self.max).min(self.max);
        bucket.at = now;
        let allowed = bucket.tokens >= 1.0;
        if allowed {
            bucket.tokens -= 1.0;
        }
        c.current.insert(key, bucket);
        allowed
    }
}

/// The client identifiers of sign-ins whose Plex token was read: their PIN cookies start
/// nothing more. Kept for at least the life of a PIN cookie, in two bounded generations as the
/// limiter keeps its clients. A session keeps its sign-in in the database too
/// (`request_sessions.sign_in_sha256`), so a restart or another portal process starts no second
/// session from one sign-in.
pub struct Spent {
    life: Duration,
    keys: usize,
    sets: Mutex<(HashSet<String>, HashSet<String>, Instant)>,
}

impl Spent {
    pub fn new(life: Duration, keys: usize) -> Spent {
        Spent {
            life,
            keys: keys.max(1),
            sets: Mutex::new((HashSet::new(), HashSet::new(), Instant::now())),
        }
    }

    /// Whether the sign-in of `client_id` is spent.
    pub fn is_spent(&self, client_id: &str) -> bool {
        let s = self.sets.lock().unwrap_or_else(|e| e.into_inner());
        s.0.contains(client_id) || s.1.contains(client_id)
    }

    /// Spend the sign-in of `client_id`: true the first time, false when it was spent already.
    pub fn spend(&self, client_id: &str) -> bool {
        let now = Instant::now();
        let mut s = self.sets.lock().unwrap_or_else(|e| e.into_inner());
        if s.0.contains(client_id) || s.1.contains(client_id) {
            return false;
        }
        if now.duration_since(s.2) >= self.life || s.0.len() >= self.keys {
            s.1 = std::mem::take(&mut s.0);
            s.2 = now;
        }
        s.0.insert(client_id.to_string());
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_random_hex_and_stored_hashed() {
        let a = new_token();
        let b = new_token();
        assert_ne!(a, b);
        assert!(plausible_token(&a) && plausible_token(&b));
        assert_eq!(token_sha256(&a).len(), 64);
        assert_ne!(token_sha256(&a), a);
        assert!(!plausible_token("abc"));
        assert!(!plausible_token(&a.to_uppercase()));
    }

    #[test]
    fn hmac_matches_rfc_4231() {
        // RFC 4231, test case 2.
        let mac = hmac_sha256(b"Jefe", b"what do ya want for nothing?");
        assert_eq!(
            hex::encode(mac),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        // Test case 6: a key longer than the block.
        let mac = hmac_sha256(
            &[0xaa; 131],
            b"Test Using Larger Than Block-Size Key - Hash Key First",
        );
        assert_eq!(
            hex::encode(mac),
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
    }

    #[test]
    fn a_pin_cookie_holds_only_when_signed_and_fresh() {
        let secret = "0123456789abcdef0123456789abcdef";
        let client = new_client_id();
        let v = pin_cookie_value(secret, 42, &client, 2_000);
        assert_eq!(
            read_pin_cookie(secret, &v, 1_000),
            Some(PinCookie {
                pin_id: 42,
                client_id: client.clone()
            })
        );
        assert_eq!(read_pin_cookie(secret, &v, 2_000), None, "expired");
        assert_eq!(
            read_pin_cookie("another secret 0123456789abcdef!", &v, 1_000),
            None
        );
        let forged = v.replacen("42.", "43.", 1);
        assert_eq!(read_pin_cookie(secret, &forged, 1_000), None);
        let other = v.replacen(&client, &new_client_id(), 1);
        assert_eq!(
            read_pin_cookie(secret, &other, 1_000),
            None,
            "another sign-in's identifier"
        );
        assert_eq!(read_pin_cookie(secret, "42.2000", 1_000), None);
        assert_eq!(read_pin_cookie(secret, &format!("{v}.x"), 1_000), None);
        // A cookie of the earlier form, without an identifier, holds no sign-in.
        let mac = hmac_sha256(secret.as_bytes(), b"pin|42|2000");
        assert_eq!(
            read_pin_cookie(secret, &format!("42.2000.{}", hex::encode(mac)), 1_000),
            None
        );
    }

    #[test]
    fn each_client_identifier_is_new() {
        let ids: HashSet<String> = (0..1_000).map(|_| new_client_id()).collect();
        assert_eq!(ids.len(), 1_000);
        assert!(ids.iter().all(|id| plausible_client_id(id)));
    }

    #[test]
    fn a_sign_in_is_spent_once() {
        let spent = Spent::new(Duration::from_secs(900), 2);
        assert!(!spent.is_spent("a"));
        assert!(spent.spend("a"));
        assert!(spent.is_spent("a") && !spent.spend("a"));
        // Two generations of two: three more keep "a" no longer, and nothing grows past four.
        for k in ["b", "c", "d", "e"] {
            assert!(spent.spend(k));
        }
        assert!(spent.is_spent("e") && spent.is_spent("d"));
        assert!(!spent.is_spent("a"));
    }

    /// A client's allowance refills over the window: one event every window / max.
    #[test]
    fn the_limiter_refills_over_its_window() {
        let a: IpAddr = "192.0.2.1".parse().unwrap();
        let l = Limiter::new(2, Duration::from_secs(600));
        let t0 = Instant::now();
        assert!(l.allow_at(a, t0) && l.allow_at(a, t0));
        assert!(!l.allow_at(a, t0));
        let later = t0 + Duration::from_secs(360);
        assert!(l.allow_at(a, later), "one event back after half the window");
        assert!(!l.allow_at(a, later));
    }

    #[test]
    fn cookies_are_host_only_and_strict() {
        let c = set_cookie(SESSION_COOKIE, "abc", 60);
        assert!(c.starts_with("__Host-mq_session=abc;"));
        for part in ["Path=/", "Secure", "HttpOnly", "SameSite=Lax", "Max-Age=60"] {
            assert!(c.contains(part), "{part} in {c}");
        }
        assert!(!c.to_ascii_lowercase().contains("domain"));
        // Only the face's own cookies are read; the gate's cookie for .example.org is ignored.
        let jar = own_cookies(Some(
            "_oauth2_proxy=gate-session; __Host-mq_session=tok; mq_session=x; __Host-mq_pin=p",
        ));
        assert_eq!(jar.len(), 2);
        assert_eq!(jar.get(SESSION_COOKIE).map(String::as_str), Some("tok"));
        assert_eq!(jar.get(PIN_COOKIE).map(String::as_str), Some("p"));
        assert!(own_cookies(Some("_oauth2_proxy=a")).is_empty());
        assert!(own_cookies(None).is_empty());
    }

    #[test]
    fn changes_from_another_site_are_refused() {
        let me = "https://requests.example.org";
        assert!(same_origin(Some("same-origin"), Some(me), me));
        assert!(same_origin(None, None, me));
        assert!(!same_origin(Some("cross-site"), None, me));
        assert!(!same_origin(
            Some("same-site"),
            Some("https://singularr.example.org"),
            me
        ));
        assert!(!same_origin(None, Some("https://evil.example"), me));
        // A page that withholds its address: only the browser's own word counts.
        assert!(same_origin(Some("same-origin"), Some("null"), me));
        for site in [None, Some("none"), Some("same-site"), Some("cross-site")] {
            assert!(!same_origin(site, Some("null"), me), "{site:?}");
        }
    }

    #[test]
    fn forms_are_read_in_order() {
        assert_eq!(
            form_pairs("seasons=1&seasons=2&title=Breaking+Bad%21&empty="),
            vec![
                ("seasons".to_string(), "1".to_string()),
                ("seasons".to_string(), "2".to_string()),
                ("title".to_string(), "Breaking Bad!".to_string()),
                ("empty".to_string(), String::new()),
            ]
        );
        assert_eq!(
            form_pairs("q=caf%C3%A9&bad=%zz&end=%4"),
            vec![
                ("q".to_string(), "café".to_string()),
                ("bad".to_string(), "%zz".to_string()),
                ("end".to_string(), "%4".to_string()),
            ]
        );
        assert!(form_pairs("").is_empty());
    }

    #[test]
    fn the_limiter_counts_per_key() {
        let (a, b): (IpAddr, IpAddr) = ("192.0.2.1".parse().unwrap(), "192.0.2.2".parse().unwrap());
        let l = Limiter::new(2, Duration::from_secs(60));
        assert!(l.allow(a));
        assert!(l.allow(a));
        assert!(!l.allow(a));
        assert!(l.allow(b));
    }

    /// However many clients come, the limiter keeps a bounded number. One that comes after a
    /// flood of others has its whole allowance.
    #[test]
    fn the_limiter_keeps_a_bounded_number_of_clients() {
        let l = Limiter::bounded(3, Duration::from_secs(600), 500);
        for n in 0..5_000u32 {
            l.allow(IpAddr::V4(std::net::Ipv4Addr::from(0x0a00_0000 + n)));
        }
        assert!(l.len() <= 1_000, "{} clients kept", l.len());
        let late: IpAddr = "192.0.2.200".parse().unwrap();
        assert!(l.allow(late) && l.allow(late) && l.allow(late));
        assert!(!l.allow(late));
    }
}
