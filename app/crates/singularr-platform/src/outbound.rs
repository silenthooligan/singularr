//! The one way out. Every HTTP call Singularr makes goes through [`Outbound::send`].
//!
//! The rules every call is checked against are the SDK's (`singularr_sdk::http`): the allowlist
//! built from the calls each adapter declares, the access switches and the notification targets.
//! This module holds what sends: the reqwest transport and [`Outbound`]. `Outbound` checks each
//! call, sends it, logs it and counts it. The SDK's types keep their paths here.
//!
//! - Each integration is called by its profile (`HttpProfile`). A read that gets no connection,
//!   a broken one, a 429 or a 502 to 504 is sent again. It waits for the `Retry-After` the
//!   service sent or a random time. An act, a long call (one with a time limit of its own), a
//!   trial and a call of Singularr's own go once. A `Retry-After` defers every call to the
//!   integration.
//! - Calls at once and per period are capped. Lost connections, reads with no answer in time
//!   and 502 to 504 pause an integration's calls once they repeat. Each call counts once, on its
//!   final outcome. One trial call then ends the pause or starts another. A trial its caller
//!   drops lets the next call be the trial. An answer is read up to the profile's size.
//! - Each kind of call (`CallKind`, chosen by its caller) keeps its own pause: ratings reads that
//!   fail pause the ratings reads, and the integration's other calls go on. What the service
//!   says for its whole API stays the integration's: a `Retry-After` defers every kind, and the
//!   rate and the calls at once are shared.
//! - Redirects are never followed here; the caller decides, through this module again.
//! - Every call is logged with method, host, path, status and duration. The query string is
//!   not logged, and neither is the path of a target, which may be its secret.

use async_trait::async_trait;
use reqwest::Url;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

pub use singularr_sdk::error::{
    ConnectorError, OutboundError, Refusal, TIMED_OUT, TOO_LARGE, UNREACHABLE, short_reason,
};
pub use singularr_sdk::http::{
    Access, AccessSwitch, ActCall, Allowlist, Body, BodyRule, BodyTest, Breaker, CallKind, Calls,
    Class, Expect, GetCall, Grant, HostRule, HttpProfile, Method, OutRequest, OutResponse,
    PLEX_PIN_PATH, PLEX_SIGN_OUT_PATH, PLEX_TV_HOST, Part, QueryRule, QueryValue, Rate, ReadCall,
    Retry, SendCheck, TARGET_ADDRESS, TMDB_HOST, TMDB_IMAGE_HOST, TVDB_HOST, TVMAZE_HOST, Target,
    Targets, Transport, multipart, retry_after,
};
/// The recorded transport of the SDK's test kit, at its old path.
pub use singularr_sdk::testkit as recorded;

/// A call that may be sent.
#[derive(Debug, Clone)]
pub struct Checked {
    pub url: Url,
    /// Who is called, for logs and metrics: the label of the host rule or of the target.
    pub label: String,
    /// The name its waits are kept under: the label, or the target's own (a test's).
    pub waits: String,
    /// The call passed as a POST to a notification target, not by a host rule.
    pub target: bool,
    /// What the call is: a read, an act, or a call of Singularr's own.
    pub class: Class,
}

struct ReqwestTransport {
    client: reqwest::Client,
    /// The client's time limit, for a client made for one call to the addresses judged.
    timeout: Duration,
}

impl ReqwestTransport {
    /// The request of a call: its method, time limit, headers and body.
    fn request(&self, url: Url, req: &OutRequest) -> reqwest::RequestBuilder {
        request(&self.client, url, req)
    }
}

/// The request of a call on `client`: its method, time limit, headers and body.
fn request(client: &reqwest::Client, url: Url, req: &OutRequest) -> reqwest::RequestBuilder {
    let method = match req.method {
        Method::Get => reqwest::Method::GET,
        Method::Post => reqwest::Method::POST,
        Method::Put => reqwest::Method::PUT,
        Method::Delete => reqwest::Method::DELETE,
    };
    let mut builder = client.request(method, url);
    if let Some(limit) = req.timeout {
        builder = builder.timeout(limit);
    }
    for (name, value) in &req.headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    builder = match &req.body {
        Body::None => builder,
        Body::Form(pairs) => {
            let encoded = pairs
                .iter()
                .map(|(k, v)| format!("{}={}", encode_component(k), encode_component(v)))
                .collect::<Vec<_>>()
                .join("&");
            builder
                .header("content-type", "application/x-www-form-urlencoded")
                .body(encoded)
        }
        Body::Json(text) => builder
            .header("content-type", "application/json")
            .body(text.clone()),
        Body::Multipart(parts) => {
            let (kind, bytes) = multipart(parts);
            builder.header("content-type", kind).body(bytes)
        }
        Body::Bytes {
            content_type,
            bytes,
        } => builder
            .header("content-type", *content_type)
            .body(bytes.clone()),
    };
    builder
}

/// An answer's status and headers.
fn head_of(res: &reqwest::Response) -> (u16, Vec<(String, String)>) {
    let headers = res
        .headers()
        .iter()
        .filter_map(|(n, v)| Some((n.as_str().to_string(), v.to_str().ok()?.to_string())))
        .collect();
    (res.status().as_u16(), headers)
}

#[async_trait]
impl Transport for ReqwestTransport {
    async fn send(&self, url: Url, req: &OutRequest) -> Result<OutResponse, String> {
        let res = self
            .request(url, req)
            .send()
            .await
            .map_err(|e| describe(&e))?;
        let (status, headers) = head_of(&res);
        // The body as reqwest gathered it, without a copy.
        let body = Vec::from(res.bytes().await.map_err(|e| describe(&e))?);
        Ok(OutResponse {
            status,
            headers,
            body,
        })
    }

    async fn send_into(
        &self,
        url: Url,
        req: &OutRequest,
        sink: &mut (dyn std::io::Write + Send),
    ) -> Result<OutResponse, String> {
        let mut res = self
            .request(url, req)
            .send()
            .await
            .map_err(|e| describe(&e))?;
        let (status, headers) = head_of(&res);
        if !(200..300).contains(&status) {
            let body = Vec::from(res.bytes().await.map_err(|e| describe(&e))?);
            return Ok(OutResponse {
                status,
                headers,
                body,
            });
        }
        while let Some(chunk) = res.chunk().await.map_err(|e| describe(&e))? {
            sink.write_all(&chunk).map_err(|e| e.to_string())?;
        }
        Ok(OutResponse {
            status,
            headers,
            body: Vec::new(),
        })
    }

    /// The answer read as it arrives. It is dropped once it passes `limit`.
    async fn send_capped(
        &self,
        url: Url,
        req: &OutRequest,
        limit: usize,
    ) -> Result<OutResponse, String> {
        capped(&self.client, url, req, limit).await
    }

    async fn resolve(&self, host: &str, port: u16) -> Result<Vec<std::net::SocketAddr>, String> {
        let found: Vec<std::net::SocketAddr> = tokio::net::lookup_host((host, port))
            .await
            .map_err(|_| NOT_FOUND.to_string())?
            .collect();
        if found.is_empty() {
            return Err(NOT_FOUND.to_string());
        }
        Ok(found)
    }

    /// A client for this one call ([`pinned_client`]).
    async fn send_pinned(
        &self,
        url: Url,
        req: &OutRequest,
        limit: usize,
        addrs: &[std::net::SocketAddr],
    ) -> Result<OutResponse, String> {
        if addrs.is_empty() {
            return Err(NOT_FOUND.to_string());
        }
        let client = pinned_client(reqwest::Client::builder(), &url, addrs, self.timeout)?;
        capped(&client, url, req, limit).await
    }
}

/// A client for one call to `url`'s host at the addresses judged: past any proxy, one `builder`
/// carries too (a proxy resolves the name itself), the host resolved to those addresses and to
/// no other. An IP literal is its own address. Each client loads the TLS roots again; at the
/// fifty notifications of a round at most, that costs little.
fn pinned_client(
    builder: reqwest::ClientBuilder,
    url: &Url,
    addrs: &[std::net::SocketAddr],
    timeout: Duration,
) -> Result<reqwest::Client, String> {
    let mut builder = builder.no_proxy();
    if let Some(domain) = url.domain() {
        builder = builder.resolve_to_addrs(domain, addrs);
    }
    reqwest_client(builder, timeout).map_err(|e| e.to_string())
}

/// Where a call's answer goes: written into a sink as it arrives, or read up to a size, the
/// call sent to the addresses its caller judged when it names them.
enum Sink<'a> {
    Into(&'a mut (dyn std::io::Write + Send)),
    Capped(Option<&'a [std::net::SocketAddr]>),
}

/// What a name that resolves to no address fails with.
const NOT_FOUND: &str = "Host not found";

/// Send on `client`, and read the answer as it arrives. It is dropped once it passes `limit`.
async fn capped(
    client: &reqwest::Client,
    url: Url,
    req: &OutRequest,
    limit: usize,
) -> Result<OutResponse, String> {
    let too_large = || format!("{TOO_LARGE}: more than {limit} bytes");
    let mut res = request(client, url, req)
        .send()
        .await
        .map_err(|e| describe(&e))?;
    if res.content_length().is_some_and(|n| n > limit as u64) {
        return Err(too_large());
    }
    let (status, headers) = head_of(&res);
    let mut body = Vec::new();
    while let Some(chunk) = res.chunk().await.map_err(|e| describe(&e))? {
        if body.len() + chunk.len() > limit {
            return Err(too_large());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(OutResponse {
        status,
        headers,
        body,
    })
}

/// A reqwest error without its URL (the URL can carry a query that is not for logs).
fn describe(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        return TIMED_OUT.to_string();
    }
    if e.is_connect() {
        return UNREACHABLE.to_string();
    }
    let text = e.to_string();
    match e.url() {
        Some(url) => text.replace(url.as_str(), "(url)"),
        None => text,
    }
}

/// The value of an `Authorization` header for HTTP basic authentication (RFC 7617).
pub fn basic_auth(user: &str, password: &str) -> String {
    format!(
        "Basic {}",
        super::smtp::base64(format!("{user}:{password}").as_bytes())
    )
}

pub use singularr_sdk::http::encode_component;

enum BoundKey {
    Header {
        id: String,
        base: String,
        key: String,
    },
    Query(Option<String>),
}

struct BoundQuery {
    endpoint: String,
    api_key: Option<BoundKey>,
    outbound: Outbound,
}

#[async_trait]
impl singularr_sdk::http::QueryEndpoint for BoundQuery {
    async fn get(&self, params: &[(&str, String)]) -> Result<OutResponse, OutboundError> {
        self.query(params, false).await
    }
    async fn once(&self, params: &[(&str, String)]) -> Result<OutResponse, OutboundError> {
        self.query(params, true).await
    }
}

impl BoundQuery {
    async fn query(
        &self,
        params: &[(&str, String)],
        once: bool,
    ) -> Result<OutResponse, OutboundError> {
        let mut url = self.endpoint.clone();
        for (index, (key, value)) in params.iter().enumerate() {
            if self.api_key.is_some() && key.eq_ignore_ascii_case("apikey") {
                return Err(OutboundError::AuthorityUnavailable);
            }
            url.push(if index == 0 { '?' } else { '&' });
            url.push_str(&encode_component(key));
            url.push('=');
            url.push_str(&encode_component(value));
        }
        if let Some(BoundKey::Query(Some(key))) = &self.api_key {
            url.push(if params.is_empty() { '?' } else { '&' });
            url.push_str("apikey=");
            url.push_str(&encode_component(key));
        }
        let request = OutRequest::get(&url);
        if once && matches!(self.api_key, Some(BoundKey::Query(_))) {
            return self
                .outbound
                .send_with_retries(request, 4 * 1024 * 1024, false, None)
                .await;
        }
        let reply = if let Some(BoundKey::Header { id, base, key }) = &self.api_key {
            self.outbound
                .admit_integration(&request, id, base, Some(Class::Read))?;
            let mut response = self
                .outbound
                .send_limited(request.header("X-Api-Key", key), 8 * 1024 * 1024)
                .await?;
            response.headers.clear();
            response
        } else if matches!(self.api_key, Some(BoundKey::Query(_))) {
            self.outbound.send_limited(request, 4 * 1024 * 1024).await?
        } else {
            self.outbound.send(request).await?
        };
        expect_ok(&url, &reply)?;
        Ok(reply)
    }
}

#[derive(Clone)]
pub struct Outbound {
    allow: Arc<Allowlist>,
    targets: Targets,
    transport: Arc<dyn Transport>,
    /// The integrations that need a direct connection with an address policy of its own, by label.
    direct: HashMap<String, Arc<dyn Transport>>,
    admission: Option<(String, Arc<dyn DispatchAdmission>)>,
    /// Each integration's guard, by the label it is called under.
    guards: Arc<Mutex<HashMap<String, Arc<Guard>>>>,
}

/// An integration may require a live source generation on every physical call. The
/// returned guard keeps that authority until the transport finishes this attempt.
#[async_trait]
pub trait DispatchAdmission: Send + Sync {
    async fn acquire(&self) -> Option<Box<dyn Send>>;
}

/// What one integration's profile keeps between calls: the calls at once, the next turn and a
/// breaker for each kind of call. The next turn is the rate's or the end of a `Retry-After`, for
/// every kind.
struct Guard {
    /// The label the integration is called under: what a pause names.
    label: String,
    profile: HttpProfile,
    permits: tokio::sync::Semaphore,
    state: Mutex<GuardState>,
}

#[derive(Default)]
struct GuardState {
    /// No call starts before then, whatever its kind.
    next: Option<Instant>,
    /// The breaker of each kind of call, made at its first call.
    kinds: HashMap<CallKind, Breaking>,
}

/// The breaker of one kind of call of an integration.
#[derive(Default)]
struct Breaking {
    /// Calls of the kind that failed in a row.
    failures: u16,
    /// Calls of the kind pause until then.
    open_until: Option<Instant>,
    /// The trial call after a pause is on its way.
    trial: bool,
    /// What the last failure said.
    cause: Option<String>,
}

/// What a call's final outcome is to the breaker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Count {
    /// No connection, a read with no answer in time, or a 502 to 504.
    Failed,
    /// The service answered.
    Answered,
    /// Neither: a connection that broke, an answer too large, an act with no answer in time, or
    /// another 5xx. The count stays as it is.
    Neither,
}

/// The trial call after a pause of its kind while it is on its way. Dropped before it is settled
/// (its caller gave up), it lets the next call of the kind be the trial.
struct Trial<'a> {
    guard: &'a Guard,
    kind: CallKind,
    settled: bool,
}

impl Drop for Trial<'_> {
    fn drop(&mut self) {
        if !self.settled {
            self.guard.state().kind(self.kind).trial = false;
        }
    }
}

impl GuardState {
    /// The breaker of this kind of call.
    fn kind(&mut self, kind: CallKind) -> &mut Breaking {
        self.kinds.entry(kind).or_default()
    }
}

impl Guard {
    fn new(label: &str, profile: HttpProfile) -> Guard {
        Guard {
            label: label.to_string(),
            profile,
            permits: tokio::sync::Semaphore::new(usize::from(profile.in_flight.max(1))),
            state: Mutex::new(GuardState::default()),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, GuardState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// How long the next call waits for its turn: the rate's spacing or a `Retry-After`.
    /// The turn is taken.
    fn turn(&self) -> Duration {
        let mut s = self.state();
        let now = Instant::now();
        let start = s.next.filter(|t| *t > now).unwrap_or(now);
        if let Some(rate) = self.profile.rate {
            s.next = Some(start + rate.per / rate.calls.max(1));
        }
        start.saturating_duration_since(now)
    }

    /// Whether a call of this kind may go: `Some` for the trial after a pause. A pause of its kind
    /// refuses it with the time it has left. A pause of another kind does not.
    fn admit(&self, kind: CallKind) -> Result<Option<Trial<'_>>, OutboundError> {
        let mut state = self.state();
        let s = state.kind(kind);
        let now = Instant::now();
        let paused = |left: Duration, cause: &Option<String>| {
            tracing::warn!(target: "singularr::outbound", integration = %self.label, kind = ?kind, "paused after repeated failures");
            OutboundError::CircuitOpen {
                integration: self.label.clone(),
                kind,
                seconds: left.as_secs().max(1),
                cause: cause.clone().unwrap_or_else(|| "no answer".to_string()),
            }
        };
        match s.open_until {
            Some(until) if now < until => Err(paused(until - now, &s.cause)),
            Some(_) if s.trial => Err(paused(Duration::ZERO, &s.cause)),
            Some(_) => {
                s.trial = true;
                Ok(Some(Trial {
                    guard: self,
                    kind,
                    settled: false,
                }))
            }
            None => Ok(None),
        }
    }

    /// A `Retry-After` defers the next turn.
    fn defer(&self, wait: Duration) {
        let mut s = self.state();
        let until = Instant::now() + wait;
        s.next = Some(s.next.map_or(until, |t| t.max(until)));
    }

    /// What a call's final outcome does to the breaker of its kind: a failure counts toward a
    /// pause (a trial's starts one at once). An answer ends the count and the pause. Neither
    /// leaves them as they are. The other kinds' breakers stay as they are.
    fn settle(
        &self,
        kind: CallKind,
        count: Count,
        cause: Option<String>,
        trial: Option<Trial<'_>>,
    ) {
        let was_trial = trial.is_some();
        if let Some(mut trial) = trial {
            trial.settled = true;
        }
        let mut state = self.state();
        let s = state.kind(kind);
        if was_trial {
            s.trial = false;
        }
        match count {
            Count::Failed => {
                s.failures = s.failures.saturating_add(1);
                s.cause = cause;
                if was_trial || s.failures >= self.profile.breaker.failures {
                    s.open_until = Some(Instant::now() + self.profile.breaker.open_for);
                    metrics::counter!("singularr_outbound_paused_total").increment(1);
                }
            }
            Count::Answered => {
                s.failures = 0;
                s.open_until = None;
                s.cause = None;
            }
            Count::Neither => {}
        }
    }
}

/// A call's outcome for the breaker: how it counts, what it said when it failed, whether a read
/// may be sent again. Only a lost connection, a read with no answer in time and a 502 to 504 count
/// toward a pause. An act with no answer in time may have taken place: it counts as neither.
fn verdict(
    result: &Result<OutResponse, OutboundError>,
    class: Class,
    host: &str,
) -> (Count, Option<String>, bool) {
    match result {
        Ok(res) => match res.status {
            429 => (Count::Answered, None, true),
            502..=504 => (
                Count::Failed,
                Some(format!("{host} answered {}", res.status)),
                true,
            ),
            500..=599 => (Count::Neither, None, false),
            _ => (Count::Answered, None, false),
        },
        Err(e) => {
            let class_of = ConnectorError::from(e);
            let count = match class_of {
                ConnectorError::Unreachable { .. } => Count::Failed,
                ConnectorError::Timeout { .. } if class == Class::Read => Count::Failed,
                _ => Count::Neither,
            };
            let cause = (count == Count::Failed).then(|| e.to_string());
            (count, cause, class_of.retry_read())
        }
    }
}

/// The wait a 429 or a 502 to 504 asked for in its `Retry-After`.
fn asked_wait(result: &Result<OutResponse, OutboundError>) -> Option<Duration> {
    result
        .as_ref()
        .ok()
        .filter(|res| matches!(res.status, 429 | 502..=504))
        .and_then(|res| retry_after(res.header("retry-after")))
}

/// A number drawn evenly from 0 to 1, for the waits between attempts: a fresh one each time.
pub(crate) fn jitter() -> f64 {
    static SEED: AtomicU64 = AtomicU64::new(0);
    let mut x = SEED.load(Ordering::Relaxed);
    if x == 0 {
        x = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(1)
            | 1;
    }
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    SEED.store(x, Ordering::Relaxed);
    (x >> 11) as f64 / (1u64 << 53) as f64
}

/// One reqwest client: a connect timeout, a total timeout, no redirects, and a user agent that
/// names the program. The caller chooses the proxy and DNS settings.
fn reqwest_client(
    builder: reqwest::ClientBuilder,
    timeout: Duration,
) -> Result<reqwest::Client, OutboundError> {
    builder
        .timeout(timeout)
        .connect_timeout(Duration::from_secs(10).min(timeout))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(concat!("singularr/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| OutboundError::Transport {
            host: "(client)".to_string(),
            message: e.to_string(),
        })
}

impl Outbound {
    pub fn with_admission(mut self, label: &str, admission: Arc<dyn DispatchAdmission>) -> Self {
        self.admission = Some((label.to_owned(), admission));
        self
    }
    /// Bind a connector to one configured GET endpoint. Calls go through the same policy,
    /// retry, circuit breaker, logging and limits as any other outbound request.
    pub fn query_endpoint(&self, endpoint: String) -> Arc<dyn singularr_sdk::http::QueryEndpoint> {
        Arc::new(BoundQuery {
            endpoint,
            api_key: None,
            outbound: self.clone(),
        })
    }

    /// A fixed, allowlisted read endpoint with a host-owned API key sent in a header.
    pub fn api_key_endpoint(
        &self,
        id: &str,
        base: &str,
        path: &str,
        key: &str,
    ) -> Arc<dyn singularr_sdk::http::QueryEndpoint> {
        Arc::new(BoundQuery {
            endpoint: format!("{}{path}", base.trim_end_matches('/')),
            api_key: Some(BoundKey::Header {
                id: id.to_string(),
                base: base.to_string(),
                key: key.to_owned(),
            }),
            outbound: self.clone(),
        })
    }

    /// Newznab-compatible services authenticate the fixed endpoint with a query field.
    pub fn feed_endpoint(
        &self,
        endpoint: String,
        key: Option<String>,
    ) -> Arc<dyn singularr_sdk::http::QueryEndpoint> {
        Arc::new(BoundQuery {
            endpoint,
            api_key: Some(BoundKey::Query(key)),
            outbound: self.clone(),
        })
    }

    /// The production client: one reqwest client, a connect timeout, a total timeout, no
    /// redirects, and a user agent that names the program.
    pub fn new(allow: Allowlist, timeout: Duration) -> Result<Self, OutboundError> {
        Ok(Self::with_transport(
            allow,
            Arc::new(ReqwestTransport {
                client: reqwest_client(reqwest::Client::builder(), timeout)?,
                timeout,
            }),
        ))
    }

    /// Route calls admitted under this integration's label through its resolver. Proxies
    /// would resolve the endpoint themselves, so this client connects directly.
    pub fn with_direct_resolver(
        mut self,
        label: &str,
        timeout: Duration,
        resolver: impl reqwest::dns::Resolve + 'static,
    ) -> Result<Self, OutboundError> {
        let builder = reqwest::Client::builder().no_proxy().dns_resolver(resolver);
        let direct = ReqwestTransport {
            client: reqwest_client(builder, timeout)?,
            timeout,
        };
        self.direct.insert(label.to_owned(), Arc::new(direct));
        Ok(self)
    }

    /// The same way out held to another allowlist, for a connection that is tried before it is
    /// saved: no direct connections, and no admission of the running one's.
    pub fn relisted(&self, allow: Allowlist) -> Self {
        Self::with_transport(allow, self.transport.clone())
    }

    /// A client for one address of this machine and one GET there, past any proxy: a proxy
    /// in the environment (`HTTP_PROXY`, common beside a VPN container) would otherwise carry a
    /// call to 127.0.0.1. The address is an IP literal: loopback, or one this machine holds.
    /// One read-only rule lists it with the one GET. Every other path and host is refused.
    /// `singularrd health` asks its own server through it.
    pub fn direct(
        label: &str,
        base: &str,
        get: &str,
        timeout: Duration,
    ) -> Result<Self, OutboundError> {
        let url = Url::parse(base).map_err(|_| OutboundError::BadUrl(base.to_string()))?;
        let ip = url
            .host_str()
            .map(|host| host.trim_start_matches('[').trim_end_matches(']'))
            .and_then(|host| host.parse::<std::net::IpAddr>().ok());
        // An address this machine holds is one a socket binds to.
        let local =
            ip.is_some_and(|ip| ip.is_loopback() || std::net::UdpSocket::bind((ip, 0)).is_ok());
        if !local {
            return Err(OutboundError::BadUrl(format!(
                "{base} (not an address of this machine)"
            )));
        }
        let mut allow = Allowlist::default();
        allow.allow_integration(label, base, Calls::default().get(get))?;
        Ok(Self::with_transport(
            allow,
            Arc::new(ReqwestTransport {
                client: reqwest_client(reqwest::Client::builder().no_proxy(), timeout)?,
                timeout,
            }),
        ))
    }

    /// A client over another transport (recorded answers in tests).
    pub fn with_transport(allow: Allowlist, transport: Arc<dyn Transport>) -> Self {
        Outbound {
            allow: Arc::new(allow),
            targets: Targets::default(),
            transport,
            direct: HashMap::new(),
            admission: None,
            guards: Arc::default(),
        }
    }

    pub fn allowlist(&self) -> &Allowlist {
        &self.allow
    }

    /// The addresses notification channels post to.
    pub fn targets(&self) -> &Targets {
        &self.targets
    }

    /// Who the host of this URL is listed as: the label of the rule a call there goes by (an
    /// integration, a metadata provider, one of Singularr's own services), else of a rule at its
    /// origin. `None` for an origin without a rule.
    pub fn listed(&self, url: &str) -> Option<String> {
        self.allow.listed(url)
    }

    /// The whole decision for one call, pure. A host with a rule is judged by its rule alone
    /// ([`Allowlist::check_call`]). A call to any other host passes only as a POST to the
    /// exact address of a target.
    pub fn check(&self, method: Method, url: &str, body: &Body) -> Result<Checked, OutboundError> {
        self.check_under(method, url, body, None)
    }

    /// [`Outbound::check`], a call to a host without a rule passing only as the target listed
    /// under `key`: a channel's call goes under its own label, whatever else is listed at the
    /// same address. A call made under the key of an address that is read ([`Target::read`]) is
    /// that target's, whatever rule its host has: an indexer manager's rule lists its API alone,
    /// and a release's file lies beside it.
    fn check_under(
        &self,
        method: Method,
        url: &str,
        body: &Body,
        key: Option<&str>,
    ) -> Result<Checked, OutboundError> {
        if let Some((url, target)) = key
            .and_then(|key| Some((key, Url::parse(url).ok()?)))
            .and_then(|(key, url)| Some((self.targets.taking(key, method, &url)?, url)))
            .filter(|(target, _)| target.is_read() && matches!(body, Body::None))
            .map(|(target, url)| (url, target))
        {
            return Ok(Checked {
                url,
                waits: target.waits().to_string(),
                label: target.label,
                target: true,
                class: Class::Own,
            });
        }
        match self.allow.classify(method, url, body) {
            Ok((url, rule, class)) => Ok(Checked {
                url,
                label: rule.label.clone(),
                waits: rule.label.clone(),
                target: false,
                class,
            }),
            Err(OutboundError::HostNotAllowed { host }) => {
                let found = Url::parse(url).ok().and_then(|mut asked| {
                    asked.set_fragment(None);
                    match key {
                        Some(key) => self.targets.taking(key, method, &asked),
                        None => self.targets.find(method, &asked),
                    }
                    .map(|target| (asked, target))
                });
                match found {
                    Some((url, target)) => Ok(Checked {
                        url,
                        waits: target.waits().to_string(),
                        label: target.label,
                        target: true,
                        class: Class::Own,
                    }),
                    None => Err(OutboundError::HostNotAllowed { host }),
                }
            }
            Err(e) => Err(e),
        }
    }

    /// Check, send, log. A status outside 2xx is returned, not turned into an error; use
    /// [`Outbound::get_json`] when only a 2xx answer is useful. A read that fails as its
    /// profile says is sent again. An act is sent once. The call's final outcome counts once
    /// toward a pause of its integration.
    pub async fn send(&self, req: OutRequest) -> Result<OutResponse, OutboundError> {
        self.send_limited(req, usize::MAX).await
    }

    /// Apply a smaller streaming response limit for a particular read, while retaining the
    /// connector's own ceiling, admission, retries and transport.
    pub async fn send_limited(
        &self,
        req: OutRequest,
        max_body: usize,
    ) -> Result<OutResponse, OutboundError> {
        self.send_with_retries(req, max_body, true, None).await
    }

    /// The addresses a host name resolves to at `port`, by the transport's resolver.
    pub async fn resolve(
        &self,
        host: &str,
        port: u16,
    ) -> Result<Vec<std::net::SocketAddr>, String> {
        self.transport.resolve(host, port).await
    }

    /// [`Outbound::send`] to the URL's host at these addresses only, those its caller judged,
    /// as the target listed under `key` (its label, its waits). The same guard, log and count.
    pub async fn send_pinned(
        &self,
        req: OutRequest,
        addrs: &[std::net::SocketAddr],
        key: &str,
    ) -> Result<OutResponse, OutboundError> {
        self.send_with_retries(req, usize::MAX, true, Some((addrs, key)))
            .await
    }

    /// Forget the waits kept under `name`: those of a target made for one call (a test's) are
    /// not kept.
    pub fn forget(&self, name: &str) {
        self.guards
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(name);
    }

    /// How long a call whose waits are kept under `name` (its label, or a target's own) would
    /// wait now for its turn (a `Retry-After`, the rate's spacing); zero when it would go at
    /// once. The turn is not taken.
    pub fn turn_in(&self, name: &str) -> Duration {
        let guard = self
            .guards
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(name)
            .cloned();
        guard
            .and_then(|g| g.state().next)
            .map_or(Duration::ZERO, |next| {
                next.saturating_duration_since(Instant::now())
            })
    }

    async fn send_with_retries(
        &self,
        req: OutRequest,
        max_body: usize,
        retry_reads: bool,
        pin: Option<(&[std::net::SocketAddr], &str)>,
    ) -> Result<OutResponse, OutboundError> {
        let checked = self.admit(&req, pin.map(|(_, key)| key))?;
        let pin = pin.map(|(addrs, _)| addrs);
        let guard = self.guard(&checked.waits);
        // A notification's post and a call of Singularr's own count toward no pause. Their
        // callers have their own attempts.
        let breaks = checked.class != Class::Own;
        self.wait(guard.turn()).await;
        let trial = if breaks { guard.admit(req.kind)? } else { None };
        // A read is sent again after a failure. A trial, a long call, an act and a call of
        // Singularr's own go once.
        let again =
            retry_reads && checked.class == Class::Read && req.timeout.is_none() && trial.is_none();
        let attempts = if again {
            u32::from(guard.profile.retry.attempts.max(1))
        } else {
            1
        };
        let host = checked.url.host_str().unwrap_or_default().to_string();
        let mut attempt = 0;
        loop {
            if attempt > 0 {
                self.wait(guard.turn()).await;
            }
            let permit = guard.permits.acquire().await.ok();
            let result = self
                .dispatch(
                    &req,
                    &checked,
                    Sink::Capped(pin),
                    max_body.min(guard.profile.max_body),
                    attempt,
                    None,
                )
                .await;
            drop(permit);
            let (count, cause, retry) = verdict(&result, checked.class, &host);
            let asked = asked_wait(&result);
            if let Some(wait) = asked {
                guard.defer(wait);
            }
            attempt += 1;
            if retry && attempt < attempts {
                metrics::counter!("singularr_outbound_retries_total", "target" => checked.label.clone())
                    .increment(1);
                // A `Retry-After` is the next turn. Otherwise a random wait.
                if asked.is_none() {
                    self.wait(guard.profile.retry.delay(attempt, jitter()))
                        .await;
                }
                continue;
            }
            if breaks {
                guard.settle(req.kind, count, cause, trial);
            }
            return result;
        }
    }

    /// [`Outbound::send`] for an act judged once more after its waits: once its turn (a rate, a
    /// `Retry-After`) and its slot are taken, the access switch and then `check` decide, right
    /// before it goes out. What the check holds it keeps until its caller lets it go. Refused
    /// then, nothing is sent: the switch's refusal, or [`OutboundError::AuthorityUnavailable`] for
    /// the check's. Sent once.
    pub async fn send_checked(
        &self,
        req: OutRequest,
        check: &dyn SendCheck,
    ) -> Result<OutResponse, OutboundError> {
        let checked = self.admit(&req, None)?;
        let guard = self.guard(&checked.waits);
        let breaks = checked.class != Class::Own;
        self.wait(guard.turn()).await;
        let trial = if breaks { guard.admit(req.kind)? } else { None };
        let permit = guard.permits.acquire().await.ok();
        // The waits are over: what they may have changed is read again.
        let checked = self.admit(&req, None)?;
        if !check.allows().await {
            return Err(OutboundError::AuthorityUnavailable);
        }
        let result = self
            .dispatch(
                &req,
                &checked,
                Sink::Capped(None),
                guard.profile.max_body,
                0,
                Some(check),
            )
            .await;
        drop(permit);
        let host = checked.url.host_str().unwrap_or_default();
        let (count, cause, _) = verdict(&result, checked.class, host);
        if let Some(wait) = asked_wait(&result) {
            guard.defer(wait);
        }
        if breaks {
            guard.settle(req.kind, count, cause, trial);
        }
        result
    }

    /// [`Outbound::send`] for a file too large to hold: the same check, guard, log and count,
    /// sent once. A 2xx answer's body is written into `sink` as it arrives. The answer comes back
    /// without it.
    pub async fn send_into(
        &self,
        req: OutRequest,
        sink: &mut (dyn std::io::Write + Send),
    ) -> Result<OutResponse, OutboundError> {
        let checked = self.admit(&req, None)?;
        let guard = self.guard(&checked.waits);
        let breaks = checked.class != Class::Own;
        self.wait(guard.turn()).await;
        let trial = if breaks { guard.admit(req.kind)? } else { None };
        let permit = guard.permits.acquire().await.ok();
        let result = self
            .dispatch(&req, &checked, Sink::Into(sink), usize::MAX, 0, None)
            .await;
        drop(permit);
        let host = checked.url.host_str().unwrap_or_default();
        let (count, cause, _) = verdict(&result, checked.class, host);
        if let Some(wait) = asked_wait(&result) {
            guard.defer(wait);
        }
        if breaks {
            guard.settle(req.kind, count, cause, trial);
        }
        result
    }

    /// The guard of the integration listed under `label`, made with its profile at its first
    /// call.
    fn guard(&self, label: &str) -> Arc<Guard> {
        let mut guards = self.guards.lock().unwrap_or_else(PoisonError::into_inner);
        guards
            .entry(label.to_string())
            .or_insert_with(|| Arc::new(Guard::new(label, self.allow.profile_of(label))))
            .clone()
    }

    /// Wait this long before a call: slept through, or kept by a transport that keeps its
    /// waits (the recorded one).
    async fn wait(&self, wait: Duration) {
        if wait.is_zero() {
            return;
        }
        self.transport.waited(wait);
        if self.transport.sleeps() {
            tokio::time::sleep(wait).await;
        }
    }

    /// Bind a credential to the configured integration before attaching it.
    /// A matching label alone can name another path or an unrestricted service.
    /// The sender checks access again after any wait and at dispatch.
    pub fn admit_integration(
        &self,
        req: &OutRequest,
        integration: &str,
        base: &str,
        expected: Option<Class>,
    ) -> Result<(), OutboundError> {
        self.allow
            .classify(req.method, &req.url, &req.body)
            .and_then(|(_, rule, class)| {
                if class != Class::Own
                    && expected.is_none_or(|required| class == required)
                    && rule.label == integration
                    && self.allow.registered_at(base, rule)
                {
                    Ok(())
                } else {
                    Err(OutboundError::AuthorityUnavailable)
                }
            })
            .inspect_err(|e| Self::refused(req.method, e))
    }

    /// Provider credentials are limited to built-in provider reads. Reject a
    /// more specific integration path even if it uses the same label.
    pub fn admit_provider(&self, req: &OutRequest, id: &str) -> Result<(), OutboundError> {
        self.admit_provider_as(req, id, Class::Read)
    }

    /// [`Outbound::admit_provider`] for one of the provider's acts, while it is allowed.
    pub fn admit_provider_as(
        &self,
        req: &OutRequest,
        id: &str,
        expected: Class,
    ) -> Result<(), OutboundError> {
        self.allow
            .classify(req.method, &req.url, &req.body)
            .and_then(|(_, rule, class)| {
                if class == expected && rule.is_provider(id) {
                    Ok(())
                } else {
                    Err(OutboundError::AuthorityUnavailable)
                }
            })
            .inspect_err(|e| Self::refused(req.method, e))
    }

    fn refused(method: Method, error: &OutboundError) {
        tracing::warn!(target: "singularr::outbound", method = method.as_str(), error = %error, "refused");
        metrics::counter!("singularr_outbound_refused_total").increment(1);
    }

    /// Check the call against a named target when supplied. Count each refusal once.
    fn admit(&self, req: &OutRequest, key: Option<&str>) -> Result<Checked, OutboundError> {
        self.check_under(req.method, &req.url, &req.body, key)
            .inspect_err(|e| Self::refused(req.method, e))
    }

    /// Send a checked call, then log and count what came back.
    async fn dispatch(
        &self,
        req: &OutRequest,
        checked: &Checked,
        sink: Sink<'_>,
        max_body: usize,
        attempt: u32,
        check: Option<&dyn SendCheck>,
    ) -> Result<OutResponse, OutboundError> {
        let host = checked.url.host_str().unwrap_or_default().to_string();
        let path = if checked.target {
            TARGET_ADDRESS.to_string()
        } else if checked.label == singularr_sdk::subtitles::OPENSUBTITLES_FILES {
            // Whoever has the address can read the file for some hours.
            "(subtitle file)".to_string()
        } else {
            checked.url.path().to_string()
        };
        let label = checked.label.clone();
        let _authority = match &self.admission {
            Some((id, admission)) if !checked.target && id == &label => Some(
                admission
                    .acquire()
                    .await
                    .ok_or(OutboundError::AuthorityUnavailable)?,
            ),
            _ => None,
        };
        // Caller validation and dispatch admission can both wait. Recheck
        // the live grant on the exact route after both, before handing an
        // action to the transport. Reads and notification targets have no
        // action grant.
        if matches!(checked.class, Class::Act(_)) {
            self.admit(req, None)?;
        }
        if check.is_some_and(|caller| !caller.granted_at_dispatch()) {
            return Err(OutboundError::AuthorityUnavailable);
        }
        let transport = match self.direct.get(&label) {
            Some(direct) if !checked.target => direct,
            _ => &self.transport,
        };
        let started = Instant::now();
        let result = match sink {
            Sink::Into(sink) => transport.send_into(checked.url.clone(), req, sink).await,
            Sink::Capped(Some(addrs)) => {
                transport
                    .send_pinned(checked.url.clone(), req, max_body, addrs)
                    .await
            }
            Sink::Capped(None) => {
                transport
                    .send_capped(checked.url.clone(), req, max_body)
                    .await
            }
        };
        let ms = started.elapsed().as_millis() as u64;
        match result {
            Ok(res) => {
                tracing::info!(
                    target: "singularr::outbound",
                    method = req.method.as_str(),
                    host = %host,
                    path = %path,
                    status = res.status,
                    ms,
                    attempt,
                    "{label}"
                );
                metrics::counter!(
                    "singularr_outbound_requests_total",
                    "target" => label,
                    "status" => res.status.to_string()
                )
                .increment(1);
                Ok(res)
            }
            Err(message) => {
                // A target's address holds its secret: no failure's words may name it.
                let message = if checked.target {
                    message.replace(checked.url.as_str(), TARGET_ADDRESS)
                } else {
                    message
                };
                macro_rules! note {
                    ($level:ident) => {
                        tracing::$level!(
                            target: "singularr::outbound",
                            method = req.method.as_str(),
                            host = %host,
                            path = %path,
                            ms,
                            attempt,
                            error = %message,
                            "{label}"
                        )
                    };
                }
                if self.allow.profile_of(&label).silence_expected {
                    note!(debug);
                } else {
                    note!(warn);
                }
                metrics::counter!(
                    "singularr_outbound_requests_total",
                    "target" => label,
                    "status" => "error"
                )
                .increment(1);
                if message.starts_with(TOO_LARGE) {
                    return Err(OutboundError::TooLarge {
                        host,
                        limit: max_body,
                    });
                }
                Err(OutboundError::Transport { host, message })
            }
        }
    }

    /// GET a URL and read a 2xx JSON answer.
    pub async fn get_json<T: serde::de::DeserializeOwned>(
        &self,
        url: &str,
        headers: &[(&str, &str)],
    ) -> Result<T, OutboundError> {
        let mut req = OutRequest::get(url);
        for (n, v) in headers {
            req = req.header(n, *v);
        }
        let res = self.send(req).await?;
        expect_ok(url, &res)?;
        res.json()
    }
}

/// Turn a status outside 2xx into an error that names the host and path.
pub fn expect_ok(url: &str, res: &OutResponse) -> Result<(), OutboundError> {
    if res.ok() {
        return Ok(());
    }
    let parsed = Url::parse(url).ok();
    Err(OutboundError::Status {
        host: parsed
            .as_ref()
            .and_then(|u| u.host_str())
            .unwrap_or_default()
            .to_string(),
        path: parsed.map(|u| u.path().to_string()).unwrap_or_default(),
        status: res.status,
    })
}

#[cfg(test)]
mod tests {
    use super::recorded::Recorded;
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::sync::atomic::Ordering::SeqCst;

    #[tokio::test]
    async fn registered_indexers_cannot_supply_their_own_credentials() {
        let mut allow = Allowlist::default();
        let base = "https://feeds.invalid";
        allow
            .allow_integration("indexer", base, Calls::default().get("/api"))
            .unwrap();
        let recorded = Recorded::new();
        let out = Outbound::with_transport(allow, recorded.clone());
        for reader in [
            out.api_key_endpoint("indexer", base, "/api", "host"),
            out.feed_endpoint(format!("{base}/api"), Some("host".into())),
            out.feed_endpoint(format!("{base}/api"), None),
        ] {
            let params = [("ApiKey", "adapter".to_string())];
            assert!(matches!(
                reader.get(&params).await,
                Err(OutboundError::AuthorityUnavailable)
            ));
            assert!(matches!(
                reader.once(&params).await,
                Err(OutboundError::AuthorityUnavailable)
            ));
        }
        assert!(recorded.calls_sent().is_empty());
    }

    #[tokio::test]
    async fn only_the_selected_integration_uses_the_direct_resolver() {
        use reqwest::dns::{Name, Resolve, Resolving};
        use std::sync::atomic::AtomicBool;

        struct Denied(Arc<AtomicBool>);
        impl Resolve for Denied {
            fn resolve(&self, name: Name) -> Resolving {
                assert_eq!(name.as_str(), "media.invalid");
                self.0.store(true, Ordering::Relaxed);
                Box::pin(async { Err(std::io::Error::other("fixture refused address").into()) })
            }
        }

        let mut allow = allow();
        allow
            .allow_integration("media", "http://media.invalid", Calls::default().get("/"))
            .unwrap();
        let recorded = Recorded::new();
        recorded.answer(Method::Get, "/api/v3/tag", 200, "[]");
        let called = Arc::new(AtomicBool::new(false));
        let out = Outbound::with_transport(allow, recorded.clone())
            .with_direct_resolver("media", Duration::from_secs(2), Denied(called.clone()))
            .unwrap();
        let other = out
            .send(OutRequest::get("http://192.0.2.61:7979/api/v3/tag"))
            .await
            .unwrap();
        assert_eq!(other.status, 200);
        assert!(!called.load(Ordering::Relaxed));
        let req = OutRequest::get("http://media.invalid/").timeout(Duration::from_secs(2));
        assert!(out.send(req).await.is_err());
        assert!(called.load(Ordering::Relaxed));
        assert_eq!(recorded.methods_seen(), vec![Method::Get]);
    }

    fn allow() -> Allowlist {
        let mut a = Allowlist::with_metadata_providers();
        a.allow_engine("radarr", "http://192.0.2.61:7979", &[])
            .unwrap();
        a.allow_engine("sonarr", "http://192.0.2.61:8989/", &[])
            .unwrap();
        a.allow_engine(
            "qbittorrent",
            "http://192.0.2.62:8080",
            &["/api/v2/auth/login"],
        )
        .unwrap();
        a
    }

    #[tokio::test]
    async fn a_refused_call_never_reaches_the_transport() {
        let recorded = Recorded::new();
        recorded.answer(
            Method::Get,
            "/api/v3/system/status",
            200,
            r#"{"version":"5"}"#,
        );
        let out = Outbound::with_transport(allow(), recorded.clone());
        let err = out
            .send(OutRequest::post(
                "http://192.0.2.61:7979/api/v3/command",
                Body::Json(r#"{"name":"RescanMovie"}"#.into()),
            ))
            .await
            .unwrap_err();
        assert!(matches!(err, OutboundError::NotListed { .. }));
        assert!(err.to_string().contains("not a listed call"));
        let err = out
            .send(OutRequest::get("https://example.org/x"))
            .await
            .unwrap_err();
        assert!(matches!(err, OutboundError::HostNotAllowed { .. }));
        assert!(recorded.seen.lock().unwrap().is_empty(), "nothing was sent");

        let v: serde_json::Value = out
            .get_json(
                "http://192.0.2.61:7979/api/v3/system/status",
                &[("X-Api-Key", "k")],
            )
            .await
            .unwrap();
        assert_eq!(v["version"], "5");
        assert_eq!(recorded.methods_seen(), vec![Method::Get]);
    }

    #[tokio::test]
    async fn a_streamed_answer_is_checked_like_any_call() {
        let recorded = Recorded::new();
        recorded.answer(
            Method::Get,
            "/api/v3/system/status",
            200,
            r#"{"version":"5"}"#,
        );
        recorded.answer(Method::Get, "/api/v3/missing", 404, "gone");
        let out = Outbound::with_transport(allow(), recorded.clone());
        // Refused before a byte is sent, and nothing written.
        let mut sink = Vec::new();
        let err = out
            .send_into(OutRequest::get("https://example.org/x"), &mut sink)
            .await
            .unwrap_err();
        assert!(matches!(err, OutboundError::HostNotAllowed { .. }));
        assert!(sink.is_empty() && recorded.methods_seen().is_empty());
        // A 2xx answer's body goes to the sink and not into the answer; another answer keeps
        // its body and writes nothing.
        let res = out
            .send_into(
                OutRequest::get("http://192.0.2.61:7979/api/v3/system/status"),
                &mut sink,
            )
            .await
            .unwrap();
        assert_eq!((res.status, res.body.is_empty()), (200, true));
        assert_eq!(sink, br#"{"version":"5"}"#);
        let mut none = Vec::new();
        let missing = out
            .send_into(
                OutRequest::get("http://192.0.2.61:7979/api/v3/missing"),
                &mut none,
            )
            .await
            .unwrap();
        assert_eq!(
            (missing.status, missing.body.as_slice()),
            (404, &b"gone"[..])
        );
        assert!(none.is_empty());
    }

    #[test]
    fn components_are_percent_encoded() {
        assert_eq!(encode_component("a b&c=d/é"), "a%20b%26c%3Dd%2F%C3%A9");
        assert_eq!(encode_component("Movie.2004-GRP"), "Movie.2004-GRP");
    }

    #[test]
    fn basic_authentication_is_the_user_and_password_in_base64() {
        assert_eq!(basic_auth("fxuser", "fxpass"), "Basic Znh1c2VyOmZ4cGFzcw==");
    }

    const WORKER: &str = "http://10.0.0.60:8265";
    const BRIDGE: &str = "http://10.0.0.60:8787";

    /// A worker whose records are asked with POST, and a bridge that takes one act.
    fn integrations() -> Allowlist {
        let mut a = allow();
        a.allow_integration(
            "worker",
            WORKER,
            Calls::default()
                .read_when(
                    Method::Post,
                    "/api/v2/cruddb",
                    "/data/mode",
                    &["getAll", "getById"],
                )
                .read(Method::Post, "/api/v2/client/status-tables"),
        )
        .unwrap();
        a.allow_integration(
            "bridge",
            BRIDGE,
            Calls::default().act("send", Method::Post, "/stage"),
        )
        .unwrap();
        a
    }

    fn json(text: &str) -> Body {
        Body::Json(text.to_string())
    }

    #[tokio::test]
    async fn the_transport_is_reached_by_reads_and_by_allowed_acts_only() {
        let recorded = Recorded::new();
        recorded.answer_body(Method::Post, "/api/v2/cruddb", "Flows", 200, r#"["flows"]"#);
        recorded.answer_body(
            Method::Post,
            "/api/v2/cruddb",
            "Library",
            200,
            r#"["libraries"]"#,
        );
        recorded.answer(Method::Post, "/api/v2/cruddb", 200, "");
        recorded.answer(Method::Post, "/stage", 201, r#"{"staged": true}"#);
        let allow = integrations();
        let switch = allow.switch("bridge").unwrap();
        let out = Outbound::with_transport(allow, recorded.clone());
        let ask = |collection: &str, mode: &str| {
            OutRequest::post(
                format!("{WORKER}/api/v2/cruddb"),
                json(&format!(
                    r#"{{"data": {{"collection": "{collection}", "mode": "{mode}"}}}}"#
                )),
            )
        };
        // Each question gets the answer recorded for its body, else the one for any body.
        let libraries = out.send(ask("LibrarySettingsJSONDB", "getAll")).await;
        assert_eq!(libraries.unwrap().text(), r#"["libraries"]"#);
        let flows = out.send(ask("FlowsJSONDB", "getAll")).await.unwrap();
        assert_eq!(flows.text(), r#"["flows"]"#);
        let other = out.send(ask("FileJSONDB", "getById")).await.unwrap();
        assert!(other.ok() && other.body.is_empty());
        let refused = out.send(ask("FileJSONDB", "removeOne")).await;
        assert!(matches!(refused, Err(OutboundError::NotListed { .. })));
        let stage = || {
            OutRequest::post(
                format!("{BRIDGE}/stage"),
                json(r#"{"path": "/library/a.mkv", "flow": "convert"}"#),
            )
            .header("Authorization", "Bearer k")
        };
        let refused = out.send(stage()).await;
        assert!(matches!(refused, Err(OutboundError::NotAllowed { .. })));
        assert_eq!(recorded.methods_seen(), vec![Method::Post; 3], "the reads");
        switch.set(Access::Act);
        assert_eq!(out.send(stage()).await.unwrap().status, 201);
        // What was sent is on record with its headers and its body.
        let sent = recorded.calls_sent();
        assert_eq!(sent.len(), 4);
        let last = &sent[3];
        assert_eq!(
            (last.method, last.url.as_str()),
            (Method::Post, "http://10.0.0.60:8787/stage")
        );
        assert_eq!(
            last.headers,
            vec![("Authorization".to_string(), "Bearer k".to_string())]
        );
        assert!(matches!(&last.body, Body::Json(text) if text.contains("convert")));
    }

    /// A checked act is judged again once its waits are over: the switch, then the caller's own
    /// check, right before the call. Either one refuses it, and nothing is sent.
    #[tokio::test]
    async fn a_checked_act_is_judged_again_once_its_waits_are_over() {
        struct Check {
            recorded: Arc<Recorded>,
            allows: bool,
            /// How many waits the sender had taken each time the check was asked.
            asked: Mutex<Vec<usize>>,
        }
        #[async_trait]
        impl SendCheck for Check {
            async fn allows(&self) -> bool {
                let waits = self.recorded.waits().len();
                self.asked
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(waits);
                self.allows
            }
        }
        let recorded = Recorded::new();
        recorded.answer_once(Method::Post, "/stage", 429, "", &[("retry-after", "30")]);
        recorded.answer(Method::Post, "/stage", 201, r#"{"staged": true}"#);
        let allow = integrations();
        let switch = allow.switch("bridge").unwrap();
        switch.set(Access::Act);
        let out = Outbound::with_transport(allow, recorded.clone());
        let stage = || {
            OutRequest::post(
                format!("{BRIDGE}/stage"),
                json(r#"{"path": "/library/a.mkv", "flow": "convert"}"#),
            )
        };
        let check = |allows: bool| Check {
            recorded: recorded.clone(),
            allows,
            asked: Mutex::new(Vec::new()),
        };
        let yes = check(true);
        // The 429 asks the next call to wait 30 s. The next call is checked once that wait is
        // taken.
        assert_eq!(out.send_checked(stage(), &yes).await.unwrap().status, 429);
        assert_eq!(out.send_checked(stage(), &yes).await.unwrap().status, 201);
        let waits = recorded.waits();
        assert!(
            waits.len() == 1 && waits[0] > Duration::from_secs(29),
            "{waits:?}"
        );
        assert_eq!(*yes.asked.lock().unwrap(), vec![0, 1]);
        // A check that refuses sends nothing.
        let no = check(false);
        let refused = out.send_checked(stage(), &no).await;
        assert!(matches!(refused, Err(OutboundError::AuthorityUnavailable)));
        assert_eq!(no.asked.lock().unwrap().len(), 1);
        assert_eq!(recorded.calls_sent().len(), 2);
        // Read-only, the switch refuses it, and the check is not asked.
        switch.set(Access::Read);
        let refused = out.send_checked(stage(), &yes).await;
        assert!(matches!(refused, Err(OutboundError::NotAllowed { .. })));
        assert_eq!(yes.asked.lock().unwrap().len(), 2);
        assert_eq!(recorded.calls_sent().len(), 2);
    }

    #[tokio::test]
    async fn a_revocation_during_dispatch_admission_keeps_the_action_local() {
        struct Revoke(AccessSwitch);
        #[async_trait]
        impl DispatchAdmission for Revoke {
            async fn acquire(&self) -> Option<Box<dyn Send>> {
                self.0.set(Access::Read);
                Some(Box::new(()))
            }
        }
        let recorded = Recorded::new();
        let allow = integrations();
        let switch = allow.switch("bridge").unwrap();
        switch.set(Access::Act);
        let out = Outbound::with_transport(allow, recorded.clone())
            .with_admission("bridge", Arc::new(Revoke(switch)));
        let stage = OutRequest::post(
            format!("{BRIDGE}/stage"),
            json(r#"{"path": "/library/a.mkv", "flow": "convert"}"#),
        );
        assert!(matches!(
            out.send(stage).await,
            Err(OutboundError::NotAllowed { .. })
        ));
        assert!(recorded.calls_sent().is_empty());
    }

    #[tokio::test]
    async fn a_call_that_gets_no_answer_in_time_says_so() {
        let recorded = Recorded::new();
        recorded.answer(Method::Get, "/api/v3/movie", 200, "[]");
        // The answer recorded last for a call is the one it gets: here, none.
        recorded.fail(Method::Get, "/api/v3/movie", TIMED_OUT);
        recorded.fail(
            Method::Get,
            "/api/v3/tag",
            "connection refused or unreachable",
        );
        let out = Outbound::with_transport(allow(), recorded.clone());
        let at = |path: &str| OutRequest::get(format!("http://192.0.2.61:7979/api/v3{path}"));
        let late = out.send(at("/movie")).await.unwrap_err();
        assert!(late.timed_out(), "{late}");
        assert_eq!(late.to_string(), "192.0.2.61 did not answer: timed out");
        let down = out.send(at("/tag")).await.unwrap_err();
        assert!(matches!(down, OutboundError::Transport { .. }) && !down.timed_out());
        // The read that reached no one went three times in all. The one that timed out went once.
        // A call that never left is no late answer.
        let refused = out
            .send(OutRequest::post(
                "http://192.0.2.61:7979/api/v3/movie",
                Body::None,
            ))
            .await
            .unwrap_err();
        assert!(matches!(refused, OutboundError::NotListed { .. }) && !refused.timed_out());
        assert_eq!(recorded.methods_seen(), vec![Method::Get; 4]);
    }

    /// A listener on 127.0.0.1 that answers every request with `answer`, and counts the requests
    /// that reached it.
    async fn listener(answer: String) -> (std::net::SocketAddr, Arc<AtomicUsize>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = socket.local_addr().unwrap();
        let seen = Arc::new(AtomicUsize::new(0));
        let counted = seen.clone();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = socket.accept().await {
                let mut head = Vec::new();
                let mut buf = [0u8; 1024];
                while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => head.extend_from_slice(&buf[..n]),
                    }
                }
                counted.fetch_add(1, SeqCst);
                let _ = stream.write_all(answer.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
        });
        (addr, seen)
    }

    const ANSWERED: &str = "HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok";

    fn real() -> ReqwestTransport {
        let timeout = Duration::from_secs(5);
        ReqwestTransport {
            client: reqwest_client(reqwest::Client::builder().no_proxy(), timeout).unwrap(),
            timeout,
        }
    }

    fn posted(url: &Url) -> OutRequest {
        OutRequest::post(url.as_str(), Body::Json("{}".into()))
    }

    /// The real way out sends a pinned call to the addresses judged and to no other: a name that
    /// never resolves reaches the listener it is pinned to (with its closing dot too), a closed
    /// port fails without the name being asked for, a redirect is not followed, and a proxy is
    /// not used.
    #[tokio::test]
    async fn a_pinned_call_goes_to_its_addresses_only() {
        let t = real();
        let at = |addr: std::net::SocketAddr| {
            Url::parse(&format!("http://pinned.invalid:{}/hook", addr.port())).unwrap()
        };
        let (first, reached) = listener(ANSWERED.to_string()).await;
        let res = t
            .send_pinned(at(first), &posted(&at(first)), 1024, &[first])
            .await
            .unwrap();
        assert_eq!((res.status, res.body.as_slice()), (200, b"ok".as_slice()));
        assert_eq!(reached.load(SeqCst), 1);
        // With its closing dot the name is pinned as written: it is not looked up again.
        let dotted = Url::parse(&format!("http://pinned.invalid.:{}/hook", first.port())).unwrap();
        let res = t
            .send_pinned(dotted.clone(), &posted(&dotted), 1024, &[first])
            .await
            .unwrap();
        assert_eq!((res.status, reached.load(SeqCst)), (200, 2));

        let closed = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let refused = t
            .send_pinned(at(closed), &posted(&at(closed)), 1024, &[closed])
            .await;
        assert!(refused.is_err(), "{refused:?}");

        let (second, followed) = listener(ANSWERED.to_string()).await;
        let (moved, _) = listener(format!(
            "HTTP/1.1 302 Found\r\nlocation: http://127.0.0.1:{}/\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
            second.port()
        ))
        .await;
        let res = t
            .send_pinned(at(moved), &posted(&at(moved)), 1024, &[moved])
            .await
            .unwrap();
        assert_eq!((res.status, followed.load(SeqCst)), (302, 0));

        let (proxy, proxied) = listener(ANSWERED.to_string()).await;
        let builder = reqwest::Client::builder()
            .proxy(reqwest::Proxy::all(format!("http://{proxy}")).unwrap());
        let client = pinned_client(builder, &at(first), &[first], Duration::from_secs(5)).unwrap();
        let res = capped(&client, at(first), &posted(&at(first)), 1024)
            .await
            .unwrap();
        assert_eq!(
            (res.status, proxied.load(SeqCst), reached.load(SeqCst)),
            (200, 0, 3)
        );
    }

    /// The system's resolver reads an IPv4 address written in octal, in hex or as one number
    /// without asking anyone: a mail server named so is judged as the address it names.
    #[tokio::test]
    async fn the_resolver_reads_numeric_forms_as_their_address() {
        for written in ["0177.0.0.1", "0x7f.1", "2130706433"] {
            let found = real().resolve(written, 25).await.unwrap();
            assert_eq!(
                found,
                vec![std::net::SocketAddr::from(([127, 0, 0, 1], 25))],
                "{written}"
            );
        }
    }

    /// A transport that does not connect by address itself refuses a pinned call: sent by name,
    /// it would skip the judgment of its addresses.
    #[tokio::test]
    async fn a_transport_that_cannot_pin_refuses_a_pinned_call() {
        struct ByName;
        #[async_trait]
        impl Transport for ByName {
            async fn send(&self, _url: Url, _req: &OutRequest) -> Result<OutResponse, String> {
                Ok(OutResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: Vec::new(),
                })
            }
        }
        let url = Url::parse("https://hooks.example.com/in").unwrap();
        let addrs = [std::net::SocketAddr::from(([203, 0, 113, 10], 443))];
        let sent = ByName
            .send_pinned(url.clone(), &posted(&url), 1024, &addrs)
            .await;
        assert!(sent.is_err(), "sent by name");
    }

    const HOOK: &str = "https://hooks.example.com/services/T000/B000/secret-token";

    /// A target made for one call waits alone: the `Retry-After` it gets is kept under its own
    /// name, holds nothing counted under its label, and goes with it when it is forgotten.
    #[tokio::test]
    async fn a_target_that_waits_alone_keeps_its_waits_under_its_own_name() {
        let recorded = Recorded::new();
        recorded.answer_with(
            Method::Post,
            "hooks.example.com",
            429,
            "",
            &[("retry-after", "30")],
        );
        let out = Outbound::with_transport(allow(), recorded.clone());
        out.targets().put(
            "test:a",
            Target::new("notify:slack:test", HOOK)
                .unwrap()
                .waiting_as("notify:slack:test:a"),
        );
        let checked = out
            .check(Method::Post, HOOK, &Body::Json("{}".into()))
            .unwrap();
        assert_eq!(
            (checked.label.as_str(), checked.waits.as_str()),
            ("notify:slack:test", "notify:slack:test:a")
        );
        let addrs = [std::net::SocketAddr::from(([203, 0, 113, 11], 443))];
        let answered = out
            .send_pinned(
                OutRequest::post(HOOK.to_string(), Body::Json("{}".into())),
                &addrs,
                "test:a",
            )
            .await
            .unwrap();
        assert_eq!(answered.status, 429);
        assert!(out.turn_in("notify:slack:test:a") > Duration::ZERO);
        assert_eq!(out.turn_in("notify:slack:test"), Duration::ZERO);
        out.forget("notify:slack:test:a");
        assert_eq!(out.turn_in("notify:slack:test:a"), Duration::ZERO);
    }

    /// A service that takes each message under a name of its own: a PUT of one name below the
    /// address passes, and nothing else does.
    #[test]
    fn a_numbered_target_takes_a_put_of_one_name_below_its_address() {
        const ROOM: &str = "https://matrix.example.org/_matrix/client/v3/rooms/%21abc:example.org/send/m.room.message";
        let out = Outbound::with_transport(allow(), Recorded::new());
        out.targets().put(
            "channel:1",
            Target::new("notify:matrix", ROOM).unwrap().numbered(),
        );
        let ask = |method, url: &str| out.check(method, url, &Body::Json("{}".into()));
        let passed = ask(Method::Put, &format!("{ROOM}/singularr-7-1795456800000")).unwrap();
        assert_eq!(passed.label, "notify:matrix");
        for url in [
            ROOM.to_string(),
            format!("{ROOM}/"),
            format!("{ROOM}/one/two"),
            format!("{ROOM}/../m.room.name/one"),
            format!("{ROOM}/one?access_token=x"),
            ROOM.replace("/send/", "/state/") + "/one",
            ROOM.replace("matrix.", "other.") + "/one",
        ] {
            assert!(ask(Method::Put, &url).is_err(), "{url}");
        }
        for method in [Method::Post, Method::Delete, Method::Get] {
            assert!(ask(method, &format!("{ROOM}/one")).is_err());
        }
    }

    /// A notification channel's address: POST to exactly that address passes, and nothing
    /// else on its host does.
    #[tokio::test]
    async fn a_target_takes_post_at_its_own_address_and_nothing_else() {
        let recorded = Recorded::new();
        recorded.answer(Method::Post, "hooks.example.com", 200, "ok");
        let out = Outbound::with_transport(allow(), recorded.clone());
        let post = |url: &str| out.check(Method::Post, url, &Body::Json("{}".into()));
        // Before it is listed its host is refused like any other.
        assert!(matches!(
            post(HOOK),
            Err(OutboundError::HostNotAllowed { .. })
        ));
        out.targets()
            .put("channel:1", Target::new("notify:slack", HOOK).unwrap());
        let passed = post(HOOK).unwrap();
        assert!(passed.target);
        assert_eq!(passed.label, "notify:slack");
        // A fragment is no part of an address.
        assert!(post(&format!("{HOOK}#section")).is_ok());
        // Another path, a path below it, another query, the root, another scheme, another
        // port, another host: all refused.
        for url in [
            "https://hooks.example.com/services/T000/B000/other",
            "https://hooks.example.com/services/T000/B000/secret-token/x",
            "https://hooks.example.com/services/T000/B000/secret-token?wait=true",
            "https://hooks.example.com/",
            "http://hooks.example.com/services/T000/B000/secret-token",
            "https://hooks.example.com:8443/services/T000/B000/secret-token",
            "https://example.com/services/T000/B000/secret-token",
        ] {
            assert!(
                matches!(post(url), Err(OutboundError::HostNotAllowed { .. })),
                "{url}"
            );
        }
        // POST alone: not even a GET of the address passes.
        for method in [Method::Get, Method::Put, Method::Delete] {
            assert!(
                matches!(
                    out.check(method, HOOK, &Body::None),
                    Err(OutboundError::HostNotAllowed { .. })
                ),
                "{}",
                method.as_str()
            );
        }
        // A host with a rule is judged by its rule alone: a target there opens nothing.
        let command = "http://192.0.2.61:7979/api/v3/command";
        out.targets()
            .put("channel:2", Target::new("notify:webhook", command).unwrap());
        assert!(matches!(
            post(command),
            Err(OutboundError::NotListed { .. })
        ));
        assert_eq!(
            out.listed("http://192.0.2.61:7979/anything").as_deref(),
            Some("radarr")
        );
        assert_eq!(out.listed(HOOK), None);

        // The call is sent, and every clone shares the list.
        let sent = out
            .send(OutRequest::post(HOOK, Body::Json("{}".into())))
            .await
            .unwrap();
        assert_eq!(sent.status, 200);
        assert_eq!(recorded.urls_seen(), vec![HOOK.to_string()]);
        assert_eq!(out.targets().list().len(), 2);
        out.clone().targets().remove("channel:1");
        assert!(matches!(
            post(HOOK),
            Err(OutboundError::HostNotAllowed { .. })
        ));
        let refused = out
            .send(OutRequest::post(HOOK, Body::Json("{}".into())))
            .await
            .unwrap_err();
        assert!(!refused.to_string().contains("secret-token"), "{refused}");
        assert_eq!(recorded.urls_seen().len(), 1, "a refused call is not sent");

        // Neither the Debug form of a target nor the error of a bad one repeats the address.
        let shown = format!("{:?}", Target::new("notify:slack", HOOK).unwrap());
        assert!(
            shown.contains("hooks.example.com") && !shown.contains("secret-token"),
            "{shown}"
        );
        for bad in ["ftp://example.com/x", "not a url", "file:///etc/passwd", ""] {
            assert_eq!(
                Target::new("notify:webhook", bad).unwrap_err(),
                OutboundError::BadUrl(TARGET_ADDRESS.to_string()),
                "{bad}"
            );
        }
    }

    /// A profile with short pauses, for the tests of the sender.
    fn quick(attempts: u8) -> HttpProfile {
        HttpProfile {
            retry: Retry {
                attempts,
                base: Duration::from_millis(1),
                cap: Duration::from_millis(4),
            },
            breaker: Breaker {
                failures: 5,
                open_for: Duration::from_millis(150),
            },
            ..HttpProfile::DEFAULT
        }
    }

    const RADARR: &str = "http://192.0.2.61:7979/api/v3";

    #[tokio::test]
    async fn each_physical_retry_requires_current_authority() {
        use std::sync::atomic::{AtomicBool, AtomicUsize};

        struct Permit(Arc<AtomicBool>);
        impl Drop for Permit {
            fn drop(&mut self) {
                self.0.store(false, Ordering::SeqCst);
            }
        }
        struct FirstAttempt {
            held: Arc<AtomicBool>,
            checks: AtomicUsize,
        }
        #[async_trait]
        impl DispatchAdmission for FirstAttempt {
            async fn acquire(&self) -> Option<Box<dyn Send>> {
                assert!(!self.held.load(Ordering::SeqCst));
                if self.checks.fetch_add(1, Ordering::SeqCst) == 0 {
                    self.held.store(true, Ordering::SeqCst);
                    Some(Box::new(Permit(self.held.clone())))
                } else {
                    None
                }
            }
        }
        struct DuringAttempt {
            held: Arc<AtomicBool>,
            calls: AtomicUsize,
        }
        #[async_trait]
        impl Transport for DuringAttempt {
            async fn send(&self, _: Url, _: &OutRequest) -> Result<OutResponse, String> {
                self.calls.fetch_add(1, Ordering::SeqCst);
                tokio::task::yield_now().await;
                assert!(
                    self.held.load(Ordering::SeqCst),
                    "the permit spans the transport future"
                );
                Ok(OutResponse {
                    status: 503,
                    headers: vec![],
                    body: vec![],
                })
            }
        }
        let held = Arc::new(AtomicBool::new(false));
        let checks = Arc::new(FirstAttempt {
            held: held.clone(),
            checks: AtomicUsize::new(0),
        });
        let transport = Arc::new(DuringAttempt {
            held,
            calls: AtomicUsize::new(0),
        });
        let mut allow = allow();
        allow.set_profile("radarr", quick(3));
        let out = Outbound::with_transport(allow, transport.clone())
            .with_admission("radarr", checks.clone());
        let err = out
            .send(OutRequest::get(format!("{RADARR}/movie")))
            .await
            .unwrap_err();
        assert_eq!(err, OutboundError::AuthorityUnavailable);
        assert!(!err.taxonomy().retry_read());
        assert_eq!(transport.calls.load(Ordering::SeqCst), 1);
        assert_eq!(checks.checks.load(Ordering::SeqCst), 2);
    }

    /// A read that got a 503 is sent again and its second answer comes back. An act that got
    /// one comes back as it is: it was sent once. So was an act that reached no one.
    /// So was a long call.
    #[tokio::test]
    async fn a_read_is_sent_again_after_a_503_and_an_act_never() {
        let recorded = Recorded::new();
        recorded.answer_once(Method::Get, "/api/v3/movie", 503, "busy", &[]);
        recorded.answer(Method::Get, "/api/v3/movie", 200, "[]");
        recorded.answer(Method::Post, "/stage", 503, "busy");
        recorded.answer(Method::Get, "/api/v3/release", 503, "busy");
        let mut allow = integrations();
        allow.set_profile("radarr", quick(3));
        allow.set_profile("bridge", quick(3));
        let switch = allow.switch("bridge").unwrap();
        let out = Outbound::with_transport(allow, recorded.clone());
        let read = out
            .send(OutRequest::get(format!("{RADARR}/movie")))
            .await
            .unwrap();
        assert_eq!((read.status, read.text().as_str()), (200, "[]"));
        assert_eq!(recorded.urls_seen().len(), 2, "the read went twice");
        assert_eq!(recorded.waits().len(), 1, "with one wait between");

        switch.set(Access::Act);
        let stage = || OutRequest::post(format!("{BRIDGE}/stage"), json("{}"));
        assert_eq!(out.send(stage()).await.unwrap().status, 503);
        recorded.fail_once(Method::Post, "/stage", UNREACHABLE);
        assert!(out.send(stage()).await.is_err());
        let posts = recorded
            .methods_seen()
            .into_iter()
            .filter(|m| *m == Method::Post)
            .count();
        assert_eq!(posts, 2, "each act went once");

        let search = OutRequest::get(format!("{RADARR}/release?movieId=1"))
            .timeout(Duration::from_secs(150));
        assert_eq!(out.send(search).await.unwrap().status, 503);
        let searches = recorded
            .urls_seen()
            .iter()
            .filter(|u| u.contains("/release"))
            .count();
        assert_eq!(searches, 1, "a long call goes once");
    }

    /// A 429 defers the next call by its `Retry-After`: the read waits it out and is answered.
    /// Every call to the host waits for the same turn.
    #[tokio::test]
    async fn a_429_defers_the_calls_by_its_retry_after() {
        let recorded = Recorded::new();
        recorded.answer_once(
            Method::Get,
            "/api/v3/queue",
            429,
            "slow down",
            &[("retry-after", "7")],
        );
        recorded.answer(Method::Get, "/api/v3/queue", 200, "[]");
        let mut allow = allow();
        allow.set_profile("radarr", quick(3));
        let out = Outbound::with_transport(allow, recorded.clone());
        let res = out
            .send(OutRequest::get(format!("{RADARR}/queue")))
            .await
            .unwrap();
        assert_eq!(res.status, 200);
        assert_eq!(recorded.urls_seen().len(), 2);
        let waits = recorded.waits();
        assert_eq!(waits.len(), 1, "{waits:?}");
        assert!(
            waits[0] > Duration::from_secs(6) && waits[0] <= Duration::from_secs(7),
            "{waits:?}"
        );
    }

    /// A `Retry-After` is the wait of its label's next call, and of that label's only. Asking
    /// takes no turn.
    #[tokio::test]
    async fn a_label_s_turn_shows_its_retry_after() {
        let recorded = Recorded::new();
        recorded.answer_once(
            Method::Get,
            "/api/v3/queue",
            429,
            "slow down",
            &[("retry-after", "7")],
        );
        let mut allow = allow();
        allow.set_profile("radarr", quick(1));
        let out = Outbound::with_transport(allow, recorded.clone());
        assert_eq!(out.turn_in("radarr"), Duration::ZERO);
        let res = out
            .send(OutRequest::get(format!("{RADARR}/queue")))
            .await
            .unwrap();
        assert_eq!(res.status, 429);
        for _ in 0..2 {
            let turn = out.turn_in("radarr");
            assert!(
                turn > Duration::from_secs(6) && turn <= Duration::from_secs(7),
                "{turn:?}"
            );
        }
        assert_eq!(out.turn_in("sonarr"), Duration::ZERO);
        assert!(recorded.waits().is_empty(), "{:?}", recorded.waits());
    }

    /// Five calls that fail in a row pause the host: the sixth is refused before anything is
    /// sent. After the pause one trial goes. Its success ends the pause.
    #[tokio::test]
    async fn five_failures_pause_the_calls_and_a_trial_ends_the_pause() {
        let recorded = Recorded::new();
        recorded.answer(Method::Get, "/api/v3/tag", 503, "busy");
        let mut allow = allow();
        allow.set_profile("radarr", quick(1));
        let out = Outbound::with_transport(allow, recorded.clone());
        let tag = || OutRequest::get(format!("{RADARR}/tag"));
        for _ in 0..5 {
            assert_eq!(out.send(tag()).await.unwrap().status, 503);
        }
        let paused = out.send(tag()).await.unwrap_err();
        assert!(
            matches!(paused, OutboundError::CircuitOpen { .. }),
            "{paused:?}"
        );
        assert_eq!(recorded.urls_seen().len(), 5, "the sixth was not sent");
        assert_eq!(paused.taxonomy().class(), "circuit_open");
        assert_eq!(
            paused.to_string(),
            "radarr is paused for 1 s after repeated failures: 192.0.2.61 answered 503"
        );

        tokio::time::sleep(Duration::from_millis(200)).await;
        recorded.answer(Method::Get, "/api/v3/tag", 200, "[]");
        assert_eq!(out.send(tag()).await.unwrap().status, 200, "the trial");
        assert_eq!(
            out.send(tag()).await.unwrap().status,
            200,
            "the pause is over"
        );
        assert_eq!(recorded.urls_seen().len(), 7);

        // A trial that fails starts another pause at once.
        recorded.answer(Method::Get, "/api/v3/tag", 503, "busy");
        for _ in 0..5 {
            let _ = out.send(tag()).await;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(
            out.send(tag()).await.unwrap().status,
            503,
            "the trial failed"
        );
        assert!(matches!(
            out.send(tag()).await,
            Err(OutboundError::CircuitOpen { .. })
        ));
    }

    const SEERR: &str = "http://192.0.2.62:5055/api/v1";

    /// A request site whose calls pause after five failures, for a minute.
    fn seerr() -> Allowlist {
        let mut allow = Allowlist::default();
        allow
            .allow_engine("seerr", "http://192.0.2.62:5055", &[])
            .unwrap();
        allow.set_profile(
            "seerr",
            HttpProfile {
                breaker: Breaker {
                    failures: 5,
                    open_for: Duration::from_secs(60),
                },
                ..quick(1)
            },
        );
        allow
    }

    /// A ratings read as the Seerr adapter sends it: once, with a limit of its own, of its kind.
    fn rating(tmdb: u32) -> OutRequest {
        OutRequest::get(format!("{SEERR}/movie/{tmdb}/ratingscombined"))
            .timeout(Duration::from_secs(3))
            .kind(CallKind::Ratings)
    }

    fn request_page() -> OutRequest {
        OutRequest::get(format!("{SEERR}/request?take=100&skip=0"))
    }

    fn account_page() -> OutRequest {
        OutRequest::get(format!("{SEERR}/user?take=100&skip=0"))
    }

    /// GitHub #151: ratings reads that fail past the limit pause the ratings reads, and the
    /// pause says so. The request and account reads of the same site are still sent and
    /// answered, and an answer of theirs ends no pause of the ratings reads.
    #[tokio::test]
    async fn failing_ratings_reads_pause_the_ratings_reads_alone() {
        let recorded = Recorded::new();
        recorded.answer(Method::Get, "/ratingscombined", 503, "busy");
        recorded.answer(Method::Get, "/api/v1/request", 200, r#"{"results":[]}"#);
        recorded.answer(Method::Get, "/api/v1/user", 200, r#"{"results":[]}"#);
        let out = Outbound::with_transport(seerr(), recorded.clone());
        for tmdb in 1..=5 {
            assert_eq!(out.send(rating(tmdb)).await.unwrap().status, 503);
        }
        let paused = out.send(rating(6)).await.unwrap_err();
        assert!(
            matches!(paused, OutboundError::CircuitOpen { .. }),
            "{paused:?}"
        );
        let said = paused.to_string();
        assert!(
            said.starts_with("seerr ratings reads are paused for ")
                && said.ends_with(" s after repeated failures: 192.0.2.62 answered 503"),
            "{said}"
        );
        assert_eq!(recorded.urls_seen().len(), 5, "the sixth was not sent");

        let requests = out.send(request_page()).await;
        assert_eq!(
            requests.map(|r| r.status),
            Ok(200),
            "the request read is sent"
        );
        let accounts = out.send(account_page()).await;
        assert_eq!(
            accounts.map(|r| r.status),
            Ok(200),
            "the account read is sent"
        );
        assert_eq!(recorded.urls_seen().len(), 7);
        let still = out.send(rating(7)).await.unwrap_err();
        assert!(
            still.to_string().starts_with("seerr ratings reads are"),
            "{still}"
        );
        assert_eq!(recorded.urls_seen().len(), 7);
    }

    #[tokio::test]
    async fn a_ratings_trial_excludes_only_ratings_and_can_fail_or_be_dropped() {
        struct DelayedRatings(Arc<Recorded>);
        #[async_trait]
        impl Transport for DelayedRatings {
            async fn send(&self, url: Url, req: &OutRequest) -> Result<OutResponse, String> {
                if req.kind == CallKind::Ratings {
                    tokio::task::yield_now().await;
                }
                self.0.send(url, req).await
            }
        }
        let recorded = Recorded::new();
        for _ in 0..6 {
            recorded.answer_once(Method::Get, "/ratingscombined", 503, "", &[]);
        }
        recorded.answer(Method::Get, "/ratingscombined", 200, "{}");
        recorded.answer(Method::Get, "/api/v1/request", 200, "{}");
        let out = Outbound::with_transport(seerr(), Arc::new(DelayedRatings(recorded.clone())));
        let guard = out.guard("seerr");
        // End only an existing pause, without racing a short wall clock interval.
        let expire = || {
            let mut state = guard.state();
            let until = state
                .kind(CallKind::Ratings)
                .open_until
                .as_mut()
                .expect("ratings paused");
            *until = Instant::now();
        };
        for tmdb in 1..=5 {
            assert_eq!(out.send(rating(tmdb)).await.unwrap().status, 503);
        }
        expire();
        let mut trial = Box::pin(out.send(rating(6)));
        assert!(futures::poll!(&mut trial).is_pending());
        assert!(matches!(
            out.send(rating(7)).await,
            Err(OutboundError::CircuitOpen {
                kind: CallKind::Ratings,
                ..
            })
        ));
        assert_eq!(out.send(request_page()).await.unwrap().status, 200);
        assert_eq!(trial.await.unwrap().status, 503);
        assert!(matches!(
            out.send(rating(8)).await,
            Err(OutboundError::CircuitOpen {
                kind: CallKind::Ratings,
                ..
            })
        ));
        assert_eq!(out.send(request_page()).await.unwrap().status, 200);
        expire();
        let mut canceled = Box::pin(out.send(rating(9)));
        assert!(futures::poll!(&mut canceled).is_pending());
        drop(canceled);
        assert_eq!(out.send(rating(10)).await.unwrap().status, 200);
        assert!(guard.state().kind(CallKind::Ratings).open_until.is_none());
        assert_eq!(recorded.calls_sent().len(), 9);
    }

    /// The other way round: request reads that fail past the limit pause the site's calls, and
    /// the ratings reads go on.
    #[tokio::test]
    async fn failing_request_reads_leave_the_ratings_reads_going() {
        let recorded = Recorded::new();
        recorded.answer(Method::Get, "/api/v1/request", 504, "");
        recorded.answer(Method::Get, "/ratingscombined", 200, "{}");
        let out = Outbound::with_transport(seerr(), recorded.clone());
        for _ in 0..5 {
            assert_eq!(out.send(request_page()).await.unwrap().status, 504);
        }
        let paused = out.send(account_page()).await.unwrap_err();
        assert!(
            paused.to_string().starts_with("seerr is paused for "),
            "{paused}"
        );
        assert_eq!(recorded.urls_seen().len(), 5);
        assert_eq!(out.send(rating(1)).await.map(|r| r.status), Ok(200));
        assert_eq!(recorded.urls_seen().len(), 6, "the ratings read was sent");
    }

    /// What the service says for its whole API reaches every kind, as before kinds had pauses of
    /// their own: a `Retry-After` on a ratings read defers the request read, and one on a request
    /// read defers the ratings read. A refused key is the service's answer to every call: each
    /// kind is refused alike, and it pauses none of them (a 401 or 403 never counted toward a
    /// pause: a client such as qBittorrent answers 403 when its session ends and is signed in
    /// again).
    #[tokio::test]
    async fn a_retry_after_and_a_refused_key_reach_every_kind() {
        let recorded = Recorded::new();
        recorded.answer_once(
            Method::Get,
            "/ratingscombined",
            429,
            "",
            &[("retry-after", "7")],
        );
        recorded.answer(Method::Get, "/api/v1/request", 200, r#"{"results":[]}"#);
        let out = Outbound::with_transport(seerr(), recorded.clone());
        assert_eq!(out.send(rating(1)).await.unwrap().status, 429);
        assert!(out.turn_in("seerr") > Duration::from_secs(6));
        assert_eq!(out.send(request_page()).await.unwrap().status, 200);
        let waits = recorded.waits();
        assert_eq!(waits.len(), 1, "{waits:?}");
        assert!(
            waits[0] > Duration::from_secs(6) && waits[0] <= Duration::from_secs(7),
            "the request read waited out the ratings read's Retry-After: {waits:?}"
        );

        let recorded = Recorded::new();
        recorded.answer_once(
            Method::Get,
            "/api/v1/request",
            429,
            "",
            &[("retry-after", "7")],
        );
        recorded.answer(Method::Get, "/ratingscombined", 200, "{}");
        let out = Outbound::with_transport(seerr(), recorded.clone());
        assert_eq!(out.send(request_page()).await.unwrap().status, 429);
        assert_eq!(out.send(rating(1)).await.unwrap().status, 200);
        let waits = recorded.waits();
        assert_eq!(waits.len(), 1, "{waits:?}");
        assert!(
            waits[0] > Duration::from_secs(6) && waits[0] <= Duration::from_secs(7),
            "the ratings read waited out the request read's Retry-After: {waits:?}"
        );

        let refused = Recorded::new();
        for path in ["/ratingscombined", "/api/v1/request", "/api/v1/user"] {
            refused.answer(Method::Get, path, 401, "");
        }
        let out = Outbound::with_transport(seerr(), refused.clone());
        for tmdb in 1..=6 {
            assert_eq!(out.send(rating(tmdb)).await.map(|r| r.status), Ok(401));
            assert_eq!(out.send(request_page()).await.map(|r| r.status), Ok(401));
            assert_eq!(out.send(account_page()).await.map(|r| r.status), Ok(401));
        }
        assert_eq!(refused.urls_seen().len(), 18, "each was sent");
    }

    /// A command a service takes on GET is an act: refused while the access is `read`, sent
    /// while it is `act`. The GETs that read go whatever the access.
    #[tokio::test]
    async fn a_get_act_is_refused_under_read_and_sent_under_act() {
        let recorded = Recorded::new();
        recorded.answer(Method::Get, "/library/sections", 200, "{}");
        let mut allow = Allowlist::default();
        allow
            .allow_integration(
                "plex",
                "http://192.0.2.40:32400",
                Calls::default().get("/library/sections").act(
                    "scan",
                    Method::Get,
                    "/library/sections/{id}/refresh",
                ),
            )
            .unwrap();
        let switch = allow.switch("plex").unwrap();
        let out = Outbound::with_transport(allow, recorded.clone());
        let scan = || OutRequest::get("http://192.0.2.40:32400/library/sections/3/refresh");
        assert!(matches!(
            out.send(scan()).await,
            Err(OutboundError::NotAllowed { .. })
        ));
        assert!(recorded.urls_seen().is_empty(), "nothing was sent");
        let read = OutRequest::get("http://192.0.2.40:32400/library/sections");
        assert_eq!(out.send(read).await.unwrap().status, 200);
        switch.set(Access::Act);
        assert_eq!(out.send(scan()).await.unwrap().status, 200);
        assert_eq!(recorded.urls_seen().len(), 2);
    }

    /// An answer larger than the profile allows fails. It is not sent again.
    #[tokio::test]
    async fn an_answer_larger_than_the_profile_allows_fails() {
        let recorded = Recorded::new();
        recorded.answer(Method::Get, "/api/v3/movie", 200, "0123456789abcdef");
        let mut allow = allow();
        allow.set_profile(
            "radarr",
            HttpProfile {
                max_body: 8,
                ..quick(3)
            },
        );
        let out = Outbound::with_transport(allow, recorded.clone());
        let large = out
            .send(OutRequest::get(format!("{RADARR}/movie")))
            .await
            .unwrap_err();
        assert!(
            matches!(large, OutboundError::TooLarge { limit: 8, .. }),
            "{large:?}"
        );
        assert_eq!(recorded.urls_seen().len(), 1);
    }

    /// Answers 503 to the first call. The second gets no answer. The rest get 200.
    struct Stalls(std::sync::atomic::AtomicUsize);

    #[async_trait]
    impl Transport for Stalls {
        async fn send(&self, _url: Url, _req: &OutRequest) -> Result<OutResponse, String> {
            let answer = |status: u16| OutResponse {
                status,
                headers: Vec::new(),
                body: Vec::new(),
            };
            match self.0.fetch_add(1, Ordering::SeqCst) {
                0 => Ok(answer(503)),
                1 => std::future::pending().await,
                _ => Ok(answer(200)),
            }
        }
    }

    /// A trial whose caller gives up before its answer does not hold the pause: the next call
    /// is the trial. It is sent.
    #[tokio::test]
    async fn a_trial_its_caller_dropped_lets_the_next_call_be_the_trial() {
        let mut allow = allow();
        allow.set_profile(
            "radarr",
            HttpProfile {
                breaker: Breaker {
                    failures: 1,
                    open_for: Duration::from_millis(30),
                },
                ..quick(1)
            },
        );
        let stalls = Arc::new(Stalls(std::sync::atomic::AtomicUsize::new(0)));
        let out = Outbound::with_transport(allow, stalls.clone());
        let tag = || OutRequest::get(format!("{RADARR}/tag"));
        assert_eq!(out.send(tag()).await.unwrap().status, 503);
        assert!(matches!(
            out.send(tag()).await,
            Err(OutboundError::CircuitOpen { .. })
        ));
        tokio::time::sleep(Duration::from_millis(50)).await;
        let dropped = tokio::time::timeout(Duration::from_millis(50), out.send(tag())).await;
        assert!(dropped.is_err(), "the trial got no answer and was dropped");
        assert_eq!(out.send(tag()).await.unwrap().status, 200);
        assert_eq!(stalls.0.load(Ordering::SeqCst), 3);
    }

    /// Only a lost connection, a read with no answer in time and a 502 to 504 count toward a
    /// pause. A 500, a broken connection, an answer too large and an act with no answer in time
    /// leave the count as it is.
    #[tokio::test]
    async fn only_lost_connections_read_timeouts_and_502_to_504_count_toward_a_pause() {
        let recorded = Recorded::new();
        recorded.answer_once(Method::Get, "/api/v3/tag", 503, "", &[]);
        recorded.answer_once(Method::Get, "/api/v3/tag", 500, "", &[]);
        recorded.answer_once(Method::Get, "/api/v3/tag", 501, "", &[]);
        recorded.answer_once(Method::Get, "/api/v3/tag", 200, "0123456789abcdef", &[]);
        recorded.fail_once(Method::Get, "/api/v3/tag", "connection reset by peer");
        recorded.fail_once(Method::Get, "/api/v3/tag", UNREACHABLE);
        recorded.answer(Method::Get, "/api/v3/tag", 200, "[]");
        let mut allow = integrations();
        let counted = HttpProfile {
            max_body: 8,
            breaker: Breaker {
                failures: 2,
                open_for: Duration::from_secs(60),
            },
            ..quick(1)
        };
        allow.set_profile("radarr", counted);
        allow.set_profile("bridge", counted);
        let switch = allow.switch("bridge").unwrap();
        let out = Outbound::with_transport(allow, recorded.clone());
        let tag = || OutRequest::get(format!("{RADARR}/tag"));
        assert_eq!(out.send(tag()).await.unwrap().status, 503, "one");
        assert_eq!(out.send(tag()).await.unwrap().status, 500);
        assert_eq!(out.send(tag()).await.unwrap().status, 501);
        assert!(matches!(
            out.send(tag()).await,
            Err(OutboundError::TooLarge { .. })
        ));
        assert!(out.send(tag()).await.is_err(), "a broken connection");
        assert!(out.send(tag()).await.is_err(), "two: no connection");
        let paused = out.send(tag()).await.unwrap_err();
        let said = paused.to_string();
        assert!(
            said.starts_with("radarr is paused for ") && said.contains("did not answer"),
            "{said}"
        );
        assert_eq!(
            recorded.urls_seen().len(),
            6,
            "the paused call was not sent"
        );

        // An act that gets no answer in time may have taken place: it counts as neither.
        switch.set(Access::Act);
        let stage = || OutRequest::post(format!("{BRIDGE}/stage"), json("{}"));
        recorded.fail_once(Method::Post, "/stage", TIMED_OUT);
        recorded.fail_once(Method::Post, "/stage", TIMED_OUT);
        recorded.answer(Method::Post, "/stage", 201, "");
        assert!(out.send(stage()).await.unwrap_err().timed_out());
        assert!(out.send(stage()).await.unwrap_err().timed_out());
        assert_eq!(out.send(stage()).await.unwrap().status, 201);
    }

    /// The answer of the health probe is asked once, within the probe's own time limit.
    #[tokio::test]
    async fn the_health_probe_is_sent_once() {
        let recorded = Recorded::new();
        recorded.answer(Method::Get, "/readyz", 503, "not ready");
        let mut allow = Allowlist::default();
        allow
            .allow_integration(
                "singularrd",
                "http://127.0.0.1:3000",
                Calls::default().get("/readyz"),
            )
            .unwrap();
        let out = Outbound::with_transport(allow, recorded.clone());
        let probe = OutRequest::get("http://127.0.0.1:3000/readyz").timeout(Duration::from_secs(4));
        assert_eq!(out.send(probe).await.unwrap().status, 503);
        assert_eq!(recorded.urls_seen().len(), 1);
    }
}
