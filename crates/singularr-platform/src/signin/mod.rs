//! Built-in sign-in for the owner (#67; `.agent/topics/owner-sign-in.md`): the account made
//! with the setup code the start prints, sign-in with its email address and password (and a
//! code when the second factor is on), server-side sessions with an idle and a fixed limit,
//! CSRF tokens for every write, the throttle, the second factor and its recovery codes, and the
//! reset with a code from the command line.
//!
//! A session does not record how the owner proved who they are: [`SignIn::start`] is the one
//! way a session begins, and a later sign-in (OIDC, #229) can end in it too.
//!
//! Nothing here writes a password, a code, a token or the authenticator key to the log, the
//! journal or an answer, but the one answer that shows a new code or key once. The
//! authenticator key is stored sealed with the connection key ([`KEY_CONTEXT`]), as the other
//! sealed values are.

pub mod codes;
pub mod network;
pub mod password;
#[cfg(any(test, feature = "testkit"))]
mod probe;
pub mod store;
pub mod throttle;
pub mod totp;

use crate::auth::Caller;
use crate::config::Bootstrap;
use crate::credentials::KeyPlace;
use crate::journal::{self, Journal};
use axum::http::HeaderMap;
use chrono::{DateTime, Duration, Utc};
use network::Source;
use password::Hashing;
use sqlx::PgPool;
use std::sync::{Arc, Mutex, OnceLock};
use throttle::{Throttle, Who};
use tokio::sync::Semaphore;

/// The session's cookie: HttpOnly.
pub const SESSION_COOKIE: &str = "singularr_session";
/// The CSRF token's cookie: the page's script reads it and sends it back in [`CSRF_HEADER`].
pub const CSRF_COOKIE: &str = "singularr_csrf";
/// A known device's cookie: HttpOnly, a year.
pub const DEVICE_COOKIE: &str = "singularr_device";
pub const CSRF_HEADER: &str = "x-csrf-token";
/// How long a known device stays known.
pub const DEVICE_DAYS: i64 = 365;
/// How long a reset code works.
pub const RESET_VALID: Duration = Duration::minutes(30);
/// How many recovery codes are made at once.
pub const RECOVERY_CODES: usize = 10;
/// What the authenticator key is sealed for with the connection key. A backup's check opens it
/// through this context too.
pub const KEY_CONTEXT: &str = "singularr/owner-second-factor/v1";

/// What the bootstrap says about password sign-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    /// `SINGULARR_PASSWORD_SIGN_IN` is not `off`.
    pub password: bool,
    /// A session ends after this long without use.
    pub idle: Duration,
    /// A session ends this long after it started, whatever its use.
    pub limit: Duration,
    pub hashing: Hashing,
}

impl Settings {
    pub fn from_bootstrap(b: &Bootstrap) -> Settings {
        Settings {
            password: b.password_sign_in,
            idle: Duration::from_std(b.session_idle).unwrap_or(Duration::hours(12)),
            limit: Duration::from_std(b.session_limit).unwrap_or(Duration::days(30)),
            hashing: Hashing::RECOMMENDED,
        }
    }
}

/// Why a sign-in step was refused. The words a person reads come from the route.
#[derive(Debug)]
pub enum Refused {
    /// Password sign-in is off here, or the setup is not this installation's way in.
    Off,
    /// Plain HTTP from a public address, or a path the server cannot place.
    Insecure,
    /// A listed proxy sent the request without `X-Forwarded-For`: it names no client.
    NoClient,
    /// The authenticator key does not open with the connection key in force: a code from the
    /// app cannot be checked, and nothing signs in without one. A recovery code still works.
    KeyClosed,
    /// Too many failures: try again after this long.
    Busy(Duration),
    /// A wrong email address, password, code or setup or reset code. Never says which.
    Wrong,
    /// The session of the request ended while it was answered.
    Ended,
    /// The account exists already.
    Exists,
    /// No account, no second factor, or no key being set up: nothing to act on.
    Missing(&'static str),
    /// A new value that is not taken, in the form's words.
    Invalid(&'static str),
    /// The database or the hash failed; the words are for the log and name no secret.
    Failed(String),
}

impl From<sqlx::Error> for Refused {
    fn from(e: sqlx::Error) -> Self {
        Refused::Failed(e.to_string())
    }
}

/// A session just started: what the answer sets as cookies.
pub struct Started {
    pub token: String,
    pub csrf: String,
    /// A new known device's token, when the browser had none.
    pub device: Option<String>,
    /// Seconds to the fixed limit: the cookie's Max-Age.
    pub max_age: i64,
}

/// Its tokens are never shown.
impl std::fmt::Debug for Started {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Started")
            .field("device", &self.device.as_ref().map(|_| "new"))
            .field("max_age", &self.max_age)
            .finish_non_exhaustive()
    }
}

/// A signed-in session a request carried.
#[derive(Debug, Clone)]
pub struct OwnerSession {
    pub id: i64,
    pub email: String,
    csrf_sha256: String,
}

impl OwnerSession {
    pub fn caller(&self) -> Caller {
        Caller::Owner {
            email: self.email.clone(),
        }
    }

    /// Whether the request carries this session's CSRF token in [`CSRF_HEADER`].
    pub fn csrf_ok(&self, headers: &HeaderMap) -> bool {
        single_header(headers, CSRF_HEADER)
            .is_some_and(|sent| !sent.is_empty() && codes::digest_matches(sent, &self.csrf_sha256))
    }
}

/// One session as the owner's list shows it.
#[derive(Debug, Clone, serde::Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfo {
    pub id: i64,
    /// The browser, as it named itself.
    pub browser: String,
    /// The address it signed in from.
    pub address: String,
    pub started_at: DateTime<Utc>,
    pub seen_at: DateTime<Utc>,
    /// The fixed limit.
    pub ends_at: DateTime<Utc>,
    /// The session of this request.
    pub current: bool,
}

/// The owner's account as the account page shows it. No hash, key or code.
#[derive(Debug, Clone, serde::Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AccountView {
    pub email: String,
    pub password_changed_at: DateTime<Utc>,
    pub second_factor: bool,
    /// Recovery codes not used yet.
    pub recovery_codes: i64,
}

/// A key for the authenticator app, shown once while the second factor is set up.
#[derive(Debug, Clone, serde::Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NewKey {
    /// The key in base32, as an app takes it typed.
    pub key: String,
    /// The `otpauth://` link an app reads.
    pub link: String,
}

/// What the sign-in page needs to know before anyone signs in.
#[derive(Debug, Clone, serde::Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SignInOverview {
    /// Password sign-in is on.
    pub password: bool,
    /// An authenticating proxy is configured (`SINGULARR_EDGE_TOKEN`).
    pub proxy: bool,
    /// The owner account exists.
    pub account: bool,
    /// The account can be made with the setup code now.
    pub setup: bool,
}

/// The one value of a header; none when it is missing, sent twice or not text.
fn single_header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut all = headers.get_all(name).iter();
    let first = all.next()?;
    if all.next().is_some() {
        return None;
    }
    first.to_str().ok().map(str::trim)
}

/// A cookie's value, from every `Cookie` header. The first of a name wins.
pub fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(axum::http::header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(n, _)| *n == name)
        .map(|(_, v)| v.trim())
        .filter(|v| !v.is_empty())
}

/// An email address as stored and compared: trimmed and lower-cased.
pub fn email_of(typed: &str) -> Result<String, &'static str> {
    let email = typed.trim().to_lowercase();
    let ok = email.len() <= 254
        && !email.chars().any(|c| c.is_whitespace() || c.is_control())
        && email.split_once('@').is_some_and(|(user, host)| {
            !user.is_empty() && !host.is_empty() && !host.contains('@')
        });
    if ok {
        Ok(email)
    } else {
        Err("Enter an email address.")
    }
}

struct Inner {
    pool: Option<PgPool>,
    journal: Journal,
    settings: Settings,
    /// An authenticating proxy is configured: no setup code, no page asks for a sign-in.
    proxy: bool,
    /// The listed proxies, whose forwarded headers place a client.
    trusted: Vec<std::net::IpAddr>,
    /// Where the connection key is read, that seals the authenticator key. None: no key is
    /// sealed or opened (the command line's codes need none).
    keys: Option<KeyPlace>,
    throttle: Throttle,
    /// Two hashes at most at once: 128 MiB under the recommended parameters. A hash holds its
    /// permit until it ends, also when the request that asked for it is gone.
    hashing: Arc<Semaphore>,
    /// What an address without an account is checked against, so the time says nothing.
    decoy: OnceLock<String>,
    /// A time the tests set; none is the clock's.
    clock: Mutex<Option<DateTime<Utc>>>,
    #[cfg(any(test, feature = "testkit"))]
    probe: probe::Probe,
}

/// The sign-in service: one per process, shared by every workspace it serves.
#[derive(Clone)]
pub struct SignIn(Arc<Inner>);

impl Default for SignIn {
    fn default() -> Self {
        SignIn::disabled()
    }
}

impl std::fmt::Debug for SignIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SignIn")
            .field("password", &self.password_on())
            .field("proxy", &self.0.proxy)
            .finish()
    }
}

/// A short form of a browser's own name for the session list: printable, at most 200
/// characters.
fn browser_of(headers: &HeaderMap) -> String {
    single_header(headers, "user-agent")
        .unwrap_or("")
        .chars()
        .filter(|c| !c.is_control())
        .take(200)
        .collect()
}

impl SignIn {
    /// No password sign-in: no session cookie is read and every sign-in route answers off.
    pub fn disabled() -> SignIn {
        SignIn(Arc::new(Inner {
            pool: None,
            journal: Journal::new(),
            settings: Settings {
                password: false,
                idle: Duration::hours(12),
                limit: Duration::days(30),
                hashing: Hashing::RECOMMENDED,
            },
            proxy: false,
            trusted: Vec::new(),
            keys: None,
            throttle: Throttle::default(),
            hashing: Arc::new(Semaphore::new(2)),
            decoy: OnceLock::new(),
            clock: Mutex::new(None),
            #[cfg(any(test, feature = "testkit"))]
            probe: probe::Probe::default(),
        }))
    }

    /// The service over `pool`. `proxy`: an authenticating proxy is configured (the edge token
    /// is set). `trusted`: the listed proxies. `keys`: where the connection key is read.
    pub fn new(
        pool: PgPool,
        journal: Journal,
        settings: Settings,
        proxy: bool,
        trusted: Vec<std::net::IpAddr>,
        keys: Option<KeyPlace>,
    ) -> SignIn {
        SignIn(Arc::new(Inner {
            pool: Some(pool),
            journal,
            settings,
            proxy,
            trusted,
            keys,
            throttle: Throttle::default(),
            hashing: Arc::new(Semaphore::new(2)),
            decoy: OnceLock::new(),
            clock: Mutex::new(None),
            #[cfg(any(test, feature = "testkit"))]
            probe: probe::Probe::default(),
        }))
    }

    /// Password sign-in is on.
    pub fn password_on(&self) -> bool {
        self.0.settings.password && self.0.pool.is_some()
    }

    /// Pages ask for the sign-in: password sign-in is on and no proxy asks for it instead.
    pub fn gates_pages(&self) -> bool {
        self.password_on() && !self.0.proxy
    }

    pub fn settings(&self) -> Settings {
        self.0.settings
    }

    /// The time the service goes by.
    pub fn now(&self) -> DateTime<Utc> {
        self.0
            .clock
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .unwrap_or_else(Utc::now)
    }

    /// Set the time the service goes by (none: the clock's). Tests move it instead of sleeping.
    #[cfg(any(test, feature = "testkit"))]
    pub fn set_now(&self, at: Option<DateTime<Utc>>) {
        *self.0.clock.lock().unwrap_or_else(|e| e.into_inner()) = at;
    }

    /// Hold the next `n` password hashes at their start until [`SignIn::release_hashes`].
    #[cfg(any(test, feature = "testkit"))]
    pub fn hold_hashes(&self, n: usize) {
        self.0.probe.hold_next(n);
    }

    /// Let every held hash go on, and hold no more.
    #[cfg(any(test, feature = "testkit"))]
    pub fn release_hashes(&self) {
        self.0.probe.release();
    }

    /// The hashes waiting at their start under a hold.
    #[cfg(any(test, feature = "testkit"))]
    pub fn hashes_held(&self) -> usize {
        self.0.probe.waiting()
    }

    /// The hashes running now (held ones among them), and the most that ran at once.
    #[cfg(any(test, feature = "testkit"))]
    pub fn hashes_running(&self) -> (usize, usize) {
        self.0.probe.running()
    }

    /// The failures the throttle counts against `who` now.
    #[cfg(any(test, feature = "testkit"))]
    pub fn failures(&self, who: &Who) -> u32 {
        self.0.throttle.failures(who)
    }

    fn pool(&self) -> Result<&PgPool, Refused> {
        match &self.0.pool {
            Some(pool) if self.0.settings.password => Ok(pool),
            _ => Err(Refused::Off),
        }
    }

    /// Where a request came from: `peer` is the TCP peer.
    pub fn source(&self, peer: Option<std::net::IpAddr>, headers: &HeaderMap) -> Source {
        network::source(peer, headers, &self.0.trusted)
    }

    /// Run `work` on the blocking pool under a hashing permit. The permit moves into the blocking
    /// task and is let go when the work ends: a request dropped while its hash runs (its client
    /// hung up) frees no permit, so no more than two hashes ever run at once. `None` when the
    /// task failed.
    async fn on_hash_pool<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Inner) -> T + Send + 'static,
    ) -> Option<T> {
        let permit = self.0.hashing.clone().acquire_owned().await.ok()?;
        let inner = self.0.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            #[cfg(any(test, feature = "testkit"))]
            let _running = inner.probe.enter();
            work(&inner)
        })
        .await
        .ok()
    }

    async fn hash(&self, password: &str) -> Result<String, Refused> {
        let password = password.to_string();
        self.on_hash_pool(move |inner| inner.settings.hashing.hash(&password))
            .await
            .flatten()
            .ok_or_else(|| Refused::Failed("the hash failed".into()))
    }

    /// Whether `password` is the stored one. Without a stored hash it is checked against a
    /// decoy, so the time taken is the same.
    async fn verify(&self, password: &str, stored: Option<&str>) -> bool {
        let password = password.to_string();
        let stored = stored.map(str::to_string);
        self.on_hash_pool(move |inner| {
            let hashing = inner.settings.hashing;
            let decoy = inner
                .decoy
                .get_or_init(|| hashing.hash(&codes::token()).unwrap_or_default());
            match &stored {
                Some(s) => password::verify(&password, s),
                None => {
                    password::verify(&password, decoy);
                    false
                }
            }
        })
        .await
        .unwrap_or(false)
    }

    /// Who an attempt of this source counts against: the known device it presents, else its
    /// address, and with `account` (a step that checks the password) the account too. A known
    /// device is not held by the account's count, and neither is a step that takes a one-time
    /// code from the console (the setup and the reset): strangers who fail on the account cannot
    /// keep the owner out of either.
    fn counted(&self, source: &Source, device: Option<&str>, account: bool) -> Vec<Who> {
        match device {
            Some(digest) => vec![Who::Device(digest.to_string())],
            None => {
                let mut who: Vec<Who> = source.client.map(Who::address).into_iter().collect();
                if account {
                    who.push(Who::Account);
                }
                who
            }
        }
    }

    /// The digest of the known device a request presents, when it is one.
    async fn known_device(&self, headers: &HeaderMap) -> Result<Option<String>, Refused> {
        let Some(token) = cookie(headers, DEVICE_COOKIE) else {
            return Ok(None);
        };
        let digest = codes::digest(token);
        let known = store::known_device(self.pool()?, &digest, self.now()).await?;
        Ok(known.then_some(digest))
    }

    /// The checks every step that takes a password or a code makes first: on, and a path a
    /// password may take.
    fn guard(&self, source: &Source) -> Result<&PgPool, Refused> {
        let pool = self.pool()?;
        if source.unnamed {
            return Err(Refused::NoClient);
        }
        if !source.allows_a_password() {
            return Err(Refused::Insecure);
        }
        Ok(pool)
    }

    /// The connection key, made on first use when `create`.
    fn connection_key(&self, create: bool) -> Option<crate::credentials::CredentialKey> {
        self.0.keys.as_ref()?.load(create).ok()
    }

    /// The authenticator key sealed with the connection key, which is made on first use.
    fn seal_key(&self, key: &[u8]) -> Result<Vec<u8>, Refused> {
        self.connection_key(true)
            .and_then(|k| k.seal(KEY_CONTEXT.as_bytes(), key).ok())
            .ok_or_else(|| Refused::Failed("the connection key cannot be read or made".into()))
    }

    /// The authenticator key of a stored pair: the sealed one opened, else the one a version
    /// before stored as it is, until the start seals it. `None` when the sealed one does not
    /// open with the connection key in force.
    fn open_key(&self, sealed: Option<&[u8]>, before: Option<&[u8]>) -> Option<Vec<u8>> {
        match sealed {
            Some(sealed) => self
                .connection_key(false)?
                .open(KEY_CONTEXT.as_bytes(), sealed)
                .ok(),
            None => before.map(<[u8]>::to_vec),
        }
    }

    /// The authenticator key does not open: the log says so, without the key.
    fn key_closed(&self) -> Refused {
        tracing::warn!(
            target: "singularr::signin",
            "the authenticator key does not open with the connection key in force"
        );
        Refused::KeyClosed
    }

    /// Let an attempt of `who` in, counted as a failure at once, before any hash: a success
    /// takes it back. Attempts at once are let in one by one, and one whose request is dropped
    /// while its hash runs stays counted.
    fn admit(&self, who: &[Who]) -> Result<(), Refused> {
        self.0
            .throttle
            .admit(who, self.now())
            .map_err(Refused::Busy)
    }

    /// A wrong secret: counted when its attempt was let in.
    fn wrong(&self) -> Refused {
        tracing::info!(target: "singularr::signin", "a sign-in step was refused");
        Refused::Wrong
    }

    // The start ---------------------------------------------------------------------------------

    /// At the start: an authenticator key a version before stored as it is is sealed, then a
    /// new setup code when the account can be made with one now (password sign-in on, no
    /// account, no proxy), else none and any earlier code goes. The caller prints it on the
    /// console; it never goes to the log.
    pub async fn prepare(&self) -> Result<Option<String>, sqlx::Error> {
        let Some(pool) = &self.0.pool else {
            return Ok(None);
        };
        self.seal_stored_keys().await?;
        let needed =
            self.0.settings.password && !self.0.proxy && store::account(pool).await?.is_none();
        if !needed {
            store::drop_code(pool, "setup").await?;
            return Ok(None);
        }
        self.new_code(pool, "setup", None, "start").await.map(Some)
    }

    /// The authenticator keys a version before stored as they are, sealed with the connection
    /// key, once: in one transaction that holds the account, so the sealed value and the emptied
    /// column are written together. When the connection key cannot be read or made they stay
    /// as they are, still work, and the log says so at each start. The start calls it whether
    /// password sign-in is on or off.
    pub async fn seal_stored_keys(&self) -> Result<(), sqlx::Error> {
        let Some(pool) = &self.0.pool else {
            return Ok(());
        };
        let mut tx = pool.begin().await?;
        let Some(account) = store::account_for_update(&mut tx).await? else {
            return Ok(());
        };
        if account.totp_key.is_none() && account.totp_pending.is_none() {
            return Ok(());
        }
        let sealed = self.connection_key(true).and_then(|k| {
            let seal = |v: Option<&[u8]>| {
                v.map(|v| k.seal(KEY_CONTEXT.as_bytes(), v))
                    .transpose()
                    .ok()
            };
            Some((
                seal(account.totp_key.as_deref())?,
                seal(account.totp_pending.as_deref())?,
            ))
        });
        let Some((key, pending)) = sealed else {
            tracing::warn!(
                target: "singularr::signin",
                "the authenticator key is not sealed yet: the connection key cannot be read or made"
            );
            return Ok(());
        };
        store::seal_in_place(&mut tx, key.as_deref(), pending.as_deref()).await?;
        tx.commit().await?;
        tracing::info!(target: "singularr::signin", "the authenticator key is stored sealed");
        Ok(())
    }

    /// A new code of `kind` (`setup`, `reset`) in place of any earlier one, with the journal's
    /// line saying it was made and by what (`command`); the line holds no code.
    async fn new_code(
        &self,
        pool: &PgPool,
        kind: &str,
        expires: Option<DateTime<Utc>>,
        command: &str,
    ) -> Result<String, sqlx::Error> {
        let code = codes::code(4, 4);
        let digest = codes::digest(&codes::normalized(&code).unwrap_or_default());
        let mut tx = self.0.journal.begin(pool).await?;
        store::put_code(tx.conn(), kind, &digest, self.now(), expires).await?;
        tx.append_one(journal::event(
            &format!("owner_{kind}_code_made"),
            "owner_account",
            1,
            "console",
            serde_json::json!({ "command": command, "expires_at": expires }),
        ))
        .await?;
        tx.commit().await?;
        Ok(code)
    }

    /// The sign-in page's first question.
    pub async fn overview(&self) -> Result<SignInOverview, sqlx::Error> {
        let account = match (&self.0.pool, self.0.settings.password) {
            (Some(pool), true) => store::account(pool).await?,
            _ => None,
        };
        Ok(SignInOverview {
            password: self.password_on(),
            proxy: self.0.proxy,
            account: account.is_some(),
            setup: self.password_on() && !self.0.proxy && account.is_none(),
        })
    }

    // Sessions ----------------------------------------------------------------------------------

    /// The signed-in session a request carries, when it carries one that is in force. A session
    /// past its idle or its fixed limit ends here.
    pub async fn session(&self, headers: &HeaderMap) -> Result<Option<OwnerSession>, sqlx::Error> {
        let Ok(pool) = self.pool() else {
            return Ok(None);
        };
        let Some(token) = cookie(headers, SESSION_COOKIE) else {
            return Ok(None);
        };
        let Some(found) = store::session_by_token(pool, &codes::digest(token)).await? else {
            return Ok(None);
        };
        let now = self.now();
        if now >= found.ends_at || now - found.seen_at >= self.0.settings.idle {
            let mut conn = pool.acquire().await?;
            store::end_session(&mut conn, found.id).await?;
            return Ok(None);
        }
        store::touch_session(pool, found.id, now).await?;
        Ok(Some(OwnerSession {
            id: found.id,
            email: found.email,
            csrf_sha256: found.csrf_sha256,
        }))
    }

    /// Begin a session in `tx`: its row, the known device when the browser had none, and the
    /// journal's line. Every way of signing in ends here.
    async fn start(
        &self,
        tx: &mut journal::JournalTx,
        email: &str,
        source: &Source,
        headers: &HeaderMap,
        device: Option<&str>,
        how: &str,
    ) -> Result<Started, sqlx::Error> {
        let now = self.now();
        let token = codes::token();
        let csrf = codes::token();
        let ends = now + self.0.settings.limit;
        let address = source.client.map(|ip| ip.to_string()).unwrap_or_default();
        let id = store::insert_session(
            tx.conn(),
            &codes::digest(&token),
            &codes::digest(&csrf),
            now,
            ends,
            &browser_of(headers),
            &address,
        )
        .await?;
        let new_device = match device {
            Some(_) => None,
            None => {
                let token = codes::token();
                store::add_device(tx.conn(), &codes::digest(&token), now).await?;
                Some(token)
            }
        };
        tx.append_one(journal::event(
            "owner_signed_in",
            "owner_session",
            id,
            &format!("user:{email}"),
            serde_json::json!({ "how": how }),
        ))
        .await?;
        Ok(Started {
            token,
            csrf,
            device: new_device,
            max_age: (ends - now).num_seconds(),
        })
    }

    /// Sign the owner in with the email address, the password and, with the second factor on,
    /// a code from the app or a recovery code. A wrong part is never named.
    pub async fn sign_in(
        &self,
        source: &Source,
        headers: &HeaderMap,
        email: &str,
        password: &str,
        code: Option<&str>,
    ) -> Result<Started, Refused> {
        let pool = self.guard(source)?;
        let device = self.known_device(headers).await?;
        let who = self.counted(source, device.as_deref(), true);
        self.admit(&who)?;
        let account = store::account(pool).await?;
        let typed = email_of(email).ok();
        let same = matches!((&account, &typed), (Some(a), Some(t)) if a.email == *t);
        let stored = account
            .as_ref()
            .filter(|_| same)
            .map(|a| a.password_hash.as_str());
        if !self.verify(password, stored).await {
            return Err(self.wrong());
        }
        let Some(verified) = account else {
            return Err(self.wrong());
        };
        let mut tx = self.0.journal.begin(pool).await?;
        // The account as it stands now, held to the commit: a password changed or reset since
        // the one checked was read refuses this sign-in.
        let Some(account) = store::account_for_update(tx.conn())
            .await?
            .filter(|now| now.password_hash == verified.password_hash)
        else {
            drop(tx);
            return Err(self.wrong());
        };
        if account.second_factor_on() {
            let taken = match code {
                Some(code) => self.second_step(&mut tx, &account, code).await?,
                None => false,
            };
            if !taken {
                drop(tx);
                return Err(self.wrong());
            }
        }
        let started = self
            .start(
                &mut tx,
                &account.email,
                source,
                headers,
                device.as_deref(),
                "password",
            )
            .await?;
        tx.commit().await?;
        self.0.throttle.succeeded(&who);
        self.0.throttle.succeeded(&[Who::Account]);
        if self.0.settings.hashing.outdated(&account.password_hash)
            && let Ok(new) = self.hash(password).await
        {
            store::rehash(pool, &account.password_hash, &new).await?;
        }
        Ok(started)
    }

    /// A code of the second factor: six digits from the app (a step later than the last one
    /// taken), or a recovery code, used up. `account` is the row `tx` holds. The authenticator
    /// key is opened only for a code from the app; when it does not open the step is refused
    /// with [`Refused::KeyClosed`].
    async fn second_step(
        &self,
        tx: &mut journal::JournalTx,
        account: &store::AccountRow,
        code: &str,
    ) -> Result<bool, Refused> {
        let digits: String = code.chars().filter(|c| !c.is_whitespace()).collect();
        if digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_digit()) {
            let Some(key) = self.open_key(
                account.totp_key_sealed.as_deref(),
                account.totp_key.as_deref(),
            ) else {
                return Err(self.key_closed());
            };
            let now = self.now().timestamp();
            return match totp::accept(&key, &digits, now, account.totp_last_step) {
                Some(step) => Ok(store::take_step(tx.conn(), step).await?),
                None => Ok(false),
            };
        }
        match codes::normalized(code) {
            Some(plain) if plain.len() == 10 => {
                Ok(store::use_recovery_code(tx.conn(), &codes::digest(&plain)).await?)
            }
            _ => Ok(false),
        }
    }

    /// Make the owner account with the setup code the start printed, and sign in. The code
    /// works once.
    pub async fn setup(
        &self,
        source: &Source,
        headers: &HeaderMap,
        code: &str,
        email: &str,
        password: &str,
    ) -> Result<Started, Refused> {
        if self.0.proxy {
            return Err(Refused::Off);
        }
        let pool = self.guard(source)?;
        let email = email_of(email).map_err(Refused::Invalid)?;
        if let Some(why) = password::refuse(password) {
            return Err(Refused::Invalid(why));
        }
        let device = self.known_device(headers).await?;
        let who = self.counted(source, device.as_deref(), false);
        self.admit(&who)?;
        if store::account(pool).await?.is_some() {
            return Err(Refused::Exists);
        }
        let Some(plain) = codes::normalized(code) else {
            return Err(self.wrong());
        };
        let hash = self.hash(password).await?;
        let now = self.now();
        let mut tx = self.0.journal.begin(pool).await?;
        if !store::use_code(tx.conn(), "setup", &codes::digest(&plain), now).await? {
            drop(tx);
            return Err(self.wrong());
        }
        if !store::create_account(tx.conn(), &email, &hash, now).await? {
            return Err(Refused::Exists);
        }
        tx.append_one(journal::event(
            "owner_account_created",
            "owner_account",
            1,
            &format!("user:{email}"),
            serde_json::json!({}),
        ))
        .await?;
        let started = self
            .start(&mut tx, &email, source, headers, device.as_deref(), "setup")
            .await?;
        tx.commit().await?;
        self.0.throttle.succeeded(&who);
        Ok(started)
    }

    /// A new reset code for the command line: `None` when there is no account to reset.
    pub async fn reset_code(&self) -> Result<Option<String>, Refused> {
        let pool = self.pool()?;
        if store::account(pool).await?.is_none() {
            return Ok(None);
        }
        let expires = self.now() + RESET_VALID;
        let code = self
            .new_code(pool, "reset", Some(expires), "reset-password")
            .await?;
        Ok(Some(code))
    }

    /// A new setup code for the command line, when the account can be made with one.
    pub async fn setup_code(&self) -> Result<Option<String>, Refused> {
        let pool = self.pool()?;
        if self.0.proxy || store::account(pool).await?.is_some() {
            store::drop_code(pool, "setup").await?;
            return Ok(None);
        }
        Ok(Some(
            self.new_code(pool, "setup", None, "setup-code").await?,
        ))
    }

    /// Set a new password with the reset code from the command line. Every session ends, the
    /// second factor and its recovery codes go, every known device is forgotten; then this
    /// browser is signed in.
    pub async fn reset(
        &self,
        source: &Source,
        headers: &HeaderMap,
        code: &str,
        password: &str,
    ) -> Result<Started, Refused> {
        let pool = self.guard(source)?;
        if let Some(why) = password::refuse(password) {
            return Err(Refused::Invalid(why));
        }
        let device = self.known_device(headers).await?;
        let who = self.counted(source, device.as_deref(), false);
        self.admit(&who)?;
        let Some(plain) = codes::normalized(code) else {
            return Err(self.wrong());
        };
        let hash = self.hash(password).await?;
        let now = self.now();
        let mut tx = self.0.journal.begin(pool).await?;
        if !store::use_code(tx.conn(), "reset", &codes::digest(&plain), now).await? {
            drop(tx);
            return Err(self.wrong());
        }
        let Some(account) = store::account_for_update(tx.conn()).await? else {
            drop(tx);
            return Err(self.wrong());
        };
        store::set_password(tx.conn(), &hash, now).await?;
        store::totp_off(tx.conn()).await?;
        let ended = store::end_sessions_but(tx.conn(), None).await?;
        store::forget_devices_but(tx.conn(), None).await?;
        let actor = format!("user:{}", account.email);
        tx.append_one(journal::event(
            "owner_password_reset",
            "owner_account",
            1,
            &actor,
            serde_json::json!({ "sessions_ended": ended, "second_factor_removed": account.second_factor_on() }),
        ))
        .await?;
        let started = self
            .start(&mut tx, &account.email, source, headers, None, "reset")
            .await?;
        tx.commit().await?;
        self.0.throttle.succeeded(&who);
        self.0.throttle.succeeded(&[Who::Account]);
        Ok(started)
    }

    /// End this session.
    pub async fn sign_out(&self, session: &OwnerSession) -> Result<(), Refused> {
        let pool = self.pool()?;
        let mut tx = self.0.journal.begin(pool).await?;
        if store::end_session(tx.conn(), session.id).await? {
            tx.append_one(journal::event(
                "owner_signed_out",
                "owner_session",
                session.id,
                &format!("user:{}", session.email),
                serde_json::json!({}),
            ))
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Every session, the one of this request marked.
    pub async fn sessions(&self, current: Option<i64>) -> Result<Vec<SessionInfo>, Refused> {
        let pool = self.pool()?;
        let now = self.now();
        store::prune_sessions(pool, now, now - self.0.settings.idle).await?;
        Ok(store::sessions(pool)
            .await?
            .into_iter()
            .map(|s| SessionInfo {
                id: s.id,
                browser: s.browser,
                address: s.address,
                started_at: s.started_at,
                seen_at: s.seen_at,
                ends_at: s.ends_at,
                current: Some(s.id) == current,
            })
            .collect())
    }

    /// End one session: `false` when there was none.
    pub async fn end(&self, id: i64, actor: &str) -> Result<bool, Refused> {
        let pool = self.pool()?;
        let mut tx = self.0.journal.begin(pool).await?;
        let ended = store::end_session(tx.conn(), id).await?;
        if ended {
            tx.append_one(journal::event(
                "owner_session_ended",
                "owner_session",
                id,
                actor,
                serde_json::json!({}),
            ))
            .await?;
        }
        tx.commit().await?;
        Ok(ended)
    }

    pub async fn account(&self) -> Result<Option<AccountView>, Refused> {
        let pool = self.pool()?;
        let Some(a) = store::account(pool).await? else {
            return Ok(None);
        };
        let second_factor = a.second_factor_on();
        Ok(Some(AccountView {
            email: a.email,
            password_changed_at: a.password_changed_at,
            second_factor,
            recovery_codes: store::recovery_codes_left(pool).await?,
        }))
    }

    /// The password check of a change the signed-in owner makes: on a path a password may
    /// take, and counted like a sign-in.
    async fn confirm_password(
        &self,
        source: &Source,
        headers: &HeaderMap,
        password: &str,
    ) -> Result<(store::AccountRow, Vec<Who>, Option<String>), Refused> {
        let pool = self.guard(source)?;
        let device = self.known_device(headers).await?;
        let who = self.counted(source, device.as_deref(), true);
        self.admit(&who)?;
        let account = store::account(pool)
            .await?
            .ok_or(Refused::Missing("No owner account."))?;
        if !self.verify(password, Some(&account.password_hash)).await {
            return Err(self.wrong());
        }
        self.0.throttle.succeeded(&who);
        Ok((account, who, device))
    }

    /// Change the password: the current one first. Every other session ends, and every other
    /// known device is forgotten.
    pub async fn change_password(
        &self,
        session: &OwnerSession,
        source: &Source,
        headers: &HeaderMap,
        current: &str,
        new: &str,
    ) -> Result<u64, Refused> {
        self.guard(source)?;
        if let Some(why) = password::refuse(new) {
            return Err(Refused::Invalid(why));
        }
        let (verified, _, device) = self.confirm_password(source, headers, current).await?;
        let hash = self.hash(new).await?;
        let pool = self.pool()?;
        let mut tx = self.0.journal.begin(pool).await?;
        // Held to the commit: this session still in force, and the password the one checked. A
        // session ended meanwhile (signed out, ended from another, a reset) changes nothing, and
        // neither does a password changed or reset since it was checked.
        if !store::session_held(tx.conn(), session.id).await? {
            drop(tx);
            return Err(Refused::Ended);
        }
        let same = store::account_for_update(tx.conn())
            .await?
            .is_some_and(|now| now.password_hash == verified.password_hash);
        if !same {
            drop(tx);
            return Err(self.wrong());
        }
        store::set_password(tx.conn(), &hash, self.now()).await?;
        let ended = store::end_sessions_but(tx.conn(), Some(session.id)).await?;
        store::forget_devices_but(tx.conn(), device.as_deref()).await?;
        tx.append_one(journal::event(
            "owner_password_changed",
            "owner_account",
            1,
            &format!("user:{}", session.email),
            serde_json::json!({ "sessions_ended": ended }),
        ))
        .await?;
        tx.commit().await?;
        Ok(ended)
    }

    /// Begin setting up the second factor: a new key, held sealed until a code from the app
    /// confirms it.
    pub async fn second_factor_begin(
        &self,
        source: &Source,
        headers: &HeaderMap,
        password: &str,
    ) -> Result<NewKey, Refused> {
        let (account, _, _) = self.confirm_password(source, headers, password).await?;
        if account.second_factor_on() {
            return Err(Refused::Exists);
        }
        let key = codes::random_bytes(totp::KEY_LEN);
        let sealed = self.seal_key(&key)?;
        store::set_totp_pending(self.pool()?, &sealed).await?;
        let key = codes::base32(&key);
        Ok(NewKey {
            link: totp::link(&key, &account.email),
            key,
        })
    }

    /// Turn the second factor on with a code from the app: the recovery codes come back, once.
    pub async fn second_factor_confirm(
        &self,
        session: &OwnerSession,
        source: &Source,
        headers: &HeaderMap,
        code: &str,
    ) -> Result<Vec<String>, Refused> {
        let pool = self.guard(source)?;
        let device = self.known_device(headers).await?;
        let who = self.counted(source, device.as_deref(), true);
        self.admit(&who)?;
        let account = store::account(pool)
            .await?
            .ok_or(Refused::Missing("No owner account."))?;
        if !account.setting_up() {
            return Err(Refused::Missing("Turn on the second factor first."));
        }
        let Some(pending) = self.open_key(
            account.totp_pending_sealed.as_deref(),
            account.totp_pending.as_deref(),
        ) else {
            return Err(self.key_closed());
        };
        let Some(step) = totp::accept(&pending, code, self.now().timestamp(), None) else {
            return Err(self.wrong());
        };
        let sealed = self.seal_key(&pending)?;
        let codes = Self::recovery_codes();
        let mut tx = self.0.journal.begin(pool).await?;
        store::totp_on(tx.conn(), &sealed, step).await?;
        store::replace_recovery_codes(tx.conn(), &Self::digests(&codes), self.now()).await?;
        tx.append_one(journal::event(
            "owner_second_factor_on",
            "owner_account",
            1,
            &format!("user:{}", session.email),
            serde_json::json!({ "recovery_codes": codes.len() }),
        ))
        .await?;
        tx.commit().await?;
        self.0.throttle.succeeded(&who);
        Ok(codes)
    }

    /// Turn the second factor off: the password first. Its recovery codes go.
    pub async fn second_factor_off(
        &self,
        session: &OwnerSession,
        source: &Source,
        headers: &HeaderMap,
        password: &str,
    ) -> Result<(), Refused> {
        let (account, _, _) = self.confirm_password(source, headers, password).await?;
        if !account.second_factor_on() && !account.setting_up() {
            return Err(Refused::Missing("The second factor is off."));
        }
        let mut tx = self.0.journal.begin(self.pool()?).await?;
        store::totp_off(tx.conn()).await?;
        tx.append_one(journal::event(
            "owner_second_factor_off",
            "owner_account",
            1,
            &format!("user:{}", session.email),
            serde_json::json!({}),
        ))
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// A new set of recovery codes, the earlier set void: the password first.
    pub async fn recovery_codes_new(
        &self,
        session: &OwnerSession,
        source: &Source,
        headers: &HeaderMap,
        password: &str,
    ) -> Result<Vec<String>, Refused> {
        let (account, _, _) = self.confirm_password(source, headers, password).await?;
        if !account.second_factor_on() {
            return Err(Refused::Missing("The second factor is off."));
        }
        let codes = Self::recovery_codes();
        let mut tx = self.0.journal.begin(self.pool()?).await?;
        store::replace_recovery_codes(tx.conn(), &Self::digests(&codes), self.now()).await?;
        tx.append_one(journal::event(
            "owner_recovery_codes_made",
            "owner_account",
            1,
            &format!("user:{}", session.email),
            serde_json::json!({ "recovery_codes": codes.len() }),
        ))
        .await?;
        tx.commit().await?;
        Ok(codes)
    }

    fn recovery_codes() -> Vec<String> {
        (0..RECOVERY_CODES).map(|_| codes::code(2, 5)).collect()
    }

    fn digests(codes: &[String]) -> Vec<String> {
        codes
            .iter()
            .map(|c| codes::digest(&codes::normalized(c).unwrap_or_default()))
            .collect()
    }
}

/// A pre-session write (the setup, the sign-in, the reset) carries the CSRF cookie's value in
/// [`CSRF_HEADER`], and comes from the workspace itself.
pub fn pre_session_write_ok(headers: &HeaderMap) -> bool {
    let token = match (
        cookie(headers, CSRF_COOKIE),
        single_header(headers, CSRF_HEADER),
    ) {
        (Some(c), Some(h)) if !c.is_empty() => {
            use subtle::ConstantTimeEq;
            c.len() == h.len() && bool::from(c.as_bytes().ct_eq(h.as_bytes()))
        }
        _ => false,
    };
    token && same_site(headers)
}

/// `Sec-Fetch-Site` is same-origin or none when the browser sends it; else `Origin`, when sent,
/// is the address asked.
pub fn same_site(headers: &HeaderMap) -> bool {
    if let Some(site) = headers.get("sec-fetch-site") {
        return matches!(site.as_bytes(), b"same-origin" | b"none");
    }
    let Some(origin) = headers.get(axum::http::header::ORIGIN) else {
        return true;
    };
    let (Ok(origin), Some(host)) = (
        origin.to_str(),
        headers
            .get(axum::http::header::HOST)
            .and_then(|h| h.to_str().ok()),
    ) else {
        return false;
    };
    origin == format!("http://{host}") || origin == format!("https://{host}")
}

/// The `Set-Cookie` values of a started session: the session, its CSRF token and, for a new
/// device, the device. `secure` on HTTPS.
pub fn session_cookies(started: &Started, secure: bool) -> Vec<String> {
    let s = if secure { "; Secure" } else { "" };
    let mut out = vec![
        format!(
            "{SESSION_COOKIE}={}; Path=/; HttpOnly; SameSite=Lax; Max-Age={}{s}",
            started.token, started.max_age
        ),
        format!(
            "{CSRF_COOKIE}={}; Path=/; SameSite=Strict; Max-Age={}{s}",
            started.csrf, started.max_age
        ),
    ];
    if let Some(device) = &started.device {
        out.push(format!(
            "{DEVICE_COOKIE}={device}; Path=/; HttpOnly; SameSite=Lax; Max-Age={}{s}",
            DEVICE_DAYS * 86_400
        ));
    }
    out
}

/// The `Set-Cookie` values that end a session in the browser too.
pub fn ended_cookies(secure: bool) -> Vec<String> {
    let s = if secure { "; Secure" } else { "" };
    vec![
        format!("{SESSION_COOKIE}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0{s}"),
        format!("{CSRF_COOKIE}=; Path=/; SameSite=Strict; Max-Age=0{s}"),
    ]
}

/// What the start prints with a setup code: on the console, never through the log.
pub fn setup_banner(code: &str) -> String {
    format!(
        "
  Setup code: {code}

  Open Singularr in a browser and enter this code with an email address and a password
  to make the owner account. It works once. `singularrd setup-code` makes a new one.
"
    )
}

/// What `singularrd reset-password` prints with a reset code.
pub fn reset_banner(code: &str) -> String {
    format!(
        "
  Reset code: {code}

  On the sign-in page choose Reset password, and enter this code with a new password.
  It works once, within {} minutes. Every session ends and the second factor is turned off.
",
        RESET_VALID.num_minutes()
    )
}

/// A CSRF cookie for a browser that has none, before it signs in.
pub fn csrf_cookie(secure: bool) -> String {
    let s = if secure { "; Secure" } else { "" };
    format!(
        "{CSRF_COOKIE}={}; Path=/; SameSite=Strict{s}",
        codes::token()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (n, v) in pairs {
            h.append(*n, v.parse().unwrap());
        }
        h
    }

    #[test]
    fn a_cookie_is_read_by_its_name() {
        let h = headers(&[
            ("cookie", "a=1; singularr_session=abc ; b=2"),
            ("cookie", "c=3"),
        ]);
        assert_eq!(cookie(&h, SESSION_COOKIE), Some("abc"));
        assert_eq!(cookie(&h, "c"), Some("3"));
        assert_eq!(cookie(&h, "singularr"), None);
        assert_eq!(
            cookie(
                &headers(&[("cookie", "singularr_session=")]),
                SESSION_COOKIE
            ),
            None
        );
    }

    #[test]
    fn an_email_address_is_trimmed_lowered_and_has_its_two_parts() {
        assert_eq!(
            email_of(" Owner@Example.COM ").unwrap(),
            "owner@example.com"
        );
        for bad in [
            "",
            "owner",
            "@example.com",
            "owner@",
            "own er@example.com",
            "a@b@c",
        ] {
            assert!(email_of(bad).is_err(), "{bad}");
        }
    }

    /// A write before a session: the CSRF cookie's value in the header, from the workspace.
    #[test]
    fn a_pre_session_write_needs_the_csrf_token_and_the_same_site() {
        let ok = [
            ("cookie", "singularr_csrf=t0k3n"),
            ("x-csrf-token", "t0k3n"),
        ];
        assert!(pre_session_write_ok(&headers(&ok)));
        assert!(pre_session_write_ok(&headers(&[
            ok[0],
            ok[1],
            ("sec-fetch-site", "same-origin")
        ])));
        assert!(!pre_session_write_ok(&headers(&[
            ok[0],
            ok[1],
            ("sec-fetch-site", "cross-site")
        ])));
        assert!(!pre_session_write_ok(&headers(&[ok[0]])));
        assert!(!pre_session_write_ok(&headers(&[ok[1]])));
        assert!(!pre_session_write_ok(&headers(&[
            ok[0],
            ("x-csrf-token", "t0k3m")
        ])));
        assert!(!pre_session_write_ok(&headers(&[
            ok[0],
            ok[1],
            ("origin", "https://elsewhere.example"),
            ("host", "workspace.example")
        ])));
        assert!(pre_session_write_ok(&headers(&[
            ok[0],
            ok[1],
            ("origin", "http://10.0.0.5:7300"),
            ("host", "10.0.0.5:7300")
        ])));
    }

    #[test]
    fn the_cookies_are_http_only_and_secure_on_https() {
        let started = Started {
            token: "tok".into(),
            csrf: "csrf".into(),
            device: Some("dev".into()),
            max_age: 60,
        };
        let plain = session_cookies(&started, false);
        assert_eq!(plain.len(), 3);
        assert!(plain[0].starts_with("singularr_session=tok; Path=/; HttpOnly; SameSite=Lax"));
        assert!(!plain[0].contains("Secure"));
        assert!(
            !plain[1].contains("HttpOnly"),
            "the page reads the CSRF token"
        );
        assert!(plain[1].contains("SameSite=Strict"));
        assert!(plain[2].contains("HttpOnly"));
        for c in session_cookies(&started, true) {
            assert!(c.ends_with("; Secure"), "{c}");
        }
        for c in ended_cookies(false) {
            assert!(c.contains("Max-Age=0"), "{c}");
        }
    }
}
