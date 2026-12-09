//! The server's HTTP conventions: one error shape, a request id on every answer, the health
//! route pair, and the signal that stops the server.
//!
//! - [`Problem`] is an RFC 9457 `application/problem+json` body with the extension `code`.
//!   Handlers return it as an error; the status comes from the problem itself.
//! - [`request_id`] is a middleware that honors an incoming `X-Request-Id` or mints a UUID,
//!   stores it as a request extension, and echoes it on the response. [`RequestId`] extracts it
//!   in handlers.
//! - [`health_routes`] mounts `/healthz` (the process is up) and `/readyz` (its dependencies
//!   answer).
//! - [`check_health`] is `singularrd health`: it asks `/readyz` of the server at the listen
//!   address. The images' health checks run it.
//! - [`serve`] serves a router over HTTP/1.1 with a time limit for each request's head and a
//!   bound on open connections ([`ServeLimits`]). Both listeners use it.
//! - [`shutdown_signal`] resolves when the process is asked to stop.
//! - [`ApiJson`], [`ApiQuery`] and [`ApiPath`] answer a malformed request with a problem.
//!   [`ProblemDoc`] describes a problem in the OpenAPI document.

use axum::{
    Json, Router,
    extract::{FromRequestParts, Request},
    http::{HeaderValue, StatusCode, header::HeaderName, request::Parts},
    middleware::Next,
    response::{IntoResponse, Response},
    routing::get,
};
use serde::Serialize;
use std::convert::Infallible;
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use super::error::AppError;
use super::outbound::{OutRequest, Outbound};

pub const REQUEST_ID_HEADER: &str = "x-request-id";

/// The request id for the current request, minted or forwarded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestId(pub String);

impl<S: Send + Sync> FromRequestParts<S> for RequestId {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        Ok(parts
            .extensions
            .get::<RequestId>()
            .cloned()
            .unwrap_or_else(|| RequestId("unset".into())))
    }
}

/// Middleware: forward a sane incoming `X-Request-Id` (printable, up to 128 bytes) or mint a
/// UUID v4; keep it as an extension and set it on the response.
pub async fn request_id(mut req: Request, next: Next) -> Response {
    let incoming = req
        .headers()
        .get(REQUEST_ID_HEADER)
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.is_empty() && s.len() <= 128 && s.chars().all(|c| c.is_ascii_graphic()))
        .map(str::to_owned);
    let id = incoming.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    req.extensions_mut().insert(RequestId(id.clone()));
    let mut res = next.run(req).await;
    if let Ok(v) = HeaderValue::from_str(&id) {
        res.headers_mut()
            .insert(HeaderName::from_static(REQUEST_ID_HEADER), v);
    }
    res
}

/// RFC 9457 problem details with a stable code.
#[derive(Debug, Clone, Serialize)]
pub struct Problem {
    /// Always `about:blank`.
    #[serde(rename = "type")]
    pub kind: String,
    pub title: String,
    pub status: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Stable machine-readable code, for example `singularr.not_found`.
    pub code: String,
    /// The act the problem is about, when there is one (`GET /api/v1/acts/{id}`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub act: Option<i64>,
}

impl Problem {
    pub fn new(status: StatusCode, code: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            kind: "about:blank".into(),
            title: title.into(),
            status: status.as_u16(),
            detail: None,
            code: code.into(),
            act: None,
        }
    }

    /// The problem names the act it is about.
    pub fn with_act(mut self, act: i64) -> Self {
        self.act = Some(act);
        self
    }

    pub fn status_code(&self) -> StatusCode {
        StatusCode::from_u16(self.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
    }
}

impl IntoResponse for Problem {
    fn into_response(self) -> Response {
        let status = self.status_code();
        let mut res = (status, Json(self)).into_response();
        res.headers_mut().insert(
            axum::http::header::CONTENT_TYPE,
            HeaderValue::from_static("application/problem+json"),
        );
        res
    }
}

/// A readiness probe: `Ok(())` when dependencies answer, `Err(reason)` otherwise.
pub type ReadyCheck =
    Arc<dyn Fn() -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> + Send + Sync>;

/// `/healthz` answers 200 while the process runs; `/readyz` runs the check and answers 200
/// `ready` or 503 `not ready`. Both need no sign-in, so they answer in fixed words: the reason
/// goes to the log. Mount with `Router::merge`.
pub fn health_routes<S: Clone + Send + Sync + 'static>(ready: ReadyCheck) -> Router<S> {
    Router::new()
        .route("/healthz", get(|| async { (StatusCode::OK, "ok") }))
        .route(
            "/readyz",
            get(move || {
                let ready = ready.clone();
                async move {
                    match ready().await {
                        Ok(()) => (StatusCode::OK, "ready"),
                        Err(reason) => {
                            tracing::warn!(reason = %reason, "not ready");
                            (StatusCode::SERVICE_UNAVAILABLE, "not ready")
                        }
                    }
                }
            }),
        )
}

/// The address `singularrd health` asks: `/readyz` at the listen address. A wildcard address
/// (`0.0.0.0`, `::`) stands for this machine. The loopback of its family is asked.
pub fn ready_url(listen: &str) -> Result<String, String> {
    let addr: SocketAddr = listen
        .trim()
        .parse()
        .map_err(|e| format!("SINGULARR_LISTEN is not an address: {e}"))?;
    let ip = match addr.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(ip) if ip.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
        ip => ip,
    };
    Ok(format!(
        "http://{}/readyz",
        SocketAddr::new(ip, addr.port())
    ))
}

/// `singularrd health`: `GET /readyz` of the server at the listen address. The way out lists
/// that address alone, read-only, with that one GET ([`Outbound::direct`]). No proxy of the
/// environment carries it. `Ok` on 200. Any other answer, or none, is the reason it is not
/// ready.
pub async fn check_health(listen: &str, timeout: Duration) -> Result<(), String> {
    let url = ready_url(listen)?;
    let base = url.trim_end_matches("/readyz");
    let out =
        Outbound::direct("singularrd", base, "/readyz", timeout).map_err(|e| e.to_string())?;
    // A time limit of its own: the probe is sent once, within the image's health check.
    let res = out
        .send(OutRequest::get(&url).timeout(timeout))
        .await
        .map_err(|e| e.to_string())?;
    if res.status == 200 {
        return Ok(());
    }
    Err(format!(
        "{url} answered {}: {}",
        res.status,
        String::from_utf8_lossy(&res.body).trim()
    ))
}

/// What a listener allows each connection and each peer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServeLimits {
    /// The longest a new connection may take to send its first request's head: one that sends
    /// nothing, or too little, is closed then.
    pub first_head: Duration,
    /// The longest a kept-alive connection waits for its next request's head after an answer.
    pub idle: Duration,
    /// The longest a request's body may take to arrive, counted from its head. A handler that
    /// reads it past that reads [`BodyLate`], and the connection closes after the answer.
    pub body: Duration,
    /// The longest an answer may wait to be sent without a byte going out: a peer that stops
    /// taking it has its connection closed then.
    pub send: Duration,
    /// Connections open at once. One more waits in the listen queue until another closes, or
    /// until a connection that waits between answers is closed to make room for it.
    pub connections: usize,
    /// Connections open at once from one peer that is not a listed proxy: an IPv4 address, or
    /// an IPv6 /64. One more takes the place of one of them that waits between answers, or is
    /// closed at once.
    pub per_peer: usize,
    /// Connections open at once from one IPv6 /48 of peers that are not listed proxies.
    pub per_site: usize,
    /// Connections open at once from the listed proxies together.
    pub proxies: usize,
    /// The listed proxies ([`ServeLimits::with_proxies`]).
    pub listed: Vec<IpAddr>,
}

impl ServeLimits {
    /// The portal's listener: 20 s for a first head (a slow phone sends one in a few seconds),
    /// 150 s for a kept-alive connection's next one (longer than an edge keeps its idle
    /// connections: Caddy 120 s, cloudflared 90 s), 20 s for a form of 16 KiB at most, 20 s
    /// for an answer to make progress. 512 connections, 32 from one address or IPv6 /64 (a
    /// household's browsers, six each), 64 from one IPv6 /48, and 256 from the listed proxies
    /// together, so the peers that come straight (the health check, the local network) always
    /// keep 256.
    pub const PORTAL: ServeLimits = ServeLimits {
        first_head: Duration::from_secs(20),
        idle: Duration::from_secs(150),
        body: Duration::from_secs(20),
        send: Duration::from_secs(20),
        connections: 512,
        per_peer: 32,
        per_site: 64,
        proxies: 256,
        listed: Vec::new(),
    };

    /// The workspace's listener: as the portal's, with 60 s for a body (the owner's JSON, up to
    /// 2 MiB).
    pub const WORKSPACE: ServeLimits = ServeLimits {
        first_head: Duration::from_secs(20),
        idle: Duration::from_secs(150),
        body: Duration::from_secs(60),
        send: Duration::from_secs(20),
        connections: 512,
        per_peer: 32,
        per_site: 64,
        proxies: 256,
        listed: Vec::new(),
    };

    /// These limits with `listed` as the proxies: their connections count together against
    /// [`ServeLimits::proxies`], and none against a peer's share.
    pub fn with_proxies(mut self, listed: &[IpAddr]) -> ServeLimits {
        self.listed = listed.iter().map(|ip| ip.to_canonical()).collect();
        self
    }
}

/// What reading a request's body gives when the body did not arrive within
/// [`ServeLimits::body`] of its head.
#[derive(Debug)]
pub struct BodyLate;

impl std::fmt::Display for BodyLate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the request's body did not arrive in time")
    }
}

impl std::error::Error for BodyLate {}

/// Whether reading a request's body failed because it did not arrive in time ([`BodyLate`]).
pub fn body_late(e: &(dyn std::error::Error + 'static)) -> bool {
    let mut next = Some(e);
    while let Some(e) = next {
        if e.is::<BodyLate>() {
            return true;
        }
        next = e.source();
    }
    false
}

/// Who holds a place among the open connections of a listener.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Holder {
    /// The listed proxies, together.
    Proxies,
    /// One IPv4 address, or one IPv6 /64.
    Peer(IpAddr),
    /// One IPv6 /48.
    Site(IpAddr),
}

/// What a connection shows its listener: whether it waits between answers, and how to ask it
/// to close. A connection that waits between answers holds nothing in flight: it is closed to
/// make room for a new one when its holder's share, or the listener, is full.
#[derive(Default)]
struct Line {
    /// A request is being answered: from its head until its answer's body ends.
    answering: AtomicBool,
    /// An answer has ended on this connection.
    answered: AtomicBool,
    /// Between answers, with every byte of the last one handed to the network.
    idle: AtomicBool,
    /// Asked to close to make room.
    close: tokio::sync::Notify,
}

/// The open connections of a listener: how many each holder has, and each connection's line.
#[derive(Default)]
struct Open {
    counts: std::collections::HashMap<Holder, usize>,
    lines: std::collections::HashMap<u64, (Vec<Holder>, Arc<Line>)>,
    next: u64,
}

impl Open {
    /// Close connection `id` to make room: its places are given back now, and it is asked to
    /// close.
    fn evict(&mut self, id: u64) {
        if let Some((holders, line)) = self.lines.remove(&id) {
            self.give_back(&holders);
            line.close.notify_one();
        }
    }

    fn give_back(&mut self, holders: &[Holder]) {
        for holder in holders {
            if let Some(n) = self.counts.get_mut(holder) {
                *n = n.saturating_sub(1);
                if *n == 0 {
                    self.counts.remove(holder);
                }
            }
        }
    }

    /// A connection that waits between answers, holding `holder` when one is named.
    fn idle(&self, holder: Option<Holder>) -> Option<u64> {
        self.lines
            .iter()
            .find(|(_, (holders, line))| {
                holder.is_none_or(|h| holders.contains(&h)) && line.idle.load(Ordering::Acquire)
            })
            .map(|(id, _)| *id)
    }
}

/// The connections open from each peer of a listener: [`serve`] admits a connection only while
/// its peer, its IPv6 /48 or the listed proxies together are under their share, or when one of
/// theirs that waits between answers makes room.
struct Peers {
    per_peer: usize,
    per_site: usize,
    proxies: usize,
    listed: Vec<IpAddr>,
    open: Arc<std::sync::Mutex<Open>>,
}

/// A connection's places among the open connections, given back when it is dropped, and its
/// line.
struct Admitted {
    open: Arc<std::sync::Mutex<Open>>,
    id: u64,
    line: Arc<Line>,
}

impl Drop for Admitted {
    fn drop(&mut self) {
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        // A connection closed to make room gave its places back already.
        if let Some((holders, _)) = open.lines.remove(&self.id) {
            open.give_back(&holders);
        }
    }
}

impl Peers {
    fn new(limits: &ServeLimits) -> Peers {
        Peers {
            per_peer: limits.per_peer.max(1),
            per_site: limits.per_site.max(1),
            proxies: limits.proxies.max(1),
            listed: limits.listed.clone(),
            open: Arc::default(),
        }
    }

    /// Who a connection from `peer` holds a place of, each with its share: the listed proxies
    /// together, or the peer (an IPv4 address, an IPv6 /64) and for IPv6 its /48.
    fn holders_of(&self, peer: IpAddr) -> Vec<(Holder, usize)> {
        let peer = peer.to_canonical();
        if self.listed.contains(&peer) {
            return vec![(Holder::Proxies, self.proxies)];
        }
        match peer {
            IpAddr::V4(_) => vec![(Holder::Peer(peer), self.per_peer)],
            IpAddr::V6(v6) => {
                let bits = u128::from(v6);
                vec![
                    (
                        Holder::Peer(IpAddr::V6(Ipv6Addr::from(bits & (u128::MAX << 64)))),
                        self.per_peer,
                    ),
                    (
                        Holder::Site(IpAddr::V6(Ipv6Addr::from(bits & (u128::MAX << 80)))),
                        self.per_site,
                    ),
                ]
            }
        }
    }

    /// The places of one more connection from `peer`, or `None` when it is over its share. A
    /// holder at its share makes room by closing one of its connections that waits between
    /// answers; with none, the new connection is refused.
    fn admit(&self, peer: IpAddr) -> Option<Admitted> {
        let holders = self.holders_of(peer);
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        for (holder, share) in &holders {
            if open.counts.get(holder).copied().unwrap_or(0) >= *share {
                let id = open.idle(Some(*holder))?;
                open.evict(id);
            }
        }
        for (holder, _) in &holders {
            *open.counts.entry(*holder).or_insert(0) += 1;
        }
        let id = open.next;
        open.next += 1;
        let line = Arc::new(Line::default());
        open.lines.insert(
            id,
            (
                holders.into_iter().map(|(holder, _)| holder).collect(),
                line.clone(),
            ),
        );
        drop(open);
        Some(Admitted {
            open: self.open.clone(),
            id,
            line,
        })
    }

    /// Every place of the listener is taken: close one connection that waits between answers,
    /// if one does. Whether one was asked to close.
    fn make_room(&self) -> bool {
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        match open.idle(None) {
            Some(id) => {
                open.evict(id);
                true
            }
            None => false,
        }
    }

    /// The holders that have a connection open.
    #[cfg(test)]
    fn held(&self) -> usize {
        self.open
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .counts
            .len()
    }
}

/// A request's body that must arrive within [`ServeLimits::body`] of its head: past that, the
/// next read gives [`BodyLate`].
struct Deadline {
    inner: axum::body::Body,
    due: Pin<Box<tokio::time::Sleep>>,
}

impl Deadline {
    fn new(inner: axum::body::Body, within: Duration) -> Deadline {
        Deadline {
            inner,
            due: Box::pin(tokio::time::sleep(within)),
        }
    }
}

impl hyper::body::Body for Deadline {
    type Data = axum::body::Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<hyper::body::Frame<Self::Data>, Self::Error>>> {
        use std::task::Poll;
        let this = &mut *self;
        if let Poll::Ready(frame) = hyper::body::Body::poll_frame(Pin::new(&mut this.inner), cx) {
            return Poll::Ready(frame);
        }
        match this.due.as_mut().poll(cx) {
            Poll::Ready(()) => Poll::Ready(Some(Err(axum::Error::new(BodyLate)))),
            Poll::Pending => Poll::Pending,
        }
    }

    fn is_end_stream(&self) -> bool {
        hyper::body::Body::is_end_stream(&self.inner)
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        hyper::body::Body::size_hint(&self.inner)
    }
}

/// A connection's stream whose answers must make progress: a write that has waited
/// [`ServeLimits::send`] without a byte going out fails, and the connection closes. Any byte
/// that goes out starts the time again. It also marks the connection's line idle once an
/// answer has ended and every byte of it has gone to the network.
struct Sending {
    inner: tokio::net::TcpStream,
    within: Duration,
    stalled: Option<Pin<Box<tokio::time::Sleep>>>,
    line: Arc<Line>,
}

impl Sending {
    /// A write's outcome: progress starts the time again; a wait runs it, and one past it is an
    /// error.
    fn progress<T>(
        &mut self,
        cx: &mut std::task::Context<'_>,
        polled: std::task::Poll<std::io::Result<T>>,
    ) -> std::task::Poll<std::io::Result<T>> {
        use std::task::Poll;
        match polled {
            Poll::Ready(done) => {
                self.stalled = None;
                Poll::Ready(done)
            }
            Poll::Pending => {
                self.line.idle.store(false, Ordering::Release);
                let within = self.within;
                let due = self
                    .stalled
                    .get_or_insert_with(|| Box::pin(tokio::time::sleep(within)));
                match due.as_mut().poll(cx) {
                    Poll::Ready(()) => Poll::Ready(Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "the peer took nothing of the answer in time",
                    ))),
                    Poll::Pending => Poll::Pending,
                }
            }
        }
    }
}

impl tokio::io::AsyncRead for Sending {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        tokio::io::AsyncRead::poll_read(Pin::new(&mut self.get_mut().inner), cx, buf)
    }
}

impl tokio::io::AsyncWrite for Sending {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        let this = self.get_mut();
        let polled = tokio::io::AsyncWrite::poll_write(Pin::new(&mut this.inner), cx, buf);
        this.progress(cx, polled)
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        bufs: &[std::io::IoSlice<'_>],
    ) -> std::task::Poll<std::io::Result<usize>> {
        let this = self.get_mut();
        let polled =
            tokio::io::AsyncWrite::poll_write_vectored(Pin::new(&mut this.inner), cx, bufs);
        this.progress(cx, polled)
    }

    fn is_write_vectored(&self) -> bool {
        tokio::io::AsyncWrite::is_write_vectored(&self.inner)
    }

    /// hyper flushes once its buffer is empty: after an answer has ended, the connection waits
    /// between answers from here.
    fn poll_flush(
        self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        let this = self.get_mut();
        let polled = tokio::io::AsyncWrite::poll_flush(Pin::new(&mut this.inner), cx);
        if matches!(polled, std::task::Poll::Ready(Ok(())))
            && this.line.answered.load(Ordering::Acquire)
            && !this.line.answering.load(Ordering::Acquire)
        {
            this.line.idle.store(true, Ordering::Release);
        }
        this.progress(cx, polled)
    }

    fn poll_shutdown(
        self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        let this = self.get_mut();
        let polled = tokio::io::AsyncWrite::poll_shutdown(Pin::new(&mut this.inner), cx);
        this.progress(cx, polled)
    }
}

/// An answer's body that tells the connection's line when it has ended: when hyper has taken
/// its last frame and drops it.
struct Answer {
    inner: axum::body::Body,
    line: Arc<Line>,
}

impl Drop for Answer {
    fn drop(&mut self) {
        self.line.answered.store(true, Ordering::Release);
        self.line.answering.store(false, Ordering::Release);
    }
}

impl hyper::body::Body for Answer {
    type Data = axum::body::Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<hyper::body::Frame<Self::Data>, Self::Error>>> {
        hyper::body::Body::poll_frame(Pin::new(&mut self.inner), cx)
    }

    fn is_end_stream(&self) -> bool {
        hyper::body::Body::is_end_stream(&self.inner)
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        hyper::body::Body::size_hint(&self.inner)
    }
}

/// The most a connection's read buffer holds: a request's head larger than this is refused
/// (431). The portal's and the edge's heads are a few KiB.
const READ_BUFFER: usize = 64 * 1024;

/// Serve `app` on `listener` over HTTP/1.1 until `shutdown` resolves. Each request carries the
/// peer's address (`ConnectInfo<SocketAddr>`).
///
/// A new connection's first head is due within `limits.first_head`, a kept-alive connection's
/// next head within `limits.idle` of the answer before: one that sends nothing, or too little,
/// is closed then. A request's body is due within `limits.body` of its head ([`BodyLate`]); a
/// handler that answers without reading the whole body closes its connection with the answer.
/// An answer that makes no progress for `limits.send` (its peer takes no byte of it) closes its
/// connection. At most `limits.connections` are open; the next waits in the listen queue until
/// one closes. One peer that is not a listed proxy holds at most `limits.per_peer` of them (an
/// IPv4 address, an IPv6 /64) and its IPv6 /48 at most `limits.per_site`; the listed proxies
/// hold at most `limits.proxies` together. A connection over its share, or one more when every
/// place is taken, takes the place of a connection of the same holder (any, when every place is
/// taken) that waits between answers: that one is closed, nothing in flight on it. With none,
/// a connection over its share is closed at once, unanswered, and one more waits for a place.
/// At the shutdown no connection is accepted, each finishes the answer it is giving and closes,
/// and the future ends once all have.
pub async fn serve<F>(
    listener: tokio::net::TcpListener,
    app: Router,
    limits: ServeLimits,
    shutdown: F,
) -> std::io::Result<()>
where
    F: Future<Output = ()> + Send + 'static,
{
    use hyper::server::conn::http1;
    use hyper_util::rt::{TokioIo, TokioTimer};
    use tokio::sync::{Semaphore, watch};

    let places = Arc::new(Semaphore::new(limits.connections.max(1)));
    let peers = Peers::new(&limits);
    let (first_head, idle, body, send) = (limits.first_head, limits.idle, limits.body, limits.send);
    let mut shutdown = std::pin::pin!(shutdown);
    // `stop` tells the open connections to finish; each holds a `drained` receiver until it ends.
    let (stop, stopping) = watch::channel(false);
    let (drained, open) = watch::channel(());
    'serving: loop {
        let place = 'place: loop {
            if let Ok(place) = places.clone().try_acquire_owned() {
                break 'place place;
            }
            // Every place is taken: a connection that waits between answers makes room, now or
            // when one comes to wait.
            peers.make_room();
            tokio::select! {
                place = places.clone().acquire_owned() => match place {
                    Ok(place) => break 'place place,
                    Err(_) => break 'serving,
                },
                () = tokio::time::sleep(Duration::from_secs(1)) => {}
                () = &mut shutdown => break 'serving,
            }
        };
        let (stream, peer) = tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok(pair) => pair,
                Err(e) => {
                    accept_failed(e).await;
                    continue;
                }
            },
            () = &mut shutdown => break,
        };
        let Some(admitted) = peers.admit(peer.ip()) else {
            drop(stream);
            continue;
        };
        let app = app.clone();
        let mut stopping = stopping.clone();
        let open = open.clone();
        tokio::spawn(async move {
            // Set once the connection's first head has come.
            let asked = Arc::new(AtomicBool::new(false));
            let seen = asked.clone();
            let line = admitted.line.clone();
            let answering = line.clone();
            let service =
                hyper::service::service_fn(move |req: hyper::Request<hyper::body::Incoming>| {
                    seen.store(true, Ordering::Relaxed);
                    answering.idle.store(false, Ordering::Release);
                    answering.answering.store(true, Ordering::Release);
                    let mut req = req.map(|incoming| {
                        axum::body::Body::new(Deadline::new(axum::body::Body::new(incoming), body))
                    });
                    req.extensions_mut()
                        .insert(axum::extract::ConnectInfo(peer));
                    let answered = tower::ServiceExt::oneshot(app.clone(), req);
                    let line = answering.clone();
                    async move {
                        let res = answered.await?;
                        Ok::<_, Infallible>(
                            res.map(|inner| axum::body::Body::new(Answer { inner, line })),
                        )
                    }
                });
            // hyper's own limit is a kept-alive connection's wait for its next head, the
            // longer one; the first head's is the timer below.
            let mut builder = http1::Builder::new();
            builder
                .timer(TokioTimer::new())
                .header_read_timeout(idle)
                .max_buf_size(READ_BUFFER);
            let sending = Sending {
                inner: stream,
                within: send,
                stalled: None,
                line: line.clone(),
            };
            let connection = builder.serve_connection(TokioIo::new(sending), service);
            let mut connection = std::pin::pin!(connection);
            // The stop's own answer is no value: a watch's reference must not live across the
            // connection's last await.
            let stop_asked = async {
                let _ = stopping.wait_for(|stop| *stop).await;
            };
            // Resolves when the first head is due and has not come; never once it has.
            let first_head_missed = async {
                tokio::time::sleep(first_head).await;
                if asked.load(Ordering::Relaxed) {
                    std::future::pending::<()>().await;
                }
            };
            tokio::select! {
                _ = connection.as_mut() => {}
                // Dropping the connection closes it: nothing was asked, nothing is answered.
                () = first_head_missed => {}
                // Closed to make room: it waited between answers, nothing was in flight.
                () = line.close.notified() => {}
                () = stop_asked => {
                    connection.as_mut().graceful_shutdown();
                    let _ = connection.as_mut().await;
                }
            }
            drop(open);
            drop(admitted);
            drop(place);
        });
    }
    stop.send_replace(true);
    drop(listener);
    drop(open);
    drained.closed().await;
    Ok(())
}

/// A failed accept: a connection reset before it was taken is nothing; anything else (no file
/// descriptor left, say) is said and waited out for a second, as hyper's own server did.
async fn accept_failed(e: std::io::Error) {
    use std::io::ErrorKind;
    if matches!(
        e.kind(),
        ErrorKind::ConnectionRefused | ErrorKind::ConnectionAborted | ErrorKind::ConnectionReset
    ) {
        return;
    }
    tracing::error!(error = %e, "a connection could not be accepted");
    tokio::time::sleep(Duration::from_secs(1)).await;
}

/// Resolves when the process is asked to stop: SIGTERM (`docker stop`, a redeploy) or SIGINT.
/// Start the drain from it: stop the loops and let the HTTP server stop accepting. (A process
/// that is PID 1 in its container ignores SIGTERM unless it listens for it.)
pub async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match (
            signal(SignalKind::terminate()),
            signal(SignalKind::interrupt()),
        ) {
            (Ok(mut term), Ok(mut int)) => {
                tokio::select! {
                    _ = term.recv() => {}
                    _ = int.recv() => {}
                }
            }
            _ => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

// Extractors that answer a malformed request with a problem document -------------------------

#[derive(axum::extract::FromRequest)]
#[from_request(via(Json), rejection(AppError))]
pub struct ApiJson<T>(pub T);

#[derive(FromRequestParts)]
#[from_request(via(axum::extract::Query), rejection(AppError))]
pub struct ApiQuery<T>(pub T);

#[derive(FromRequestParts)]
#[from_request(via(axum::extract::Path), rejection(AppError))]
pub struct ApiPath<T>(pub T);

/// An error, as RFC 9457 problem details (`application/problem+json`).
#[derive(utoipa::ToSchema)]
#[schema(as = Problem)]
pub struct ProblemDoc {
    /// Always `about:blank`.
    #[schema(rename = "type")]
    pub kind: String,
    pub title: String,
    pub status: u16,
    /// What went wrong, in a sentence.
    pub detail: Option<String>,
    /// A stable code, for example `singularr.not_found`.
    pub code: String,
    /// The act it is about, when there is one: `GET /api/v1/acts/{id}` reads it.
    pub act: Option<i64>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, middleware::from_fn};
    use tower::ServiceExt;

    #[tokio::test]
    async fn request_id_is_forwarded_or_minted_and_echoed() {
        async fn show(id: RequestId) -> String {
            id.0
        }
        let app = Router::new()
            .route("/", get(show))
            .layer(from_fn(request_id));

        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/")
                    .header("x-request-id", "abc-123")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.headers().get("x-request-id").unwrap(), "abc-123");
        let body = axum::body::to_bytes(res.into_body(), 1024).await.unwrap();
        assert_eq!(&body[..], b"abc-123");

        let res = app
            .oneshot(
                Request::builder()
                    .uri("/")
                    .header("x-request-id", "bad id with spaces")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let minted = res
            .headers()
            .get("x-request-id")
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        assert_eq!(minted.len(), 36, "a uuid was minted instead: {minted}");
    }

    #[tokio::test]
    async fn problem_renders_as_problem_json_with_its_status() {
        let mut p = Problem::new(StatusCode::BAD_REQUEST, "test.invalid", "Invalid request");
        p.detail = Some("name is required".to_string());
        let res = p.into_response();
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            res.headers().get("content-type").unwrap(),
            "application/problem+json"
        );
        let body: serde_json::Value =
            serde_json::from_slice(&axum::body::to_bytes(res.into_body(), 4096).await.unwrap())
                .unwrap();
        assert_eq!(body["type"], "about:blank");
        assert_eq!(body["code"], "test.invalid");
        assert_eq!(body["status"], 400);
        assert_eq!(body["detail"], "name is required");

        let bare = Problem::new(StatusCode::NOT_FOUND, "test.missing", "Not found");
        let body = serde_json::to_value(&bare).unwrap();
        assert!(body.get("detail").is_none(), "an absent detail is left out");
    }

    #[tokio::test]
    async fn health_routes_report_ready_and_not_ready() {
        let down: ReadyCheck = Arc::new(|| Box::pin(async { Err("db down".to_string()) }));
        let app: Router = health_routes(down);
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/healthz")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let res = app
            .oneshot(
                Request::builder()
                    .uri("/readyz")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
        // Fixed words: the reason is the log's, never the answer's.
        let body = axum::body::to_bytes(res.into_body(), 1024).await.unwrap();
        assert_eq!(&body[..], b"not ready");

        let up: ReadyCheck = Arc::new(|| Box::pin(async { Ok(()) }));
        let res = health_routes::<()>(up)
            .oneshot(
                Request::builder()
                    .uri("/readyz")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
    }

    /// Everything a connection sends until it ends, or `None` when it is still open after 5 s.
    async fn until_closed(stream: &mut tokio::net::TcpStream) -> Option<String> {
        closed_within(stream, Duration::from_secs(5)).await
    }

    /// Everything a connection sends until it ends, or `None` when it is still open after
    /// `wait`.
    async fn closed_within(stream: &mut tokio::net::TcpStream, wait: Duration) -> Option<String> {
        use tokio::io::AsyncReadExt;
        let mut seen = Vec::new();
        let mut buf = [0u8; 1024];
        tokio::time::timeout(wait, async {
            loop {
                match stream.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => seen.extend_from_slice(&buf[..n]),
                }
            }
        })
        .await
        .ok()?;
        Some(String::from_utf8_lossy(&seen).into_owned())
    }

    /// What a connection sends until `end` is among it, it closes, or 2 s pass.
    async fn answer_until(stream: &mut tokio::net::TcpStream, end: &str) -> String {
        use tokio::io::AsyncReadExt;
        let mut seen = Vec::new();
        let mut buf = [0u8; 1024];
        let _ = tokio::time::timeout(Duration::from_secs(2), async {
            while !String::from_utf8_lossy(&seen).contains(end) {
                match stream.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => seen.extend_from_slice(&buf[..n]),
                }
            }
        })
        .await;
        String::from_utf8_lossy(&seen).into_owned()
    }

    /// A connection to `to` from the loopback address `from` (each address of 127.0.0.0/8 is
    /// this machine's on Linux, where the gate runs).
    async fn connect_from(from: &str, to: SocketAddr) -> tokio::net::TcpStream {
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.bind(format!("{from}:0").parse().unwrap()).unwrap();
        socket.connect(to).await.unwrap()
    }

    /// Limits of a test: the portal's, with these times and shares.
    fn limits_of(first_head: u64, idle: u64, body: u64, per_peer: usize) -> ServeLimits {
        ServeLimits {
            first_head: Duration::from_millis(first_head),
            idle: Duration::from_millis(idle),
            body: Duration::from_millis(body),
            connections: 8,
            per_peer,
            ..ServeLimits::PORTAL
        }
    }

    /// A connection that sends nothing is closed once its first head is due. One that asked
    /// and was answered is closed when it sends nothing more.
    #[tokio::test]
    async fn a_connection_that_sends_nothing_is_closed() {
        use tokio::io::AsyncWriteExt;
        let app: Router = Router::new().route("/", get(|| async { "answered" }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let limits = limits_of(300, 2_000, 2_000, 8);
        tokio::spawn(serve(listener, app, limits, std::future::pending()));
        let mut silent = tokio::net::TcpStream::connect(addr).await.unwrap();
        assert!(
            until_closed(&mut silent).await.is_some(),
            "a connection that sends nothing is closed"
        );
        let mut asked = tokio::net::TcpStream::connect(addr).await.unwrap();
        asked
            .write_all(b"GET / HTTP/1.1\r\nhost: test\r\n\r\n")
            .await
            .unwrap();
        let seen = until_closed(&mut asked)
            .await
            .expect("a connection that sends nothing more after its answer is closed");
        assert!(
            seen.starts_with("HTTP/1.1 200") && seen.contains("answered"),
            "{seen}"
        );
    }

    /// Connections beyond the bound wait in the listen queue until one closes.
    #[tokio::test]
    async fn connections_beyond_the_bound_wait_for_one_to_close() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let app: Router = Router::new().route("/", get(|| async { "answered" }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let limits = ServeLimits {
            connections: 1,
            ..limits_of(10_000, 10_000, 10_000, 8)
        };
        tokio::spawn(serve(listener, app, limits, std::future::pending()));
        let first = tokio::net::TcpStream::connect(addr).await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        let mut second = tokio::net::TcpStream::connect(addr).await.unwrap();
        second
            .write_all(b"GET / HTTP/1.1\r\nhost: test\r\n\r\n")
            .await
            .unwrap();
        let mut buf = [0u8; 256];
        assert!(
            tokio::time::timeout(Duration::from_millis(600), second.read(&mut buf))
                .await
                .is_err(),
            "the second connection waits while the first holds the one place"
        );
        drop(first);
        let n = tokio::time::timeout(Duration::from_secs(5), second.read(&mut buf))
            .await
            .expect("the second is answered once the first has closed")
            .unwrap();
        assert!(
            String::from_utf8_lossy(&buf[..n]).starts_with("HTTP/1.1 200"),
            "{}",
            String::from_utf8_lossy(&buf[..n])
        );
    }

    /// A kept-alive connection waits for its next request longer than a new one waits for its
    /// first: an edge that keeps its connections open between requests finds them open. A new
    /// connection that sends part of a head is closed when its first head is due; a kept-alive
    /// one is closed once it has waited its whole time.
    #[tokio::test]
    async fn a_kept_alive_connection_waits_longer_for_its_next_request_than_a_new_one() {
        use tokio::io::AsyncWriteExt;
        const ASK: &[u8] = b"GET / HTTP/1.1\r\nhost: test\r\n\r\n";
        let app: Router = Router::new().route("/", get(|| async { "answered" }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(serve(
            listener,
            app,
            limits_of(300, 3_000, 3_000, 8),
            std::future::pending(),
        ));
        let mut partial = tokio::net::TcpStream::connect(addr).await.unwrap();
        partial.write_all(b"GET / HTTP/1.1\r\nhost:").await.unwrap();
        assert!(
            closed_within(&mut partial, Duration::from_secs(2))
                .await
                .is_some(),
            "a first head that does not end is closed when it is due"
        );
        let mut kept = tokio::net::TcpStream::connect(addr).await.unwrap();
        kept.write_all(ASK).await.unwrap();
        let first = answer_until(&mut kept, "answered").await;
        assert!(first.starts_with("HTTP/1.1 200"), "{first}");
        tokio::time::sleep(Duration::from_secs(1)).await;
        let _ = kept.write_all(ASK).await;
        let second = answer_until(&mut kept, "answered").await;
        assert!(
            second.starts_with("HTTP/1.1 200") && second.contains("answered"),
            "a kept-alive connection idle past a first head's time is answered again: {second:?}"
        );
        assert!(
            until_closed(&mut kept).await.is_some(),
            "a kept-alive connection is closed once it has waited its whole time"
        );
    }

    /// A request's body is due within its time from the head: a head followed by part of a
    /// body and then nothing reads late at that time, is answered, and its connection closes.
    /// A body that comes in time is read.
    #[tokio::test]
    async fn a_request_s_body_is_due_within_its_time() {
        use axum::routing::post;
        use tokio::io::AsyncWriteExt;
        async fn read(req: Request) -> Response {
            match axum::body::to_bytes(req.into_body(), 1024).await {
                Ok(bytes) => format!("read {}", bytes.len()).into_response(),
                Err(e) if body_late(&e) => (StatusCode::REQUEST_TIMEOUT, "late").into_response(),
                Err(_) => StatusCode::PAYLOAD_TOO_LARGE.into_response(),
            }
        }
        let app: Router = Router::new().route("/", post(read));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(serve(
            listener,
            app,
            limits_of(10_000, 10_000, 300, 8),
            std::future::pending(),
        ));
        let mut stalled = tokio::net::TcpStream::connect(addr).await.unwrap();
        stalled
            .write_all(b"POST / HTTP/1.1\r\nhost: test\r\ncontent-length: 100\r\n\r\n0123456789")
            .await
            .unwrap();
        let seen = closed_within(&mut stalled, Duration::from_secs(3))
            .await
            .expect("a body that stops ends at its time, and so does its connection");
        assert!(
            seen.starts_with("HTTP/1.1 408") && seen.contains("late"),
            "{seen}"
        );
        let mut whole = tokio::net::TcpStream::connect(addr).await.unwrap();
        whole
            .write_all(b"POST / HTTP/1.1\r\nhost: test\r\ncontent-length: 5\r\n\r\nhello")
            .await
            .unwrap();
        let seen = answer_until(&mut whole, "read 5").await;
        assert!(seen.starts_with("HTTP/1.1 200"), "{seen}");
    }

    /// One peer holds at most its share of the connections: an IPv4 address or an IPv6 /64 its
    /// own, an IPv6 /48 a larger one, the listed proxies together theirs. A place comes back when
    /// its connection closes, and nothing is kept of a peer with none open.
    #[test]
    fn one_peer_holds_no_more_than_its_share() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        let limits = ServeLimits {
            per_peer: 2,
            per_site: 3,
            proxies: 3,
            ..ServeLimits::PORTAL
        }
        .with_proxies(&[ip("192.0.2.10")]);
        let peers = Peers::new(&limits);
        let a1 = peers.admit(ip("203.0.113.5")).expect("a first");
        let a2 = peers.admit(ip("203.0.113.5")).expect("a second");
        assert!(peers.admit(ip("203.0.113.5")).is_none(), "a third");
        assert!(
            peers.admit(ip("::ffff:203.0.113.5")).is_none(),
            "the same address, mapped into IPv6"
        );
        assert!(peers.admit(ip("203.0.113.6")).is_some(), "another address");
        drop(a1);
        let a3 = peers
            .admit(ip("203.0.113.5"))
            .expect("a place once one closed");
        let b1 = peers.admit(ip("2001:db8:1:1::1")).expect("a first /64");
        let b2 = peers
            .admit(ip("2001:db8:1:1:ffff::2"))
            .expect("the same /64");
        assert!(
            peers.admit(ip("2001:db8:1:1::3")).is_none(),
            "a third in one /64"
        );
        let b3 = peers.admit(ip("2001:db8:1:2::1")).expect("another /64");
        assert!(
            peers.admit(ip("2001:db8:1:3::1")).is_none(),
            "a fourth in one /48"
        );
        assert!(peers.admit(ip("2001:db8:2:1::1")).is_some(), "another /48");
        let through: Vec<Admitted> = (0..3)
            .map(|_| peers.admit(ip("192.0.2.10")).expect("the proxy"))
            .collect();
        assert!(
            peers.admit(ip("192.0.2.10")).is_none(),
            "a fourth through the proxies"
        );
        assert!(peers.admit(ip("::ffff:192.0.2.10")).is_none());
        assert!(
            peers.admit(ip("203.0.113.9")).is_some(),
            "a peer that comes straight still has room"
        );
        // A connection that waits between answers makes room for a new one of its holder; one
        // that is answering does not.
        a2.line.idle.store(true, Ordering::Release);
        let a4 = peers
            .admit(ip("203.0.113.5"))
            .expect("the place of the one between answers");
        drop(a2);
        assert!(
            peers.admit(ip("203.0.113.5")).is_none(),
            "a3 and a4 are answering, and a2's place was counted once"
        );
        drop((a3, a4, b1, b2, b3, through));
        assert_eq!(peers.held(), 0, "nothing is kept of peers with none open");
    }

    /// An answer its peer does not take (a client, or an edge that relays to one, that stops
    /// reading) makes no progress: its connection is closed once the send time has passed, and
    /// its place goes to the next connection.
    #[tokio::test]
    async fn an_answer_its_peer_does_not_take_frees_its_place_within_the_send_time() {
        use tokio::io::AsyncWriteExt;
        let big = axum::body::Bytes::from(vec![b'x'; 64 << 20]);
        let app: Router = Router::new()
            .route("/", get(|| async { "answered" }))
            .route(
                "/big",
                get(move || {
                    let big = big.clone();
                    async move { big }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let limits = ServeLimits {
            connections: 1,
            send: Duration::from_millis(300),
            ..limits_of(10_000, 10_000, 10_000, 8)
        };
        tokio::spawn(serve(listener, app, limits, std::future::pending()));
        let mut stuck = connect_from("127.0.0.1", addr).await;
        stuck
            .write_all(b"GET /big HTTP/1.1\r\nhost: test\r\n\r\n")
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        let mut next = connect_from("127.0.0.2", addr).await;
        next.write_all(b"GET / HTTP/1.1\r\nhost: test\r\nconnection: close\r\n\r\n")
            .await
            .unwrap();
        let seen = until_closed(&mut next)
            .await
            .expect("the next connection has the place once the stuck answer is given up");
        assert!(
            seen.starts_with("HTTP/1.1 200") && seen.contains("answered"),
            "{seen}"
        );
        drop(stuck);
    }

    /// A connection that waits between answers holds nothing in flight: when its peer's share
    /// is full, the peer's next connection takes its place, and it is closed. A connection that
    /// is answering keeps its place: the next one is closed at once.
    #[tokio::test]
    async fn a_connection_between_answers_makes_room_for_a_new_one() {
        use tokio::io::AsyncWriteExt;
        const ASK: &[u8] = b"GET / HTTP/1.1\r\nhost: test\r\n\r\n";
        let app: Router = Router::new()
            .route("/", get(|| async { "answered" }))
            .route(
                "/slow",
                get(|| async {
                    tokio::time::sleep(Duration::from_millis(1500)).await;
                    "slow"
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let limits = ServeLimits {
            proxies: 1,
            ..limits_of(10_000, 10_000, 10_000, 1)
        }
        .with_proxies(&["127.0.0.3".parse().unwrap()]);
        tokio::spawn(serve(listener, app, limits, std::future::pending()));
        let mut first = connect_from("127.0.0.1", addr).await;
        first.write_all(ASK).await.unwrap();
        let seen = answer_until(&mut first, "answered").await;
        assert!(seen.starts_with("HTTP/1.1 200"), "{seen}");
        tokio::time::sleep(Duration::from_millis(100)).await;
        let mut second = connect_from("127.0.0.1", addr).await;
        second.write_all(ASK).await.unwrap();
        let seen = answer_until(&mut second, "answered").await;
        assert!(
            seen.starts_with("HTTP/1.1 200") && seen.contains("answered"),
            "the peer's next connection takes the place of the one between answers: {seen:?}"
        );
        assert!(
            closed_within(&mut first, Duration::from_secs(2))
                .await
                .is_some(),
            "the one between answers is closed"
        );
        let mut busy = connect_from("127.0.0.3", addr).await;
        busy.write_all(b"GET /slow HTTP/1.1\r\nhost: test\r\n\r\n")
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        let mut over = connect_from("127.0.0.3", addr).await;
        assert_eq!(
            closed_within(&mut over, Duration::from_secs(1))
                .await
                .as_deref(),
            Some(""),
            "the proxies' one place is answering: the next connection is closed at once"
        );
        let seen = answer_until(&mut busy, "slow").await;
        assert!(
            seen.starts_with("HTTP/1.1 200") && seen.contains("slow"),
            "{seen}"
        );
    }

    /// When every place of the listener is taken, a connection that waits between answers is
    /// closed for the next one.
    #[tokio::test]
    async fn a_full_listener_closes_a_connection_between_answers_for_the_next() {
        use tokio::io::AsyncWriteExt;
        let app: Router = Router::new().route("/", get(|| async { "answered" }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let limits = ServeLimits {
            connections: 1,
            ..limits_of(10_000, 10_000, 10_000, 8)
        };
        tokio::spawn(serve(listener, app, limits, std::future::pending()));
        let mut first = connect_from("127.0.0.1", addr).await;
        first
            .write_all(b"GET / HTTP/1.1\r\nhost: test\r\n\r\n")
            .await
            .unwrap();
        let seen = answer_until(&mut first, "answered").await;
        assert!(seen.starts_with("HTTP/1.1 200"), "{seen}");
        let mut next = connect_from("127.0.0.2", addr).await;
        next.write_all(b"GET / HTTP/1.1\r\nhost: test\r\nconnection: close\r\n\r\n")
            .await
            .unwrap();
        let seen = until_closed(&mut next)
            .await
            .expect("the next connection has the place of the one between answers");
        assert!(seen.starts_with("HTTP/1.1 200"), "{seen}");
        assert!(
            closed_within(&mut first, Duration::from_secs(2))
                .await
                .is_some()
        );
    }

    /// Through the listener: a third connection of one peer is closed at once, another peer is
    /// answered, and a listed proxy holds more than one peer's share.
    #[tokio::test]
    async fn the_listener_closes_a_connection_over_its_peer_s_share() {
        use tokio::io::AsyncWriteExt;
        let app: Router = Router::new().route("/", get(|| async { "answered" }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let limits = ServeLimits {
            proxies: 3,
            ..limits_of(10_000, 10_000, 10_000, 2)
        }
        .with_proxies(&["127.0.0.3".parse().unwrap()]);
        tokio::spawn(serve(listener, app, limits, std::future::pending()));
        let mut held = Vec::new();
        for _ in 0..2 {
            held.push(connect_from("127.0.0.1", addr).await);
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        let mut third = connect_from("127.0.0.1", addr).await;
        assert_eq!(
            closed_within(&mut third, Duration::from_secs(1))
                .await
                .as_deref(),
            Some(""),
            "a third connection of one peer is closed at once, unanswered"
        );
        for _ in 0..3 {
            held.push(connect_from("127.0.0.3", addr).await);
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        for (from, what) in [
            ("127.0.0.1", "a peer at its share"),
            ("127.0.0.3", "the proxies at theirs"),
        ] {
            let mut over = connect_from(from, addr).await;
            assert_eq!(
                closed_within(&mut over, Duration::from_secs(1))
                    .await
                    .as_deref(),
                Some(""),
                "{what}"
            );
        }
        let mut other = connect_from("127.0.0.2", addr).await;
        other
            .write_all(b"GET / HTTP/1.1\r\nhost: test\r\nconnection: close\r\n\r\n")
            .await
            .unwrap();
        let seen = until_closed(&mut other)
            .await
            .expect("another peer is answered");
        assert!(seen.starts_with("HTTP/1.1 200"), "{seen}");
        drop(held);
    }

    /// `singularrd health` asks `/readyz` of a server that listens: 200 is ready, 503 is not,
    /// and no answer is not either. A wildcard listen address is asked at the loopback.
    #[tokio::test]
    async fn the_health_command_asks_readyz_at_the_listen_address() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let up = Arc::new(AtomicBool::new(true));
        let flag = up.clone();
        let check: ReadyCheck = Arc::new(move || {
            let ready = flag.load(Ordering::SeqCst);
            Box::pin(async move {
                if ready {
                    Ok(())
                } else {
                    Err("the database does not answer".to_string())
                }
            })
        });
        let app: Router = health_routes(check);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let wait = Duration::from_secs(5);
        assert_eq!(check_health(&addr.to_string(), wait).await, Ok(()));
        up.store(false, Ordering::SeqCst);
        let err = check_health(&addr.to_string(), wait).await.unwrap_err();
        assert!(
            err.contains("503")
                && err.contains("not ready")
                && !err.contains("the database does not answer"),
            "{err}"
        );
        // The way out of the health command: that address with that one GET. Every other path
        // and host is refused before anything is sent.
        let base = format!("http://{addr}");
        let out = Outbound::direct("singularrd", &base, "/readyz", wait).unwrap();
        for other in ["/healthz", "/api/v1/whoami", "/readyz/x", "/"] {
            let e = out
                .send(OutRequest::get(format!("{base}{other}")))
                .await
                .unwrap_err();
            assert!(
                matches!(e, crate::outbound::OutboundError::NotListed { .. }),
                "{other}: {e}"
            );
        }
        let e = out
            .send(OutRequest::get("http://127.0.0.2:9/readyz"))
            .await
            .unwrap_err();
        assert!(
            matches!(e, crate::outbound::OutboundError::HostNotAllowed { .. }),
            "{e}"
        );
        // Only an address of this machine, written as one.
        for elsewhere in [
            "http://192.0.2.1:3000",
            "http://localhost:3000",
            "http://example.org",
        ] {
            assert!(
                Outbound::direct("singularrd", elsewhere, "/readyz", wait).is_err(),
                "{elsewhere}"
            );
        }
        // Nothing listens there any more.
        let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let gone = closed.local_addr().unwrap();
        drop(closed);
        assert!(check_health(&gone.to_string(), wait).await.is_err());
        assert_eq!(
            ready_url("0.0.0.0:3000").unwrap(),
            "http://127.0.0.1:3000/readyz"
        );
        assert_eq!(ready_url("[::]:3000").unwrap(), "http://[::1]:3000/readyz");
        assert_eq!(
            ready_url(" 10.0.0.5:8080 ").unwrap(),
            "http://10.0.0.5:8080/readyz"
        );
        assert!(ready_url("nowhere").is_err());
    }
}
