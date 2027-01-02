//! What a configured indexer can search and whether it can answer now.
use crate::{DateTime, Utc, async_trait, kinds::EngineError};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct IndexerInventory {
    pub connector_id: String,
    pub profiles_available: bool,
    pub status_available: bool,
    pub indexers: Vec<Indexer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Indexer {
    /// Scoped to this connector.
    pub id: i64,
    pub name: String,
    pub protocol: Option<String>,
    pub enabled: bool,
    pub profile_known: bool,
    pub movies: Option<bool>,
    pub shows: Option<bool>,
    /// Whether separate season and episode parameters are advertised.
    pub episodes: Option<bool>,
    pub unavailable_until: Option<DateTime<Utc>>,
    /// Effective eligibility, including current availability. None means unknown.
    pub interactive: Option<bool>,
    pub automatic: Option<bool>,
    /// How it takes a search. For the search alone, never part of the listed inventory.
    #[serde(skip)]
    pub takes: SearchShape,
}

/// The numbers an indexer can search by, as it declares them. One it does not declare is never sent:
/// Prowlarr answers such a search with an empty list.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SearchIds {
    pub imdb: bool,
    pub tmdb: bool,
    pub tvdb: bool,
}

/// How an indexer takes a search, as it declares it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SearchShape {
    /// The numbers of a movie.
    pub movie: SearchIds,
    /// The numbers of a show, with the season and the episode.
    pub episode: SearchIds,
    /// The most releases it gives at once.
    pub page: Option<usize>,
}

/// What a search names its title by.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SearchBy {
    /// The words of its name.
    #[default]
    Words,
    /// Its numbers at IMDb, TMDB and TVDB: those of the query that are set.
    Ids,
}

/// Operator preferences for one direct source. Defaults preserve existing installations.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct IndexerPreferences {
    pub priority: u8,
    pub interactive: bool,
    pub movies: bool,
    pub episodes: bool,
    pub timeout_seconds: Option<u16>,
    pub minimum_seeders: u32,
    pub movie_categories: Vec<u32>,
    pub episode_categories: Vec<u32>,
    pub tags: Vec<String>,
    pub provider_options: std::collections::BTreeMap<String, String>,
}
impl Default for IndexerPreferences {
    fn default() -> Self {
        Self {
            priority: 25,
            interactive: true,
            movies: true,
            episodes: true,
            timeout_seconds: None,
            minimum_seeders: 0,
            movie_categories: vec![],
            episode_categories: vec![],
            tags: vec![],
            provider_options: Default::default(),
        }
    }
}

/// A read-only lookup against one inventory entry, one page of its answer. Identifiers stay scoped to
/// its connector.
#[derive(Debug, Clone)]
pub struct IndexerQuery {
    pub indexer: i64,
    pub text: String,
    pub title: String,
    pub year: Option<i32>,
    pub episode: Option<(i32, i32)>,
    /// Every release of that episode's season, not of the episode alone.
    pub season: bool,
    pub tmdb: i64,
    pub tvdb: Option<i64>,
    pub imdb: Option<i64>,
    pub movie: bool,
    pub by: SearchBy,
    /// The releases of the pages before this one.
    pub offset: usize,
    /// The releases of one page. An indexer may send more: none of them is left out.
    pub limit: usize,
}

/// Public candidate evidence. Download addresses and tracker credentials stay with the connector.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct IndexerOffer {
    /// Opaque, source-scoped identity. Never store a download URL as evidence.
    pub item_key: String,
    pub published: Option<String>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub attributes: std::collections::BTreeMap<String, String>,
    pub name: String,
    pub size: Option<u64>,
    pub tmdb: Option<i64>,
    pub tvdb: Option<i64>,
    pub imdb: Option<i64>,
    pub flags: Option<Vec<String>>,
    /// Where a download client fetches the release. Never serialized: it can carry the
    /// indexer's key. Only the store of sealed links reads it.
    #[serde(skip)]
    pub link: Option<ReleaseLink>,
}

/// The longest link a download client is given.
pub const LINK_MAX: usize = 8192;

/// Where a download client fetches a release: an `http`, `https` or `magnet` address. It can
/// carry an indexer's key, so it is never serialized, its `Debug` leaves the address out, and
/// it reaches no log, event, error or answer.
#[derive(Clone, PartialEq, Eq)]
pub struct ReleaseLink {
    pub url: String,
    /// `torrent` or `usenet`.
    pub protocol: String,
    /// A torrent's info hash, 40 hexadecimal digits in upper case, when the indexer or the
    /// magnet names it.
    pub info_hash: Option<String>,
}

impl std::fmt::Debug for ReleaseLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReleaseLink")
            .field("protocol", &self.protocol)
            .field("info_hash", &self.info_hash)
            .finish_non_exhaustive()
    }
}

impl ReleaseLink {
    /// A link for this protocol, when the address is one a download client may be given. The
    /// info hash is the magnet's own, else the one the indexer names: a magnet names the torrent
    /// the client fetches, an indexer's word for it can be wrong.
    pub fn new(url: &str, torrent: bool, info_hash: Option<&str>) -> Option<ReleaseLink> {
        let url = url.trim();
        if !Self::accepted(url) || (!torrent && is_magnet(url)) {
            return None;
        }
        let info_hash = magnet_hash(url)
            .or_else(|| info_hash.and_then(normal_hash))
            .filter(|_| torrent);
        Some(ReleaseLink {
            url: url.to_string(),
            protocol: if torrent { "torrent" } else { "usenet" }.to_string(),
            info_hash,
        })
    }

    /// An `http`, `https` or `magnet` address of at most [`LINK_MAX`] bytes, with no space and
    /// no control character.
    pub fn accepted(url: &str) -> bool {
        let lower = url.get(..8).unwrap_or(url).to_ascii_lowercase();
        let scheme = lower.starts_with("http://")
            || lower.starts_with("https://")
            || lower.starts_with("magnet:?");
        scheme && url.len() <= LINK_MAX && !url.chars().any(|c| c.is_control() || c.is_whitespace())
    }
}

fn is_magnet(url: &str) -> bool {
    url.get(..7)
        .is_some_and(|s| s.eq_ignore_ascii_case("magnet:"))
}

/// An info hash as an indexer writes it: 40 hexadecimal digits, or 32 base32 characters. In
/// hexadecimal upper case.
pub fn normal_hash(text: &str) -> Option<String> {
    let text = text.trim();
    if text.len() == 40 && text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Some(text.to_ascii_uppercase());
    }
    if text.len() == 32 {
        return base32_hex(text);
    }
    None
}

/// The info hash a magnet names (`xt=urn:btih:`), in hexadecimal upper case.
pub fn magnet_hash(url: &str) -> Option<String> {
    if !is_magnet(url) {
        return None;
    }
    let query = url.split_once('?')?.1;
    query.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        if !key.eq_ignore_ascii_case("xt") {
            return None;
        }
        let rest = value
            .get(..9)
            .filter(|p| p.eq_ignore_ascii_case("urn:btih:"))?;
        normal_hash(&value[rest.len()..])
    })
}

/// 32 base32 characters (RFC 4648) as 40 hexadecimal digits in upper case.
fn base32_hex(text: &str) -> Option<String> {
    let mut bits: u64 = 0;
    let mut held = 0u32;
    let mut out = String::with_capacity(40);
    for c in text.bytes() {
        let v = match c.to_ascii_uppercase() {
            b @ b'A'..=b'Z' => b - b'A',
            b @ b'2'..=b'7' => b - b'2' + 26,
            _ => return None,
        };
        bits = (bits << 5) | u64::from(v);
        held += 5;
        while held >= 8 {
            held -= 8;
            out.push_str(&format!("{:02X}", (bits >> held) & 0xff));
        }
    }
    (out.len() == 40).then_some(out)
}

#[derive(Debug, Default)]
pub struct IndexerPage {
    pub offers: Vec<IndexerOffer>,
    pub omitted: usize,
    pub delivery: Option<Delivery>,
    /// Another page follows this one. None: the indexer does not say.
    pub has_more: Option<bool>,
    pub malformed: usize,
}
#[derive(Debug)]
pub struct Delivery {
    pub cursor: i64,
    pub epoch: String,
    pub state: String,
    pub gap: bool,
}

#[async_trait]
pub trait IndexerSource: Send + Sync {
    fn id(&self) -> &str;
    fn name(&self) -> &str {
        self.id()
    }
    fn preferences(&self) -> IndexerPreferences {
        IndexerPreferences::default()
    }
    /// The type of an indexer manager: a service with indexers of its own, which it sets for
    /// interactive and for automatic search. None: one direct source.
    fn manager(&self) -> Option<&'static str> {
        None
    }
    /// One provider page, in its advertised delivery order.
    async fn recent(&self, _offset: usize, _limit: usize) -> Result<IndexerPage, EngineError> {
        Err(EngineError::Decode {
            engine: self.name().into(),
            what: "recent releases",
            message: "Recent feed unavailable".into(),
        })
    }
    /// The newest movie and episode releases of one of its indexers.
    async fn newest(&self, _indexer: i64, _limit: usize) -> Result<IndexerPage, EngineError> {
        Err(EngineError::Decode {
            engine: self.name().into(),
            what: "newest releases",
            message: "Not available through this connector".into(),
        })
    }
    async fn announcements(&self, _since: i64, _limit: usize) -> Result<IndexerPage, EngineError> {
        Err(EngineError::Decode {
            engine: self.name().into(),
            what: "announcements",
            message: "No push adapter".into(),
        })
    }
    async fn inventory(&self) -> Result<IndexerInventory, EngineError>;
    async fn search(&self, query: &IndexerQuery) -> Result<IndexerPage, EngineError>;
}

#[cfg(test)]
mod link_tests {
    use super::*;

    #[test]
    fn a_link_is_http_https_or_magnet_and_names_its_hash() {
        let hex = "C12FE1C06BBA254A9DC9F519B335AA7C1367A88A";
        let magnet = format!("magnet:?xt=urn:btih:{}&dn=Some.Release", hex.to_lowercase());
        let link = ReleaseLink::new(&magnet, true, None).unwrap();
        assert_eq!(link.info_hash.as_deref(), Some(hex));
        assert_eq!(link.protocol, "torrent");
        // Base32 names the same hash.
        let b32 = "YEX6DQDLXISUVHOJ6UM3GNNKPQJWPKEK";
        assert_eq!(normal_hash(b32).as_deref(), Some(hex));
        assert_eq!(
            magnet_hash(&format!("magnet:?dn=x&XT=urn:BTIH:{b32}")).as_deref(),
            Some(hex)
        );
        // An address that is no magnet takes the indexer's word for its hash. A magnet's own
        // hash wins over the indexer's: the magnet names the torrent the client fetches.
        let named = ReleaseLink::new("https://indexer.example/dl/7?passkey=K3Y", true, Some(hex));
        assert_eq!(named.unwrap().info_hash.as_deref(), Some(hex));
        let misstated = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA1";
        let link = ReleaseLink::new(&magnet, true, Some(misstated)).unwrap();
        assert_eq!(link.info_hash.as_deref(), Some(hex));
        for refused in [
            "ftp://indexer.example/a.torrent",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "https://indexer.example/a b",
            "https://indexer.example/a\nb",
            "",
        ] {
            assert!(ReleaseLink::new(refused, true, None).is_none(), "{refused}");
        }
        // A usenet release has no magnet and no info hash.
        assert!(ReleaseLink::new(&magnet, false, None).is_none());
        let nzb = ReleaseLink::new(
            "https://indexer.example/api?t=get&id=7&apikey=K3Y",
            false,
            Some(hex),
        )
        .unwrap();
        assert_eq!(
            (nzb.protocol.as_str(), nzb.info_hash.as_deref()),
            ("usenet", None)
        );
        // The address never shows in a debug line.
        assert!(!format!("{nzb:?}").contains("K3Y"));
        let long = format!("https://indexer.example/{}", "h".repeat(LINK_MAX));
        assert!(ReleaseLink::new(&long, false, None).is_none());
    }

    /// The evidence of an offer never holds its link.
    #[test]
    fn an_offer_s_evidence_leaves_its_link_out() {
        let offer = IndexerOffer {
            item_key: "k".into(),
            published: None,
            attributes: Default::default(),
            name: "Some.Release".into(),
            size: None,
            tmdb: None,
            tvdb: None,
            imdb: None,
            flags: None,
            link: ReleaseLink::new("https://indexer.example/get?apikey=K3Y", false, None),
        };
        let evidence = serde_json::to_string(&offer).unwrap();
        assert!(
            !evidence.contains("K3Y") && !evidence.contains("link"),
            "{evidence}"
        );
        let back: IndexerOffer = serde_json::from_str(&evidence).unwrap();
        assert!(back.link.is_none());
    }
}
