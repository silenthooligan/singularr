//! The owner's built-in sign-in end to end (#67): the setup code, sign-in and sign-out, the
//! sessions' limits, the throttle, the password change, the second factor and its recovery codes,
//! the reset, the plain-HTTP rule, CSRF, the pages, and a proxy installation answered as before.
//!
//! Like `db.rs`, they run only when `SINGULARR_TEST_DATABASE_URL` names a server the tests may
//! create databases on, and say so and pass otherwise. Each test makes a database of its own and
//! drops it afterwards. The service's clock is moved (`SignIn::set_now`): no test waits for time
//! to pass. A test that drops a request in its hash, or lets another step commit while a hash
//! runs, holds the hash at its start (`SignIn::hold_hashes`) and waits for the hash's thread. The
//! passwords and codes here are test values.
#![cfg(feature = "ssr")]

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, Request, StatusCode};
use chrono::{DateTime, Duration, Utc};
use serde_json::{Value, json};
use singularr::api::routes;
use singularr::api::state::{AppState, Inner};
use singularr::core::auth::{self, Caller};
use singularr::core::config::Config;
use singularr::core::db;
use singularr::core::identity::Edge;
use singularr::core::journal::Journal;
use singularr::core::model::{Area, Grant, NewApiKey};
use singularr::core::outbound::recorded::Recorded;
use singularr::core::outbound::{Allowlist, Outbound};
use singularr::engines::service::EngineSet;
use singularr::homemovies::service::HomeMovies;
use singularr::metadata::service::ProviderSet;
use singularr::music::service::MusicLibrary;
use singularr::policy::{ActivePolicy, PolicyCell};
use singularr::requests::service::Requests;
use singularr::settings::Settings;
use singularr_platform::credentials::KeyPlace;
use singularr_platform::signin::{self, SignIn, password::Hashing, throttle::Who, totp};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, OnceLock};
use tower::ServiceExt;

const EMAIL: &str = "owner@example.com";
const PASSWORD: &str = "test password one";
const NEW_PASSWORD: &str = "test password two";
const WRONG_PASSWORD: &str = "test password wrong";
const THIRD_PASSWORD: &str = "test password three";
const FOURTH_PASSWORD: &str = "test password four";
const FIFTH_PASSWORD: &str = "test password five";

/// A database of its own for one test, dropped when the test ends.
struct TestDb {
    pool: PgPool,
    admin: PgPool,
    name: String,
}

impl TestDb {
    /// `None` when no test server is configured.
    async fn new(test: &str) -> Option<TestDb> {
        let t = TestDb::bare(test).await?;
        db::migrate(&t.pool).await.expect("the migrations apply");
        Some(t)
    }

    /// A database of its own with no migration applied.
    async fn bare(test: &str) -> Option<TestDb> {
        let Ok(url) = std::env::var("SINGULARR_TEST_DATABASE_URL") else {
            // The gate sets SINGULARR_TEST_DATABASE=required: a skip fails there.
            assert!(
                std::env::var("SINGULARR_TEST_DATABASE").as_deref() != Ok("required"),
                "{test}: no SINGULARR_TEST_DATABASE_URL (SINGULARR_TEST_DATABASE=required)"
            );
            eprintln!(
                "{test}: skipped, SINGULARR_TEST_DATABASE_URL is not set (see tools/gate.sh)"
            );
            return None;
        };
        let admin = PgPoolOptions::new()
            .max_connections(2)
            .connect(&url)
            .await
            .expect("the test database server is reachable");
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let name = format!(
            "mq_{test}_{:x}",
            nanos ^ ((std::process::id() as u128) << 64)
        );
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE \"{name}\"")))
            .execute(&admin)
            .await
            .expect("create the test database");
        let base = url.rsplit_once('/').map(|(b, _)| b).unwrap_or(&url);
        let pool = PgPoolOptions::new()
            .max_connections(8)
            .connect(&format!("{base}/{name}"))
            .await
            .expect("connect to the test database");
        Some(TestDb { pool, admin, name })
    }

    async fn drop_db(self) {
        self.pool.close().await;
        let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP DATABASE IF EXISTS \"{}\" WITH (FORCE)",
            self.name
        )))
        .execute(&self.admin)
        .await;
    }
}

/// The environment of the tests' installation.
fn env() -> BTreeMap<&'static str, &'static str> {
    BTreeMap::from([
        ("DATABASE_URL", "postgres://x@127.0.0.1:1/x"),
        ("SINGULARR_OWNER_EMAILS", EMAIL),
    ])
}

/// The application state over a test database.
fn state(pool: &PgPool, journal: Journal) -> AppState {
    let env = env();
    let config = Config::from(&env).unwrap();
    let out = Outbound::with_transport(Allowlist::with_metadata_providers(), Recorded::new());
    let settings = Arc::new(Settings::new(&config, &env, None));
    AppState::new(Inner {
        engines: Arc::new(EngineSet::from_config(&config, &out)),
        metadata: Arc::new(ProviderSet::from_config(&config, &out).with_locale(settings.locale())),
        owners: singularr::core::identity::Allowlist::parse(&config.bootstrap.owner_emails),
        requests: Arc::new(Requests::new(&config.request_rules)),
        music: Arc::new(MusicLibrary::new("/media/music")),
        home_movies: Arc::new(HomeMovies::new("/media/homemovies", "/media/videos")),
        settings,
        pages: Default::default(),
        native_searches: Default::default(),
        guides: Default::default(),
        search: Arc::new(singularr::search::Search::new(pool.clone(), &config, &out)),
        notify: singularr::notify::service::Notifier::new(
            pool.clone(),
            journal.clone(),
            out.clone(),
            singularr::core::smtp::recorded::Recorded::new(),
        ),
        config,
        pool: pool.clone(),
        journal,
        policy: PolicyCell::handle(ActivePolicy::builtin()),
    })
}

/// The time the tests start at.
fn t0() -> DateTime<Utc> {
    "2026-12-01T12:00:00Z".parse().unwrap()
}

/// Password sign-in on, with the default limits and a light hash.
fn settings() -> signin::Settings {
    signin::Settings {
        password: true,
        idle: Duration::hours(12),
        limit: Duration::days(30),
        hashing: Hashing::FOR_TESTS,
    }
}

/// The tests' connection key, given as the deployment's own: no file is made. A test value.
const CONNECTION_KEY: &str = "5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a";

/// The sign-in over a test database: `proxy` when an authenticating proxy is configured,
/// `trusted` the listed proxies. Its clock stands at [`t0`].
fn service(t: &TestDb, journal: &Journal, proxy: bool, trusted: &[&str]) -> SignIn {
    service_keyed(t, journal, proxy, trusted, CONNECTION_KEY)
}

/// [`service`] with the connection key `key` (hex).
fn service_keyed(
    t: &TestDb,
    journal: &Journal,
    proxy: bool,
    trusted: &[&str],
    key: &str,
) -> SignIn {
    let trusted = trusted.iter().map(|ip| ip.parse().unwrap()).collect();
    let keys = KeyPlace {
        dir: std::env::temp_dir(),
        deployment: Some(key.to_string()),
    };
    let sign_in = SignIn::new(
        t.pool.clone(),
        journal.clone(),
        settings(),
        proxy,
        trusted,
        Some(keys),
    );
    sign_in.set_now(Some(t0()));
    sign_in
}

/// A test's database, its sign-in (no proxy), and the API.
async fn fixture(test: &str) -> Option<(TestDb, SignIn, Router)> {
    let t = TestDb::new(test).await?;
    let journal = Journal::new();
    let sign_in = service(&t, &journal, false, &[]);
    let app = routes::router(state(&t.pool, journal).with_sign_in(sign_in.clone()));
    Some((t, sign_in, app))
}

/// One answer.
struct Answer {
    status: StatusCode,
    body: Value,
    headers: HeaderMap,
}

/// A browser: its address, its cookies, and the headers a page of the workspace sends.
#[derive(Clone)]
struct Browser {
    peer: SocketAddr,
    cookies: BTreeMap<String, String>,
    headers: Vec<(&'static str, String)>,
}

impl Browser {
    fn at(ip: &str) -> Browser {
        Browser {
            peer: SocketAddr::new(ip.parse::<IpAddr>().unwrap(), 50_000),
            cookies: BTreeMap::new(),
            headers: Vec::new(),
        }
    }

    fn with(mut self, name: &'static str, value: &str) -> Browser {
        self.headers.push((name, value.to_string()));
        self
    }

    /// A request; with `csrf`, the CSRF cookie's value in its header. The answer's cookies are
    /// kept, and a cookie it ends goes.
    async fn send(
        &mut self,
        app: &Router,
        method: &str,
        path: &str,
        body: Option<Value>,
        csrf: bool,
    ) -> Answer {
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .header("user-agent", "test browser");
        if !self.headers.iter().any(|(n, _)| *n == "sec-fetch-site") {
            req = req.header("sec-fetch-site", "same-origin");
        }
        if !self.cookies.is_empty() {
            let jar: Vec<String> = self
                .cookies
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect();
            req = req.header("cookie", jar.join("; "));
        }
        if csrf && let Some(token) = self.cookies.get(signin::CSRF_COOKIE) {
            req = req.header(signin::CSRF_HEADER, token.as_str());
        }
        for (name, value) in &self.headers {
            req = req.header(*name, value.as_str());
        }
        let body = match body {
            Some(b) => {
                req = req.header("content-type", "application/json");
                Body::from(b.to_string())
            }
            None => Body::empty(),
        };
        let mut req = req.body(body).unwrap();
        req.extensions_mut().insert(ConnectInfo(self.peer));
        let res = app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let headers = res.headers().clone();
        for set in headers.get_all("set-cookie") {
            let set = set.to_str().unwrap();
            let pair = set.split(';').next().unwrap();
            let (name, value) = pair.split_once('=').unwrap();
            if value.is_empty() || set.contains("Max-Age=0") {
                self.cookies.remove(name);
            } else {
                self.cookies.insert(name.to_string(), value.to_string());
            }
        }
        let bytes = axum::body::to_bytes(res.into_body(), 4 << 20)
            .await
            .unwrap();
        Answer {
            status,
            body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            headers,
        }
    }

    async fn call(
        &mut self,
        app: &Router,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> Answer {
        self.send(app, method, path, body, true).await
    }

    /// The sign-in page's first question: the CSRF cookie comes with it.
    async fn open(&mut self, app: &Router) -> Value {
        let a = self.call(app, "GET", "/api/v1/signin", None).await;
        assert_eq!(a.status, StatusCode::OK, "{}", a.body);
        assert!(self.cookies.contains_key(signin::CSRF_COOKIE));
        a.body
    }

    async fn sign_in(&mut self, app: &Router, password: &str, code: Option<&str>) -> Answer {
        let mut body = json!({ "email": EMAIL, "password": password });
        if let Some(code) = code {
            body["code"] = json!(code);
        }
        self.call(app, "POST", "/api/v1/signin", Some(body)).await
    }

    async fn whoami(&mut self, app: &Router) -> StatusCode {
        self.call(app, "GET", "/api/v1/whoami", None).await.status
    }
}

/// The owner account made from the same host with the setup code: the browser it signed in.
async fn set_up(app: &Router, sign_in: &SignIn) -> Browser {
    let code = sign_in.prepare().await.unwrap().expect("a setup code");
    let mut b = Browser::at("127.0.0.1");
    b.open(app).await;
    let a = b
        .call(
            app,
            "POST",
            "/api/v1/signin/setup",
            Some(json!({ "code": code, "email": EMAIL, "password": PASSWORD })),
        )
        .await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.body);
    b
}

/// A browser signed in from `ip` with the password (and `code`).
async fn signed_in(app: &Router, ip: &str, password: &str, code: Option<&str>) -> Browser {
    let mut b = Browser::at(ip);
    b.open(app).await;
    let a = b.sign_in(app, password, code).await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.body);
    b
}

fn base32_decode(text: &str) -> Vec<u8> {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let (mut bits, mut held, mut out) = (0u32, 0u32, Vec::new());
    for c in text.bytes() {
        let v = ALPHABET.iter().position(|a| *a == c).unwrap() as u32;
        bits = (bits << 5) | v;
        held += 5;
        if held >= 8 {
            held -= 8;
            out.push((bits >> held) as u8);
            bits &= (1 << held) - 1;
        }
    }
    out
}

/// The app's code for the service's present step, `steps` away.
fn code_at(sign_in: &SignIn, key: &[u8], steps: i64) -> String {
    let step = totp::step_of(sign_in.now().timestamp()) + steps;
    format!("{:06}", totp::code_at(key, step as u64))
}

/// The second factor turned on by the signed-in browser: the app's key and the recovery codes.
async fn second_factor_on(
    app: &Router,
    b: &mut Browser,
    sign_in: &SignIn,
) -> (Vec<u8>, Vec<String>) {
    let a = b
        .call(
            app,
            "POST",
            "/api/v1/account/second-factor",
            Some(json!({ "password": PASSWORD })),
        )
        .await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.body);
    let key = base32_decode(a.body["key"].as_str().unwrap());
    assert!(
        a.body["link"]
            .as_str()
            .unwrap()
            .starts_with("otpauth://totp/")
    );
    let a = b
        .call(
            app,
            "POST",
            "/api/v1/account/second-factor/confirm",
            Some(json!({ "code": code_at(sign_in, &key, 0) })),
        )
        .await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.body);
    let codes: Vec<String> = a.body["recoveryCodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap().to_string())
        .collect();
    assert_eq!(codes.len(), signin::RECOVERY_CODES);
    (key, codes)
}

/// A code of the same shape that is not `code`.
fn another_code(code: &str) -> String {
    let first = if code.starts_with('0') { "1" } else { "0" };
    format!("{first}{}", &code[1..])
}

async fn count(pool: &PgPool, sql: &'static str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(pool).await.unwrap()
}

/// Wait until `done` holds, while another thread (a hash on the blocking pool) moves on; fail
/// after 20 s.
async fn until(what: &str, done: impl Fn() -> bool) {
    for _ in 0..2000 {
        if done() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("{what}: not reached in 20 s");
}

/// Lets every held hash go on when dropped, so a test that fails leaves no hash waiting.
struct Release(SignIn);

impl Drop for Release {
    fn drop(&mut self) {
        self.0.release_hashes();
    }
}

/// Ten strangers on `net` each fail a sign-in: the account's count at its limit.
async fn strangers_fail(app: &Router, net: &str) {
    for i in 0..10 {
        let mut stranger = Browser::at(&format!("{net}.{}", 10 + i));
        stranger.open(app).await;
        let a = stranger.sign_in(app, WRONG_PASSWORD, None).await;
        assert_eq!(a.status, StatusCode::UNAUTHORIZED, "{i}: {}", a.body);
    }
}

/// A reset with a new code from the command line, from a new browser on the same host: that
/// browser, signed in with `password`.
async fn reset_to(app: &Router, sign_in: &SignIn, password: &str) -> Browser {
    let code = sign_in.reset_code().await.unwrap().expect("a reset code");
    let mut b = Browser::at("127.0.0.1");
    b.open(app).await;
    let a = b
        .call(
            app,
            "POST",
            "/api/v1/signin/reset",
            Some(json!({ "code": code, "password": password })),
        )
        .await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.body);
    b
}

/// The code a console banner prints after `label`.
fn printed_code(banner: &str, label: &str) -> String {
    banner
        .lines()
        .find_map(|l| l.trim().strip_prefix(label))
        .unwrap_or_else(|| panic!("no {label:?} in {banner}"))
        .trim()
        .to_string()
}

/// The setup code makes the account once and nothing else does: a code that is not it is
/// refused and makes nothing; the code itself, however typed, makes the account and signs in;
/// then it is gone, and no new one is made while the account exists.
#[tokio::test]
async fn the_setup_code_works_once_and_only_with_itself() {
    let Some((t, sign_in, app)) = fixture("signin_setup").await else {
        return;
    };
    let code = sign_in.prepare().await.unwrap().expect("a setup code");
    assert_eq!(code.len(), 19, "{code}");
    let mut b = Browser::at("127.0.0.1");
    assert_eq!(b.open(&app).await["setup"], true);
    let setup =
        |code: String, email: &str| json!({ "code": code, "email": email, "password": PASSWORD });

    // Not the printed code: refused, nothing made.
    let a = b
        .call(
            &app,
            "POST",
            "/api/v1/signin/setup",
            Some(setup(another_code(&code), EMAIL)),
        )
        .await;
    assert_eq!(a.status, StatusCode::UNAUTHORIZED, "{}", a.body);
    assert_eq!(a.body["detail"], "Wrong setup code.");
    assert_eq!(
        count(&t.pool, "SELECT count(*) FROM owner_account").await,
        0
    );
    assert_eq!(b.whoami(&app).await, StatusCode::UNAUTHORIZED);

    // The code, typed in lower case without its dashes: the account, and this browser in.
    let typed = code.replace('-', "").to_lowercase();
    let a = b
        .call(
            &app,
            "POST",
            "/api/v1/signin/setup",
            Some(setup(typed, EMAIL)),
        )
        .await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.body);
    assert_eq!(b.whoami(&app).await, StatusCode::OK);
    assert!(b.cookies.contains_key(signin::SESSION_COOKIE));

    // Used: gone. A second use makes nothing and signs nobody in.
    assert_eq!(
        count(
            &t.pool,
            "SELECT count(*) FROM owner_codes WHERE kind = 'setup'"
        )
        .await,
        0
    );
    let mut other = Browser::at("127.0.0.1");
    other.open(&app).await;
    let a = other
        .call(
            &app,
            "POST",
            "/api/v1/signin/setup",
            Some(setup(code.clone(), "other@example.com")),
        )
        .await;
    assert_ne!(a.status, StatusCode::OK, "{}", a.body);
    assert_eq!(other.whoami(&app).await, StatusCode::UNAUTHORIZED);
    assert_eq!(
        count(&t.pool, "SELECT count(*) FROM owner_account").await,
        1
    );
    assert!(sign_in.prepare().await.unwrap().is_none());
    assert_eq!(other.open(&app).await["setup"], false);
    t.drop_db().await;
}

/// A wrong email address, a wrong password, a wrong code and a missing code get one answer:
/// nothing says which part was wrong.
#[tokio::test]
async fn a_wrong_password_and_a_wrong_code_are_refused_alike() {
    let Some((t, sign_in, app)) = fixture("signin_wrong").await else {
        return;
    };
    let mut owner = set_up(&app, &sign_in).await;
    let (key, _) = second_factor_on(&app, &mut owner, &sign_in).await;
    sign_in.set_now(Some(t0() + Duration::seconds(60)));
    let right = code_at(&sign_in, &key, 0);
    let wrong = format!("{:06}", (right.parse::<u32>().unwrap() + 1) % 1_000_000);
    let tries = [
        json!({ "email": EMAIL, "password": WRONG_PASSWORD, "code": right }),
        json!({ "email": "other@example.com", "password": PASSWORD, "code": right }),
        json!({ "email": EMAIL, "password": PASSWORD, "code": wrong }),
        json!({ "email": EMAIL, "password": PASSWORD }),
        json!({ "email": EMAIL, "password": PASSWORD, "code": "AAAAA-AAAAA" }),
    ];
    let mut answers = Vec::new();
    // Each from a client of its own, so the throttle stays out of it.
    for (i, body) in tries.into_iter().enumerate() {
        let mut b = Browser::at(&format!("10.0.0.{}", 21 + i));
        b.open(&app).await;
        let a = b.call(&app, "POST", "/api/v1/signin", Some(body)).await;
        assert_eq!(a.status, StatusCode::UNAUTHORIZED, "{}", a.body);
        assert_eq!(b.whoami(&app).await, StatusCode::UNAUTHORIZED);
        answers.push(a.body);
    }
    assert_eq!(answers[0]["detail"], "Wrong email, password or code.");
    for a in &answers {
        assert_eq!(a, &answers[0]);
    }
    // The right three parts: in.
    let mut b = Browser::at("10.0.0.40");
    b.open(&app).await;
    assert_eq!(
        b.sign_in(&app, PASSWORD, Some(&right)).await.status,
        StatusCode::OK
    );
    t.drop_db().await;
}

/// Failures slow the client that makes them and, spread over many clients, the account; every
/// wait ends, a right password after it gets in, and the owner's known device is not held by
/// the account's count at all.
#[tokio::test]
async fn the_throttle_slows_a_client_and_an_account_and_never_locks_the_owner_out() {
    let Some((t, sign_in, app)) = fixture("signin_throttle").await else {
        return;
    };
    let mut owner = set_up(&app, &sign_in).await;
    assert!(owner.cookies.contains_key(signin::DEVICE_COOKIE));
    let mut now = t0();

    // One client: five free failures, then a wait, even for the right password.
    let mut client = Browser::at("10.0.0.21");
    client.open(&app).await;
    for _ in 0..5 {
        let a = client.sign_in(&app, WRONG_PASSWORD, None).await;
        assert_eq!(a.status, StatusCode::UNAUTHORIZED, "{}", a.body);
    }
    let a = client.sign_in(&app, PASSWORD, None).await;
    assert_eq!(a.status, StatusCode::TOO_MANY_REQUESTS, "{}", a.body);
    assert!(a.headers.contains_key("retry-after"));
    // Another client is not slowed by it.
    let mut elsewhere = Browser::at("10.0.0.22");
    elsewhere.open(&app).await;
    assert_eq!(
        elsewhere.sign_in(&app, PASSWORD, None).await.status,
        StatusCode::OK
    );
    // The wait ends: the right password gets in.
    now += Duration::seconds(2);
    sign_in.set_now(Some(now));
    assert_eq!(
        client.sign_in(&app, PASSWORD, None).await.status,
        StatusCode::OK
    );

    // The account: failures from many clients slow a new client too, at most a minute.
    for i in 0..30 {
        now += Duration::seconds(61);
        sign_in.set_now(Some(now));
        let mut stranger = Browser::at(&format!("10.0.1.{}", 10 + i));
        stranger.open(&app).await;
        let a = stranger.sign_in(&app, WRONG_PASSWORD, None).await;
        assert_eq!(a.status, StatusCode::UNAUTHORIZED, "{i}: {}", a.body);
    }
    let mut fresh = Browser::at("10.0.2.10");
    fresh.open(&app).await;
    let a = fresh.sign_in(&app, PASSWORD, None).await;
    assert_eq!(a.status, StatusCode::TOO_MANY_REQUESTS, "{}", a.body);
    let wait: i64 = a.headers["retry-after"].to_str().unwrap().parse().unwrap();
    assert!((1..=60).contains(&wait), "{wait}");
    // The owner's known device is not held by the account's count.
    let mut device = Browser::at("10.0.2.11");
    device.cookies.insert(
        signin::DEVICE_COOKIE.to_string(),
        owner.cookies[signin::DEVICE_COOKIE].clone(),
    );
    device.open(&app).await;
    assert_eq!(
        device.sign_in(&app, PASSWORD, None).await.status,
        StatusCode::OK
    );
    // And the account's wait ends too.
    now += Duration::seconds(61);
    sign_in.set_now(Some(now));
    assert_eq!(
        fresh.sign_in(&app, PASSWORD, None).await.status,
        StatusCode::OK
    );
    assert_eq!(owner.whoami(&app).await, StatusCode::OK);
    t.drop_db().await;
}

/// Sign-out ends the session on the server: a copy of its cookie is refused at once.
#[tokio::test]
async fn sign_out_ends_the_session_on_the_server() {
    let Some((t, sign_in, app)) = fixture("signin_signout").await else {
        return;
    };
    let mut b = set_up(&app, &sign_in).await;
    let copy = b.clone();
    let a = b.call(&app, "POST", "/api/v1/signout", None).await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.body);
    assert!(!b.cookies.contains_key(signin::SESSION_COOKIE));
    let mut copy = copy;
    assert_eq!(copy.whoami(&app).await, StatusCode::UNAUTHORIZED);
    assert_eq!(
        count(&t.pool, "SELECT count(*) FROM owner_sessions").await,
        0
    );
    assert_eq!(b.whoami(&app).await, StatusCode::UNAUTHORIZED);
    t.drop_db().await;
}

/// A session ends after 12 hours without use, and 30 days after it began however much it is
/// used.
#[tokio::test]
async fn the_idle_and_fixed_limits_end_a_session() {
    let Some((t, sign_in, app)) = fixture("signin_limits").await else {
        return;
    };
    // Idle: used just inside the limit twice, then left one second too long.
    let mut b = set_up(&app, &sign_in).await;
    for at in [
        Duration::hours(12) - Duration::seconds(1),
        Duration::hours(24) - Duration::seconds(2),
    ] {
        sign_in.set_now(Some(t0() + at));
        assert_eq!(b.whoami(&app).await, StatusCode::OK);
    }
    sign_in.set_now(Some(t0() + Duration::hours(36) - Duration::seconds(1)));
    assert_eq!(b.whoami(&app).await, StatusCode::UNAUTHORIZED);
    assert_eq!(
        count(&t.pool, "SELECT count(*) FROM owner_sessions").await,
        0
    );

    // Fixed: used every 11 hours, it ends at 30 days all the same.
    let start = t0() + Duration::days(2);
    sign_in.set_now(Some(start));
    let mut b = signed_in(&app, "127.0.0.1", PASSWORD, None).await;
    let mut step = 1;
    loop {
        let at = Duration::hours(11 * step);
        sign_in.set_now(Some(start + at));
        let status = b.whoami(&app).await;
        if at < Duration::days(30) {
            assert_eq!(status, StatusCode::OK, "{at}");
        } else {
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{at}");
            break;
        }
        step += 1;
    }
    t.drop_db().await;
}

/// A password change ends every other session and keeps this one; the old password stops
/// working.
#[tokio::test]
async fn a_password_change_ends_every_other_session() {
    let Some((t, sign_in, app)) = fixture("signin_change").await else {
        return;
    };
    let mut a = set_up(&app, &sign_in).await;
    let mut b = signed_in(&app, "10.0.0.21", PASSWORD, None).await;
    let mut c = signed_in(&app, "10.0.0.22", PASSWORD, None).await;
    // The current password is asked first.
    let wrong = a
        .call(
            &app,
            "PUT",
            "/api/v1/account/password",
            Some(json!({ "current": WRONG_PASSWORD, "password": NEW_PASSWORD })),
        )
        .await;
    assert_eq!(wrong.status, StatusCode::FORBIDDEN, "{}", wrong.body);
    assert_eq!(b.whoami(&app).await, StatusCode::OK);
    let short = a
        .call(
            &app,
            "PUT",
            "/api/v1/account/password",
            Some(json!({ "current": PASSWORD, "password": "short" })),
        )
        .await;
    assert_eq!(short.status, StatusCode::BAD_REQUEST, "{}", short.body);
    let changed = a
        .call(
            &app,
            "PUT",
            "/api/v1/account/password",
            Some(json!({ "current": PASSWORD, "password": NEW_PASSWORD })),
        )
        .await;
    assert_eq!(changed.status, StatusCode::OK, "{}", changed.body);
    assert_eq!(changed.body["sessionsEnded"], 2);
    assert_eq!(a.whoami(&app).await, StatusCode::OK);
    assert_eq!(b.whoami(&app).await, StatusCode::UNAUTHORIZED);
    assert_eq!(c.whoami(&app).await, StatusCode::UNAUTHORIZED);
    let mut d = Browser::at("10.0.0.23");
    d.open(&app).await;
    assert_eq!(
        d.sign_in(&app, PASSWORD, None).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        d.sign_in(&app, NEW_PASSWORD, None).await.status,
        StatusCode::OK
    );
    t.drop_db().await;
}

/// The owner lists the sessions, this one marked, and ends any of them.
#[tokio::test]
async fn the_owner_lists_the_sessions_and_ends_any() {
    let Some((t, sign_in, app)) = fixture("signin_sessions").await else {
        return;
    };
    let mut a = set_up(&app, &sign_in).await;
    let mut b = signed_in(&app, "10.0.0.21", PASSWORD, None).await;
    let list = a.call(&app, "GET", "/api/v1/account/sessions", None).await;
    assert_eq!(list.status, StatusCode::OK, "{}", list.body);
    let list = list.body.as_array().unwrap().clone();
    assert_eq!(list.len(), 2);
    assert_eq!(list.iter().filter(|s| s["current"] == true).count(), 1);
    let theirs = list.iter().find(|s| s["current"] == false).unwrap();
    assert_eq!(theirs["address"], "10.0.0.21");
    assert_eq!(theirs["browser"], "test browser");
    let id = theirs["id"].as_i64().unwrap();
    let ended = a
        .call(
            &app,
            "DELETE",
            &format!("/api/v1/account/sessions/{id}"),
            None,
        )
        .await;
    assert_eq!(ended.status, StatusCode::OK, "{}", ended.body);
    assert_eq!(b.whoami(&app).await, StatusCode::UNAUTHORIZED);
    assert_eq!(a.whoami(&app).await, StatusCode::OK);
    let again = a
        .call(
            &app,
            "DELETE",
            &format!("/api/v1/account/sessions/{id}"),
            None,
        )
        .await;
    assert_eq!(again.status, StatusCode::NOT_FOUND);
    t.drop_db().await;
}

/// The reset code from the command line sets a new password: every session ends, the second
/// factor and its recovery codes go, and the code works once, within its time.
#[tokio::test]
async fn a_reset_ends_every_session_and_removes_the_second_factor() {
    let Some((t, sign_in, app)) = fixture("signin_reset").await else {
        return;
    };
    let mut owner = set_up(&app, &sign_in).await;
    let (key, _) = second_factor_on(&app, &mut owner, &sign_in).await;
    sign_in.set_now(Some(t0() + Duration::seconds(30)));
    let mut other = signed_in(
        &app,
        "10.0.0.21",
        PASSWORD,
        Some(&code_at(&sign_in, &key, 0)),
    )
    .await;

    let code = sign_in.reset_code().await.unwrap().expect("a reset code");
    let mut c = Browser::at("127.0.0.1");
    c.open(&app).await;
    let reset = |code: &str| json!({ "code": code, "password": NEW_PASSWORD });
    let a = c
        .call(
            &app,
            "POST",
            "/api/v1/signin/reset",
            Some(reset(&another_code(&code))),
        )
        .await;
    assert_eq!(a.status, StatusCode::UNAUTHORIZED, "{}", a.body);
    assert_eq!(a.body["detail"], "Wrong reset code.");
    assert_eq!(owner.whoami(&app).await, StatusCode::OK);
    let a = c
        .call(&app, "POST", "/api/v1/signin/reset", Some(reset(&code)))
        .await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.body);
    assert_eq!(owner.whoami(&app).await, StatusCode::UNAUTHORIZED);
    assert_eq!(other.whoami(&app).await, StatusCode::UNAUTHORIZED);
    assert_eq!(c.whoami(&app).await, StatusCode::OK);
    let account = c.call(&app, "GET", "/api/v1/account", None).await;
    assert_eq!(account.body["secondFactor"], false, "{}", account.body);
    assert_eq!(account.body["recoveryCodes"], 0);
    assert_eq!(
        count(&t.pool, "SELECT count(*) FROM owner_recovery_codes").await,
        0
    );
    // The new password alone signs in; the old one does not; the code is spent.
    let mut d = Browser::at("10.0.0.22");
    d.open(&app).await;
    assert_eq!(
        d.sign_in(&app, PASSWORD, None).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        d.sign_in(&app, NEW_PASSWORD, None).await.status,
        StatusCode::OK
    );
    let mut e = Browser::at("10.0.0.23");
    e.open(&app).await;
    let again = e
        .call(&app, "POST", "/api/v1/signin/reset", Some(reset(&code)))
        .await;
    assert_eq!(again.status, StatusCode::UNAUTHORIZED, "{}", again.body);
    // A code past its 30 minutes is refused.
    let late = sign_in.reset_code().await.unwrap().unwrap();
    sign_in.set_now(Some(t0() + Duration::minutes(32)));
    let a = e
        .call(&app, "POST", "/api/v1/signin/reset", Some(reset(&late)))
        .await;
    assert_eq!(a.status, StatusCode::UNAUTHORIZED, "{}", a.body);
    t.drop_db().await;
}

/// The app's code for the present step signs in once: the same code again is refused, a code
/// two steps old is refused, and the next step's code works.
#[tokio::test]
async fn the_second_factor_takes_the_current_step_once() {
    let Some((t, sign_in, app)) = fixture("signin_totp").await else {
        return;
    };
    let mut owner = set_up(&app, &sign_in).await;
    let (key, _) = second_factor_on(&app, &mut owner, &sign_in).await;
    // The step that confirmed it is taken already.
    let mut b = Browser::at("10.0.0.21");
    b.open(&app).await;
    let taken = code_at(&sign_in, &key, 0);
    assert_eq!(
        b.sign_in(&app, PASSWORD, Some(&taken)).await.status,
        StatusCode::UNAUTHORIZED
    );

    sign_in.set_now(Some(t0() + Duration::seconds(30)));
    let code = code_at(&sign_in, &key, 0);
    assert_eq!(
        b.sign_in(&app, PASSWORD, Some(&code)).await.status,
        StatusCode::OK
    );
    let mut c = Browser::at("10.0.0.22");
    c.open(&app).await;
    assert_eq!(
        c.sign_in(&app, PASSWORD, Some(&code)).await.status,
        StatusCode::UNAUTHORIZED
    );
    sign_in.set_now(Some(t0() + Duration::seconds(120)));
    let old = code_at(&sign_in, &key, -2);
    assert_eq!(
        c.sign_in(&app, PASSWORD, Some(&old)).await.status,
        StatusCode::UNAUTHORIZED
    );
    let next = code_at(&sign_in, &key, 0);
    assert_eq!(
        c.sign_in(&app, PASSWORD, Some(&next)).await.status,
        StatusCode::OK
    );
    t.drop_db().await;
}

/// Each recovery code signs in once, in place of the app's code, however it is typed.
#[tokio::test]
async fn each_recovery_code_works_once() {
    let Some((t, sign_in, app)) = fixture("signin_recovery").await else {
        return;
    };
    let mut owner = set_up(&app, &sign_in).await;
    let (_, codes) = second_factor_on(&app, &mut owner, &sign_in).await;
    signed_in(&app, "10.0.0.21", PASSWORD, Some(&codes[0])).await;
    let mut b = Browser::at("10.0.0.22");
    b.open(&app).await;
    assert_eq!(
        b.sign_in(&app, PASSWORD, Some(&codes[0])).await.status,
        StatusCode::UNAUTHORIZED
    );
    let typed = codes[1].replace('-', " ").to_lowercase();
    assert_eq!(
        b.sign_in(&app, PASSWORD, Some(&typed)).await.status,
        StatusCode::OK
    );
    let account = owner.call(&app, "GET", "/api/v1/account", None).await;
    assert_eq!(account.body["recoveryCodes"], 8, "{}", account.body);
    // A new set voids the old one.
    let fresh = owner
        .call(
            &app,
            "POST",
            "/api/v1/account/recovery-codes",
            Some(json!({ "password": PASSWORD })),
        )
        .await;
    assert_eq!(fresh.status, StatusCode::OK, "{}", fresh.body);
    let mut c = Browser::at("10.0.0.23");
    c.open(&app).await;
    assert_eq!(
        c.sign_in(&app, PASSWORD, Some(&codes[2])).await.status,
        StatusCode::UNAUTHORIZED
    );
    let new = fresh.body["recoveryCodes"][0].as_str().unwrap();
    assert_eq!(
        c.sign_in(&app, PASSWORD, Some(new)).await.status,
        StatusCode::OK
    );
    t.drop_db().await;
}

/// Log lines, kept to be read.
#[derive(Clone, Default)]
struct Lines(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Lines {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Lines {
    type Writer = Lines;

    fn make_writer(&'a self) -> Lines {
        self.clone()
    }
}

/// Every log line of this test process, from any thread, at every level.
fn log_lines() -> Lines {
    static LOG: OnceLock<Lines> = OnceLock::new();
    LOG.get_or_init(|| {
        let lines = Lines::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(lines.clone())
            .with_ansi(false)
            .with_max_level(tracing::Level::TRACE)
            .finish();
        if let Err(e) = tracing::subscriber::set_global_default(subscriber) {
            eprintln!("the log capture could not be installed: {e}");
        }
        tracing::callsite::rebuild_interest_cache();
        lines
    })
    .clone()
}

/// Whether `secret` is in `text`. A secret of digits alone (the app's six-digit code) counts only
/// with no digit beside it and no decimal point before it: a number in a log line that holds the
/// same six digits (a time's microseconds, `02.123456Z`) is no leak.
fn holds_secret(text: &str, secret: &str) -> bool {
    if !secret.bytes().all(|b| b.is_ascii_digit()) {
        return text.contains(secret);
    }
    text.match_indices(secret).any(|(at, _)| {
        let before = text[..at].bytes().next_back();
        let after = text[at + secret.len()..].bytes().next();
        !before.is_some_and(|b| b.is_ascii_digit() || b == b'.')
            && !after.is_some_and(|b| b.is_ascii_digit())
    })
}

/// Every step that takes or makes a secret, with the log at its most verbose: no password,
/// code, key, recovery code or token is in any line.
#[tokio::test]
async fn no_password_code_or_secret_reaches_a_log_line() {
    // The six-digit code is looked for as a number of its own.
    assert!(!holds_secret(
        "2026-12-14T21:01:02.123456Z  INFO a line",
        "123456"
    ));
    assert!(!holds_secret("elapsed=1.123456ms id=91234567", "123456"));
    assert!(holds_secret("code=123456 refused", "123456"));
    assert!(holds_secret("[\"123456\"]", "123456"));
    let lines = log_lines();
    let Some((t, sign_in, app)) = fixture("signin_logs").await else {
        return;
    };
    let mut secrets: Vec<String> =
        vec![PASSWORD.into(), NEW_PASSWORD.into(), WRONG_PASSWORD.into()];
    let setup = sign_in.prepare().await.unwrap().unwrap();
    secrets.push(setup.clone());
    secrets.push(setup.replace('-', ""));
    let mut b = Browser::at("127.0.0.1");
    b.open(&app).await;
    let wrong = b
        .call(
            &app,
            "POST",
            "/api/v1/signin/setup",
            Some(json!({ "code": another_code(&setup), "email": EMAIL, "password": PASSWORD })),
        )
        .await;
    assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
    let made = b
        .call(
            &app,
            "POST",
            "/api/v1/signin/setup",
            Some(json!({ "code": setup, "email": EMAIL, "password": PASSWORD })),
        )
        .await;
    assert_eq!(made.status, StatusCode::OK, "{}", made.body);
    let begun = b
        .call(
            &app,
            "POST",
            "/api/v1/account/second-factor",
            Some(json!({ "password": PASSWORD })),
        )
        .await;
    let key_text = begun.body["key"].as_str().unwrap().to_string();
    let key = base32_decode(&key_text);
    secrets.push(key_text);
    let first = code_at(&sign_in, &key, 0);
    secrets.push(first.clone());
    let confirmed = b
        .call(
            &app,
            "POST",
            "/api/v1/account/second-factor/confirm",
            Some(json!({ "code": first })),
        )
        .await;
    let recovery: Vec<String> = confirmed.body["recoveryCodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap().to_string())
        .collect();
    for code in &recovery {
        secrets.push(code.clone());
        secrets.push(code.replace('-', ""));
    }
    let mut c = Browser::at("10.0.0.21");
    c.open(&app).await;
    assert_eq!(
        c.sign_in(&app, WRONG_PASSWORD, Some("123456")).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        c.sign_in(&app, PASSWORD, Some(&recovery[0])).await.status,
        StatusCode::OK
    );
    let changed = c
        .call(
            &app,
            "PUT",
            "/api/v1/account/password",
            Some(json!({ "current": PASSWORD, "password": NEW_PASSWORD })),
        )
        .await;
    assert_eq!(changed.status, StatusCode::OK, "{}", changed.body);
    let reset = sign_in.reset_code().await.unwrap().unwrap();
    secrets.push(reset.clone());
    secrets.push(reset.replace('-', ""));
    let mut d = Browser::at("127.0.0.1");
    d.open(&app).await;
    let a = d
        .call(
            &app,
            "POST",
            "/api/v1/signin/reset",
            Some(json!({ "code": reset, "password": PASSWORD })),
        )
        .await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.body);
    for browser in [&b, &c, &d] {
        secrets.extend(browser.cookies.values().cloned());
    }

    let text = String::from_utf8_lossy(&lines.0.lock().unwrap()).into_owned();
    // The capture works: the refusals were logged, without their secrets.
    assert!(
        text.contains("a sign-in step was refused"),
        "no log was captured"
    );
    for secret in &secrets {
        assert!(secret.len() >= 6, "{secret}");
        assert!(
            !holds_secret(&text, secret),
            "a log line holds a secret: {secret}"
        );
    }
    t.drop_db().await;
}

/// Plain HTTP from a public address never carries a password: the setup and the sign-in are
/// refused. HTTPS (said by a listed proxy), the same host and a private network are not.
#[tokio::test]
async fn plain_http_from_a_public_address_is_refused_for_sign_in() {
    let Some(t) = TestDb::new("signin_http").await else {
        return;
    };
    let journal = Journal::new();
    let sign_in = service(&t, &journal, false, &["192.0.2.10"]);
    let app = routes::router(state(&t.pool, journal).with_sign_in(sign_in.clone()));
    let code = sign_in.prepare().await.unwrap().unwrap();
    let setup = json!({ "code": code, "email": EMAIL, "password": PASSWORD });

    // Plain HTTP from a public address, straight or through the listed proxy.
    for mut b in [
        Browser::at("203.0.113.7"),
        Browser::at("192.0.2.10")
            .with("x-forwarded-for", "203.0.113.7")
            .with("x-forwarded-proto", "http"),
        // A stranger who says HTTPS itself is not believed.
        Browser::at("203.0.113.7").with("x-forwarded-proto", "https"),
    ] {
        b.open(&app).await;
        let a = b
            .call(&app, "POST", "/api/v1/signin/setup", Some(setup.clone()))
            .await;
        assert_eq!(a.status, StatusCode::FORBIDDEN, "{}", a.body);
        assert_eq!(a.body["code"], "singularr.insecure");
    }
    assert_eq!(
        count(&t.pool, "SELECT count(*) FROM owner_account").await,
        0
    );

    // HTTPS through the listed proxy: the cookies are Secure.
    let mut https = Browser::at("192.0.2.10")
        .with("x-forwarded-for", "203.0.113.7")
        .with("x-forwarded-proto", "https");
    https.open(&app).await;
    let a = https
        .call(&app, "POST", "/api/v1/signin/setup", Some(setup))
        .await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.body);
    let cookies: Vec<&str> = a
        .headers
        .get_all("set-cookie")
        .iter()
        .map(|v| v.to_str().unwrap())
        .collect();
    assert!(
        !cookies.is_empty() && cookies.iter().all(|c| c.contains("; Secure")),
        "{cookies:?}"
    );

    // Sign-in: refused over plain HTTP from a public address, taken from the same host and a
    // private network.
    let mut public = Browser::at("203.0.113.8");
    public.open(&app).await;
    let a = public.sign_in(&app, PASSWORD, None).await;
    assert_eq!(a.status, StatusCode::FORBIDDEN, "{}", a.body);
    assert_eq!(public.whoami(&app).await, StatusCode::UNAUTHORIZED);
    for ip in ["127.0.0.1", "10.0.0.21", "172.16.5.20", "::1"] {
        signed_in(&app, ip, PASSWORD, None).await;
    }
    t.drop_db().await;
}

/// The process's one metrics recorder.
fn metrics() -> singularr::front::Metrics {
    static METRICS: OnceLock<singularr::front::Metrics> = OnceLock::new();
    METRICS
        .get_or_init(singularr::front::Metrics::install)
        .clone()
}

/// A web client of three pages, the sign-in page among them.
fn web_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("{name}-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("js")).unwrap();
    for page in ["index.html", "movies.html", "signin.html"] {
        std::fs::write(
            dir.join(page),
            format!("<!doctype html><title>{page}</title>"),
        )
        .unwrap();
    }
    std::fs::write(dir.join("js/core.js"), "// core").unwrap();
    dir
}

/// The router the start serves, over `state` with `sign_in`.
fn served(state: AppState, sign_in: SignIn, web: &std::path::Path) -> Router {
    let metrics = metrics();
    let current = Arc::new(tokio::sync::RwLock::new(singularr::front::Current {
        router: singularr::front::workspace(state, None, &metrics, web.to_path_buf()),
        authority: None,
        replacing: false,
    }));
    let ready: singularr::core::http::ReadyCheck = Arc::new(|| Box::pin(async { Ok(()) }));
    let edge = singularr::core::identity::Edge::new(
        vec!["192.0.2.10".parse().unwrap()],
        Some("edge-token"),
    );
    singularr::front::router_with(current, edge, sign_in, ready, &metrics)
}

async fn key(pool: &PgPool, journal: &Journal, grants: Vec<Grant>) -> String {
    let owner = Caller::Owner {
        email: EMAIL.into(),
    };
    let created = auth::create_key(
        pool,
        journal,
        &owner,
        &NewApiKey {
            name: "test key".into(),
            grants,
        },
        &[],
    )
    .await
    .unwrap();
    format!("Bearer {}", created.secret)
}

/// With an authenticating proxy configured, every request that was answered before is answered
/// the same: the owner the proxy names, a stranger, a key, a page, a write, a cookie that is no
/// session. No setup code is made.
#[tokio::test]
async fn a_proxy_installation_is_answered_as_before() {
    let Some(t) = TestDb::new("signin_proxy").await else {
        return;
    };
    let web = web_dir("signin-proxy-web");
    let journal = Journal::new();
    let now = service(&t, &journal, true, &["192.0.2.10"]);
    assert!(now.prepare().await.unwrap().is_none());
    let before = served(state(&t.pool, journal.clone()), SignIn::disabled(), &web);
    let after = served(
        state(&t.pool, journal.clone()).with_sign_in(now.clone()),
        now.clone(),
        &web,
    );
    let bearer = key(&t.pool, &journal, vec![Grant::whole(Area::All)]).await;
    let owner = || {
        Browser::at("192.0.2.10")
            .with("x-auth-request-email", EMAIL)
            .with("x-edge-token", "edge-token")
    };
    let cases: Vec<(Browser, &str, &str)> = vec![
        (owner(), "GET", "/api/v1/whoami"),
        (owner(), "GET", "/api/v1/titles"),
        (owner(), "GET", "/api/v1/keys"),
        (owner(), "DELETE", "/api/v1/keys/999999"),
        (owner(), "GET", "/movies"),
        (owner(), "GET", "/"),
        (Browser::at("192.0.2.10"), "GET", "/api/v1/whoami"),
        (Browser::at("192.0.2.10"), "GET", "/movies"),
        (
            Browser::at("198.51.100.7")
                .with("x-auth-request-email", EMAIL)
                .with("x-edge-token", "edge-token"),
            "GET",
            "/api/v1/whoami",
        ),
        (Browser::at("198.51.100.7"), "GET", "/"),
        (Browser::at("198.51.100.7"), "GET", "/js/core.js"),
        (
            Browser::at("198.51.100.7").with("authorization", &bearer),
            "GET",
            "/api/v1/whoami",
        ),
        (
            Browser::at("198.51.100.7").with("authorization", &bearer),
            "GET",
            "/api/v1/account",
        ),
        (
            Browser::at("198.51.100.7").with("cookie", "singularr_session=0123456789abcdef"),
            "GET",
            "/api/v1/whoami",
        ),
    ];
    for (browser, method, path) in cases {
        let (mut one, mut two) = (browser.clone(), browser);
        let was = one.send(&before, method, path, None, false).await;
        let is = two.send(&after, method, path, None, false).await;
        assert_eq!(is.status, was.status, "{method} {path}: {}", is.body);
        assert_eq!(is.body, was.body, "{method} {path}");
        assert_eq!(
            is.headers.get("location"),
            was.headers.get("location"),
            "{method} {path}"
        );
    }
    // The sign-in page says the proxy signs the owner in.
    let mut b = Browser::at("192.0.2.10");
    let overview = b.open(&after).await;
    assert_eq!(overview["proxy"], true);
    assert_eq!(overview["setup"], false);
    t.drop_db().await;
}

/// Where the owner signs in with a password, a page without a session moves to `/signin` and
/// comes back; the API answers 401 instead; the files a page loads and the sign-in page load
/// for anyone. A key stays a key beside a session, and reaches neither the account nor the
/// sessions.
#[tokio::test]
async fn pages_ask_for_the_sign_in_and_a_key_stays_a_key() {
    let Some(t) = TestDb::new("signin_pages").await else {
        return;
    };
    let web = web_dir("signin-pages-web");
    let journal = Journal::new();
    let sign_in = service(&t, &journal, false, &["192.0.2.10"]);
    let app = served(
        state(&t.pool, journal.clone()).with_sign_in(sign_in.clone()),
        sign_in.clone(),
        &web,
    );
    let mut anyone = Browser::at("10.0.0.21");
    for (path, to) in [
        ("/", "/signin"),
        ("/movies?tab=a", "/signin?next=/movies%3Ftab%3Da"),
    ] {
        let a = anyone.send(&app, "GET", path, None, false).await;
        assert_eq!(a.status, StatusCode::SEE_OTHER, "{path}");
        assert_eq!(a.headers["location"], to);
    }
    for path in ["/signin", "/js/core.js"] {
        let a = anyone.send(&app, "GET", path, None, false).await;
        assert_eq!(a.status, StatusCode::OK, "{path}");
    }
    assert_eq!(anyone.whoami(&app).await, StatusCode::UNAUTHORIZED);

    let mut owner = set_up(&app, &sign_in).await;
    let page = owner.send(&app, "GET", "/movies", None, false).await;
    assert_eq!(page.status, StatusCode::OK);
    let as_owner = owner.call(&app, "GET", "/api/v1/whoami", None).await;
    assert_eq!(as_owner.status, StatusCode::OK);

    // A key beside the session is judged as the key.
    let bearer = key(&t.pool, &journal, vec![Grant::whole(Area::All)]).await;
    let mut both = owner.clone().with("authorization", &bearer);
    let as_key = both.call(&app, "GET", "/api/v1/whoami", None).await;
    assert_eq!(as_key.status, StatusCode::OK);
    assert_ne!(as_key.body, as_owner.body);
    for (method, path) in [
        ("GET", "/api/v1/account"),
        ("GET", "/api/v1/account/sessions"),
        ("POST", "/api/v1/signout"),
    ] {
        let mut k = Browser::at("10.0.0.22").with("authorization", &bearer);
        let a = k.send(&app, method, path, None, false).await;
        assert_eq!(
            a.status,
            StatusCode::FORBIDDEN,
            "{method} {path}: {}",
            a.body
        );
    }
    assert_eq!(owner.whoami(&app).await, StatusCode::OK);
    t.drop_db().await;
}

/// A write of a password session carries the session's CSRF token, and the steps before a
/// session carry the CSRF cookie's value from the workspace itself; else 403 before anything
/// is done (`singularr.cross_origin` from another site, as for every write).
#[tokio::test]
async fn a_write_without_the_csrf_token_is_refused() {
    let Some((t, sign_in, app)) = fixture("signin_csrf").await else {
        return;
    };
    let code = sign_in.prepare().await.unwrap().unwrap();
    let setup = json!({ "code": code, "email": EMAIL, "password": PASSWORD });
    // Before a session: no cookie, no header, a header that is not the cookie, another site.
    let mut bare = Browser::at("127.0.0.1");
    let a = bare
        .call(&app, "POST", "/api/v1/signin/setup", Some(setup.clone()))
        .await;
    assert_eq!(a.status, StatusCode::FORBIDDEN, "{}", a.body);
    assert_eq!(a.body["code"], "singularr.csrf");
    let mut b = Browser::at("127.0.0.1");
    b.open(&app).await;
    for (csrf, extra, refusal) in [
        (false, None, "singularr.csrf"),
        (
            false,
            Some(("x-csrf-token", "0".repeat(64))),
            "singularr.csrf",
        ),
        (
            true,
            Some(("sec-fetch-site", "cross-site".to_string())),
            "singularr.cross_origin",
        ),
    ] {
        let mut b = b.clone();
        if let Some((name, value)) = extra {
            b = b.with(name, &value);
        }
        let a = b
            .send(
                &app,
                "POST",
                "/api/v1/signin/setup",
                Some(setup.clone()),
                csrf,
            )
            .await;
        assert_eq!(a.status, StatusCode::FORBIDDEN, "{}", a.body);
        assert_eq!(a.body["code"], refusal);
    }
    assert_eq!(
        count(&t.pool, "SELECT count(*) FROM owner_account").await,
        0
    );
    let a = b
        .call(&app, "POST", "/api/v1/signin/setup", Some(setup))
        .await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.body);

    // Signed in: a write without the session's token, or with another, is refused.
    let change = json!({ "current": PASSWORD, "password": NEW_PASSWORD });
    for (method, path, body) in [
        ("PUT", "/api/v1/account/password", Some(change.clone())),
        ("DELETE", "/api/v1/keys/1", None),
        ("POST", "/api/v1/signout", None),
    ] {
        let a = b
            .clone()
            .send(&app, method, path, body.clone(), false)
            .await;
        assert_eq!(
            a.status,
            StatusCode::FORBIDDEN,
            "{method} {path}: {}",
            a.body
        );
        assert_eq!(a.body["code"], "singularr.csrf");
        let a = b
            .clone()
            .with("x-csrf-token", &"0".repeat(64))
            .send(&app, method, path, body, false)
            .await;
        assert_eq!(a.body["code"], "singularr.csrf", "{method} {path}");
    }
    assert_eq!(b.whoami(&app).await, StatusCode::OK);
    // With the token the same write goes through.
    let a = b
        .call(&app, "PUT", "/api/v1/account/password", Some(change))
        .await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.body);
    t.drop_db().await;
}

/// A hash keeps its permit until it ends, also when the request that asked for it is gone:
/// sign-ins whose clients hang up while their hashes run never run more than two hashes at
/// once, and each was counted, its client and the account, before its hash.
#[tokio::test]
async fn sign_ins_dropped_mid_hash_stay_within_the_cap_and_are_counted() {
    let Some((t, sign_in, app)) = fixture("signin_dropped").await else {
        return;
    };
    set_up(&app, &sign_in).await;
    let _release = Release(sign_in.clone());
    let client = |i: usize| -> IpAddr { format!("10.0.3.{}", 10 + i).parse().unwrap() };
    let attempt = |i: usize| {
        let sign_in = sign_in.clone();
        let ip = client(i);
        tokio::spawn(async move {
            let headers = HeaderMap::new();
            let source = sign_in.source(Some(ip), &headers);
            let _ = sign_in
                .sign_in(&source, &headers, EMAIL, WRONG_PASSWORD, None)
                .await;
        })
    };
    // Every hash from here waits at its start. Five sign-ins: two hash, three wait for a permit.
    sign_in.hold_hashes(usize::MAX);
    let first: Vec<_> = (0..5).map(attempt).collect();
    until("two hashes held", || sign_in.hashes_held() == 2).await;
    // Their clients hang up: the requests are dropped while two hashes run.
    for task in &first {
        task.abort();
    }
    for task in first {
        let _ = task.await;
    }
    // Five more. The two hashes still run, so none of these may start one.
    let second: Vec<_> = (5..10).map(attempt).collect();
    until("the five more let in", || {
        (5..10).all(|i| sign_in.failures(&Who::address(client(i))) == 1)
    })
    .await;
    // Time enough for a hash to start on a permit a dropped request let go.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert_eq!(
        sign_in.hashes_running(),
        (2, 2),
        "hashes running, and the most at once"
    );
    for task in &second {
        task.abort();
    }
    for task in second {
        let _ = task.await;
    }
    sign_in.release_hashes();
    until("the held hashes ended", || sign_in.hashes_running().0 == 0).await;
    assert_eq!(sign_in.hashes_running().1, 2, "the most hashes at once");
    // Each was counted before its hash: its client once, the account ten times.
    for i in 0..10 {
        assert_eq!(sign_in.failures(&Who::address(client(i))), 1, "client {i}");
    }
    assert_eq!(sign_in.failures(&Who::Account), 10);
    t.drop_db().await;
}

/// Sign-ins sent at once are let in one by one: against an account at its limit, one is let in
/// and the others are told to wait, and the owner's known device still signs in.
#[tokio::test]
async fn sign_ins_at_once_pass_the_throttle_one_at_a_time() {
    let Some((t, sign_in, app)) = fixture("signin_at_once").await else {
        return;
    };
    let owner = set_up(&app, &sign_in).await;
    strangers_fail(&app, "10.0.4").await;
    // The wait after the tenth failure has passed: the account is at its limit.
    sign_in.set_now(Some(t0() + Duration::seconds(1)));
    let mut eight = Vec::new();
    for i in 0..8 {
        let mut b = Browser::at(&format!("10.0.5.{}", 10 + i));
        b.open(&app).await;
        eight.push(b);
    }
    let answers = futures::future::join_all(
        eight
            .iter_mut()
            .map(|b| b.sign_in(&app, WRONG_PASSWORD, None)),
    )
    .await;
    let statuses: Vec<StatusCode> = answers.iter().map(|a| a.status).collect();
    let let_in = statuses
        .iter()
        .filter(|s| **s == StatusCode::UNAUTHORIZED)
        .count();
    let told_to_wait = answers
        .iter()
        .filter(|a| {
            a.status == StatusCode::TOO_MANY_REQUESTS && a.headers.contains_key("retry-after")
        })
        .count();
    assert_eq!((let_in, told_to_wait), (1, 7), "{statuses:?}");
    assert_eq!(sign_in.failures(&Who::Account), 11);
    // The owner's known device is not held by the account's count.
    let mut device = Browser::at("10.0.5.30");
    device.cookies.insert(
        signin::DEVICE_COOKIE.to_string(),
        owner.cookies[signin::DEVICE_COOKIE].clone(),
    );
    device.open(&app).await;
    assert_eq!(
        device.sign_in(&app, PASSWORD, None).await.status,
        StatusCode::OK
    );
    t.drop_db().await;
}

/// A sign-in or a password change still in flight when a reset commits, or when its session is
/// ended, is refused: the sign-in checked the password the reset replaced, and the change comes
/// from a session that no longer is.
#[tokio::test]
async fn a_sign_in_or_a_change_in_flight_across_a_reset_is_refused() {
    let Some((t, sign_in, app)) = fixture("signin_in_flight").await else {
        return;
    };
    set_up(&app, &sign_in).await;
    let _release = Release(sign_in.clone());

    // A sign-in with the password, held in its hash while a reset commits.
    sign_in.hold_hashes(1);
    let late = {
        let (app, mut b) = (app.clone(), Browser::at("10.0.0.21"));
        tokio::spawn(async move {
            b.open(&app).await;
            let status = b.sign_in(&app, PASSWORD, None).await.status;
            (status, b)
        })
    };
    until("the sign-in's hash held", || sign_in.hashes_held() == 1).await;
    reset_to(&app, &sign_in, NEW_PASSWORD).await;
    sign_in.release_hashes();
    let (status, mut late) = late.await.unwrap();
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "a sign-in after the reset"
    );
    assert_eq!(late.whoami(&app).await, StatusCode::UNAUTHORIZED);

    // A change of the password, held in its check while a reset ends its session.
    let changer = signed_in(&app, "10.0.0.22", NEW_PASSWORD, None).await;
    let change = |mut b: Browser, current: &'static str, new: &'static str| {
        let app = app.clone();
        tokio::spawn(async move {
            b.call(
                &app,
                "PUT",
                "/api/v1/account/password",
                Some(json!({ "current": current, "password": new })),
            )
            .await
            .status
        })
    };
    sign_in.hold_hashes(1);
    let pending = change(changer, NEW_PASSWORD, THIRD_PASSWORD);
    until("the change's check held", || sign_in.hashes_held() == 1).await;
    let mut owner = reset_to(&app, &sign_in, FOURTH_PASSWORD).await;
    sign_in.release_hashes();
    assert_eq!(pending.await.unwrap(), StatusCode::UNAUTHORIZED);
    assert_eq!(owner.whoami(&app).await, StatusCode::OK);

    // A change held in its check while the owner ends its session from another browser: the
    // password stays as it is.
    let changer = signed_in(&app, "10.0.0.23", FOURTH_PASSWORD, None).await;
    let list = owner
        .call(&app, "GET", "/api/v1/account/sessions", None)
        .await;
    let id = list
        .body
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["address"] == "10.0.0.23")
        .unwrap()["id"]
        .as_i64()
        .unwrap();
    sign_in.hold_hashes(1);
    let pending = change(changer, FOURTH_PASSWORD, FIFTH_PASSWORD);
    until("the change's check held", || sign_in.hashes_held() == 1).await;
    let ended = owner
        .call(
            &app,
            "DELETE",
            &format!("/api/v1/account/sessions/{id}"),
            None,
        )
        .await;
    assert_eq!(ended.status, StatusCode::OK, "{}", ended.body);
    sign_in.release_hashes();
    assert_eq!(pending.await.unwrap(), StatusCode::UNAUTHORIZED);

    // The last reset's password stands; neither change took.
    let mut d = Browser::at("10.0.0.24");
    d.open(&app).await;
    for refused in [PASSWORD, NEW_PASSWORD, THIRD_PASSWORD, FIFTH_PASSWORD] {
        assert_eq!(
            d.sign_in(&app, refused, None).await.status,
            StatusCode::UNAUTHORIZED,
            "{refused}"
        );
    }
    assert_eq!(
        d.sign_in(&app, FOURTH_PASSWORD, None).await.status,
        StatusCode::OK
    );
    t.drop_db().await;
}

/// Strangers who keep the account's count at its limit hold neither the setup nor the reset:
/// each takes a one-time code from the console and waits on the client's count alone, so the
/// owner gets in from a new browser.
#[tokio::test]
async fn the_setup_and_the_reset_wait_on_the_client_alone() {
    let Some((t, sign_in, app)) = fixture("signin_codes_alone").await else {
        return;
    };
    let code = sign_in.prepare().await.unwrap().expect("a setup code");
    strangers_fail(&app, "10.0.6").await;
    let at_limit = |ip: &'static str| {
        let app = app.clone();
        async move {
            let mut b = Browser::at(ip);
            b.open(&app).await;
            let a = b.sign_in(&app, PASSWORD, None).await;
            assert_eq!(a.status, StatusCode::TOO_MANY_REQUESTS, "{}", a.body);
        }
    };
    at_limit("10.0.7.10").await;

    // The setup from a new browser.
    let mut first = Browser::at("10.0.7.11");
    first.open(&app).await;
    let a = first
        .call(
            &app,
            "POST",
            "/api/v1/signin/setup",
            Some(json!({ "code": code, "email": EMAIL, "password": PASSWORD })),
        )
        .await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.body);

    // Still at its limit: the reset from another new browser.
    at_limit("10.0.7.12").await;
    let code = sign_in.reset_code().await.unwrap().expect("a reset code");
    let mut other = Browser::at("10.0.7.13");
    other.open(&app).await;
    let a = other
        .call(
            &app,
            "POST",
            "/api/v1/signin/reset",
            Some(json!({ "code": code, "password": NEW_PASSWORD })),
        )
        .await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.body);
    assert_eq!(other.whoami(&app).await, StatusCode::OK);
    t.drop_db().await;
}

/// The sign-in's events are the owner's: a key's list of events and its journal hold none of
/// them, and the owner's hold them.
#[tokio::test]
async fn a_key_reads_none_of_the_sign_in_events() {
    let Some((t, sign_in, app)) = fixture("signin_events").await else {
        return;
    };
    let mut owner = set_up(&app, &sign_in).await;
    let mut other = signed_in(&app, "10.0.0.21", PASSWORD, None).await;
    let out = other.call(&app, "POST", "/api/v1/signout", None).await;
    assert_eq!(out.status, StatusCode::OK, "{}", out.body);
    sign_in.reset_code().await.unwrap().expect("a reset code");
    // An event that is not the sign-in's, which a key reads.
    let journal = Journal::new();
    let mut tx = journal.begin(&t.pool).await.unwrap();
    tx.append_one(singularr::core::journal::event(
        "test_marker",
        "setting",
        "test",
        "config",
        json!({}),
    ))
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let bearer = key(&t.pool, &journal, vec![Grant::whole(Area::All)]).await;

    let listed = |page: &Value| -> Vec<(String, String)> {
        page["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| {
                (
                    e["kind"].as_str().unwrap().to_string(),
                    e["subject_type"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    };
    let journaled = |page: &Value| -> Vec<String> {
        page["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["code"].as_str().unwrap().to_string())
            .collect()
    };
    let sign_in_kinds = [
        "owner_setup_code_made",
        "owner_account_created",
        "owner_signed_in",
        "owner_signed_out",
        "owner_reset_code_made",
    ];

    let mut as_key = Browser::at("10.0.0.30").with("authorization", &bearer);
    let events = as_key
        .send(&app, "GET", "/api/v1/events?per_page=200", None, false)
        .await;
    assert_eq!(events.status, StatusCode::OK, "{}", events.body);
    let seen = listed(&events.body);
    assert!(seen.iter().any(|(k, _)| k == "test_marker"), "{seen:?}");
    assert!(
        seen.iter()
            .all(|(k, s)| !k.starts_with("owner_") && s != "owner_account" && s != "owner_session"),
        "{seen:?}"
    );
    let page = as_key
        .send(&app, "GET", "/api/v1/journal?limit=200", None, false)
        .await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    let seen = journaled(&page.body);
    assert!(seen.iter().any(|k| k == "test_marker"), "{seen:?}");
    assert!(seen.iter().all(|k| !k.starts_with("owner_")), "{seen:?}");

    // The owner's hold every one of them.
    let events = owner
        .call(&app, "GET", "/api/v1/events?per_page=200", None)
        .await;
    let seen = listed(&events.body);
    for kind in sign_in_kinds {
        assert!(seen.iter().any(|(k, _)| k == kind), "{kind}: {seen:?}");
    }
    let page = owner
        .call(&app, "GET", "/api/v1/journal?limit=200", None)
        .await;
    let seen = journaled(&page.body);
    for kind in sign_in_kinds {
        assert!(seen.iter().any(|k| k == kind), "{kind}: {seen:?}");
    }

    let filter = "/api/v1/journal?kind=signin.started,signin.ended,signin.reset-code";
    let hidden = as_key.send(&app, "GET", filter, None, false).await;
    assert_eq!(hidden.status, StatusCode::OK);
    assert!(journaled(&hidden.body).is_empty());
    assert!(hidden.body["next"].is_null());
    let shown = owner.call(&app, "GET", filter, None).await;
    assert_eq!(shown.status, StatusCode::OK);
    let seen = journaled(&shown.body);
    assert!(seen.iter().any(|k| k == "owner_signed_in"));
    assert!(seen.iter().any(|k| k == "owner_signed_out"));
    assert!(seen.iter().any(|k| k == "owner_reset_code_made"));
    assert!(shown.body["events"].as_array().unwrap().iter().all(|e| {
        e["kind"].as_str().unwrap().starts_with("signin.")
            && e["subject"]["type"] == "signin"
            && e["body"].get("code").is_none()
    }));

    // A filtered cursor continues with the next older match. It changes no permissions.
    let first = owner
        .call(&app, "GET", &format!("{filter}&limit=1"), None)
        .await;
    assert_eq!(first.status, StatusCode::OK);
    assert_eq!(first.body["events"].as_array().unwrap().len(), 1);
    let cursor = first.body["next"].as_str().unwrap();
    assert_eq!(cursor, shown.body["events"][0]["id"].as_str().unwrap());
    let older = format!("{filter}&before={cursor}");
    let rest = owner.call(&app, "GET", &older, None).await;
    assert_eq!(rest.status, StatusCode::OK);
    assert_eq!(
        rest.body["events"].as_array().unwrap()[..],
        shown.body["events"].as_array().unwrap()[1..]
    );
    assert!(rest.body["next"].is_null());
    let hidden = as_key.send(&app, "GET", &older, None, false).await;
    assert_eq!(hidden.status, StatusCode::OK);
    assert!(journaled(&hidden.body).is_empty());
    assert!(hidden.body["next"].is_null());
    t.drop_db().await;
}

/// `singularrd setup-code` and `reset-password` make a code only where the sign-in's tables are:
/// on a database without them they refuse in plain words and migrate nothing (the server's
/// start does). Each code made is a line in the journal, and no line holds the code.
#[tokio::test]
async fn the_command_line_codes_need_the_tables_and_leave_a_journal_line() {
    let Some(t) = TestDb::bare("signin_cli").await else {
        return;
    };
    let env = env();
    let config = Config::from(&env).unwrap();
    let edge = Edge::new(Vec::new(), None);
    let code_of =
        |reset: bool| singularr::front::owner_code(t.pool.clone(), &config.bootstrap, &edge, reset);
    for reset in [false, true] {
        let refused = code_of(reset).await.expect_err("a code without the tables");
        assert!(
            refused.contains("migration 0077 is not applied"),
            "{refused}"
        );
    }
    let migrated: bool =
        sqlx::query_scalar("SELECT to_regclass('public._sqlx_migrations') IS NOT NULL")
            .fetch_one(&t.pool)
            .await
            .unwrap();
    assert!(!migrated, "the command migrated the database");

    // Once the start has applied the migrations: a setup code that makes the account.
    db::migrate(&t.pool).await.expect("the migrations apply");
    let setup = printed_code(&code_of(false).await.unwrap(), "Setup code: ");
    let journal = Journal::new();
    let sign_in = service(&t, &journal, false, &[]);
    let app = routes::router(state(&t.pool, journal).with_sign_in(sign_in.clone()));
    let mut b = Browser::at("127.0.0.1");
    b.open(&app).await;
    let a = b
        .call(
            &app,
            "POST",
            "/api/v1/signin/setup",
            Some(json!({ "code": setup, "email": EMAIL, "password": PASSWORD })),
        )
        .await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.body);
    let reset = printed_code(&code_of(true).await.unwrap(), "Reset code: ");

    let lines: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT kind, actor, body::text FROM events
         WHERE kind IN ('owner_setup_code_made', 'owner_reset_code_made') ORDER BY id",
    )
    .fetch_all(&t.pool)
    .await
    .unwrap();
    let made: Vec<(&str, &str)> = lines
        .iter()
        .map(|(kind, actor, _)| (kind.as_str(), actor.as_str()))
        .collect();
    assert_eq!(
        made,
        [
            ("owner_setup_code_made", "console"),
            ("owner_reset_code_made", "console")
        ]
    );
    assert!(lines[0].2.contains("setup-code"), "{}", lines[0].2);
    assert!(lines[1].2.contains("reset-password"), "{}", lines[1].2);
    let journal_text: String = sqlx::query_scalar(
        "SELECT string_agg(kind || ' ' || subject_id || ' ' || actor || ' ' || body::text, ' ')
         FROM events",
    )
    .fetch_one(&t.pool)
    .await
    .unwrap();
    for code in [&setup, &reset] {
        for form in [code.clone(), code.replace('-', "")] {
            assert!(!journal_text.contains(&form), "the journal holds a code");
        }
    }
    t.drop_db().await;
}

// The hardening before 0.3.0 (#285) ------------------------------------------------------------

/// The owner account's row as text, every column in it: bytes as PostgreSQL's hex.
async fn account_text(pool: &PgPool) -> String {
    sqlx::query_scalar("SELECT to_jsonb(a)::text FROM owner_account a")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Bytes in lower-case hex, as PostgreSQL writes them.
fn hex_of(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The last migration before the second factor's key was stored sealed (0096).
const BEFORE_SEALED: i64 = 95;

/// The second factor's key is stored sealed with the connection key, while it is set up and once
/// it is on: no column of the account holds the key the app was given, and the app's codes sign
/// in as before.
#[tokio::test]
async fn the_second_factor_s_key_is_stored_sealed_and_still_works() {
    let Some((t, sign_in, app)) = fixture("signin_sealed").await else {
        return;
    };
    let mut owner = set_up(&app, &sign_in).await;
    let a = owner
        .call(
            &app,
            "POST",
            "/api/v1/account/second-factor",
            Some(json!({ "password": PASSWORD })),
        )
        .await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.body);
    let key = base32_decode(a.body["key"].as_str().unwrap());
    assert_eq!(key.len(), totp::KEY_LEN);
    assert!(
        !account_text(&t.pool).await.contains(&hex_of(&key)),
        "the key being set up is stored as it is"
    );
    let a = owner
        .call(
            &app,
            "POST",
            "/api/v1/account/second-factor/confirm",
            Some(json!({ "code": code_at(&sign_in, &key, 0) })),
        )
        .await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.body);
    assert!(
        !account_text(&t.pool).await.contains(&hex_of(&key)),
        "the key is stored as it is"
    );
    // The app's next code signs in; without it, or with another, nobody does.
    sign_in.set_now(Some(t0() + Duration::seconds(60)));
    let code = code_at(&sign_in, &key, 0);
    let mut b = Browser::at("10.0.0.21");
    b.open(&app).await;
    assert_eq!(
        b.sign_in(&app, PASSWORD, None).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        b.sign_in(&app, PASSWORD, Some(&another_code(&code)))
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        b.sign_in(&app, PASSWORD, Some(&code)).await.status,
        StatusCode::OK
    );
    t.drop_db().await;
}

/// A key the version before stored as it is is sealed at the start, once, and the app's codes
/// sign in as before.
#[tokio::test]
async fn a_key_stored_before_is_sealed_at_the_start_and_still_works() {
    let Some(t) = TestDb::bare("signin_before").await else {
        return;
    };
    // A database of the version before: the account, its key stored as it is.
    db::MIGRATOR
        .run_to(BEFORE_SEALED, &t.pool)
        .await
        .expect("the migrations before apply");
    let key = signin::codes::random_bytes(totp::KEY_LEN);
    let hash = Hashing::FOR_TESTS.hash(PASSWORD).unwrap();
    sqlx::query(
        "INSERT INTO owner_account (id, email, password_hash, password_changed_at, totp_key,
                                    created_at)
         VALUES (1, $1, $2, $3, $4, $3)",
    )
    .bind(EMAIL)
    .bind(&hash)
    .bind(t0())
    .bind(&key)
    .execute(&t.pool)
    .await
    .unwrap();
    // The start of this version: its migrations, then the sign-in's own preparation.
    db::migrate(&t.pool).await.expect("the migrations apply");
    let journal = Journal::new();
    let sign_in = service(&t, &journal, false, &[]);
    assert!(sign_in.prepare().await.unwrap().is_none(), "a setup code");
    let stored = account_text(&t.pool).await;
    assert!(
        !stored.contains(&hex_of(&key)),
        "the key is still stored as it is"
    );
    // Once: the next start leaves the row as it is.
    assert!(sign_in.prepare().await.unwrap().is_none());
    assert_eq!(account_text(&t.pool).await, stored);
    let app = routes::router(state(&t.pool, journal).with_sign_in(sign_in.clone()));
    let mut b = Browser::at("10.0.0.21");
    b.open(&app).await;
    assert_eq!(
        b.sign_in(&app, PASSWORD, None).await.status,
        StatusCode::UNAUTHORIZED
    );
    let code = code_at(&sign_in, &key, 0);
    assert_eq!(
        b.sign_in(&app, PASSWORD, Some(&code)).await.status,
        StatusCode::OK
    );
    t.drop_db().await;
}

/// Every step that takes a password follows the sign-in's rule: a session's password change and
/// its second factor's steps over plain HTTP from a public address, straight or through the
/// listed proxy, are refused as the sign-in is (403 `singularr.insecure`), before the password
/// is checked, and change and count nothing. From the same host they are taken.
#[tokio::test]
async fn a_session_s_password_steps_over_plain_http_from_a_public_address_are_refused() {
    let Some(t) = TestDb::new("signin_steps_http").await else {
        return;
    };
    let journal = Journal::new();
    let sign_in = service(&t, &journal, false, &["192.0.2.10"]);
    let app = routes::router(state(&t.pool, journal).with_sign_in(sign_in.clone()));
    let mut owner = set_up(&app, &sign_in).await;
    // A key being set up, from the same host: its confirmation is a step too.
    let a = owner
        .call(
            &app,
            "POST",
            "/api/v1/account/second-factor",
            Some(json!({ "password": PASSWORD })),
        )
        .await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.body);
    let key = base32_decode(a.body["key"].as_str().unwrap());
    let before = account_text(&t.pool).await;
    let at = |ip: &str| SocketAddr::new(ip.parse::<IpAddr>().unwrap(), 50_000);
    let public = [
        Browser {
            peer: at("203.0.113.7"),
            ..owner.clone()
        },
        Browser {
            peer: at("192.0.2.10"),
            ..owner.clone()
        }
        .with("x-forwarded-for", "203.0.113.7")
        .with("x-forwarded-proto", "http"),
    ];
    let steps = [
        (
            "PUT",
            "/api/v1/account/password",
            json!({ "current": PASSWORD, "password": NEW_PASSWORD }),
        ),
        (
            "POST",
            "/api/v1/account/second-factor/confirm",
            json!({ "code": code_at(&sign_in, &key, 0) }),
        ),
        (
            "POST",
            "/api/v1/account/second-factor",
            json!({ "password": PASSWORD }),
        ),
        (
            "POST",
            "/api/v1/account/recovery-codes",
            json!({ "password": PASSWORD }),
        ),
        (
            "DELETE",
            "/api/v1/account/second-factor",
            json!({ "password": PASSWORD }),
        ),
    ];
    for mut b in public {
        for (method, path, body) in &steps {
            let a = b.call(&app, method, path, Some(body.clone())).await;
            assert_eq!(
                a.status,
                StatusCode::FORBIDDEN,
                "{method} {path}: {}",
                a.body
            );
            assert_eq!(a.body["code"], "singularr.insecure", "{method} {path}");
        }
        assert_eq!(b.whoami(&app).await, StatusCode::OK);
    }
    assert_eq!(
        account_text(&t.pool).await,
        before,
        "a step changed the account"
    );
    assert_eq!(sign_in.failures(&Who::Account), 0);
    // From the same host: the second factor on, then the password changed.
    let a = owner
        .call(
            &app,
            "POST",
            "/api/v1/account/second-factor/confirm",
            Some(json!({ "code": code_at(&sign_in, &key, 0) })),
        )
        .await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.body);
    let a = owner
        .call(
            &app,
            "PUT",
            "/api/v1/account/password",
            Some(json!({ "current": PASSWORD, "password": NEW_PASSWORD })),
        )
        .await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.body);
    t.drop_db().await;
}

/// The sign-in page's read says nothing of the second factor: it is the same before and after
/// the owner turns it on, and so is the answer to a wrong password.
#[tokio::test]
async fn the_sign_in_read_is_the_same_with_and_without_the_second_factor() {
    let Some((t, sign_in, app)) = fixture("signin_private").await else {
        return;
    };
    let mut owner = set_up(&app, &sign_in).await;
    let mut first = Browser::at("10.0.0.21");
    let before = first.open(&app).await;
    let wrong_before = first.sign_in(&app, WRONG_PASSWORD, None).await;
    second_factor_on(&app, &mut owner, &sign_in).await;
    let mut second = Browser::at("10.0.0.22");
    let after = second.open(&app).await;
    assert_eq!(before, after);
    let wrong_after = second.sign_in(&app, WRONG_PASSWORD, None).await;
    assert_eq!(wrong_before.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        (wrong_before.status, wrong_before.body),
        (wrong_after.status, wrong_after.body)
    );
    t.drop_db().await;
}

/// A listed proxy that names no client (no `X-Forwarded-For`) is not taken for the client: the
/// sign-in's steps through it are refused with the reason, before any password or code is read,
/// and no attempt is counted against its address or the account. With the header it places the
/// client as before.
#[tokio::test]
async fn a_listed_proxy_that_names_no_client_is_refused_and_counts_nothing() {
    let Some(t) = TestDb::new("signin_no_client").await else {
        return;
    };
    let journal = Journal::new();
    let sign_in = service(&t, &journal, false, &["192.0.2.10"]);
    let app = routes::router(state(&t.pool, journal).with_sign_in(sign_in.clone()));
    set_up(&app, &sign_in).await;
    let mut b = Browser::at("192.0.2.10").with("x-forwarded-proto", "https");
    b.open(&app).await;
    for password in [PASSWORD, WRONG_PASSWORD, WRONG_PASSWORD, WRONG_PASSWORD] {
        let a = b.sign_in(&app, password, None).await;
        assert_eq!(a.status, StatusCode::FORBIDDEN, "{}", a.body);
        assert_eq!(a.body["code"], "singularr.insecure");
        let detail = a.body["detail"].as_str().unwrap_or_default();
        assert!(detail.contains("X-Forwarded-For"), "{detail}");
    }
    let a = b
        .call(
            &app,
            "POST",
            "/api/v1/signin/reset",
            Some(json!({ "code": "AAAA-BBBB-CCCC-DDDD", "password": NEW_PASSWORD })),
        )
        .await;
    assert_eq!(a.status, StatusCode::FORBIDDEN, "{}", a.body);
    assert_eq!(b.whoami(&app).await, StatusCode::UNAUTHORIZED);
    let proxy: IpAddr = "192.0.2.10".parse().unwrap();
    assert_eq!(sign_in.failures(&Who::address(proxy)), 0);
    assert_eq!(sign_in.failures(&Who::Account), 0);
    // The same proxy naming the client: placed, and in.
    let mut c = Browser::at("192.0.2.10")
        .with("x-forwarded-for", "203.0.113.7")
        .with("x-forwarded-proto", "https");
    c.open(&app).await;
    assert_eq!(c.sign_in(&app, PASSWORD, None).await.status, StatusCode::OK);
    t.drop_db().await;
}

/// When the authenticator key does not open with the connection key in force (another key is
/// set), a code from the app is refused with the reason, nothing signs in without a code, and a
/// recovery code still signs in.
#[tokio::test]
async fn a_key_that_does_not_open_refuses_the_app_s_code_and_a_recovery_code_still_works() {
    let Some((t, sign_in, app)) = fixture("signin_key_closed").await else {
        return;
    };
    let mut owner = set_up(&app, &sign_in).await;
    let (key, recovery) = second_factor_on(&app, &mut owner, &sign_in).await;
    // The same database under another connection key.
    let journal = Journal::new();
    let other = service_keyed(&t, &journal, false, &[], &"a7".repeat(32));
    other.set_now(Some(t0() + Duration::seconds(60)));
    let app = routes::router(state(&t.pool, journal).with_sign_in(other.clone()));
    let mut b = Browser::at("10.0.0.21");
    b.open(&app).await;
    let a = b
        .sign_in(&app, PASSWORD, Some(&code_at(&other, &key, 0)))
        .await;
    assert_eq!(a.status, StatusCode::SERVICE_UNAVAILABLE, "{}", a.body);
    assert_eq!(a.body["code"], "singularr.unavailable");
    let detail = a.body["detail"].as_str().unwrap_or_default();
    assert!(detail.contains("recovery code"), "{detail}");
    assert_eq!(b.whoami(&app).await, StatusCode::UNAUTHORIZED);
    assert_eq!(
        b.sign_in(&app, PASSWORD, None).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(b.whoami(&app).await, StatusCode::UNAUTHORIZED);
    assert_eq!(
        b.sign_in(&app, PASSWORD, Some(&recovery[0])).await.status,
        StatusCode::OK
    );
    assert_eq!(b.whoami(&app).await, StatusCode::OK);
    t.drop_db().await;
}
