//! Where a channel may send. Every address a destination resolves to is judged before anything
//! goes, and the message goes to the addresses judged, by no other name. Pure, but for the
//! question whether this machine holds an address (a socket bound for a moment, nothing sent).
//!
//! - **Never**, whoever sets it: loopback, link-local (the cloud metadata addresses with it),
//!   unspecified, multicast and broadcast, the reserved ranges, and the workspace's own
//!   listening address.
//! - **An integration's**: its address and port, as written or as its name resolves on the
//!   installation's own network. A name that resolves to public addresses is compared by name:
//!   a public address may be shared by many services.
//! - **The installation's own network** (private and carrier-grade ranges, unique local, the
//!   home's own networks of `SINGULARR_HOME_NETWORKS`, and every address this machine holds, at
//!   any port): the owner's to set. A key is refused.
//! - Every other address: anyone's.
//!
//! An IPv4 address written as IPv6 (mapped, compatible, NAT64, 6to4) is judged as that IPv4
//! address. A name that resolves to no address is refused.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

/// Who set a destination: the owner (or a key with full control), or another key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Owner,
    Key,
}

impl Scope {
    /// The scope of an actor as the journal names it: the owner signed in and a key with full
    /// control are the owner's, anything else (`key:<id>:<name>`) is held to a key's.
    pub fn of(actor: &str) -> Scope {
        if crate::core::auth::acts_as_owner(actor) {
            Scope::Owner
        } else {
            Scope::Key
        }
    }
}

/// Why an address is refused, the gravest first when several apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Refusal {
    /// The installation's own network, set by a key.
    Private,
    /// An integration's address and port.
    Integration,
    /// Refused whoever sets it.
    Never,
}

impl Refusal {
    /// The words of the field's error.
    pub fn words(self) -> &'static str {
        match self {
            Refusal::Never => "Address not allowed",
            Refusal::Integration => "An integration's address",
            Refusal::Private => "Only the owner can set a private address",
        }
    }
}

/// A network written as an address and the length of its prefix: `2001:db8:5:6::/64`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Network {
    pub ip: IpAddr,
    pub prefix: u8,
}

impl Network {
    /// `<address>/<prefix length>`, the prefix at most 32 for IPv4 and 128 for IPv6.
    pub fn parse(text: &str) -> Result<Network, String> {
        let bad = || {
            format!(
                "`{}` is not a network such as 2001:db8:5:6::/64",
                text.trim()
            )
        };
        let (ip, prefix) = text.trim().split_once('/').ok_or_else(bad)?;
        let ip: IpAddr = ip.parse().map_err(|_| bad())?;
        let prefix: u8 = prefix.parse().map_err(|_| bad())?;
        let most = if ip.is_ipv4() { 32 } else { 128 };
        if prefix > most {
            return Err(bad());
        }
        Ok(Network { ip, prefix })
    }

    /// Whether `ip` is in the network. An IPv4 address written as IPv6 is judged as itself.
    pub fn contains(&self, ip: IpAddr) -> bool {
        let bits = |ip: IpAddr| match ip {
            IpAddr::V4(v4) => (u128::from(v4.to_bits()), 32),
            IpAddr::V6(v6) => (v6.to_bits(), 128),
        };
        let (net, width) = bits(self.ip);
        let (asked, asked_width) = bits(plain(ip));
        if width != asked_width {
            return false;
        }
        let shift = width - u32::from(self.prefix);
        shift >= width || (net >> shift) == (asked >> shift)
    }
}

/// What the judgment knows of the workspace.
#[derive(Debug, Clone, Default)]
pub struct Known {
    /// Where the workspace listens. An unspecified IP: every address this machine holds.
    pub listen: Option<SocketAddr>,
    /// Integrations' addresses with their ports: those written as an IP, and those their names
    /// resolve to on the installation's own network.
    pub integrations: Vec<SocketAddr>,
    /// Integrations' host names (lower case, no trailing dot) with their ports.
    pub integration_names: Vec<(String, u16)>,
    /// The home's own networks beyond the private ranges (`SINGULARR_HOME_NETWORKS`): a home's
    /// global IPv6 prefix, a public IPv4 range of its own.
    pub home: Vec<Network>,
    /// Addresses this machine holds that the judgment is told of, beside those a socket binds to.
    pub held: Vec<IpAddr>,
}

/// A host name as it is compared: lower case, without the trailing dot.
pub fn bare(host: &str) -> String {
    host.trim_end_matches('.').to_ascii_lowercase()
}

/// The IPv4 address an IPv6 address carries (mapped `::ffff:a.b.c.d`, compatible `::a.b.c.d`,
/// NAT64 `64:ff9b::a.b.c.d`, 6to4 `2002:aabb:ccdd::/48`), else the address itself.
pub fn plain(ip: IpAddr) -> IpAddr {
    let IpAddr::V6(v6) = ip else {
        return ip;
    };
    if let Some(v4) = v6.to_ipv4_mapped() {
        return IpAddr::V4(v4);
    }
    let s = v6.segments();
    let carried = || {
        let [a, b] = s[6].to_be_bytes();
        let [c, d] = s[7].to_be_bytes();
        IpAddr::V4(Ipv4Addr::new(a, b, c, d))
    };
    // `::a.b.c.d`, the deprecated compatible form; `::` and `::1` are themselves.
    let compatible = s[..6] == [0; 6] && (s[6] != 0 || s[7] > 1);
    let nat64 = s[..6] == [0x64, 0xff9b, 0, 0, 0, 0];
    if s[0] == 0x2002 {
        let [a, b] = s[1].to_be_bytes();
        let [c, d] = s[2].to_be_bytes();
        return IpAddr::V4(Ipv4Addr::new(a, b, c, d));
    }
    if compatible || nat64 { carried() } else { ip }
}

/// Refused whoever sets it: loopback, link-local, unspecified, `0.0.0.0/8`, multicast,
/// broadcast, `240.0.0.0/4`, the IETF's `192.0.0.0/24` and the 6to4 relays' `192.88.99.0/24`,
/// the metadata and platform addresses that sit outside link-local, the local-use NAT64 prefix
/// `64:ff9b:1::/48` and Teredo `2001::/32`.
fn never(ip: IpAddr) -> bool {
    match plain(ip) {
        IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
            v4.is_loopback()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_multicast()
                || a == 0
                || a >= 240
                || (a, b, c) == (192, 0, 0)
                || (a, b, c) == (192, 88, 99)
                || v4 == Ipv4Addr::new(100, 100, 100, 200)
                || v4 == Ipv4Addr::new(168, 63, 129, 16)
        }
        IpAddr::V6(v6) => {
            let s = v6.segments();
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (s[0] & 0xffc0) == 0xfe80
                || v6 == Ipv6Addr::new(0xfd00, 0xec2, 0, 0, 0, 0, 0, 0x254)
                || (s[0], s[1], s[2]) == (0x64, 0xff9b, 1)
                || (s[0], s[1]) == (0x2001, 0)
        }
    }
}

/// The installation's own network: `10/8`, `172.16/12`, `192.168/16`, carrier-grade
/// `100.64/10`, benchmarking `198.18/15`, unique local `fc00::/7`, site-local `fec0::/10`.
fn private(ip: IpAddr) -> bool {
    match plain(ip) {
        IpAddr::V4(v4) => {
            let [a, b, _, _] = v4.octets();
            v4.is_private() || (a == 100 && (b & 0xc0) == 64) || (a == 198 && (b & 0xfe) == 18)
        }
        IpAddr::V6(v6) => {
            let first = v6.segments()[0];
            (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfec0
        }
    }
}

/// Whether an address is on no network of the installation's own: one a public name may share.
pub fn public(ip: IpAddr) -> bool {
    !never(ip) && !private(ip)
}

/// Whether this machine holds `ip`: one it was told of, or one a socket binds to (nothing is
/// sent). Loopback is refused before this is asked.
fn held(ip: IpAddr, known: &Known) -> bool {
    known.held.contains(&ip) || (!ip.is_unspecified() && std::net::UdpSocket::bind((ip, 0)).is_ok())
}

/// Whether `ip` is on the installation's own network: the private ranges, the home's own
/// networks, an address this machine holds.
fn home(ip: IpAddr, known: &Known) -> bool {
    private(ip) || known.home.iter().any(|net| net.contains(ip)) || held(ip, known)
}

/// Whether `addr` is the workspace's own listening address.
fn own(addr: SocketAddr, listen: Option<SocketAddr>) -> bool {
    let Some(listen) = listen else {
        return false;
    };
    if addr.port() != listen.port() {
        return false;
    }
    let ip = plain(addr.ip());
    if listen.ip().is_unspecified() {
        // An address this machine holds is one a socket binds to.
        ip.is_loopback() || std::net::UdpSocket::bind((ip, 0)).is_ok()
    } else {
        ip == plain(listen.ip())
    }
}

/// Judge a destination: its host as written and every address it resolves to, at its port.
/// One refused address refuses it all, for the gravest reason; no address refuses it.
pub fn judge(host: &str, addrs: &[SocketAddr], scope: Scope, known: &Known) -> Result<(), Refusal> {
    let name = bare(host);
    let mut refusal = addrs.is_empty().then_some(Refusal::Never);
    for addr in addrs {
        let ip = plain(addr.ip());
        let this = if never(ip) || own(*addr, known.listen) {
            Some(Refusal::Never)
        } else if known
            .integration_names
            .iter()
            .any(|(n, port)| *n == name && *port == addr.port())
            || known
                .integrations
                .iter()
                .any(|i| plain(i.ip()) == ip && i.port() == addr.port())
        {
            Some(Refusal::Integration)
        } else if scope == Scope::Key && home(ip, known) {
            Some(Refusal::Private)
        } else {
            None
        };
        refusal = refusal.max(this);
    }
    match refusal {
        Some(why) => Err(why),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests;
