//! Connect the application's Tautulli settings to its native playback-history adapter.
use crate::core::config::TautulliConfig;
use crate::core::outbound::{
    Class, OutRequest, OutResponse, Outbound, OutboundError, encode_component, expect_ok,
};
pub use singularr_connector_tautulli::{
    API_PATH, Command, KIND, PAGE_MAX, calls, decision_word, history_page, history_play, users,
};
use singularr_connector_tautulli::{Endpoint, REGISTRATION};
use singularr_sdk::http::QueryEndpoint;
use singularr_sdk::kinds::{EngineError, EngineInfo, HistoryPage, HistoryUser, PlayHistory};
use singularr_sdk::{NaiveDate, async_trait};
use std::sync::Arc;

struct HistoryReader {
    id: String,
    base: String,
    key: String,
    outbound: Outbound,
}

impl Endpoint for HistoryReader {
    fn scrubbed(&self, text: &str) -> String {
        if self.key.is_empty() {
            return text.to_owned();
        }
        text.replace(&encode_component(&self.key), "***")
            .replace(&self.key, "***")
    }
}

#[async_trait]
impl QueryEndpoint for HistoryReader {
    async fn get(&self, params: &[(&str, String)]) -> Result<OutResponse, OutboundError> {
        let mut query = String::new();
        for (k, v) in params {
            if k.eq_ignore_ascii_case("apikey") {
                return Err(OutboundError::AuthorityUnavailable);
            }
            query.push('&');
            query.push_str(&encode_component(k));
            query.push('=');
            query.push_str(&encode_component(v));
        }
        let path = format!("{}{API_PATH}", self.base);
        let unkeyed = OutRequest::get(format!("{path}?apikey={query}"));
        self.outbound
            .admit_integration(&unkeyed, &self.id, &self.base, Some(Class::Read))?;
        let url = format!("{path}?apikey={}{query}", encode_component(&self.key));
        let mut res = self.outbound.send(OutRequest::get(&url)).await?;
        expect_ok(&url, &res)?;
        res.headers.clear();
        Ok(res)
    }
}
/// The application's configured adapter. Protocol handling belongs to the connector crate.
pub struct Tautulli(singularr_connector_tautulli::Tautulli);

impl Tautulli {
    pub fn new(config: &TautulliConfig, outbound: Outbound) -> Option<Self> {
        let endpoint = HistoryReader {
            id: config.id.clone(),
            base: config.url.as_ref()?.trim_end_matches('/').to_owned(),
            key: config.api_key.clone()?,
            outbound,
        };
        Some(Self((REGISTRATION.connect)(
            config.id.clone(),
            Arc::new(endpoint),
        )))
    }

    pub fn scrubbed(&self, text: &str) -> String {
        self.0.scrubbed(text)
    }
}

#[async_trait]
impl PlayHistory for Tautulli {
    fn id(&self) -> &str {
        self.0.id()
    }
    async fn status(&self) -> Result<EngineInfo, EngineError> {
        self.0.status().await
    }
    async fn users(&self) -> Result<Vec<HistoryUser>, EngineError> {
        self.0.users().await
    }
    async fn plays(
        &self,
        start: u32,
        length: u32,
        after: Option<NaiveDate>,
    ) -> Result<HistoryPage, EngineError> {
        self.0.plays(start, length, after).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::outbound::recorded::Recorded;
    use crate::core::outbound::{Allowlist, Method};
    use crate::core::outbound::{OutRequest, OutboundError};
    use std::sync::{Arc, Mutex};

    const BASE: &str = "http://10.0.0.50:8181";
    const KEY: &str = "0123456789abcdef0123456789abcdef";

    fn fixture(name: &str) -> String {
        let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
    }

    fn allowlist() -> Allowlist {
        let mut allow = Allowlist::default();
        allow.allow_integration("tautulli", BASE, calls()).unwrap();
        allow
    }

    fn tautulli(recorded: Arc<Recorded>) -> Tautulli {
        let allow = allowlist();
        Tautulli::new(
            &TautulliConfig {
                id: "tautulli".to_string(),
                url: Some(BASE.to_string()),
                api_key: Some(KEY.to_string()),
            },
            Outbound::with_transport(allow, recorded),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn history_reader_refuses_an_adapter_supplied_key() {
        let recorded = Recorded::new();
        let reader = HistoryReader {
            id: "tautulli".into(),
            base: BASE.into(),
            key: KEY.into(),
            outbound: Outbound::with_transport(allowlist(), recorded.clone()),
        };
        let params = [("cmd", "get_history".into()), ("ApiKey", "adapter".into())];
        assert!(matches!(
            reader.get(&params).await,
            Err(OutboundError::AuthorityUnavailable)
        ));
        assert!(recorded.calls_sent().is_empty());
    }

    #[tokio::test]
    async fn a_subpath_and_key_with_query_characters_reach_the_configured_service() {
        let base = "https://media.example.test/history/";
        let mut allow = Allowlist::default();
        allow.allow_integration("family", base, calls()).unwrap();
        let recorded = Recorded::new();
        recorded.answer(
            Method::Get,
            "/history/api/v2",
            200,
            r#"{"response":{"result":"success","data":{"tautulli_version":"v2"}}}"#,
        );
        let adapter = Tautulli::new(
            &TautulliConfig {
                id: "family".into(),
                url: Some(base.into()),
                api_key: Some("test & +".into()),
            },
            Outbound::with_transport(allow, recorded.clone()),
        )
        .unwrap();
        assert_eq!(adapter.id(), "family");
        assert_eq!(
            adapter.status().await.unwrap().version.as_deref(),
            Some("v2")
        );
        assert_eq!(
            recorded.urls_seen(),
            [
                "https://media.example.test/history/api/v2?apikey=test%20%26%20%2B&cmd=get_tautulli_info"
            ]
        );
    }

    /// The log lines a subscriber writes, kept to be read.
    #[derive(Clone, Default)]
    struct Lines(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for Lines {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Lines {
        type Writer = Lines;
        fn make_writer(&'a self) -> Lines {
            self.clone()
        }
    }

    /// The log lines this test's thread writes while the guard lives, as text.
    ///
    /// tracing decides the interest of each callsite once and keeps it. With one dispatcher in
    /// the process it asks the default of the thread that hits the callsite first. A test on
    /// another thread with no subscriber of its own then fixes the callsite at `never`. Its
    /// events never reach this test's subscriber after that. A global subscriber that takes
    /// every event and keeps none is set first, once: every thread's default is then
    /// interested. Once this test's subscriber is in place, the interest of every callsite is
    /// decided again. Every event of these tests is written on the test's own thread: the
    /// runtime of `#[tokio::test]` has one thread.
    fn capture() -> (Lines, tracing::subscriber::DefaultGuard) {
        static INTERESTED: std::sync::Once = std::sync::Once::new();
        INTERESTED.call_once(|| {
            tracing::subscriber::set_global_default(tracing_subscriber::registry())
                .expect("no other test of this binary sets a global subscriber");
        });
        let lines = Lines::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(lines.clone())
            .with_max_level(tracing::Level::TRACE)
            .with_ansi(false)
            .finish();
        let guard = tracing::subscriber::set_default(subscriber);
        tracing::callsite::rebuild_interest_cache();
        (lines, guard)
    }

    #[tokio::test]
    async fn plays_and_users_are_read_with_get_and_read_commands_alone() {
        let recorded = Recorded::new();
        recorded.answer(
            Method::Get,
            "cmd=get_history",
            200,
            &fixture("tautulli_history.json"),
        );
        recorded.answer(
            Method::Get,
            "cmd=get_users",
            200,
            &fixture("tautulli_users.json"),
        );
        let t = tautulli(recorded.clone());
        let page = t
            .plays(0, 40, NaiveDate::from_ymd_opt(2026, 11, 1))
            .await
            .unwrap();
        assert_eq!((page.plays.len(), page.total), (40, 4264));
        let first = &page.plays[0];
        assert_eq!(
            (
                first.id,
                first.reference_id,
                first.user_id,
                first.rating_key.as_deref()
            ),
            (6680, Some(6678), Some(881_961_598), Some("138963"))
        );
        assert_eq!(
            (
                first.started.timestamp(),
                first.stopped.map(|s| s.timestamp()),
                first.played_secs,
                first.paused_secs
            ),
            (1_795_487_128, Some(1_795_491_390), Some(4252), Some(9))
        );
        assert_eq!(
            (
                first.decision.as_deref(),
                first.local,
                first.platform.as_deref(),
                first.product.as_deref()
            ),
            (
                Some("transcode"),
                Some(false),
                Some("Tizen"),
                Some("Plex for Samsung")
            )
        );
        assert_eq!(first.percent, Some(54.0));
        let episode = page.plays.iter().find(|p| p.id == 6648).unwrap();
        assert_eq!(
            (
                episode.kind.as_str(),
                episode.show.as_deref(),
                episode.show_key.as_deref(),
                episode.season,
                episode.episode
            ),
            ("episode", Some("Friends"), Some("8565"), Some(8), Some(16))
        );
        // A play on the home network.
        let home = page.plays.iter().find(|p| p.id == 6637).unwrap();
        assert_eq!(home.local, Some(true));
        let users = t.users().await.unwrap();
        let owner: Vec<i64> = users.iter().filter(|u| u.admin).map(|u| u.id).collect();
        assert_eq!(owner, vec![16_289_551]);
        // GET alone, each with one of the read commands, the history in sittings.
        assert!(recorded.methods_seen().iter().all(|m| *m == Method::Get));
        for url in recorded.urls_seen() {
            assert!(
                url.starts_with(&format!("{BASE}/api/v2?apikey={KEY}&cmd=")),
                "{url}"
            );
            assert!(
                Command::ALL
                    .iter()
                    .any(|c| url.contains(&format!("&cmd={}", c.name()))),
                "{url}"
            );
        }
        let history = recorded
            .urls_seen()
            .into_iter()
            .find(|u| u.contains("get_history"))
            .unwrap();
        assert!(
            history.contains("grouping=0") && history.contains("after=2026-11-01"),
            "{history}"
        );
    }

    #[tokio::test]
    async fn only_the_read_commands_reach_tautulli() {
        let (lines, _guard) = capture();
        let recorded = Recorded::new();
        recorded.answer(
            Method::Get,
            "/api/v2",
            200,
            &fixture("tautulli_history.json"),
        );
        let out = Outbound::with_transport(allowlist(), recorded.clone());
        let at = |rest: &str| format!("{BASE}/api/v2?apikey={KEY}{rest}");
        // A read command passes.
        out.send(OutRequest::get(at("&cmd=get_history&grouping=0")))
            .await
            .unwrap();
        assert_eq!(recorded.urls_seen().len(), 1);
        // Any other command, none at all, or the API elsewhere is refused before a byte is
        // sent, and the refusal names no key.
        for url in [
            at("&cmd=delete_history&row_ids=1"),
            at("&cmd=terminate_session&session_key=1"),
            at("&cmd=restart"),
            at("&cmd=delete_all_history"),
            at("&cmd=update"),
            at(""),
            at("&cmd=get_history&cmd=restart"),
            format!("{BASE}/api/v3?apikey={KEY}&cmd=get_history"),
        ] {
            let err = out.send(OutRequest::get(&url)).await.unwrap_err();
            assert!(
                matches!(err, OutboundError::NotListed { .. }),
                "{url}: {err:?}"
            );
            assert!(!err.to_string().contains(KEY), "{err}");
        }
        assert_eq!(recorded.urls_seen().len(), 1, "a refused call went out");
        let logged = String::from_utf8(lines.0.lock().unwrap().clone()).unwrap();
        assert!(logged.contains("refused"), "{logged}");
        assert!(
            !logged.contains(KEY) && !logged.contains("apikey"),
            "{logged}"
        );
        // Every command the adapter has is a read the host takes.
        let declared = calls();
        assert_eq!(declared.gets.len(), 1);
        assert!(declared.reads.is_empty() && declared.acts.is_empty());
        let query = declared.gets[0].query.as_ref().unwrap();
        for c in Command::ALL {
            assert!(query.values.iter().any(|v| v == c.name()), "{}", c.name());
        }
    }

    #[tokio::test]
    async fn the_key_is_never_in_a_log_line_or_an_error() {
        let (lines, _guard) = capture();
        let recorded = Recorded::new();
        // A refused key, a failed answer, an unreadable answer, no answer at all.
        recorded.answer(
            Method::Get,
            "cmd=get_tautulli_info",
            200,
            &format!(
                "{{\"response\": {{\"result\": \"error\", \"message\": \"Invalid apikey {KEY}\", \"data\": {{}}}}}}"
            ),
        );
        recorded.answer(Method::Get, "cmd=get_users", 500, "oops");
        recorded.answer(Method::Get, "cmd=get_history", 200, "not json");
        let t = tautulli(recorded.clone());
        let mut errors = Vec::new();
        errors.push(t.status().await.unwrap_err().to_string());
        errors.push(t.users().await.unwrap_err().to_string());
        errors.push(t.plays(0, 10, None).await.unwrap_err().to_string());
        let silent = Recorded::new();
        silent.fail(
            Method::Get,
            "cmd=get_users",
            "connection refused or unreachable",
        );
        errors.push(tautulli(silent).users().await.unwrap_err().to_string());
        let logged = String::from_utf8(lines.0.lock().unwrap().clone()).unwrap();
        assert!(logged.contains("singularr::outbound"), "{logged}");
        assert!(!logged.contains(KEY), "{logged}");
        assert!(!logged.contains("apikey"), "{logged}");
        for e in &errors {
            assert!(!e.contains(KEY), "{e}");
        }
        assert!(errors[0].contains("invalid API key"), "{}", errors[0]);
        assert!(errors[1].contains("500"), "{}", errors[1]);
        // The calls did carry it: that is where Tautulli wants it.
        assert!(recorded.urls_seen().iter().all(|u| u.contains(KEY)));
        assert_eq!(t.scrubbed(&format!("x {KEY} y")), "x *** y");
    }
}
