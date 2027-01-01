//! The host keeps the configured credentials and transport for NZBGet.

use crate::core::config::DownloadClientConfig;
use crate::core::outbound::Class;
use crate::core::outbound::{
    Body, OutRequest, OutResponse, Outbound, SendCheck, basic_auth, expect_ok,
};
use crate::engines::clients::own_words;
use async_trait::async_trait;
use serde_json::{Value, json};
pub use singularr_connector_downloads::nzbget::*;
use singularr_sdk::kinds::EngineError;

pub(super) struct Configured {
    id: String,
    base: String,
    user: Option<String>,
    pass: Option<String>,
    out: Outbound,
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
        })
    }

    fn url(&self) -> String {
        format!("{}{RPC_PATH}", self.base)
    }

    /// One call of this class with its sign-in, admitted before the sign-in is added.
    fn call(&self, class: Class, method: &str, params: Value) -> Result<OutRequest, EngineError> {
        let body = json!({"method": method, "params": params, "id": 1});
        let mut req = OutRequest::post(self.url(), Body::Json(body.to_string()));
        self.out
            .admit_integration(&req, &self.id, &self.base, Some(class))?;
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

    fn answer(&self, res: &OutResponse) -> Result<Value, EngineError> {
        if res.status == 401 || res.status == 403 {
            return Err(EngineError::Login {
                engine: self.id.clone(),
                message: "the user name or password is wrong".to_string(),
            });
        }
        expect_ok(&self.url(), res)?;
        Ok(res.json()?)
    }
}

#[async_trait]
impl Endpoint for Configured {
    async fn request(&self, method: &str, params: Value) -> Result<Value, EngineError> {
        let req = self.call(Class::Read, method, params)?;
        self.answer(&self.out.send(req).await?)
    }

    async fn act(
        &self,
        action: &'static str,
        method: &str,
        params: Value,
        check: &dyn SendCheck,
    ) -> Result<Value, EngineError> {
        let req = self.call(Class::Act(action), method, params)?;
        self.answer(&self.out.send_checked(req, check).await?)
    }

    fn words(&self, said: &str, link: &str) -> String {
        own_words(said, &[self.pass.as_deref().unwrap_or_default(), link])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::outbound::Method;
    use chrono::{DateTime, Utc};
    use singularr_sdk::kinds::{
        AddRelease, Added, AddedLookup, ClientDownload, DownloadClient, DownloadStatus, Protocol,
    };

    fn bound(config: &DownloadClientConfig, out: Outbound) -> Option<Nzbget> {
        Some(Nzbget::new(
            config.id.clone(),
            Arc::new(Configured::new(config, out)?),
        ))
    }

    use crate::core::config::ClientKind;
    use crate::core::outbound::recorded::Recorded;
    use crate::core::outbound::{Allowlist, OutboundError};
    use std::sync::Arc;

    const BASE: &str = "http://192.0.2.67:6789";

    fn fixture(name: &str) -> String {
        let path = format!(
            "{}/tests/fixtures/nzbget/{name}",
            env!("CARGO_MANIFEST_DIR")
        );
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
    }

    fn allow() -> Allowlist {
        let mut allow = Allowlist::default();
        allow.allow_integration(KIND, BASE, calls()).unwrap();
        allow
    }

    fn client(recorded: Arc<Recorded>) -> Nzbget {
        let config = DownloadClientConfig {
            id: KIND.to_string(),
            kind: ClientKind::Nzbget,
            url: Some(BASE.to_string()),
            user: Some("fxuser".to_string()),
            secret: Some("fxpass".to_string()),
        };
        let mut client = bound(&config, Outbound::with_transport(allow(), recorded)).unwrap();
        client.now = captured;
        client
    }

    /// An hour after the fixtures were captured.
    fn captured() -> DateTime<Utc> {
        DateTime::from_timestamp(1_795_584_274, 0).unwrap()
    }

    fn recorded() -> Arc<Recorded> {
        let recorded = Recorded::new();
        for (method, file) in [
            ("listgroups", "listgroups.json"),
            ("history", "history.json"),
            ("status", "status.json"),
        ] {
            recorded.answer_body(
                Method::Post,
                RPC_PATH,
                &format!("\"{method}\""),
                200,
                &fixture(file),
            );
        }
        recorded
    }

    #[tokio::test]
    async fn status_provides_destinations_free_bytes_without_reading_configuration() {
        let records = recorded();
        let result = client(records.clone()).download_folder().await.unwrap();
        assert_eq!(result.path, None);
        assert_eq!(result.available_bytes, Some((7_u64 << 32) + 1_937_899_520));
        assert_eq!(records.seen.lock().unwrap().len(), 1);
        assert_eq!(
            nzb_free_bytes(&json!({"FreeDiskSpaceHi":0,"FreeDiskSpaceLo":-1})),
            Some(u64::from(u32::MAX))
        );
        assert_eq!(
            nzb_free_bytes(&json!({"FreeDiskSpaceHi":-1,"FreeDiskSpaceLo":-1})),
            None
        );
    }

    #[tokio::test]
    async fn it_lists_the_queue_then_the_history() {
        let recorded = recorded();
        let all = client(recorded.clone()).downloads().await.unwrap();
        let names: Vec<(&str, DownloadStatus, &str)> = all
            .iter()
            .map(|d| (d.name.as_str(), d.status, d.state.as_str()))
            .collect();
        assert_eq!(
            names,
            vec![
                (
                    "Tears.of.Steel.S01E01.1080p.WEB-DL.x264-FX",
                    DownloadStatus::Paused,
                    "PAUSED"
                ),
                (
                    "Sintel.2010.1080p.BluRay.x264-FX",
                    DownloadStatus::Paused,
                    "PAUSED"
                ),
                (
                    "Tears.of.Steel.S01E03.1080p.WEB-DL.x264-FX",
                    DownloadStatus::Downloading,
                    "DOWNLOADING"
                ),
                (
                    "Tears.of.Steel.S01E03.1080p.WEB-DL.x264-FX",
                    DownloadStatus::Failed,
                    "DELETED/COPY"
                ),
                (
                    "Sintel.2010.720p.BluRay.x264-FX",
                    DownloadStatus::Completed,
                    "SUCCESS/HEALTH"
                ),
                (
                    "Tears.of.Steel.S01E02.1080p.WEB-DL.x264-FX",
                    DownloadStatus::Completed,
                    "SUCCESS/HEALTH"
                ),
                (
                    "Cosmos.Laundromat.2015.720p.WEB-DL.x264-FX",
                    DownloadStatus::Failed,
                    "FAILURE/HEALTH"
                ),
            ]
        );
        // A manager's job is named by its drone parameter; a job added by hand by its NZBID.
        let show = &all[0];
        assert_eq!(
            (show.id.as_str(), show.download_id.as_str()),
            ("5", "3D5C0A8BE2F14C6E9B7A0D4F61E2C8A1")
        );
        assert_eq!(show.category.as_deref(), Some("Series"));
        assert_eq!(show.protocol, Protocol::Usenet);
        let film = &all[1];
        assert_eq!((film.id.as_str(), film.download_id.as_str()), ("6", "6"));
        let moving = &all[2];
        assert_eq!(moving.size_bytes, 6_291_456);
        assert_eq!(moving.downloaded_bytes, Some(6_000_000));
        assert!(
            moving.progress > 0.95 && moving.progress < 0.96,
            "{}",
            moving.progress
        );
        assert_eq!(
            moving.speed,
            Some(242_318),
            "NZBGet's rate, for its one download"
        );
        assert_eq!(moving.eta, Some(1));
        let done = &all[4];
        assert_eq!((done.progress, done.size_bytes), (1.0, 2_621_440));
        assert!(done.completed_at.is_some());
        assert_eq!(
            done.save_path.as_deref(),
            Some("/downloads/completed/Movies/Sintel.2010.720p.BluRay.x264-FX")
        );
        assert_eq!(
            done.content_path, done.save_path,
            "a finished job's own folder"
        );
        // A failed job is past its download too; what arrived of it is its downloaded bytes.
        let failed = &all[6];
        assert_eq!(failed.download_id, "C0FFEE11D2E34A5B9C8D7E6F5A4B3C21");
        assert_eq!((failed.progress, failed.downloaded_bytes), (1.0, Some(97)));
        // Three POSTs with basic authentication, one per method.
        let sent = recorded.calls_sent();
        assert_eq!(sent.len(), 3);
        for call in &sent {
            assert_eq!(call.method, Method::Post);
            assert!(
                call.headers
                    .iter()
                    .any(|(n, v)| n == "Authorization" && v == "Basic Znh1c2VyOmZ4cGFzcw==")
            );
        }
    }

    /// A job still fetching its NZB from a link is left out: its name is the link, key and all.
    /// The history is read over its window. The edge is the window's start, or the oldest job
    /// kept.
    #[test]
    fn a_fetching_job_is_left_out_and_the_history_has_an_edge() {
        let mut groups: Value = serde_json::from_str(&fixture("listgroups.json")).unwrap();
        groups["result"][0]["Kind"] = json!("URL");
        groups["result"][0]["Status"] = json!("FETCHING");
        groups["result"][0]["NZBName"] = json!("https://indexer.example/api?t=get&id=7&apikey=K3Y");
        let history: Value = serde_json::from_str(&fixture("history.json")).unwrap();
        let status: Value = serde_json::from_str(&fixture("status.json")).unwrap();
        let listing = jobs(
            &groups["result"],
            &history["result"],
            &status["result"],
            captured(),
        );
        assert_eq!(listing.downloads.len(), 6);
        assert!(listing.downloads.iter().all(|d| !d.name.contains("K3Y")));
        let start = captured() - chrono::TimeDelta::days(7);
        assert_eq!(listing.finished_since, Some(start));
        // Eight days on, the history's jobs are past the window.
        let later = captured() + chrono::TimeDelta::days(8);
        let listing = jobs(
            &groups["result"],
            &history["result"],
            &status["result"],
            later,
        );
        assert_eq!(listing.downloads.len(), 2);
    }

    struct Go;
    #[async_trait]
    impl SendCheck for Go {
        async fn allows(&self) -> bool {
            true
        }
    }

    const MARK: &str = "singularr-0123456789abcdef";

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
    fn acting(recorded: Arc<Recorded>) -> Nzbget {
        let allow = allow();
        allow.switch(KIND).unwrap().set_actions(["grab"]);
        let config = DownloadClientConfig {
            id: KIND.to_string(),
            kind: ClientKind::Nzbget,
            url: Some(BASE.to_string()),
            user: Some("fxuser".to_string()),
            secret: Some("fxpass".to_string()),
        };
        let mut client = bound(&config, Outbound::with_transport(allow, recorded)).unwrap();
        client.now = captured;
        client
    }

    /// A release goes in with its category and the grab's mark as its `drone` parameter: the
    /// mark names the job from then on, whatever number NZBGet gave it.
    #[tokio::test]
    async fn a_release_is_added_and_its_job_found_by_its_mark() {
        let link = "https://indexer.example/api?t=get&id=7&apikey=L1NK";
        let answer = |body: Value| {
            let recorded = recorded();
            recorded.answer_body(Method::Post, RPC_PATH, "\"append\"", 200, &body.to_string());
            recorded
        };
        let r = answer(json!({"version": "1.1", "id": 1, "result": 12}));
        let quoted = AddRelease {
            name: "Some \"Release\" 2020\\1080p".to_string(),
            ..release(link, Some("movies"))
        };
        assert_eq!(
            acting(r.clone()).add(&quoted, &Go).await.unwrap(),
            Added::Taken {
                id: Some(MARK.to_string())
            }
        );
        let sent = bodies(&r);
        assert_eq!(sent.len(), 1);
        assert_eq!(
            sent[0],
            json!({"id": 1, "method": "append", "params": [
                "Some  Release  2020 1080p.nzb", link, "movies", 0, false, false, "", 0,
                "force", "drone", MARK]})
        );
        // An NZB goes in the link's place, in base64.
        let r = answer(json!({"result": 12}));
        let with_file = AddRelease {
            file: Some(b"<?xml?><nzb/>".to_vec()),
            ..release(link, Some("movies"))
        };
        acting(r.clone()).add(&with_file, &Go).await.unwrap();
        assert_eq!(bodies(&r)[0]["params"][1], "PD94bWw/PjxuemIvPg==");
        assert!(!bodies(&r)[0].to_string().contains("L1NK"));
        for (body, expected) in [
            (
                json!({"result": 0}),
                Added::Refused("Not added".to_string()),
            ),
            (json!({"result": true}), Added::Unclear),
            (
                json!({"error": {"code": 2, "message": "Invalid parameter"}}),
                Added::Refused("Invalid parameter".to_string()),
            ),
            (
                json!({"error": {"code": 2, "message": format!("Bad {link}")}}),
                Added::Refused("Bad".to_string()),
            ),
        ] {
            let got = acting(answer(body.clone()))
                .add(&release(link, None), &Go)
                .await;
            assert_eq!(got.unwrap(), expected, "{body}");
        }
        // A magnet is no job of its, and nothing is sent for one.
        let r = recorded();
        let err = acting(r.clone())
            .add(&release("magnet:?xt=urn:btih:AB", None), &Go)
            .await
            .unwrap_err();
        assert!(err.act_settled_no() && r.calls_sent().is_empty(), "{err}");
        // The job is there while NZBGet still fetches its link, and in the history after.
        let job = |id: i64, kind: &str, status: &str, mark: &str| {
            json!({"NZBID": id, "NZBName": "x", "Name": "x", "Kind": kind, "Status": status,
                "Parameters": [{"Name": "drone", "Value": mark}]})
        };
        let other = "singularr-ffffffffffffffff";
        for (list, status) in [("listgroups", "FETCHING"), ("history", "FAILURE/FETCH")] {
            let r = Recorded::new();
            for method in ["listgroups", "history"] {
                let jobs = if method == list {
                    json!([
                        job(11, "NZB", "QUEUED", other),
                        job(12, "URL", status, MARK)
                    ])
                } else {
                    json!([])
                };
                r.answer_body(
                    Method::Post,
                    RPC_PATH,
                    &format!("\"{method}\""),
                    200,
                    &json!({"result": jobs}).to_string(),
                );
            }
            let by = |mark: &str| AddedLookup {
                mark: Some(mark.to_string()),
                ..AddedLookup::default()
            };
            let found = acting(r)
                .added(&[by(MARK), by("singularr-1111111111111111")])
                .await
                .unwrap();
            let first = found[0].as_ref().unwrap();
            assert_eq!(first.download_id, MARK.to_ascii_uppercase());
            assert_eq!(first.state, status);
            assert_eq!(found[1], None);
        }
    }

    #[tokio::test]
    async fn a_refused_sign_in_and_an_error_answer_are_errors() {
        let recorded = Recorded::new();
        recorded.answer(Method::Post, RPC_PATH, 401, "");
        let err = client(recorded).downloads().await.unwrap_err();
        assert!(matches!(err, EngineError::Login { .. }), "{err}");
        let recorded = Recorded::new();
        recorded.answer(
            Method::Post,
            RPC_PATH,
            200,
            r#"{"version": "1.1", "id": 1, "error": {"name": "JSONRPCError", "code": 1, "message": "Access denied"}}"#,
        );
        let err = client(recorded).downloads().await.unwrap_err();
        assert!(err.to_string().contains("Access denied"), "{err}");
    }

    #[test]
    fn every_word_has_a_status() {
        for (word, status) in [
            ("QUEUED", DownloadStatus::Queued),
            ("FETCHING", DownloadStatus::Queued),
            ("PAUSED", DownloadStatus::Paused),
            ("DOWNLOADING", DownloadStatus::Downloading),
            ("LOADING_PARS", DownloadStatus::Checking),
            ("VERIFYING_SOURCES", DownloadStatus::Checking),
            ("REPAIRING", DownloadStatus::Checking),
            ("VERIFYING_REPAIRED", DownloadStatus::Checking),
            ("PP_QUEUED", DownloadStatus::Unpacking),
            ("RENAMING", DownloadStatus::Unpacking),
            ("UNPACKING", DownloadStatus::Unpacking),
            ("MOVING", DownloadStatus::Unpacking),
            ("EXECUTING_SCRIPT", DownloadStatus::Unpacking),
            ("POST_UNPACK_RENAMING", DownloadStatus::Unpacking),
            ("PP_FINISHED", DownloadStatus::Unpacking),
        ] {
            assert_eq!(queue_status(word), status, "{word}");
        }
        for (word, status) in [
            ("SUCCESS/ALL", DownloadStatus::Completed),
            ("SUCCESS/HEALTH", DownloadStatus::Completed),
            ("WARNING/SCRIPT", DownloadStatus::Completed),
            ("FAILURE/PAR", DownloadStatus::Failed),
            ("FAILURE/HEALTH", DownloadStatus::Failed),
            ("DELETED/DUPE", DownloadStatus::Failed),
            ("DELETED/COPY", DownloadStatus::Failed),
        ] {
            assert_eq!(history_status(word), status, "{word}");
        }
        // A job deleted by hand, and anything but an NZB, is left out.
        let manual = json!({"NZBID": 9, "Name": "x", "Status": "DELETED/MANUAL", "Kind": "NZB"});
        assert!(history_job(&manual).is_none());
        let url = json!({"NZBID": 9, "Name": "x", "Status": "FAILURE/FETCH", "Kind": "URL"});
        assert!(history_job(&url).is_none());
        // A link of a grab that gave no NZB is its download, failed.
        let mut grabbed = url.clone();
        grabbed["Parameters"] = json!([{"Name": "drone", "Value": MARK}]);
        let failed = history_job(&grabbed).unwrap();
        assert_eq!(
            (failed.download_id, failed.status),
            (MARK.to_ascii_uppercase(), DownloadStatus::Failed)
        );
        // Post-processing, as NZBGet lists it in its queue: the data is all there.
        let groups: Value =
            serde_json::from_str(&fixture("listgroups_post_processing.json")).unwrap();
        let moving: Vec<ClientDownload> = groups["result"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|g| queue_job(g, None))
            .filter(|d| d.status == DownloadStatus::Unpacking)
            .collect();
        assert_eq!(moving.len(), 2, "MOVING and PP_QUEUED");
        assert!(
            moving
                .iter()
                .all(|d| d.progress == 1.0 && d.speed.is_none())
        );
        assert_eq!(
            size(&json!({"FileSizeHi": 1, "FileSizeLo": 5}), "FileSize"),
            (1 << 32) + 5
        );
    }

    /// Only the three reading methods and the add in its one form pass, and no GET at all.
    #[test]
    fn the_rpc_passes_with_its_three_reads_its_add_and_no_get() {
        let a = allow();
        let rpc = format!("{BASE}{RPC_PATH}");
        let body = |method: &str| Body::Json(json!({"method": method, "params": []}).to_string());
        for method in METHODS {
            assert!(
                a.check_call(Method::Post, &rpc, &body(method)).is_ok(),
                "{method}"
            );
        }
        for method in [
            "append",
            "editqueue",
            "shutdown",
            "reload",
            "saveconfig",
            "pausedownload",
            "resumedownload",
            "scan",
            "rate",
            "writelog",
            "version",
        ] {
            assert!(
                matches!(
                    a.check_call(Method::Post, &rpc, &body(method)),
                    Err(OutboundError::NotListed { .. })
                ),
                "{method}"
            );
        }
        for url in [
            rpc.clone(),
            format!("{rpc}/shutdown"),
            format!("{rpc}/listgroups"),
            format!("{BASE}/jsonprpc/shutdown"),
            format!("{BASE}/user:pass/jsonrpc/shutdown"),
        ] {
            assert!(a.check(Method::Get, &url).is_err(), "{url}");
        }
        // The body the adapter sends passes. A body where NZBGet would find another method
        // than the rule reads is refused: a method written twice, a "method" among the
        // parameters, an escaped name, a nested object, a member beside the three.
        let raw = |text: &str| Body::Json(text.to_string());
        assert!(
            a.check_call(
                Method::Post,
                &rpc,
                &raw(r#"{"id":1,"method":"listgroups","params":[0]}"#)
            )
            .is_ok()
        );
        for text in [
            r#"{"method": "shutdown", "method": "listgroups", "params": []}"#,
            r#"{"params": ["method", "shutdown"], "method": "listgroups"}"#,
            r#"{"\u006dethod": "listgroups", "params": ["method", "shutdown"]}"#,
            r#"{"method": "listgroups", "params": [{"method": "shutdown"}]}"#,
            r#"{"method": "listgroups", "params": [[0]]}"#,
            r#"{"method": "listgroups", "params": [], "version": "1.1"}"#,
            r#"{"method": "listgroups"}"#,
        ] {
            assert!(
                matches!(
                    a.check_call(Method::Post, &rpc, &raw(text)),
                    Err(OutboundError::NotListed { .. })
                ),
                "{text}"
            );
        }
        assert!(
            a.check_call(Method::Post, &format!("{BASE}/xmlrpc"), &body("listgroups"))
                .is_err()
        );
        // The add in its one form: a web address or an NZB in base64, no look for duplicates, one
        // parameter that is a grab's mark.
        a.switch(KIND).unwrap().set_actions(["grab"]);
        let add = |url: &str, mode: &str, name: &str, value: &str| {
            let params = json!([
                "x.nzb", url, "movies", 0, false, false, "", 0, mode, name, value
            ]);
            Body::Json(json!({"method": "append", "params": params, "id": 1}).to_string())
        };
        let link = "https://a.example/1";
        let good = add(link, "force", "drone", MARK);
        assert!(a.check_call(Method::Post, &rpc, &good).is_ok());
        let file = add("PG56Yj4=", "force", "drone", MARK);
        assert!(a.check_call(Method::Post, &rpc, &file).is_ok());
        for bad in [
            add("/etc/passwd", "force", "drone", MARK),
            add("L2V0Yy9wYXNzd2Q=", "force", "drone", MARK),
            add(link, "all", "drone", MARK),
            add(link, "force", "*Unpack:Password", MARK),
            add(link, "force", "drone", "3d5c0a8be2f14c6e9b7a0d4f61e2c8a1"),
        ] {
            assert!(a.check_call(Method::Post, &rpc, &bad).is_err(), "{bad:?}");
        }
        let ids: Vec<&str> = ACTIONS.iter().map(|a| a.id).collect();
        assert_eq!(ids, ["grab"]);
    }
}
