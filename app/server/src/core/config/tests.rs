use super::*;

use std::collections::BTreeMap;

mod face;
mod integrations;

#[test]
fn external_search_requires_a_valid_installation_prefix() {
    let mut vars = BTreeMap::from([
        ("DATABASE_URL", "postgres://localhost/test"),
        ("SINGULARR_SEARCH_URL", "http://search.example.test"),
        ("SINGULARR_SEARCH_KEY", "fixture"),
    ]);
    for prefix in ["", "tenant/shared", " tenant"] {
        vars.insert("SINGULARR_SEARCH_PREFIX", prefix);
        assert!(Config::from(&vars).unwrap().search.meilisearch().is_none());
    }
    for prefix in ["first_", "second-"] {
        vars.insert("SINGULARR_SEARCH_PREFIX", prefix);
        let search = Config::from(&vars).unwrap().search;
        assert!(search.meilisearch().is_some());
        assert_eq!(search.prefix, prefix);
    }
}

/// `core` knows no engine: the parsing reads every fact of a type from the table it is
/// handed. The code above the tests, its comments left out, names no engine and calls no
/// manifest, as a method or by its path.
#[test]
fn the_parsing_reads_the_manifests_from_the_table_it_is_handed() {
    let code: Vec<&str> = include_str!("../config.rs")
        .split("#[cfg(test)]")
        .next()
        .unwrap_or_default()
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect();
    let code = code.join("\n");
    let mut refused = vec!["engines::".to_string(), "manifest(".to_string()];
    for method in [
        "label",
        "default_role",
        "env_prefixes",
        "secret_suffix",
        "secret_optional",
        "takes_user",
        "processes",
        "has_web_app",
    ] {
        refused.push(format!(".{method}("));
        refused.push(format!("::{method}("));
    }
    for word in &refused {
        assert!(!code.contains(word.as_str()), "core::config calls `{word}`");
    }
}

fn env() -> BTreeMap<&'static str, &'static str> {
    BTreeMap::from([
        (
            "DATABASE_URL",
            "postgres://singularr:hunter2secret@10.0.0.83:5432/singularr",
        ),
        ("RADARR_URL", "http://10.0.0.61:7979/"),
        ("RADARR_API_KEY", "0123456789abcdef0123456789abcdef"),
        ("SONARR_URL", "http://10.0.0.61:8989"),
        ("SONARR_API_KEY", "CHANGEME"),
        ("QBIT_URL", "http://10.0.0.62:8080"),
        ("QBIT_USER", "admin"),
        ("QBIT_PASS", "torrent-password"),
        ("SINGULARR_TMDB_TOKEN", "tmdb-secret-token"),
        ("SINGULARR_OWNER_EMAILS", "owner@example.com"),
        ("SINGULARR_SYNC_QUEUE_SECS", "5"),
        ("PLEXSEERR_URL", "http://10.0.0.62:5055/"),
        ("PLEXSEERR_API_KEY", "seerr-secret-key"),
        ("SINGULARR_REQUESTS_DB_PASSWORD", "portal-db-password"),
    ])
}

#[test]
fn native_storage_assignments_are_explicit_container_paths() {
    let mut env = BTreeMap::from([("DATABASE_URL", "postgres://singularr@db/singularr")]);
    let movies = |env: &BTreeMap<&str, &str>| Config::from(env).map(|c| c.native_storage.movies);
    assert!(movies(&env).unwrap().is_empty());
    env.insert("SINGULARR_NATIVE_MOVIE_ROOT", "/library/movies/");
    assert_eq!(movies(&env).unwrap(), ["/library/movies"]);
    env.insert(
        "SINGULARR_NATIVE_MOVIE_ROOT",
        "/library/movies, /library/4k/,",
    );
    assert_eq!(movies(&env).unwrap(), ["/library/movies", "/library/4k"]);
    for invalid in [
        "/library/movies,4k",
        "/library/movies,/library/movies/",
        "/library/movies/4k,/library/movies",
    ] {
        env.insert("SINGULARR_NATIVE_MOVIE_ROOT", invalid);
        assert!(movies(&env).is_err(), "{invalid}");
    }
    env.insert(
        "SINGULARR_NATIVE_MOVIE_ROOT",
        "/library/movies,/library/movies-4k",
    );
    assert_eq!(movies(&env).unwrap().len(), 2);
    for invalid in [
        "/",
        "downloads",
        "/downloads/../secrets",
        "/dir/./file",
        "//account@server/media",
        "/scheme://host/media",
    ] {
        env.insert("SINGULARR_NATIVE_DOWNLOAD_ROOT", invalid);
        assert!(Config::from(&env).is_err());
    }
    // Further folders an import may read, beside the finished downloads and never within them.
    env.insert("SINGULARR_NATIVE_DOWNLOAD_ROOT", "/media/downloads");
    env.insert("SINGULARR_NATIVE_IMPORT_ROOT", "/media/incoming, /discs/");
    let storage = Config::from(&env).unwrap().native_storage;
    assert_eq!(
        storage.given(),
        ["/media/downloads", "/media/incoming", "/discs"]
    );
    for invalid in [
        "/media/downloads",
        "/media",
        "/media/downloads/done",
        "discs",
    ] {
        env.insert("SINGULARR_NATIVE_IMPORT_ROOT", invalid);
        assert!(Config::from(&env).is_err(), "{invalid}");
    }
}

#[test]
fn native_management_allows_plex_and_workers_and_rejects_manager_configuration() {
    let mut basic = BTreeMap::from([
        ("DATABASE_URL", "postgres://singularr@db/singularr"),
        ("PLEX_URL", "http://plex:32400"),
        ("TDARR_URL", "http://worker:8266"),
        ("SINGULARR_MANAGEMENT_PATH", "native"),
    ]);
    assert_eq!(Config::from(&basic).unwrap().management_path, "native");
    basic.insert("PROWLARR_URL", "http://indexers:9696");
    basic.insert("PROWLARR_API_KEY", "test-indexers");
    assert_eq!(Config::from(&basic).unwrap().management_path, "native");
    // Seerr takes requests and gives ratings on either path: it selects none, pinned or not.
    basic.insert("SEERR_URL", "http://requests:5055");
    basic.insert("SEERR_API_KEY", "test-requests");
    assert_eq!(Config::from(&basic).unwrap().management_path, "native");
    let mut unpinned = basic.clone();
    unpinned.remove("SINGULARR_MANAGEMENT_PATH");
    assert_eq!(Config::from(&unpinned).unwrap().management_path, "native");
    basic.insert("MOVIES_API_KEY", "test-connector");
    let toml = "[[integration]]\nid='movies'\ntype='radarr'\nurl='http://movies:7878'";
    assert!(Config::with_instance(&basic, Some(("config.toml", toml))).is_err());
    basic.insert("SONARR_URL", "http://shows:8989");
    assert_eq!(Config::from(&basic).unwrap().management_path, "native");
    basic.insert("SONARR_API_KEY", "test-connector");
    assert!(Config::from(&basic).is_err());
    basic.remove("SINGULARR_MANAGEMENT_PATH");
    assert_eq!(Config::from(&basic).unwrap().management_path, "connected");
    basic.insert("SINGULARR_MANAGEMENT_PATH", "unknown");
    assert!(Config::from(&basic).is_err());
}

#[test]
fn folders_and_workspace_have_neutral_defaults() {
    let c = Config::from(&env()).unwrap();
    assert_eq!(c.music.root, "/media/music");
    assert!(
        c.movie_folders.roots.is_empty(),
        "no roots: the scan is off"
    );
    assert_eq!(c.editions_path, "/app/rules/editions.toml");
    assert_eq!(c.home_movies.root, "/media/homemovies");
    assert_eq!(c.music.interval, Duration::from_secs(21_600));
    assert_eq!(c.sync.requests, Duration::from_secs(300));
    assert_eq!(c.workspace.name, "Singularr");
    assert_eq!(c.workspace.portal, "Singularr Requests");
    assert_eq!(c.workspace.url, None);
    assert_eq!(c.bootstrap.trusted_proxies, None);
    // A fresh install trusts no proxy, and says so.
    assert!(
        c.warnings
            .iter()
            .any(|w| w.starts_with("SINGULARR_TRUSTED_PROXY_IPS is not set"))
    );
    let mut e = env();
    e.insert(
        "SINGULARR_MOVIE_ROOTS",
        "/media/movies/, relative, /media/4k",
    );
    e.insert("SINGULARR_OWNER_URL", "https://singularr.example.org/");
    let c = Config::from(&e).unwrap();
    assert_eq!(c.movie_folders.roots, vec!["/media/movies", "/media/4k"]);
    assert_eq!(
        c.workspace.url.as_deref(),
        Some("https://singularr.example.org")
    );
}

#[test]
fn arrs_come_from_the_integrations_with_a_library_of_their_own() {
    let c = Config::from(&env()).unwrap();
    let radarr = c.arr("radarr").unwrap();
    assert!(radarr.configured());
    assert_eq!(radarr.url.as_deref(), Some("http://10.0.0.61:7979"));
    assert_eq!(radarr.library, "radarr");
    assert!(
        !c.arr("sonarr").unwrap().configured(),
        "CHANGEME is not a key"
    );
    assert_eq!(c.arrs.len(), 2);
    assert!(
        c.warnings
            .iter()
            .any(|w| w.contains("Integration sonarr (sonarr) not configured"))
    );
}

#[test]
fn a_placeholder_edge_token_is_told_apart_from_none() {
    let mut e = env();
    let c = Config::from(&e).unwrap();
    assert!(!c.bootstrap.edge_token_set && !c.bootstrap.edge_token_placeholder);
    e.insert("SINGULARR_EDGE_TOKEN", "CHANGEME");
    let c = Config::from(&e).unwrap();
    assert!(!c.bootstrap.edge_token_set && c.bootstrap.edge_token_placeholder);
    assert!(c.to_string().contains("still the placeholder"));
    e.insert("SINGULARR_EDGE_TOKEN", "a-real-token");
    let c = Config::from(&e).unwrap();
    assert!(c.bootstrap.edge_token_set && !c.bootstrap.edge_token_placeholder);
    assert!(!c.to_string().contains("a-real-token"));
    // The placeholder in another case is the placeholder still, for both tokens: never a token.
    for placeholder in ["changeme", "ChangeMe"] {
        e.insert("SINGULARR_EDGE_TOKEN", placeholder);
        e.insert("SINGULARR_METRICS_TOKEN", placeholder);
        let c = Config::from(&e).unwrap();
        assert!(
            !c.bootstrap.edge_token_set && c.bootstrap.edge_token_placeholder,
            "{placeholder}"
        );
        assert!(c.bootstrap.metrics_token.is_none(), "{placeholder}");
    }
}

#[test]
fn a_missing_database_url_is_an_error() {
    let mut e = env();
    e.remove("DATABASE_URL");
    assert!(matches!(
        Config::from(&e),
        Err(ConfigError::Missing("DATABASE_URL"))
    ));
}

#[test]
fn the_printout_holds_no_secret() {
    let c = Config::from(&env()).unwrap();
    let text = c.to_string();
    for secret in [
        "hunter2secret",
        "0123456789abcdef0123456789abcdef",
        "torrent-password",
        "tmdb-secret-token",
        "owner@example.com",
        "seerr-secret-key",
        "portal-db-password",
    ] {
        assert!(!text.contains(secret), "the printout leaks {secret}");
    }
    assert!(
        text.contains("postgres://10.0.0.83:5432/singularr"),
        "{text}"
    );
    assert!(text.contains("http://10.0.0.61:7979"));
    assert!(text.contains("RADARR_API_KEY set (32 characters)"));
    assert!(text.contains("SINGULARR_REQUESTS_DB_PASSWORD set (18 characters)"));

    // An integration address with a user and a password in it, and a database address with its
    // passwords in the query: each is printed without them.
    let mut e = env();
    e.insert(
        "RADARR_URL",
        "http://radarr-admin:radarr-url-password@10.0.0.61:7979/",
    );
    e.insert(
        "DATABASE_URL",
        "postgres://10.0.0.83:5432/singularr?user=singularr&password=query-password&sslpassword=key-password",
    );
    let text = Config::from(&e).unwrap().to_string();
    for secret in [
        "radarr-admin",
        "radarr-url-password",
        "query-password",
        "key-password",
    ] {
        assert!(
            !text.contains(secret),
            "the printout leaks {secret}: {text}"
        );
    }
    assert!(text.contains("http://10.0.0.61:7979"), "{text}");
    assert!(
        text.contains("postgres://10.0.0.83:5432/singularr"),
        "{text}"
    );
    // A database address whose `@` was lost: what is left does not read as an address, and
    // none of it is printed.
    e.insert(
        "DATABASE_URL",
        "postgres://singularr:typo-password10.0.0.83:5432/singularr",
    );
    let text = Config::from(&e).unwrap().to_string();
    assert!(
        !text.contains("typo-password"),
        "the printout leaks it: {text}"
    );
    assert!(
        text.contains("DATABASE_URL                   not an address"),
        "{text}"
    );
    // The sign-out address and Plex's web app are printed the same way.
    e.insert(
        "SINGULARR_SIGN_OUT_URL",
        "https://signout-user:signout-password@auth.example.org/oauth2/sign_out?rd=signout-query",
    );
    e.insert(
        "SINGULARR_PLEX_WEB_URL",
        "https://plex-user:plex-password@plex.example.org/web?token=plex-query",
    );
    let text = Config::from(&e).unwrap().to_string();
    for secret in [
        "signout-user",
        "signout-password",
        "signout-query",
        "plex-user",
        "plex-password",
        "plex-query",
    ] {
        assert!(
            !text.contains(secret),
            "the printout leaks {secret}: {text}"
        );
    }
    assert!(
        text.contains("https://auth.example.org/oauth2/sign_out"),
        "{text}"
    );
    assert!(text.contains("https://plex.example.org/web"), "{text}");
}

#[test]
fn the_portal_role_is_a_plain_name() {
    let c = Config::from(&env()).unwrap();
    assert!(c.portal_role.role.is_none(), "unset: the script's role");
    assert_eq!(
        c.portal_role.password.as_deref(),
        Some("portal-db-password")
    );
    let mut e = env();
    e.insert("SINGULARR_REQUESTS_DB_ROLE", "portal_2");
    assert_eq!(
        Config::from(&e).unwrap().portal_role.role.as_deref(),
        Some("portal_2")
    );
    // Without a password the role is the site's own login, which keeps its grants too.
    let mut e = env();
    e.remove("SINGULARR_REQUESTS_DB_PASSWORD");
    for (url, role) in [
        (
            "postgres://portal_3:a-secret@db:5432/singularr",
            Some("portal_3"),
        ),
        (
            "postgres://portal_3@db/singularr?sslmode=require",
            Some("portal_3"),
        ),
        ("postgres://Por%20tal:a-secret@db/singularr", None),
        ("postgres://db/singularr", None),
    ] {
        e.insert("SINGULARR_REQUESTS_DATABASE_URL", url);
        assert_eq!(
            Config::from(&e).unwrap().portal_role.role.as_deref(),
            role,
            "{url}"
        );
    }
    e.insert("SINGULARR_REQUESTS_DB_ROLE", "portal_4");
    assert_eq!(
        Config::from(&e).unwrap().portal_role.role.as_deref(),
        Some("portal_4")
    );
    let long: &'static str = Box::leak("p".repeat(64).into_boxed_str());
    for bad in [
        "Portal",
        "2portal",
        "portal-role",
        "portal role",
        "x; DROP ROLE y",
        long,
    ] {
        e.insert("SINGULARR_REQUESTS_DB_ROLE", bad);
        assert!(
            matches!(
                Config::from(&e),
                Err(ConfigError::Invalid("SINGULARR_REQUESTS_DB_ROLE", _))
            ),
            "{bad}"
        );
    }
    assert!(plain_role_name(&"p".repeat(63)));
}

/// A provider pause or profile must stay separate from an integration of the same name.
#[test]
fn the_labels_of_internal_downloads_are_no_integration_id() {
    use crate::core::outbound::{Allowlist, Method};
    let allow = Allowlist::with_metadata_providers();
    let (_, image) = allow
        .check(Method::Get, "https://image.tmdb.org/t/p/w500/pier.png")
        .unwrap();
    assert_eq!(image.profile.max_body, 4 * 1024 * 1024);
    assert_eq!(image.profile.in_flight, 2);
    for label in [
        crate::guides::source::LABEL,
        crate::core::geoip::LABEL,
        &image.label,
    ] {
        assert!(!valid_id(label), "{label}");
        assert!(label.starts_with("singularr:"), "{label}");
    }
    assert!(valid_id("guides") && valid_id("db-ip") && valid_id("tmdb-images"));
}

#[test]
fn the_guide_catalog_is_downloaded_unless_a_folder_or_the_environment_says_otherwise() {
    let with = |extra: &[(&str, &str)]| {
        let mut e = env();
        e.extend(extra.iter().copied());
        Config::from(&e).unwrap()
    };
    let c = with(&[]);
    assert_eq!(
        c.guides,
        GuidesConfig {
            folder: None,
            download: None,
            repository: "TRaSH-Guides/Guides".to_string(),
            branch: "master".to_string(),
            off: false,
        }
    );
    assert!(c.guides.may_download());
    assert_eq!(c.guides.reads_folder(), None);
    assert!(
        with(&[("SINGULARR_GUIDES_DOWNLOAD", "on")])
            .guides
            .may_download()
    );
    assert!(
        !with(&[("SINGULARR_GUIDES_DOWNLOAD", "off")])
            .guides
            .may_download()
    );
    // A folder replaces the download. It is an absolute path of a folder that is there.
    let here = env!("CARGO_MANIFEST_DIR");
    let folder = with(&[("SINGULARR_GUIDES_PATH", here)]);
    assert_eq!(
        (
            folder.guides.folder.as_deref(),
            folder.guides.reads_folder()
        ),
        (Some(here), Some(here))
    );
    assert!(!folder.guides.may_download() && !folder.guides.off);
    assert!(folder.warnings.iter().all(|w| !w.contains("GUIDES")));
    // A relative path, a path that is not there, a file: one warning each, the catalog off.
    let missing =
        std::env::temp_dir().join(format!("singularr-no-such-guides-{}", uuid::Uuid::new_v4()));
    let missing = missing.to_string_lossy();
    for (bad, why) in [
        ("guides", "is no absolute path"),
        ("./guides", "is no absolute path"),
        (missing.as_ref(), "is not there"),
        (
            concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"),
            "is no folder",
        ),
    ] {
        let c = with(&[("SINGULARR_GUIDES_PATH", bad)]);
        assert!(c.guides.off, "{bad}");
        assert_eq!(
            (c.guides.reads_folder(), c.guides.may_download()),
            (None, false),
            "{bad}"
        );
        // The setting is shown as the operator wrote it.
        assert_eq!(c.guides.folder.as_deref(), Some(bad));
        let named: Vec<&String> = c
            .warnings
            .iter()
            .filter(|w| w.contains("SINGULARR_GUIDES_PATH"))
            .collect();
        assert_eq!(named.len(), 1, "{bad}: {:?}", c.warnings);
        assert!(
            named[0].ends_with(&format!("{why}; the guide catalog is not read")),
            "{}",
            named[0]
        );
    }
    let fork = with(&[
        ("SINGULARR_GUIDES_REPOSITORY", "someone/Guides-fork"),
        ("SINGULARR_GUIDES_BRANCH", "v2.1"),
    ]);
    assert_eq!(
        (fork.guides.repository.as_str(), fork.guides.branch.as_str()),
        ("someone/Guides-fork", "v2.1")
    );
    assert!(fork.guides.may_download());
    assert!(fork.warnings.iter().all(|w| !w.contains("GUIDES")));
    // A repository or a branch no address can be built from turns the download off.
    for (name, bad) in [
        ("SINGULARR_GUIDES_REPOSITORY", "Guides"),
        ("SINGULARR_GUIDES_REPOSITORY", "a/b/c"),
        ("SINGULARR_GUIDES_REPOSITORY", "../x/y"),
        ("SINGULARR_GUIDES_REPOSITORY", "owner/repo?x=1"),
        (
            "SINGULARR_GUIDES_REPOSITORY",
            "https://github.com/owner/repo",
        ),
        ("SINGULARR_GUIDES_REPOSITORY", "owner/"),
        ("SINGULARR_GUIDES_BRANCH", "feature/x"),
        ("SINGULARR_GUIDES_BRANCH", ".."),
        ("SINGULARR_GUIDES_BRANCH", "a b"),
        ("SINGULARR_GUIDES_BRANCH", "{sha}"),
    ] {
        let c = with(&[(name, bad)]);
        assert!(!c.guides.may_download(), "{name}={bad}");
        // The catalog is off as a whole: the switch of the environment was not touched.
        assert!(c.guides.off && c.guides.download.is_none(), "{name}={bad}");
        assert_eq!(
            c.warnings.iter().filter(|w| w.contains(name)).count(),
            1,
            "{name}={bad}"
        );
        assert_eq!(
            (c.guides.repository.as_str(), c.guides.branch.as_str()),
            ("TRaSH-Guides/Guides", "master"),
            "{name}={bad}"
        );
        assert!(c.warnings.iter().any(|w| w.contains(name)), "{name}={bad}");
    }
    // A bad repository beside a folder that holds: off all the same, the folder is not read.
    let c = with(&[
        ("SINGULARR_GUIDES_REPOSITORY", "Guides"),
        ("SINGULARR_GUIDES_PATH", here),
    ]);
    assert!(c.guides.off && c.guides.reads_folder().is_none());
    let c = with(&[("SINGULARR_GUIDES_DOWNLOAD", "maybe")]);
    assert!(!c.guides.may_download() && !c.guides.off);
    assert!(
        c.warnings
            .iter()
            .any(|w| w.contains("SINGULARR_GUIDES_DOWNLOAD"))
    );
}

#[test]
fn intervals_have_floors() {
    let c = Config::from(&env()).unwrap();
    assert_eq!(c.sync.queue, Duration::from_secs(15));
    assert_eq!(c.sync.titles, Duration::from_secs(900));
    assert_eq!(c.sync.files_concurrency, 2);
    assert!(
        c.warnings
            .iter()
            .any(|w| w.contains("SINGULARR_SYNC_QUEUE_SECS"))
    );
}
