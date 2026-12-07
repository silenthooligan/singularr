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
