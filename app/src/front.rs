//! The router the owner's process serves, as the start assembles it and as the tests build it:
//! the routes that outlast a change of connection (`/healthz`, `/readyz`, `/metrics`), the
//! hand-off of every other request to the workspace in force, and the layers every request
//! passes (the edge's identity check, the request id, and where the owner signs in with a
//! password, the page check that sends a browser without a session to `/signin`).
//!
//! The request metrics count by matched route. A request that matches no route is counted under
//! one label, [`UNMATCHED`], however many addresses are asked, so a stranger cannot grow the
//! series. `/metrics` answers anyone who reaches the port unless `SINGULARR_METRICS_TOKEN` is
//! set; then only a scrape that carries that bearer token.

use crate::api::routes;
use crate::api::state::AppState;
use crate::core::config::Bootstrap;
use crate::core::db;
use crate::core::http::{self, Problem, ReadyCheck};
use crate::core::identity::{self, Edge};
use crate::core::journal::Journal;
use crate::lifecycle::plex_runtime::Authority;
use axum::Router;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum_prometheus::metrics_exporter_prometheus::PrometheusHandle;
use axum_prometheus::{EndpointLabel, PrometheusMetricLayer, PrometheusMetricLayerBuilder};
use singularr_platform::signin::{self, SignIn};
use sqlx::PgPool;
use std::sync::Arc;
use tokio::sync::RwLock;
use tower::ServiceExt;

/// The endpoint label of every request that matches no route.
pub const UNMATCHED: &str = "unmatched";

/// The request metrics: the layer that counts, the handle that renders, and the token a scrape
/// must carry when one is set.
#[derive(Clone)]
pub struct Metrics {
    layer: PrometheusMetricLayer<'static>,
    handle: PrometheusHandle,
    token: Option<Arc<str>>,
}

impl Metrics {
    /// Install the process's recorder: once per process, inside its runtime, before anything
    /// records a metric. A second install panics.
    pub fn install() -> Metrics {
        let (layer, handle) = PrometheusMetricLayerBuilder::new()
            .with_endpoint_label_type(EndpointLabel::MatchedPathWithFallbackFn(|_| {
                UNMATCHED.to_owned()
            }))
            .with_default_metrics()
            .build_pair();
        Metrics {
            layer,
            handle,
            token: None,
        }
    }

    /// `/metrics` answers only to this bearer token. A blank one leaves it open.
    pub fn with_token(mut self, token: Option<&str>) -> Metrics {
        self.token = token
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(Arc::from);
        self
    }

    /// Whether `/metrics` asks for a token.
    pub fn guarded(&self) -> bool {
        self.token.is_some()
    }

    /// The layer that counts a router's requests by matched route.
    pub fn layer(&self) -> PrometheusMetricLayer<'static> {
        self.layer.clone()
    }

    /// The text of every metric, for a scrape the token admits.
    fn scrape(&self, headers: &HeaderMap) -> Response {
        if !scrape_allowed(self.token.as_deref(), headers) {
            let mut problem = Problem::new(
                StatusCode::UNAUTHORIZED,
                "singularr.unauthorized",
                "Sign in required",
            );
            problem.detail =
                Some("Send the metrics token (SINGULARR_METRICS_TOKEN) as a bearer token.".into());
            let mut res = problem.into_response();
            res.headers_mut()
                .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
            return res;
        }
        // The process's memory, read fresh for each scrape (#228).
        crate::core::observe::process_memory();
        self.handle.render().into_response()
    }
}

/// Whether a scrape may read `/metrics`: always when no token is set; with one, only when the
/// request carries `Authorization: Bearer <token>`. The token is compared in constant time.
fn scrape_allowed(token: Option<&str>, headers: &HeaderMap) -> bool {
    use subtle::ConstantTimeEq;
    let Some(token) = token else {
        return true;
    };
    let Some((scheme, sent)) = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().split_once(' '))
    else {
        return false;
    };
    let sent = sent.trim();
    scheme.eq_ignore_ascii_case("bearer")
        && sent.len() == token.len()
        && bool::from(sent.as_bytes().ct_eq(token.as_bytes()))
}

/// The workspace a request is handed to, and whether a connection change is replacing it.
pub struct Current {
    pub router: Router,
    /// The permit of the media server's live views, while this workspace holds one.
    pub authority: Option<Authority>,
    /// A connection change is being applied: a request that needs the workspace is answered
    /// 503 until the next one is in place.
    pub replacing: bool,
}

/// One workspace: the API, its requests counted by route, and the web client for every address
/// the API does not answer (not counted), with the Leptos interface while its flag is on.
pub fn workspace(
    state: AppState,
    plex: Option<(String, Authority)>,
    metrics: &Metrics,
    client: impl Into<crate::client::Interface>,
) -> Router {
    routes::router_with_plex_authority(state, plex)
        .layer(metrics.layer())
        .fallback_service(crate::client::router(client))
}

/// The router the process serves: the health routes and `/metrics` on the stable listener,
/// everything else handed to the workspace in force, behind the edge's identity check and the
/// request id. Serve it with the peer's address (`ConnectInfo`).
pub fn router(
    current: Arc<RwLock<Current>>,
    edge: Edge,
    ready: ReadyCheck,
    metrics: &Metrics,
) -> Router {
    router_with(current, edge, SignIn::disabled(), ready, metrics)
}

/// [`router`], with the owner's built-in sign-in: where it guards the pages
/// (`SignIn::gates_pages`), a page asked without a session in force moves to `/signin`.
pub fn router_with(
    current: Arc<RwLock<Current>>,
    edge: Edge,
    sign_in: SignIn,
    ready: ReadyCheck,
    metrics: &Metrics,
) -> Router {
    let scrape = metrics.clone();
    Router::new()
        .merge(http::health_routes(ready))
        .route(
            "/metrics",
            get(move |headers: HeaderMap| {
                let scrape = scrape.clone();
                async move { scrape.scrape(&headers) }
            }),
        )
        // These routes live on the stable listener. The workspace's routes are counted inside
        // it, by their own matched route.
        .route_layer(metrics.layer())
        .fallback(move |req: Request| {
            let current = current.clone();
            async move { hand_off(&current, req).await }
        })
        .layer(axum::middleware::from_fn_with_state(sign_in, page_gate))
        .layer(axum::middleware::from_fn_with_state(
            edge,
            identity::strip_untrusted_identity,
        ))
        .layer(axum::middleware::from_fn(http::request_id))
}

/// Whether a request asks for a page of the interface: a GET or a HEAD of an address that names
/// no file type, or an `.html` one. The API, the health routes and the files a page loads are
/// not pages, nor is the sign-in page itself.
fn asks_for_a_page(method: &axum::http::Method, path: &str) -> bool {
    if !matches!(*method, axum::http::Method::GET | axum::http::Method::HEAD) {
        return false;
    }
    if path.starts_with("/api/")
        || matches!(
            path,
            "/healthz" | "/readyz" | "/metrics" | "/signin" | "/signin.html"
        )
    {
        return false;
    }
    let last = path.rsplit('/').next().unwrap_or_default();
    !last.contains('.') || last.ends_with(".html")
}

/// Where the owner signs in with a password and no proxy does it instead, a page asked without
/// a session in force moves to `/signin`, which comes back to the page after.
async fn page_gate(State(sign_in): State<SignIn>, req: Request, next: Next) -> Response {
    if sign_in.gates_pages() && asks_for_a_page(req.method(), req.uri().path()) {
        match sign_in.session(req.headers()).await {
            Ok(Some(_)) => {}
            Ok(None) => {
                let asked = req
                    .uri()
                    .path_and_query()
                    .map(|p| p.as_str())
                    .unwrap_or("/");
                let to = if asked == "/" {
                    "/signin".to_string()
                } else {
                    format!("/signin?next={}", query_value(asked))
                };
                let mut res = StatusCode::SEE_OTHER.into_response();
                if let Ok(v) = HeaderValue::from_str(&to) {
                    res.headers_mut().insert(header::LOCATION, v);
                }
                res.headers_mut()
                    .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
                return res;
            }
            Err(e) => {
                tracing::warn!(error = %e, "the session could not be read");
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
        }
    }
    next.run(req).await
}

/// A value for a query string: every byte but the unreserved ones and `/` escaped.
fn query_value(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b'/') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Hand a request to the workspace in force. A credential change waits for its replacement: it
/// reads only the bootstrap configuration and writes the store, so its workspace may drain while
/// it waits.
async fn hand_off(current: &RwLock<Current>, req: Request) -> Response {
    let path = req.uri().path();
    let independent = !path.starts_with("/api/v1/")
        || matches!(
            path,
            "/api/v1/integrations/plex/connection" | "/api/v1/whoami" | "/api/v1/health"
        )
        || path.starts_with("/api/v1/service-connections/");
    let guard = current.read().await;
    if !independent && guard.replacing {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let router = guard.router.clone();
    let guard = if independent {
        drop(guard);
        None
    } else {
        Some(guard)
    };
    let result = router.oneshot(req).await;
    drop(guard);
    match result {
        Ok(response) => response,
        Err(never) => match never {},
    }
}

/// `singularrd setup-code` and `singularrd reset-password` over `pool`: a new one-time code for
/// the owner account, for the console only; a new code replaces the earlier one. The database
/// must hold the sign-in's tables already, made by the server's start ([`db::OWNER_SIGN_IN`]):
/// the command never migrates, so a newer image's command cannot upgrade the database of an
/// older server under it. Each code made is a line in the journal, which holds no code.
pub async fn owner_code(
    pool: PgPool,
    bootstrap: &Bootstrap,
    edge: &Edge,
    reset: bool,
) -> Result<String, String> {
    let ready = db::applied(&pool, db::OWNER_SIGN_IN)
        .await
        .map_err(|e| format!("the database's migrations could not be read: {e}"))?;
    if !ready {
        return Err(format!(
            "this database has no owner sign-in yet (migration {:04} is not applied): start the server of this version once, which applies its migrations, then run this command again",
            db::OWNER_SIGN_IN
        ));
    }
    let sign_in = SignIn::new(
        pool,
        Journal::new(),
        signin::Settings::from_bootstrap(bootstrap),
        edge.token_configured(),
        edge.trusted().to_vec(),
        None,
    );
    let made = if reset {
        sign_in.reset_code().await
    } else {
        sign_in.setup_code().await
    };
    match made {
        Ok(Some(code)) if reset => Ok(signin::reset_banner(&code)),
        Ok(Some(code)) => Ok(signin::setup_banner(&code)),
        Ok(None) if reset => Err(
            "there is no owner account yet: make it with the setup code (`singularrd setup-code`)"
                .into(),
        ),
        Ok(None) if edge.token_configured() => Err(
            "a proxy signs the owner in here (SINGULARR_EDGE_TOKEN is set): no setup code is needed"
                .into(),
        ),
        Ok(None) => Err(
            "the owner account exists: to set a new password, run `singularrd reset-password`"
                .into(),
        ),
        Err(signin::Refused::Off) => {
            Err("password sign-in is off (SINGULARR_PASSWORD_SIGN_IN)".into())
        }
        Err(e) => Err(format!("the code could not be made: {e:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (name, value) in pairs {
            h.insert(
                axum::http::HeaderName::from_bytes(name.as_bytes()).unwrap(),
                HeaderValue::from_str(value).unwrap(),
            );
        }
        h
    }

    /// A page is a GET or HEAD of an address with no file type, or an `.html` one; the API, the
    /// health routes, the files a page loads and the sign-in page are not.
    #[test]
    fn a_page_is_an_address_without_a_file_type() {
        use axum::http::Method;
        for path in ["/", "/movies", "/title/12", "/settings.html", "/setup"] {
            assert!(asks_for_a_page(&Method::GET, path), "{path}");
            assert!(asks_for_a_page(&Method::HEAD, path), "{path}");
            assert!(!asks_for_a_page(&Method::POST, path), "{path}");
        }
        for path in [
            "/api/v1/titles",
            "/api/docs",
            "/healthz",
            "/readyz",
            "/metrics",
            "/signin",
            "/signin.html",
            "/js/core.js",
            "/css/app.css",
            "/brand/mark.svg",
            "/singularr.webmanifest",
        ] {
            assert!(!asks_for_a_page(&Method::GET, path), "{path}");
        }
        assert_eq!(query_value("/title/12?tab=a b"), "/title/12%3Ftab%3Da%20b");
    }

    /// Without a token anyone may scrape; with one, only a bearer of exactly that token.
    #[test]
    fn the_scrape_answers_only_to_its_token() {
        assert!(scrape_allowed(None, &HeaderMap::new()));
        assert!(scrape_allowed(
            None,
            &headers(&[("authorization", "Bearer x")])
        ));
        let token = Some("scrape-token");
        for (asked, allowed) in [
            (&[][..], false),
            (&[("authorization", "Bearer scrape-token")][..], true),
            (&[("authorization", "bearer scrape-token")][..], true),
            (&[("authorization", "Bearer scrape-tokem")][..], false),
            (&[("authorization", "Bearer scrape-token2")][..], false),
            (&[("authorization", "Basic scrape-token")][..], false),
            (&[("authorization", "scrape-token")][..], false),
            (&[("x-metrics-token", "scrape-token")][..], false),
        ] {
            assert_eq!(scrape_allowed(token, &headers(asked)), allowed, "{asked:?}");
        }
    }
}
