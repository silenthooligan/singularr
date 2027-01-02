use super::*;

fn query(movie: bool) -> IndexerQuery {
    IndexerQuery {
        season: false,
        indexer: 1,
        text: "North Road S01E02".into(),
        title: "North Road".into(),
        year: Some(2020),
        episode: (!movie).then_some((1, 2)),
        tmdb: 42,
        tvdb: Some(35),
        imdb: Some(123),
        movie,
        by: SearchBy::Words,
        offset: 0,
        limit: 60,
    }
}
#[test]
fn queries_follow_advertised_ids_categories_and_limits() {
    let c=capabilities(br#"<caps><limits max="12"/><searching><search available="yes" supportedParams="q"/>
    <movie-search available="yes" supportedParams="imdbid,year"/><tv-search available="yes" supportedParams="tvdbid,season,ep"/></searching>
    <categories><category id="2000"/></categories></caps>"#).unwrap();
    let params = c.params(&query(true), true).unwrap();
    assert_eq!(
        params,
        vec![
            ("limit", "12".into()),
            ("t", "movie".into()),
            ("imdbid", "0000123".into()),
            ("year", "2020".into())
        ]
    );
    let params = c.params(&query(false), true).unwrap();
    assert!(params.contains(&("tvdbid", "35".into())) && params.contains(&("ep", "2".into())));
    let mut q = query(false);
    q.season = true;
    let params = c.params(&q, true).unwrap();
    assert!(params.contains(&("season", "1".into())) && !params.iter().any(|p| p.0 == "ep"));
    let mut q = query(false);
    q.tvdb = None;
    assert!(c.params(&q, true).is_none());
    let mut q = query(true);
    q.imdb = None;
    assert!(
        c.params(&q, true)
            .unwrap()
            .contains(&("cat", "2000".into()))
    );
}
#[test]
fn release_evidence_has_stable_identity_size_and_public_fields() {
    let page=offers(br#"<rss xmlns:n="urn:newznab"><channel>
    <item><title>A</title><guid>one</guid><n:attr name="imdb" value="tt0000020"/><n:attr name="downloadvolumefactor" value="0"/>
    <enclosure length="4096" url="private"/></item><item><title>A duplicate</title><guid>one</guid></item>
    <item><title>B</title><guid>two</guid></item></channel></rss>"#,1,false).unwrap();
    assert_eq!(page.omitted, 1);
    assert_eq!(page.offers.len(), 1);
    let a = &page.offers[0];
    assert_eq!(a.imdb, Some(20));
    assert_eq!(a.size, Some(4096));
    assert_eq!(a.flags.as_ref().unwrap(), &["FreeLeech"]);
}
#[test]
fn reports_api_errors_and_distinguishes_empty_rss() {
    assert!(matches!(
        offers(br#"<error code="100"/>"#, 4, true),
        Err(EngineError::Login { .. })
    ));
    assert!(offers(b"<html/>", 4, true).is_err());
    assert!(
        offers(b"<rss><channel/></rss>", 4, true)
            .unwrap()
            .offers
            .is_empty()
    );
}

#[test]
fn title_retry_preserves_the_exact_episode() {
    let c=capabilities(br#"<caps><searching><tv-search available="yes" supportedParams="tmdbid,q,season,ep"/></searching></caps>"#).unwrap();
    let q = query(false);
    let initial = c.params(&q, true).unwrap();
    let retry = c.params(&q, false).unwrap();
    assert!(initial.contains(&("tmdbid", "42".into())));
    assert!(retry.contains(&("q", "North Road".into())));
    assert!(retry.contains(&("season", "1".into())) && retry.contains(&("ep", "2".into())));
    assert!(!retry.iter().any(|(k, _)| *k == "tmdbid"));
}

/// A show TMDB has no record of is asked for by its other ids, and never by a number of ours.
#[test]
fn a_number_of_another_source_is_not_sent_as_tmdb_s() {
    let c=capabilities(br#"<caps><searching><tv-search available="yes" supportedParams="tmdbid,tvdbid,q,season,ep"/></searching></caps>"#).unwrap();
    let mut q = query(false);
    q.tmdb = singularr_sdk::numbers::Source::Tvdb(35).number();
    let params = c.params(&q, true).unwrap();
    assert!(params.contains(&("tvdbid", "35".into())), "{params:?}");
    assert!(!params.iter().any(|(k, _)| *k == "tmdbid"), "{params:?}");
}

/// Each offer keeps the link a download client fetches beside it, out of its evidence: a
/// torrent's magnet first, else its enclosure. A usenet offer takes no magnet. An address that is
/// no `http`, `https` or `magnet` one is no link.
#[test]
fn an_offer_keeps_its_link_out_of_its_evidence() {
    let hash = "C12FE1C06BBA254A9DC9F519B335AA7C1367A88A";
    let feed = format!(
        r#"<rss xmlns:t="urn:torznab"><channel>
    <item><title>Magnet</title><guid>m</guid><t:attr name="magneturl" value="magnet:?xt=urn:btih:{hash}"/>
    <enclosure url="https://tracker.example/dl/1?passkey=K3Y"/></item>
    <item><title>File</title><guid>f</guid><t:attr name="infohash" value="{}"/>
    <enclosure url="https://tracker.example/dl/2?passkey=K3Y"/></item>
    <item><title>None</title><guid>n</guid><link>ftp://tracker.example/3</link></item>
    </channel></rss>"#,
        hash.to_lowercase()
    );
    let page = offers(feed.as_bytes(), 10, true).unwrap();
    let links: Vec<_> = page.offers.iter().map(|o| o.link.clone()).collect();
    let magnet = links[0].as_ref().unwrap();
    assert!(magnet.url.starts_with("magnet:"));
    assert_eq!(magnet.info_hash.as_deref(), Some(hash));
    let file = links[1].as_ref().unwrap();
    assert!(file.url.ends_with("dl/2?passkey=K3Y"));
    assert_eq!(
        (file.protocol.as_str(), file.info_hash.as_deref()),
        ("torrent", Some(hash))
    );
    assert!(links[2].is_none());
    let shown = format!("{:?}", page.offers);
    assert!(
        !shown.contains("K3Y") && !shown.contains("magnet:"),
        "{shown}"
    );
    let usenet = offers(feed.as_bytes(), 10, false).unwrap();
    let nzb = usenet.offers[0].link.as_ref().unwrap();
    assert_eq!(
        (nzb.protocol.as_str(), nzb.info_hash.as_deref()),
        ("usenet", None)
    );
    assert!(nzb.url.starts_with("https://"));
}

#[test]
fn a_missing_scope_is_distinct_from_an_explicit_refusal() {
    let caps =
        capabilities(br#"<caps><searching><movie-search available="no"/></searching></caps>"#)
            .unwrap();
    assert_eq!(caps.supports(true), Some(false));
    assert_eq!(caps.supports(false), None);
    let caps = capabilities(br#"<caps><searching><movie-search/><tv-search available="yes" supportedParams="q"/></searching></caps>"#).unwrap();
    assert_eq!(caps.supports(true), None);
    assert_eq!(caps.supports(false), Some(false));
    let caps = capabilities(
        br#"<caps><searching><search available="yes" supportedParams="q"/></searching></caps>"#,
    )
    .unwrap();
    assert_eq!(caps.supports(true), Some(true));
    assert_eq!(caps.supports(false), Some(true));
}

/// A feed is asked one way at a time, by number or by words, and says whether more follows.
#[tokio::test]
async fn a_feed_answers_a_page_by_number_or_by_words() {
    struct Site(&'static str, std::sync::Mutex<Vec<String>>);
    #[singularr_sdk::async_trait]
    impl QueryEndpoint for Site {
        async fn get(
            &self,
            query: &[(&str, String)],
        ) -> Result<singularr_sdk::http::OutResponse, singularr_sdk::error::OutboundError> {
            let caps = query.iter().any(|(k, v)| *k == "t" && v == "caps");
            let body = if caps {
                format!(
                    r#"<caps><limits max="2"/><searching><movie-search available="yes" supportedParams="{}"/></searching></caps>"#,
                    self.0
                )
            } else {
                let asked: Vec<_> = query.iter().map(|(k, v)| format!("{k}={v}")).collect();
                self.1.lock().unwrap().push(asked.join("&"));
                "<rss><channel><item><title>A</title><guid>1</guid></item><item><title>B</title><guid>2</guid></item></channel></rss>".into()
            };
            Ok(singularr_sdk::http::OutResponse {
                status: 200,
                body: body.into_bytes(),
                headers: Vec::new(),
            })
        }
    }
    let feed = |takes| {
        let site = Arc::new(Site(takes, std::sync::Mutex::default()));
        (
            Feed::new("feed".into(), "Feed".into(), true, site.clone()),
            site,
        )
    };
    let ids = IndexerQuery {
        by: SearchBy::Ids,
        offset: 2,
        ..query(true)
    };
    let (both, site) = feed("q,imdbid");
    let takes = both.inventory().await.unwrap().indexers[0].takes;
    assert!(takes.movie.imdb && !takes.movie.tmdb);
    assert_eq!(takes.page, Some(2));
    // A full page: more follows.
    assert_eq!(both.search(&ids).await.unwrap().has_more, Some(true));
    both.search(&query(true)).await.unwrap();
    assert_eq!(
        *site.1.lock().unwrap(),
        [
            "limit=2&t=movie&imdbid=0000123&offset=2",
            "limit=2&t=movie&q=North Road"
        ]
    );
    // One way alone: the other is answered with nothing, and the feed is not asked.
    let (by_number, site) = feed("imdbid");
    assert!(
        by_number
            .search(&query(true))
            .await
            .unwrap()
            .offers
            .is_empty()
    );
    assert!(site.1.lock().unwrap().is_empty());
    let (by_words, site) = feed("q");
    assert!(by_words.search(&ids).await.unwrap().offers.is_empty());
    assert!(site.1.lock().unwrap().is_empty());
}
