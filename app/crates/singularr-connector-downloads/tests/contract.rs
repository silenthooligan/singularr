//! The five protocols work with recorded answers, without a network or host credentials.
use serde_json::{Value, json};
use singularr_connector_downloads::{ALL, Endpoints, deluge, nzbget, qbit, sabnzbd, transmission};
use singularr_sdk::async_trait;
use singularr_sdk::http::{Body, OutResponse, SendCheck};
use singularr_sdk::kinds::{AddRelease, Added, EngineError};
use std::sync::Arc;
use std::time::Duration;

struct Recorded;

impl Endpoints for Recorded {
    fn qbit(&self) -> Option<Arc<dyn qbit::Endpoint>> {
        Some(Arc::new(Self))
    }
    fn transmission(&self) -> Option<Arc<dyn transmission::Endpoint>> {
        Some(Arc::new(Self))
    }
    fn deluge(&self) -> Option<Arc<dyn deluge::Endpoint>> {
        Some(Arc::new(Self))
    }
    fn sabnzbd(&self) -> Option<Arc<dyn sabnzbd::Endpoint>> {
        Some(Arc::new(Self))
    }
    fn nzbget(&self) -> Option<Arc<dyn nzbget::Endpoint>> {
        Some(Arc::new(Self))
    }
}

#[async_trait]
impl qbit::Endpoint for Recorded {
    async fn read(&self, path: &str) -> Result<OutResponse, EngineError> {
        let body = match path {
            qbit::TORRENTS_PATH => r#"[{"hash":"abc","name":"Example","state":"downloading"}]"#,
            qbit::SAVE_PATH => "/downloads",
            qbit::MAIN_DATA => r#"{"server_state":{"free_space_on_disk":0}}"#,
            _ => panic!("unexpected path"),
        };
        Ok(OutResponse {
            status: 200,
            headers: vec![],
            body: body.as_bytes().to_vec(),
        })
    }

    async fn add(&self, _body: Body, _check: &dyn SendCheck) -> Result<OutResponse, EngineError> {
        panic!("unexpected add")
    }
    async fn unmark(&self, _mark: &str, _check: &dyn SendCheck) -> Result<(), EngineError> {
        panic!("unexpected tag removal")
    }
    async fn remove(&self, _hash: &str, _check: &dyn SendCheck) -> Result<(), EngineError> {
        panic!("unexpected removal")
    }
}

#[async_trait]
impl transmission::Endpoint for Recorded {
    async fn request(&self, method: &str, fields: &[&str]) -> Result<Vec<u8>, EngineError> {
        let args = match method {
            "torrent-get" => json!({"torrents":[]}),
            "session-get" => {
                assert_eq!(fields, ["download-dir", "download-dir-free-space"]);
                json!({"download-dir":"/downloads","download-dir-free-space":0})
            }
            _ => panic!("unexpected method"),
        };
        Ok(json!({"result":"success","arguments":args})
            .to_string()
            .into_bytes())
    }
    async fn act(
        &self,
        _action: &'static str,
        _method: &str,
        _arguments: Value,
        _limit: Option<Duration>,
        _check: &dyn SendCheck,
    ) -> Result<Vec<u8>, EngineError> {
        panic!("unexpected act")
    }
    fn words(&self, _said: &str, _link: &str) -> String {
        panic!("unexpected words")
    }
}

#[async_trait]
impl deluge::Endpoint for Recorded {
    async fn authenticated(&self, method: &str, _params: Value) -> Result<Value, EngineError> {
        Ok(match method {
            "web.update_ui" => json!({"connected":true,"torrents":{}}),
            "core.get_config_values" => {
                json!({"download_location":"/downloads","move_completed":false})
            }
            "core.get_free_space" => json!(0),
            _ => panic!("unexpected method"),
        })
    }
    async fn act(
        &self,
        _action: &'static str,
        _method: &str,
        _params: Value,
        _limit: Option<Duration>,
        _check: &dyn SendCheck,
    ) -> Result<Result<Value, String>, EngineError> {
        panic!("unexpected act")
    }
    fn words(&self, _said: &str, _link: &str) -> String {
        panic!("unexpected words")
    }
}

#[async_trait]
impl nzbget::Endpoint for Recorded {
    async fn request(&self, method: &str, _params: Value) -> Result<Value, EngineError> {
        Ok(match method {
            "listgroups" | "history" => json!({"result":[]}),
            "status" => json!({"result":{"FreeDiskSpaceHi":0,"FreeDiskSpaceLo":0}}),
            _ => panic!("unexpected method"),
        })
    }
    async fn act(
        &self,
        _action: &'static str,
        _method: &str,
        _params: Value,
        _check: &dyn SendCheck,
    ) -> Result<Value, EngineError> {
        panic!("unexpected act")
    }
    fn words(&self, _said: &str, _link: &str) -> String {
        panic!("unexpected words")
    }
}

#[async_trait]
impl sabnzbd::Endpoint for Recorded {
    async fn get(&self, mode: &str, extra: &str) -> Result<Value, EngineError> {
        Ok(match mode {
            "queue" => json!({"queue":{"slots":[]}}),
            "history" => json!({"history":{"slots":[]}}),
            "get_config" => {
                assert_eq!(extra, "&section=misc&keyword=complete_dir");
                json!({"config":{"misc":{"complete_dir":"/downloads"}}})
            }
            _ => panic!("unexpected mode"),
        })
    }
    async fn add(
        &self,
        _release: &AddRelease,
        _check: &dyn SendCheck,
    ) -> Result<Added, EngineError> {
        panic!("unexpected add")
    }
}

#[tokio::test]
async fn each_manifest_constructs_the_matching_client_and_declares_its_acts() {
    let mut ids = Vec::new();
    for reg in ALL {
        let kind = reg.manifest.type_id;
        ids.push(kind);
        let client = (reg.connect)("configured".into(), &Recorded).unwrap();
        assert_eq!(client.id(), "configured");
        assert_eq!(client.kind(), kind);
        let actions: &[&str] = match kind {
            "sabnzbd" | "nzbget" => &["grab"],
            _ => &["grab", "remove-download"],
        };
        assert!(client.adds(), "{kind}");
        let declared: Vec<&str> = reg.manifest.actions.iter().map(|a| a.id).collect();
        assert_eq!(declared, actions);
        let calls = (reg.calls)();
        for action in actions {
            assert!(
                calls.acts.iter().any(|a| a.action == *action),
                "{kind}: no call for {action}"
            );
        }
        assert!(
            calls.acts.iter().all(|a| actions.contains(&a.action)),
            "{kind}: a call without its action"
        );
        assert!(calls.no_get || !calls.gets.is_empty());
        let files = client.listing().await.unwrap();
        assert_eq!(files.downloads.len(), usize::from(kind == "qbittorrent"));
        let folder = client.download_folder().await.unwrap();
        assert_eq!(folder.available_bytes, (kind != "sabnzbd").then_some(0));
        if kind != "nzbget" {
            assert_eq!(folder.path.as_deref(), Some("/downloads"));
        }
    }
    assert_eq!(
        ids,
        ["qbittorrent", "transmission", "deluge", "sabnzbd", "nzbget"]
    );
}

#[test]
fn invalid_grab_marks_and_failed_downloads_are_distinct() {
    assert!(!qbit::is_mark("personal"));
    assert!(qbit::is_mark("singularr-0123456789abcdef"));
    assert_eq!(nzbget::nzb_free_bytes(&json!({})), None);
    assert_eq!(
        sabnzbd::parse_add(
            &OutResponse {
                status: 503,
                headers: vec![],
                body: vec![]
            },
            str::to_owned
        ),
        Added::Unclear
    );
}
