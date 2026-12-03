use super::*;

fn query(movie: bool) -> IndexerQuery {
    IndexerQuery {
        indexer: 1,
        text: "North Road S01E02".into(),
        title: "North Road".into(),
        year: Some(2020),
        episode: (!movie).then_some((1, 2)),
        tmdb: 42,
        tvdb: Some(35),
        imdb: Some(123),
        movie,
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
    <item><title>B</title><guid>two</guid></item></channel></rss>"#,1).unwrap();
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
        offers(br#"<error code="100"/>"#, 4),
        Err(EngineError::Login { .. })
    ));
    assert!(offers(b"<html/>", 4).is_err());
    assert!(
        offers(b"<rss><channel/></rss>", 4)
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
