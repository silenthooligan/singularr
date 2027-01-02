//! Bind the connector of the services that do one of Singularr's jobs to the configured origin and
//! the checked host transport.

use crate::core::config::{Integration, IntegrationType};
use crate::core::outbound::{
    Body, Class, Method, OutRequest, OutResponse, Outbound, encode_component, expect_ok,
};
use async_trait::async_trait;
pub use singularr_connector_upkeep::PAUSE_WORK;
use singularr_connector_upkeep::{BAZARR, CLEANUPARR, Endpoint, MAINTAINERR, Registration};
use singularr_sdk::kinds::EngineError;
use singularr_sdk::upkeep::Upkeep;
use std::sync::Arc;

/// The connector of a type that does one of Singularr's own jobs beside it.
pub fn registration(kind: IntegrationType) -> Option<&'static Registration> {
    match kind {
        IntegrationType::Bazarr => Some(&BAZARR),
        IntegrationType::Maintainerr => Some(&MAINTAINERR),
        IntegrationType::Cleanuparr => Some(&CLEANUPARR),
        _ => None,
    }
}

/// None: it is no such service, or it is not set up.
pub fn connect(i: &Integration, out: &Outbound) -> Option<Arc<dyn Upkeep>> {
    let endpoint = Configured {
        id: i.id.clone(),
        base: i.url.clone().filter(|_| i.configured())?,
        key: i.secret.clone(),
        out: out.clone(),
    };
    Some(registration(i.kind)?.connect(i.id.clone(), Arc::new(endpoint)))
}

struct Configured {
    id: String,
    base: String,
    /// Maintainerr asks for one only when it is set to.
    key: Option<String>,
    out: Outbound,
}

impl Configured {
    async fn send(
        &self,
        method: Method,
        url: String,
        body: Body,
        class: Class,
    ) -> Result<OutResponse, EngineError> {
        let mut req = OutRequest::get(&url);
        (req.method, req.body) = (method, body);
        self.out
            .admit_integration(&req, &self.id, &self.base, Some(class))?;
        if let Some(key) = &self.key {
            req = req.header("X-Api-Key", key.clone());
        }
        Ok(self.out.send(req).await?)
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base.trim_end_matches('/'))
    }
}

#[async_trait]
impl Endpoint for Configured {
    async fn get(&self, path: &str, params: &[(&str, String)]) -> Result<OutResponse, EngineError> {
        let url = self.url(path);
        let query: Vec<String> = params
            .iter()
            .map(|(k, v)| format!("{}={}", encode_component(k), encode_component(v)))
            .collect();
        let full = match query.as_slice() {
            [] => url.clone(),
            some => format!("{url}?{}", some.join("&")),
        };
        let res = self
            .send(Method::Get, full, Body::None, Class::Read)
            .await?;
        expect_ok(&url, &res)?;
        Ok(res)
    }

    async fn pause(
        &self,
        method: Method,
        path: &str,
        body: Body,
    ) -> Result<OutResponse, EngineError> {
        self.send(method, self.url(path), body, Class::Act(PAUSE_WORK))
            .await
    }
}
