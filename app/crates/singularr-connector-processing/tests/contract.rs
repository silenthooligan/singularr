//! Exercise the registered factories without a database or a live sender.
use singularr_connector_processing::{ALL, Endpoint, Status};
use singularr_sdk::error::OutboundError;
use singularr_sdk::http::{OutResponse, check_calls};
use singularr_sdk::manifest::Kind;
use singularr_sdk::testkit::check_manifest;
use singularr_sdk::{Value, async_trait};
use std::collections::{BTreeSet, VecDeque};
use std::sync::{Arc, Mutex};

struct Fixture(Mutex<VecDeque<(&'static str, &'static str)>>);

#[async_trait]
impl Endpoint for Fixture {
    async fn get(&self, path: &str, status: Status) -> Result<OutResponse, OutboundError> {
        let (expected, answer) = self.0.lock().unwrap().pop_front().expect("unexpected read");
        assert_eq!(path, expected);
        assert!(status.accepts(200));
        assert!(!status.accepts(403));
        Ok(OutResponse {
            status: 200,
            headers: vec![],
            body: answer.as_bytes().to_vec(),
        })
    }

    async fn post(&self, _: &str, _: &Value, _: Status) -> Result<OutResponse, OutboundError> {
        panic!("Status requested a write or a POST read")
    }
}

#[tokio::test]
async fn each_manifest_builds_the_processor_that_answers_its_status_call() {
    let mut seen = BTreeSet::new();
    for entry in ALL {
        let m = entry.manifest;
        assert!(seen.insert(m.type_id));
        assert!(m.fills(Kind::Processor));
        check_manifest(m).unwrap();
        let calls = (entry.calls)();
        check_calls(&calls).unwrap();
        let actions: BTreeSet<_> = m.actions.iter().map(|action| action.id).collect();
        let permitted: BTreeSet<_> = calls.acts.iter().map(|call| call.action).collect();
        assert_eq!(actions, permitted, "action list for {}", m.type_id);
        let steps = match m.type_id {
            "tdarr" => vec![
                ("/api/v2/status", r#"{"version":"3.10.00"}"#),
                ("/api/v2/get-nodes", "{}"),
            ],
            "bridge" => vec![("/health", r#"{"history":{"ledger":true}}"#)],
            unknown => panic!("missing contract for {unknown}"),
        };
        let fixture = Arc::new(Fixture(Mutex::new(steps.into())));
        let engine = (entry.connect)(singularr_connector_processing::Connection {
            id: "second-service",
            endpoint: fixture.clone(),
            earlier_senders: &[],
        });
        assert_eq!(engine.id(), "second-service");
        assert_eq!(engine.kind(), m.type_id);
        let status = engine.status().await.unwrap();
        if m.type_id == "tdarr" {
            assert_eq!(status.version.as_deref(), Some("3.10.00"));
        } else {
            assert_eq!(status.facts.as_ref().unwrap()["ledger"], true);
        }
        assert!(fixture.0.lock().unwrap().is_empty());
    }
    assert_eq!(seen, BTreeSet::from(["tdarr", "bridge"]));
}
