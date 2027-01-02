//! The host keeps the configured credentials and transport for Deluge.

use crate::core::config::DownloadClientConfig;
use crate::core::outbound::Class;
use crate::core::outbound::{Body, OutRequest, OutResponse, Outbound, SendCheck, expect_ok};
use crate::engines::clients::own_words;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
pub use singularr_connector_downloads::deluge::*;
use singularr_sdk::kinds::EngineError;
use std::time::Duration;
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

    /// One call of this class with its session, admitted before the session is added.
    fn call(
        &self,
        class: Class,
        method: &str,
        params: Value,
        cookie: Option<&str>,
    ) -> Result<OutRequest, EngineError> {
        let body = json!({"method": method, "params": params, "id": 1});
        let mut req = OutRequest::post(self.url(), Body::Json(body.to_string()))
            .header("Accept", "application/json");
        self.out
            .admit_integration(&req, &self.id, &self.base, Some(class))?;
        if let Some(cookie) = cookie {
            req = req.header("Cookie", cookie);
        }
        Ok(req)
    }

    async fn rpc(
        &self,
        method: &str,
        params: Value,
        cookie: Option<&str>,
    ) -> Result<(OutResponse, Answer), EngineError> {
        let req = self.call(Class::Read, method, params, cookie)?;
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

    async fn act(
        &self,
        action: &'static str,
        method: &str,
        params: Value,
        limit: Option<Duration>,
        check: &dyn SendCheck,
    ) -> Result<Result<Value, String>, EngineError> {
        let cookie = self.session.lock().await.clone();
        let mut req = self.call(Class::Act(action), method, params, cookie.as_deref())?;
        if let Some(limit) = limit {
            req = req.timeout(limit);
        }
        let res = self.out.send_checked(req, check).await?;
        expect_ok(&self.url(), &res)?;
        let answer: Answer = res.json().map_err(|e| self.decode_error(e.to_string()))?;
        Ok(match answer.error {
            // The session ended since the read before this act: nothing was done.
            Some(e) if e.code == NOT_AUTHENTICATED => {
                *self.session.lock().await = None;
                return Err(EngineError::NotSent {
                    engine: self.id.clone(),
                    message: "its session ended".to_string(),
                });
            }
            Some(e) => Err(e.message),
            None => Ok(answer.result.unwrap_or(Value::Null)),
        })
    }

    fn words(&self, said: &str, link: &str) -> String {
        own_words(said, &[&self.password, link])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::outbound::Method;
    use singularr_sdk::kinds::{AddRelease, Added, AddedLookup, DownloadClient, DownloadStatus};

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
        assert_eq!(film.content_path, None, "not finished");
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

    fn said(result: Value) -> String {
        json!({"result": result, "error": null, "id": 1}).to_string()
    }

    fn failed(message: &str, code: i64) -> String {
        json!({"result": null, "error": {"message": message, "code": code}, "id": 1}).to_string()
    }

    /// Deluge as a grab finds it: signed in to, its torrents, its labels, and the answer to an
    /// add.
    fn taking(labels: &str, added: &str) -> (Arc<Recorded>, Deluge) {
        let recorded = Recorded::new();
        login(&recorded);
        let ok = said(Value::Null);
        let torrents = fixture("update_ui.json");
        for (method, answer) in [
            (UPDATE_UI, torrents.as_str()),
            (GET_LABELS, labels),
            (ADD_URL, added),
            (ADD_MAGNET, added),
            (ADD_FILE, added),
            (ADD_LABEL, ok.as_str()),
            (SET_LABEL, ok.as_str()),
            (REMOVE_TORRENT, said(json!(true)).as_str()),
        ] {
            recorded.answer_body(Method::Post, JSON_PATH, method, 200, answer);
        }
        let allow = allow();
        allow
            .switch(KIND)
            .unwrap()
            .set_actions(["grab", "remove-download"]);
        let config = DownloadClientConfig {
            id: KIND.to_string(),
            kind: ClientKind::Deluge,
            url: Some(BASE.to_string()),
            user: None,
            secret: Some("deluge".to_string()),
        };
        let d = bound(&config, Outbound::with_transport(allow, recorded.clone())).unwrap();
        (recorded, d)
    }

    /// The method and the parameters of each call after the sign-in and the listing.
    fn acts(recorded: &Recorded) -> Vec<(String, Value)> {
        bodies(recorded)
            .into_iter()
            .skip(2)
            .map(|b| {
                (
                    b["method"].as_str().unwrap().to_string(),
                    b["params"].clone(),
                )
            })
            .collect()
    }

    /// A release goes in with no option of its own, then under its category's label: made first
    /// when Deluge has none of that name, in lower case.
    #[tokio::test]
    async fn a_release_is_added_and_filed_under_its_label() {
        let link = "https://indexer.example/dl/7?key=L1NK";
        let (recorded, d) = taking(&said(json!(["tv"])), &said(json!(HASH)));
        let taken = Added::Taken {
            id: Some(HASH.to_string()),
        };
        let got = d.add(&release(link, Some("Movies")), &Go).await;
        assert_eq!(got.unwrap(), taken);
        let call = |method: &str, params: Value| (method.to_string(), params);
        assert_eq!(
            acts(&recorded),
            [
                call(GET_LABELS, json!([])),
                call(ADD_LABEL, json!(["movies"])),
                call(ADD_URL, json!([link, {}])),
                call(SET_LABEL, json!([HASH, "movies"])),
            ]
        );
        // A magnet has a method of its own. Without a category no label is asked for.
        let magnet = "magnet:?xt=urn:btih:2222222222222222222222222222222222222222";
        let (recorded, d) = taking(&said(json!([])), &said(json!(HASH)));
        assert_eq!(d.add(&release(magnet, None), &Go).await.unwrap(), taken);
        assert_eq!(acts(&recorded), [call(ADD_MAGNET, json!([magnet, {}]))]);
        // A torrent file too: it goes in base64, and its link is not sent.
        let (recorded, d) = taking(&said(json!([])), &said(json!(HASH)));
        let with_file = AddRelease {
            file: Some(b"d4:infodee".to_vec()),
            ..release(link, None)
        };
        assert_eq!(d.add(&with_file, &Go).await.unwrap(), taken);
        let file = json!([format!("{MARK}.torrent"), "ZDQ6aW5mb2RlZQ==", {}]);
        assert_eq!(acts(&recorded), [call(ADD_FILE, file)]);
        // The answer's id finds it again, and so does the hash its release names.
        let lookup = |id: Option<&str>, hash: Option<&str>| AddedLookup {
            id: id.map(str::to_string),
            hash: hash.map(str::to_string),
            mark: Some(MARK.to_string()),
            ..AddedLookup::default()
        };
        let film = "CCF371C1D9835F9889212FDF033D29E605D91C22";
        let found = d
            .added(&[
                lookup(Some(film), None),
                lookup(None, Some(film)),
                lookup(None, None),
            ])
            .await
            .unwrap();
        let ids: Vec<Option<&str>> = found
            .iter()
            .map(|f| f.as_ref().map(|d| d.download_id.as_str()))
            .collect();
        assert_eq!(ids, [Some(film), Some(film), None]);
    }

    /// A category it cannot file the torrent under is a no before anything is added, and so is a
    /// torrent it holds already. Its own errors are told apart, without the link.
    #[tokio::test]
    async fn what_deluge_does_not_take_is_said_before_or_in_its_words() {
        let link = "https://indexer.example/dl/7?key=L1NK";
        let ok = said(json!(HASH));
        let (recorded, d) = taking(&failed("Unknown method", 2), &ok);
        let got = d.add(&release(link, Some("movies")), &Go).await.unwrap();
        assert!(matches!(got, Added::Refused(why) if why.contains("Label plugin")));
        assert_eq!(acts(&recorded).len(), 1, "the labels alone were read");
        let (recorded, d) = taking(&said(json!([])), &ok);
        let got = d.add(&release(link, Some("My films")), &Go).await.unwrap();
        assert!(matches!(got, Added::Refused(_)));
        assert!(recorded.calls_sent().is_empty());
        let held = AddRelease {
            info_hash: Some("CCF371C1D9835F9889212FDF033D29E605D91C22".to_string()),
            ..release(link, None)
        };
        let (recorded, d) = taking(&said(json!([])), &ok);
        assert_eq!(d.add(&held, &Go).await.unwrap(), Added::Already);
        assert!(acts(&recorded).is_empty());
        let wrapped = |text: &str| {
            failed(
                &format!(
                    "Failure: [Failure instance: <class 'deluge.error.AddTorrentError'>: {text}.\nTraceback x"
                ),
                4,
            )
        };
        for (answer, expected) in [
            (
                wrapped(&format!("Torrent already in session ({HASH})")),
                Added::Already,
            ),
            (
                wrapped("404 Not Found"),
                Added::Refused("404 Not Found".to_string()),
            ),
            (
                wrapped(&format!("Could not fetch {link}")),
                Added::Refused("Could not fetch".to_string()),
            ),
            (said(Value::Null), Added::Refused("Not added".to_string())),
            (said(json!(7)), Added::Unclear),
        ] {
            let (_, d) = taking(&said(json!([])), &answer);
            let got = d.add(&release(link, None), &Go).await.unwrap();
            assert_eq!(got, expected, "{answer}");
        }
    }

    /// One torrent goes, by its whole hash, its files with it. One it does not hold is a no.
    #[tokio::test]
    async fn a_download_is_removed_by_its_whole_hash() {
        let (recorded, d) = taking(&said(json!([])), &said(Value::Null));
        for id in ["", "all", &HASH[1..]] {
            assert!(d.remove(id, &Go).await.unwrap_err().act_settled_no());
        }
        assert!(recorded.calls_sent().is_empty());
        d.remove(HASH, &Go).await.unwrap();
        assert_eq!(
            acts(&recorded),
            [(REMOVE_TORRENT.to_string(), json!([HASH, true]))]
        );
        let gone = failed(
            "Failure: [Failure instance: Traceback: <class 'deluge.error.InvalidTorrentError'>: torrent_id 2 not in session.",
            4,
        );
        recorded.answer_body(Method::Post, JSON_PATH, REMOVE_TORRENT, 200, &gone);
        assert!(d.remove(HASH, &Go).await.unwrap_err().act_settled_no());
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
        // Each act in its one form: a web address or a magnet without options, one label, one
        // torrent under one label, one torrent out with its files.
        let act = |method: &str, params: Value| {
            Body::Json(json!({"method": method, "params": params, "id": 1}).to_string())
        };
        a.switch(KIND)
            .unwrap()
            .set_actions(["grab", "remove-download"]);
        for (method, params) in [
            (ADD_URL, json!(["https://a.example/1", {}])),
            (ADD_MAGNET, json!(["magnet:?xt=urn:btih:AB", {}])),
            (ADD_LABEL, json!(["movies"])),
            (SET_LABEL, json!([HASH, "movies"])),
            (REMOVE_TORRENT, json!([HASH, true])),
            (GET_LABELS, json!([])),
        ] {
            let body = act(method, params);
            assert!(a.check_call(Method::Post, &url, &body).is_ok(), "{body:?}");
        }
        for (method, params) in [
            (ADD_URL, json!(["file:///etc/passwd", {}])),
            (
                ADD_URL,
                json!(["https://a.example/1", {"download_location": "/"}]),
            ),
            (ADD_URL, json!(["magnet:?xt=urn:btih:AB", {}])),
            (ADD_MAGNET, json!(["magnet:?xt=urn:btih:AB"])),
            (ADD_LABEL, json!(["movies", "tv"])),
            (REMOVE_TORRENT, json!([HASH])),
            (REMOVE_TORRENT, json!([[HASH, HASH], true])),
            (GET_LABELS, json!(["x"])),
            ("core.remove_torrents", json!([[HASH], true])),
            ("label.remove", json!(["movies"])),
        ] {
            let body = act(method, params);
            assert!(a.check_call(Method::Post, &url, &body).is_err(), "{body:?}");
        }
        let ids: Vec<&str> = ACTIONS.iter().map(|a| a.id).collect();
        assert_eq!(ids, ["grab", "remove-download"]);
    }
}
