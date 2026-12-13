use serde::Deserialize;
use sha2::{Digest, Sha256};
use singularr_sdk::{
    http::QueryEndpoint,
    indexers::{IndexerOffer, IndexerPage, IndexerQuery, ReleaseLink},
    kinds::EngineError,
};
use std::collections::HashSet;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireOffer {
    indexer_id: i64,
    guid: Option<String>,
    title: Option<String>,
    size: Option<u64>,
    tmdb_id: Option<i64>,
    tvdb_id: Option<i64>,
    imdb_id: Option<i64>,
    indexer_flags: Option<Vec<String>>,
    protocol: Option<String>,
    download_url: Option<String>,
    magnet_url: Option<String>,
    info_hash: Option<String>,
}

fn decode(body: &[u8], indexer: i64, limit: usize) -> Result<IndexerPage, EngineError> {
    let rows: Vec<WireOffer> = serde_json::from_slice(body).map_err(|_| EngineError::Decode {
        engine: "Prowlarr".into(),
        what: "release search",
        message: "Unexpected search response".into(),
    })?;
    let mut seen = HashSet::new();
    let mut page = IndexerPage::default();
    for row in rows {
        let Some(name) = row.title.filter(|n| {
            !n.trim().is_empty() && n.len() <= 1000 && !n.chars().any(char::is_control)
        }) else {
            continue;
        };
        let Some(guid) = row.guid.filter(|g| !g.is_empty()) else {
            continue;
        };
        // The guid can be an address with a key in it: the offer is named by its hash.
        let item_key = hex::encode(Sha256::digest(guid.as_bytes()));
        if row.indexer_id != indexer || !seen.insert(guid) {
            continue;
        }
        if page.offers.len() == limit {
            page.omitted += 1;
            continue;
        }
        // The link a download client fetches: a torrent's magnet first (it names its hash),
        // else the download address Prowlarr gives. Never part of the evidence.
        let torrent = row.protocol.as_deref() == Some("torrent");
        let usenet = row.protocol.as_deref() == Some("usenet");
        let address = if torrent {
            row.magnet_url
                .as_deref()
                .filter(|u| !u.trim().is_empty())
                .or(row.download_url.as_deref())
        } else if usenet {
            row.download_url.as_deref()
        } else {
            None
        };
        let link = address.and_then(|u| ReleaseLink::new(u, torrent, row.info_hash.as_deref()));
        page.offers.push(IndexerOffer {
            link,
            item_key,
            published: None,
            attributes: Default::default(),
            name,
            size: row.size.filter(|n| *n > 0),
            tmdb: row.tmdb_id.filter(|n| *n > 0),
            tvdb: row.tvdb_id.filter(|n| *n > 0),
            imdb: row.imdb_id.filter(|n| *n > 0),
            flags: row.indexer_flags,
        });
    }
    Ok(page)
}

pub(super) async fn lookup(
    endpoint: &dyn QueryEndpoint,
    query: &IndexerQuery,
) -> Result<IndexerPage, EngineError> {
    let reply = endpoint
        .get(&[
            ("type", "search".into()),
            ("query", query.text.clone()),
            (
                "categories",
                if query.movie { "2000" } else { "5000" }.into(),
            ),
            ("indexerIds", query.indexer.to_string()),
            ("limit", query.limit.to_string()),
        ])
        .await?;
    decode(&reply.body, query.indexer, query.limit)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn enforces_limit_and_source_and_deduplicates_before_counting() {
        let mut rows = Vec::new();
        for (source, id) in [(2, 0), (1, 1), (1, 1), (1, 2), (1, 3)] {
            rows.push(serde_json::json!({"indexerId":source,"guid":format!("private/{id}"),"title":format!("Example {id}"),"tmdbId":0,"indexerFlags":["FreeLeech"],"downloadUrl":"unused"}));
        }
        let page = decode(&serde_json::to_vec(&rows).unwrap(), 1, 2).unwrap();
        assert_eq!(page.offers.len(), 2);
        assert_eq!(page.omitted, 1);
        assert_eq!(page.offers[0].tmdb, None);
        assert_eq!(page.offers[0].flags.as_ref().unwrap(), &["FreeLeech"]);
        assert_eq!(page.offers[1].name, "Example 2");
        // An address that is no link is none; the offer is named by its guid's hash.
        assert!(page.offers[0].link.is_none());
        assert_eq!(page.offers[0].item_key.len(), 64);
        assert!(!page.offers[0].item_key.contains("private"));
    }

    /// A torrent offers its magnet, a usenet release its download address. Neither is evidence.
    #[test]
    fn each_offer_keeps_its_link_beside_it() {
        let hash = "C12FE1C06BBA254A9DC9F519B335AA7C1367A88A";
        let rows = serde_json::json!([
            {"indexerId":1,"guid":"t","title":"Torrent","protocol":"torrent","infoHash":hash,
             "downloadUrl":"http://prowlarr.example/1/download?apikey=K3Y","magnetUrl":""},
            {"indexerId":1,"guid":"u","title":"Usenet","protocol":"usenet",
             "downloadUrl":"http://prowlarr.example/1/download?apikey=K3Y&file=u"},
            {"indexerId":1,"guid":"x","title":"Unknown","downloadUrl":"http://prowlarr.example/x"}
        ]);
        let page = decode(&serde_json::to_vec(&rows).unwrap(), 1, 10).unwrap();
        let torrent = page.offers[0].link.as_ref().unwrap();
        assert_eq!(
            (torrent.protocol.as_str(), torrent.info_hash.as_deref()),
            ("torrent", Some(hash))
        );
        let usenet = page.offers[1].link.as_ref().unwrap();
        assert_eq!(
            (usenet.protocol.as_str(), usenet.info_hash.as_deref()),
            ("usenet", None)
        );
        assert!(page.offers[2].link.is_none());
        let evidence = serde_json::to_string(&page.offers).unwrap();
        assert!(!evidence.contains("K3Y"), "{evidence}");
    }
}
