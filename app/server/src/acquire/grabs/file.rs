//! The file behind a release's link, fetched by Singularr and handed to the download client. The
//! client needs no way to the indexer then: one behind a VPN has none to an indexer manager in
//! the house, and a link that asks for the manager's key never leaves Singularr.
//!
//! - **The way out.** One GET of the address, as a target made for this one call
//!   ([`Target::read`]), sent only to addresses judged here: public ones, and the one where the
//!   release's own source answers. A link to anything else in the house is not followed. Each
//!   redirect is judged again, [`HOPS`] at most; one that ends at a magnet gives the magnet.
//! - **What it takes.** Bytes that are a torrent, or an NZB, by what they say
//!   (`singularr_core::torrent`). A web page or an error is the indexer's no, and the client is
//!   never given it.
//! - **Where Singularr has no way.** The link goes to the client as it is, which may have one: a
//!   tracker that answers the client's network alone.

use crate::core::outbound::{OutRequest, Outbound, Target, short_reason};
use crate::notify::address;
use reqwest::Url;
use singularr_core::torrent::{self, ReleaseFile};
use singularr_sdk::indexers::ReleaseLink;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

/// What these calls are logged, counted and paced as.
const LABEL: &str = "release-file";
/// Redirects followed from a link to its file.
const HOPS: usize = 5;
/// The largest file taken. An NZB of a whole season is some megabytes.
const LARGEST: usize = 32 << 20;
/// How long the way from the link to its file may take. An indexer manager asks its indexer first.
const WITHIN: Duration = Duration::from_secs(60);

/// What the link of a release led to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fetched {
    /// The file, a torrent's with its info hash.
    File {
        bytes: Vec<u8>,
        info_hash: Option<String>,
    },
    /// A magnet, with the info hash it names.
    Magnet {
        url: String,
        info_hash: Option<String>,
    },
    /// Singularr has no way there. The client may have one.
    NoWay,
    /// The indexer's no, in Singularr's words.
    No(String),
}

/// The file behind `link`, a release of `source`, which answers at `homes`. `key` names the call
/// while it is on its way: the act's own, so two never share one.
pub async fn fetch(
    out: &Outbound,
    (source, homes): (&str, &[Url]),
    torrent: bool,
    link: &str,
    key: &str,
) -> Fetched {
    let key = format!("{LABEL}:{key}");
    let waits = format!("{LABEL}:{source}");
    let way = follow(out, homes, torrent, link, (&key, &waits));
    let found = tokio::time::timeout(WITHIN, way).await;
    // Cut off or done: the address is listed for this call alone.
    out.targets().remove(&key);
    found.unwrap_or(Fetched::NoWay)
}

async fn follow(
    out: &Outbound,
    homes: &[Url],
    torrent: bool,
    link: &str,
    (key, waits): (&str, &str),
) -> Fetched {
    let no = |words: &str| Fetched::No(words.to_string());
    let Ok(mut url) = Url::parse(link) else {
        return Fetched::NoWay;
    };
    for _ in 0..=HOPS {
        if url.scheme() == "magnet" {
            return match ReleaseLink::new(url.as_str(), true, None).filter(|_| torrent) {
                Some(magnet) => Fetched::Magnet {
                    info_hash: magnet.info_hash,
                    url: magnet.url,
                },
                None => no("The link leads to no file"),
            };
        }
        url.set_fragment(None);
        let Some(addrs) = addresses(out, homes, &url).await else {
            return Fetched::NoWay;
        };
        let Ok(target) = Target::read(LABEL, url.as_str()) else {
            return Fetched::NoWay;
        };
        out.targets().put(key, target.waiting_as(waits));
        let req = OutRequest::get(url.as_str())
            .header(
                "Accept",
                "application/x-bittorrent, application/x-nzb, */*;q=0.5",
            )
            .timeout(WITHIN);
        let res = match out.send_pinned(req, &addrs, key).await {
            Ok(res) => res,
            Err(e) if short_reason(&e.to_string()) == Some("Answer too large") => {
                return no("The file is too large");
            }
            Err(_) => return Fetched::NoWay,
        };
        match res.status {
            200..=299 if res.body.len() > LARGEST => return no("The file is too large"),
            200..=299 => return taken(res.body, torrent),
            301 | 302 | 303 | 307 | 308 => {
                let next = res.header("location").and_then(|to| url.join(to).ok());
                match next {
                    Some(next) => url = next,
                    None => return no("The link leads to no file"),
                }
            }
            401 | 403 => return no("The indexer refused the download"),
            404 | 410 => return no("The indexer no longer has the file"),
            429 => return no("The indexer allows no more downloads now"),
            status => return Fetched::No(format!("The indexer answered with an error ({status})")),
        }
    }
    no("The link leads to no file")
}

/// What these bytes are to a client of the release's protocol.
fn taken(bytes: Vec<u8>, torrent: bool) -> Fetched {
    match (torrent::release_file(&bytes), torrent) {
        (Some(ReleaseFile::Torrent { info_hash }), true) => Fetched::File { bytes, info_hash },
        (Some(ReleaseFile::Nzb), false) => {
            // The clients read an NZB from its first `<`.
            let start = torrent::nzb_start(&bytes).unwrap_or_default();
            Fetched::File {
                bytes: bytes[start..].to_vec(),
                info_hash: None,
            }
        }
        (_, true) => Fetched::No("The indexer sent no torrent file".to_string()),
        (_, false) => Fetched::No("The indexer sent no NZB".to_string()),
    }
}

/// Where the call to `url` may go: every address of its host, when each is public or one where the
/// release's own source answers, at the source's port or a web server's. `None` otherwise.
async fn addresses(out: &Outbound, homes: &[Url], url: &Url) -> Option<Vec<SocketAddr>> {
    let found = resolved(out, url).await?;
    if found.iter().all(|a| address::public(a.ip())) {
        return Some(found);
    }
    for home in homes {
        let port = home.port_or_known_default()?;
        let same_port = |a: &SocketAddr| a.port() == port || matches!(a.port(), 80 | 443);
        let Some(at) = resolved(out, home).await else {
            continue;
        };
        if found
            .iter()
            .all(|a| same_port(a) && at.iter().any(|home| home.ip() == a.ip()))
        {
            return Some(found);
        }
    }
    None
}

/// The addresses of a URL's host. `None` for a URL of no web address and a name that is unknown.
async fn resolved(out: &Outbound, url: &Url) -> Option<Vec<SocketAddr>> {
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let host = url.host_str()?;
    let port = url.port_or_known_default()?;
    let literal: Result<IpAddr, _> = host.trim_matches(['[', ']']).parse();
    match literal {
        Ok(ip) => Some(vec![SocketAddr::new(ip, port)]),
        Err(_) => {
            let found = out.resolve(host, port).await.ok()?;
            (!found.is_empty()).then_some(found)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::outbound::recorded::Recorded;
    use crate::core::outbound::{Allowlist, Calls, Method};
    use std::sync::Arc;

    const TORRENT: &str = "d8:announce20:http://tracker.test/4:infod6:lengthi12e4:name9:Movie.mkv12:piece lengthi16384e6:pieces20:aaaaaaaaaaaaaaaaaaaaee";
    const PROWLARR: &str = "http://prowlarr.home.test:9696";
    const LINK: &str = "http://prowlarr.home.test:9696/2/download?apikey=K3Y&link=abc&file=Some";

    /// An installation whose Prowlarr answers in the house.
    fn out(recorded: &Arc<Recorded>) -> Outbound {
        recorded.resolves("prowlarr.home.test", &["10.0.0.9"]);
        let mut allow = Allowlist::default();
        allow
            .allow_integration(
                "prowlarr",
                PROWLARR,
                Calls::default().get("/api/v1/indexer"),
            )
            .unwrap();
        Outbound::with_transport(allow, recorded.clone())
    }

    async fn ask(out: &Outbound, torrent: bool, link: &str) -> Fetched {
        let homes = [Url::parse(PROWLARR).unwrap()];
        fetch(out, ("prowlarr", &homes), torrent, link, "7").await
    }

    fn hash_of(found: &Fetched) -> Option<&str> {
        match found {
            Fetched::File { info_hash, .. } | Fetched::Magnet { info_hash, .. } => {
                info_hash.as_deref()
            }
            _ => None,
        }
    }

    #[tokio::test]
    async fn the_file_comes_from_the_source_itself_and_by_no_other_call() {
        let recorded = Arc::new(Recorded::default());
        let out = out(&recorded);
        recorded.answer(Method::Get, "/2/download", 200, TORRENT);
        let found = ask(&out, true, LINK).await;
        let Fetched::File { bytes, info_hash } = &found else {
            panic!("{found:?}");
        };
        assert_eq!(bytes, TORRENT.as_bytes());
        assert_eq!(info_hash.as_deref().map(str::len), Some(40));
        assert_eq!(
            recorded.pinned(),
            [(LINK.to_string(), vec!["10.0.0.9:9696".parse().unwrap()])]
        );
        // The address was listed for that one call: it is refused again, by its rule.
        assert!(out.targets().list().is_empty());
        let after = out.send(OutRequest::get(LINK)).await.unwrap_err();
        assert!(!after.to_string().contains("K3Y"), "{after}");
        assert_eq!(recorded.urls_seen().len(), 1);
    }

    #[tokio::test]
    async fn a_redirect_is_judged_again_and_may_end_at_a_magnet() {
        let recorded = Arc::new(Recorded::default());
        let out = out(&recorded);
        let hex = "9a0364b9e99bb480dd25e1f0284c8555aaaaaaaa";
        let magnet = format!("magnet:?xt=urn:btih:{hex}&dn=Some");
        recorded.answer_with(
            Method::Get,
            "/2/download",
            301,
            "",
            &[("location", &magnet)],
        );
        let found = ask(&out, true, LINK).await;
        assert_eq!(hash_of(&found), Some(hex.to_ascii_uppercase().as_str()));
        assert_eq!(
            ask(&out, false, LINK).await,
            Fetched::No("The link leads to no file".to_string()),
            "a usenet client takes no magnet"
        );

        // To a tracker outside, by a relative link there too.
        recorded.answer_with(
            Method::Get,
            "/3/download",
            302,
            "",
            &[("location", "https://tracker.test/get?id=7")],
        );
        recorded.answer_with(
            Method::Get,
            "/get?id=7",
            302,
            "",
            &[("location", "/file/7#x")],
        );
        recorded.answer(Method::Get, "/file/7", 200, TORRENT);
        let found = ask(&out, true, &LINK.replace("/2/", "/3/")).await;
        assert!(matches!(found, Fetched::File { .. }), "{found:?}");
        let last = recorded.pinned().pop().unwrap();
        assert_eq!(last.0, "https://tracker.test/file/7");
        assert_eq!(last.1, ["203.0.113.1:443".parse().unwrap()]);

        // One that leads round in a circle ends.
        recorded.answer_with(Method::Get, "/round", 302, "", &[("location", "/round")]);
        assert_eq!(
            ask(&out, true, "https://tracker.test/round").await,
            Fetched::No("The link leads to no file".to_string())
        );
    }

    #[tokio::test]
    async fn nothing_else_in_the_house_is_asked() {
        let recorded = Arc::new(Recorded::default());
        let out = out(&recorded);
        recorded.resolves("router.home.test", &["10.0.0.1"]);
        recorded.resolves("split.test", &["203.0.113.7", "10.0.0.1"]);
        for link in [
            "http://10.0.0.1/reboot",
            "http://router.home.test/reboot",
            "http://127.0.0.1:7300/api/v1/system",
            "http://[::1]/",
            "http://169.254.169.254/latest/meta-data",
            // Another service on the source's own machine.
            "http://10.0.0.9:8096/System/Restart",
            // One address of two lies in the house.
            "http://split.test/file",
            "ftp://tracker.test/file",
            "file:///etc/passwd",
            "no address",
        ] {
            assert_eq!(ask(&out, true, link).await, Fetched::NoWay, "{link}");
        }
        assert!(recorded.urls_seen().is_empty());
        // A redirect leads there no more than a link does.
        recorded.answer_with(
            Method::Get,
            "/2/download",
            302,
            "",
            &[("location", "http://10.0.0.1/reboot")],
        );
        assert_eq!(ask(&out, true, LINK).await, Fetched::NoWay);
        assert_eq!(recorded.urls_seen().len(), 1);
        // The source behind the house's own web server, at the same machine.
        recorded.resolves("indexers.home.test", &["10.0.0.9"]);
        recorded.answer(Method::Get, "indexers.home.test/2/download", 200, TORRENT);
        let behind = ask(&out, true, "https://indexers.home.test/2/download").await;
        assert!(matches!(behind, Fetched::File { .. }), "{behind:?}");
    }

    #[tokio::test]
    async fn what_is_no_file_of_the_release_is_the_indexer_s_no() {
        let recorded = Arc::new(Recorded::default());
        let out = out(&recorded);
        let nzb = "\u{feff}<?xml version=\"1.0\"?><nzb></nzb>";
        for (status, body, torrent, words) in [
            (
                200,
                "<html>Log in</html>",
                true,
                "The indexer sent no torrent file",
            ),
            (200, nzb, true, "The indexer sent no torrent file"),
            (200, TORRENT, false, "The indexer sent no NZB"),
            (403, "", true, "The indexer refused the download"),
            (410, "", true, "The indexer no longer has the file"),
            (500, "", true, "The indexer answered with an error (500)"),
            (429, "", true, "The indexer allows no more downloads now"),
        ] {
            recorded.answer(Method::Get, "/2/download", status, body);
            assert_eq!(
                ask(&out, torrent, LINK).await,
                Fetched::No(words.to_string()),
                "{status}"
            );
        }
        recorded.answer(Method::Get, "/2/download", 200, nzb);
        let Fetched::File { bytes, info_hash } = ask(&out, false, LINK).await else {
            panic!("an NZB");
        };
        assert!(bytes.starts_with(b"<?xml") && info_hash.is_none());
        // No answer: the client may have a way.
        recorded.fail_once(Method::Get, "/2/download", "connection refused");
        assert_eq!(ask(&out, true, LINK).await, Fetched::NoWay);
    }
}
