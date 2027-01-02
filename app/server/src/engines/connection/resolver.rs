use crate::core::config::forbidden_plex_ip;
use crate::core::config::{Config, IntegrationType};
use crate::core::outbound::{Allowlist, Outbound, OutboundError};
use crate::engines::service_connection::has_own_address;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use std::io;
use std::net::SocketAddr;

/// Give each connection saved on the page its own resolver and direct HTTP client. Deployment
/// settings and the other integrations retain the transport chosen by the operator.
pub fn outbound(config: &Config, allow: Allowlist) -> Result<Outbound, OutboundError> {
    direct(Outbound::new(allow, config.bootstrap.http_timeout)?, config)
}

/// The same over a way out that is there.
pub(crate) fn direct(mut out: Outbound, config: &Config) -> Result<Outbound, OutboundError> {
    let plex = config
        .integrations
        .iter()
        .filter(|i| i.kind == IntegrationType::Plex && i.source == "saved")
        .map(|i| i.id.as_str());
    // A service with an address of its own is at the one the program names, never at one typed in.
    let services = config
        .saved_services
        .iter()
        .copied()
        .filter(|id| !has_own_address(id));
    for id in plex.chain(services) {
        out = out.with_direct_resolver(id, config.bootstrap.http_timeout, SavedEndpointDns)?;
    }
    Ok(out)
}

pub(crate) struct SavedEndpointDns;

impl Resolve for SavedEndpointDns {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let answers = tokio::net::lookup_host((name.as_str(), 0)).await?;
            Ok(checked_answers(answers)?)
        })
    }
}

// Hand the actual connector exactly the socket addresses checked in this lookup. It must
// never resolve the name a second time or fall back to an unchecked address.
fn checked_answers(answers: impl Iterator<Item = SocketAddr>) -> io::Result<Addrs> {
    let mut allowed = Vec::new();
    for addr in answers {
        if forbidden_plex_ip(addr.ip()) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "The service name resolves to a restricted address",
            ));
        }
        allowed.push(addr);
    }
    if allowed.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "The service name has no addresses",
        ));
    }
    Ok(Box::new(allowed.into_iter()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{IpAddr, Ipv4Addr};

    fn addr(ip: &str) -> SocketAddr {
        SocketAddr::new(ip.parse::<IpAddr>().unwrap(), 0)
    }

    #[test]
    fn saved_plex_accepts_the_resolved_compose_and_lan_addresses_in_order() {
        let addresses = [
            addr("172.20.0.3"),
            SocketAddr::from((Ipv4Addr::new(192, 168, 1, 20), 0)),
            addr("fd42::20"),
            addr("127.0.0.1"),
        ];
        let accepted: Vec<_> = checked_answers(addresses.into_iter()).unwrap().collect();
        assert_eq!(accepted, addresses);
        assert!(matches!(
            checked_answers(std::iter::empty()),
            Err(e) if e.kind() == io::ErrorKind::NotFound
        ));
    }

    #[test]
    fn saved_plex_rejects_the_entire_answer_if_any_address_is_restricted() {
        let allowed = addr("172.20.0.3");
        for blocked in [
            addr("169.254.1.2"),
            addr("0.0.0.0"),
            addr("224.0.0.1"),
            addr("255.255.255.255"),
            SocketAddr::from((Ipv4Addr::new(100, 100, 100, 200), 0)),
            addr("fe80::1"),
            addr("::"),
            addr("ff02::1"),
            addr("fd00:ec2::254"),
            addr("::ffff:169.254.1.2"),
        ] {
            for answer in [[allowed, blocked], [blocked, allowed]] {
                assert!(matches!(
                    checked_answers(answer.into_iter()),
                    Err(e) if e.kind() == io::ErrorKind::PermissionDenied
                ));
            }
        }
    }
}
