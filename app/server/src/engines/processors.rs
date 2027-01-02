//! Bind a processor to its configured origin and the host's checked sender.

use super::Processor;
use crate::core::config::{ProcessorConfig, ProcessorKind};
use crate::core::outbound::{
    Body, Method, OutRequest, OutResponse, Outbound, OutboundError, expect_ok,
};
use singularr_connector_processing::{
    Authentication, BRIDGE, Connection, Endpoint, Registration, Status, WORKER,
};
use singularr_sdk::{Value, async_trait};
use std::sync::Arc;

pub(super) fn registration(kind: ProcessorKind) -> &'static Registration {
    match kind {
        ProcessorKind::Tdarr => &WORKER,
        ProcessorKind::Bridge => &BRIDGE,
    }
}

pub(crate) fn connect(config: &ProcessorConfig, out: &Outbound) -> Option<Arc<dyn Processor>> {
    let entry = registration(config.kind);
    Some((entry.connect)(connection(config, out)?))
}

pub(super) fn connection<'a>(
    config: &'a ProcessorConfig,
    out: &Outbound,
) -> Option<Connection<'a>> {
    Some(Connection {
        id: &config.id,
        endpoint: endpoint(config, out)?,
        earlier_senders: super::EARLIER_SENDERS,
    })
}

pub(super) fn endpoint(config: &ProcessorConfig, out: &Outbound) -> Option<Arc<dyn Endpoint>> {
    Some(Arc::new(Configured {
        integration: config.id.clone(),
        base: config.url.clone()?,
        key: config.api_key.clone(),
        auth: registration(config.kind).authentication,
        out: out.clone(),
    }))
}

struct Configured {
    integration: String,
    base: String,
    key: Option<String>,
    auth: Authentication,
    out: Outbound,
}

impl Configured {
    async fn send(
        &self,
        path: &str,
        body: Option<&Value>,
        status: Status,
    ) -> Result<OutResponse, OutboundError> {
        if !path.starts_with('/')
            || path.starts_with("//")
            || path.chars().any(char::is_control)
            || path.contains(['#', '\\'])
            || path
                .split('?')
                .next()
                .unwrap_or_default()
                .split('/')
                .any(|s| matches!(s, "." | "..") || s.contains('%'))
        {
            return Err(OutboundError::BadUrl("processing path".to_string()));
        }
        let url = format!("{}{path}", self.base);
        let mut req = match body {
            Some(value) => OutRequest::post(&url, Body::Json(value.to_string())),
            None => OutRequest::get(&url),
        }
        .header("Accept", "application/json");
        // A more specific route or a duplicate base can select another integration.
        // Check the exact request before attaching a credential. The sender still checks
        // access again at dispatch, after any wait.
        self.out
            .admit_integration(&req, &self.integration, &self.base, None)?;
        if let Some(key) = &self.key {
            req = match self.auth {
                Authentication::ApiKey => req.header("x-api-key", key.clone()),
                Authentication::BearerOnPost if req.method == Method::Post => {
                    req.header("Authorization", format!("Bearer {key}"))
                }
                Authentication::BearerOnPost => req,
            };
        }
        let response = self.out.send(req).await?;
        if !status.accepts(response.status) {
            expect_ok(&url, &response)?;
        }
        Ok(response)
    }
}

#[async_trait]
impl Endpoint for Configured {
    async fn get(&self, path: &str, status: Status) -> Result<OutResponse, OutboundError> {
        self.send(path, None, status).await
    }

    async fn post(
        &self,
        path: &str,
        body: &Value,
        status: Status,
    ) -> Result<OutResponse, OutboundError> {
        self.send(path, Some(body), status).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::config::IntegrationType;
    use crate::core::outbound::{Allowlist, recorded::Recorded};
    use singularr_connector_processing::ALL;

    #[tokio::test]
    async fn configured_types_use_the_same_registration_for_status_and_calls() {
        let kinds = [ProcessorKind::Bridge, ProcessorKind::Tdarr];
        assert_eq!(ALL.len(), kinds.len());
        for kind in kinds {
            let entry = registration(kind);
            let ty = IntegrationType::parse(kind.as_str()).unwrap();
            assert_eq!(entry.manifest, ty.manifest());
            assert!(ALL.iter().any(|e| e.manifest == entry.manifest));
            let mut config = ProcessorConfig {
                id: "secondary".to_string(),
                kind,
                url: None,
                api_key: Some("fixture-key".to_string()),
            };
            let base = "https://processing.example.org/service";
            let mut allow = Allowlist::default();
            allow
                .allow_integration(&config.id, base, (entry.calls)())
                .unwrap();
            let recorded = Recorded::new();
            recorded.answer(Method::Get, "/service/health", 200, "{}");
            recorded.answer(Method::Get, "/service/api/v2/status", 200, "{}");
            recorded.answer(Method::Get, "/service/api/v2/get-nodes", 200, "{}");
            let out = Outbound::with_transport(allow, recorded.clone());
            assert!(connect(&config, &out).is_none());
            config.url = Some(base.to_string());
            let engine = connect(&config, &out).unwrap();
            assert_eq!(engine.id(), config.id);
            assert_eq!(engine.kind(), entry.manifest.type_id);
            engine.status().await.unwrap();
            let sent = recorded.calls_sent();
            assert_eq!(
                sent.len(),
                if kind == ProcessorKind::Bridge { 1 } else { 2 }
            );
            for call in sent {
                assert!(
                    call.url
                        .starts_with("https://processing.example.org/service/")
                );
                assert!(!call.url.contains("fixture-key"));
                let keys: Vec<_> = call
                    .headers
                    .iter()
                    .filter(|(_, v)| v.contains("fixture-key"))
                    .collect();
                match kind {
                    ProcessorKind::Bridge => assert!(keys.is_empty()),
                    ProcessorKind::Tdarr => {
                        assert_eq!(keys.len(), 1);
                        assert_eq!(keys[0].0, "x-api-key");
                    }
                }
            }
        }
    }

    #[tokio::test]
    async fn malformed_paths_stop_before_the_sender() {
        let recorded = Recorded::new();
        let config = ProcessorConfig {
            id: "primary".to_string(),
            kind: ProcessorKind::Tdarr,
            url: Some("https://processing.example.org/service".to_string()),
            api_key: None,
        };
        let out = Outbound::with_transport(Allowlist::default(), recorded.clone());
        let endpoint = endpoint(&config, &out).unwrap();
        for path in [
            "",
            "relative",
            "//other",
            "/../health",
            "/a#b",
            "/a\\b",
            "/a\nb",
            "/%2e/",
        ] {
            assert!(matches!(
                endpoint.get(path, Status::Success).await,
                Err(OutboundError::BadUrl(_))
            ));
        }
        assert!(recorded.calls_sent().is_empty());
    }

    #[tokio::test]
    async fn the_hosts_own_service_cannot_act_as_a_processor_with_the_same_label() {
        let base = "https://processing.example.org/service";
        for kind in [ProcessorKind::Bridge, ProcessorKind::Tdarr] {
            let config = ProcessorConfig {
                id: "meilisearch".into(),
                kind,
                url: Some(base.to_string()),
                api_key: Some("fixture-key".into()),
            };
            let mut allow = Allowlist::default();
            allow
                .allow_integration(&config.id, base, (registration(kind).calls)())
                .unwrap();
            // The host registers its own search service after the processors.
            allow.allow_service("meilisearch", base).unwrap();
            let recorded = Recorded::new();
            recorded.answer(Method::Post, "/stage", 200, "{}");
            recorded.answer(Method::Get, "/api/v2/status", 200, "{}");
            let out = Outbound::with_transport(allow, recorded.clone());
            let endpoint = endpoint(&config, &out).unwrap();
            let response = match kind {
                ProcessorKind::Tdarr => endpoint.get("/api/v2/status", Status::Success).await,
                ProcessorKind::Bridge => {
                    endpoint
                        .post("/stage", &serde_json::json!({}), Status::Any)
                        .await
                }
            };
            assert!(matches!(response, Err(OutboundError::AuthorityUnavailable)));
            assert!(recorded.calls_sent().is_empty());
        }
    }

    #[tokio::test]
    async fn nested_reads_with_the_same_label_cannot_receive_processor_credentials() {
        let base = "https://processing.example.org/service";
        let config = ProcessorConfig {
            id: "primary".to_string(),
            kind: ProcessorKind::Tdarr,
            url: Some(base.to_string()),
            api_key: Some("fixture-key".to_string()),
        };
        let mut allow = Allowlist::default();
        allow
            .allow_integration(&config.id, base, (registration(config.kind).calls)())
            .unwrap();
        allow
            .allow_integration(
                &config.id,
                &format!("{base}/api/v2"),
                crate::core::outbound::Calls::default(),
            )
            .unwrap();
        let recorded = Recorded::new();
        recorded.answer(Method::Get, "/api/v2/status", 200, "{}");
        let out = Outbound::with_transport(allow, recorded.clone());
        let endpoint = endpoint(&config, &out).unwrap();
        let response = endpoint.get("/api/v2/status", Status::Success).await;
        assert!(matches!(response, Err(OutboundError::AuthorityUnavailable)));
        assert!(recorded.calls_sent().is_empty());
    }

    #[tokio::test]
    async fn another_integration_cannot_receive_a_key_or_lend_its_grant() {
        use crate::core::outbound::Access;
        let base = "https://processing.example.org/service";
        for (kind, other_base, path) in [
            (
                ProcessorKind::Tdarr,
                "https://processing.example.org/service/api/v2",
                "/api/v2/status",
            ),
            (ProcessorKind::Tdarr, base, "/api/v2/status"),
            (ProcessorKind::Bridge, base, "/stage"),
        ] {
            let config = ProcessorConfig {
                id: "primary".to_string(),
                kind,
                url: Some(base.to_string()),
                api_key: Some("fixture-key".to_string()),
            };
            let mut allow = Allowlist::default();
            let calls = registration(kind).calls;
            allow.allow_integration(&config.id, base, calls()).unwrap();
            allow
                .allow_integration("second", other_base, calls())
                .unwrap();
            allow.switch("second").unwrap().set(Access::Act);
            let recorded = Recorded::new();
            recorded.answer(Method::Get, path, 200, "{}");
            recorded.answer(Method::Post, path, 200, "{}");
            let out = Outbound::with_transport(allow, recorded.clone());
            let endpoint = endpoint(&config, &out).unwrap();
            let response = match kind {
                ProcessorKind::Tdarr => endpoint.get(path, Status::Success).await,
                ProcessorKind::Bridge => {
                    endpoint
                        .post(path, &serde_json::json!({}), Status::Any)
                        .await
                }
            };
            assert!(matches!(response, Err(OutboundError::AuthorityUnavailable)));
            assert!(recorded.calls_sent().is_empty());
        }
    }
}
