//! The host keeps the configured credentials and transport for qBittorrent.

use crate::core::config::DownloadClientConfig;
use crate::core::outbound::Class;
use crate::core::outbound::{Body, OutRequest, OutResponse, Outbound, SendCheck, expect_ok};
use async_trait::async_trait;
pub use singularr_connector_downloads::qbit::*;
use singularr_sdk::kinds::EngineError;
use std::sync::Arc;
use tokio::sync::Mutex;

pub(super) struct Configured {
    id: String,
    base: String,
    user: Option<String>,
    pass: Option<String>,
    out: Outbound,
    /// The session cookie (`name=value`) from the last sign-in.
    session: Mutex<Option<String>>,
}

/// The session cookie of a sign-in answer: the first cookie whose name holds `SID`
/// (`SID` on qBittorrent 4, `QBT_SID_<port>` on newer ones).
fn session_cookie(res: &OutResponse) -> Option<String> {
    res.headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("set-cookie"))
        .filter_map(|(_, value)| value.split(';').next())
        .map(str::trim)
        .find(|pair| {
            pair.split('=')
                .next()
                .is_some_and(|n| n.to_ascii_uppercase().contains("SID"))
        })
        .map(str::to_string)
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

    fn login_error(&self, message: impl Into<String>) -> EngineError {
        EngineError::Login {
            engine: self.id.clone(),
            message: message.into(),
        }
    }

    /// Sign in and keep the session cookie. Without a user name there is nothing to sign in
    /// with: qBittorrent can be set to trust its subnet, and then no cookie is needed.
    async fn login(&self) -> Result<Option<String>, EngineError> {
        let (Some(user), Some(pass)) = (&self.user, &self.pass) else {
            return Ok(None);
        };
        let url = format!("{}{LOGIN_PATH}", self.base);
        let req = OutRequest::post(
            &url,
            Body::Form(vec![
                ("username".to_string(), user.clone()),
                ("password".to_string(), pass.clone()),
            ]),
        )
        // qBittorrent checks that the Referer names its own address.
        .header("Referer", self.base.clone());
        self.out
            .admit_integration(&req, &self.id, &self.base, Some(Class::Read))?;
        let res = self.out.send(req).await?;
        if res.status == 403 {
            return Err(self.login_error(
                "too many failed attempts; qBittorrent has banned this address for a while",
            ));
        }
        expect_ok(&url, &res)?;
        match session_cookie(&res) {
            Some(cookie) => Ok(Some(cookie)),
            None => {
                Err(self.login_error("the user name or password is wrong (QBIT_USER, QBIT_PASS)"))
            }
        }
    }

    async fn get(&self, path: &str, cookie: Option<&str>) -> Result<OutResponse, EngineError> {
        let mut req = OutRequest::get(format!("{}{path}", self.base));
        self.out
            .admit_integration(&req, &self.id, &self.base, Some(Class::Read))?;
        if let Some(cookie) = cookie {
            req = req.header("Cookie", cookie);
        }
        Ok(self.out.send(req).await?)
    }
    async fn authenticated(&self, path: &str) -> Result<OutResponse, EngineError> {
        let mut session = self.session.lock().await;
        if session.is_none() {
            *session = self.login().await?;
        }
        let mut res = self.get(path, session.as_deref()).await?;
        if res.status == 403 {
            // The session ended. Sign in once more and ask again.
            *session = self.login().await?;
            res = self.get(path, session.as_deref()).await?;
        }
        if res.status == 403 {
            return Err(
                self.login_error("it answers 403 after a sign-in; set QBIT_USER and QBIT_PASS")
            );
        }
        expect_ok(&format!("{}{path}", self.base), &res)?;
        Ok(res)
    }
}

impl Configured {
    /// The POST of an act, with the session of the last sign-in and the Referer qBittorrent
    /// checks.
    async fn act_request(
        &self,
        action: &'static str,
        path: &str,
        body: Body,
    ) -> Result<OutRequest, EngineError> {
        let mut req = OutRequest::post(format!("{}{path}", self.base), body)
            .header("Referer", self.base.clone());
        self.out
            .admit_integration(&req, &self.id, &self.base, Some(Class::Act(action)))?;
        if let Some(cookie) = self.session.lock().await.clone() {
            req = req.header("Cookie", cookie);
        }
        Ok(req)
    }
}

#[async_trait]
impl Endpoint for Configured {
    async fn read(&self, path: &str) -> Result<OutResponse, EngineError> {
        if !path.starts_with('/') || path.starts_with("//") || path.contains(['#', '\\']) {
            return Err(self.login_error("invalid download client path"));
        }
        let mut res = self.authenticated(path).await?;
        res.headers.clear();
        Ok(res)
    }
    async fn add(&self, body: Body, check: &dyn SendCheck) -> Result<OutResponse, EngineError> {
        let req = self.act_request("grab", ADD_PATH, body).await?;
        let mut res = self.out.send_checked(req, check).await?;
        res.headers.clear();
        Ok(res)
    }
    async fn unmark(&self, mark: &str, check: &dyn SendCheck) -> Result<(), EngineError> {
        if !is_mark(mark) {
            return Err(EngineError::NotSent {
                engine: self.id.clone(),
                message: "invalid grab mark".to_string(),
            });
        }
        let req = self
            .act_request(
                "grab",
                DELETE_TAGS_PATH,
                Body::Multipart(vec![field("tags", mark)]),
            )
            .await?;
        let res = self.out.send_checked(req, check).await?;
        expect_ok(&format!("{}{DELETE_TAGS_PATH}", self.base), &res)?;
        Ok(())
    }
    async fn remove(&self, hash: &str, check: &dyn SendCheck) -> Result<(), EngineError> {
        if !is_hash(hash) {
            return Err(EngineError::NotSent {
                engine: self.id.clone(),
                message: "the download has no torrent hash".to_string(),
            });
        }
        let body = Body::Multipart(vec![
            field("hashes", &hash.to_ascii_lowercase()),
            field("deleteFiles", "true"),
        ]);
        let req = self.act_request(REMOVE, DELETE_PATH, body).await?;
        let res = self.out.send_checked(req, check).await?;
        expect_ok(&format!("{}{DELETE_PATH}", self.base), &res)?;
        Ok(())
    }
}

pub fn connect(config: &DownloadClientConfig, out: Outbound) -> Option<Qbit> {
    Some(Qbit::new(
        config.id.clone(),
        Arc::new(Configured::new(config, out)?),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::outbound::{Method, Part};
    use singularr_sdk::kinds::{
        AddRelease, Added, AddedDownload, AddedLookup, DownloadClient, DownloadStatus, Protocol,
    };
    use singularr_sdk::read::unix;

    use crate::core::config::ClientKind;
    use crate::core::outbound::Allowlist;
    use crate::core::outbound::recorded::Recorded;
    use std::sync::Arc;

    const BASE: &str = "http://192.0.2.62:8080";
    const MARK: &str = "singularr-3f9a0c1d2e4b5a6f";

    /// A check that lets every act go, and counts how often it was asked.
    #[derive(Default)]
    struct Go(std::sync::atomic::AtomicUsize);

    #[async_trait]
    impl SendCheck for Go {
        async fn allows(&self) -> bool {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            true
        }
    }

    /// A qBittorrent whose `grab` acts.
    fn acting(recorded: Arc<Recorded>) -> Qbit {
        let mut allow = Allowlist::default();
        allow.allow_integration(ENGINE_ID, BASE, calls()).unwrap();
        allow.switch(ENGINE_ID).unwrap().set_actions(["grab"]);
        configured(allow, recorded, true)
    }

    fn qbit(recorded: Arc<Recorded>, with_login: bool) -> Qbit {
        let mut allow = Allowlist::default();
        allow.allow_integration(ENGINE_ID, BASE, calls()).unwrap();
        configured(allow, recorded, with_login)
    }

    fn configured(allow: Allowlist, recorded: Arc<Recorded>, with_login: bool) -> Qbit {
        let config = DownloadClientConfig {
            id: ENGINE_ID.to_string(),
            kind: ClientKind::Qbittorrent,
            url: Some(BASE.to_string()),
            user: with_login.then(|| "admin".to_string()),
            secret: with_login.then(|| "test-password".to_string()),
        };
        connect(&config, Outbound::with_transport(allow, recorded)).unwrap()
    }

    #[tokio::test]
    async fn default_save_path_keeps_known_zero_and_unavailable_space_distinct() {
        for (response, expected) in [
            (
                r#"{"server_state":{"free_space_on_disk":0},"torrents":{"other":{"name":"ignored"}}}"#,
                Some(0),
            ),
            (r#"{"server_state":{"free_space_on_disk":-1}}"#, None),
        ] {
            let records = Recorded::new();
            records.answer(Method::Get, SAVE_PATH, 200, "/downloads");
            records.answer(Method::Get, MAIN_DATA, 200, response);
            let result = qbit(records.clone(), false)
                .download_folder()
                .await
                .unwrap();
            assert_eq!(result.path.as_deref(), Some("/downloads"));
            assert_eq!(
                (result.accessible, result.available_bytes),
                (None, expected)
            );
            assert_eq!(records.seen.lock().unwrap().len(), 2);
        }
    }

    #[tokio::test]
    async fn it_signs_in_once_and_lists_torrents() {
        let recorded = Recorded::new();
        recorded.answer_with(
            Method::Post,
            LOGIN_PATH,
            200,
            "Ok.",
            &[("set-cookie", "SID=abc123; HttpOnly; path=/")],
        );
        recorded.answer(
            Method::Get,
            "/api/v2/torrents/info",
            200,
            include_str!("../../tests/fixtures/qbit_torrents.json"),
        );
        let q = qbit(recorded.clone(), true);
        let torrents = q.downloads().await.unwrap();
        assert_eq!(torrents.len(), 4);
        let first = &torrents[0];
        assert_eq!(
            first.download_id,
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA1"
        );
        assert_eq!(first.id, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa1");
        assert_eq!(first.category.as_deref(), Some("radarr"));
        assert_eq!(first.state, "uploading");
        assert_eq!(first.status, DownloadStatus::Seeding);
        assert_eq!(first.protocol, Protocol::Torrent);
        assert_eq!(first.progress, 1.0);
        assert!(first.completed_at.is_some() && first.added_at.is_some());
        assert_eq!(first.seeding_seconds, 86400);
        assert_eq!(first.ratio, Some(1.2));
        let downloading = &torrents[1];
        assert!(downloading.progress < 1.0);
        assert_eq!(downloading.status, DownloadStatus::Downloading);
        assert_eq!(
            downloading.completed_at, None,
            "a completion time of -1 is no date"
        );
        assert_eq!(torrents[2].status, DownloadStatus::Completed, "pausedUP");
        assert_eq!(torrents[3].category, None);
        assert_eq!(torrents[3].status, DownloadStatus::Seeding, "stalledUP");

        q.downloads().await.unwrap();
        assert_eq!(
            recorded.methods_seen(),
            vec![Method::Post, Method::Get, Method::Get],
            "the session is reused"
        );
        assert_eq!((q.kind(), q.protocol()), ("qbittorrent", Protocol::Torrent));
    }

    #[tokio::test]
    async fn an_ended_session_signs_in_again() {
        let recorded = Recorded::new();
        recorded.answer_with(
            Method::Post,
            LOGIN_PATH,
            200,
            "Ok.",
            &[("set-cookie", "QBT_SID_8080=fresh; path=/")],
        );
        recorded.answer(Method::Get, "/api/v2/torrents/info", 403, "Forbidden");
        let q = qbit(recorded.clone(), true);
        let err = q.downloads().await.unwrap_err();
        assert!(matches!(err, EngineError::Login { .. }));
        assert_eq!(
            recorded.methods_seen(),
            vec![Method::Post, Method::Get, Method::Post, Method::Get]
        );
    }

    #[tokio::test]
    async fn a_wrong_password_is_named() {
        let recorded = Recorded::new();
        recorded.answer(Method::Post, LOGIN_PATH, 200, "Fails.");
        let q = qbit(recorded, true);
        let err = q.downloads().await.unwrap_err();
        assert!(err.to_string().contains("QBIT_USER"), "{err}");
    }

    #[tokio::test]
    async fn without_credentials_it_only_lists() {
        let recorded = Recorded::new();
        recorded.answer(Method::Get, "/api/v2/torrents/info", 200, "[]");
        let q = qbit(recorded.clone(), false);
        assert!(q.downloads().await.unwrap().is_empty());
        assert_eq!(recorded.methods_seen(), vec![Method::Get]);
    }

    #[test]
    fn unix_times_and_cookies_are_read() {
        assert!(unix(Some(1_763_800_000)).is_some());
        assert_eq!(unix(Some(-1)), None);
        assert_eq!(unix(Some(0)), None);
        assert_eq!(unix(Some(4_294_967_295)), None);
        let res = OutResponse {
            status: 200,
            headers: vec![
                ("set-cookie".into(), "theme=dark; path=/".into()),
                ("Set-Cookie".into(), "QBT_SID_8080=xyz; HttpOnly".into()),
            ],
            body: vec![],
        };
        assert_eq!(session_cookie(&res).as_deref(), Some("QBT_SID_8080=xyz"));
    }

    /// Every state qBittorrent names, in the product's words. The stage a title's queue line
    /// shows follows from these (`api::metadata`).
    #[test]
    fn every_state_has_a_status() {
        for (state, status) in [
            ("downloading", DownloadStatus::Downloading),
            ("forcedDL", DownloadStatus::Downloading),
            ("forcedMetaDL", DownloadStatus::Downloading),
            ("metaDL", DownloadStatus::Queued),
            ("queuedDL", DownloadStatus::Queued),
            ("queuedUP", DownloadStatus::Queued),
            ("stalledDL", DownloadStatus::Stalled),
            ("pausedDL", DownloadStatus::Paused),
            ("stoppedDL", DownloadStatus::Paused),
            ("pausedUP", DownloadStatus::Paused),
            ("stoppedUP", DownloadStatus::Paused),
            ("uploading", DownloadStatus::Seeding),
            ("forcedUP", DownloadStatus::Seeding),
            ("stalledUP", DownloadStatus::Seeding),
            ("checkingDL", DownloadStatus::Queued),
            ("checkingUP", DownloadStatus::Checking),
            ("checkingResumeData", DownloadStatus::Checking),
            ("moving", DownloadStatus::Unpacking),
            ("error", DownloadStatus::Failed),
            ("missingFiles", DownloadStatus::Failed),
        ] {
            assert_eq!(status_of(state, 0.5), status, "{state}");
        }
        assert_eq!(status_of("pausedUP", 1.0), DownloadStatus::Completed);
        assert_eq!(status_of("stoppedUP", 1.0), DownloadStatus::Completed);
        assert_eq!(status_of("unknown", 0.5), DownloadStatus::Downloading);
        assert_eq!(status_of("unknown", 1.0), DownloadStatus::Completed);
    }

    /// The sign-in is the one read beyond GET. The add passes in its one form, a multipart body
    /// of its three fields and no query, only while `grab` acts, and so does the deletion of a
    /// mark. Nothing else that is not a GET passes.
    #[test]
    fn the_calls_are_the_sign_in_gets_and_the_add() {
        let mut allow = Allowlist::default();
        allow.allow_integration(ENGINE_ID, BASE, calls()).unwrap();
        assert!(
            allow
                .check(Method::Post, &format!("{BASE}{LOGIN_PATH}"))
                .is_ok()
        );
        for path in [TORRENTS_PATH, CATEGORIES_PATH] {
            assert!(allow.check(Method::Get, &format!("{BASE}{path}")).is_ok());
        }
        for path in [
            "/api/v2/torrents/delete",
            "/api/v2/torrents/pause",
            "/api/v2/torrents/removeTags",
            "/api/v2/torrents/addTags",
            "/api/v2/app/shutdown",
            "/api/v2/app/setPreferences",
        ] {
            assert!(allow.check(Method::Get, &format!("{BASE}{path}")).is_err());
            assert!(
                allow.check(Method::Post, &format!("{BASE}{path}")).is_err(),
                "{path}"
            );
        }
        let part = |name: &str| field(name, "x");
        let add = format!("{BASE}{ADD_PATH}");
        let delete = format!("{BASE}{DELETE_TAGS_PATH}");
        let form = Body::Multipart(ADD_PARTS.iter().map(|n| part(n)).collect());
        let mark = Body::Multipart(vec![field("tags", MARK)]);
        // Read-only: the add and the deletion of a mark are refused as acts that do not pass.
        for (url, body) in [(&add, &form), (&delete, &mark)] {
            assert!(matches!(
                allow.check_call(Method::Post, url, body),
                Err(crate::core::outbound::OutboundError::NotAllowed { .. })
            ));
        }
        allow.switch(ENGINE_ID).unwrap().set_actions(["grab"]);
        assert!(allow.check_call(Method::Post, &add, &form).is_ok());
        assert!(allow.check_call(Method::Post, &delete, &mark).is_ok());
        // Another part, a part twice, a part missing, a file or a plain form is no add.
        let mut more: Vec<Part> = ADD_PARTS.iter().map(|n| part(n)).collect();
        more.push(part("savepath"));
        let mut twice: Vec<Part> = ADD_PARTS.iter().map(|n| part(n)).collect();
        twice.push(part("urls"));
        let mut file: Vec<Part> = ADD_PARTS.iter().map(|n| part(n)).collect();
        file[0].file_name = Some("x.torrent".to_string());
        let mut typed: Vec<Part> = ADD_PARTS.iter().map(|n| part(n)).collect();
        typed[2].content_type = Some("application/x-bittorrent".to_string());
        for body in [
            Body::Multipart(more),
            Body::Multipart(twice),
            Body::Multipart(vec![part("urls")]),
            Body::Multipart(file),
            Body::Multipart(typed),
            Body::Form(vec![("urls".into(), "x".into())]),
            Body::None,
        ] {
            assert!(
                allow.check_call(Method::Post, &add, &body).is_err(),
                "{body:?}"
            );
        }
        // qBittorrent reads the query beside the body: an add with any query is none.
        for query in ["?savepath=/elsewhere", "?root_folder=true", "?urls=x"] {
            assert!(
                allow
                    .check_call(Method::Post, &format!("{add}{query}"), &form)
                    .is_err(),
                "{query}"
            );
        }
        assert!(
            allow
                .check_call(Method::Post, &format!("{delete}?tags=singularr"), &mark)
                .is_err()
        );
        assert_eq!(
            ACTIONS.iter().map(|a| a.id).collect::<Vec<_>>(),
            ["grab", "remove-download"]
        );
        assert!(is_mark(MARK) && is_mark(&format!("{MARK_PREFIX}0123456789abcdef")));
        for tag in [
            "singularr",
            "singularr-3F9A0C1D2E4B5A6F",
            "singularr-3f9a",
            "singularr-3f9a0c1d2e4b5a6f,movies",
            "movies",
        ] {
            assert!(!is_mark(tag), "{tag}");
        }
    }

    /// An add goes once, after a read that signs in, once the check allows it. Its answer is read
    /// in qBittorrent's words. The link travels in the body alone.
    #[tokio::test]
    async fn a_release_is_added_once_with_its_category_and_tags() {
        let recorded = Recorded::new();
        recorded.answer_with(
            Method::Post,
            LOGIN_PATH,
            200,
            "Ok.",
            &[("set-cookie", "SID=abc; path=/")],
        );
        recorded.answer(
            Method::Get,
            CATEGORIES_PATH,
            200,
            r#"{"movies":{"name":"movies"}}"#,
        );
        recorded.answer(Method::Post, ADD_PATH, 200, "Ok.");
        let q = acting(recorded.clone());
        assert_eq!(
            q.categories().await.unwrap(),
            Some(vec!["movies".to_string()])
        );
        let link = "https://tracker.example/dl/7?passkey=K3Y";
        let release = AddRelease {
            url: link.to_string(),
            file: None,
            name: "Some.Release.2020.1080p".to_string(),
            category: Some("movies".to_string()),
            tags: vec!["singularr".to_string(), MARK.to_string()],
            mark: MARK.to_string(),
            info_hash: None,
        };
        let check = Go::default();
        assert_eq!(
            q.add(&release, &check).await.unwrap(),
            Added::Taken { id: None }
        );
        assert_eq!(check.0.load(std::sync::atomic::Ordering::SeqCst), 1);
        let sent = recorded.calls_sent();
        let add = sent.iter().find(|c| c.url.ends_with(ADD_PATH)).unwrap();
        let Body::Multipart(parts) = &add.body else {
            panic!("{:?}", add.body);
        };
        let value = |n: &str| {
            String::from_utf8(parts.iter().find(|p| p.name == n).unwrap().bytes.clone()).unwrap()
        };
        assert_eq!(value("urls"), link);
        assert_eq!(value("category"), "movies");
        assert_eq!(value("tags"), format!("singularr,{MARK}"));
        // A folder of its own whatever the client's layout: qBittorrent 4.3.2 and later read
        // `contentLayout` alone, earlier versions `root_folder` alone.
        assert_eq!(value("contentLayout"), "Subfolder");
        assert_eq!(value("root_folder"), "true");
        assert!(sent.iter().all(|c| !c.url.contains("K3Y")));
        assert!(!format!("{release:?}").contains("K3Y"));
        for (status, body, answer) in [
            (200, "Fails.", Added::Refused("Not added".to_string())),
            (415, "", Added::Refused("Not a torrent".to_string())),
            (409, "", Added::Unclear),
            (503, "", Added::Unclear),
        ] {
            let res = OutResponse {
                status,
                headers: Vec::new(),
                body: body.as_bytes().to_vec(),
            };
            assert_eq!(add_answer(&res), answer, "{status}");
        }
    }

    /// A torrent file goes in its link's place, in a part of its own: the link is not sent. A file
    /// that is no torrent is not sent either.
    #[tokio::test]
    async fn a_torrent_file_goes_in_the_place_of_its_link() {
        let recorded = Recorded::new();
        recorded.answer_with(
            Method::Post,
            LOGIN_PATH,
            200,
            "Ok.",
            &[("set-cookie", "SID=abc; path=/")],
        );
        recorded.answer(Method::Get, "hashes=", 200, "[]");
        recorded.answer(Method::Post, ADD_PATH, 200, "Ok.");
        let release = AddRelease {
            url: "https://tracker.example/dl/7?passkey=K3Y".to_string(),
            file: Some(b"d4:infod4:name5:Movieee".to_vec()),
            name: "Some.Release.2020.1080p".to_string(),
            category: Some("movies".to_string()),
            tags: vec!["singularr".to_string(), MARK.to_string()],
            mark: MARK.to_string(),
            info_hash: Some("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA1".to_string()),
        };
        let q = acting(recorded.clone());
        let taken = Added::Taken { id: None };
        assert_eq!(q.add(&release, &Go::default()).await.unwrap(), taken);
        let sent = recorded.calls_sent();
        let Body::Multipart(parts) = &sent.last().unwrap().body else {
            panic!("{sent:?}");
        };
        assert!(parts.iter().all(|p| p.name != "urls"));
        let file = parts.iter().find(|p| p.name == FILE_PART).unwrap();
        assert_eq!(Some(&file.bytes), release.file.as_ref());
        assert_eq!(file.file_name, Some(format!("{MARK}.torrent")));
        assert!(
            parts
                .iter()
                .any(|p| p.name == "category" && p.bytes == b"movies")
        );
        // Both a file and a link, or a file under another name: not the form of the add.
        let form = |names: &[&str]| {
            let part = |name: &&str| Part {
                name: name.to_string(),
                file_name: (*name == FILE_PART).then(|| "x.torrent".to_string()),
                content_type: None,
                bytes: b"d4:x".to_vec(),
            };
            Body::Multipart(names.iter().map(part).collect())
        };
        let mut allow = Allowlist::default();
        allow.allow_integration(ENGINE_ID, BASE, calls()).unwrap();
        allow.switch(ENGINE_ID).unwrap().set_actions(["grab"]);
        let add = format!("{BASE}{ADD_PATH}");
        let good = [FILE_PART, "category", "tags"];
        let checked = |names: &[&str]| allow.check_call(Method::Post, &add, &form(names));
        assert!(checked(&[&good[..], &["contentLayout", "root_folder"]].concat()).is_ok());
        for names in [
            &[FILE_PART, "urls", "category"][..],
            &[FILE_PART, FILE_PART, "category"],
            &[FILE_PART, "category", "savepath"],
        ] {
            assert!(checked(names).is_err(), "{names:?}");
        }
    }

    /// A release whose hash qBittorrent holds already is not added again: the read names the
    /// torrent, the check is not asked and nothing is sent.
    #[tokio::test]
    async fn a_release_the_client_holds_already_is_not_added() {
        let hash = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA1";
        let recorded = Recorded::new();
        recorded.answer_with(
            Method::Post,
            LOGIN_PATH,
            200,
            "Ok.",
            &[("set-cookie", "SID=abc; path=/")],
        );
        recorded.answer(
            Method::Get,
            "hashes=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa1",
            200,
            r#"[{"hash":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa1","state":"uploading","tags":"radarr"}]"#,
        );
        recorded.answer(Method::Post, ADD_PATH, 200, "Ok.");
        let q = acting(recorded.clone());
        let release = AddRelease {
            url: format!("magnet:?xt=urn:btih:{}", hash.to_ascii_lowercase()),
            file: None,
            name: "Some.Release.2020.1080p".to_string(),
            category: Some("movies".to_string()),
            tags: vec!["singularr".to_string(), MARK.to_string()],
            mark: MARK.to_string(),
            info_hash: Some(hash.to_string()),
        };
        let check = Go::default();
        assert_eq!(q.add(&release, &check).await.unwrap(), Added::Already);
        assert_eq!(check.0.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(
            recorded
                .calls_sent()
                .iter()
                .all(|c| !c.url.ends_with(ADD_PATH))
        );
        // Not listed, the release is added.
        let recorded = Recorded::new();
        recorded.answer_with(
            Method::Post,
            LOGIN_PATH,
            200,
            "Ok.",
            &[("set-cookie", "SID=abc; path=/")],
        );
        recorded.answer(Method::Get, "hashes=", 200, "[]");
        recorded.answer(Method::Post, ADD_PATH, 200, "Ok.");
        let q = acting(recorded.clone());
        assert_eq!(
            q.add(&release, &check).await.unwrap(),
            Added::Taken { id: None }
        );
        assert_eq!(check.0.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(
            recorded
                .calls_sent()
                .iter()
                .filter(|c| c.url.ends_with(ADD_PATH))
                .count(),
            1
        );
    }

    /// The download a grab became is found by its mark alone: a torrent of the release's hash
    /// that carries no mark names no grab. One torrent names it, none or two name nothing. One
    /// read answers every lookup.
    #[tokio::test]
    async fn an_added_torrent_is_found_by_its_mark_alone() {
        let other = "singularr-0000000000000002";
        let twice = "singularr-0000000000000003";
        let recorded = Recorded::new();
        recorded.answer(
            Method::Get,
            &format!("tag={MARK}"),
            200,
            &format!(
                r#"[{{"hash":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb2","state":"downloading","tags":"singularr, {MARK}"}}]"#
            ),
        );
        recorded.answer(
            Method::Get,
            TORRENTS_PATH,
            200,
            &format!(
                r#"[{{"hash":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa1","state":"uploading","tags":"radarr"}},
                    {{"hash":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb2","state":"downloading","tags":"singularr,{MARK}"}},
                    {{"hash":"c1","state":"downloading","tags":"{twice}"}},
                    {{"hash":"c2","state":"downloading","tags":"singularr,{twice}"}}]"#
            ),
        );
        let q = qbit(recorded.clone(), false);
        let by = |mark: Option<&str>| AddedLookup {
            mark: mark.map(str::to_string),
            ..AddedLookup::default()
        };
        let found = q.added(&[by(Some(MARK))]).await.unwrap();
        assert_eq!(
            found,
            vec![Some(AddedDownload {
                download_id: "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB2".to_string(),
                state: "downloading".to_string(),
            })]
        );
        // Several lookups: one read of every torrent. A torrent without a mark (the hash's own
        // torrent of a manager) names none of them, nor does a mark two torrents carry, nor a
        // tag that is no mark.
        let reads = recorded.calls_sent().len();
        let found = q
            .added(&[
                by(Some(other)),
                by(Some(MARK)),
                by(Some(twice)),
                by(Some("radarr")),
                by(None),
            ])
            .await
            .unwrap();
        assert_eq!(recorded.calls_sent().len(), reads + 1);
        assert_eq!(
            found
                .iter()
                .map(|d| d.as_ref().map(|d| d.download_id.as_str()))
                .collect::<Vec<_>>(),
            vec![
                None,
                Some("BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB2"),
                None,
                None,
                None
            ]
        );
        // Nothing to look for: nothing is read.
        assert_eq!(q.added(&[by(None)]).await.unwrap(), vec![None]);
        assert_eq!(recorded.calls_sent().len(), reads + 1);
    }

    /// A grab's mark is deleted in its one declared form once the check allows it. A tag that is
    /// no mark is never sent.
    #[tokio::test]
    async fn a_mark_is_deleted_and_no_other_tag() {
        let recorded = Recorded::new();
        recorded.answer_with(
            Method::Post,
            LOGIN_PATH,
            200,
            "Ok.",
            &[("set-cookie", "SID=abc; path=/")],
        );
        recorded.answer(Method::Get, CATEGORIES_PATH, 200, "{}");
        recorded.answer(Method::Post, DELETE_TAGS_PATH, 200, "");
        let q = acting(recorded.clone());
        let check = Go::default();
        q.unmark(MARK, &check).await.unwrap();
        let sent = recorded.calls_sent();
        let deleted = sent
            .iter()
            .find(|c| c.url.ends_with(DELETE_TAGS_PATH))
            .unwrap();
        assert_eq!(deleted.body, Body::Multipart(vec![field("tags", MARK)]));
        for tag in ["singularr", "radarr", "singularr-3f9a,radarr"] {
            assert!(q.unmark(tag, &check).await.is_err(), "{tag}");
        }
        assert_eq!(check.0.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(
            recorded
                .calls_sent()
                .iter()
                .filter(|c| c.url.ends_with(DELETE_TAGS_PATH))
                .count(),
            1
        );
    }
}
