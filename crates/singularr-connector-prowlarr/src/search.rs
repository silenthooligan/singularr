use serde::Deserialize;
use singularr_sdk::{
    http::QueryEndpoint,
    indexers::{IndexerOffer, IndexerPage, IndexerQuery},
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
        if row.indexer_id != indexer || !seen.insert(guid) {
            continue;
        }
        if page.offers.len() == limit {
            page.omitted += 1;
            continue;
        }
        page.offers.push(IndexerOffer {
            item_key: String::new(),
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
    }
}
