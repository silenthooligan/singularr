//! The router the owner's process serves, as the start assembles it and as the tests build it:
//! the routes that outlast a change of connection (`/healthz`, `/readyz`, `/metrics`), the
//! hand-off of every other request to the workspace in force, and the layers every request
//! passes (the edge's identity check, the request id).
//!
//! The request metrics count by matched route. A request that matches no route is counted under
//! one label, [`UNMATCHED`], however many addresses are asked, so a stranger cannot grow the
//! series. `/metrics` answers anyone who reaches the port unless `SINGULARR_METRICS_TOKEN` is
//! set; then only a scrape that carries that bearer token.

use crate::api::routes;
use crate::api::state::AppState;
use crate::core::http::{self, Problem, ReadyCheck};
use crate::core::identity::{self, Edge};
use crate::lifecycle::plex_runtime::Authority;
use axum::Router;
use axum::extract::Request;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum_prometheus::metrics_exporter_prometheus::PrometheusHandle;
use axum_prometheus::{EndpointLabel, PrometheusMetricLayer, PrometheusMetricLayerBuilder};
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
        .layer(axum::middleware::from_fn_with_state(
            edge,
            identity::strip_untrusted_identity,
        ))
        .layer(axum::middleware::from_fn(http::request_id))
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
        );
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
