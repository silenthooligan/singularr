use super::*;

fn at(addr: &str) -> SocketAddr {
    addr.parse().unwrap()
}

fn judged(addr: &str, scope: Scope, known: &Known) -> Result<(), Refusal> {
    judge("host.example.net", &[at(addr)], scope, known)
}

#[test]
fn an_ipv4_address_written_as_ipv6_is_judged_as_itself() {
    for (written, plain_ip) in [
        ("::ffff:127.0.0.1", "127.0.0.1"),
        ("::127.0.0.1", "127.0.0.1"),
        ("64:ff9b::a9fe:a9fe", "169.254.169.254"),
        ("::ffff:10.0.0.60", "10.0.0.60"),
        ("::1", "::1"),
        ("::", "::"),
        ("2001:db8::1", "2001:db8::1"),
    ] {
        let ip: IpAddr = written.parse().unwrap();
        assert_eq!(plain(ip), plain_ip.parse::<IpAddr>().unwrap(), "{written}");
    }
}

#[test]
fn some_addresses_are_refused_whoever_sets_them() {
    let known = Known::default();
    for addr in [
        "127.0.0.1:80",
        "127.8.9.10:443",
        "[::1]:443",
        "[::ffff:127.0.0.1]:443",
        "169.254.169.254:80",
        "[fe80::1]:443",
        "[fd00:ec2::254]:80",
        "0.0.0.0:80",
        "0.1.2.3:80",
        "[::]:80",
        "224.0.0.251:80",
        "[ff02::1]:80",
        "255.255.255.255:80",
        "240.0.0.1:80",
        "[64:ff9b::7f00:1]:80",
    ] {
        assert_eq!(
            judged(addr, Scope::Owner, &known),
            Err(Refusal::Never),
            "{addr}"
        );
    }
    // A cloud's metadata address inside the carrier-grade range, by its octets.
    let metadata = SocketAddr::from(([100, 100, 100, 200], 80));
    assert_eq!(
        judge("host.example.net", &[metadata], Scope::Owner, &known),
        Err(Refusal::Never)
    );
}

#[test]
fn the_installation_s_own_network_is_the_owner_s() {
    let known = Known::default();
    // `192.168/16` and the carrier-grade `100.64/10` by their octets; `::ffff:c0a8:114` is an
    // address of `192.168/16` written as IPv6.
    let mut own: Vec<SocketAddr> = [
        "10.1.2.3:80",
        "172.16.0.1:80",
        "172.31.255.255:80",
        "198.18.0.1:80",
        "[fd12:3456::7]:8080",
        "[fec0::1]:80",
        "[::ffff:c0a8:114]:80",
    ]
    .into_iter()
    .map(at)
    .collect();
    for octets in [[192, 168, 1, 20], [100, 64, 0, 7], [100, 127, 255, 1]] {
        own.push(SocketAddr::from((octets, 443)));
    }
    for addr in own {
        let one = [addr];
        assert_eq!(
            judge("host.example.net", &one, Scope::Owner, &known),
            Ok(()),
            "{addr}"
        );
        assert_eq!(
            judge("host.example.net", &one, Scope::Key, &known),
            Err(Refusal::Private),
            "{addr}"
        );
    }
    for addr in [
        "203.0.113.9:443",
        "172.32.0.1:80",
        "100.128.0.1:80",
        "[2001:db8::1]:443",
    ] {
        assert_eq!(judged(addr, Scope::Key, &known), Ok(()), "{addr}");
    }
}

#[test]
fn an_integration_is_refused_by_address_and_port_or_by_name() {
    let known = Known {
        listen: None,
        integrations: vec![at("10.0.0.60:8787")],
        integration_names: vec![("radarr.example.com".to_string(), 443)],
        ..Known::default()
    };
    for addr in ["10.0.0.60:8787", "[::ffff:10.0.0.60]:8787"] {
        assert_eq!(
            judged(addr, Scope::Owner, &known),
            Err(Refusal::Integration),
            "{addr}"
        );
    }
    assert_eq!(judged("10.0.0.60:9000", Scope::Owner, &known), Ok(()));
    for host in ["radarr.example.com", "RADARR.Example.com."] {
        assert_eq!(
            judge(host, &[at("203.0.113.7:443")], Scope::Key, &known),
            Err(Refusal::Integration),
            "{host}"
        );
    }
    assert_eq!(
        judge(
            "radarr.example.com",
            &[at("203.0.113.7:8443")],
            Scope::Key,
            &known
        ),
        Ok(())
    );
    // One refused answer of several refuses the name, for the gravest reason.
    assert_eq!(
        judge(
            "mixed.example.net",
            &[at("203.0.113.9:80"), at("10.0.0.60:8787"), at("[::1]:80")],
            Scope::Key,
            &known
        ),
        Err(Refusal::Never)
    );
}

#[test]
fn the_workspace_s_own_listening_address_is_refused() {
    let exact = Known {
        listen: Some(at("203.0.113.50:3000")),
        ..Known::default()
    };
    assert_eq!(
        judged("203.0.113.50:3000", Scope::Owner, &exact),
        Err(Refusal::Never)
    );
    assert_eq!(judged("203.0.113.50:3001", Scope::Owner, &exact), Ok(()));
    assert_eq!(judged("203.0.113.51:3000", Scope::Owner, &exact), Ok(()));
    // Listening on every address: any this machine holds, at the port.
    let every = Known {
        listen: Some(at("0.0.0.0:3000")),
        ..Known::default()
    };
    assert!(own(at("127.0.0.1:3000"), every.listen));
    assert!(!own(at("203.0.113.50:3000"), every.listen), "not held here");
    assert!(!own(at("127.0.0.1:3001"), every.listen));
}

#[test]
fn an_actor_s_scope_and_the_refusals_words() {
    assert_eq!(Scope::of("user:owner@example.com"), Scope::Owner);
    assert_eq!(Scope::of("key:7+full:setup"), Scope::Owner);
    assert_eq!(Scope::of("key:7:notifier"), Scope::Key);
    assert_eq!(Scope::of("sync:test"), Scope::Key);
    assert_eq!(Refusal::Never.words(), "Address not allowed");
    assert_eq!(Refusal::Integration.words(), "An integration's address");
    assert_eq!(
        Refusal::Private.words(),
        "Only the owner can set a private address"
    );
    assert!(public("203.0.113.9".parse().unwrap()));
    assert!(!public("10.0.0.1".parse().unwrap()));
    assert_eq!(bare("Hooks.Example.COM."), "hooks.example.com");
}

#[test]
fn reserved_ranges_and_a_cloud_s_platform_address_are_refused_whoever_sets_them() {
    let known = Known::default();
    for addr in [
        // IETF protocol assignments, and the 6to4 relays' anycast.
        "192.0.0.8:80",
        "192.88.99.1:80",
        // Azure's platform address, which answers only from inside Azure.
        "168.63.129.16:80",
        // The local-use NAT64 prefix, and Teredo.
        "[64:ff9b:1::a00:1]:80",
        "[2001:0:4136:e378:8000:63bf:3fff:fdd2]:80",
        // 6to4 carries an IPv4 address: here 127.0.0.1.
        "[2002:7f00:1::1]:80",
    ] {
        assert_eq!(
            judged(addr, Scope::Owner, &known),
            Err(Refusal::Never),
            "{addr}"
        );
    }
    // 6to4 is judged as the IPv4 address it carries: 10.20.0.40, then 203.0.113.1.
    assert_eq!(
        judged("[2002:a14:28::1]:80", Scope::Key, &known),
        Err(Refusal::Private)
    );
    assert_eq!(judged("[2002:cb00:7101::1]:80", Scope::Key, &known), Ok(()));
}

#[test]
fn a_name_with_no_address_is_refused() {
    assert_eq!(
        judge("host.example.net", &[], Scope::Owner, &Known::default()),
        Err(Refusal::Never)
    );
}

#[test]
fn the_home_s_own_networks_and_this_machine_s_addresses_are_the_owner_s() {
    let known = Known {
        home: vec![
            Network::parse("2001:db8:5:6::/64").unwrap(),
            Network::parse("198.51.100.0/24").unwrap(),
        ],
        held: vec!["203.0.113.80".parse().unwrap()],
        ..Known::default()
    };
    for addr in [
        "[2001:db8:5:6::50]:443",
        "198.51.100.9:8080",
        "203.0.113.80:8080",
        "[::ffff:203.0.113.80]:25",
    ] {
        assert_eq!(
            judged(addr, Scope::Key, &known),
            Err(Refusal::Private),
            "{addr}"
        );
        assert_eq!(judged(addr, Scope::Owner, &known), Ok(()), "{addr}");
    }
    for addr in [
        "[2001:db8:5:7::50]:443",
        "198.51.101.9:80",
        "203.0.113.81:8080",
    ] {
        assert_eq!(judged(addr, Scope::Key, &known), Ok(()), "{addr}");
    }
}

/// The server is told of no address it holds: one a socket binds to is its own. The address a
/// call out would leave from is found without sending anything (a UDP socket connected to a
/// documentation address); with no route out there is none to find.
#[test]
fn an_address_a_socket_binds_to_is_this_machine_s() {
    let Ok(socket) = std::net::UdpSocket::bind("0.0.0.0:0") else {
        return;
    };
    if socket.connect("192.0.2.1:9").is_err() {
        return;
    }
    let Ok(local) = socket.local_addr() else {
        return;
    };
    let ip = local.ip();
    if ip.is_unspecified() || ip.is_loopback() {
        return;
    }
    assert!(held(ip, &Known::default()), "{ip}");
    assert!(!held("192.0.2.1".parse().unwrap(), &Known::default()));
}

#[test]
fn a_network_is_read_with_its_prefix() {
    let net = Network::parse(" 2001:db8:5:6::/64 ").unwrap();
    assert!(net.contains("2001:db8:5:6:ffff::1".parse().unwrap()));
    assert!(!net.contains("2001:db8:5:7::1".parse().unwrap()));
    assert!(!net.contains("10.0.0.1".parse().unwrap()));
    let v4 = Network::parse("198.51.100.7/24").unwrap();
    assert!(v4.contains("198.51.100.200".parse().unwrap()));
    assert!(v4.contains("::ffff:198.51.100.1".parse().unwrap()));
    assert!(!v4.contains("198.51.101.1".parse().unwrap()));
    assert!(
        Network::parse("0.0.0.0/0")
            .unwrap()
            .contains("203.0.113.9".parse().unwrap())
    );
    for bad in [
        "2001:db8::",
        "10.0.0.0/33",
        "2001:db8::/129",
        "example.net/24",
        "",
    ] {
        assert!(Network::parse(bad).is_err(), "{bad}");
    }
}
