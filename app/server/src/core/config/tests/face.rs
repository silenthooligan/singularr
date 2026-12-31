//! The tests of the Requests face's configuration.
use super::*;

fn face_env() -> BTreeMap<&'static str, &'static str> {
    BTreeMap::from([
        (
            "SINGULARR_REQUESTS_DATABASE_URL",
            "postgres://singularr_requests:face-db-secret@10.0.0.83:5432/singularr",
        ),
        (
            "SINGULARR_REQUESTS_SESSION_SECRET",
            "0123456789abcdef0123456789abcdef-session",
        ),
        ("SINGULARR_TMDB_TOKEN", "tmdb-secret-token"),
        (
            "SINGULARR_REQUESTS_PUBLIC_URL",
            "https://requests.example.org/",
        ),
    ])
}

#[test]
fn the_face_is_chosen_by_singularr_face() {
    assert_eq!(Face::from_env(&BTreeMap::new()).unwrap(), Face::Owner);
    let e = BTreeMap::from([("SINGULARR_FACE", "Requests")]);
    assert_eq!(Face::from_env(&e).unwrap(), Face::Requests);
    let e = BTreeMap::from([("SINGULARR_FACE", "public")]);
    assert!(matches!(Face::from_env(&e), Err(ConfigError::Invalid(..))));
}

/// The proxies in front of the portal are its own list. An entry that is no address is
/// left out with a warning that names it.
#[test]
fn the_portal_reads_its_own_proxy_list() {
    let c = RequestsFaceConfig::from(&face_env()).unwrap();
    assert!(c.trusted_proxies.is_empty() && c.warnings.is_empty());
    let mut env = face_env();
    env.insert(
        "SINGULARR_REQUESTS_TRUSTED_PROXY_IPS",
        "192.0.2.10, 2001:db8::10, 192.0.2.0/24",
    );
    let c = RequestsFaceConfig::from(&env).unwrap();
    assert_eq!(
        c.trusted_proxies,
        vec![
            "192.0.2.10".parse::<std::net::IpAddr>().unwrap(),
            "2001:db8::10".parse().unwrap()
        ]
    );
    assert_eq!(c.warnings.len(), 1);
    assert!(c.warnings[0].contains("192.0.2.0/24"), "{:?}", c.warnings);
    assert!(c.to_string().contains("192.0.2.10, 2001:db8::10"));
}

#[test]
fn the_face_uses_the_same_region_as_the_owner_for_certification() {
    let mut env = face_env();
    env.insert("SINGULARR_WATCH_REGION", "gb");
    assert_eq!(RequestsFaceConfig::from(&env).unwrap().watch_region, "GB");
    env.insert("SINGULARR_WATCH_REGION", "not-a-region");
    assert_eq!(RequestsFaceConfig::from(&env).unwrap().watch_region, "US");
}

#[test]
fn the_face_starts_with_its_own_variables_and_nothing_else() {
    let c = RequestsFaceConfig::from(&face_env()).unwrap();
    assert_eq!(c.public_url, "https://requests.example.org");
    assert!(c.tmdb_token.is_some());
    let text = c.to_string();
    for secret in [
        "face-db-secret",
        "0123456789abcdef0123456789abcdef",
        "tmdb-secret-token",
    ] {
        assert!(!text.contains(secret), "the printout leaks {secret}");
    }
    // It refuses an integration secret, the full database login, the instance file or
    // the edge token.
    for var in [
        "PLEXSEERR_API_KEY",
        "SEERR_API_KEY",
        "PLEX_TOKEN",
        "SINGULARR_CONNECTION_KEY",
        "DATABASE_URL",
        "SINGULARR_INSTANCE",
        "SINGULARR_EDGE_TOKEN",
        "QBIT_PASS",
    ] {
        let mut e = face_env();
        e.insert(var, "something");
        match RequestsFaceConfig::from(&e) {
            Err(ConfigError::NotForTheFace(list)) => assert!(list.contains(var)),
            other => panic!("{var}: {:?}", other.map(|_| ())),
        }
    }
    // A placeholder is no value, so the shared .env defaults do not stop it.
    let mut e = face_env();
    e.insert("RADARR_API_KEY", "CHANGEME");
    assert!(RequestsFaceConfig::from(&e).is_ok());
    // Its own variables are required and checked.
    let mut e = face_env();
    e.insert("SINGULARR_REQUESTS_SESSION_SECRET", "short");
    assert!(matches!(
        RequestsFaceConfig::from(&e),
        Err(ConfigError::Invalid(..))
    ));
    for var in [
        "SINGULARR_REQUESTS_DATABASE_URL",
        "SINGULARR_REQUESTS_PUBLIC_URL",
    ] {
        let mut e = face_env();
        e.remove(var);
        assert!(matches!(
            RequestsFaceConfig::from(&e),
            Err(ConfigError::Missing(_))
        ));
    }
    for (url, ok) in [
        ("https://requests.example.org/", true),
        ("https://requests.example.org/path", false),
        ("http://requests.example.org", false),
        ("http://localhost:7302", true),
    ] {
        let mut e = face_env();
        e.insert("SINGULARR_REQUESTS_PUBLIC_URL", url);
        assert_eq!(RequestsFaceConfig::from(&e).is_ok(), ok, "{url}");
    }
}

/// The portal refuses every variable named like a secret: each type's secret in the
/// environment form under each of its prefixes, the default name of a file integration's,
/// and any other key, token or password. The TMDB read token is its own. Its own settings
/// pass. A placeholder is no value.
#[test]
fn the_portal_refuses_every_variable_named_like_a_secret() {
    let mut names: Vec<String> = Vec::new();
    for &kind in IntegrationType::ALL {
        for prefix in kind.env_prefixes() {
            names.push(format!("{prefix}_{}", kind.secret_suffix()));
        }
        names.push(default_secret_var(
            &format!("{}-2", kind.as_str()),
            kind.manifest(),
        ));
    }
    names.extend(
        [
            "DEN_API_KEY",
            "SOME_TOKEN",
            "SMTP_PASS",
            "SINGULARR_EDGE_TOKEN",
        ]
        .map(String::from),
    );
    assert!(names.iter().any(|n| n == "QBITTORRENT_2_PASS"));
    for name in &names {
        let mut e: BTreeMap<&str, &str> = face_env();
        e.insert(name.as_str(), "something");
        match RequestsFaceConfig::from(&e) {
            Err(ConfigError::NotForTheFace(list)) => assert!(
                list.split(", ").any(|n| n == name.as_str()),
                "{name}: {list}"
            ),
            other => panic!("{name}: {:?}", other.map(|_| ())),
        }
        e.insert(name.as_str(), PLACEHOLDER);
        assert!(RequestsFaceConfig::from(&e).is_ok(), "{name}");
    }
    let mut e = face_env();
    for (name, value) in [
        ("SINGULARR_FACE", "requests"),
        ("SINGULARR_REQUESTS_DB_MAX_CONNECTIONS", "4"),
        ("SINGULARR_HTTP_TIMEOUT_SECS", "20"),
        ("RUST_LOG", "info"),
        ("TZ", "UTC"),
    ] {
        e.insert(name, value);
    }
    let c = RequestsFaceConfig::from(&e).unwrap();
    assert!(c.tmdb_token.is_some());
    assert!(!named_like_a_secret("SINGULARR_TMDB_TOKEN"));
    assert!(!named_like_a_secret("SINGULARR_REQUESTS_SESSION_SECRET"));
}

/// The request site's own values in the full process's environment.
const SITE_URL: (&str, &str) = (
    "SINGULARR_REQUESTS_PUBLIC_URL",
    "https://requests.example.org/",
);

fn site(config: &Config) -> &SiteConfig {
    match &config.requests_site {
        RequestsSite::Here(site) => site,
        other => panic!("the request site is {other:?}"),
    }
}

/// The full process serves the request site itself when the site has an address and a database
/// login of its own: on a port of its own, as the portal's role, with the workspace's proxies
/// and a session secret it derives. Nothing more than the address is new to a setup that has
/// the role's password.
#[test]
fn the_full_process_serves_the_request_site_that_has_an_address_and_a_login() {
    // No address: off, the role's password or not.
    assert_eq!(
        Config::from(&env()).unwrap().requests_site,
        RequestsSite::Off
    );

    let mut e = env();
    e.insert(SITE_URL.0, SITE_URL.1);
    e.insert("SINGULARR_TRUSTED_PROXY_IPS", "192.0.2.10");
    let c = Config::from(&e).unwrap();
    let s = site(&c);
    assert_eq!(s.listen, REQUESTS_LISTEN.parse().unwrap());
    assert_eq!(s.public_url, "https://requests.example.org");
    assert_eq!(
        s.login,
        SiteLogin::Role {
            role: None,
            password: "portal-db-password".to_string()
        }
    );
    assert_eq!(s.session_secret, None);
    assert_eq!(
        s.trusted_proxies,
        vec!["192.0.2.10".parse::<std::net::IpAddr>().unwrap()]
    );
    assert_eq!(s.db_max_connections, 5);
    let face = s.face(&c, "derived".to_string());
    assert_eq!(face.public_url, "https://requests.example.org");
    assert_eq!(face.tmdb_token, c.tmdb_token);
    assert_eq!(face.trusted_proxies, s.trusted_proxies);
    assert!(face.database_url.is_empty());
    let text = c.to_string();
    assert!(
        text.contains(
            "SINGULARR_REQUESTS_LISTEN      0.0.0.0:3001 (the request site, for https://requests.example.org)"
        ),
        "{text}"
    );
    assert!(!format!("{:?}", c.requests_site).contains("portal-db-password"));

    // Its own values, when they are set.
    e.insert(
        "SINGULARR_REQUESTS_DATABASE_URL",
        "postgres://singularr_requests:face-db-secret@10.0.0.83:5432/singularr",
    );
    e.insert("SINGULARR_REQUESTS_LISTEN", "127.0.0.1:7302");
    e.insert(
        "SINGULARR_REQUESTS_SESSION_SECRET",
        "0123456789abcdef0123456789abcdef-session",
    );
    e.insert("SINGULARR_REQUESTS_TRUSTED_PROXY_IPS", "192.0.2.20");
    e.insert("SINGULARR_REQUESTS_DB_MAX_CONNECTIONS", "4");
    let c = Config::from(&e).unwrap();
    let s = site(&c);
    assert_eq!(s.listen, "127.0.0.1:7302".parse().unwrap());
    assert!(matches!(&s.login, SiteLogin::Url(url) if url.contains("@10.0.0.83:5432")));
    assert_eq!(
        s.session_secret.as_deref(),
        Some("0123456789abcdef0123456789abcdef-session")
    );
    assert_eq!(
        s.trusted_proxies,
        vec!["192.0.2.20".parse::<std::net::IpAddr>().unwrap()]
    );
    assert_eq!(s.db_max_connections, 4);
    for shown in [format!("{:?}", c.requests_site), c.to_string()] {
        for secret in ["face-db-secret", "portal-db-password", "-session"] {
            assert!(!shown.contains(secret), "{secret} in {shown}");
        }
    }
}

/// The role's own name is the login's, when the installation gives the role another.
#[test]
fn the_request_site_signs_in_as_the_role_the_installation_names() {
    let mut e = env();
    e.insert(SITE_URL.0, SITE_URL.1);
    e.insert("SINGULARR_REQUESTS_DB_ROLE", "portal_two");
    let c = Config::from(&e).unwrap();
    assert_eq!(
        site(&c).login,
        SiteLogin::Role {
            role: Some("portal_two".to_string()),
            password: "portal-db-password".to_string()
        }
    );
}

/// Without a database login of its own the site is not served by this process, and never as the
/// owner's login. An installation that runs the site as a process of its own has exactly this,
/// and gets no warning for it. `off` says the same with every value set.
#[test]
fn the_request_site_is_not_served_here_without_a_login_of_its_own_or_when_it_is_off() {
    let mut e = env();
    e.remove("SINGULARR_REQUESTS_DB_PASSWORD");
    e.insert(SITE_URL.0, SITE_URL.1);
    let c = Config::from(&e).unwrap();
    assert_eq!(c.requests_site, RequestsSite::NoLogin);
    assert!(
        c.warnings.iter().all(|w| !w.contains("REQUESTS")),
        "{:?}",
        c.warnings
    );
    assert!(
        c.to_string()
            .contains("not served by this process (it has no database login for the site)")
    );

    let mut e = env();
    e.insert(SITE_URL.0, SITE_URL.1);
    e.insert("SINGULARR_REQUESTS_LISTEN", "OFF");
    let c = Config::from(&e).unwrap();
    assert_eq!(c.requests_site, RequestsSite::Off);
    assert!(c.warnings.iter().all(|w| !w.contains("REQUESTS")));
}

/// What an upgrade's old settings hold never stops the start: an address the site cannot use
/// and a short session secret are warnings. The listen address is new with the site, and a
/// value that is neither an address nor `off` is refused by its name.
#[test]
fn an_upgrade_s_old_settings_never_stop_the_start_and_the_new_one_is_checked() {
    let mut e = env();
    e.insert("SINGULARR_REQUESTS_PUBLIC_URL", "http://requests.lan");
    let c = Config::from(&e).unwrap();
    assert_eq!(c.requests_site, RequestsSite::Off);
    assert!(
        c.warnings
            .iter()
            .any(|w| w.starts_with("SINGULARR_REQUESTS_PUBLIC_URL") && w.contains("not served")),
        "{:?}",
        c.warnings
    );

    let mut e = env();
    e.insert(SITE_URL.0, SITE_URL.1);
    e.insert("SINGULARR_REQUESTS_SESSION_SECRET", "short");
    let c = Config::from(&e).unwrap();
    assert_eq!(site(&c).session_secret, None);
    assert!(
        c.warnings
            .iter()
            .any(|w| w.starts_with("SINGULARR_REQUESTS_SESSION_SECRET")),
        "{:?}",
        c.warnings
    );

    e.insert("SINGULARR_REQUESTS_LISTEN", "3001");
    assert!(matches!(
        Config::from(&e),
        Err(ConfigError::Invalid("SINGULARR_REQUESTS_LISTEN", _))
    ));

    // Set for a site that has no address: said, and nothing is served.
    let mut e = env();
    e.insert("SINGULARR_REQUESTS_LISTEN", "0.0.0.0:3001");
    let c = Config::from(&e).unwrap();
    assert_eq!(c.requests_site, RequestsSite::Off);
    assert!(
        c.warnings
            .iter()
            .any(|w| w.starts_with("SINGULARR_REQUESTS_LISTEN")),
        "{:?}",
        c.warnings
    );
}
