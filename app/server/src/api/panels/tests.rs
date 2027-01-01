use super::*;
use crate::core::outbound::Access;
use crate::engines::access::{AccessState, actions_of};
use crate::engines::service::integration_view;
use crate::policy::ActivePolicy;
use std::time::Duration;

fn config() -> Config {
    Config::from(&BTreeMap::from([
        ("DATABASE_URL", "postgres://x@127.0.0.1:1/x"),
        ("RADARR_URL", "http://admin:pw@10.0.0.61:7878/"),
        ("RADARR_API_KEY", "k1"),
        ("RADARR_NAME", "Radarr HD"),
        ("SONARR_URL", "http://10.0.0.61:8989"),
        ("PROWLARR_URL", "http://10.0.0.62:9696"),
    ]))
    .unwrap()
}

fn row(ok: bool) -> EngineStateRow {
    EngineStateRow {
        engine: "radarr".to_string(),
        kind: "radarr".to_string(),
        library_id: Some("radarr".to_string()),
        ok,
        version: Some("6.0.4".to_string()),
        last_sync_at: Some("2026-11-23T18:00:00Z".parse().unwrap()),
        last_ok_at: Some("2026-11-23T17:45:00Z".parse().unwrap()),
        last_error: (!ok).then(|| "connection refused".to_string()),
        latency_ms: Some(12),
        latency_history: vec![10, 14, 12],
        counts: serde_json::json!({"titles": 4470, "grab_history_complete": true}),
        failures: 0,
    }
}

/// The integrations answer shows an address as the start's printout does: without its user,
/// its password or its query.
#[test]
fn an_address_loses_its_credentials() {
    use crate::core::config::redact_url;
    assert_eq!(
        redact_url("http://admin:pw@10.0.0.61:7878/api"),
        "http://10.0.0.61:7878/api"
    );
    assert_eq!(redact_url("http://10.0.0.61:7878"), "http://10.0.0.61:7878");
    assert_eq!(
        redact_url("http://10.0.0.61:7878/api?apikey=0123456789abcdef#part"),
        "http://10.0.0.61:7878/api"
    );
    assert_eq!(redact_url("not an address"), "not an address");
}

#[test]
fn an_integration_says_where_it_comes_from_and_what_is_read() {
    let c = config();
    let radarr = c.integration("radarr").unwrap();
    let check = Check {
        at: "2026-11-23T18:05:00Z".parse().unwrap(),
        ok: true,
        via: "test".to_string(),
        ms: 9,
        detail: "Radarr 6.0.4".to_string(),
    };
    let up = row(true);
    let p = integration_panel(
        radarr,
        integration_view(radarr, Some(&up), &AccessState::read_only()),
        Some(&up),
        std::slice::from_ref(&check),
        vec!["radarr:titles".to_string()],
        None,
    );
    assert_eq!(p.name, "Radarr HD");
    assert_eq!(p.address.as_deref(), Some("http://10.0.0.61:7878"));
    assert_eq!(
        (p.source.as_str(), p.env.as_deref(), p.editable),
        ("environment", Some("RADARR_URL"), false)
    );
    assert_eq!(p.state, "ok");
    assert_eq!(p.counts, serde_json::json!({"titles": 4470}));
    assert_eq!(
        p.last_check,
        Some(check.at),
        "the test is the newest contact"
    );
    assert_eq!(p.latency, vec![10, 14, 12]);
    assert!(p.writes.is_empty() && !p.reads.is_empty());
    // Read, by default: nothing is written to it.
    assert_eq!(
        (p.access.as_str(), p.access_source.as_str()),
        ("read", "default")
    );
    assert!(p.actions.is_empty());
    assert_eq!(p.error, None);
    let down = row(false);
    let p = integration_panel(
        radarr,
        integration_view(radarr, Some(&down), &AccessState::read_only()),
        Some(&down),
        &[],
        Vec::new(),
        None,
    );
    assert_eq!(
        (p.state.as_str(), p.error.as_deref()),
        ("down", Some("connection refused"))
    );
    let json = serde_json::to_value(&p).unwrap();
    for key in [
        "id",
        "type",
        "name",
        "role",
        "state",
        "detail",
        "version",
        "address",
        "source",
        "editable",
        "lastCheck",
        "lastSync",
        "latencyMs",
        "latency",
        "counts",
        "reads",
        "writes",
        "error",
        "access",
        "accessSource",
        "actions",
    ] {
        assert!(json.get(key).is_some(), "an integration has no `{key}`");
    }
    assert_eq!(p.group, "managers");

    // A bridge the owner allowed Singularr to act on: its access, where that comes from, what
    // the action is, and the same in words as what Singularr can change in it.
    let with_bridge = Config::from(&BTreeMap::from([
        ("DATABASE_URL", "postgres://x@127.0.0.1:1/x"),
        ("BRIDGE_URL", "http://10.0.0.60:8787"),
    ]))
    .unwrap();
    let bridge = with_bridge.integration("bridge").unwrap();
    let allowed = AccessState {
        access: Access::Act,
        source: "saved",
        env: None,
        file: None,
        actions: actions_of(bridge.kind),
        acting: vec!["send"],
    };
    let p = integration_panel(
        bridge,
        integration_view(bridge, None, &allowed),
        None,
        &[],
        Vec::new(),
        None,
    );
    let json = serde_json::to_value(&p).unwrap();
    assert_eq!(
        (&json["access"], &json["accessSource"]),
        (&serde_json::json!("act"), &serde_json::json!("saved"))
    );
    assert_eq!(
        json["actions"],
        serde_json::json!([{"id": "send", "label": "Send a file to a flow", "access": "act"}])
    );
    assert_eq!(json["writes"], serde_json::json!(["Send a file to a flow"]));
    assert_eq!(p.group, "processing");
    let prowlarr = c.integration("prowlarr").unwrap();
    assert!(!reads(prowlarr.kind).is_empty());
}

#[test]
fn the_types_and_groups_are_data() {
    let groups: Vec<String> = groups().into_iter().map(|g| g.id).collect();
    let kinds = kinds();
    assert_eq!(
        kinds.len(),
        IntegrationType::ALL.len() - 1 + 5,
        "without the retired one, and the three providers, Whisper and the AI service"
    );
    assert!(kinds.iter().all(|k| k.kind != "bridge"), "retired");
    for k in &kinds {
        assert!(groups.contains(&k.group), "{}", k.kind);
        // Every type has a secret but Whisper and the AI service: one at home asks for none.
        assert_eq!(
            k.fields.iter().any(|f| f.kind == "secret"),
            !matches!(k.kind.as_str(), "whisper" | "ai"),
            "{}",
            k.kind
        );
        // Only the listed integrations have actions. The request site
        // still requires the owner's explicit request grant.
        assert_eq!(
            !k.writes.is_empty(),
            matches!(
                k.kind.as_str(),
                "tdarr"
                    | "radarr"
                    | "sonarr"
                    | "qbittorrent"
                    | "transmission"
                    | "deluge"
                    | "sabnzbd"
                    | "nzbget"
                    | "plex"
                    | "jellyfin"
                    | "emby"
                    | "seerr"
                    | "bazarr"
                    | "maintainerr"
                    | "cleanuparr"
                    | "opensubtitles"
                    | "whisper"
                    | "ai"
            ),
            "{}",
            k.kind
        );
    }
    let prowlarr = kinds.iter().find(|k| k.kind == "prowlarr").unwrap();
    assert!(prowlarr.available && !prowlarr.reads.is_empty());
    assert!(!prowlarr.fields.iter().any(|f| f.key == "syncEvery"));
    // The processing service is a worker, any number of them.
    let worker = kinds.iter().find(|k| k.kind == "tdarr").unwrap();
    assert!(worker.available && !worker.reads.is_empty());
    assert_eq!((worker.group.as_str(), worker.max), ("processing", None));
    assert!(worker.fields.iter().any(|f| f.key == "syncEvery"));
    // A retired type is offered by no page; what it once did stays readable.
    assert!(!kinds.iter().any(|k| k.kind == "bridge"));
    let seerr = kinds.iter().find(|k| k.kind == "seerr").unwrap();
    assert_eq!(
        seerr.writes,
        vec![
            "Submit a movie or whole seasons for the requester",
            "Turn asking there off and on"
        ]
    );
    let radarr = kinds.iter().find(|k| k.kind == "radarr").unwrap();
    assert_eq!(
        radarr.writes,
        vec![
            "Search for releases",
            "Grab a release",
            "Import a refused download",
            "Remove a download",
            "Import a processed file",
            "Change a movie's profile and folder",
            "Edit movies from import rules (also requires movie editing)",
            "Recycle a movie file from import rules",
            "Mark a movie grab as failed from import rules",
            "Add root folders and assign folders to missing movies",
            "Turn its own searching off and on"
        ]
    );
    let sonarr = kinds.iter().find(|k| k.kind == "sonarr").unwrap();
    assert_eq!(
        sonarr.writes[sonarr.writes.len() - 2..],
        [
            "Import a processed file",
            "Turn its own searching off and on"
        ]
    );
    let plex = kinds.iter().find(|k| k.kind == "plex").unwrap();
    assert_eq!(plex.max, Some(1));
    let tmdb = provider_panel(
        "tmdb",
        "TMDB",
        false,
        Some("SINGULARR_TMDB_TOKEN"),
        "api.themoviedb.org",
        &[],
    );
    assert_eq!(
        (tmdb.state.as_str(), tmdb.group.as_str()),
        ("warn", "metadata")
    );
    assert!(tmdb.detail.contains("SINGULARR_TMDB_TOKEN"));
}

#[test]
fn provider_health_requires_a_test_and_uses_the_latest_result() {
    let panel =
        |checks: &[Check]| provider_panel("tmdb", "TMDB", true, None, "example.org", checks);
    let failed = Check {
        at: "2026-12-21T15:05:00Z".parse().unwrap(),
        ok: false,
        via: "test".to_string(),
        ms: 12,
        detail: "private upstream error".to_string(),
    };
    assert_eq!(panel(&[]).detail, "Configured");
    assert!(panel(&[]).last_check.is_none());
    let prior = Check {
        at: "2026-12-21T15:04:00Z".parse().unwrap(),
        ok: true,
        ..failed.clone()
    };
    assert_eq!(panel(std::slice::from_ref(&prior)).state, "ok");
    let result = panel(&[failed.clone(), prior]);
    assert_eq!(result.state, "down");
    assert_eq!(result.detail, "Connection test failed");
    assert_eq!(result.last_check, Some(failed.at));
    assert!(result.last_sync.is_none());
}

/// The five download clients are types of one group, each read, any number of each, each with
/// the sign-in its program takes. Each adds a release, and a torrent client removes one.
#[test]
fn the_download_clients_are_types_of_one_group() {
    let kinds = kinds();
    for (id, label, fields) in [
        (
            "qbittorrent",
            "qBittorrent",
            &["address", "username", "password", "syncEvery"][..],
        ),
        (
            "transmission",
            "Transmission",
            &["address", "username", "password", "syncEvery"][..],
        ),
        (
            "deluge",
            "Deluge",
            &["address", "password", "syncEvery"][..],
        ),
        (
            "sabnzbd",
            "SABnzbd",
            &["address", "apiKey", "syncEvery"][..],
        ),
        (
            "nzbget",
            "NZBGet",
            &["address", "username", "password", "syncEvery"][..],
        ),
    ] {
        let k = kinds.iter().find(|k| k.kind == id).unwrap();
        assert_eq!(
            (k.label.as_str(), k.group.as_str(), k.max),
            (label, "downloads", None)
        );
        assert!(k.available && !k.reads.is_empty(), "{id}");
        let writes: &[&str] = match id {
            "sabnzbd" | "nzbget" => &["Add a release"],
            _ => &[
                "Add a release",
                "Remove a finished or failed download with its files",
            ],
        };
        assert_eq!(k.writes, writes, "{id}");
        assert_eq!(
            k.fields.iter().map(|f| f.key.as_str()).collect::<Vec<_>>(),
            fields,
            "{id}"
        );
    }
    assert_eq!(secret_label(IntegrationType::Sabnzbd), "API key");
    assert_eq!(secret_label(IntegrationType::Deluge), "Password");
    assert_eq!(secret_label(IntegrationType::Plex), "Token");
}

fn library(id: &str, kind: &str, section: Option<&str>, managed_by: Option<&str>) -> Library {
    Library {
        id: id.to_string(),
        name: id.to_uppercase(),
        kind: Some(kind.to_string()),
        integration: Some(if section.is_some() { "plex" } else { id }.to_string()),
        section_key: section.map(str::to_string),
        managed_by: managed_by.map(str::to_string),
        locations: vec![format!("/{id}")],
        root_folders: if section.is_none() {
            vec![format!("/data/{id}")]
        } else {
            Vec::new()
        },
        engines: Vec::new(),
        titles: 10,
        copies: 12,
        size_bytes: 1000,
    }
}

#[test]
fn libraries_are_the_server_s_sections_with_what_their_manager_holds() {
    let rows = vec![
        library("plex-1", "movie", Some("1"), Some("radarr")),
        library("plex-6", "music", Some("6"), None),
        library("radarr", "movie", None, None),
        library("sonarr", "show", None, None),
    ];
    let holdings = vec![
        LibraryHoldings {
            library_id: "radarr".to_string(),
            with_file: 8,
            episodes: 0,
            episode_files: 0,
        },
        LibraryHoldings {
            library_id: "sonarr".to_string(),
            with_file: 9,
            episodes: 50,
            episode_files: 40,
        },
    ];
    let policy = ActivePolicy::builtin().policy;
    let last_ok = BTreeMap::from([(
        "radarr".to_string(),
        "2026-11-23T18:00:00Z".parse::<DateTime<Utc>>().unwrap(),
    )]);
    let facts = LibraryFacts {
        holdings: &holdings,
        policy: &policy,
        albums: Some((2051, 9570, 5000)),
        last_ok: &last_ok,
    };
    let libs = libraries_panel(&rows, &facts);
    let ids: Vec<&str> = libs.iter().map(|l| l.id.as_str()).collect();
    assert_eq!(ids, vec!["plex-1", "plex-6", "sonarr"]);
    let movies = &libs[0];
    assert_eq!(
        (
            movies.kind.as_str(),
            movies.plex_key.as_deref(),
            movies.manager.as_deref()
        ),
        ("movie", Some("1"), Some("radarr"))
    );
    assert_eq!(
        (movies.titles, movies.have, movies.size),
        (Some(10), Some(8), Some(1000))
    );
    assert_eq!(movies.locations, vec!["/plex-1"]);
    assert_eq!(movies.roots, vec!["/data/radarr"]);
    assert_eq!(movies.profiles, vec!["movies-hd", "movies-uhd"]);
    assert_eq!(movies.profile.as_deref(), Some("movies-hd"));
    assert_eq!(movies.scanned, last_ok.get("radarr").copied());
    let music = &libs[1];
    assert_eq!(
        (
            music.kind.as_str(),
            music.titles,
            music.tracks,
            music.manager.as_deref()
        ),
        ("music", Some(2051), Some(9570), None)
    );
    assert_eq!(music.roots, music.locations);
    let shows = &libs[2];
    assert_eq!(
        (shows.have, shows.episodes, shows.plex_key.as_deref()),
        (Some(40), Some(50), None)
    );
    // Without the server, the managers' own libraries are the libraries.
    let libs = libraries_panel(&rows[2..], &facts);
    assert_eq!(libs.len(), 2);
    let json = serde_json::to_value(&libs[0]).unwrap();
    for key in [
        "id",
        "name",
        "kind",
        "plexKey",
        "manager",
        "locations",
        "roots",
        "titles",
        "have",
        "episodes",
        "albums",
        "tracks",
        "size",
        "profile",
        "profiles",
        "scanned",
    ] {
        assert!(json.get(key).is_some(), "a library has no `{key}`");
    }
}

#[test]
fn roles_and_permissions_are_data() {
    let roles = roles();
    let ids: Vec<&str> = roles.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, vec!["owner", "admin", "member", "guest"]);
    assert_eq!(roles[0].permissions, vec!["*"]);
    assert!(!roles[1].permissions.iter().any(|p| p == "keys.manage"));
    assert_eq!(roles[2].permissions, vec!["portal.open", "requests.create"]);
    let known: Vec<String> = permissions().into_iter().map(|p| p.id).collect();
    for r in &roles[1..] {
        for p in &r.permissions {
            assert!(known.contains(p), "{p}");
        }
    }
}

#[test]
fn a_job_is_named_for_what_it_reads() {
    let state = |key: &str, integration: Option<&str>, every: u64| ScheduleState {
        key: key.to_string(),
        kind: String::new(),
        integration: integration.map(str::to_string),
        every: Duration::from_secs(every),
        next_run_at: chrono::Utc::now(),
        last_run_at: None,
        last_error: None,
        last_detail: None,
        last_took_ms: None,
        open: None,
        runs: 0,
    };
    let mut titles = state("radarr:titles", Some("radarr"), 900);
    let of = integration_name(&config(), "radarr");
    let v = schedule_view(&titles, "titles", &of);
    assert_eq!(v.label, "Radarr HD titles and files");
    assert_eq!(
        (v.every, v.can_run, v.last_result.as_deref()),
        (900, true, None)
    );
    titles.last_run_at = Some(chrono::Utc::now());
    titles.last_error = Some("connection refused".to_string());
    let v = schedule_view(&titles, "titles", &of);
    assert_eq!(
        (v.last_result.as_deref(), v.last_detail.as_deref()),
        (Some("failed"), Some("connection refused"))
    );
    // A failed call in short: no host, status or path.
    titles.last_error = Some("10.0.0.61:7878 answered 401 for /api/v3/movie".to_string());
    let v = schedule_view(&titles, "titles", &of);
    assert_eq!(v.last_detail.as_deref(), Some("Unauthorized"));
    titles.open = Some("running".to_string());
    let v = schedule_view(&titles, "titles", &of);
    assert!(v.running && !v.can_run && v.next_run.is_none());
    let v = schedule_view(&state("folder:music", None, 21_600), "music", "");
    assert_eq!(
        (v.label.as_str(), v.integration),
        ("Music library scan", None)
    );
    // The plays jobs: a media server's sessions and the histories by the name of what they read.
    let v = schedule_view(&state("plex:sessions", None, 60), "sessions", "Plex");
    assert_eq!((v.label.as_str(), v.every), ("Plex sessions", 60));
    let v = schedule_view(
        &state("tautulli:plays", Some("tautulli"), 900),
        "plays",
        "Tautulli",
    );
    assert_eq!(v.label, "Tautulli play history");
    let v = schedule_view(&state("plays:locations", None, 86_400), "locations", "");
    assert_eq!(v.label, "Location database");
    let v = schedule_view(&state("singularr:guides", None, 86_400), "guides", "");
    assert_eq!(
        (v.label.as_str(), v.description.as_str()),
        (
            "Guide catalog",
            "TRaSH Guides, daily while the download is on"
        )
    );
    let v = schedule_view(
        &state("singularr:processing-rules", None, 60),
        "processing-rules",
        "",
    );
    assert_eq!(v.label, "Processing rules");
}

#[test]
fn the_configuration_s_own_checks() {
    let mut e = BTreeMap::from([("DATABASE_URL", "postgres://x@127.0.0.1:1/x")]);
    e.insert("SINGULARR_EDGE_TOKEN", "CHANGEME");
    let c = Config::from(&e).unwrap();
    let checks = config_checks(&c);
    let edge = checks.iter().find(|c| c.id == "edge-token").unwrap();
    assert_eq!(edge.state, "down");
    assert!(
        checks.iter().any(|c| c.state == "warn"),
        "the owner list is empty"
    );
    // No token: down when a proxy is listed, since its identity headers are then refused and
    // nobody signs in as the owner through it; with no proxy listed no header is honored anyway.
    let edge_state = |e: &BTreeMap<&str, &str>| {
        let checks = config_checks(&Config::from(e).unwrap());
        let edge = checks.into_iter().find(|c| c.id == "edge-token").unwrap();
        (edge.state, edge.detail)
    };
    let mut e = BTreeMap::from([("DATABASE_URL", "postgres://x@127.0.0.1:1/x")]);
    assert_eq!(edge_state(&e).0, "ok");
    e.insert("SINGULARR_TRUSTED_PROXY_IPS", "192.0.2.10");
    let (state, detail) = edge_state(&e);
    assert_eq!(state, "down");
    assert!(detail.contains("refused"), "{detail}");
    e.insert("SINGULARR_EDGE_TOKEN", "s3cret");
    assert_eq!(edge_state(&e).0, "ok");
    assert_eq!(worst(["ok", "warn", "ok"]), "warn");
    assert_eq!(worst(["warn", "down"]), "down");
    assert_eq!(worst([]), "ok");
}

/// The groups and types of `GET /api/v1/integrations`, pinned as JSON: the groups with their
/// names, the types with their group, name, label, counts, reads, writes and fields. A change to
/// any of them fails this test. Its message prints the JSON as it is now, for
/// `tests/fixtures/integration_types.json`.
#[test]
fn the_groups_and_types_of_the_integrations_are_pinned() {
    let now = serde_json::json!({ "groups": groups(), "types": kinds() });
    let pinned: serde_json::Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/integration_types.json"
    ))
    .unwrap();
    assert!(
        now == pinned,
        "the integrations' groups or types changed. They are now:\n{}",
        serde_json::to_string_pretty(&now).unwrap()
    );
    // Every type's group is a listed group.
    let ids: Vec<String> = groups().into_iter().map(|g| g.id).collect();
    assert!(kinds().iter().all(|k| ids.contains(&k.group)));
}

/// On the native management path the managers' group is Singularr's own, and no other group
/// is. On the connected path, and where no path is named, no group is.
#[test]
fn the_native_path_marks_the_managers_group_as_its_own() {
    let own = |path: &str| -> Vec<String> {
        groups_on(path)
            .into_iter()
            .filter(|g| g.native)
            .map(|g| g.id)
            .collect()
    };
    assert_eq!(own("native"), ["managers"]);
    assert!(own("connected").is_empty());
    assert!(own("").is_empty());
    assert!(groups().iter().all(|g| !g.native));
    // The path changes the mark alone: ids, labels and descriptions stay the pinned ones.
    let plain = |list: Vec<IntegrationGroup>| -> Vec<(String, String, String)> {
        list.into_iter()
            .map(|g| (g.id, g.label, g.description))
            .collect()
    };
    assert_eq!(plain(groups_on("native")), plain(groups()));
}

/// A manifest is all a new type needs to be listed: its entry comes from it, beside the others.
/// The types of this version are the pinned list.
#[test]
fn a_new_manifest_is_listed_with_no_other_edit() {
    use crate::engines::manifests::{ALL, tests::SAMPLE};
    let mut types: Vec<&Manifest> = ALL.to_vec();
    types.push(&SAMPLE);
    let listed = kinds_in(&types);
    // The providers, Whisper and the AI service follow the types.
    assert_eq!(listed.len(), ALL.len() + 1 + 5);
    let sample = listed.iter().find(|k| k.kind == "sample").unwrap();
    assert_eq!(
        (
            sample.label.as_str(),
            sample.group.as_str(),
            sample.max,
            sample.available
        ),
        ("Sample Server", "server", Some(1), true)
    );
    let keys: Vec<&str> = sample.fields.iter().map(|f| f.key.as_str()).collect();
    assert_eq!(keys, ["address", "username", "token", "syncEvery"]);
    assert_eq!(
        sample.fields[0].placeholder.as_deref(),
        Some("http://sample:8400")
    );
    assert_eq!(sample.reads, ["Plays", "Users"]);
    // A retired type is known, for what it did, and offered nowhere.
    let offered: Vec<&Manifest> = ALL
        .iter()
        .copied()
        .filter(|m| m.maturity != singularr_sdk::manifest::Maturity::Retired)
        .collect();
    assert_eq!(offered.len(), ALL.len() - 1);
    assert_eq!(
        serde_json::to_value(kinds_in(&offered)).unwrap(),
        serde_json::to_value(kinds()).unwrap()
    );
}

#[test]
fn a_schedule_reads_as_its_loop_did() {
    let now = chrono::Utc::now();
    let mut s = ScheduleState {
        key: "folder:music".into(),
        kind: "scan.music".into(),
        integration: None,
        every: Duration::from_secs(21_600),
        next_run_at: now,
        last_run_at: None,
        last_error: None,
        last_detail: None,
        last_took_ms: None,
        open: None,
        runs: 0,
    };
    let v = schedule_view(&s, "music", "");
    assert_eq!(
        (
            v.id.as_str(),
            v.label.as_str(),
            v.every,
            v.last_result.clone(),
            v.next_run,
            v.can_run,
            v.running
        ),
        (
            "folder:music",
            "Music library scan",
            21_600,
            None,
            Some(now),
            true,
            false
        )
    );
    s.last_run_at = Some(now);
    s.last_error = Some("The folder could not be read".into());
    s.last_took_ms = Some(12);
    s.open = Some("running".into());
    s.runs = 2;
    let v = schedule_view(&s, "music", "");
    assert_eq!(
        (
            v.last_result.as_deref(),
            v.last_detail.as_deref(),
            v.took,
            v.next_run,
            v.running,
            v.can_run,
            v.runs
        ),
        (
            Some("failed"),
            Some("The folder could not be read"),
            Some(12),
            None,
            true,
            false,
            2
        )
    );
    // A pass of an integration reads with the integration's name, as its loop's job did.
    s.key = "radarr:queue".into();
    s.integration = Some("radarr".into());
    let v = schedule_view(&s, "queue", "Radarr");
    assert_eq!(
        (v.id.as_str(), v.label.as_str(), v.integration.as_deref()),
        ("radarr:queue", "Radarr download queue", Some("radarr"))
    );
}

#[test]
fn jobs_only_expose_dated_deadlines_from_known_reports() {
    let view = |pass: &str, detail: &str, failed: bool| {
        let s = ScheduleState {
            key: format!("site:{pass}"),
            kind: String::new(),
            integration: None,
            every: Duration::from_secs(600),
            next_run_at: Utc::now(),
            last_run_at: Some(Utc::now()),
            last_error: failed.then(|| detail.to_string()),
            last_detail: (!failed).then(|| detail.to_string()),
            last_took_ms: Some(1),
            open: None,
            runs: 1,
        };
        serde_json::to_value(schedule_view(&s, pass, "")).unwrap()
    };
    let report = "2 with scores · 0 without scores · 1 waiting for the next read · Ratings reads paused until 2026-12-20 00:05 UTC";
    let rating = view("ratings", report, false);
    assert_eq!(rating["lastDetail"], report);
    assert_eq!(rating["lastDeadline"]["at"], "2026-12-20T00:05:00Z");
    assert_eq!(
        rating["lastDeadline"]["label"],
        report.split(" 2026-").next().unwrap()
    );
    let failure = "Publisher ratings not read: No connection · Ratings reads paused until 2026-03-08 07:00 UTC";
    assert_eq!(
        view("ratings", failure, true)["lastDeadline"]["at"],
        "2026-03-08T07:00:00Z"
    );
    let limit =
        "GitHub's limit of calls from this address is used up until 2026-03-08 06:59:35 UTC";
    let guide = view("guides", limit, true);
    assert_eq!(guide["lastDeadline"]["at"], "2026-03-08T06:59:35Z");
    assert_eq!(guide["lastDetail"], limit);
    for (pass, text, failed) in [
        ("titles", report, false),
        (
            "ratings",
            "Publisher ratings not read: No connection · Ratings reads paused until 08:00 UTC",
            true,
        ),
        (
            "ratings",
            "remote error · Ratings reads paused until 2026-03-08 07:00 UTC",
            true,
        ),
        (
            "guides",
            "GitHub's limit of calls from this address is used up until 11:25 UTC",
            true,
        ),
        (
            "guides",
            "GitHub's limit of calls from this address is used up until 2026-02-30 06:01:00 UTC",
            true,
        ),
        ("guides", limit, false),
    ] {
        let job = view(pass, text, failed);
        assert_eq!(job["lastDetail"], text);
        assert!(job["lastDeadline"].is_null(), "{job}");
    }
}
