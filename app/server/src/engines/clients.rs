//! The download client layer: the adapter of each type behind [`DownloadClient`], the calls
//! each declares, and the readings the adapters share.
//!
//! | Type | Protocol | Calls | Sign-in |
//! |---|---|---|---|
//! | qBittorrent | torrent | `GET /api/v2/torrents/info`, `/api/v2/torrents/categories`; the act `POST /api/v2/torrents/add`, `/api/v2/torrents/deleteTags` | `POST /api/v2/auth/login`, a cookie |
//! | Transmission | torrent | `POST /transmission/rpc` with `torrent-get`, `session-get`; the acts `torrent-add`, `torrent-set` (labels), `torrent-remove` | basic, and the `X-Transmission-Session-Id` handshake |
//! | Deluge | torrent | `POST /json` with `web.update_ui`, `label.get_labels`; the acts `core.add_torrent_url`, `core.add_torrent_magnet`, `label.add`, `label.set_torrent`, `core.remove_torrent` | `auth.login` on the same path, a cookie |
//! | SABnzbd | usenet | `GET /api` with `mode` `queue`, `history` or `get_cats`; the act `mode=addurl` | the API key in the query |
//! | NZBGet | usenet | `POST /jsonrpc` with `listgroups`, `history`, `status`; the act `append` | basic |
//!
//! Every client declares the act `grab`: adding a release the client fetches by its link. A
//! torrent client declares `remove-download` too: one torrent by its hash, with its files. Each
//! passes only while that action's access is `act` (`access`). Every other call reads.
//!
//! A usenet client's history is read over a window: the jobs that finished in the last
//! [`HISTORY_DAYS`] days, at most a limit of them ([`history_window`]). The listing carries the
//! window's edge. A job past the edge is not listed. Its absence is no removal.

use super::DownloadClient;
use super::access::Action;
use crate::core::config::{ClientKind, DownloadClientConfig};
use crate::core::outbound::{Calls, Outbound};
use singularr_connector_downloads as family;
pub use singularr_connector_downloads::{HISTORY_DAYS, history_window};
use std::sync::Arc;

fn registration(kind: ClientKind) -> &'static family::Registration {
    match kind {
        ClientKind::Qbittorrent => &family::QBITTORRENT,
        ClientKind::Transmission => &family::TRANSMISSION,
        ClientKind::Deluge => &family::DELUGE,
        ClientKind::Sabnzbd => &family::SABNZBD,
        ClientKind::Nzbget => &family::NZBGET,
    }
}

pub fn calls(kind: ClientKind) -> Calls {
    (registration(kind).calls)()
}

pub fn actions(kind: ClientKind) -> &'static [Action] {
    registration(kind).manifest.actions
}

impl DownloadClientConfig {
    /// It is asked once it has an address and the secret its type's manifest needs.
    pub fn configured(&self) -> bool {
        self.url.is_some() && (self.secret.is_some() || self.kind.integration().secret_optional())
    }
}

/// The adapter of one download client integration. `None` while it is not configured: no
/// address, or no secret where its type needs one.
pub fn adapter(config: &DownloadClientConfig, out: &Outbound) -> Option<Arc<dyn DownloadClient>> {
    if !config.configured() {
        return None;
    }
    let endpoints = Configured(config, out);
    (registration(config.kind).connect)(config.id.clone(), &endpoints)
}

/// A service's words fit to keep: one line of 160 characters at most, with no address, no key
/// and no link in it. `Refused` when nothing fit is left.
pub(super) fn own_words(said: &str, secrets: &[&str]) -> String {
    let mut line = said.to_string();
    for secret in secrets.iter().filter(|s| !s.is_empty()) {
        line = line.replace(secret, "");
    }
    let has_address = line.contains("://") || line.to_ascii_lowercase().contains("magnet:");
    match crate::core::outbox::said(&line) {
        Some(words) if !has_address && !words.to_ascii_lowercase().contains("apikey") => words,
        _ => "Refused".to_string(),
    }
}

struct Configured<'a>(&'a DownloadClientConfig, &'a Outbound);

impl family::Endpoints for Configured<'_> {
    fn qbit(&self) -> Option<Arc<dyn family::qbit::Endpoint>> {
        Some(Arc::new(super::qbit::Configured::new(
            self.0,
            self.1.clone(),
        )?))
    }
    fn transmission(&self) -> Option<Arc<dyn family::transmission::Endpoint>> {
        Some(Arc::new(super::transmission::Configured::new(
            self.0,
            self.1.clone(),
        )?))
    }
    fn deluge(&self) -> Option<Arc<dyn family::deluge::Endpoint>> {
        Some(Arc::new(super::deluge::Configured::new(
            self.0,
            self.1.clone(),
        )?))
    }
    fn sabnzbd(&self) -> Option<Arc<dyn family::sabnzbd::Endpoint>> {
        Some(Arc::new(super::sabnzbd::Configured::new(
            self.0,
            self.1.clone(),
        )?))
    }
    fn nzbget(&self) -> Option<Arc<dyn family::nzbget::Endpoint>> {
        Some(Arc::new(super::nzbget::Configured::new(
            self.0,
            self.1.clone(),
        )?))
    }
}

/// The readers of a client's answers: the SDK's, at their old paths.
pub use singularr_sdk::read::{count, number, safe_name, text, tracker_host, unix};

#[cfg(test)]
mod tests {
    use super::super::ClientDownload;
    use super::*;
    use crate::core::outbound::Allowlist;
    use chrono::{DateTime, TimeDelta, Utc};

    #[tokio::test]
    async fn a_download_client_never_uses_another_integrations_registration() {
        use crate::core::outbound::Method;
        use crate::core::outbound::recorded::Recorded;
        for kind in ClientKind::ALL {
            let base = "http://192.0.2.42:8080/downloads";
            let config = DownloadClientConfig {
                id: "chosen".into(),
                kind,
                url: Some(base.into()),
                user: Some("fixture".into()),
                secret: Some("test-only".into()),
            };
            let recorded = Recorded::new();
            let mut rules = Allowlist::default();
            rules.allow_integration("other", base, calls(kind)).unwrap();
            let client =
                adapter(&config, &Outbound::with_transport(rules, recorded.clone())).unwrap();
            let _ = client.downloads().await;
            assert!(recorded.calls_sent().is_empty(), "{}", kind.as_str());
            // A nested registration can even use the same display label.
            if matches!(kind, ClientKind::Sabnzbd | ClientKind::Qbittorrent) {
                let mut rules = Allowlist::default();
                let path = if kind == ClientKind::Sabnzbd {
                    "/api"
                } else {
                    "/api/v2/torrents/info"
                };
                rules
                    .allow_integration("chosen", base, calls(kind))
                    .unwrap();
                rules
                    .allow_integration("chosen", &format!("{base}{path}"), Calls::default())
                    .unwrap();
                recorded.answer(Method::Get, path, 200, "[]");
                let open = DownloadClientConfig {
                    user: None,
                    ..config
                };
                let shadowed =
                    adapter(&open, &Outbound::with_transport(rules, recorded.clone())).unwrap();
                assert!(shadowed.downloads().await.is_err());
                assert!(recorded.calls_sent().is_empty());
            }
        }
    }

    #[test]
    fn readings_are_lenient_and_say_nothing_for_nothing() {
        assert_eq!(
            tracker_host("http://Tracker.Example.org:6969/announce").as_deref(),
            Some("tracker.example.org")
        );
        assert_eq!(
            tracker_host("udp://open.example.net:1337").as_deref(),
            Some("open.example.net")
        );
        assert_eq!(
            tracker_host("tracker.invalid").as_deref(),
            Some("tracker.invalid")
        );
        assert_eq!(tracker_host(""), None);
        assert_eq!(tracker_host("not a host"), None);
        assert_eq!(number(&serde_json::json!("4.39")), Some(4.39));
        assert_eq!(number(&serde_json::json!(7)), Some(7.0));
        assert_eq!(number(&serde_json::json!(null)), None);
        assert_eq!(count(Some(-1)), None);
        assert_eq!(count(Some(5_000_000_000)), Some(i32::MAX));
        assert_eq!(text(Some(&serde_json::json!("  "))), None);
    }

    /// A name that is an address keeps no key: of each address its scheme and host alone, of a
    /// magnet link `magnet:` alone. The Newznab forms that carry the key in the path keep it no
    /// more than a query does.
    #[test]
    fn a_name_that_is_an_address_keeps_no_key() {
        for (name, kept) in [
            (
                "Trying to fetch NZB from https://indexer.example/api?t=get&id=7&apikey=K3Y",
                "Trying to fetch NZB from https://indexer.example",
            ),
            (
                "https://user:K3Y@indexer.example/getnzb/7.nzb#x",
                "https://indexer.example",
            ),
            (
                "https://indexer.example/getnzb/abc123.nzb&i=42&r=K3Y",
                "https://indexer.example",
            ),
            (
                "https://indexer.example:8443/api/v1/K3Y/getnzb/7.nzb",
                "https://indexer.example",
            ),
            (
                "http://[2001:db8::7]:5076/fetch/7/K3Y",
                "http://[2001:db8::7]",
            ),
            (
                "see http://a.example/x and https://user:K3Y@b.example.com/y",
                "see http://a.example and https://b.example.com",
            ),
            (
                "(http://a.example/x,https://user:K3Y@b.example.com/y)",
                "(http://a.example",
            ),
            (
                "magnet:?xt=urn:btih:ABC&tr=https://t.example/announce?passkey=K3Y",
                "magnet:",
            ),
            (
                "Tears.of.Steel.S01E02.1080p.WEB-DL.x264-FX",
                "Tears.of.Steel.S01E02.1080p.WEB-DL.x264-FX",
            ),
            ("What If...? S01E01", "What If...? S01E01"),
        ] {
            assert_eq!(safe_name(name), kept, "{name}");
        }
    }

    fn finished(id: &str, at: Option<DateTime<Utc>>) -> ClientDownload {
        ClientDownload {
            id: id.to_string(),
            download_id: id.to_ascii_uppercase(),
            protocol: super::super::Protocol::Usenet,
            name: id.to_string(),
            category: None,
            status: super::super::DownloadStatus::Completed,
            state: "Completed".to_string(),
            progress: 1.0,
            size_bytes: 1,
            downloaded_bytes: None,
            added_at: None,
            completed_at: at,
            save_path: None,
            content_path: None,
            speed: None,
            upload_speed: None,
            eta: None,
            tracker: None,
            seeds: None,
            peers: None,
            ratio: None,
            seeding_seconds: 0,
        }
    }

    /// The window keeps the jobs in motion and the newest finished ones of its days. Its edge
    /// is its start, or the oldest job kept when jobs were left out.
    #[test]
    fn a_usenet_history_is_read_over_its_window() {
        let now = DateTime::from_timestamp(1_795_600_000, 0).unwrap();
        let ago = |hours: i64| Some(now - TimeDelta::hours(hours));
        let start = now - TimeDelta::days(HISTORY_DAYS);
        let jobs = || {
            vec![
                finished("old", ago(24 * 8)),
                finished("b", ago(5)),
                finished("working", None),
                finished("a", ago(1)),
                finished("c", ago(30)),
            ]
        };
        let ids = |kept: &[ClientDownload]| -> Vec<String> {
            kept.iter().map(|j| j.id.clone()).collect()
        };
        let (kept, edge) = history_window(jobs(), now, 10, false);
        assert_eq!(ids(&kept), ["working", "a", "b", "c"]);
        assert_eq!(edge, start);
        // A limit leaves the oldest out: the edge moves to the oldest kept.
        let (kept, edge) = history_window(jobs(), now, 2, false);
        assert_eq!(ids(&kept), ["working", "a", "b"]);
        assert_eq!(Some(edge), ago(5));
        // An answer that held part of the history moves it the same way.
        let (_, edge) = history_window(jobs(), now, 10, true);
        assert_eq!(Some(edge), ago(30));
        // Never before the window's start.
        let (_, edge) = history_window(vec![finished("old", ago(24 * 8))], now, 10, true);
        assert_eq!(edge, start);
    }

    /// Each type's adapter is made only once it can be asked. Every one adds a release in one
    /// declared action. A torrent client removes a download in another.
    #[test]
    fn an_adapter_is_made_per_configured_client_and_each_can_add() {
        let out = Outbound::with_transport(
            Allowlist::default(),
            crate::core::outbound::recorded::Recorded::new(),
        );
        for kind in ClientKind::ALL {
            let config = |url: Option<&str>, secret: Option<&str>| DownloadClientConfig {
                id: kind.as_str().to_string(),
                kind,
                url: url.map(str::to_string),
                user: None,
                secret: secret.map(str::to_string),
            };
            let made = adapter(&config(Some("http://10.0.0.62:9000"), Some("s")), &out)
                .unwrap_or_else(|| panic!("{}", kind.as_str()));
            assert_eq!((made.id(), made.kind()), (kind.as_str(), kind.as_str()));
            assert_eq!(
                made.protocol() == super::super::Protocol::Usenet,
                kind.usenet()
            );
            assert!(adapter(&config(None, Some("s")), &out).is_none());
            // Deluge and SABnzbd need their secret; the others can run without one.
            let bare = adapter(&config(Some("http://10.0.0.62:9000"), None), &out);
            assert_eq!(
                bare.is_some(),
                !matches!(kind, ClientKind::Deluge | ClientKind::Sabnzbd),
                "{}",
                kind.as_str()
            );
            assert!(made.adds(), "{}", kind.as_str());
            assert_eq!(made.removes(), !kind.usenet(), "{}", kind.as_str());
            let declared: Vec<&str> = actions(kind).iter().map(|a| a.id).collect();
            let mut acts: Vec<&str> = calls(kind).acts.iter().map(|a| a.action).collect();
            acts.dedup();
            let expected: &[&str] = if kind.usenet() {
                &["grab"]
            } else {
                &["grab", "remove-download"]
            };
            assert_eq!(
                (declared.as_slice(), acts.as_slice()),
                (expected, expected),
                "{}",
                kind.as_str()
            );
        }
    }
}
