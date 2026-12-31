//! The request site inside the full process (`face::within`): built from the full process's
//! settings, it reads the database as the portal's role over a pool of its own, answers its own
//! routes alone, and takes nobody for the owner, whatever a request carries.

use super::*;
use singularr::core::config::{RequestsSite, SiteConfig};
use singularr::face::routes::CSP;
use singularr::face::within;
use singularr_platform::credentials::KeyPlace;

const SITE: &str = "https://requests.example.org";

/// The full process's settings with the request site signed in as `role`, and `more`.
fn config_with(role: &str, password: &str, more: &[(&str, &str)]) -> Config {
    let mut env = BTreeMap::from([
        ("DATABASE_URL", "postgres://x@127.0.0.1:1/x"),
        ("SINGULARR_REQUESTS_PUBLIC_URL", SITE),
        ("SINGULARR_REQUESTS_DB_ROLE", role),
        ("SINGULARR_REQUESTS_DB_PASSWORD", password),
    ]);
    for (name, value) in more {
        env.insert(name, value);
    }
    Config::from(&env).unwrap()
}

fn site(config: &Config) -> &SiteConfig {
    match &config.requests_site {
        RequestsSite::Here(site) => site,
        other => panic!("the request site is {other:?}"),
    }
}

/// A key folder of this test's own.
fn key_folder() -> KeyPlace {
    let dir = std::env::temp_dir().join(format!("singularr-within-{}", uuid_like()));
    std::fs::create_dir(&dir).unwrap();
    KeyPlace {
        dir,
        deployment: None,
    }
}

/// A GET as the site's listener hands it over, with `headers`.
async fn get(app: &axum::Router, path: &str, headers: &[(&str, &str)]) -> axum::response::Response {
    let mut req = Request::builder().method("GET").uri(path);
    for (name, value) in headers {
        req = req.header(*name, *value);
    }
    let mut req = req.body(Body::empty()).unwrap();
    let peer: std::net::SocketAddr = "192.0.2.40:40000".parse().unwrap();
    req.extensions_mut()
        .insert(axum::extract::ConnectInfo(peer));
    app.clone().oneshot(req).await.unwrap()
}

/// What a proxy that signs the owner in, an API client and the owner's browser would send to the
/// workspace: on the site none of it is read.
const AS_THE_OWNER: &[(&str, &str)] = &[
    ("host", "singularr.example.org"),
    ("x-forwarded-host", "singularr.example.org"),
    ("x-auth-request-email", "owner@example.com"),
    ("x-auth-request-user", "owner"),
    ("x-forwarded-email", "owner@example.com"),
    ("x-edge-token", "the-edge-token-of-the-workspace"),
    (
        "authorization",
        "Bearer sgr_0123456789abcdef0123456789abcdef",
    ),
    (
        "cookie",
        "__Host-singularr_session=owner-session; singularr_session=owner-session",
    ),
];

/// The paths of the workspace: its API, its metrics, its documents, its pages and their files.
const OWNER_PATHS: &[&str] = &[
    "/api/v1/summary",
    "/api/v1/system/doctor",
    "/api/v1/titles",
    "/api/docs",
    "/metrics",
    "/settings",
    "/setup",
    "/activity",
    "/js/core.js",
    "/pkg/singularr.js",
];

/// The site the full process builds reads the database as the portal's role over a pool of its
/// own, passes the site's own start check (which the owner's login does not), and answers its
/// routes with its own headers. No path of the workspace exists on it, and a request that
/// carries everything the workspace would take for its owner is a visitor's like any other.
#[tokio::test]
async fn the_site_inside_singularr_reads_as_its_role_and_knows_no_owner() {
    let Some(t) = TestDb::new("within").await else {
        return;
    };
    let (role, _as_role) = face_role(&t).await;
    let config = config_with(&role, &portal_password(), &[]);
    let key = key_folder();
    let within = within::build(&config, site(&config), &t.pool, &key).unwrap();
    assert_eq!(within.listen, "0.0.0.0:3001".parse().unwrap());
    assert_eq!(within.public_url, SITE);

    let login: String = sqlx::query_scalar("SELECT current_user::text")
        .fetch_one(&within.pool)
        .await
        .unwrap();
    assert_eq!(login, role);
    within.check().await.unwrap();
    // The owner's login may do more than the role: the site's check refuses it, so the site is
    // never served with it.
    assert!(
        singularr::requests::store::face_ready(&t.pool)
            .await
            .is_err()
    );

    let signin = get(&within.app, "/signin", &[]).await;
    assert_eq!(signin.status(), StatusCode::OK);
    assert_eq!(signin.headers()["content-security-policy"], CSP);
    assert_eq!(
        get(&within.app, "/readyz", &[]).await.status(),
        StatusCode::OK
    );
    let home = get(&within.app, "/", &[]).await;
    assert_eq!(home.status(), StatusCode::SEE_OTHER);
    assert_eq!(home.headers()["location"], "/signin");

    for path in OWNER_PATHS {
        for headers in [&[][..], AS_THE_OWNER] {
            let res = get(&within.app, path, headers).await;
            assert_eq!(res.status(), StatusCode::NOT_FOUND, "{path}");
            assert_eq!(res.headers()["content-security-policy"], CSP, "{path}");
        }
    }
    // Everything the workspace would take for its owner: still a visitor who is not signed in.
    let home = get(&within.app, "/", AS_THE_OWNER).await;
    assert_eq!(home.status(), StatusCode::SEE_OTHER);
    assert_eq!(home.headers()["location"], "/signin");
    let mine = get(&within.app, "/requests", AS_THE_OWNER).await;
    assert_eq!(mine.status(), StatusCode::SEE_OTHER);

    // The session secret came from the installation's key, made at this first use.
    assert!(key.dir.join("connection.key").is_file());
    std::fs::remove_dir_all(&key.dir).unwrap();
}

/// The session secret is the given one, or the one of the installation's key: without either
/// the site is not built, and the words name the setting. A database address the driver cannot
/// read is refused without being shown.
#[tokio::test]
async fn a_site_without_a_secret_or_with_an_address_that_cannot_be_read_is_not_built() {
    let Some(t) = TestDb::new("withinsecret").await else {
        return;
    };
    let nowhere = KeyPlace {
        dir: std::env::temp_dir().join(format!("singularr-no-such-{}", uuid_like())),
        deployment: None,
    };
    let config = config_with("mq_face_none", "a-password", &[]);
    let refused = within::build(&config, site(&config), &t.pool, &nowhere).err();
    assert_eq!(refused.as_deref(), Some(within::NO_SECRET));
    assert!(!nowhere.dir.exists());

    // With a secret of its own the key is not asked for.
    let given = [(
        "SINGULARR_REQUESTS_SESSION_SECRET",
        "0123456789abcdef0123456789abcdef-given",
    )];
    let config = config_with("mq_face_none", "a-password", &given);
    assert!(within::build(&config, site(&config), &t.pool, &nowhere).is_ok());
    assert!(!nowhere.dir.exists());

    for (address, words) in [
        (
            "postgres://singularr_requests:db-secret-of-the-site@db:5432/singularr?sslpassword=key-secret",
            "sslpassword",
        ),
        (
            "singularr_requests:db-secret-of-the-site@db",
            "cannot be used",
        ),
    ] {
        let config = config_with(
            "mq_face_none",
            "a-password",
            &[given[0], ("SINGULARR_REQUESTS_DATABASE_URL", address)],
        );
        let refused = within::build(&config, site(&config), &t.pool, &nowhere)
            .err()
            .expect(address);
        assert!(refused.contains(words), "{refused}");
        assert!(
            !refused.contains("db-secret-of-the-site") && !refused.contains("key-secret"),
            "{refused}"
        );
    }
}
