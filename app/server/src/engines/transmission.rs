//! The host keeps the configured credentials and transport for Transmission.

use crate::core::config::DownloadClientConfig;
use crate::core::outbound::Class;
use crate::core::outbound::{
    Body, OutRequest, OutResponse, Outbound, SendCheck, basic_auth, expect_ok,
};
use crate::engines::clients::own_words;
use async_trait::async_trait;
use serde_json::{Value, json};
pub use singularr_connector_downloads::transmission::*;
use singularr_sdk::kinds::EngineError;
use std::time::Duration;
use tokio::sync::Mutex;

pub(super) struct Configured {
    id: String,
    base: String,
    user: Option<String>,
    pass: Option<String>,
    out: Outbound,
    /// The session id from the last 409.
    session: Mutex<Option<String>>,
}

impl Configured {
    /// `None` when no URL is configured.
    pub(super) fn new(config: &DownloadClientConfig, out: Outbound) -> Option<Self> {
        Some(Configured {
            id: config.id.clone(),
            base: config.url.clone()?,
            user: config.user.clone(),
            pass: config.secret.clone(),
            out,
            session: Mutex::new(None),
        })
    }

    fn url(&self) -> String {
        format!("{}{RPC_PATH}", self.base)
    }

    /// One call of this class with its session id and sign-in, admitted before either is added.
    fn call(
        &self,
        class: Class,
        method: &str,
        arguments: &Value,
        session: Option<&str>,
    ) -> Result<OutRequest, EngineError> {
        let body = json!({"method": method, "arguments": arguments});
        let mut req = OutRequest::post(self.url(), Body::Json(body.to_string()));
        self.out
            .admit_integration(&req, &self.id, &self.base, Some(class))?;
        if let Some(id) = session {
            req = req.header(SESSION_HEADER, id);
        }
        if self.user.is_some() || self.pass.is_some() {
            req = req.header(
                "Authorization",
                basic_auth(
                    self.user.as_deref().unwrap_or_default(),
                    self.pass.as_deref().unwrap_or_default(),
                ),
            );
        }
        Ok(req)
    }

    async fn ask(
        &self,
        method: &str,
        fields: &[&str],
        session: Option<&str>,
    ) -> Result<OutResponse, EngineError> {
        let req = self.call(Class::Read, method, &json!({"fields": fields}), session)?;
        Ok(self.out.send(req).await?)
    }

    fn wrong_login(&self) -> EngineError {
        EngineError::Login {
            engine: self.id.clone(),
            message: "the user name or password is wrong".to_string(),
        }
    }
}

#[async_trait]
impl Endpoint for Configured {
    async fn request(&self, method: &str, fields: &[&str]) -> Result<Vec<u8>, EngineError> {
        let mut session = self.session.lock().await;
        let mut res = self.ask(method, fields, session.as_deref()).await?;
        if res.status == 409 {
            // No session id yet, or an old one: the answer carries the one to send.
            *session = res.header(SESSION_HEADER).map(str::to_string);
            if session.is_none() {
                return Err(EngineError::Login {
                    engine: self.id.clone(),
                    message: "it answered 409 without a session id".to_string(),
                });
            }
            res = self.ask(method, fields, session.as_deref()).await?;
        }
        if res.status == 401 {
            return Err(self.wrong_login());
        }
        expect_ok(&self.url(), &res)?;
        Ok(res.body)
    }

    async fn act(
        &self,
        action: &'static str,
        method: &str,
        arguments: Value,
        limit: Option<Duration>,
        check: &dyn SendCheck,
    ) -> Result<Vec<u8>, EngineError> {
        let send = async |session: Option<&str>| -> Result<OutResponse, EngineError> {
            let mut req = self.call(Class::Act(action), method, &arguments, session)?;
            if let Some(limit) = limit {
                req = req.timeout(limit);
            }
            Ok(self.out.send_checked(req, check).await?)
        };
        // The lock is let go before the call: an add takes as long as its link's fetch.
        let session = self.session.lock().await.clone();
        let mut res = send(session.as_deref()).await?;
        if res.status == 409
            && let Some(fresh) = res.header(SESSION_HEADER).map(str::to_string)
        {
            // A 409 did nothing: the id had changed. Once more with the one it names.
            *self.session.lock().await = Some(fresh.clone());
            res = send(Some(&fresh)).await?;
        }
        if res.status == 401 {
            return Err(self.wrong_login());
        }
        expect_ok(&self.url(), &res)?;
        Ok(res.body)
    }

    fn words(&self, said: &str, link: &str) -> String {
        own_words(said, &[self.pass.as_deref().unwrap_or_default(), link])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::outbound::Method;
    use singularr_sdk::kinds::{
        AddRelease, Added, AddedLookup, DownloadClient, DownloadStatus, Protocol,
    };

    fn bound(config: &DownloadClientConfig, out: Outbound) -> Option<Transmission> {
        Some(Transmission::new(
            config.id.clone(),
            Arc::new(Configured::new(config, out)?),
        ))
    }

    use crate::core::config::ClientKind;
    use crate::core::outbound::recorded::Recorded;
    use crate::core::outbound::{Allowlist, OutboundError};
    use std::sync::Arc;

    const BASE: &str = "http://192.0.2.64:9091";
    const SESSION: &str = "YPl9V8d5htoOqvy6co1ifZEQI8VzBWx5M7yTVyEC3mDGHoE1";
    /// The answer of Transmission 4.1.4 to `torrent-get`: three torrents added paused (one a
    /// magnet whose metadata never came) and one that seeds (`tests/fixtures/transmission`).
    const TORRENTS: &str = include_str!("../../tests/fixtures/transmission/torrent_get.json");

    fn allow() -> Allowlist {
        let mut allow = Allowlist::default();
        allow.allow_integration(KIND, BASE, calls()).unwrap();
        allow
    }

    fn client(recorded: Arc<Recorded>, login: bool) -> Transmission {
        let config = DownloadClientConfig {
            id: KIND.to_string(),
            kind: ClientKind::Transmission,
            url: Some(BASE.to_string()),
            user: login.then(|| "fxuser".to_string()),
            secret: login.then(|| "fxpass".to_string()),
        };
        bound(&config, Outbound::with_transport(allow(), recorded)).unwrap()
    }

    struct Go;
    #[async_trait]
    impl SendCheck for Go {
        async fn allows(&self) -> bool {
            true
        }
    }

    const MARK: &str = "singularr-0123456789abcdef";
    const HASH: &str = "2222222222222222222222222222222222222222";

    fn release(url: &str, category: Option<&str>) -> AddRelease {
        AddRelease {
            url: url.to_string(),
            file: None,
            name: "Some.Release.2020.1080p".to_string(),
            category: category.map(str::to_string),
            tags: vec!["singularr".to_string(), MARK.to_string()],
            mark: MARK.to_string(),
            info_hash: None,
        }
    }

    /// The JSON bodies sent, in order.
    fn bodies(recorded: &Recorded) -> Vec<Value> {
        recorded
            .calls_sent()
            .iter()
            .map(|c| match &c.body {
                Body::Json(text) => serde_json::from_str(text).unwrap(),
                other => panic!("{other:?}"),
            })
            .collect()
    }

    /// Transmission as a grab finds it: the RPC of this version, the torrents, and an answer to
    /// the add.
    fn taking(version: i64, added: &str) -> Arc<Recorded> {
        let recorded = Recorded::new();
        for (method, answer) in [
            (
                SESSION_GET,
                format!(r#"{{"result":"success","arguments":{{"rpc-version":{version}}}}}"#),
            ),
            (TORRENT_GET, TORRENTS.to_string()),
            (TORRENT_ADD, added.to_string()),
            (
                TORRENT_SET,
                r#"{"result":"success","arguments":{}}"#.to_string(),
            ),
            (
                TORRENT_REMOVE,
                r#"{"result":"success","arguments":{}}"#.to_string(),
            ),
        ] {
            recorded.answer_body(Method::Post, RPC_PATH, method, 200, &answer);
        }
        recorded
    }

    fn acting(recorded: Arc<Recorded>) -> Transmission {
        let allow = allow();
        allow
            .switch(KIND)
            .unwrap()
            .set_actions(["grab", "remove-download"]);
        let config = DownloadClientConfig {
            id: KIND.to_string(),
            kind: ClientKind::Transmission,
            url: Some(BASE.to_string()),
            user: None,
            secret: Some("fxpass".to_string()),
        };
        bound(&config, Outbound::with_transport(allow, recorded)).unwrap()
    }

    fn added(hash: &str) -> String {
        json!({"result": "success", "arguments":
            {"torrent-added": {"hashString": hash, "id": 9, "name": "x"}}})
        .to_string()
    }

    /// Transmission 4 takes the labels with the add: the category first, then the grab's mark.
    /// Version 3 takes them in a call of their own, older ones not at all.
    #[tokio::test]
    async fn a_release_is_added_with_its_labels() {
        let link = "https://indexer.example/dl/7?key=L1NK";
        let labels = json!(["movies", "singularr", MARK]);
        let taken = Added::Taken {
            id: Some(HASH.to_string()),
        };
        let recorded = taking(18, &added(HASH));
        let got = acting(recorded.clone())
            .add(&release(link, Some("movies")), &Go)
            .await;
        assert_eq!(got.unwrap(), taken);
        assert_eq!(
            bodies(&recorded).last().unwrap(),
            &json!({"method": TORRENT_ADD, "arguments": {"filename": link, "labels": labels}})
        );
        let recorded = taking(16, &added(HASH));
        let got = acting(recorded.clone())
            .add(&release(link, Some("movies")), &Go)
            .await;
        assert_eq!(got.unwrap(), taken);
        assert_eq!(
            bodies(&recorded).last().unwrap(),
            &json!({"method": TORRENT_SET, "arguments": {"ids": [HASH], "labels": labels}})
        );
        let recorded = taking(15, &added(HASH));
        let got = acting(recorded.clone())
            .add(&release(link, Some("movies")), &Go)
            .await;
        assert!(matches!(got.unwrap(), Added::Refused(why) if why.contains("Transmission 3")));
        assert_eq!(bodies(&recorded).len(), 1, "the version alone was read");
    }

    /// A torrent file goes in the link's place, in base64, and the link is not sent.
    #[tokio::test]
    async fn a_torrent_file_goes_in_the_place_of_its_link() {
        let recorded = taking(18, &added(HASH));
        let with_file = AddRelease {
            file: Some(b"d4:infodee".to_vec()),
            ..release("https://indexer.example/dl/7?key=L1NK", None)
        };
        let got = acting(recorded.clone()).add(&with_file, &Go).await.unwrap();
        assert!(matches!(got, Added::Taken { id: Some(id) } if id == HASH));
        assert_eq!(
            bodies(&recorded).last().unwrap(),
            &json!({"method": TORRENT_ADD, "arguments":
                {"metainfo": "ZDQ6aW5mb2RlZQ==", "labels": ["singularr", MARK]}})
        );
    }

    /// A torrent held already is never added again. Its words are kept without the link. A name
    /// that is no web address would be a file on Transmission's own disk: never sent.
    #[tokio::test]
    async fn a_held_torrent_and_a_refusal_are_told_apart() {
        let link = "https://indexer.example/dl/7?key=L1NK";
        let held = AddRelease {
            info_hash: Some("1218A374ECBEFEE1CE843AE15C9F6B06C4E1CDF5".to_string()),
            ..release(link, None)
        };
        let recorded = taking(18, &added(HASH));
        let got = acting(recorded.clone()).add(&held, &Go).await;
        assert_eq!(got.unwrap(), Added::Already);
        assert!(bodies(&recorded).iter().all(|b| b["method"] != TORRENT_ADD));
        let duplicate = json!({"result": "success", "arguments":
            {"torrent-duplicate": {"hashString": HASH, "id": 9, "name": "x"}}});
        let unclear = json!({"result": "success", "arguments": {}});
        let gone = json!({"result": "Couldn't fetch torrent: Not Found (404)"});
        let echoed = json!({"result": format!("Couldn't fetch {link}")});
        for (answer, expected) in [
            (duplicate, Added::Already),
            (unclear, Added::Unclear),
            (
                gone,
                Added::Refused("Couldn't fetch torrent: Not Found (404)".to_string()),
            ),
            (echoed, Added::Refused("Couldn't fetch".to_string())),
        ] {
            let recorded = taking(18, &answer.to_string());
            let got = acting(recorded).add(&release(link, None), &Go).await;
            assert_eq!(got.unwrap(), expected, "{answer}");
        }
        for url in ["/etc/passwd", "file:///etc/passwd", "movie.torrent", ""] {
            let recorded = taking(18, &added(HASH));
            let err = acting(recorded.clone())
                .add(&release(url, None), &Go)
                .await
                .unwrap_err();
            assert!(err.act_settled_no(), "{url}: {err}");
            assert!(recorded.calls_sent().is_empty(), "{url}");
        }
    }

    /// The torrent of a grab is found by its mark, by the id its add answered or by the hash its
    /// release names. Its mark goes, and every other label stays.
    #[tokio::test]
    async fn a_grab_is_found_and_its_mark_taken_off() {
        let torrent = |hash: &str, labels: &[&str]| json!({"hashString": hash, "status": 4, "labels": labels});
        let other = "3333333333333333333333333333333333333333";
        let list = json!({"result": "success", "arguments": {"torrents": [
            torrent(HASH, &["movies", "mine", "singularr", MARK]),
            torrent(other, &["tv"]),
        ]}});
        let recorded = taking(18, "{}");
        recorded.answer_body(Method::Post, RPC_PATH, TORRENT_GET, 200, &list.to_string());
        let t = acting(recorded.clone());
        let by = |mark: Option<&str>, id: Option<&str>, hash: Option<&str>| AddedLookup {
            mark: mark.map(str::to_string),
            id: id.map(str::to_string),
            hash: hash.map(str::to_string),
            ..AddedLookup::default()
        };
        let found = t
            .added(&[
                by(Some(MARK), None, Some(other)),
                by(Some("singularr-ffffffffffffffff"), Some(other), None),
                by(None, None, Some(other)),
                by(Some("singularr-ffffffffffffffff"), None, None),
            ])
            .await
            .unwrap();
        let ids: Vec<Option<&str>> = found
            .iter()
            .map(|f| f.as_ref().map(|d| d.download_id.as_str()))
            .collect();
        assert_eq!(ids, [Some(HASH), Some(other), Some(other), None]);
        assert_eq!(bodies(&recorded).len(), 1, "one read for them all");
        // The category is a word of the owner's, never the mark's.
        let mut listed = t.downloads().await.unwrap();
        listed.truncate(1);
        assert_eq!(listed[0].category.as_deref(), Some("movies"));
        t.unmark(MARK, &Go).await.unwrap();
        assert_eq!(
            bodies(&recorded).last().unwrap(),
            &json!({"method": TORRENT_SET, "arguments":
                {"ids": [HASH], "labels": ["movies", "mine", "singularr"]}})
        );
        let before = bodies(&recorded).len();
        assert!(t.unmark("mine", &Go).await.is_err());
        assert_eq!(bodies(&recorded).len(), before);
    }

    /// One torrent goes, by its whole hash, its files with it.
    #[tokio::test]
    async fn a_download_is_removed_by_its_whole_hash() {
        let recorded = taking(18, "{}");
        let t = acting(recorded.clone());
        for id in ["", "all", "9", &HASH[1..]] {
            assert!(t.remove(id, &Go).await.unwrap_err().act_settled_no());
        }
        assert!(recorded.calls_sent().is_empty());
        t.remove(HASH, &Go).await.unwrap();
        assert_eq!(
            bodies(&recorded).last().unwrap(),
            &json!({"method": TORRENT_REMOVE, "arguments":
                {"ids": [HASH], "delete-local-data": true}})
        );
    }

    /// Transmission as it guards its RPC: 409 with the session id for a call without it, the
    /// torrents for a call with it. Every call is kept.
    #[derive(Default)]
    struct Guarded {
        sent: std::sync::Mutex<Vec<OutRequest>>,
    }

    #[async_trait]
    impl crate::core::outbound::Transport for Guarded {
        async fn send(&self, _url: reqwest::Url, req: &OutRequest) -> Result<OutResponse, String> {
            self.sent.lock().unwrap().push(req.clone());
            let has_session = req
                .headers
                .iter()
                .any(|(n, v)| n == SESSION_HEADER && v == SESSION);
            Ok(if has_session {
                OutResponse {
                    status: 200,
                    headers: vec![],
                    body: TORRENTS.as_bytes().to_vec(),
                }
            } else {
                OutResponse {
                    status: 409,
                    headers: vec![("x-transmission-session-id".to_string(), SESSION.to_string())],
                    body: b"<h1>409: Conflict</h1>".to_vec(),
                }
            })
        }
    }

    #[tokio::test]
    async fn reads_only_the_destination_session_fields() {
        let records = Recorded::new();
        records.answer_body(Method::Post, RPC_PATH, SESSION_GET, 200, r#"{"result":"success","arguments":{"download-dir":"/finished","download-dir-free-space":4321}}"#);
        let result = client(records, false).download_folder().await.unwrap();
        assert_eq!(result.path.as_deref(), Some("/finished"));
        assert_eq!(result.available_bytes, Some(4321));
        for fields in [
            json!([]),
            json!(["rpc-username"]),
            json!(["download-dir", "rpc-username"]),
        ] {
            let body =
                Body::Json(json!({"method":SESSION_GET,"arguments":{"fields":fields}}).to_string());
            assert!(
                allow()
                    .check_call(Method::Post, &format!("{BASE}{RPC_PATH}"), &body)
                    .is_err()
            );
        }
    }

    #[tokio::test]
    async fn it_takes_the_session_id_from_a_409_and_lists_the_torrents() {
        let guarded = Arc::new(Guarded::default());
        let config = DownloadClientConfig {
            id: KIND.to_string(),
            kind: ClientKind::Transmission,
            url: Some(BASE.to_string()),
            user: Some("fxuser".to_string()),
            secret: Some("fxpass".to_string()),
        };
        let t = bound(&config, Outbound::with_transport(allow(), guarded.clone())).unwrap();
        let all = t.downloads().await.unwrap();
        assert_eq!(all.len(), 4);
        // Once known, the session id goes with the next pass's call at once.
        t.downloads().await.unwrap();
        let sent = guarded.sent.lock().unwrap().clone();
        assert_eq!(sent.len(), 3, "a 409, the call again, then one call");
        let with_session = |r: &OutRequest| {
            r.headers
                .iter()
                .any(|(n, v)| n == SESSION_HEADER && v == SESSION)
        };
        assert!(!with_session(&sent[0]) && with_session(&sent[1]) && with_session(&sent[2]));
        assert!(
            sent[1]
                .headers
                .iter()
                .any(|(n, v)| n == "Authorization" && v == "Basic Znh1c2VyOmZ4cGFzcw==")
        );
        let body: serde_json::Value = match &sent[1].body {
            Body::Json(text) => serde_json::from_str(text).unwrap(),
            other => panic!("{other:?}"),
        };
        assert_eq!(body["method"], TORRENT_GET);
        assert!(body["arguments"]["fields"].as_array().unwrap().len() > 10);

        let iso = &all[0];
        assert_eq!(iso.name, "debian-13.2.0-amd64-netinst.iso");
        assert_eq!(iso.id, "1218a374ecbefee1ce843ae15c9f6b06c4e1cdf5");
        assert_eq!(iso.download_id, "1218A374ECBEFEE1CE843AE15C9F6B06C4E1CDF5");
        assert_eq!(
            (iso.status, iso.state.as_str()),
            (DownloadStatus::Paused, "stopped")
        );
        assert_eq!(
            (iso.size_bytes, iso.downloaded_bytes),
            (790_626_304, Some(0))
        );
        assert_eq!(
            (iso.eta, iso.ratio, iso.category.as_deref()),
            (None, Some(0.0), None)
        );
        assert_eq!(iso.tracker.as_deref(), Some("tracker.invalid"));
        assert_eq!(iso.save_path.as_deref(), Some("/downloads/complete"));
        assert_eq!(iso.content_path, None, "not finished");
        assert!(iso.added_at.is_some() && iso.completed_at.is_none());
        let film = &all[1];
        assert_eq!(film.category.as_deref(), Some("radarr"), "the first label");
        // A magnet whose metadata never came: no size, no ratio yet.
        let magnet = &all[2];
        assert_eq!((magnet.size_bytes, magnet.ratio), (0, None));
        assert_eq!(magnet.status, DownloadStatus::Paused);
        let seeding = &all[3];
        assert_eq!(
            (seeding.status, seeding.state.as_str(), seeding.progress),
            (DownloadStatus::Seeding, "seed", 1.0)
        );
        assert_eq!(seeding.category.as_deref(), Some("sonarr"));
        assert!(seeding.completed_at.is_some());
        assert_eq!(seeding.downloaded_bytes, Some(3_145_728));
        assert_eq!(seeding.protocol, Protocol::Torrent);
    }

    #[tokio::test]
    async fn a_refused_sign_in_and_an_unsuccessful_answer_are_errors() {
        let recorded = Recorded::new();
        recorded.answer(Method::Post, RPC_PATH, 401, "<h1>401: Unauthorized</h1>");
        let err = client(recorded.clone(), true)
            .downloads()
            .await
            .unwrap_err();
        assert!(matches!(err, EngineError::Login { .. }), "{err}");
        assert!(err.to_string().contains("user name or password"), "{err}");
        let recorded = Recorded::new();
        recorded.answer(
            Method::Post,
            RPC_PATH,
            200,
            r#"{"result": "invalid or corrupt torrent file"}"#,
        );
        let err = client(recorded, false).downloads().await.unwrap_err();
        assert!(matches!(err, EngineError::Decode { .. }), "{err}");
        // A 409 without the header is no session to retry with.
        let recorded = Recorded::new();
        recorded.answer(Method::Post, RPC_PATH, 409, "");
        let err = client(recorded.clone(), false)
            .downloads()
            .await
            .unwrap_err();
        assert!(matches!(err, EngineError::Login { .. }), "{err}");
        assert_eq!(recorded.methods_seen().len(), 1);
    }

    #[tokio::test]
    async fn without_a_user_no_credentials_are_sent() {
        let recorded = Recorded::new();
        recorded.answer(
            Method::Post,
            RPC_PATH,
            200,
            r#"{"arguments": {"torrents": []}, "result": "success"}"#,
        );
        assert!(
            client(recorded.clone(), false)
                .downloads()
                .await
                .unwrap()
                .is_empty()
        );
        let sent = recorded.calls_sent();
        assert!(sent[0].headers.iter().all(|(n, _)| n != "Authorization"));
    }

    #[test]
    fn every_status_number_has_a_status() {
        for (status, done, stalled, error, expected) in [
            (0, 0.3, false, 0, DownloadStatus::Paused),
            (0, 1.0, false, 0, DownloadStatus::Completed),
            (1, 0.3, false, 0, DownloadStatus::Checking),
            (2, 0.3, false, 0, DownloadStatus::Checking),
            (3, 0.0, false, 0, DownloadStatus::Queued),
            (4, 0.3, false, 0, DownloadStatus::Downloading),
            (4, 0.3, true, 0, DownloadStatus::Stalled),
            (4, 0.3, false, 2, DownloadStatus::Downloading),
            (5, 1.0, false, 0, DownloadStatus::Queued),
            (6, 1.0, false, 0, DownloadStatus::Seeding),
            (6, 1.0, false, 3, DownloadStatus::Failed),
        ] {
            assert_eq!(
                status_of(status, done, stalled, error),
                expected,
                "{status} {done} {stalled} {error}"
            );
        }
        assert_eq!(state_word(9), "unknown");
    }

    /// The RPC accepts listing calls and refuses changes.
    #[test]
    fn the_rpc_refuses_unlisted_calls() {
        let a = allow();
        let rpc = format!("{BASE}{RPC_PATH}");
        let body =
            |method: &str| Body::Json(json!({"method": method, "arguments": {}}).to_string());
        assert!(
            a.check_call(Method::Post, &rpc, &body("torrent-get"))
                .is_ok()
        );
        for method in [
            "torrent-remove",
            "torrent-add",
            "torrent-set",
            "torrent-start",
            "torrent-stop",
            "torrent-set-location",
            "session-set",
            "session-close",
            "torrent_get",
            "blocklist-update",
        ] {
            assert!(
                matches!(
                    a.check_call(Method::Post, &rpc, &body(method)),
                    Err(OutboundError::NotListed { .. })
                ),
                "{method}"
            );
        }
        // JSON-RPC 2.0's names are another form, refused as well; so is a batch.
        let batch =
            Body::Json(r#"[{"method": "torrent-get"}, {"method": "torrent-remove"}]"#.to_string());
        assert!(a.check_call(Method::Post, &rpc, &batch).is_err());
        // Transmission keeps the first of a member written twice: such a body is refused,
        // whichever comes first.
        for text in [
            r#"{"method": "torrent-remove", "method": "torrent-get", "arguments": {"ids": [1]}}"#,
            r#"{"method": "torrent-get", "method": "torrent-get", "arguments": {}}"#,
        ] {
            assert!(
                a.check_call(Method::Post, &rpc, &Body::Json(text.to_string()))
                    .is_err(),
                "{text}"
            );
        }
        assert!(
            a.check_call(Method::Post, &format!("{rpc}/x"), &body("torrent-get"))
                .is_err()
        );
        // Transmission 3.00 runs a GET's query string as a call.
        for url in [
            rpc.clone(),
            format!("{rpc}?method=torrent-remove&ids=1&delete-local-data=true"),
            format!("{rpc}?method=torrent-get"),
            format!("{BASE}/transmission/web/"),
        ] {
            assert!(
                matches!(
                    a.check(Method::Get, &url),
                    Err(OutboundError::NotListed { .. })
                ),
                "{url}"
            );
        }
        // Each act in its one form: a web address or a magnet with its labels, the labels or the
        // removal of one torrent named by a text.
        let act = |method: &str, arguments: Value| {
            Body::Json(json!({"method": method, "arguments": arguments}).to_string())
        };
        a.switch(KIND)
            .unwrap()
            .set_actions(["grab", "remove-download"]);
        for (method, arguments) in [
            (
                TORRENT_ADD,
                json!({"filename": "https://a.example/1", "labels": ["singularr"]}),
            ),
            (
                TORRENT_ADD,
                json!({"filename": "magnet:?xt=urn:btih:AB", "labels": ["singularr"]}),
            ),
            (TORRENT_ADD, json!({"metainfo": "ZDg=", "labels": ["x"]})),
            (TORRENT_SET, json!({"ids": [HASH], "labels": ["movies"]})),
            (
                TORRENT_REMOVE,
                json!({"ids": [HASH], "delete-local-data": true}),
            ),
        ] {
            let body = act(method, arguments);
            assert!(
                a.check_call(Method::Post, &rpc, &body).is_ok(),
                "{method} {body:?}"
            );
        }
        for (method, arguments) in [
            (
                TORRENT_ADD,
                json!({"filename": "/etc/passwd", "labels": ["singularr"]}),
            ),
            (
                TORRENT_ADD,
                json!({"filename": "https://a.example/1", "labels": ["x"], "download-dir": "/"}),
            ),
            // No torrent: it does not begin as one.
            (
                TORRENT_ADD,
                json!({"metainfo": "L2V0Yw==", "labels": ["x"]}),
            ),
            (
                TORRENT_ADD,
                json!({"metainfo": "ZDg=", "labels": ["x"], "download-dir": "/"}),
            ),
            (
                TORRENT_SET,
                json!({"ids": [HASH, HASH], "labels": ["movies"]}),
            ),
            (TORRENT_SET, json!({"ids": [], "labels": ["movies"]})),
            (
                TORRENT_SET,
                json!({"ids": [HASH], "labels": ["movies"], "location": "/"}),
            ),
            (TORRENT_REMOVE, json!({"delete-local-data": true})),
            (
                TORRENT_REMOVE,
                json!({"ids": [], "delete-local-data": true}),
            ),
            (TORRENT_REMOVE, json!({"ids": [HASH]})),
            (
                TORRENT_REMOVE,
                json!({"ids": "recently-active", "delete-local-data": true}),
            ),
        ] {
            let body = act(method, arguments);
            assert!(
                a.check_call(Method::Post, &rpc, &body).is_err(),
                "{method} {body:?}"
            );
        }
        let ids: Vec<&str> = ACTIONS.iter().map(|a| a.id).collect();
        assert_eq!(ids, ["grab", "remove-download"]);
    }
}
