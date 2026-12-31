use crate::unreadable;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use singularr_sdk::{
    DateTime, Utc,
    http::QueryEndpoint,
    indexers::{IndexerOffer, IndexerPage, IndexerQuery, ReleaseLink},
    kinds::EngineError,
};
use std::collections::HashSet;

/// Jackett's answer to a search: the releases, and how each indexer asked did.
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Answer {
    results: Vec<WireOffer>,
    indexers: Vec<Asked>,
}

#[derive(Deserialize)]
struct Asked {
    #[serde(rename = "ID")]
    id: Option<String>,
    /// 0 unknown, 1 failed, 2 answered.
    #[serde(rename = "Status")]
    status: u8,
}

/// Jackett's status of an indexer that answered.
const ANSWERED: u8 = 2;

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct WireOffer {
    tracker_id: Option<String>,
    guid: Option<String>,
    title: Option<String>,
    size: Option<i64>,
    #[serde(rename = "TMDb")]
    tmdb: Option<i64>,
    #[serde(rename = "TVDBId")]
    tvdb: Option<i64>,
    imdb: Option<i64>,
    link: Option<String>,
    magnet_uri: Option<String>,
    info_hash: Option<String>,
    /// How many share it.
    seeders: Option<i64>,
    publish_date: Option<String>,
    /// What of the download the tracker counts: 0 is a free one.
    download_volume_factor: Option<f64>,
}

/// An indexer's own word: what Jackett writes in its addresses.
pub(crate) fn is_word(text: &str) -> bool {
    (1..=100).contains(&text.len())
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// A release's date in UTC. Jackett writes the zone it runs in, or none.
fn published(text: &str) -> Option<String> {
    let at = DateTime::parse_from_rfc3339(text)
        .or_else(|_| DateTime::parse_from_rfc3339(&format!("{text}Z")))
        .ok()?
        .with_timezone(&Utc);
    // A release without a date carries the first day of the calendar.
    (at.timestamp() > 0).then(|| at.format("%Y-%m-%dT%H:%M:%SZ").to_string())
}

fn decode(body: &[u8], word: &str, limit: usize) -> Result<IndexerPage, EngineError> {
    let answer: Answer = serde_json::from_slice(body)
        .map_err(|_| unreadable("release search", "Unexpected search response"))?;
    // The words of the failure stay in Jackett: they can hold the indexer's address.
    match answer
        .indexers
        .iter()
        .find(|i| i.id.as_deref() == Some(word))
    {
        Some(asked) if asked.status == ANSWERED => {}
        Some(_) => {
            return Err(unreadable(
                "release search",
                "The indexer failed in Jackett",
            ));
        }
        None => {
            return Err(unreadable(
                "release search",
                "Jackett did not ask the indexer",
            ));
        }
    }
    let mut seen = HashSet::new();
    let mut page = IndexerPage::default();
    for row in answer.results {
        if row.tracker_id.as_deref() != Some(word) {
            continue;
        }
        let flags = row.download_volume_factor.map(|free| {
            if free == 0.0 {
                vec!["FreeLeech".to_string()]
            } else {
                Vec::new()
            }
        });
        let Some(name) = row.title.filter(|n| {
            !n.trim().is_empty() && n.len() <= 1000 && !n.chars().any(char::is_control)
        }) else {
            page.malformed += 1;
            continue;
        };
        let Some(guid) = row.guid.filter(|g| !g.is_empty()) else {
            page.malformed += 1;
            continue;
        };
        // The guid can be an address with a key in it: the offer is named by its hash.
        let item_key = hex::encode(Sha256::digest(guid.as_bytes()));
        if !seen.insert(guid) {
            continue;
        }
        if page.offers.len() == limit {
            page.omitted += 1;
            continue;
        }
        // The magnet first: it names the torrent's hash. Never part of the evidence.
        let link = [&row.magnet_uri, &row.link]
            .into_iter()
            .flatten()
            .find_map(|u| ReleaseLink::new(u, true, row.info_hash.as_deref()));
        let positive = |n: Option<i64>| n.filter(|n| *n > 0);
        page.offers.push(IndexerOffer {
            link,
            item_key,
            published: row.publish_date.as_deref().and_then(published),
            attributes: row
                .seeders
                .filter(|n| *n >= 0)
                .map(|n| ("seeders".to_string(), n.to_string()))
                .into_iter()
                .collect(),
            name,
            size: positive(row.size).map(|n| n.unsigned_abs()),
            tmdb: positive(row.tmdb),
            tvdb: positive(row.tvdb),
            imdb: positive(row.imdb),
            flags,
        });
    }
    Ok(page)
}

pub(super) async fn lookup(
    endpoint: &dyn QueryEndpoint,
    word: &str,
    query: &IndexerQuery,
) -> Result<IndexerPage, EngineError> {
    let reply = endpoint
        .get(&[
            ("Tracker[]", word.to_string()),
            (
                "Category[]",
                if query.movie { "2000" } else { "5000" }.into(),
            ),
            ("query", query.text.clone()),
        ])
        .await?;
    decode(&reply.body, word, query.limit)
}

/// The most releases one read of an indexer's newest keeps.
const MOST: usize = 500;

/// The newest movie and episode releases of one indexer: a search without words, which Jackett
/// answers with the indexer's latest page.
pub(super) async fn newest(
    endpoint: &dyn QueryEndpoint,
    word: &str,
    limit: usize,
) -> Result<IndexerPage, EngineError> {
    let reply = endpoint
        .get(&[
            ("Tracker[]", word.to_string()),
            ("Category[]", "2000".into()),
            ("Category[]", "5000".into()),
            ("query", String::new()),
        ])
        .await?;
    let mut page = decode(&reply.body, word, usize::MAX)?;
    page.offers.sort_by(|a, b| b.published.cmp(&a.published));
    page.offers.truncate(limit.clamp(1, MOST));
    Ok(page)
}
