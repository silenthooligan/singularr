//! Media server contracts without a host, credentials, HTTP client or database.
use singularr_connector_servers::{ALL, Endpoint, Endpoints, PlexEndpoint, Read};
use singularr_sdk::{async_trait, http::OutResponse, kinds::EngineError};
use std::sync::Arc;

struct Recorded(&'static str);

impl Endpoints for Recorded {
    fn plex(&self) -> Option<Arc<dyn PlexEndpoint>> {
        assert_eq!(self.0, "plex");
        Some(Arc::new(Self(self.0)))
    }
    #[cfg(feature = "alternate-media-servers")]
    fn alternate(
        &self,
        dialect: singularr_connector_servers::jellyfin::Dialect,
    ) -> Option<Arc<dyn Endpoint>> {
        assert_eq!(self.0, dialect.kind());
        Some(Arc::new(Self(self.0)))
    }
}

#[async_trait]
impl Endpoint for Recorded {
    async fn read(&self, path: &str, kind: Read) -> Result<OutResponse, EngineError> {
        assert!(matches!(kind, Read::Json));
        let body = match (self.0, path) {
            ("plex", "/") => {
                r#"{"MediaContainer":{"friendlyName":"Recorded","machineIdentifier":"one"}}"#
            }
            ("plex", "/library/sections") => r#"{"MediaContainer":{"size":0}}"#,
            ("jellyfin" | "emby", "/System/Info") => r#"{"ServerName":"Recorded","Id":"one"}"#,
            ("jellyfin", "/Library/VirtualFolders") => "[]",
            ("emby", "/Library/VirtualFolders/Query") => r#"{"Items":[]}"#,
            _ => panic!("unexpected media server read: {path}"),
        };
        Ok(OutResponse {
            status: 200,
            headers: vec![],
            body: body.as_bytes().to_vec(),
        })
    }
}
#[async_trait]
impl PlexEndpoint for Recorded {
    async fn scan(&self, _: &str) -> Result<(), EngineError> {
        panic!("unexpected scan")
    }
}

#[tokio::test]
async fn the_build_registers_only_its_servers_and_their_matching_readers() {
    let mut ids = Vec::new();
    for reg in ALL {
        let kind = reg.manifest.type_id;
        ids.push(kind);
        let base = "https://server.example.test/collection";
        let root = (reg.root)(base);
        assert_eq!(
            root,
            if kind == "emby" {
                format!("{base}/emby")
            } else {
                base.to_string()
            }
        );
        assert_eq!((reg.root)(&root), root);
        let server = (reg.connect)("configured".into(), base, &Recorded(kind))
            .unwrap()
            .reader();
        assert_eq!(server.id(), "configured");
        assert_eq!(server.kind(), kind);
        let identity = server.identity().await.unwrap();
        assert_eq!(identity.name, "Recorded");
        assert_eq!(identity.machine_id.as_deref(), Some("one"));
        assert!(server.sections().await.unwrap().is_empty());
        assert_eq!(reg.manifest.actions.len(), usize::from(kind == "plex"));
    }
    #[cfg(feature = "alternate-media-servers")]
    assert_eq!(ids, ["plex", "jellyfin", "emby"]);
    #[cfg(not(feature = "alternate-media-servers"))]
    assert_eq!(ids, ["plex"]);
}

#[cfg(feature = "alternate-media-servers")]
#[test]
fn a_standard_host_cannot_connect_optional_servers() {
    struct Standard;
    impl Endpoints for Standard {
        fn plex(&self) -> Option<Arc<dyn PlexEndpoint>> {
            Some(Arc::new(Recorded("plex")))
        }
    }
    for reg in ALL {
        let server = (reg.connect)("one".into(), "https://server.example.test", &Standard);
        assert_eq!(server.is_some(), reg.manifest.type_id == "plex");
        assert_eq!(
            server.and_then(|s| s.plex()).is_some(),
            reg.manifest.type_id == "plex"
        );
    }
}
