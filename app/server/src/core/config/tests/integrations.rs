//! The tests of the integrations: from the environment, from the instance file, and their access.
use super::*;

#[test]
fn the_environment_form_lists_one_integration_per_type() {
    let c = Config::from(&env()).unwrap();
    let ids: Vec<&str> = c.integrations.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(ids, vec!["radarr", "sonarr", "qbittorrent", "seerr"]);
    let radarr = c.integration("radarr").unwrap();
    assert_eq!(
        (radarr.kind, radarr.name.as_str(), radarr.role.as_str()),
        (IntegrationType::Radarr, "Radarr", "movies")
    );
    assert!(radarr.configured());
    let sonarr = c.integration("sonarr").unwrap();
    assert!(!sonarr.configured(), "CHANGEME is not a key");
    assert_eq!(
        sonarr.missing().as_deref(),
        Some("SONARR_API_KEY is not set")
    );
    // PLEXSEERR_* is the older name of SEERR_* and keeps working.
    let seerr = c.integration("seerr").unwrap();
    assert_eq!(seerr.secret_var, "PLEXSEERR_API_KEY");
    assert_eq!(c.seerr.len(), 1);
    assert_eq!(c.seerr[0].url, "http://10.0.0.62:5055");
    assert!(c.seerr[0].configured());
    let qbit = c.integration("qbittorrent").unwrap();
    assert_eq!(qbit.user.as_deref(), Some("admin"));
    assert_eq!(c.downloads.len(), 1);
    assert_eq!(
        (c.downloads[0].id.as_str(), c.downloads[0].kind),
        ("qbittorrent", ClientKind::Qbittorrent)
    );
    // No Plex, no Prowlarr, no Tdarr: nothing set, nothing listed.
    assert!(c.integration("plex").is_none());
    let mut e = env();
    e.insert("SEERR_URL", "http://10.0.0.9:5055");
    e.insert("SEERR_API_KEY", "other-key");
    e.insert("RADARR_NAME", "Radarr HD");
    let c = Config::from(&e).unwrap();
    assert_eq!(c.integration("seerr").unwrap().secret_var, "SEERR_API_KEY");
    assert_eq!(c.seerr[0].url, "http://10.0.0.9:5055");
    assert_eq!(c.integration("radarr").unwrap().name, "Radarr HD");
}

#[test]
fn an_instance_file_lists_more_integrations_and_names_their_secrets() {
    let file = r#"
            [workspace]
            name = "Home"
            portal = "Home Requests"
            url = "https://media.example.org/"

            [[integration]]
            id = "radarr-4k"
            type = "radarr"
            name = "Radarr 4K"
            url = "http://10.0.0.5:7879"

            [[integration]]
            id = "downloads"
            type = "qbittorrent"
            url = "http://10.0.0.6:8080"
            user = "admin"
            secret = "DOWNLOADS_PASSWORD"
        "#;
    let mut e = env();
    e.insert("RADARR_4K_API_KEY", "4k-key");
    e.insert("DOWNLOADS_PASSWORD", "pw");
    let c = Config::with_instance(&e, Some(("/x/instance.toml", file))).unwrap();
    let ids: Vec<&str> = c.integrations.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "radarr-4k",
            "downloads",
            "radarr",
            "sonarr",
            "qbittorrent",
            "seerr"
        ]
    );
    let uhd = c.arr("radarr-4k").unwrap();
    assert!(uhd.configured());
    assert_eq!(uhd.library, "radarr-4k");
    assert_eq!(
        c.integration("radarr-4k").unwrap().secret_var,
        "RADARR_4K_API_KEY"
    );
    // Every download client is read, the file's first.
    let clients: Vec<&str> = c.downloads.iter().map(|d| d.id.as_str()).collect();
    assert_eq!(clients, vec!["downloads", "qbittorrent"]);
    assert_eq!(c.downloads[0].secret.as_deref(), Some("pw"));
    assert_eq!(c.downloads[0].user.as_deref(), Some("admin"));
    assert_eq!(c.workspace.name, "Home");
    assert_eq!(c.workspace.portal, "Home Requests");
    assert_eq!(
        c.workspace.url.as_deref(),
        Some("https://media.example.org")
    );
    let text = c.to_string();
    for secret in ["4k-key", "torrent-password"] {
        assert!(!text.contains(secret), "the printout leaks {secret}");
    }
    // A secret written into the file is refused, and so are unknown keys and types.
    for bad in [
        "[[integration]]\nid = \"r\"\ntype = \"radarr\"\nsecret = \"0123abcd\"\n",
        "[[integration]]\nid = \"r\"\ntype = \"kodi\"\n",
        "[[integration]]\nid = \"R\"\ntype = \"radarr\"\n",
        "[[integration]]\nid = \"r\"\ntype = \"radarr\"\napi_key = \"x\"\n",
        "[[integration]]\nid = \"r\"\ntype = \"radarr\"\n[[integration]]\nid = \"r\"\ntype = \"sonarr\"\n",
        "[[integration]]\nid = \"r\"\ntype = \"radarr\"\nurl = \"10.0.0.5:7878\"\n",
    ] {
        assert!(
            matches!(
                Config::with_instance(&env(), Some(("/x/i.toml", bad))),
                Err(ConfigError::Instance { .. })
            ),
            "{bad}"
        );
    }
    // An environment variable for an id the file defines is ignored, with a warning.
    let file =
        "[[integration]]\nid = \"radarr\"\ntype = \"radarr\"\nurl = \"http://10.0.0.7:7878\"\n";
    let c = Config::with_instance(&env(), Some(("/x/i.toml", file))).unwrap();
    assert_eq!(
        c.arr("radarr").unwrap().url.as_deref(),
        Some("http://10.0.0.7:7878")
    );
    assert!(
        c.warnings
            .iter()
            .any(|w| w.starts_with("RADARR_URL is ignored"))
    );
}

#[test]
fn processing_integrations_come_from_their_addresses() {
    let mut e = env();
    e.insert("TDARR_URL", "http://10.0.0.60:8265/");
    e.insert("BRIDGE_URL", "http://10.0.0.60:8787");
    let c = Config::from(&e).unwrap();
    let ids: Vec<&str> = c.integrations.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "radarr",
            "sonarr",
            "qbittorrent",
            "tdarr",
            "bridge",
            "seerr"
        ]
    );
    let bridge = c.integration("bridge").unwrap();
    assert_eq!(
        (bridge.kind, bridge.name.as_str(), bridge.role.as_str()),
        (IntegrationType::Bridge, "Bridge", "processing")
    );
    assert!(bridge.configured() && bridge.missing().is_none());
    assert!(bridge.kind.secret_optional() && bridge.kind.processes());
    // Tdarr and the bridge run without a key; the address alone configures them.
    let tdarr = c.integration("tdarr").unwrap();
    assert!(tdarr.configured() && tdarr.kind.secret_optional() && tdarr.kind.processes());
    assert_eq!(c.processors.len(), 2);
    assert_eq!(
        (c.processors[0].kind, c.processors[0].url.as_deref()),
        (ProcessorKind::Tdarr, Some("http://10.0.0.60:8265"))
    );
    assert_eq!(
        (c.processors[1].kind, c.processors[1].api_key.as_deref()),
        (ProcessorKind::Bridge, None)
    );
    assert_eq!(c.sync.processing, Duration::from_secs(60));
    let text = c.to_string();
    assert!(
        text.contains("BRIDGE_API_KEY unset; from the environment"),
        "{text}"
    );
    // A bridge that wants a key for the calls that change something is given one. The key
    // alone lists the integration, as every secret does, and is never printed.
    e.insert("BRIDGE_API_KEY", "bridge-key-value");
    let c = Config::from(&e).unwrap();
    assert_eq!(c.processors[1].api_key.as_deref(), Some("bridge-key-value"));
    let text = c.to_string();
    assert!(
        text.contains("BRIDGE_API_KEY set (16 characters)"),
        "{text}"
    );
    assert!(!text.contains("bridge-key-value"));
    // Listed without an address, a processing integration is not asked.
    let mut e = env();
    e.insert("TDARR_API_KEY", "tdarr-key");
    e.insert("SINGULARR_SYNC_PROCESSING_SECS", "5");
    let c = Config::from(&e).unwrap();
    assert!(!c.processors[0].configured());
    assert_eq!(
        c.integration("tdarr").unwrap().missing().as_deref(),
        Some("TDARR_URL is not set")
    );
    assert_eq!(c.sync.processing, Duration::from_secs(15));
    assert!(!IntegrationType::Radarr.processes());
}

#[test]
fn media_servers_of_every_type_come_from_their_addresses_and_keys() {
    let mut e = env();
    e.insert("PLEX_URL", "http://10.0.0.30:32400");
    e.insert("PLEX_TOKEN", "plex-token");
    e.insert("JELLYFIN_URL", "http://10.0.0.31:8096/");
    e.insert("JELLYFIN_API_KEY", "0123456789abcdef0123456789abcdef");
    e.insert("JELLYFIN_WEB_URL", "https://watch.example.org/");
    e.insert("EMBY_URL", "http://10.0.0.32:8096");
    e.insert("EMBY_WEB_URL", "watch.example.org");
    e.insert("EMBY_ACCESS", "read");
    e.insert("RADARR_WEB_URL", "https://radarr.example.org");
    let c = Config::from(&e).unwrap();
    let ids: Vec<&str> = c.integrations.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "plex",
            "jellyfin",
            "emby",
            "radarr",
            "sonarr",
            "qbittorrent",
            "seerr"
        ]
    );
    let jellyfin = c.integration("jellyfin").unwrap();
    assert_eq!(
        (
            jellyfin.kind,
            jellyfin.name.as_str(),
            jellyfin.role.as_str(),
            jellyfin.secret_var.as_str()
        ),
        (
            IntegrationType::Jellyfin,
            "Jellyfin",
            "media server",
            "JELLYFIN_API_KEY"
        )
    );
    assert!(jellyfin.configured());
    // Emby without its key is listed and not asked; its access variable is read like any.
    let emby = c.integration("emby").unwrap();
    assert_eq!(emby.missing().as_deref(), Some("EMBY_API_KEY is not set"));
    assert_eq!(
        (emby.access.clone(), emby.access_var.as_str()),
        (Some(Grant::Read), "EMBY_ACCESS")
    );
    let servers: Vec<(&str, MediaServerKind, bool)> = c
        .media_servers
        .iter()
        .map(|m| (m.id.as_str(), m.kind, m.configured()))
        .collect();
    assert_eq!(
        servers,
        vec![
            ("plex", MediaServerKind::Plex, true),
            ("jellyfin", MediaServerKind::Jellyfin, true),
            ("emby", MediaServerKind::Emby, false)
        ]
    );
    assert_eq!(
        c.media_servers[1].url.as_deref(),
        Some("http://10.0.0.31:8096")
    );
    // Jellyfin's items open at its web address. Emby's is no http(s) address: its items open
    // at its address, with a warning. A manager has no web app to name.
    assert_eq!(
        c.media_servers[1].web_url.as_deref(),
        Some("https://watch.example.org")
    );
    assert_eq!(c.media_servers[2].web_url, None);
    assert!(
        c.warnings.iter().any(|w| w
            == "EMBY_WEB_URL is not an http:// or https:// address; item links open at EMBY_URL"),
        "{:?}",
        c.warnings
    );
    assert_eq!(c.integration("radarr").unwrap().web_url, None);
    assert_eq!(c.media_servers[0].web_url, None);
    let text = c.to_string();
    assert!(
        text.contains("JELLYFIN_API_KEY set (32 characters)"),
        "{text}"
    );
    assert!(
        text.contains("web app at https://watch.example.org"),
        "{text}"
    );
    assert!(!text.contains("0123456789abcdef0123456789abcdef"));
    assert!(NOT_FOR_THE_FACE.contains(&"JELLYFIN_API_KEY"));
    assert!(NOT_FOR_THE_FACE.contains(&"EMBY_API_KEY"));
    assert!(IntegrationType::Emby.serves_media() && !IntegrationType::Tautulli.serves_media());

    // The instance file names the types `jellyfin` and `emby`; the first of each type is
    // read. A second one is named in a warning.
    let file = r#"
            [[integration]]
            id = "living-room"
            type = "jellyfin"
            url = "http://10.0.0.41:8096/jellyfin"

            [[integration]]
            id = "den"
            type = "jellyfin"
            url = "http://10.0.0.42:8096"

            [[integration]]
            id = "cabin"
            type = "emby"
            name = "Cabin"
            url = "http://10.0.0.43:8096"
            web_url = "https://cabin.example.org/"
            secret = "CABIN_KEY"
        "#;
    let mut e = env();
    e.insert("LIVING_ROOM_API_KEY", "k1");
    e.insert("CABIN_KEY", "k2");
    let c = Config::with_instance(&e, Some(("/x/instance.toml", file))).unwrap();
    assert_eq!(
        (
            c.media_servers[0].web_url.as_deref(),
            c.media_servers[1].web_url.as_deref()
        ),
        (None, Some("https://cabin.example.org"))
    );
    // A web address is read for Jellyfin and Emby alone: an http(s) one.
    for (kind, web) in [
        ("radarr", "https://radarr.example.org"),
        ("jellyfin", "ftp://watch.example.org"),
    ] {
        let bad = format!(
            "[[integration]]\nid = \"x\"\ntype = \"{kind}\"\nurl = \"http://10.0.0.44:7878\"\nweb_url = \"{web}\"\n"
        );
        assert!(
            matches!(
                Config::with_instance(&e, Some(("/x/instance.toml", bad.as_str()))),
                Err(ConfigError::Instance { .. })
            ),
            "{kind} {web}"
        );
    }
    let servers: Vec<(&str, MediaServerKind, bool)> = c
        .media_servers
        .iter()
        .map(|m| (m.id.as_str(), m.kind, m.configured()))
        .collect();
    assert_eq!(
        servers,
        vec![
            ("living-room", MediaServerKind::Jellyfin, true),
            ("cabin", MediaServerKind::Emby, true)
        ]
    );
    assert_eq!(c.integration("cabin").unwrap().name, "Cabin");
    assert!(
        c.warnings
            .iter()
            .any(|w| w == "More than one Jellyfin integration; the first is used"),
        "{:?}",
        c.warnings
    );
}

#[test]
fn tautulli_comes_from_its_address_and_its_key() {
    let mut e = env();
    e.insert("TAUTULLI_URL", "http://10.0.0.50:8181/");
    let c = Config::from(&e).unwrap();
    let t = c.tautulli.clone().unwrap();
    assert_eq!(
        (t.id.as_str(), t.url.as_deref(), t.configured()),
        ("tautulli", Some("http://10.0.0.50:8181"), false)
    );
    // Without its key it is listed and not asked.
    assert_eq!(
        c.integration("tautulli").unwrap().missing().as_deref(),
        Some("TAUTULLI_API_KEY is not set")
    );
    e.insert("TAUTULLI_API_KEY", "0123456789abcdef0123456789abcdef");
    let c = Config::from(&e).unwrap();
    assert!(c.tautulli.as_ref().unwrap().configured());
    let i = c.integration("tautulli").unwrap();
    assert_eq!(
        (i.kind, i.name.as_str(), i.role.as_str()),
        (IntegrationType::Tautulli, "Tautulli", "plays")
    );
    // The printout says the key is set, never what it is.
    let text = c.to_string();
    assert!(!text.contains("0123456789abcdef"), "{text}");
    assert!(
        text.contains("TAUTULLI_API_KEY set (32 characters)"),
        "{text}"
    );
    // The portal refuses to start with it.
    assert!(NOT_FOR_THE_FACE.contains(&"TAUTULLI_API_KEY"));
}

#[test]
fn every_download_client_comes_from_its_variables_torrents_and_usenet_alike() {
    let mut e = env();
    e.insert("TRANSMISSION_URL", "http://10.0.0.62:9091/");
    e.insert("TRANSMISSION_USER", "fx");
    e.insert("DELUGE_URL", "http://10.0.0.62:8112");
    e.insert("SABNZBD_URL", "http://10.0.0.63:8080");
    e.insert("SABNZBD_API_KEY", "sab-secret-key");
    e.insert("NZBGET_URL", "http://10.0.0.63:6789");
    e.insert("NZBGET_USER", "nzbget");
    e.insert("NZBGET_PASS", "nzbget-secret");
    e.insert("SINGULARR_SYNC_DOWNLOADS_SECS", "45");
    let c = Config::from(&e).unwrap();
    let clients: Vec<(&str, ClientKind, bool)> = c
        .downloads
        .iter()
        .map(|d| (d.id.as_str(), d.kind, d.configured()))
        .collect();
    assert_eq!(
        clients,
        vec![
            ("qbittorrent", ClientKind::Qbittorrent, true),
            ("transmission", ClientKind::Transmission, true),
            ("deluge", ClientKind::Deluge, false),
            ("sabnzbd", ClientKind::Sabnzbd, true),
            ("nzbget", ClientKind::Nzbget, true),
        ]
    );
    // Deluge signs in with a password alone. It is not asked without one.
    let deluge = c.integration("deluge").unwrap();
    assert_eq!(
        (deluge.missing().as_deref(), deluge.name.as_str()),
        (Some("DELUGE_PASS is not set"), "Deluge")
    );
    assert_eq!(c.downloads[2].user, None);
    // Transmission and NZBGet take a user name; SABnzbd its key.
    assert_eq!(c.downloads[1].user.as_deref(), Some("fx"));
    assert_eq!(c.downloads[1].secret, None);
    assert_eq!(
        c.integration("sabnzbd").unwrap().secret_var,
        "SABNZBD_API_KEY"
    );
    assert_eq!(c.integration("nzbget").unwrap().secret_var, "NZBGET_PASS");
    assert!(ClientKind::Sabnzbd.usenet() && !ClientKind::Deluge.usenet());
    for kind in ClientKind::ALL {
        assert_eq!(kind.integration().client(), Some(kind));
        assert_eq!(kind.integration().default_role(), "downloads");
    }
    assert_eq!(IntegrationType::Radarr.client(), None);
    assert_eq!(c.sync.downloads, Duration::from_secs(45));
    let text = c.to_string();
    for secret in ["sab-secret-key", "nzbget-secret"] {
        assert!(!text.contains(secret), "the printout leaks {secret}");
    }
    assert!(text.contains("SINGULARR_SYNC_DOWNLOADS_SECS  45"), "{text}");
    // The older name of the interval keeps working; the product's name wins.
    let mut older = env();
    older.insert("SINGULARR_SYNC_QBIT_SECS", "40");
    assert_eq!(
        Config::from(&older).unwrap().sync.downloads,
        Duration::from_secs(40)
    );
    older.insert("SINGULARR_SYNC_DOWNLOADS_SECS", "50");
    assert_eq!(
        Config::from(&older).unwrap().sync.downloads,
        Duration::from_secs(50)
    );
    // The instance file names the new types. A user only counts where the type takes one.
    let file = "[[integration]]\nid = \"usenet\"\ntype = \"sabnzbd\"\nurl = \"http://10.0.0.63:8080\"\nuser = \"ignored\"\n";
    let mut e = env();
    e.insert("USENET_API_KEY", "k");
    let c = Config::with_instance(&e, Some(("/x/i.toml", file))).unwrap();
    assert_eq!(
        (
            c.downloads[0].id.as_str(),
            c.downloads[0].kind,
            c.downloads[0].user.as_deref()
        ),
        ("usenet", ClientKind::Sabnzbd, None)
    );
    assert!(c.downloads[0].configured());
    // Two integrations at one address are one client: the first is read. The configuration
    // warns.
    let file = "[[integration]]\nid = \"seedbox\"\ntype = \"qbittorrent\"\nname = \"Seedbox\"\nurl = \"http://seedbox.lan:8080\"\n\n[[integration]]\nid = \"seedbox-two\"\ntype = \"qbittorrent\"\nname = \"Seedbox two\"\nurl = \"http://Seedbox.LAN:8080/\"\n";
    let c = Config::with_instance(&env(), Some(("/x/i.toml", file))).unwrap();
    let ids: Vec<&str> = c.downloads.iter().map(|d| d.id.as_str()).collect();
    assert!(
        ids.contains(&"seedbox") && !ids.contains(&"seedbox-two"),
        "{ids:?}"
    );
    assert!(
        c.warnings
            .iter()
            .any(|w| w == "Seedbox two has the address of Seedbox: it is not read"),
        "{:?}",
        c.warnings
    );
    assert!(c.integration("seedbox-two").is_some());
    // Without any, the configuration warns.
    let mut none = env();
    for var in ["QBIT_URL", "QBIT_USER", "QBIT_PASS"] {
        none.remove(var);
    }
    let c = Config::from(&none).unwrap();
    assert!(c.downloads.is_empty());
    assert!(c.warnings.iter().any(|w| w == "No download client"));
    // The portal refuses to start with any of their secrets: each is named like one
    // (`the_portal_refuses_every_variable_named_like_a_secret`). Their user names are listed.
    for var in [
        "TRANSMISSION_PASS",
        "DELUGE_PASS",
        "SABNZBD_API_KEY",
        "NZBGET_PASS",
    ] {
        assert!(named_like_a_secret(var), "{var}");
    }
    for kind in ClientKind::ALL.map(ClientKind::integration) {
        if kind.takes_user() {
            let user = format!("{}_USER", kind.env_prefixes()[0]);
            assert!(NOT_FOR_THE_FACE.contains(&user.as_str()), "{user}");
        }
    }
}

#[test]
fn what_singularr_may_do_with_an_integration_can_be_fixed_in_the_configuration() {
    // Left out, the configuration says nothing: the access is the saved one, else `read`.
    let mut e = env();
    e.insert("BRIDGE_URL", "http://10.0.0.60:8787");
    let c = Config::from(&e).unwrap();
    let bridge = c.integration("bridge").unwrap();
    assert_eq!(
        (bridge.access.clone(), bridge.access_var.as_str()),
        (None, "BRIDGE_ACCESS")
    );
    assert_eq!(c.integration("radarr").unwrap().access, None);
    // The environment form: one variable per type, in any case.
    e.insert("BRIDGE_ACCESS", " Act ");
    e.insert("RADARR_ACCESS", "read");
    let c = Config::from(&e).unwrap();
    assert_eq!(c.integration("bridge").unwrap().access, Some(Grant::Act));
    assert_eq!(c.integration("radarr").unwrap().access, Some(Grant::Read));
    assert_eq!(c.integration("sonarr").unwrap().access, None);
    // A list of the type's actions grants those alone. An id it does not declare is left
    // out and named.
    let mut listed = e.clone();
    listed.insert("RADARR_ACCESS", "grab, search, scan");
    let c2 = Config::from(&listed).unwrap();
    assert_eq!(
        c2.integration("radarr").unwrap().access,
        Some(Grant::Actions(vec!["grab".into(), "search".into()]))
    );
    assert!(
        c2.warnings.iter().any(|w| w
            .starts_with("RADARR_ACCESS=\"grab, search, scan\" names actions")
            && w.contains("(scan)")),
        "{:?}",
        c2.warnings
    );
    let text = c.to_string();
    assert!(text.contains("BRIDGE_API_KEY unset, access act;"), "{text}");
    // A word that is neither gives no more than reading, and says so.
    e.insert("BRIDGE_ACCESS", "yes");
    let c = Config::from(&e).unwrap();
    assert_eq!(c.integration("bridge").unwrap().access, Some(Grant::Read));
    assert!(
        c.warnings
            .iter()
            .any(|w| w.starts_with("BRIDGE_ACCESS=\"yes\" is neither read nor act")),
        "{:?}",
        c.warnings
    );
    // The variable alone lists no integration.
    let mut alone = env();
    alone.insert("BRIDGE_ACCESS", "act");
    assert!(
        Config::from(&alone)
            .unwrap()
            .integration("bridge")
            .is_none()
    );

    // The instance file: `access` on the integration. The variable of the environment
    // form says nothing about an integration of the file.
    let file = r#"
            [[integration]]
            id = "bridge"
            type = "bridge"
            url = "http://10.0.0.60:8787"
            access = "act"

            [[integration]]
            id = "worker"
            type = "tdarr"
            url = "http://10.0.0.60:8265"
        "#;
    let mut e = env();
    e.insert("TDARR_ACCESS", "act");
    e.insert("BRIDGE_API_KEY", "bridge-key-value");
    let c = Config::with_instance(&e, Some(("/x/instance.toml", file))).unwrap();
    let bridge = c.integration("bridge").unwrap();
    assert_eq!(bridge.access, Some(Grant::Act));
    assert_eq!(bridge.access_var, "the `access` of integration bridge");
    assert_eq!(bridge.secret_var, "BRIDGE_API_KEY");
    assert_eq!(c.integration("worker").unwrap().access, None);
    // A word that is neither is an error there, as every typo in the file is.
    let bad = "[[integration]]\nid = \"b\"\ntype = \"bridge\"\naccess = \"write\"\n";
    match Config::with_instance(&env(), Some(("/x/i.toml", bad))) {
        Err(ConfigError::Instance { message, .. }) => {
            assert!(
                message.contains(
                    "`access` takes `read`, `act` or a list of Bridge's actions (send). `write` is"
                ),
                "{message}"
            )
        }
        other => panic!("{:?}", other.map(|_| ())),
    }
}

#[test]
fn request_rules_take_user_ids_and_the_older_site_form() {
    let c = Config::from(&env()).unwrap();
    assert_eq!(c.request_rules.owners, vec![1]);
    assert_eq!(c.request_rules.max_seasons, 2);
    assert!(c.request_rules.season_gate);
    let mut e = env();
    e.insert(
        "SINGULARR_REQUEST_OWNERS",
        " Plex:3 , someone, emby:2, plex:x, 7, jellyfin:1, seerr:9",
    );
    e.insert("SINGULARR_REQUEST_GATED_SITES", "jellyfin");
    e.insert("SINGULARR_SYNC_REQUESTS_SECS", "10");
    let c = Config::from(&e).unwrap();
    assert_eq!(c.request_rules.owners, vec![3, 7, 9]);
    assert!(
        !c.request_rules.season_gate,
        "the gate acted on no site served here"
    );
    assert_eq!(
        c.warnings
            .iter()
            .filter(|w| w.starts_with("SINGULARR_REQUEST_OWNERS entry"))
            .count(),
        4,
        "a name, an unknown site, a bad id and a Jellyfin entry are each refused: {:?}",
        c.warnings
    );
    assert_eq!(c.sync.requests, Duration::from_secs(60));
    let mut e = env();
    e.insert("SINGULARR_REQUEST_GATED_SITES", "plex");
    assert!(Config::from(&e).unwrap().request_rules.season_gate);
    e.insert("SINGULARR_REQUEST_SEASON_GATE", "off");
    assert!(!Config::from(&e).unwrap().request_rules.season_gate);
}

#[test]
fn workspace_keys_require_a_read_only_manager_and_fixed_endpoint() {
    let file = r#"
        [[integration]]
        id = "cinema"
        type = "radarr"
        access = "read"
        url = "http://cinema:7878"
        workspace_key = true
    "#;
    let config = Config::with_instance(&env(), Some(("test.toml", file))).unwrap();
    let i = config.integration("cinema").unwrap();
    assert!(!i.configured() && i.workspace_key.as_ref().unwrap().name_editable);
    for invalid in [
        file.replace("radarr", "prowlarr"),
        file.replace("read", "act"),
        file.replace("access = \"read\"", ""),
        file.replace("http://cinema:7878", ""),
        file.replace("http://cinema:7878", "https://user@cinema"),
        file.replace("http://cinema:7878", "https://cinema/?token=hidden"),
        format!("{file}\nsecret = \"OTHER_KEY\""),
    ] {
        assert!(Config::with_instance(&env(), Some(("test.toml", &invalid))).is_err());
    }
    let mut vars = env();
    let other = file
        .replace("cinema", "second")
        .replace("http://second:7878", "http://CINEMA:7878/");
    for duplicate in [other.clone(), other.replace("workspace_key = true", "")] {
        assert!(
            Config::with_instance(&env(), Some(("test.toml", &format!("{file}\n{duplicate}"))))
                .is_err()
        );
    }
    let sibling = other.replace("7878/", "7878/movies");
    assert!(
        Config::with_instance(&env(), Some(("test.toml", &format!("{file}\n{sibling}")))).is_ok()
    );
    vars.insert("CINEMA_API_KEY", "fixture");
    assert!(Config::with_instance(&vars, Some(("test.toml", file))).is_err());
}
