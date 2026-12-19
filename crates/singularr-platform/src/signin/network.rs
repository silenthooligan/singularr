//! Where a sign-in comes from, and whether a password may cross that path. A password goes
//! over HTTPS, or over plain HTTP from the same host or a private network. A proxy listed in
//! `SINGULARR_TRUSTED_PROXY_IPS` is believed for `X-Forwarded-For` and `X-Forwarded-Proto`: that
//! is what listing it means. From it the scheme is its `X-Forwarded-Proto` and the client the last
//! address of its `X-Forwarded-For`, which it must send: a listed proxy is never taken for the
//! client itself. A request that names a forwarded client without coming from a listed proxy
//! cannot be placed and is refused.

use axum::http::HeaderMap;
use std::net::IpAddr;

/// Headers a proxy names the client or the scheme in.
const FORWARDED: [&str; 4] = [
    "forwarded",
    "x-forwarded-for",
    "x-forwarded-proto",
    "x-real-ip",
];

/// Where a request came from, as far as the server can tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Source {
    /// The client: the peer, or the client a listed proxy names.
    pub client: Option<IpAddr>,
    /// The request reached the server or its listed proxy over HTTPS.
    pub https: bool,
    /// It names a forwarded client but no listed proxy sent it, or a listed proxy sent it and
    /// named no single client.
    pub unplaced: bool,
    /// A listed proxy sent it without `X-Forwarded-For`: the proxy must name the client.
    pub unnamed: bool,
}

/// On the same host or a private network: loopback, 10/8, 172.16/12, 192.168/16, link-local,
/// the shared 100.64/10 (a carrier's or a tailnet's), unique local fc00::/7 and fe80::/10.
pub fn private(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || (a == 100 && (b & 0xc0) == 64)
        }
        IpAddr::V6(v6) => {
            let first = v6.segments()[0];
            v6.is_loopback() || (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80
        }
    }
}

/// One header's single value, trimmed. A header sent twice gives none: a proxy may have judged
/// the one value and the server would read the other.
fn single<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut all = headers.get_all(name).iter();
    let first = all.next()?;
    if all.next().is_some() {
        return None;
    }
    first.to_str().ok().map(str::trim)
}

/// Where a request came from: `peer` is the TCP peer, `trusted` the listed proxies.
pub fn source(peer: Option<IpAddr>, headers: &HeaderMap, trusted: &[IpAddr]) -> Source {
    let forwarded = FORWARDED.iter().any(|h| headers.contains_key(*h));
    let Some(peer) = peer.map(|p| p.to_canonical()) else {
        return Source {
            client: None,
            https: false,
            unplaced: true,
            unnamed: false,
        };
    };
    let listed = trusted.iter().any(|t| t.to_canonical() == peer);
    if !listed {
        // The server itself speaks plain HTTP.
        return Source {
            client: Some(peer),
            https: false,
            unplaced: forwarded,
            unnamed: false,
        };
    }
    let https =
        single(headers, "x-forwarded-proto").is_some_and(|p| p.eq_ignore_ascii_case("https"));
    // A listed proxy is not the client: without the header it names nobody.
    let named = headers.get_all("x-forwarded-for").iter().count();
    let client = match named {
        0 => None,
        1 => single(headers, "x-forwarded-for")
            .and_then(|list| list.rsplit(',').next())
            .and_then(|last| last.trim().parse::<IpAddr>().ok())
            .map(|ip| ip.to_canonical()),
        _ => None,
    };
    Source {
        client,
        https,
        unplaced: client.is_none(),
        unnamed: named == 0,
    }
}

impl Source {
    /// Whether a password may be sent this way.
    pub fn allows_a_password(&self) -> bool {
        !self.unplaced && (self.https || self.client.is_some_and(private))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (n, v) in pairs {
            h.append(*n, v.parse().unwrap());
        }
        h
    }

    #[test]
    fn private_is_the_same_host_and_the_private_ranges() {
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "172.31.255.255",
            "169.254.1.1",
            "::1",
            "fd12::1",
            "fe80::1",
            "::ffff:172.16.5.20",
        ] {
            assert!(private(ip.parse().unwrap()), "{ip}");
        }
        // The last private range of RFC 1918 and the shared range of RFC 6598 (a tailnet's), from
        // their octets: the public export refuses them written out.
        for octets in [[192, 168, 1, 20], [100, 64, 0, 1], [100, 127, 255, 255]] {
            let v4 = std::net::Ipv4Addr::from(octets);
            assert!(private(IpAddr::V4(v4)), "{v4}");
            assert!(private(IpAddr::V6(v4.to_ipv6_mapped())), "{v4} mapped");
        }
        for ip in [
            "198.51.100.7",
            "172.32.0.1",
            "100.128.0.1",
            "8.8.8.8",
            "2001:db8::1",
            "::ffff:198.51.100.7",
        ] {
            assert!(!private(ip.parse().unwrap()), "{ip}");
        }
    }

    /// Plain HTTP from a public address is refused; from a private one it is taken; HTTPS through
    /// a listed proxy is taken from anywhere.
    #[test]
    fn a_password_crosses_https_or_a_private_network_only() {
        let trusted: Vec<IpAddr> = vec!["192.0.2.10".parse().unwrap()];
        let at = |peer: &str, pairs: &[(&'static str, &str)]| {
            source(Some(peer.parse().unwrap()), &headers(pairs), &trusted)
        };
        assert!(at("172.16.5.20", &[]).allows_a_password());
        assert!(at("127.0.0.1", &[]).allows_a_password());
        assert!(!at("198.51.100.7", &[]).allows_a_password());
        // A forwarded client from a peer that is not listed cannot be placed.
        assert!(!at("172.16.5.20", &[("x-forwarded-for", "198.51.100.7")]).allows_a_password());
        assert!(!at("172.16.5.20", &[("x-forwarded-proto", "https")]).allows_a_password());
        // Through the listed proxy.
        let proxied = at(
            "192.0.2.10",
            &[
                ("x-forwarded-for", "203.0.113.5, 198.51.100.7"),
                ("x-forwarded-proto", "https"),
            ],
        );
        assert_eq!(proxied.client, Some("198.51.100.7".parse().unwrap()));
        assert!(proxied.allows_a_password());
        assert!(
            !at(
                "192.0.2.10",
                &[
                    ("x-forwarded-for", "198.51.100.7"),
                    ("x-forwarded-proto", "http")
                ]
            )
            .allows_a_password()
        );
        assert!(
            at(
                "192.0.2.10",
                &[
                    ("x-forwarded-for", "172.16.5.20"),
                    ("x-forwarded-proto", "http")
                ]
            )
            .allows_a_password()
        );
        // A header sent twice places nothing.
        assert!(
            !at(
                "192.0.2.10",
                &[
                    ("x-forwarded-for", "172.16.5.20"),
                    ("x-forwarded-for", "198.51.100.7")
                ]
            )
            .allows_a_password()
        );
        assert!(!source(None, &HeaderMap::new(), &trusted).allows_a_password());
    }

    /// A listed proxy that sends no `X-Forwarded-For` is not taken for the client, even over
    /// HTTPS: it names nobody, and says so apart from a header it sent twice.
    #[test]
    fn a_listed_proxy_without_the_header_names_no_client() {
        let trusted: Vec<IpAddr> =
            vec!["192.0.2.10".parse().unwrap(), "172.16.0.1".parse().unwrap()];
        for proxy in ["192.0.2.10", "172.16.0.1"] {
            for pairs in [&[][..], &[("x-forwarded-proto", "https")][..]] {
                let s = source(Some(proxy.parse().unwrap()), &headers(pairs), &trusted);
                assert_eq!(s.client, None, "{proxy} {pairs:?}");
                assert!(s.unnamed && s.unplaced, "{proxy} {pairs:?}");
                assert!(!s.allows_a_password(), "{proxy} {pairs:?}");
            }
        }
        let twice = source(
            Some("192.0.2.10".parse().unwrap()),
            &headers(&[
                ("x-forwarded-for", "172.16.5.20"),
                ("x-forwarded-for", "172.16.5.21"),
            ]),
            &trusted,
        );
        assert!(twice.unplaced && !twice.unnamed);
        // A peer that is not listed is the client, as before.
        let direct = source(
            Some("172.16.0.2".parse().unwrap()),
            &HeaderMap::new(),
            &trusted,
        );
        assert_eq!(direct.client, Some("172.16.0.2".parse().unwrap()));
        assert!(!direct.unnamed && direct.allows_a_password());
    }
}
