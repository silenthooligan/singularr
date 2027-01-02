//! The router of Singularr Requests, built from the request routes alone.
//!
//! No owner route is registered here, so none can answer: `/api/v1/...`, `/metrics`,
//! `/api/docs`, the owner pages and their server functions all answer 404. The identity headers
//! of the edge (`X-Auth-Request-*`, `X-Edge-Token`) and `Authorization` are removed from
//! every request before a handler runs, and no handler reads them: on this face a person is
//! their session cookie and nothing else, the owner included.

use super::html::{self, Card, Here, SeasonRow, Shell};
use super::plex::PlexSignIn;
use super::session::{
    self, LIMITER_KEYS, Limiter, PIN_COOKIE, PIN_SECS, RATINGS_COOKIE, SESSION_COOKIE,
    SESSION_DAYS, Spent, client_key, form_pairs, own_cookies, same_origin, set_cookie,
    token_sha256,
};
use crate::catalog::model::TitleKind;
use crate::core::config::{FACE_PROXIES_VAR, RequestsFaceConfig};
use crate::core::http;
use crate::engines::model::DiscoverList;
use crate::metadata::record::RatingSource;
use crate::metadata::{MetadataProvider, tmdb::Tmdb};
use crate::requests::model::{FaceRules, FaceSession};
use crate::requests::store as requests_store;
use axum::extract::{ConnectInfo, Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Router};
use chrono::Utc;
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;
use tokio::sync::{Semaphore, SemaphorePermit};

/// The content security policy of every page: no script at all, styles, fonts and the manifest
/// from this face, images from here and TMDB, forms only to this face and to Plex's sign-in.
pub const CSP: &str = "default-src 'none'; style-src 'self'; img-src 'self' https://image.tmdb.org; font-src 'self'; manifest-src 'self'; form-action 'self' https://app.plex.tv; base-uri 'none'; frame-ancestors 'none'";

/// The policy of the one page with a script: the Updates page, when this person can turn a device
/// on. The script and the service worker come from this face and reach nothing.
pub const CSP_DEVICES: &str = "default-src 'none'; script-src 'self'; worker-src 'self'; style-src 'self'; img-src 'self' https://image.tmdb.org; font-src 'self'; manifest-src 'self'; form-action 'self' https://app.plex.tv; base-uri 'none'; frame-ancestors 'none'";

/// New requests one person may make in an hour (the database refuses more than 30).
pub use requests_store::REQUESTS_PER_HOUR;

/// Legacy aliases cannot stand in for the explicit revision on a 4K form.
pub const FOUR_K_KEYS: &[&str] = &["4k", "is4k", "is_4k", "uhd", "quality", "tier"];

/// Sign-in starts one client may make: 5 at once, one more every 2 minutes.
pub const SIGNINS: (usize, Duration) = (5, Duration::from_secs(600));
/// Reads of a PIN one client may make: 120 at once, one more every 5 s. The waiting page asks
/// every 3 s.
pub const PIN_READS: (usize, Duration) = (120, Duration::from_secs(600));
/// Sign-in starts one IPv6 /48 may make, over all its /64s: 20 at once, one more every 30 s.
pub const SIGNINS_SITE: (usize, Duration) = (20, Duration::from_secs(600));
/// Reads of a PIN one IPv6 /48 may make, over all its /64s: 480 at once, one more every 1.25 s.
pub const PIN_READS_SITE: (usize, Duration) = (480, Duration::from_secs(600));
/// Sign-ins this portal has at plex.tv at once, over all clients. More wait their turn.
pub const PLEX_AT_ONCE: usize = 4;
/// How long a sign-in waits for its turn at plex.tv before it is told to try again.
pub const PLEX_TURN: Duration = Duration::from_secs(10);

pub struct FaceInner {
    pub config: RequestsFaceConfig,
    pub pool: sqlx::PgPool,
    pub plex: PlexSignIn,
    /// TMDB with the token in use. In the full process it changes with the connection the owner
    /// saves ([`FaceState::use_token`]).
    tmdb: RwLock<Arc<Tmdb>>,
    out: crate::core::outbound::Outbound,
    /// Sign-ins started per client ([`SIGNINS`]).
    pub signins: Limiter,
    /// Reads of a PIN per client ([`PIN_READS`]).
    pub polls: Limiter,
    /// Sign-ins started per IPv6 /48 ([`SIGNINS_SITE`]).
    pub signins_site: Limiter,
    /// Reads of a PIN per IPv6 /48 ([`PIN_READS_SITE`]).
    pub polls_site: Limiter,
    /// Whether a peer that forwards without being listed was named in the log.
    pub forwarder_named: AtomicBool,
    /// Turns at plex.tv over all clients ([`PLEX_AT_ONCE`]): a burst of sign-ins waits rather
    /// than reaching plex.tv all at once, and none is refused for another client's.
    pub plex_turns: Semaphore,
    /// Sign-ins whose Plex token was read: their PIN cookies start nothing more.
    pub spent: Spent,
}

#[derive(Clone)]
pub struct FaceState(pub Arc<FaceInner>);

impl std::ops::Deref for FaceState {
    type Target = FaceInner;
    fn deref(&self) -> &FaceInner {
        &self.0
    }
}

impl FaceState {
    pub fn new(
        config: RequestsFaceConfig,
        pool: sqlx::PgPool,
        out: crate::core::outbound::Outbound,
    ) -> FaceState {
        FaceState(Arc::new(FaceInner {
            plex: PlexSignIn::new(out.clone()),
            tmdb: RwLock::new(Arc::new(Tmdb::new(config.tmdb_token.clone(), out.clone()))),
            out,
            config,
            pool,
            signins: Limiter::new(SIGNINS.0, SIGNINS.1),
            polls: Limiter::new(PIN_READS.0, PIN_READS.1),
            signins_site: Limiter::new(SIGNINS_SITE.0, SIGNINS_SITE.1),
            polls_site: Limiter::new(PIN_READS_SITE.0, PIN_READS_SITE.1),
            forwarder_named: AtomicBool::new(false),
            plex_turns: Semaphore::new(PLEX_AT_ONCE),
            spent: Spent::new(Duration::from_secs(PIN_SECS as u64), LIMITER_KEYS),
        }))
    }

    /// TMDB as it is asked now.
    pub fn tmdb(&self) -> Arc<Tmdb> {
        self.tmdb.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Whether there is a token, so titles can be looked up.
    fn looks_up(&self) -> bool {
        self.tmdb().info().configured
    }

    /// Ask TMDB with this token from now on.
    pub fn use_token(&self, token: Option<String>) {
        let next = Arc::new(Tmdb::new(token, self.out.clone()));
        *self.tmdb.write().unwrap_or_else(|e| e.into_inner()) = next;
    }

    /// The client a request's limits count ([`client_key`]).
    fn client(
        &self,
        headers: &HeaderMap,
        peer: Option<&Extension<ConnectInfo<SocketAddr>>>,
    ) -> IpAddr {
        client_key(
            headers,
            peer.map(|p| p.0.0.ip()),
            &self.config.trusted_proxies,
        )
    }

    /// A turn at plex.tv, waited for at most [`PLEX_TURN`].
    async fn plex_turn(&self) -> Option<SemaphorePermit<'_>> {
        tokio::time::timeout(PLEX_TURN, self.plex_turns.acquire())
            .await
            .ok()
            .and_then(Result::ok)
    }

    /// What the log says, the first time only, when a peer that is not a listed proxy sends
    /// `X-Forwarded-For`: a proxy in front of the portal that is not listed puts every visitor
    /// in one client.
    pub fn unlisted_forwarder(&self, headers: &HeaderMap, peer: Option<IpAddr>) -> Option<String> {
        let peer = peer?.to_canonical();
        if !headers.contains_key("x-forwarded-for")
            || self
                .config
                .trusted_proxies
                .iter()
                .any(|p| p.to_canonical() == peer)
            || self.forwarder_named.swap(true, Ordering::Relaxed)
        {
            return None;
        }
        Some(format!(
            "{peer} sent X-Forwarded-For but is not listed in {FACE_PROXIES_VAR}: its header is not read, so every visitor that comes through it counts as one client, for the sign-in limits and for the connections one peer may hold. If it is the proxy in front of the portal, add its address to {FACE_PROXIES_VAR}."
        ))
    }

    /// Whether `client` may start a sign-in now: its own allowance first, then its IPv6 /48's.
    fn may_start(&self, client: IpAddr) -> bool {
        self.signins.allow(client)
            && session::client_site(client).is_none_or(|site| self.signins_site.allow(site))
    }

    /// Whether `client` may read a PIN now: its own allowance first, then its IPv6 /48's.
    fn may_read_pin(&self, client: IpAddr) -> bool {
        self.polls.allow(client)
            && session::client_site(client).is_none_or(|site| self.polls_site.allow(site))
    }
}

/// Name in the log, once, a peer that sends `X-Forwarded-For` and is not a listed proxy
/// ([`FaceState::unlisted_forwarder`]).
async fn notice_forwarders(State(state): State<FaceState>, req: Request, next: Next) -> Response {
    let peer = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|c| c.0.ip());
    if let Some(warning) = state.unlisted_forwarder(req.headers(), peer) {
        tracing::warn!("{warning}");
    }
    next.run(req).await
}

/// The limits of the portal's listener ([`http::serve`]), with its listed proxies.
pub fn serve_limits(config: &RequestsFaceConfig) -> http::ServeLimits {
    http::ServeLimits::PORTAL.with_proxies(&config.trusted_proxies)
}

/// The whole router of the face.
pub fn router(state: FaceState) -> Router {
    Router::new()
        .route("/", get(discover))
        .route("/signin", get(signin_page).post(signin_start))
        .route("/signin/plex", get(signin_back))
        .route("/signout", post(signout))
        .route("/search", get(search))
        .route("/preferences/ratings", post(save_poster_sources))
        .route("/movie/{tmdb}", get(movie_page))
        .route("/show/{tmdb}", get(show_page))
        .route("/show/{tmdb}/season/{season}", get(episode_page))
        .route("/movie/{tmdb}/request", post(movie_request))
        .route("/show/{tmdb}/request", post(show_request))
        .route("/requests", get(my_requests))
        .route("/requests/withdraw", post(withdraw))
        .route("/requests/report", post(report_issue))
        .route("/requests/watchlist", post(choose_watchlist))
        .route(
            "/requests/updates",
            get(request_updates).post(save_request_mail),
        )
        .route("/requests/devices", post(choose_device))
        .route("/sw.js", get(service_worker))
        .route("/assets/device.js", get(device_script))
        .route("/assets/requests.css", get(stylesheet))
        .route("/assets/fonts/{file}", get(font))
        .route("/brand/{file}", get(brand))
        .route("/manifest.webmanifest", get(manifest))
        .route("/robots.txt", get(robots))
        .route("/healthz", get(|| async { (StatusCode::OK, "ok") }))
        .route("/readyz", get(ready))
        .fallback(not_found)
        .layer(axum::middleware::from_fn(face_headers))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            notice_forwarders,
        ))
        .with_state(state)
}

/// Remove the edge's identity headers before anything runs; add the security headers after.
async fn face_headers(mut req: Request, next: Next) -> Response {
    let drop: Vec<header::HeaderName> = req
        .headers()
        .keys()
        .filter(|n| {
            let n = n.as_str();
            n.starts_with("x-auth-request-")
                || n.starts_with("x-forwarded-user")
                || n.starts_with("x-forwarded-email")
                || n.starts_with("x-forwarded-preferred-username")
                || n == "x-edge-token"
                || n == "authorization"
        })
        .cloned()
        .collect();
    for name in drop {
        req.headers_mut().remove(name);
    }
    let mut res = next.run(req).await;
    let h = res.headers_mut();
    // Only the Updates page sets a policy of its own.
    h.entry(header::CONTENT_SECURITY_POLICY)
        .or_insert(HeaderValue::from_static(CSP));
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    // With `no-referrer` a browser sends `Origin: null` with the site's own forms.
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("same-origin"),
    );
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(
        "cross-origin-opener-policy",
        HeaderValue::from_static("same-origin"),
    );
    h.insert(
        "permissions-policy",
        HeaderValue::from_static("camera=(), microphone=(), geolocation=(), interest-cohort=()"),
    );
    if !h.contains_key(header::CACHE_CONTROL) {
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    res
}

// Responses -------------------------------------------------------------------------------------

fn html_response(status: StatusCode, body: String) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        body,
    )
        .into_response()
}

fn see_other(location: &str, cookies: &[String]) -> Response {
    let mut res = (
        StatusCode::SEE_OTHER,
        [(header::LOCATION, location.to_string())],
    )
        .into_response();
    for c in cookies {
        if let Ok(v) = HeaderValue::from_str(c) {
            res.headers_mut().append(header::SET_COOKIE, v);
        }
    }
    res
}

fn with_cookies(mut res: Response, cookies: &[String]) -> Response {
    for c in cookies {
        if let Ok(v) = HeaderValue::from_str(c) {
            res.headers_mut().append(header::SET_COOKIE, v);
        }
    }
    res
}

fn failed(e: impl std::fmt::Display, what: &str) -> Response {
    tracing::error!(error = %e, "{what}");
    html_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        html::message(None, "Something went wrong", "Try again in a moment."),
    )
}

// Who is asking ------------------------------------------------------------------------------------

/// The session token of the request's cookie, when it has the shape of one.
fn token_of(headers: &HeaderMap) -> Option<String> {
    let cookie = headers.get(header::COOKIE).and_then(|v| v.to_str().ok());
    own_cookies(cookie)
        .remove(SESSION_COOKIE)
        .filter(|t| session::plausible_token(t))
}

/// The signed-in person, from the database's view of the cookie's session.
async fn person(
    state: &FaceState,
    headers: &HeaderMap,
) -> Result<Option<(FaceSession, String)>, sqlx::Error> {
    let Some(token) = token_of(headers) else {
        return Ok(None);
    };
    Ok(requests_store::face_session(&state.pool, &token)
        .await?
        .map(|s| (s, token)))
}

fn is_same_origin(state: &FaceState, headers: &HeaderMap) -> bool {
    let text = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    same_origin(
        text("sec-fetch-site"),
        text("origin"),
        &state.config.public_url,
    )
}

async fn rules(state: &FaceState) -> Option<FaceRules> {
    requests_store::face_rules(&state.pool).await.ok().flatten()
}

fn shell<'a>(person: &'a FaceSession, rules: Option<&'a FaceRules>, here: Here) -> Shell<'a> {
    Shell {
        person,
        quality: Default::default(),
        owner_url: rules.and_then(|r| r.owner_url.as_deref()),
        here,
        poster_sources: None,
    }
}

/// The state of each title of a list: (kind, TMDB id) to its state.
async fn states(state: &FaceState, ids: &[i64]) -> HashMap<(String, i64), String> {
    match requests_store::face_availability(&state.pool, ids).await {
        Ok(rows) => rows.into_iter().map(|(k, id, s)| ((k, id), s)).collect(),
        Err(e) => {
            tracing::warn!(error = %e, "the titles' states could not be read");
            HashMap::new()
        }
    }
}

macro_rules! signed_in {
    ($state:expr, $headers:expr) => {
        match person(&$state, &$headers).await {
            Ok(Some(found)) => found,
            Ok(None) => return see_other("/signin", &[]),
            Err(e) => return failed(e, "the session could not be read"),
        }
    };
}

// Pages ----------------------------------------------------------------------------------------------

fn poster_sources(headers: &HeaderMap) -> Option<Vec<&'static str>> {
    let cookie = headers.get(header::COOKIE).and_then(|v| v.to_str().ok());
    own_cookies(cookie).get(RATINGS_COOKIE).map(|saved| {
        html::SOURCES
            .iter()
            .filter_map(|&(id, _)| saved.split('.').any(|s| s == id).then_some(id))
            .collect()
    })
}

async fn save_poster_sources(
    State(state): State<FaceState>,
    headers: HeaderMap,
    req: Request,
) -> Response {
    if !is_same_origin(&state, &headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let _ = signed_in!(state, headers);
    let Ok(body) = axum::body::to_bytes(req.into_body(), 1024).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    let pairs = form_pairs(&String::from_utf8_lossy(&body));
    let chosen: Vec<&str> = html::SOURCES
        .iter()
        .filter_map(|&(id, _)| {
            pairs
                .iter()
                .any(|(k, v)| k == "source" && v == id)
                .then_some(id)
        })
        .collect();
    let value = if chosen.is_empty() {
        "none".to_string()
    } else {
        chosen.join(".")
    };
    see_other("/", &[set_cookie(RATINGS_COOKIE, &value, 365 * 86_400)])
}

async fn cached_ratings(
    state: &FaceState,
    keys: &[(String, i64)],
) -> HashMap<(String, i64), Vec<RatingSource>> {
    requests_store::face_ratings(&state.pool, keys)
        .await
        .unwrap_or_else(|e| {
            tracing::warn!(error = %e, "the titles' ratings could not be read");
            HashMap::new()
        })
}

async fn discover(State(state): State<FaceState>, headers: HeaderMap) -> Response {
    let (me, _) = signed_in!(state, headers);
    let rules = rules(&state).await;
    let items = match requests_store::face_discover(&state.pool).await {
        Ok(items) => items,
        Err(e) => return failed(e, "the discover lists could not be read"),
    };
    let ids: Vec<i64> = items.iter().map(|i| i.tmdb_id).collect();
    let marks = states(&state, &ids).await;
    let lists: Vec<(&str, Vec<Card<'_>>)> = DiscoverList::ALL
        .iter()
        .map(|list| {
            let cards = items
                .iter()
                .filter(|i| i.list == list.as_str())
                .map(|i| Card {
                    kind: &i.kind,
                    tmdb_id: i.tmdb_id,
                    title: &i.title,
                    ratings: &i.rating_sources,
                    year: i.year,
                    poster_path: i.poster_path.as_deref(),
                    poster_hash: i.poster_hash.as_deref(),
                    state: marks.get(&(i.kind.clone(), i.tmdb_id)).map(String::as_str),
                })
                .collect();
            (list.label(), cards)
        })
        .collect();
    let mut shell = shell(&me, rules.as_ref(), Here::Discover);
    shell.poster_sources = poster_sources(&headers);
    html_response(
        StatusCode::OK,
        html::discover(&shell, &lists, state.looks_up()),
    )
}

async fn search(
    State(state): State<FaceState>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let (me, _) = signed_in!(state, headers);
    let rules = rules(&state).await;
    let words: String = q
        .get("q")
        .map(|s| s.trim().chars().take(100).collect())
        .unwrap_or_default();
    let mut shell = shell(&me, rules.as_ref(), Here::Search);
    if !state.looks_up() {
        return html_response(StatusCode::OK, html::search_setup(&shell));
    }
    shell.poster_sources = poster_sources(&headers);
    if words.is_empty() {
        return html_response(StatusCode::OK, html::search(&shell, "", None, None));
    }
    let found = match state.tmdb().search(&words, 1).await {
        Ok(found) => found,
        Err(e) => {
            tracing::warn!(error = %e, "a search failed");
            return html_response(
                StatusCode::OK,
                html::search(
                    &shell,
                    &words,
                    None,
                    Some("Search unavailable. Try again in a moment."),
                ),
            );
        }
    };
    let ids: Vec<i64> = found.iter().map(|r| r.tmdb_id).collect();
    let marks = states(&state, &ids).await;
    let keys: Vec<_> = found
        .iter()
        .map(|r| (r.kind.as_str().to_string(), r.tmdb_id))
        .collect();
    let (mut readings, artwork) = tokio::join!(
        cached_ratings(&state, &keys),
        requests_store::face_artwork(&state.pool, &ids)
    );
    let artwork = artwork.unwrap_or_default();
    for (key, r) in keys.iter().zip(&found) {
        RatingSource::prefer_tmdb(
            readings.entry(key.clone()).or_default(),
            RatingSource::tmdb(&key.0, key.1, r.vote_average, r.vote_count),
        );
    }
    let cards: Vec<Card<'_>> = found
        .iter()
        .zip(&keys)
        .map(|(r, key)| {
            let kind = r.kind.as_str();
            Card {
                kind,
                tmdb_id: r.tmdb_id,
                title: &r.title,
                ratings: readings.get(key).map(Vec::as_slice).unwrap_or_default(),
                year: r.year,
                poster_path: r.poster_path.as_deref(),
                poster_hash: artwork.poster(kind, r.tmdb_id, r.poster_path.as_deref()),
                state: marks.get(key).map(String::as_str),
            }
        })
        .collect();
    html_response(
        StatusCode::OK,
        html::search(&shell, &words, Some(&cards), None),
    )
}

async fn title_page(
    state: &FaceState,
    headers: &HeaderMap,
    kind: TitleKind,
    tmdb_id: i64,
    message: Option<&str>,
) -> Response {
    title_page_with_selection(state, headers, kind, tmdb_id, message, None, false).await
}

async fn title_page_with_selection(
    state: &FaceState,
    headers: &HeaderMap,
    kind: TitleKind,
    tmdb_id: i64,
    message: Option<&str>,
    selection: Option<&[i32]>,
    four_k: bool,
) -> Response {
    let (me, token) = signed_in!(state, headers);
    let target =
        match requests_store::targets::viewer(&state.pool, &token, kind.as_str(), tmdb_id, four_k)
            .await
        {
            Ok(t) if !four_k || t.options.four_k.is_some() => t,
            Ok(_) => return quality_changed(),
            Err(e) => return failed(e, "the request quality could not be checked"),
        };
    let rules = rules(state).await;
    let mut shell = shell(&me, rules.as_ref(), Here::Title);
    shell.quality = target.options;
    shell.poster_sources = poster_sources(headers);
    let mut t = match state
        .tmdb()
        .viewer_title(kind, tmdb_id, &state.config.watch_region)
        .await
    {
        Ok(Some(t)) => t,
        Ok(None) => {
            return html_response(
                StatusCode::NOT_FOUND,
                html::message(Some(&shell), "Not found", "Title not found."),
            );
        }
        Err(e) => {
            tracing::warn!(error = %e, "a title could not be read");
            return html_response(
                StatusCode::BAD_GATEWAY,
                html::message(
                    Some(&shell),
                    "Not answering",
                    "Couldn't load the title. Try again in a moment.",
                ),
            );
        }
    };
    let key = (kind.as_str().to_string(), tmdb_id);
    let mut keys = vec![key.clone()];
    keys.extend(
        t.details
            .recommended
            .iter()
            .chain(&t.details.similar)
            .filter_map(|card| card.key()),
    );
    let ids: Vec<_> = keys.iter().map(|(_, id)| *id).collect();
    let (marks, mut cached, art) = tokio::join!(
        states(state, &ids),
        cached_ratings(state, &keys),
        requests_store::face_artwork(&state.pool, &ids)
    );
    t.details.artwork = art.unwrap_or_default();
    let title_state = if target.scoped {
        target.movie().map(str::to_owned)
    } else {
        marks.get(&key).cloned()
    };
    for card in t
        .details
        .recommended
        .iter_mut()
        .chain(&mut t.details.similar)
    {
        if let Some(key) = card.key() {
            card.state = marks.get(&key).cloned();
            if let Some(stored) = cached.get(&key) {
                let native = card
                    .rating_sources
                    .iter()
                    .find(|r| r.source == "tmdb" && r.via == "tmdb")
                    .cloned();
                card.rating_sources.clone_from(stored);
                RatingSource::prefer_tmdb(&mut card.rating_sources, native);
            }
        }
    }
    let mut readings = cached.remove(&key).unwrap_or_default();
    RatingSource::prefer_tmdb(
        &mut readings,
        RatingSource::tmdb(&key.0, tmdb_id, t.vote_average, t.vote_count),
    );
    let season_states: HashMap<i32, String> = if target.scoped {
        t.seasons
            .iter()
            .filter_map(|s| {
                target
                    .season(s.number, s.episodes)
                    .map(|v| (s.number, v.to_string()))
            })
            .collect()
    } else if kind == TitleKind::Show {
        match requests_store::face_seasons(&state.pool, tmdb_id).await {
            Ok(rows) => rows.into_iter().collect(),
            Err(e) => return failed(e, "the season availability could not be read"),
        }
    } else {
        HashMap::new()
    };
    let seasons: Vec<SeasonRow<'_>> = t
        .seasons
        .iter()
        .map(|s| SeasonRow {
            number: s.number,
            name: s.name.as_deref(),
            episodes: s.episodes,
            state: season_states.get(&s.number).map(String::as_str),
            selected: selection.map(|numbers| numbers.contains(&s.number)),
        })
        .collect();
    // A link from the workspace only proposes a season. Use the same
    // availability rules as the form and leave confirmation to the viewer.
    let message = message.or_else(|| {
        selection.map(|_| {
            if seasons.iter().any(|s| {
                s.selected == Some(true)
                    && s.number > 0
                    && matches!(s.state, None | Some("partial"))
            }) {
                "Review the selected season before sending your request."
            } else {
                "That season cannot be requested. Nothing was sent."
            }
        })
    });
    html_response(
        StatusCode::OK,
        html::title(
            &shell,
            &t,
            &readings,
            title_state.as_deref(),
            &seasons,
            rules.as_ref(),
            message,
        ),
    )
}

fn quality_changed() -> Response {
    html_response(
        StatusCode::CONFLICT,
        html::message(
            None,
            "Check request quality",
            "This quality is no longer available for your selection. Reopen the title to review your choices. Nothing was sent.",
        ),
    )
}

fn four_k_page(query: &[(String, String)]) -> bool {
    matches!(query,[(key,value)] if key=="format" && value=="4k")
}

async fn movie_page(
    State(state): State<FaceState>,
    headers: HeaderMap,
    Path(tmdb): Path<i64>,
    Query(query): Query<Vec<(String, String)>>,
) -> Response {
    title_page_with_selection(
        &state,
        &headers,
        TitleKind::Movie,
        tmdb,
        None,
        None,
        four_k_page(&query),
    )
    .await
}

async fn show_page(
    State(state): State<FaceState>,
    headers: HeaderMap,
    Path(tmdb): Path<i64>,
    Query(query): Query<Vec<(String, String)>>,
) -> Response {
    if four_k_page(&query) {
        return title_page_with_selection(
            &state,
            &headers,
            TitleKind::Show,
            tmdb,
            None,
            None,
            true,
        )
        .await;
    }
    // Only a single season parameter can propose a whole HD season.
    // An ambiguous link must also suppress the single-season default.
    let season = match query.as_slice() {
        [] => return title_page(&state, &headers, TitleKind::Show, tmdb, None).await,
        [(key, value)] if key == "season" => value
            .parse::<i32>()
            .ok()
            .filter(|n| *n > 0 && n.to_string() == *value),
        _ => None,
    };
    title_page_with_selection(
        &state,
        &headers,
        TitleKind::Show,
        tmdb,
        None,
        Some(season.as_slice()),
        false,
    )
    .await
}

async fn season_metadata(
    state: &FaceState,
    tmdb: i64,
    season: i32,
) -> Result<Option<crate::metadata::record::SeasonRecord>, crate::metadata::MetadataError> {
    use crate::metadata::records::{season_path, season_record};
    if tmdb < 1 || season < 0 {
        return Ok(None);
    }
    let raw = state.tmdb().get_json(&season_path(tmdb, season)).await?;
    Ok(raw.and_then(|r| season_record(tmdb, season, &r)))
}

// A posted episode number is meaningful only with the provider ID shown in the picker.
// External IDs are looked up by the portal, never supplied by the viewer.
async fn episode_provider_ids(
    state: &FaceState,
    series: i64,
    season: i32,
    episode: i32,
    posted: Option<i64>,
) -> Result<(i64, Option<i64>), (StatusCode, String)> {
    let unavailable = || {
        (
            StatusCode::BAD_GATEWAY,
            html::message(
                None,
                "Episode details unavailable",
                "The episode could not be verified. Try again in a moment.",
            ),
        )
    };
    let changed = || {
        (
            StatusCode::CONFLICT,
            html::public_page(
                "Episode details changed",
                &format!(
                    r#"<h1>Episode details changed</h1><p>Choose the episode again to confirm its current listing.</p><a href="/show/{series}/season/{season}#episode-{episode}">Back to the episode</a>"#
                ),
            ),
        )
    };
    let listed = season_metadata(state, series, season)
        .await
        .map_err(|_| unavailable())?
        .ok_or_else(changed)?;
    let mut matches = listed.episodes.iter().filter(|e| e.number == episode);
    let Some(item) = matches.next() else {
        return Err((
            StatusCode::BAD_REQUEST,
            html::message(
                None,
                "Invalid episode",
                "That episode is not listed for this season.",
            ),
        ));
    };
    let id = item.tmdb_episode_id.ok_or_else(unavailable)?;
    if matches.next().is_some() || posted != Some(id) {
        return Err(changed());
    }
    let path = format!("/tv/{series}/season/{season}/episode/{episode}/external_ids");
    let ids = state
        .tmdb()
        .get_json(&path)
        .await
        .map_err(|_| unavailable())?
        .ok_or_else(unavailable)?;
    if ids["id"].as_i64() != Some(id) {
        return Err(changed());
    }
    Ok((id, ids["tvdb_id"].as_i64().filter(|n| *n > 0)))
}

async fn episode_page(
    State(state): State<FaceState>,
    headers: HeaderMap,
    Path((tmdb, number)): Path<(i64, i32)>,
    Query(query): Query<Vec<(String, String)>>,
) -> Response {
    let (me, token) = signed_in!(state, headers);
    let rules = rules(&state).await;
    let mut shell = shell(&me, rules.as_ref(), Here::Title);
    let four_k = four_k_page(&query);
    let target =
        match requests_store::targets::viewer(&state.pool, &token, "show", tmdb, four_k).await {
            Ok(t) if !four_k || t.options.four_k.is_some() => t,
            Ok(_) => return quality_changed(),
            Err(e) => return failed(e, "the episode quality could not be checked"),
        };
    shell.quality = target.options;
    let season = match season_metadata(&state, tmdb, number).await {
        Ok(Some(s)) => s,
        Ok(None) => {
            return html_response(
                StatusCode::NOT_FOUND,
                html::message(Some(&shell), "Not found", "Season not found."),
            );
        }
        Err(_) => {
            return html_response(
                StatusCode::BAD_GATEWAY,
                html::message(
                    Some(&shell),
                    "Episodes unavailable",
                    "Try again in a moment.",
                ),
            );
        }
    };
    if target.scoped {
        return html_response(
            StatusCode::OK,
            html::episode_picker(
                &shell,
                tmdb,
                &season,
                &target.episodes(number),
                target.season(number, season.episodes.len() as i32),
            ),
        );
    }
    let episodes =
        match requests_store::face_episode_states(&state.pool, &token, tmdb, number).await {
            Ok(rows) => rows.into_iter().collect(),
            Err(e) => return failed(e, "the episode availability could not be read"),
        };
    let seasons = match requests_store::face_seasons(&state.pool, tmdb).await {
        Ok(rows) => rows,
        Err(e) => return failed(e, "the season availability could not be read"),
    };
    let mark = seasons
        .iter()
        .find(|(n, _)| *n == number)
        .map(|(_, s)| s.as_str());
    html_response(
        StatusCode::OK,
        html::episode_picker(&shell, tmdb, &season, &episodes, mark),
    )
}

/// A request for a title from `who`, the signed-in person and their token: checked, then
/// recorded as an intent. A 4K form carries the exact revision offered to this viewer.
async fn request_title(
    state: &FaceState,
    headers: &HeaderMap,
    who: &(FaceSession, String),
    raw_query: Option<&str>,
    body: &str,
    kind: TitleKind,
    tmdb_id: i64,
) -> Response {
    let (me, token) = (&who.0, who.1.as_str());
    let pairs = form_pairs(body);
    let query = form_pairs(raw_query.unwrap_or(""));
    if query.iter().any(|(key, _)| {
        matches!(
            key.as_str(),
            "episode" | "seasons" | "request4k" | "format" | "preference"
        )
    }) {
        return html_response(
            StatusCode::BAD_REQUEST,
            html::message(
                None,
                "Invalid scope",
                "Choose the season or episode in the request form.",
            ),
        );
    }
    if pairs
        .iter()
        .chain(query.iter())
        .any(|(k, _)| FOUR_K_KEYS.contains(&k.to_ascii_lowercase().as_str()))
    {
        return html_response(
            StatusCode::BAD_REQUEST,
            html::message(
                None,
                "Check request quality",
                "Choose an available quality on the title page.",
            ),
        );
    }
    let mut preferences = pairs.iter().filter(|(key, _)| key == "preference");
    let preference = match preferences.next() {
        None => None,
        Some((_, v))
            if kind == TitleKind::Movie
                && me.seerr_user_id.is_none()
                && preferences.next().is_none() =>
        {
            match v.as_str() {
                "" => None,
                "Director's cut" | "Extended" | "Theatrical" | "Unrated" => Some(v.as_str()),
                _ => return StatusCode::BAD_REQUEST.into_response(),
            }
        }
        _ => return StatusCode::BAD_REQUEST.into_response(),
    };
    let mut choices = pairs.iter().filter(|(k, _)| k == "request4k");
    let requested = match choices.next() {
        None => None,
        Some((_, value)) => match value.parse::<i64>() {
            Ok(revision)
                if revision > 0 && value == &revision.to_string() && choices.next().is_none() =>
            {
                Some(revision)
            }
            _ => return quality_changed(),
        },
    };
    let four_k = requested.is_some();
    let mut episodes = pairs.iter().filter(|(k, _)| k == "episode");
    let episode_number = match episodes.next() {
        None => None,
        Some((_, value)) => {
            let number = value.parse::<i32>().ok().filter(|n| *n > 0);
            if kind != TitleKind::Show
                || number.is_none()
                || episodes.next().is_some()
                || pairs.iter().filter(|(k, _)| k == "seasons").count() != 1
            {
                return html_response(
                    StatusCode::BAD_REQUEST,
                    html::message(
                        None,
                        "Invalid episode",
                        "Choose one season and one episode.",
                    ),
                );
            }
            number
        }
    };
    let target =
        match requests_store::targets::viewer(&state.pool, token, kind.as_str(), tmdb_id, four_k)
            .await
        {
            Ok(t)
                if !four_k
                    || (t.options.four_k == requested
                        && if episode_number.is_some() {
                            t.options.episode
                        } else {
                            t.options.whole
                        }) =>
            {
                t
            }
            Ok(_) => return quality_changed(),
            Err(e) => return failed(e, "the selected quality could not be checked"),
        };
    let t = match state.tmdb().details(kind, tmdb_id).await {
        Ok(Some(t)) => t,
        Ok(None) => {
            return html_response(
                StatusCode::NOT_FOUND,
                html::message(None, "Not found", "Title not found."),
            );
        }
        Err(e) => {
            tracing::warn!(error = %e, "a title could not be read for a request");
            return title_page(
                state,
                headers,
                kind,
                tmdb_id,
                Some("Couldn't check the title; nothing was requested. Try again in a moment."),
            )
            .await;
        }
    };
    // Already here, or already asked for: say so, ask nothing.
    let present = if target.scoped {
        target.movie().is_some()
    } else {
        states(state, &[tmdb_id])
            .await
            .contains_key(&(kind.as_str().to_owned(), tmdb_id))
    };
    let mut seasons: Vec<i32> = Vec::new();
    let mut provider_ids = None;
    let mut reconfirm = false;
    if kind == TitleKind::Show {
        if episode_number.is_none()
            && pairs
                .iter()
                .any(|(key, value)| key == "seasons" && value.trim().parse::<i32>() == Ok(0))
        {
            return html_response(
                StatusCode::BAD_REQUEST,
                html::message(
                    None,
                    "Choose one special",
                    "Open Specials and select an individual episode.",
                ),
            );
        }
        let listed: Vec<i32> = t.seasons.iter().map(|s| s.number).collect();
        let taken: HashMap<i32, String> = if target.scoped {
            t.seasons
                .iter()
                .filter_map(|s| {
                    target
                        .season(s.number, s.episodes)
                        .map(|v| (s.number, v.to_string()))
                })
                .collect()
        } else {
            match requests_store::face_seasons(&state.pool, tmdb_id).await {
                Ok(rows) => rows.into_iter().collect(),
                Err(e) => return failed(e, "the season availability could not be read"),
            }
        };
        let mut changed = false;
        for (_, value) in pairs.iter().filter(|(key, _)| key == "seasons") {
            let number = value.trim().parse::<i32>().ok().filter(|n| {
                listed.contains(n)
                    && (episode_number.is_some()
                        || matches!(taken.get(n).map(String::as_str), None | Some("partial")))
            });
            if let Some(n) = number {
                seasons.push(n);
            } else {
                changed = true;
            }
        }
        seasons.sort_unstable();
        seasons.dedup();
        // Season availability can change after the viewer opens the
        // form. Never turn a selection into a smaller request silently.
        if changed && episode_number.is_none() {
            return title_page_with_selection(
                state,
                headers,
                kind,
                tmdb_id,
                Some(
                    "Some seasons could not be requested. Review your selection. Nothing was sent.",
                ),
                Some(&seasons),
                four_k,
            )
            .await;
        }
        if seasons.is_empty() {
            return title_page_with_selection(
                state,
                headers,
                kind,
                tmdb_id,
                Some("Choose a season that is not available or requested."),
                Some(&seasons),
                four_k,
            )
            .await;
        }
        if let Some(episode) = episode_number {
            let season = seasons[0];
            let mut submitted = pairs.iter().filter(|(key, _)| key == "episode_id");
            let posted = submitted.next().and_then(|(_, id)| id.parse::<i64>().ok());
            if submitted.next().is_some() {
                return html_response(
                    StatusCode::BAD_REQUEST,
                    html::message(None, "Invalid episode", "Choose one episode."),
                );
            }
            provider_ids = match episode_provider_ids(state, tmdb_id, season, episode, posted).await
            {
                Ok(ids) => Some(ids),
                Err((status, body)) => return html_response(status, body),
            };
            let readings = if target.scoped {
                Ok(target.episodes(season).into_iter().collect::<Vec<_>>())
            } else {
                requests_store::face_episode_states(&state.pool, token, tmdb_id, season).await
            };
            match readings {
                Ok(rows) => match rows
                    .iter()
                    .find(|(n, _)| *n == episode)
                    .map(|(_, stage)| stage.as_str())
                {
                    Some("needsIdentity") => reconfirm = true,
                    // Declined by the owner (#66): the viewer may ask for it again.
                    Some("catalogOnly" | "declined") => {}
                    None if !matches!(
                        taken.get(&season).map(String::as_str),
                        Some("requested" | "processing")
                    ) => {}
                    _ => {
                        return see_other(
                            &format!(
                                "/show/{tmdb_id}/season/{season}{}#episode-{episode}",
                                if four_k { "?format=4k" } else { "" }
                            ),
                            &[],
                        );
                    }
                },
                Err(e) => return failed(e, "the episode availability could not be read"),
            }
        }
    } else if present {
        return title_page_with_selection(
            state,
            headers,
            kind,
            tmdb_id,
            Some("Already available or requested."),
            None,
            four_k,
        )
        .await;
    }
    let write = requests_store::IntentWrite {
        episode_tmdb_id: provider_ids.map(|(id, _)| id),
        episode_tvdb_id: provider_ids.and_then(|(_, id)| id),
        kind: kind.as_str(),
        tmdb_id,
        seasons: &seasons,
        episode_number,
        title: Some(&t.title),
        year: t.year,
    };
    use requests_store::Submitted;
    match requests_store::submit_preference(
        &state.pool,
        token,
        &write,
        REQUESTS_PER_HOUR as i64,
        requested,
        preference,
    )
    .await
    {
        Err(e) if e.as_database_error().and_then(|e| e.code()).as_deref() == Some("22023") => {
            return quality_changed();
        }
        Ok(Submitted::Recorded) => {}
        Ok(Submitted::Unchanged) if reconfirm => {}
        Ok(Submitted::Unchanged) => return see_other("/requests", &[]),
        Ok(Submitted::HourlyLimit) => {
            return title_page(
                state,
                headers,
                kind,
                tmdb_id,
                Some("Too many requests in the last hour. Try again later."),
            )
            .await;
        }
        Err(e) => {
            tracing::warn!(error = %e, person = me.plex_account_id, "an intent was refused");
            return title_page(
                state,
                headers,
                kind,
                tmdb_id,
                Some("Couldn't record the request. Try again later."),
            )
            .await;
        }
    }
    let destination = match (seasons.as_slice(), episode_number) {
        ([season], Some(episode)) => {
            format!("/requests?asked=1&show={tmdb_id}&season={season}&episode={episode}")
        }
        _ => "/requests?asked=1".to_owned(),
    };
    see_other(&destination, &[])
}

async fn movie_request(
    State(state): State<FaceState>,
    headers: HeaderMap,
    Path(tmdb): Path<i64>,
    req: Request,
) -> Response {
    request_form(&state, &headers, req, TitleKind::Movie, tmdb).await
}

async fn show_request(
    State(state): State<FaceState>,
    headers: HeaderMap,
    Path(tmdb): Path<i64>,
    req: Request,
) -> Response {
    request_form(&state, &headers, req, TitleKind::Show, tmdb).await
}

/// A request's form. Where it comes from and who sends it are checked before its body is read:
/// a stranger's form is answered at once, and its connection closes with the answer. The body
/// is read within its time ([`http::ServeLimits::body`]).
async fn request_form(
    state: &FaceState,
    headers: &HeaderMap,
    req: Request,
    kind: TitleKind,
    tmdb_id: i64,
) -> Response {
    if !is_same_origin(state, headers) {
        return html_response(
            StatusCode::FORBIDDEN,
            html::message(None, "Refused", "Request from another site."),
        );
    }
    let who = signed_in!(state, headers);
    let query = req.uri().query().map(str::to_string);
    let body = match axum::body::to_bytes(req.into_body(), 16 * 1024).await {
        Ok(b) => String::from_utf8_lossy(&b).into_owned(),
        Err(e) if http::body_late(&e) => {
            return html_response(
                StatusCode::REQUEST_TIMEOUT,
                html::message(None, "Timed out", "Form not received. Try again."),
            );
        }
        Err(_) => {
            return html_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                html::message(None, "Too large", "Form too large."),
            );
        }
    };
    request_title(state, headers, &who, query.as_deref(), &body, kind, tmdb_id).await
}

async fn choose_watchlist(
    State(state): State<FaceState>,
    headers: HeaderMap,
    req: Request,
) -> Response {
    if !is_same_origin(&state, &headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let (_, token) = signed_in!(state, headers);
    let Ok(body) = axum::body::to_bytes(req.into_body(), 512).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    let pairs = form_pairs(&String::from_utf8_lossy(&body));
    let mut revisions = pairs.iter().filter(|(k, _)| k == "revision");
    let Some(revision) = revisions
        .next()
        .and_then(|(_, v)| v.parse::<i64>().ok())
        .filter(|v| *v > 0 && revisions.next().is_none())
    else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let items: Vec<_> = pairs
        .iter()
        .filter(|(k, v)| k == "follow" && matches!(v.as_str(), "movie" | "show"))
        .map(|(_, v)| v.clone())
        .collect();
    if items.len() + 1 != pairs.len() || items.len() > 2 {
        return StatusCode::BAD_REQUEST.into_response();
    }
    match requests_store::watchlists::submit(&state.pool, &token, revision, "choose", &items, None)
        .await
    {
        Ok(requests_store::Submitted::Recorded) => see_other("/requests/updates?watchlist", &[]),
        Ok(_) => html_response(
            StatusCode::CONFLICT,
            html::message(
                None,
                "Watchlist unchanged",
                "Refresh Updates and check what you can follow.",
            ),
        ),
        Err(e) => failed(e, "watchlist choices could not be saved"),
    }
}

async fn request_updates(
    State(state): State<FaceState>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let (me, token) = signed_in!(state, headers);
    let before = q.get("before").and_then(|v| v.parse::<i64>().ok());
    let (rules, items) = tokio::join!(
        rules(&state),
        requests_store::updates::inbox(&state.pool, &token, before)
    );
    let prefs = match requests_store::watchlists::preference(&state.pool, &token).await {
        Ok(p) => p,
        Err(e) => return failed(e, "watchlist preferences could not be read"),
    };
    let (updates, mail) = match items {
        Ok(items) => items,
        Err(e) => return failed(e, "request updates could not be read"),
    };
    let devices = match requests_store::devices::of_session(&state.pool, &token).await {
        Ok(devices) => devices,
        Err(e) => return failed(e, "the person's devices could not be read"),
    };
    let letters = match requests_store::letters::of_session(&state.pool, &token).await {
        Ok(letters) => letters,
        Err(e) => return failed(e, "the person's email choices could not be read"),
    };
    let block = html::devices::block(&devices, q.get("device").map(String::as_str));
    let email = mail.as_ref().map_or_else(
        || html::letters::block(letters.as_ref()),
        html::invited_address,
    );
    let mut page = html_response(
        StatusCode::OK,
        html::updates_page(
            &shell(&me, rules.as_ref(), Here::MyRequests),
            &updates,
            &email,
            q.contains_key("saved"),
            prefs.as_ref(),
            q.contains_key("watchlist"),
            &block,
        ),
    );
    if !block.is_empty() {
        page.headers_mut().insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(CSP_DEVICES),
        );
    }
    page
}

/// Turn a device on, or one of the person's own off, or ask for a test. The device a browser
/// names is checked here and again by the database, and its address at each send.
async fn choose_device(
    State(state): State<FaceState>,
    headers: HeaderMap,
    req: Request,
) -> Response {
    if !is_same_origin(&state, &headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let (_, token) = signed_in!(state, headers);
    let Ok(body) = axum::body::to_bytes(req.into_body(), 8 * 1024).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    let pairs = form_pairs(&String::from_utf8_lossy(&body));
    let field = |key: &str| {
        pairs
            .iter()
            .find(|(k, _)| k == key)
            .map_or("", |(_, v)| v.trim())
    };
    let device = field("device").parse::<i64>().ok().filter(|id| *id > 0);
    let action = field("action");
    let made = match (action, device) {
        ("on", None) => {
            let (endpoint, p256dh, auth) = (field("endpoint"), field("p256dh"), field("auth"));
            if singularr_platform::push::Device::read(endpoint, p256dh, auth).is_err() {
                return StatusCode::BAD_REQUEST.into_response();
            }
            let name: String = field("name")
                .chars()
                .filter(|c| !c.is_control())
                .take(80)
                .collect();
            let name = Some(name.trim()).filter(|n| !n.is_empty());
            requests_store::devices::turn_on(
                &state.pool,
                &token,
                requests_store::devices::Given {
                    name: name.unwrap_or("Browser"),
                    endpoint,
                    p256dh,
                    auth,
                    origin: &state.config.public_url,
                },
            )
            .await
        }
        ("off", Some(id)) => requests_store::devices::turn_off(&state.pool, &token, id).await,
        ("test", Some(id)) => requests_store::devices::test(&state.pool, &token, id).await,
        _ => return StatusCode::BAD_REQUEST.into_response(),
    };
    match made {
        Ok(true) => see_other(&format!("/requests/updates?device={action}#devices"), &[]),
        Ok(false) => html_response(
            StatusCode::CONFLICT,
            html::message(
                None,
                "Notifications unchanged",
                "Wait a moment, then open Updates and try again.",
            ),
        ),
        Err(e) => failed(e, "the person's device could not be saved"),
    }
}

async fn save_request_mail(
    State(state): State<FaceState>,
    headers: HeaderMap,
    req: Request,
) -> Response {
    if !is_same_origin(&state, &headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let (_, token) = signed_in!(state, headers);
    let Ok(body) = axum::body::to_bytes(req.into_body(), 1024).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    let pairs = form_pairs(&String::from_utf8_lossy(&body));
    let field = |key: &str| pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.trim());
    let (decisions, ready) = (
        field("decisions") == Some("yes"),
        field("availability") == Some("yes"),
    );
    let Some(recipient) = field("recipient") else {
        // The address of the person's own sign-in: no invitation and no code.
        return match requests_store::letters::choose(&state.pool, &token, decisions, ready).await {
            Ok(true) => see_other("/requests/updates?saved#email", &[]),
            Ok(false) => html_response(
                StatusCode::CONFLICT,
                html::message(
                    None,
                    "Email choices unchanged",
                    "Sign out and sign in again, then try once more.",
                ),
            ),
            Err(e) => failed(e, "email choices could not be saved"),
        };
    };
    let Ok(id) = recipient.parse::<i64>() else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    match requests_store::updates::choose(&state.pool, &token, id, field("code"), decisions, ready)
        .await
    {
        Ok(true) => see_other("/requests/updates?saved", &[]),
        Ok(false) => html_response(
            StatusCode::CONFLICT,
            html::message(
                None,
                "Email settings unchanged",
                "Check your code. If it expired, ask the server owner for another.",
            ),
        ),
        Err(e) => failed(e, "email settings could not be saved"),
    }
}

async fn report_issue(
    State(state): State<FaceState>,
    headers: HeaderMap,
    req: Request,
) -> Response {
    if !is_same_origin(&state, &headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let (_, token) = signed_in!(state, headers);
    let Ok(body) = axum::body::to_bytes(req.into_body(), 512).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    let pairs = form_pairs(&String::from_utf8_lossy(&body));
    let id = pairs
        .iter()
        .find(|(k, _)| k == "request")
        .and_then(|(_, v)| v.parse::<i64>().ok())
        .filter(|v| *v > 0);
    let category = pairs
        .iter()
        .find(|(k, _)| k == "category")
        .map(|(_, v)| v.as_str())
        .filter(|v| {
            matches!(
                *v,
                "audio" | "video" | "subtitles" | "missing" | "wrongTitle"
            )
        });
    let (Some(id), Some(category), 2) = (id, category, pairs.len()) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    match requests_store::updates::report(&state.pool, &token, id, category).await {
        Ok(true) => see_other("/requests", &[]),
        Ok(false) => html_response(
            StatusCode::CONFLICT,
            html::message(
                None,
                "Report unchanged",
                "Refresh My requests. Check for an open report or try later.",
            ),
        ),
        Err(e) => failed(e, "report could not be confirmed"),
    }
}

async fn withdraw(State(state): State<FaceState>, headers: HeaderMap, req: Request) -> Response {
    if !is_same_origin(&state, &headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let (_, token) = signed_in!(state, headers);
    let Ok(body) = axum::body::to_bytes(req.into_body(), 512).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    let pairs = form_pairs(&String::from_utf8_lossy(&body));
    if pairs.len() != 2 {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let Some(id) = pairs
        .iter()
        .find(|(k, _)| k == "request")
        .and_then(|(_, v)| v.parse::<i64>().ok())
        .filter(|i| *i > 0)
    else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    if !pairs.iter().any(|(k, v)| k == "confirm" && v == "yes") {
        return StatusCode::BAD_REQUEST.into_response();
    }
    match requests_store::updates::withdraw(&state.pool, &token, id).await {
        Ok(true) => see_other("/requests?withdrawn", &[]),
        Ok(false) => html_response(
            StatusCode::CONFLICT,
            html::message(
                None,
                "Request unchanged",
                "Only a request still waiting for approval can be withdrawn. Refresh My requests to check its status.",
            ),
        ),
        Err(e) => failed(e, "withdrawal could not be confirmed"),
    }
}

async fn my_requests(
    State(state): State<FaceState>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let (me, token) = signed_in!(state, headers);
    let page = q
        .get("page")
        .and_then(|n| n.parse::<u32>().ok())
        .unwrap_or(1)
        .max(1);
    let (rules, items) = tokio::join!(
        rules(&state),
        requests_store::face_history(&state.pool, &token, page)
    );
    let (items, more) = match items {
        Ok(items) => items,
        Err(e) => return failed(e, "the person's requests could not be read"),
    };
    let asked = (page == 1 && q.contains_key("asked")).then(|| {
        let episode = || {
            Some((
                q.get("show")?.parse::<i64>().ok()?,
                q.get("season")?.parse::<i32>().ok()?,
                q.get("episode")?.parse::<i32>().ok()?,
            ))
        };
        if let Some((show, season, ep)) = episode() {
            return items
                .iter()
                .find(|r| {
                    r.source == "intent"
                        && r.kind == "show"
                        && r.tmdb_id == Some(show)
                        && r.seasons == [season]
                        && r.episode_number == Some(ep)
                })
                .and_then(|r| html::requested(std::slice::from_ref(r)))
                .map(|text| format!("{text}. Track its progress here."))
                .unwrap_or_else(|| "Your episode requests appear below.".to_string());
        }
        html::requested(&items)
            .map(|words| format!("{words}. Check the status below."))
            .unwrap_or_else(|| "Check your requests below.".to_string())
    });
    let ids: Vec<_> = items
        .iter()
        .filter(|r| r.source == "intent" && r.native)
        .map(|r| r.id)
        .collect();
    let decisions = match requests_store::updates::viewer_decisions(&state.pool, &token, &ids).await
    {
        Ok(list) => list,
        Err(e) => return failed(e, "request decisions could not be read"),
    };
    let issues = match requests_store::updates::personal_issues(&state.pool, &token, &ids).await {
        Ok(list) => list,
        Err(e) => return failed(e, "viewer reports could not be read"),
    };
    let message = asked.as_deref().or_else(|| q.contains_key("withdrawn").then_some("Check your request below. Withdrawing a request leaves other viewers' deliveries alone."));
    html_response(
        StatusCode::OK,
        html::personal_history(
            &shell(&me, rules.as_ref(), Here::MyRequests),
            &items,
            message,
            page,
            more,
            &decisions,
            &issues,
        ),
    )
}

// The identity's files ---------------------------------------------------------------------------

/// A file the face hands out as it is, kept a day by the browser.
fn kept(bytes: &'static [u8], content_type: &'static str) -> Response {
    (
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "public, max-age=86400"),
        ],
        bytes,
    )
        .into_response()
}

/// The portal's marks, icons and share card, from `web/brand` in the repository.
pub fn brand_file(name: &str) -> Option<(&'static [u8], &'static str)> {
    Some(match name {
        "publisher-credits.txt" => (
            include_bytes!("../../../web/brand/publisher-credits.txt").as_slice(),
            "text/plain; charset=utf-8",
        ),
        "publisher-marks.svg" => (
            include_bytes!("../../../web/brand/publisher-marks.svg").as_slice(),
            "image/svg+xml",
        ),
        "requests-light.svg" => (
            include_bytes!("../../../web/brand/requests-light.svg").as_slice(),
            "image/svg+xml",
        ),
        "requests-dark.svg" => (
            include_bytes!("../../../web/brand/requests-dark.svg").as_slice(),
            "image/svg+xml",
        ),
        "favicon.ico" => (
            include_bytes!("../../../web/brand/favicon.ico").as_slice(),
            "image/x-icon",
        ),
        "favicon.svg" => (
            include_bytes!("../../../web/brand/favicon.svg").as_slice(),
            "image/svg+xml",
        ),
        "apple-touch-icon.png" => (
            include_bytes!("../../../web/brand/apple-touch-icon.png").as_slice(),
            "image/png",
        ),
        "icon-192.png" => (
            include_bytes!("../../../web/brand/icon-192.png").as_slice(),
            "image/png",
        ),
        "icon-512.png" => (
            include_bytes!("../../../web/brand/icon-512.png").as_slice(),
            "image/png",
        ),
        "badge-96.png" => (
            include_bytes!("../../../web/brand/badge-96.png").as_slice(),
            "image/png",
        ),
        "share-card.png" => (
            include_bytes!("../../../web/brand/share-card.png").as_slice(),
            "image/png",
        ),
        _ => return None,
    })
}

/// The two fonts, from `web/css/fonts` in the repository.
pub fn font_file(name: &str) -> Option<&'static [u8]> {
    Some(match name {
        "DMSans.ttf" => include_bytes!("../../../web/css/fonts/DMSans.ttf").as_slice(),
        "IBMPlexMono-Regular.ttf" => {
            include_bytes!("../../../web/css/fonts/IBMPlexMono-Regular.ttf").as_slice()
        }
        _ => return None,
    })
}

async fn brand(Path(file): Path<String>) -> Response {
    match brand_file(&file) {
        Some((bytes, kind)) => kept(bytes, kind),
        None => not_found().await,
    }
}

async fn font(Path(file): Path<String>) -> Response {
    match font_file(&file) {
        Some(bytes) => kept(bytes, "font/ttf"),
        None => not_found().await,
    }
}

/// The portal as an app on a phone's home screen.
pub const MANIFEST: &str = r##"{
  "name": "Singularr Requests",
  "short_name": "Requests",
  "start_url": "/",
  "scope": "/",
  "display": "standalone",
  "background_color": "#0e0d15",
  "theme_color": "#0e0d15",
  "icons": [
    {"src": "/brand/icon-192.png", "sizes": "192x192", "type": "image/png"},
    {"src": "/brand/icon-512.png", "sizes": "512x512", "type": "image/png"},
    {"src": "/brand/favicon.svg", "sizes": "any", "type": "image/svg+xml"}
  ]
}
"##;

async fn manifest() -> Response {
    kept(MANIFEST.as_bytes(), "application/manifest+json")
}

// Sign-in -----------------------------------------------------------------------------------------

async fn signin_page(State(state): State<FaceState>, headers: HeaderMap) -> Response {
    match person(&state, &headers).await {
        Ok(Some(_)) => see_other("/", &[]),
        Ok(None) => html_response(
            StatusCode::OK,
            html::signin_shared(&state.config.public_url),
        ),
        Err(e) => failed(e, "the session could not be read"),
    }
}

async fn signin_start(
    State(state): State<FaceState>,
    headers: HeaderMap,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
) -> Response {
    if !is_same_origin(&state, &headers) {
        return html_response(
            StatusCode::FORBIDDEN,
            html::signin(Some("Sign-in from another site.")),
        );
    }
    if !state.may_start(state.client(&headers, peer.as_ref())) {
        return html_response(
            StatusCode::TOO_MANY_REQUESTS,
            html::signin(Some("Too many sign-ins. Try again in a few minutes.")),
        );
    }
    let Some(_turn) = state.plex_turn().await else {
        return plex_busy();
    };
    // This sign-in's own client identifier: its PIN is made and read with it alone.
    let client_id = session::new_client_id();
    let pin = match state.plex.create_pin(&client_id).await {
        Ok(pin) => pin,
        Err(e) => {
            tracing::warn!(error = %e, "plex.tv did not make a sign-in PIN");
            return html_response(
                StatusCode::BAD_GATEWAY,
                html::signin(Some("Plex unavailable. Try again in a moment.")),
            );
        }
    };
    let expires = Utc::now().timestamp() + PIN_SECS;
    let cookie = set_cookie(
        PIN_COOKIE,
        &session::pin_cookie_value(&state.config.session_secret, pin.id, &client_id, expires),
        PIN_SECS,
    );
    let back = format!("{}/signin/plex", state.config.public_url);
    see_other(
        &PlexSignIn::auth_url(&client_id, &pin.code, &back),
        &[cookie],
    )
}

/// A PIN cookie that holds no sign-in, an expired one, or one that is spent.
fn sign_in_expired() -> Response {
    with_cookies(
        html_response(
            StatusCode::OK,
            html::signin(Some("Sign-in expired. Start again.")),
        ),
        &[set_cookie(PIN_COOKIE, "", 0)],
    )
}

/// Every turn at plex.tv is taken: the sign-in is not refused for good, only for now.
fn plex_busy() -> Response {
    let mut res = html_response(
        StatusCode::SERVICE_UNAVAILABLE,
        html::signin(Some("Plex busy. Try again in a moment.")),
    );
    res.headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from_static("10"));
    res
}

/// An existing explicit or connected admission uses the original path. For a
/// new shared session the only evidence comes from this same Plex sign-in.
async fn sign_in_access(
    state: &FaceState,
    client: &str,
    token: &str,
    account: &super::plex::PlexAccount,
) -> Result<Option<requests_store::VerifiedShares>, Response> {
    if requests_store::face_account(&state.pool, account.id)
        .await
        .map_err(|e| failed(e, "the sign-in check failed"))?
        .is_some()
    {
        return Ok(None);
    }
    let Some(revision) = requests_store::enrollment_revision(&state.pool)
        .await
        .map_err(|e| failed(e, "the enrollment check failed"))?
    else {
        return Err(html_response(
            StatusCode::FORBIDDEN,
            html::admission_required(account.id),
        ));
    };
    let servers = state
        .plex
        .shared_servers(client, token)
        .await
        .map_err(|_| {
            html_response(
                StatusCode::BAD_GATEWAY,
                html::signin(Some(
                    "Plex could not verify server access. Try again later.",
                )),
            )
        })?;
    Ok(Some(requests_store::VerifiedShares {
        revision,
        name: account.username.clone(),
        servers,
    }))
}

/// Plex sends the browser back here. The PIN is read with its own sign-in's identifier; once
/// approved, the sign-in is spent, the account is named, the Plex token is signed out at plex.tv
/// and dropped, and a session starts for an admitted viewer. One sign-in starts one session.
async fn signin_back(
    State(state): State<FaceState>,
    headers: HeaderMap,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
) -> Response {
    let clear_pin = set_cookie(PIN_COOKIE, "", 0);
    let cookie = headers.get(header::COOKIE).and_then(|v| v.to_str().ok());
    let pin = own_cookies(cookie).remove(PIN_COOKIE).and_then(|v| {
        session::read_pin_cookie(&state.config.session_secret, &v, Utc::now().timestamp())
    });
    let Some(pin) = pin else {
        return sign_in_expired();
    };
    if state.spent.is_spent(&pin.client_id) {
        return sign_in_expired();
    }
    if !state.may_read_pin(state.client(&headers, peer.as_ref())) {
        return html_response(
            StatusCode::TOO_MANY_REQUESTS,
            html::signin(Some("Too many checks. Start again in a few minutes.")),
        );
    }
    let Some(turn) = state.plex_turn().await else {
        return plex_busy();
    };
    let token = match state.plex.pin_token(&pin.client_id, pin.pin_id).await {
        Ok(Some(t)) => t,
        Ok(None) => return html_response(StatusCode::OK, html::waiting()),
        Err(e) => {
            tracing::warn!(error = %e, "plex.tv did not answer about a PIN");
            return html_response(
                StatusCode::BAD_GATEWAY,
                html::signin(Some("Plex unavailable. Try again in a moment.")),
            );
        }
    };
    // The token is read: this sign-in starts nothing more, whatever comes of it. A request that
    // read it at the same moment and spent it first carries on alone.
    if !state.spent.spend(&pin.client_id) {
        return sign_in_expired();
    }
    // The Plex token names the account, is signed out at plex.tv and is dropped here.
    let access = match state.plex.account(&pin.client_id, &token).await {
        Ok(account) => sign_in_access(&state, &pin.client_id, &token, &account)
            .await
            .map(|shares| (account.id, account.email, shares)),
        Err(_) => Err(html_response(
            StatusCode::BAD_GATEWAY,
            html::signin(Some("Plex returned no account. Start again.")),
        )),
    };
    // Bind the session before reading any optional watchlist. Always release
    // the Plex token, including on rejected or replayed admissions.
    let session = async {
        let (account_id, email, shares) =
            access.map_err(|r| with_cookies(r, std::slice::from_ref(&clear_pin)))?;
        let token = session::new_token();
        let lifetime = if shares.is_some() {
            3600
        } else {
            SESSION_DAYS * 86_400
        };
        let expires = Utc::now() + chrono::Duration::seconds(lifetime);
        let hash = token_sha256(&token);
        let pin_hash = token_sha256(&pin.client_id);
        let started = if let Some(proof) = shares {
            requests_store::start_shared_session(
                &state.pool,
                &hash,
                account_id,
                expires,
                &pin_hash,
                &proof,
            )
            .await
        } else {
            requests_store::start_session(&state.pool, &hash, account_id, expires, &pin_hash).await
        };
        if let Err(e) = started {
            match e.as_database_error().and_then(|db| db.code()).as_deref() {
                // Admission can change between the lookup and the database's final check.
                Some("28000") => {
                    return Err(with_cookies(
                        html_response(StatusCode::FORBIDDEN, html::admission_required(account_id)),
                        std::slice::from_ref(&clear_pin),
                    ));
                }
                // This sign-in started a session already (another portal process, or one before a
                // restart).
                Some("23505") => return Err(sign_in_expired()),
                _ => return Err(failed(&e, "a session could not be started")),
            }
        }
        // Where this installation sends email, the person's address is sealed here and dropped.
        if let Some(address) = email
            && let Err(e) = requests_store::letters::keep_address(
                &state.pool,
                &token,
                account_id,
                &address,
                &state.config.public_url,
            )
            .await
        {
            tracing::warn!(error = %e, "the address for a person's email could not be kept");
        }
        Ok::<_, Response>((account_id, token, lifetime))
    }
    .await;
    let mut watch = None;
    if let Ok((_, ref session_token, _)) = session
        && let Ok(Some(p)) =
            requests_store::watchlists::preference(&state.pool, session_token).await
        && (p.follow_movies || p.follow_shows)
    {
        let snapshot = tokio::time::timeout(
            std::time::Duration::from_secs(4),
            super::watchlist::read(&state, &pin.client_id, &token, &p),
        )
        .await
        .ok()
        .flatten();
        watch = Some((p.revision, snapshot));
    }
    if let Err(e) = state.plex.sign_out(&pin.client_id, token).await {
        tracing::warn!(error = %e, "plex.tv did not sign out the token of a sign-in");
    }
    drop(turn);
    let (account_id, token, lifetime) = match session {
        Ok(s) => s,
        Err(r) => return r,
    };
    if let Some((revision, snapshot)) = watch {
        tokio::spawn(super::watchlist::apply(
            state.clone(),
            token.clone(),
            revision,
            snapshot,
        ));
    }
    tracing::info!(plex_account = account_id, "signed in");
    see_other(
        "/",
        &[set_cookie(SESSION_COOKIE, &token, lifetime), clear_pin],
    )
}

async fn signout(State(state): State<FaceState>, headers: HeaderMap) -> Response {
    if !is_same_origin(&state, &headers) {
        return html_response(
            StatusCode::FORBIDDEN,
            html::message(None, "Refused", "Sign-out from another site."),
        );
    }
    // Only a session that exists is ended: a cookie of none writes nothing.
    if let Some(token) = token_of(&headers)
        && let Err(e) = requests_store::end_session(&state.pool, &token).await
    {
        return failed(e, "a session could not be ended");
    }
    see_other("/signin", &[set_cookie(SESSION_COOKIE, "", 0)])
}

// The rest ------------------------------------------------------------------------------------------

async fn stylesheet() -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/css; charset=utf-8"),
            (header::CACHE_CONTROL, "public, max-age=3600"),
        ],
        html::STYLESHEET.as_str(),
    )
        .into_response()
}

fn script(text: &'static str, cache: &'static str) -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, cache),
        ],
        text,
    )
        .into_response()
}

async fn device_script() -> Response {
    script(html::devices::SCRIPT, "public, max-age=3600")
}

/// The service worker of a device that is on: the workspace's own, which shows a notice and
/// opens its page below the address it was registered at. A browser asks for it again each time.
async fn service_worker() -> Response {
    script(include_str!("../../../web/sw.js"), "no-cache")
}

async fn robots() -> Response {
    (
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        "User-agent: *\nDisallow: /\n",
    )
        .into_response()
}

/// Ready: the portal's role reads every view the portal reads and may make every insert it
/// makes ([`requests_store::face_ready`]). The answer's words are fixed; the log says why.
async fn ready(State(state): State<FaceState>) -> Response {
    match requests_store::face_ready(&state.pool).await {
        Ok(()) => (StatusCode::OK, "ready").into_response(),
        Err(e) => {
            tracing::warn!(error = %e, "not ready: {}", e.words());
            (StatusCode::SERVICE_UNAVAILABLE, "not ready").into_response()
        }
    }
}

async fn not_found() -> Response {
    html_response(
        StatusCode::NOT_FOUND,
        html::message(None, "Not found", "Page not found."),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::outbound::recorded::Recorded;
    use crate::core::outbound::{Allowlist, Method, OutRequest, Outbound};
    use axum::body::Body;
    use std::collections::BTreeMap;
    use tower::ServiceExt;

    /// The session secret of these tests.
    const SECRET: &str = "0123456789abcdef0123456789abcdef-test";

    /// The face over a database that is never reached: the routes below answer without one.
    fn app() -> Router {
        app_with(Recorded::new())
    }

    /// [`app`] with plex.tv and TMDB answered by `recorded`. A route that reaches the database
    /// fails at once.
    fn app_with(recorded: std::sync::Arc<Recorded>) -> Router {
        router(state_with(recorded, &[]))
    }

    /// The face's configuration in these tests, with `extra` set too.
    fn config_with(extra: &[(&'static str, &'static str)]) -> RequestsFaceConfig {
        let mut env = BTreeMap::from([
            (
                "SINGULARR_REQUESTS_DATABASE_URL",
                "postgres://x@127.0.0.1:1/x",
            ),
            ("SINGULARR_REQUESTS_SESSION_SECRET", SECRET),
            (
                "SINGULARR_REQUESTS_PUBLIC_URL",
                "https://requests.example.org",
            ),
        ]);
        env.extend(extra.iter().copied());
        RequestsFaceConfig::from(&env).unwrap()
    }

    /// The face's state over a database that is never reached, with plex.tv and TMDB answered
    /// by `recorded`, and `extra` in its environment.
    fn state_with(
        recorded: std::sync::Arc<Recorded>,
        extra: &[(&'static str, &'static str)],
    ) -> FaceState {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(200))
            .connect_lazy("postgres://x@127.0.0.1:1/x")
            .unwrap();
        let out = Outbound::with_transport(Allowlist::for_requests_face(), recorded);
        FaceState::new(config_with(extra), pool, out)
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

    /// A connection to `to` from the loopback address `from` (each address of 127.0.0.0/8 is
    /// this machine's on Linux, where the gate runs).
    async fn connect_from(from: &str, to: SocketAddr) -> tokio::net::TcpStream {
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.bind(format!("{from}:0").parse().unwrap()).unwrap();
        socket.connect(to).await.unwrap()
    }

    /// A request from `peer`, as the listener hands it over, with these headers.
    fn from_peer(method: &str, path: &str, peer: &str, headers: &[(&str, &str)]) -> Request {
        let mut req = Request::builder().method(method).uri(path);
        for (n, v) in headers {
            req = req.header(*n, *v);
        }
        let mut req = req.body(Body::empty()).unwrap();
        let addr: SocketAddr = peer.parse().unwrap();
        req.extensions_mut().insert(ConnectInfo(addr));
        req
    }

    /// A sign-in start from `peer`, from the face's own page.
    fn start_from(peer: &str, forwarded: Option<&str>) -> Request {
        let mut headers = vec![
            ("origin", "https://requests.example.org"),
            ("sec-fetch-site", "same-origin"),
        ];
        if let Some(f) = forwarded {
            headers.push(("x-forwarded-for", f));
        }
        from_peer("POST", "/signin", peer, &headers)
    }

    /// The value of a cookie an answer sets.
    fn set_cookie_value(res: &Response, name: &str) -> Option<String> {
        res.headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .find_map(|v| v.strip_prefix(&format!("{name}=")))
            .and_then(|v| v.split(';').next())
            .filter(|v| !v.is_empty())
            .map(str::to_string)
    }

    /// The client identifier a sign-in start sends the browser to Plex with.
    fn client_id_of(res: &Response) -> String {
        let location = res.headers()[header::LOCATION].to_str().unwrap();
        location
            .split_once("clientID=")
            .and_then(|(_, rest)| rest.split('&').next())
            .unwrap_or_else(|| panic!("no client identifier in {location}"))
            .to_string()
    }

    /// The calls sent to plex.tv so far, in order.
    fn plex_calls(recorded: &Recorded) -> Vec<OutRequest> {
        recorded
            .sent
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.url.starts_with("https://plex.tv/"))
            .cloned()
            .collect()
    }

    fn header_of<'a>(call: &'a OutRequest, name: &str) -> Option<&'a str> {
        call.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    async fn text_of(res: Response) -> String {
        let bytes = axum::body::to_bytes(res.into_body(), 1 << 20)
            .await
            .unwrap();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    /// Each sign-in start makes a client identifier of its own: none appears twice, none comes
    /// from the installation's secret, and the PIN of a start is made and read with its own.
    #[tokio::test]
    async fn each_sign_in_has_a_client_identifier_of_its_own() {
        let recorded = Recorded::new();
        recorded.answer(
            Method::Post,
            "https://plex.tv/api/v2/pins",
            201,
            r#"{"id": 4242, "code": "abcd1234"}"#,
        );
        recorded.answer(
            Method::Get,
            "https://plex.tv/api/v2/pins/4242",
            200,
            r#"{"id": 4242, "code": "abcd1234", "authToken": null}"#,
        );
        let app = app_with(recorded.clone());
        let mut starts = Vec::new();
        for n in 1..=4 {
            let res = app
                .clone()
                .oneshot(start_from(&format!("192.0.2.{n}:40000"), None))
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::SEE_OTHER);
            let id = client_id_of(&res);
            let pin = set_cookie_value(&res, PIN_COOKIE).expect("the PIN cookie");
            starts.push((id, pin));
        }
        let ids: std::collections::HashSet<&str> =
            starts.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(
            ids.len(),
            starts.len(),
            "no identifier appears twice: {starts:?}"
        );
        let derived =
            token_sha256(&format!("singularr-requests plex client|{SECRET}"))[..32].to_string();
        for (id, _) in &starts {
            assert!(
                id.len() >= 32 && id.bytes().all(|b| b.is_ascii_hexdigit()),
                "{id}"
            );
            assert_ne!(id, &derived, "nothing derived from the secret");
        }
        let made: Vec<String> = plex_calls(&recorded)
            .iter()
            .filter(|c| c.method == Method::Post)
            .map(|c| {
                header_of(c, "X-Plex-Client-Identifier")
                    .unwrap_or_default()
                    .to_string()
            })
            .collect();
        let started: Vec<String> = starts.iter().map(|(id, _)| id.clone()).collect();
        assert_eq!(
            made, started,
            "each PIN is made with its own start's identifier"
        );
        // The second start's PIN is read with the second start's identifier.
        let res = app
            .clone()
            .oneshot(from_peer(
                "GET",
                "/signin/plex",
                "192.0.2.2:40000",
                &[("cookie", format!("{PIN_COOKIE}={}", starts[1].1).as_str())],
            ))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK, "waiting for Plex");
        let read = plex_calls(&recorded)
            .into_iter()
            .rfind(|c| c.method == Method::Get)
            .expect("the PIN was read");
        assert!(read.url.ends_with("/api/v2/pins/4242"), "{}", read.url);
        assert_eq!(
            header_of(&read, "X-Plex-Client-Identifier"),
            Some(starts[1].0.as_str())
        );
    }

    /// Once plex.tv names the account, the Plex token is signed out at plex.tv with the
    /// sign-in's own identifier. The PIN is spent: its cookie, sent again, is refused without
    /// another call to plex.tv.
    #[tokio::test]
    async fn the_plex_token_is_given_back_and_a_spent_pin_is_refused() {
        let recorded = Recorded::new();
        recorded.answer(
            Method::Post,
            "https://plex.tv/api/v2/pins",
            201,
            r#"{"id": 5151, "code": "efgh5678"}"#,
        );
        recorded.answer(
            Method::Get,
            "https://plex.tv/api/v2/pins/5151",
            200,
            r#"{"id": 5151, "code": "efgh5678", "authToken": "token-of-the-sign-in"}"#,
        );
        recorded.answer(
            Method::Get,
            "https://plex.tv/api/v2/user",
            200,
            r#"{"id": 1000007, "username": "brightfriend"}"#,
        );
        recorded.answer(
            Method::Delete,
            "https://plex.tv/api/v2/users/signout",
            204,
            "",
        );
        let app = app_with(recorded.clone());
        let res = app
            .clone()
            .oneshot(start_from("192.0.2.30:40000", None))
            .await
            .unwrap();
        let id = client_id_of(&res);
        let pin = set_cookie_value(&res, PIN_COOKIE).expect("the PIN cookie");
        let back = || {
            from_peer(
                "GET",
                "/signin/plex",
                "192.0.2.30:40000",
                &[("cookie", format!("{PIN_COOKIE}={pin}").as_str())],
            )
        };
        // The database of this face is not reached: the sign-in ends there, after Plex.
        let _ = app.clone().oneshot(back()).await.unwrap();
        let calls = plex_calls(&recorded);
        let given_back = calls
            .iter()
            .find(|c| c.method == Method::Delete && c.url == "https://plex.tv/api/v2/users/signout")
            .expect("the token is signed out at plex.tv");
        assert_eq!(
            header_of(given_back, "X-Plex-Token"),
            Some("token-of-the-sign-in")
        );
        assert_eq!(
            header_of(given_back, "X-Plex-Client-Identifier"),
            Some(id.as_str())
        );
        // The same cookie again: refused, and plex.tv is not asked.
        let before = plex_calls(&recorded).len();
        let res = app.clone().oneshot(back()).await.unwrap();
        assert_eq!(
            plex_calls(&recorded).len(),
            before,
            "a spent PIN asks plex.tv nothing"
        );
        assert!(set_cookie_value(&res, SESSION_COOKIE).is_none());
        assert!(text_of(res).await.contains("Sign-in expired. Start again."));
    }

    /// The limits count the peer. A header an unlisted peer sends changes nothing. Behind a
    /// listed proxy they count the address that proxy put last, past each listed proxy before
    /// it. IPv6 counts by its /64.
    #[test]
    fn limits_count_the_peer_or_what_a_listed_proxy_added() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        let forwarded = |v: &str| {
            HeaderMap::from_iter([(
                header::HeaderName::from_static("x-forwarded-for"),
                HeaderValue::from_str(v).unwrap(),
            )])
        };
        let stranger = ip("203.0.113.9");
        let proxy = ip("192.0.2.10");
        let tunnel = ip("192.0.2.11");
        let listed = [proxy, tunnel];
        assert_eq!(
            client_key(&forwarded("198.51.100.1"), Some(stranger), &listed),
            stranger
        );
        assert_eq!(
            client_key(&HeaderMap::new(), Some(stranger), &listed),
            stranger
        );
        assert_eq!(
            client_key(
                &forwarded("198.51.100.1, 198.51.100.2"),
                Some(proxy),
                &listed
            ),
            ip("198.51.100.2"),
            "the address the proxy added, not the one the client wrote"
        );
        assert_eq!(
            client_key(
                &forwarded("198.51.100.1, 198.51.100.2, 192.0.2.11"),
                Some(proxy),
                &listed
            ),
            ip("198.51.100.2"),
            "past each listed proxy"
        );
        assert_eq!(
            client_key(
                &forwarded("198.51.100.3"),
                Some(ip("::ffff:192.0.2.10")),
                &listed
            ),
            ip("198.51.100.3")
        );
        assert_eq!(
            client_key(&HeaderMap::new(), Some(ip("2001:db8:1:2:aaaa::1")), &listed),
            client_key(&HeaderMap::new(), Some(ip("2001:db8:1:2:bbbb::9")), &listed),
            "one /64 is one client"
        );
        assert_ne!(
            client_key(&HeaderMap::new(), Some(ip("2001:db8:1:2::1")), &listed),
            client_key(&HeaderMap::new(), Some(ip("2001:db8:1:3::1")), &listed)
        );
    }

    /// A stranger who writes another forwarded address into each sign-in is one client: its
    /// own limit stops it, and nobody else's sign-in is refused because of it.
    #[tokio::test]
    async fn a_stranger_cannot_use_up_the_sign_ins_of_others() {
        let recorded = Recorded::new();
        recorded.answer(
            Method::Post,
            "https://plex.tv/api/v2/pins",
            201,
            r#"{"id": 6161, "code": "ijkl9012"}"#,
        );
        let app = app_with(recorded);
        let mut refused = 0usize;
        for n in 0..80 {
            let res = app
                .clone()
                .oneshot(start_from(
                    "203.0.113.9:50000",
                    Some(format!("198.51.100.{n}").as_str()),
                ))
                .await
                .unwrap();
            if res.status() == StatusCode::TOO_MANY_REQUESTS {
                refused += 1;
            }
        }
        assert!(
            refused >= 70,
            "the stranger's own limit holds: {refused} refused"
        );
        let res = app
            .clone()
            .oneshot(start_from("192.0.2.77:50000", None))
            .await
            .unwrap();
        assert_eq!(
            res.status(),
            StatusCode::SEE_OTHER,
            "another client signs in"
        );
    }

    /// The read of a PIN is limited per client like the start: a forwarded address from an
    /// unlisted peer does not make another client.
    #[tokio::test]
    async fn the_read_of_a_pin_is_limited_per_client() {
        let recorded = Recorded::new();
        recorded.answer(
            Method::Post,
            "https://plex.tv/api/v2/pins",
            201,
            r#"{"id": 7171, "code": "mnop3456"}"#,
        );
        recorded.answer(
            Method::Get,
            "https://plex.tv/api/v2/pins/7171",
            200,
            r#"{"id": 7171, "code": "mnop3456", "authToken": null}"#,
        );
        let app = app_with(recorded.clone());
        let res = app
            .clone()
            .oneshot(start_from("203.0.113.9:50000", None))
            .await
            .unwrap();
        let pin = set_cookie_value(&res, PIN_COOKIE).expect("the PIN cookie");
        let cookie = format!("{PIN_COOKIE}={pin}");
        let mut refused = 0usize;
        for n in 0..300 {
            let forwarded = format!("198.51.100.{}", n % 250);
            let res = app
                .clone()
                .oneshot(from_peer(
                    "GET",
                    "/signin/plex",
                    "203.0.113.9:50000",
                    &[
                        ("cookie", cookie.as_str()),
                        ("x-forwarded-for", forwarded.as_str()),
                    ],
                ))
                .await
                .unwrap();
            if res.status() == StatusCode::TOO_MANY_REQUESTS {
                refused += 1;
            }
        }
        let reads = plex_calls(&recorded)
            .iter()
            .filter(|c| c.method == Method::Get)
            .count();
        assert_eq!(
            reads + refused,
            300,
            "each read is refused or reaches plex.tv"
        );
        // The allowance of one client, and at most one more that refilled while the test ran.
        assert!(
            (PIN_READS.0..=PIN_READS.0 + 1).contains(&reads),
            "{reads} reads of one client reached plex.tv, {refused} were refused"
        );
    }

    /// The sign-in starts of the /64s of one IPv6 /48 count together: a site of 65,536 /64s
    /// starts what one /48 may, and another /48 still signs in.
    #[tokio::test]
    async fn the_sign_ins_of_one_ipv6_site_are_counted_together() {
        let recorded = Recorded::new();
        recorded.answer(
            Method::Post,
            "https://plex.tv/api/v2/pins",
            201,
            r#"{"id": 6262, "code": "uvwx1234"}"#,
        );
        let app = app_with(recorded.clone());
        let mut refused = 0usize;
        for n in 0..40 {
            let res = app
                .clone()
                .oneshot(start_from(&format!("[2001:db8:1:{n:x}::1]:40000"), None))
                .await
                .unwrap();
            if res.status() == StatusCode::TOO_MANY_REQUESTS {
                refused += 1;
            }
        }
        assert_eq!(
            refused,
            40 - SIGNINS_SITE.0,
            "forty /64s of one /48 start what the /48 may"
        );
        let made = plex_calls(&recorded)
            .iter()
            .filter(|c| c.method == Method::Post)
            .count();
        assert_eq!(
            made, SIGNINS_SITE.0,
            "a PIN at plex.tv for each start allowed"
        );
        let res = app
            .clone()
            .oneshot(start_from("[2001:db8:2::1]:40000", None))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::SEE_OTHER, "another /48 signs in");
    }

    /// The reads of a PIN from the /64s of one IPv6 /48 count together: one sign-in's cookie,
    /// read from 600 /64s, reaches plex.tv as often as one /48 may.
    #[tokio::test]
    async fn the_reads_of_a_pin_from_one_ipv6_site_are_counted_together() {
        let recorded = Recorded::new();
        recorded.answer(
            Method::Post,
            "https://plex.tv/api/v2/pins",
            201,
            r#"{"id": 7272, "code": "yzab5678"}"#,
        );
        recorded.answer(
            Method::Get,
            "https://plex.tv/api/v2/pins/7272",
            200,
            r#"{"id": 7272, "code": "yzab5678", "authToken": null}"#,
        );
        let app = app_with(recorded.clone());
        let res = app
            .clone()
            .oneshot(start_from("[2001:db8:5::1]:40000", None))
            .await
            .unwrap();
        let pin = set_cookie_value(&res, PIN_COOKIE).expect("the PIN cookie");
        let cookie = format!("{PIN_COOKIE}={pin}");
        let mut refused = 0usize;
        for n in 0..600 {
            let res = app
                .clone()
                .oneshot(from_peer(
                    "GET",
                    "/signin/plex",
                    &format!("[2001:db8:5:{n:x}::1]:40000"),
                    &[("cookie", cookie.as_str())],
                ))
                .await
                .unwrap();
            if res.status() == StatusCode::TOO_MANY_REQUESTS {
                refused += 1;
            }
        }
        let reads = plex_calls(&recorded)
            .iter()
            .filter(|c| c.method == Method::Get)
            .count();
        assert_eq!(
            reads + refused,
            600,
            "each read is refused or reaches plex.tv"
        );
        assert!(
            (PIN_READS_SITE.0..=PIN_READS_SITE.0 + 4).contains(&reads),
            "{reads} reads of one /48 reached plex.tv"
        );
    }

    /// A peer that is not a listed proxy and sends `X-Forwarded-For` is named in the log once,
    /// with the setting that lists proxies and what being unlisted does. A listed proxy, or a
    /// peer without the header, is not named. Any page names it.
    #[tokio::test]
    async fn a_peer_that_forwards_without_being_listed_is_named_once() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        let forwarded = HeaderMap::from_iter([(
            header::HeaderName::from_static("x-forwarded-for"),
            HeaderValue::from_static("198.51.100.7"),
        )]);
        let state = state_with(Recorded::new(), &[(FACE_PROXIES_VAR, "192.0.2.10")]);
        assert_eq!(
            state.unlisted_forwarder(&forwarded, Some(ip("192.0.2.10"))),
            None,
            "a listed proxy"
        );
        assert_eq!(
            state.unlisted_forwarder(&HeaderMap::new(), Some(ip("203.0.113.5"))),
            None,
            "no header"
        );
        let warning = state
            .unlisted_forwarder(&forwarded, Some(ip("203.0.113.5")))
            .expect("an unlisted peer that forwards is named");
        assert!(
            warning.contains(FACE_PROXIES_VAR) && warning.contains("203.0.113.5"),
            "{warning}"
        );
        assert!(warning.contains("one client"), "what it does: {warning}");
        assert_eq!(
            state.unlisted_forwarder(&forwarded, Some(ip("203.0.113.6"))),
            None,
            "once"
        );
        let fresh = state_with(Recorded::new(), &[]);
        let res = router(fresh.clone())
            .oneshot(from_peer(
                "GET",
                "/signin",
                "203.0.113.5:40000",
                &[("x-forwarded-for", "198.51.100.7")],
            ))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            fresh.unlisted_forwarder(&forwarded, Some(ip("203.0.113.9"))),
            None,
            "the sign-in page named it already"
        );
    }

    /// The portal through its listener ([`http::serve`] with [`serve_limits`]): a form's head
    /// followed by no body is answered at once, before any body, when no session sends it, and
    /// its connection closes. One peer holds no more than its share of the connections; another
    /// is still answered.
    #[tokio::test]
    async fn the_portal_s_listener_keeps_no_place_for_a_stalled_form_or_for_one_peer() {
        use tokio::io::AsyncWriteExt;
        let limits = http::ServeLimits {
            first_head: Duration::from_secs(10),
            body: Duration::from_secs(10),
            per_peer: 2,
            ..serve_limits(&config_with(&[]))
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(http::serve(listener, app(), limits, std::future::pending()));
        for path in [
            "/movie/603/request",
            "/show/1396/request",
            "/preferences/ratings",
        ] {
            let mut form = connect_from("127.0.0.1", addr).await;
            form.write_all(
                format!(
                    "POST {path} HTTP/1.1\r\nhost: requests.example.org\r\norigin: https://requests.example.org\r\nsec-fetch-site: same-origin\r\ncontent-type: application/x-www-form-urlencoded\r\ncontent-length: 16000\r\n\r\n"
                )
                .as_bytes(),
            )
            .await
            .unwrap();
            let seen = closed_within(&mut form, Duration::from_secs(2))
                .await
                .unwrap_or_else(|| {
                    panic!("{path}: a form of no session is answered before its body, and closed")
                });
            assert!(
                seen.starts_with("HTTP/1.1 303") && seen.contains("location: /signin"),
                "{path}: {seen}"
            );
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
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
            "a third connection of one peer is closed at once"
        );
        let mut other = connect_from("127.0.0.2", addr).await;
        other
            .write_all(
                b"GET /healthz HTTP/1.1\r\nhost: requests.example.org\r\nconnection: close\r\n\r\n",
            )
            .await
            .unwrap();
        let seen = closed_within(&mut other, Duration::from_secs(2))
            .await
            .expect("another peer is answered");
        assert!(seen.starts_with("HTTP/1.1 200"), "{seen}");
        drop(held);
    }

    async fn get(app: &Router, path: &str, extra: &[(&str, &str)]) -> Response {
        let mut req = Request::builder().uri(path);
        for (n, v) in extra {
            req = req.header(*n, *v);
        }
        app.clone()
            .oneshot(req.body(Body::empty()).unwrap())
            .await
            .unwrap()
    }

    /// Inside the full process the owner can save, change and remove the token while it runs.
    #[tokio::test]
    async fn titles_are_looked_up_with_the_token_in_use() {
        let recorded = Recorded::new();
        recorded.answer(
            crate::core::outbound::Method::Get,
            "/3/search/multi",
            200,
            r#"{"results": []}"#,
        );
        let state = state_with(recorded.clone(), &[]);
        assert!(!state.looks_up());
        for token in ["first", "second"] {
            state.use_token(Some(token.to_string()));
            assert!(state.looks_up());
            state.tmdb().search("any", 1).await.unwrap();
            let sent = recorded.calls_sent().pop().unwrap();
            let bearer = format!("Bearer {token}");
            assert!(sent.headers.iter().any(|(_, value)| *value == bearer));
        }
        state.use_token(None);
        assert!(!state.looks_up());
    }

    /// The separation is in the build: no owner route is registered on this face, so each one
    /// answers 404 even with the owner's identity headers, an edge token and an API key.
    #[tokio::test]
    async fn owner_routes_do_not_exist_on_this_face() {
        let app = app();
        let owner = [
            ("x-auth-request-email", "owner@example.com"),
            ("x-auth-request-user", "owner"),
            ("x-forwarded-email", "owner@example.com"),
            ("x-edge-token", "the-edge-token-the-owner-face-accepts"),
            ("authorization", "Bearer mq_0123456789abcdef"),
        ];
        for path in [
            "/api/v1/health",
            "/api/v1/whoami",
            "/api/v1/titles",
            "/api/v1/titles/1/editions",
            "/api/v1/requests",
            "/api/v1/requests/intents",
            "/api/v1/keys",
            "/api/v1/events",
            "/api/v1/events/stream",
            "/api/v1/openapi.json",
            "/api/docs",
            "/metrics",
            "/sfn/shell",
            "/sfn/requests",
            "/movies",
            "/settings",
            "/home-movies",
            "/music",
            "/journal",
            "/pkg/singularr.js",
        ] {
            let res = get(&app, path, &owner).await;
            assert_eq!(res.status(), StatusCode::NOT_FOUND, "{path}");
            assert!(res.headers().get(header::CONTENT_SECURITY_POLICY).is_some());
        }
        for (method, path) in [
            ("POST", "/sfn/key_create"),
            ("POST", "/api/v1/keys"),
            ("DELETE", "/api/v1/keys/1"),
        ] {
            let res = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(method)
                        .uri(path)
                        .header("x-auth-request-email", "owner@example.com")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::NOT_FOUND, "{method} {path}");
        }
    }

    #[tokio::test]
    async fn poster_preferences_require_a_signed_in_same_origin_viewer() {
        let app = app();
        let cookie = |sources: &str| {
            HeaderMap::from_iter([(
                header::COOKIE,
                HeaderValue::from_str(&format!("{RATINGS_COOKIE}={sources}")).unwrap(),
            )])
        };
        assert!(poster_sources(&HeaderMap::new()).is_none());
        assert_eq!(
            poster_sources(&cookie("tmdb.unknown.tmdb.imdb")),
            Some(vec!["imdb", "tmdb"])
        );
        assert_eq!(poster_sources(&cookie("none")), Some(vec![]));
        for (origin, expected) in [
            ("https://other.example.org", StatusCode::FORBIDDEN),
            ("https://requests.example.org", StatusCode::SEE_OTHER),
        ] {
            let res = app
                .clone()
                .oneshot(
                    Request::post("/preferences/ratings")
                        .header("origin", origin)
                        .body(Body::from("source=tmdb"))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(res.status(), expected);
            assert!(!res.headers().contains_key(header::SET_COOKIE));
        }
    }

    #[tokio::test]
    async fn the_owner_headers_do_not_sign_anyone_in() {
        let app = app();
        // Without the face's own cookie every page goes to the sign-in, whatever the edge says.
        let res = get(
            &app,
            "/requests",
            &[
                ("x-auth-request-email", "owner@example.com"),
                ("x-edge-token", "edge"),
                ("cookie", "_oauth2_proxy=a-gate-session; mq_session=x"),
            ],
        )
        .await;
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
        assert_eq!(res.headers()[header::LOCATION], "/signin");
    }

    /// The portal's listener counts its listed proxies together ([`serve_limits`]): a listed
    /// proxy holds more connections than one peer's share, and each is answered.
    #[tokio::test]
    async fn the_portal_s_listener_counts_its_listed_proxies_together() {
        use tokio::io::AsyncWriteExt;
        let listed = [(FACE_PROXIES_VAR, "127.0.0.3")];
        let limits = serve_limits(&config_with(&listed));
        assert_eq!(limits.listed, vec!["127.0.0.3".parse::<IpAddr>().unwrap()]);
        let limits = http::ServeLimits {
            first_head: Duration::from_secs(10),
            per_peer: 1,
            proxies: 3,
            ..limits
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(http::serve(
            listener,
            router(state_with(Recorded::new(), &listed)),
            limits,
            std::future::pending(),
        ));
        let mut held = Vec::new();
        for _ in 0..2 {
            held.push(connect_from("127.0.0.3", addr).await);
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        let mut third = connect_from("127.0.0.3", addr).await;
        third
            .write_all(
                b"GET /healthz HTTP/1.1
host: requests.example.org
connection: close

",
            )
            .await
            .unwrap();
        let seen = closed_within(&mut third, Duration::from_secs(2))
            .await
            .expect("the proxy's third connection is answered");
        assert!(seen.starts_with("HTTP/1.1 200"), "{seen}");
        drop(held);
    }

    /// A request's form is refused from another site and sent to the sign-in without a
    /// session, whatever it asks, before its body is read. That a signed-in viewer's request is
    /// HD only, the database test of the portal holds (`server/tests/db.rs`).
    #[tokio::test]
    async fn requests_are_same_origin_and_signed_in_before_their_form_is_read() {
        let app = app();
        let post = |uri: &str, body: &str, site: &str| {
            Request::builder()
                .method("POST")
                .uri(uri)
                .header("sec-fetch-site", site)
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(body.to_string()))
                .unwrap()
        };
        for (uri, body) in [
            ("/movie/603/request", "is4k=true"),
            ("/movie/603/request", "4K=1"),
            ("/show/1396/request", "seasons=1&is_4k=1"),
            ("/show/1396/request?quality=2160p", "seasons=1"),
        ] {
            let res = app
                .clone()
                .oneshot(post(uri, body, "same-origin"))
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::SEE_OTHER, "{uri} {body}");
            assert_eq!(res.headers()[header::LOCATION], "/signin");
        }
        let res = app
            .clone()
            .oneshot(post("/movie/603/request", "", "cross-site"))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::FORBIDDEN);
        let res = app
            .clone()
            .oneshot(post("/signin", "", "cross-site"))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn every_answer_carries_the_security_headers() {
        let app = app();
        let res = get(&app, "/assets/requests.css", &[]).await;
        assert_eq!(res.status(), StatusCode::OK);
        let h = res.headers();
        assert_eq!(h[header::CONTENT_SECURITY_POLICY], CSP);
        assert_eq!(h[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(h[header::X_FRAME_OPTIONS], "DENY");
        assert_eq!(h[header::REFERRER_POLICY], "same-origin");
        assert!(
            h[header::CONTENT_TYPE]
                .to_str()
                .unwrap()
                .starts_with("text/css")
        );
        assert!(CSP.contains("script-src") || CSP.starts_with("default-src 'none'"));
        assert!(!CSP.contains("'unsafe-inline'"));
        // The Updates page's own policy differs in the two words that let its script run.
        let scripts = "script-src 'self'; worker-src 'self'; ";
        assert_eq!(CSP_DEVICES.replacen(scripts, "", 1), CSP);
        for path in ["/sw.js", "/assets/device.js"] {
            let res = get(&app, path, &[]).await;
            assert_eq!(res.status(), StatusCode::OK, "{path}");
            let h = res.headers();
            assert_eq!(h[header::CONTENT_SECURITY_POLICY], CSP, "{path}");
            assert!(
                h[header::CONTENT_TYPE]
                    .to_str()
                    .unwrap()
                    .starts_with("text/javascript")
            );
        }
        let res = get(&app, "/healthz", &[]).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()[header::CACHE_CONTROL], "no-store");
        let res = get(&app, "/robots.txt", &[]).await;
        assert_eq!(res.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn the_identity_s_files_are_served_by_the_face() {
        let app = app();
        for (path, kind) in [
            ("/brand/requests-dark.svg", "image/svg+xml"),
            ("/brand/requests-light.svg", "image/svg+xml"),
            ("/brand/publisher-marks.svg", "image/svg+xml"),
            ("/brand/favicon.ico", "image/x-icon"),
            ("/brand/favicon.svg", "image/svg+xml"),
            ("/brand/apple-touch-icon.png", "image/png"),
            ("/brand/icon-192.png", "image/png"),
            ("/brand/icon-512.png", "image/png"),
            ("/brand/share-card.png", "image/png"),
            ("/brand/badge-96.png", "image/png"),
            ("/assets/fonts/DMSans.ttf", "font/ttf"),
            ("/assets/fonts/IBMPlexMono-Regular.ttf", "font/ttf"),
            ("/manifest.webmanifest", "application/manifest+json"),
        ] {
            let res = get(&app, path, &[]).await;
            assert_eq!(res.status(), StatusCode::OK, "{path}");
            let h = res.headers();
            assert_eq!(h[header::CONTENT_TYPE], kind, "{path}");
            assert_eq!(h[header::CACHE_CONTROL], "public, max-age=86400", "{path}");
            assert_eq!(h[header::CONTENT_SECURITY_POLICY], CSP);
        }
        for path in [
            "/brand/missing.png",
            "/brand/..%2fCargo.toml",
            "/assets/fonts/Inter.woff2",
        ] {
            let res = get(&app, path, &[]).await;
            assert_eq!(res.status(), StatusCode::NOT_FOUND, "{path}");
        }
        let manifest: serde_json::Value = serde_json::from_str(MANIFEST).unwrap();
        assert_eq!(manifest["name"], "Singularr Requests");
        assert_eq!(manifest["background_color"], "#0e0d15");
        assert!(CSP.contains("font-src 'self'") && CSP.contains("manifest-src 'self'"));

        // The sign-in page, where a shared address leads, carries the share card at the
        // portal's own address, and the lockup.
        let res = get(&app, "/signin", &[]).await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = axum::body::to_bytes(res.into_body(), 1 << 20)
            .await
            .unwrap();
        let body = String::from_utf8(body.to_vec()).unwrap();
        assert!(
            body.contains(
                r#"<meta property="og:image" content="https://requests.example.org/brand/share-card.png">"#
            ),
            "{body}"
        );
        assert!(body.contains("/brand/requests-dark.svg") && body.contains("Sign in with Plex"));
    }
}
