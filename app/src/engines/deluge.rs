//! The host keeps the configured credentials and transport for Deluge.

use crate::core::config::DownloadClientConfig;
use crate::core::outbound::Class;
use crate::core::outbound::{Body, OutRequest, OutResponse, Outbound, expect_ok};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
pub use singularr_connector_downloads::deluge::*;
use singularr_sdk::kinds::EngineError;
use tokio::sync::Mutex;

/// Deluge's error code for a call without a session.
const NOT_AUTHENTICATED: i64 = 1;

pub(super) struct Configured {
    id: String,
    base: String,
    password: String,
    out: Outbound,
    /// The session cookie (`_session_id=...`) of the last sign-in.
    session: Mutex<Option<String>>,
}

#[derive(Deserialize)]
struct Answer {
    result: Option<Value>,
    error: Option<RpcError>,
}

#[derive(Deserialize)]
struct RpcError {
    #[serde(default)]
    message: String,
    #[serde(default)]
    code: i64,
}

/// The session cookie of a sign-in answer.
fn session_cookie(res: &OutResponse) -> Option<String> {
    res.headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("set-cookie"))
        .filter_map(|(_, value)| value.split(';').next())
        .map(str::trim)
        .find(|pair| pair.starts_with("_session_id="))
        .map(str::to_string)
}

impl Configured {
    /// `None` when no URL or no password is configured.
    pub(super) fn new(config: &DownloadClientConfig, out: Outbound) -> Option<Self> {
        Some(Configured {
            id: config.id.clone(),
            base: config.url.clone()?,
            password: config.secret.clone()?,
            out,
            session: Mutex::new(None),
        })
    }

    fn url(&self) -> String {
        format!("{}{JSON_PATH}", self.base)
    }

    fn login_error(&self, message: &str) -> EngineError {
        EngineError::Login {
            engine: self.id.clone(),
            message: message.to_string(),
        }
    }

    fn decode_error(&self, message: String) -> EngineError {
        EngineError::Decode {
            engine: self.id.clone(),
            what: "torrents",
            message,
        }
    }

    async fn rpc(
        &self,
        method: &str,
        params: Value,
        cookie: Option<&str>,
    ) -> Result<(OutResponse, Answer), EngineError> {
        let body = json!({"method": method, "params": params, "id": 1});
        let mut req = OutRequest::post(self.url(), Body::Json(body.to_string()))
            .header("Accept", "application/json");
        self.out
            .admit_integration(&req, &self.id, &self.base, Some(Class::Read))?;
        if let Some(cookie) = cookie {
            req = req.header("Cookie", cookie);
        }
        let res = self.out.send(req).await?;
        expect_ok(&self.url(), &res)?;
        let answer: Answer = res.json().map_err(|e| self.decode_error(e.to_string()))?;
        Ok((res, answer))
    }

    /// Sign in with the web password and keep the session cookie.
    async fn login(&self) -> Result<String, EngineError> {
        let (res, answer) = self.rpc(LOGIN, json!([self.password]), None).await?;
        if answer.result.as_ref().and_then(Value::as_bool) != Some(true) {
            return Err(self.login_error("the password is wrong"));
        }
        session_cookie(&res)
            .ok_or_else(|| self.login_error("it signed in without a session cookie"))
    }
}
#[async_trait]
impl Endpoint for Configured {
    async fn authenticated(&self, method: &str, params: Value) -> Result<Value, EngineError> {
        let mut session = self.session.lock().await;
        let cookie = match session.clone() {
            Some(cookie) => cookie,
            None => {
                let fresh = self.login().await?;
                *session = Some(fresh.clone());
                fresh
            }
        };
        let mut answer = self.rpc(method, params.clone(), Some(&cookie)).await?.1;
        if answer
            .error
            .as_ref()
            .is_some_and(|e| e.code == NOT_AUTHENTICATED)
        {
            // The session ended. Sign in once more and ask again.
            let fresh = self.login().await?;
            *session = Some(fresh.clone());
            answer = self.rpc(method, params, Some(&fresh)).await?.1;
        }
        if let Some(e) = answer.error {
            return Err(self.decode_error(format!("its answer is an error: {}", e.message)));
        }
        Ok(answer.result.unwrap_or(Value::Null))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::outbound::Method;
    use singularr_sdk::kinds::{DownloadClient, DownloadStatus};

    fn bound(config: &DownloadClientConfig, out: Outbound) -> Option<Deluge> {
        Some(Deluge::new(
            config.id.clone(),
            Arc::new(Configured::new(config, out)?),
        ))
    }

    use crate::core::config::ClientKind;
    use crate::core::outbound::recorded::Recorded;
    use crate::core::outbound::{Allowlist, OutboundError};
    use std::sync::Arc;

    const BASE: &str = "http://192.0.2.65:8112";
    const COOKIE: &str = "_session_id=9d4d25230a1b03c473c2811d25a5dab1; Expires=Wed, 25 Nov 2026 05:18:30 GMT; Path=/";

    fn fixture(name: &str) -> String {
        let path = format!(
            "{}/tests/fixtures/deluge/{name}",
            env!("CARGO_MANIFEST_DIR")
        );
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
    }

    fn allow() -> Allowlist {
        let mut allow = Allowlist::default();
        allow.allow_integration(KIND, BASE, calls()).unwrap();
        allow
    }

    fn client(recorded: Arc<Recorded>) -> Deluge {
        let config = DownloadClientConfig {
            id: KIND.to_string(),
            kind: ClientKind::Deluge,
            url: Some(BASE.to_string()),
            user: None,
            secret: Some("deluge".to_string()),
        };
        bound(&config, Outbound::with_transport(allow(), recorded)).unwrap()
    }

    fn login(recorded: &Recorded) {
        recorded.answer_body_with(
            Method::Post,
            JSON_PATH,
            LOGIN,
            200,
            &fixture("login.json"),
            &[("set-cookie", COOKIE)],
        );
    }

    #[tokio::test]
    async fn moved_downloads_do_not_inherit_the_incomplete_folders_capacity() {
        for (moved, destination, path, bytes, calls) in [
            (true, "/complete", "/complete", None, 2),
            (true, "/incoming", "/incoming", Some(1024), 3),
            (false, "/complete", "/incoming", Some(1024), 3),
        ] {
            let records = Recorded::new();
            login(&records);
            let answer = json!({"result":{"download_location":"/incoming","move_completed":moved,"move_completed_path":destination},"error":null,"id":1});
            records.answer_body(
                Method::Post,
                JSON_PATH,
                CONFIG_VALUES,
                200,
                &answer.to_string(),
            );
            records.answer_body(
                Method::Post,
                JSON_PATH,
                DEFAULT_FREE,
                200,
                r#"{"result":1024,"error":null,"id":1}"#,
            );
            let facts = client(records.clone()).download_folder().await.unwrap();
            assert_eq!(facts.path.as_deref(), Some(path));
            assert_eq!(facts.available_bytes, bytes);
            assert_eq!(records.seen.lock().unwrap().len(), calls);
        }
        for (method, params) in [
            (CONFIG_VALUES, json!([["proxy"]])),
            (DEFAULT_FREE, json!(["/unrelated"])),
        ] {
            let body = Body::Json(json!({"method":method, "params":params, "id":1}).to_string());
            assert!(
                allow()
                    .check_call(Method::Post, &format!("{BASE}{JSON_PATH}"), &body)
                    .is_err()
            );
        }
    }

    #[tokio::test]
    async fn it_signs_in_once_and_lists_the_torrents() {
        let recorded = Recorded::new();
        login(&recorded);
        recorded.answer_body(
            Method::Post,
            JSON_PATH,
            UPDATE_UI,
            200,
            &fixture("update_ui.json"),
        );
        let d = client(recorded.clone());
        let mut all = d.downloads().await.unwrap();
        all.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!(all.len(), 4);
        let film = &all[0];
        assert_eq!(film.name, "Big.Buck.Bunny.2008.1080p.BluRay.x264-FX");
        assert_eq!(film.download_id, "CCF371C1D9835F9889212FDF033D29E605D91C22");
        assert_eq!(
            (film.status, film.state.as_str()),
            (DownloadStatus::Paused, "Paused")
        );
        assert_eq!(
            film.category.as_deref(),
            Some("radarr"),
            "the Label plugin's label"
        );
        assert_eq!(film.save_path.as_deref(), Some("/downloads/radarr"));
        assert_eq!((film.eta, film.ratio), (None, None));
        assert_eq!(film.tracker.as_deref(), Some("tracker.invalid"));
        let seeding = &all[1];
        assert_eq!(seeding.name, "Elephants.Dream.2006.720p.WEB-DL.x264-FX.mkv");
        assert_eq!(
            (seeding.status, seeding.progress),
            (DownloadStatus::Seeding, 1.0)
        );
        assert_eq!(seeding.category.as_deref(), Some("sonarr"));
        assert!(seeding.completed_at.is_some() && seeding.added_at.is_some());
        assert_eq!(seeding.downloaded_bytes, Some(3_145_728));
        let iso = &all[2];
        assert_eq!(
            (iso.category.as_deref(), iso.size_bytes),
            (None, 790_626_304)
        );
        let magnet = &all[3];
        assert_eq!(magnet.size_bytes, 0);
        d.downloads().await.unwrap();
        let sent = recorded.calls_sent();
        assert_eq!(sent.len(), 3, "one sign-in, then two listings");
        assert!(
            sent[1]
                .headers
                .iter()
                .any(|(n, v)| n == "Cookie" && v.starts_with("_session_id=9d4d")),
            "the session cookie, without its attributes"
        );
        assert!(sent[1].headers.iter().all(|(_, v)| !v.contains("Expires")));
        let body: Value = match &sent[1].body {
            Body::Json(text) => serde_json::from_str(text).unwrap(),
            other => panic!("{other:?}"),
        };
        assert_eq!(body["method"], UPDATE_UI);
        assert!(
            body["params"][0]
                .as_array()
                .unwrap()
                .iter()
                .any(|k| k == "label")
        );
    }

    #[tokio::test]
    async fn an_ended_session_signs_in_again_and_a_wrong_password_is_named() {
        let recorded = Recorded::new();
        login(&recorded);
        recorded.answer_body(
            Method::Post,
            JSON_PATH,
            UPDATE_UI,
            200,
            &fixture("not_authenticated.json"),
        );
        let err = client(recorded.clone()).downloads().await.unwrap_err();
        assert!(matches!(err, EngineError::Decode { .. }), "{err}");
        assert_eq!(
            recorded.calls_sent().len(),
            4,
            "sign-in, listing, sign-in, listing"
        );

        let recorded = Recorded::new();
        recorded.answer_body(
            Method::Post,
            JSON_PATH,
            LOGIN,
            200,
            &fixture("login_refused.json"),
        );
        let err = client(recorded.clone()).downloads().await.unwrap_err();
        assert!(matches!(err, EngineError::Login { .. }), "{err}");
        assert!(err.to_string().contains("password is wrong"), "{err}");
        assert_eq!(recorded.calls_sent().len(), 1);
    }

    /// A web interface connected to no daemon has no torrent list to give. Its listing is an
    /// error.
    #[tokio::test]
    async fn a_web_interface_without_its_daemon_is_an_error() {
        let recorded = Recorded::new();
        login(&recorded);
        recorded.answer_body(
            Method::Post,
            JSON_PATH,
            UPDATE_UI,
            200,
            &fixture("update_ui_disconnected.json"),
        );
        let err = client(recorded).downloads().await.unwrap_err();
        assert!(err.to_string().contains("not connected"), "{err}");
    }

    /// A connected daemon whose listing failed leaves the list null. The listing is an error:
    /// an empty list would read as every torrent gone.
    #[tokio::test]
    async fn a_connected_daemon_without_its_torrent_list_is_an_error() {
        let recorded = Recorded::new();
        login(&recorded);
        let mut answer: Value = serde_json::from_str(&fixture("update_ui.json")).unwrap();
        answer["result"]["torrents"] = Value::Null;
        recorded.answer_body(Method::Post, JSON_PATH, UPDATE_UI, 200, &answer.to_string());
        let err = client(recorded).downloads().await.unwrap_err();
        assert!(err.to_string().contains("no torrent list"), "{err}");
        // A connected daemon with no torrents lists none.
        answer["result"]["torrents"] = json!({});
        let recorded = Recorded::new();
        login(&recorded);
        recorded.answer_body(Method::Post, JSON_PATH, UPDATE_UI, 200, &answer.to_string());
        assert!(client(recorded).downloads().await.unwrap().is_empty());
    }

    #[test]
    fn every_state_has_a_status() {
        for (state, finished, status) in [
            ("Downloading", false, DownloadStatus::Downloading),
            ("Seeding", true, DownloadStatus::Seeding),
            ("Paused", false, DownloadStatus::Paused),
            ("Paused", true, DownloadStatus::Completed),
            ("Checking", false, DownloadStatus::Checking),
            ("Queued", false, DownloadStatus::Queued),
            ("Allocating", false, DownloadStatus::Queued),
            ("Moving", true, DownloadStatus::Unpacking),
            ("Error", false, DownloadStatus::Failed),
            ("Unknown", true, DownloadStatus::Completed),
        ] {
            assert_eq!(status_of(state, finished), status, "{state}");
        }
    }

    /// Sign-in and listing preserve existing session behavior.
    #[test]
    fn the_json_rpc_refuses_changes_and_batches() {
        let a = allow();
        let url = format!("{BASE}{JSON_PATH}");
        let body =
            |method: &str| Body::Json(json!({"method": method, "params": [], "id": 1}).to_string());
        for method in [LOGIN, UPDATE_UI] {
            assert!(
                a.check_call(Method::Post, &url, &body(method)).is_ok(),
                "{method}"
            );
        }
        for method in [
            "core.remove_torrent",
            "core.add_torrent_url",
            "core.add_torrent_magnet",
            "core.pause_torrent",
            "core.set_config",
            "core.move_storage",
            "web.connect",
            "web.disconnect",
            "web.set_config",
            "daemon.shutdown",
            "label.set_torrent",
        ] {
            assert!(
                matches!(
                    a.check_call(Method::Post, &url, &body(method)),
                    Err(OutboundError::NotListed { .. })
                ),
                "{method}"
            );
        }
        assert!(
            a.check_call(Method::Post, &format!("{BASE}/upload"), &body(LOGIN))
                .is_err()
        );
        // A method written twice is refused, whichever comes first.
        let twice = Body::Json(
            r#"{"method": "core.remove_torrent", "method": "web.update_ui", "params": [], "id": 1}"#
                .to_string(),
        );
        assert!(a.check_call(Method::Post, &url, &twice).is_err());
        for get in [
            url.clone(),
            format!("{url}?method=core.remove_torrent"),
            format!("{BASE}/"),
        ] {
            assert!(
                matches!(
                    a.check(Method::Get, &get),
                    Err(OutboundError::NotListed { .. })
                ),
                "{get}"
            );
        }
        assert!(ACTIONS.is_empty());
    }
}
