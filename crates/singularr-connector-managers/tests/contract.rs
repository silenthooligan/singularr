//! Both manager registrations exercised without transport, database or credentials.
use serde_json::{Value, json};
use singularr_connector_managers::{ALL, ArrKind, Endpoint, Read, registration};
use singularr_sdk::{
    async_trait,
    http::{Body, Method, OutResponse, SendCheck},
    kinds::{EngineError, ManagerAct, ManagerActed},
    testkit::check_manifest,
};
use std::sync::Arc;

struct Recorded(ArrKind);

fn reply(body: Value) -> OutResponse {
    OutResponse {
        status: 200,
        headers: vec![],
        body: body.to_string().into_bytes(),
    }
}

#[async_trait]
impl Endpoint for Recorded {
    async fn read(&self, path: &str, kind: Read) -> Result<OutResponse, EngineError> {
        assert!(kind == Read::Required);
        assert_eq!(path, "/api/v3/system/status");
        Ok(reply(json!({"appName":self.0.as_str(),"version":"4.0"})))
    }
    async fn act(
        &self,
        action: &'static str,
        method: Method,
        path: &str,
        body: Body,
    ) -> Result<OutResponse, EngineError> {
        assert_eq!(
            (action, method, path),
            ("search", Method::Post, "/api/v3/command")
        );
        let Body::Json(raw) = body else {
            panic!("missing command")
        };
        let expected = match self.0 {
            ArrKind::Radarr => json!({"name":"MoviesSearch","movieIds":[41]}),
            ArrKind::Sonarr => json!({"name":"EpisodeSearch","episodeIds":[42]}),
        };
        assert_eq!(serde_json::from_str::<Value>(&raw).unwrap(), expected);
        Ok(reply(json!({"id":9})))
    }
    async fn save_folder(&self, _: Option<i64>, _: Value) -> Result<(), EngineError> {
        panic!("unexpected folder edit")
    }
    fn may_edit_import(&self) -> bool {
        false
    }
    async fn edit_import(&self, _: &str, _: Value, _: &dyn SendCheck) -> Result<(), EngineError> {
        panic!("unexpected edit")
    }
    fn may_recover(&self, _: &'static str, _: Method, _: &str) -> bool {
        false
    }
    async fn recover(
        &self,
        _: &'static str,
        _: Method,
        _: &str,
        _: &dyn SendCheck,
    ) -> Result<u16, EngineError> {
        panic!("unexpected recovery")
    }
}

#[tokio::test]
async fn each_registration_only_offers_its_own_search() {
    assert_eq!(ALL.len(), 2);
    for kind in [ArrKind::Radarr, ArrKind::Sonarr] {
        let reg = registration(kind);
        check_manifest(reg.manifest).unwrap();
        assert_eq!(reg.manifest.type_id, kind.as_str());
        assert!(!(reg.calls)().acts.is_empty());
        let engine = (reg.connect)("one".into(), "main".into(), Arc::new(Recorded(kind)));
        assert_eq!(engine.engine().id, "one");
        assert_eq!(engine.engine().library, "main");
        assert_eq!(
            engine.status().await.unwrap().app.as_deref(),
            Some(kind.as_str())
        );
        let movie = ManagerAct::SearchMovies { movies: vec![41] };
        let episode = ManagerAct::SearchEpisodes { episodes: vec![42] };
        let (supported, other) = match kind {
            ArrKind::Radarr => (movie, episode),
            ArrKind::Sonarr => (episode, movie),
        };
        assert_eq!(engine.act(&other).await.unwrap(), ManagerActed::NotOffered);
        assert_eq!(
            engine.act(&supported).await.unwrap(),
            ManagerActed::Done { command: Some(9) }
        );
    }
}
