//! Read a configured Torznab or Newznab feed directly. Only discovery and search calls are admitted.
use roxmltree::{Document, Node, ParsingOptions};
use sha2::{Digest, Sha256};
use singularr_sdk::{
    async_trait,
    http::{Calls, QueryEndpoint},
    indexers::{
        Indexer, IndexerInventory, IndexerOffer, IndexerPage, IndexerPreferences, IndexerQuery,
        IndexerSource, ReleaseLink, SearchBy, SearchIds, SearchShape,
    },
    kinds::EngineError,
    numbers::at_tmdb,
};
use std::{
    collections::HashSet,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;

pub struct Registration {
    pub calls: fn(&str) -> Calls,
    pub connect: fn(String, String, bool, Arc<dyn QueryEndpoint>) -> Feed,
}

pub const REGISTRATION: Registration = Registration {
    calls,
    connect: Feed::new,
};

pub fn calls(path: &str) -> Calls {
    Calls::default()
        .get_only(path, "t", &["caps"], &["apikey"])
        .get_only(path, "t", &["announcements"], &["since", "limit"])
        .get_only(
            path,
            "t",
            &["search", "movie", "tvsearch"],
            &[
                "apikey", "q", "cat", "limit", "offset", "season", "ep", "imdbid", "tvdbid",
                "tmdbid", "year", "sgopt",
            ],
        )
}

#[derive(Clone, Default)]
struct Mode {
    available: Option<bool>,
    params: Vec<String>,
}
impl Mode {
    fn has(&self, p: &str) -> bool {
        self.available == Some(true) && self.params.iter().any(|a| a == p)
    }
    fn identifier(&self, q: &IndexerQuery) -> Option<(&'static str, String)> {
        if self.has("tmdbid")
            && let Some(id) = at_tmdb(q.tmdb)
        {
            return Some(("tmdbid", id.to_string()));
        }
        if self.has("tvdbid")
            && let Some(id) = q.tvdb
        {
            return Some(("tvdbid", id.to_string()));
        }
        if self.has("imdbid")
            && let Some(id) = q.imdb
        {
            return Some(("imdbid", format!("{id:07}")));
        }
        None
    }
    /// The numbers it can search by.
    fn ids(&self) -> SearchIds {
        SearchIds {
            imdb: self.has("imdbid"),
            tmdb: self.has("tmdbid"),
            tvdb: self.has("tvdbid"),
        }
    }
    fn identity(&self) -> bool {
        ["q", "imdbid", "tmdbid", "tvdbid"]
            .iter()
            .any(|p| self.has(p))
    }
}
#[derive(Clone)]
struct Caps {
    generic: Mode,
    movie: Mode,
    tv: Mode,
    movie_cat: bool,
    tv_cat: bool,
    max: usize,
}
impl Caps {
    // A missing search declaration does not establish that the feed refuses
    // the scope. A usable generic search can still establish support.
    fn supports(&self, movie: bool) -> Option<bool> {
        let (mode, category) = if movie {
            (&self.movie, self.movie_cat)
        } else {
            (&self.tv, self.tv_cat)
        };
        if self.generic.has("q") && category {
            return Some(true);
        }
        mode.available
            .map(|_| mode.identity() && (movie || (mode.has("season") && mode.has("ep"))))
    }
    fn params(&self, q: &IndexerQuery, prefer_ids: bool) -> Option<Vec<(&'static str, String)>> {
        let mode = if q.movie { &self.movie } else { &self.tv };
        let mut out = vec![("limit", q.limit.min(self.max).max(1).to_string())];
        if mode.identity() && (q.movie || (mode.has("season") && mode.has("ep"))) {
            let id = if prefer_ids { mode.identifier(q) } else { None };
            let selector = id.or_else(|| mode.has("q").then(|| ("q", q.title.clone())));
            if let Some(id) = selector {
                out.push(("t", if q.movie { "movie" } else { "tvsearch" }.into()));
                out.push(id);
                if let Some((s, e)) = q.episode {
                    out.push(("season", s.to_string()));
                    if !q.season {
                        out.push(("ep", e.to_string()));
                    }
                }
                if q.movie
                    && mode.has("year")
                    && let Some(year) = q.year
                {
                    out.push(("year", year.to_string()));
                }
                return Some(out);
            }
        }
        if self.generic.has("q") && if q.movie { self.movie_cat } else { self.tv_cat } {
            out.extend([
                ("t", "search".into()),
                ("cat", if q.movie { "2000" } else { "5000" }.into()),
                ("q", q.text.clone()),
            ]);
            return Some(out);
        }
        None
    }
}
fn invalid(what: &'static str) -> EngineError {
    EngineError::Decode {
        engine: "Indexer".into(),
        what,
        message: "Unexpected indexer response".into(),
    }
}
fn xml(body: &[u8]) -> Result<Document<'_>, EngineError> {
    let text = std::str::from_utf8(body).map_err(|_| invalid("XML"))?;
    let doc = Document::parse_with_options(
        text,
        ParsingOptions {
            nodes_limit: 180_000,
            ..Default::default()
        },
    )
    .map_err(|_| invalid("XML"))?;
    let root = doc.root_element();
    if root.has_tag_name("error") {
        return Err(match root.attribute("code") {
            Some("100" | "101" | "102" | "910") => EngineError::Login {
                engine: "Indexer".into(),
                message: "API key refused".into(),
            },
            Some("500" | "429") => EngineError::RateLimited { seconds: 60 },
            _ => invalid("API error"),
        });
    }
    Ok(doc)
}
fn child<'a, 'b>(n: Node<'a, 'b>, tag: &str) -> Option<Node<'a, 'b>> {
    n.children().find(|c| c.has_tag_name(tag))
}
fn capabilities(body: &[u8]) -> Result<Caps, EngineError> {
    let doc = xml(body)?;
    let root = doc.root_element();
    let searching = child(root, "searching")
        .filter(|_| root.has_tag_name("caps"))
        .ok_or_else(|| invalid("capabilities"))?;
    let mode = |tag| {
        child(searching, tag).map_or_else(Mode::default, |n| Mode {
            available: match n.attribute("available") {
                Some(v) if v.eq_ignore_ascii_case("yes") => Some(true),
                Some(v) if v.eq_ignore_ascii_case("no") => Some(false),
                _ => None,
            },
            params: n
                .attribute("supportedParams")
                .unwrap_or("q")
                .split(',')
                .map(|p| p.trim().to_ascii_lowercase())
                .collect(),
        })
    };
    let categories = child(root, "categories");
    let allows = |group: u32| {
        categories.is_none_or(|cats| {
            cats.descendants().filter(|c| c.is_element()).any(|c| {
                c.attribute("id")
                    .and_then(|v| v.parse::<u32>().ok())
                    .is_some_and(|v| v / 1000 == group)
            })
        })
    };
    Ok(Caps {
        generic: mode("search"),
        movie: mode("movie-search"),
        tv: mode("tv-search"),
        movie_cat: allows(2),
        tv_cat: allows(5),
        max: child(root, "limits")
            .and_then(|n| n.attribute("max"))
            .and_then(|s| s.parse().ok())
            .filter(|v| *v > 0)
            .unwrap_or(100),
    })
}
/// The offers of a feed's answer. Each keeps its link for a download client beside it, never in
/// its evidence: a torrent's magnet first (it names its hash), else its enclosure, else its link.
fn offers(body: &[u8], limit: usize, torrent: bool) -> Result<IndexerPage, EngineError> {
    let doc = xml(body)?;
    let root = doc.root_element();
    let channel = child(root, "channel")
        .filter(|_| root.has_tag_name("rss"))
        .ok_or_else(|| invalid("RSS feed"))?;
    let mut seen = HashSet::new();
    let mut page = IndexerPage::default();
    for item in channel.children().filter(|i| i.has_tag_name("item")) {
        let field = |tag| {
            child(item, tag)
                .and_then(|n| n.text())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        };
        let attr = |key: &str| {
            item.children()
                .filter(|n| n.is_element() && n.tag_name().name() == "attr")
                .find(|n| {
                    n.attribute("name")
                        .is_some_and(|v| v.eq_ignore_ascii_case(key))
                })
                .and_then(|n| n.attribute("value"))
        };
        let Some(name) =
            field("title").filter(|s| s.len() <= 1000 && !s.chars().any(char::is_control))
        else {
            page.malformed += 1;
            continue;
        };
        let Some(identity) = field("guid")
            .or_else(|| field("link"))
            .or_else(|| child(item, "enclosure").and_then(|n| n.attribute("url")))
        else {
            page.malformed += 1;
            continue;
        };
        if !seen.insert(identity) {
            continue;
        }
        if page.offers.len() >= limit {
            page.omitted += 1;
            continue;
        }
        let number = |key| {
            attr(key)
                .and_then(|s| s.trim_start_matches("tt").parse::<i64>().ok())
                .filter(|n| *n > 0)
        };
        let size = attr("size")
            .or_else(|| field("size"))
            .or_else(|| child(item, "enclosure").and_then(|n| n.attribute("length")))
            .and_then(|s| s.parse().ok());
        let flags = attr("downloadvolumefactor")
            .and_then(|s| s.parse::<f64>().ok())
            .filter(|f| f.is_finite() && *f >= 0.)
            .map(|f| {
                if f == 0. {
                    vec!["FreeLeech".into()]
                } else {
                    vec![]
                }
            });
        let attributes = [
            "seeders",
            "peers",
            "grabs",
            "minimumratio",
            "minimumseedtime",
            "downloadvolumefactor",
            "uploadvolumefactor",
            "category",
            "releasegroup",
            "language",
            "indexerflags",
        ]
        .into_iter()
        .filter_map(|key| {
            let v = attr(key)?.trim();
            (!v.is_empty()
                && v.len() <= 160
                && !v.chars().any(char::is_control)
                && !v.contains("://"))
            .then(|| (key.to_owned(), v.to_owned()))
        })
        .collect();
        let magnet = attr("magneturl").filter(|u| {
            u.trim()
                .get(..7)
                .is_some_and(|s| s.eq_ignore_ascii_case("magnet:"))
        });
        let enclosure = child(item, "enclosure").and_then(|n| n.attribute("url"));
        let address = if torrent {
            magnet.or(enclosure).or_else(|| field("link"))
        } else {
            enclosure.or_else(|| field("link"))
        };
        let link = address.and_then(|u| ReleaseLink::new(u, torrent, attr("infohash")));
        page.offers.push(IndexerOffer {
            link,
            attributes,
            item_key: hex::encode(Sha256::digest(identity.as_bytes())),
            published: field("pubDate")
                .filter(|s| s.len() <= 80)
                .map(str::to_owned),
            name: name.into(),
            tmdb: number("tmdbid"),
            tvdb: number("tvdbid"),
            imdb: number("imdb").or_else(|| number("imdbid")),
            size,
            flags,
        });
    }
    if let Some(response) = child(channel, "response")
        && let (Some(offset), Some(total)) = (
            response
                .attribute("offset")
                .and_then(|v| v.parse::<usize>().ok()),
            response
                .attribute("total")
                .and_then(|v| v.parse::<usize>().ok()),
        )
    {
        page.has_more = Some(offset.saturating_add(seen.len()) < total)
    }
    Ok(page)
}

pub struct Feed {
    id: String,
    name: String,
    protocol: &'static str,
    endpoint: Arc<dyn QueryEndpoint>,
    caps: Mutex<Option<(Instant, Caps)>>,
    preferences: IndexerPreferences,
}
impl Feed {
    pub fn new(id: String, name: String, torrent: bool, endpoint: Arc<dyn QueryEndpoint>) -> Self {
        Self {
            id,
            name,
            protocol: if torrent { "torrent" } else { "usenet" },
            endpoint,
            caps: Mutex::new(None),
            preferences: Default::default(),
        }
    }
    pub fn with_preferences(mut self, preferences: IndexerPreferences) -> Self {
        self.preferences = preferences;
        self
    }
    fn torrent(&self) -> bool {
        self.protocol == "torrent"
    }
    fn search_params(
        &self,
        caps: &Caps,
        q: &IndexerQuery,
        prefer_ids: bool,
    ) -> Option<Vec<(&'static str, String)>> {
        let mut params = caps.params(q, prefer_ids)?;
        let ids = if q.movie {
            &self.preferences.movie_categories
        } else {
            &self.preferences.episode_categories
        };
        if !ids.is_empty() {
            params.retain(|(k, _)| *k != "cat");
            params.push((
                "cat",
                ids.iter().map(u32::to_string).collect::<Vec<_>>().join(","),
            ));
        }
        if !self.preferences.provider_options.is_empty() {
            params.push((
                "sgopt",
                self.preferences
                    .provider_options
                    .iter()
                    .map(|(k, v)| format!("{k}={v}"))
                    .collect::<Vec<_>>()
                    .join("|"),
            ));
        }
        Some(params)
    }
    async fn capabilities(&self) -> Result<Caps, EngineError> {
        let mut saved = self.caps.lock().await;
        if let Some((at, caps)) = &*saved
            && at.elapsed() < Duration::from_secs(600)
        {
            return Ok(caps.clone());
        }
        let reply = self.endpoint.get(&[("t", "caps".into())]).await?;
        let caps = capabilities(&reply.body)?;
        *saved = Some((Instant::now(), caps.clone()));
        Ok(caps)
    }
}
#[async_trait]
impl IndexerSource for Feed {
    fn id(&self) -> &str {
        &self.id
    }
    fn name(&self) -> &str {
        &self.name
    }
    fn preferences(&self) -> IndexerPreferences {
        self.preferences.clone()
    }
    async fn recent(&self, offset: usize, limit: usize) -> Result<IndexerPage, EngineError> {
        let params = [
            ("t", "search".to_string()),
            ("offset", offset.to_string()),
            ("limit", limit.to_string()),
        ];
        let reply = self.endpoint.get(&params).await?;
        offers(&reply.body, 2000, self.torrent())
    }
    async fn announcements(&self, since: i64, limit: usize) -> Result<IndexerPage, EngineError> {
        let reply = self
            .endpoint
            .get(&[
                ("t", "announcements".into()),
                ("since", since.to_string()),
                ("limit", limit.to_string()),
            ])
            .await?;
        let mut page = offers(&reply.body, 200, self.torrent())?;
        let xml = std::str::from_utf8(&reply.body).map_err(|_| invalid("announcement response"))?;
        let doc = Document::parse(xml).map_err(|_| invalid("announcement response"))?;
        let d = doc
            .descendants()
            .find(|n| n.has_tag_name("delivery"))
            .ok_or_else(|| invalid("announcement cursor"))?;
        let cursor = d
            .attribute("cursor")
            .and_then(|s| s.parse::<i64>().ok())
            .filter(|v| *v >= 0)
            .ok_or_else(|| invalid("announcement cursor"))?;
        let epoch = d
            .attribute("epoch")
            .filter(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or_else(|| invalid("announcement epoch"))?;
        let state = d
            .attribute("state")
            .filter(|s| matches!(*s, "Listening" | "Connecting" | "Disconnected"))
            .ok_or_else(|| invalid("announcement state"))?;
        page.delivery = Some(singularr_sdk::indexers::Delivery {
            cursor,
            epoch: epoch.into(),
            state: state.into(),
            gap: d.attribute("gap") == Some("1"),
        });
        Ok(page)
    }
    async fn inventory(&self) -> Result<IndexerInventory, EngineError> {
        let c = self.capabilities().await?;
        Ok(IndexerInventory {
            connector_id: self.id.clone(),
            profiles_available: true,
            status_available: true,
            indexers: vec![Indexer {
                id: 1,
                name: self.name.clone(),
                protocol: Some(self.protocol.into()),
                enabled: true,
                profile_known: true,
                movies: c.supports(true),
                shows: c.tv.available.filter(|v| *v).or_else(|| c.supports(false)),
                episodes: c.supports(false),
                unavailable_until: None,
                interactive: Some(true),
                automatic: Some(false),
                takes: SearchShape {
                    movie: c.movie.ids(),
                    episode: c.tv.ids(),
                    page: Some(c.max),
                },
            }],
        })
    }
    /// One page of a search by the title's numbers or by its words. A feed that takes one of the two
    /// alone answers the other with nothing, and is not asked.
    async fn search(&self, q: &IndexerQuery) -> Result<IndexerPage, EngineError> {
        let caps = self.capabilities().await?;
        let by_number = self
            .search_params(&caps, q, true)
            .filter(|p| !p.iter().any(|(k, _)| *k == "q"));
        let params = match q.by {
            SearchBy::Ids => by_number,
            SearchBy::Words => match self.search_params(&caps, q, false) {
                None if by_number.is_none() => {
                    return Err(invalid("search parameters for this title"));
                }
                words => words,
            },
        };
        let Some(mut params) = params else {
            return Ok(IndexerPage::default());
        };
        if q.offset > 0 {
            params.push(("offset", q.offset.to_string()));
        }
        let reply = self.endpoint.get(&params).await?;
        let mut page = offers(&reply.body, 2000, self.torrent())?;
        // A feed that does not say how many there are in all has more while its pages are full.
        let full = page.offers.len() + page.malformed >= q.limit.min(caps.max).max(1);
        page.has_more = page.has_more.or(Some(full));
        Ok(page)
    }
}

#[cfg(test)]
mod tests;
