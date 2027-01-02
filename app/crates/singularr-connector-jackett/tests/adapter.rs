//! The adapter over answers of Jackett's shape. Nothing here reaches a real service.

use serde_json::{Value, json};
use singularr_connector_jackett::{INDEXERS, Jackett, REGISTRATION, RESULTS, number};
use singularr_sdk::{
    async_trait,
    error::OutboundError,
    http::{OutResponse, QueryEndpoint},
    indexers::{IndexerQuery, IndexerSource, SearchBy},
    kinds::EngineError,
};
use std::sync::{Arc, Mutex};

const LISTED: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<indexers>
  <indexer id="tracker-b" configured="true">
    <title>Tracker B</title>
    <description>Private</description>
    <link>https://tracker-b.example/</link>
    <type>private</type>
    <caps>
      <searching>
        <search available="yes" supportedParams="q" />
        <tv-search available="yes" supportedParams="q,season,ep" />
        <movie-search available="yes" supportedParams="q,imdbid" />
      </searching>
    </caps>
  </indexer>
  <indexer id="1337x" configured="true">
    <title>A public one</title>
    <caps>
      <searching>
        <tv-search available="yes" supportedParams="q" />
        <movie-search available="no" supportedParams="q" />
      </searching>
    </caps>
  </indexer>
  <indexer id="unknown" configured="true"><title>Without words</title></indexer>
  <indexer id="other" configured="false"><title>Not set up</title></indexer>
</indexers>"#;

type Asked = Arc<Mutex<Vec<String>>>;

struct Endpoint(&'static str, Vec<u8>, Asked);

#[async_trait]
impl QueryEndpoint for Endpoint {
    async fn get(&self, params: &[(&str, String)]) -> Result<OutResponse, OutboundError> {
        let query: Vec<String> = params.iter().map(|(k, v)| format!("{k}={v}")).collect();
        self.2
            .lock()
            .unwrap()
            .push(format!("{}?{}", self.0, query.join("&")));
        Ok(OutResponse {
            status: 200,
            headers: Vec::new(),
            body: self.1.clone(),
        })
    }
}

fn adapter(listed: &str, results: &Value) -> (Jackett, Asked) {
    let asked: Asked = Arc::default();
    let jackett = REGISTRATION.connect("jackett".into(), |path| {
        let body = match path {
            INDEXERS => listed.as_bytes().to_vec(),
            RESULTS => serde_json::to_vec(results).unwrap(),
            _ => panic!("unexpected path"),
        };
        Arc::new(Endpoint(path, body, asked.clone()))
    });
    (jackett, asked)
}

fn query(indexer: i64, movie: bool, limit: usize) -> IndexerQuery {
    IndexerQuery {
        season: false,
        indexer,
        text: "Fixture Film 1999".into(),
        title: "Fixture Film".into(),
        year: Some(1999),
        episode: None,
        tmdb: 603,
        tvdb: None,
        imdb: None,
        movie,
        by: SearchBy::Words,
        offset: 0,
        limit,
    }
}

fn row(tracker: &str, guid: &str, title: &str) -> Value {
    json!({"TrackerId": tracker, "Tracker": "Tracker", "Guid": guid, "Title": title,
        "Size": 4_294_967_296_i64, "PublishDate": "2026-12-28T07:00:00-05:00", "Seeders": 12,
        "Link": format!("http://jackett:9117/dl/{tracker}/?jackett_apikey=K3Y&path={guid}")})
}

fn answered(tracker: &str, rows: Vec<Value>) -> Value {
    json!({"Results": rows, "Indexers": [{"ID": tracker, "Name": "Tracker", "Status": 2,
        "Results": 1, "Error": null, "ElapsedTime": 20}]})
}

#[tokio::test]
async fn the_configured_indexers_are_listed_with_what_each_can_search() {
    let (jackett, asked) = adapter(LISTED, &json!({}));
    let read = jackett.inventory().await.unwrap();
    assert_eq!(read.connector_id, "jackett");
    assert!(read.profiles_available && read.status_available);
    let rows: Vec<_> = read
        .indexers
        .iter()
        .map(|i| (i.name.as_str(), i.movies, i.shows, i.episodes))
        .collect();
    assert_eq!(
        rows,
        [
            ("A public one", Some(false), Some(true), Some(false)),
            ("Tracker B", Some(true), Some(true), Some(true)),
            ("Without words", None, None, None),
        ]
    );
    assert!(read.indexers.iter().all(|i| i.interactive == Some(true)
        && i.automatic == Some(true)
        && i.protocol.as_deref() == Some("torrent")));
    // The number is the word's own, and every reader of the API holds it exactly.
    assert_eq!(read.indexers[1].id, number("tracker-b"));
    assert_ne!(number("tracker-b"), number("tracker-a"));
    assert!((1..1 << 53).contains(&number("tracker-b")));
    assert_eq!(
        *asked.lock().unwrap(),
        [format!("{INDEXERS}?t=indexers&configured=true")]
    );
    let wire = serde_json::to_string(&read).unwrap();
    assert!(!wire.contains("https://"), "{wire}");
}

#[tokio::test]
async fn a_refused_key_and_an_unusable_list_are_told_apart() {
    let refused = r#"<?xml version="1.0"?><error code="100" description="Invalid API Key" />"#;
    let (jackett, _) = adapter(refused, &json!({}));
    assert!(matches!(
        jackett.inventory().await,
        Err(EngineError::Login { .. })
    ));
    for bad in [
        "<html><body>Login</body></html>",
        "not a document",
        r#"<indexers><indexer id="a/../b" configured="true"><title>A</title></indexer></indexers>"#,
        r#"<indexers><indexer id="a" configured="true"><title> </title></indexer></indexers>"#,
        r#"<indexers><indexer id="a"><title>A</title></indexer><indexer id="a"><title>B</title></indexer></indexers>"#,
    ] {
        let (jackett, _) = adapter(bad, &json!({}));
        assert!(
            matches!(jackett.inventory().await, Err(EngineError::Decode { .. })),
            "{bad}"
        );
    }
    let (jackett, _) = adapter("<indexers></indexers>", &json!({}));
    assert!(jackett.inventory().await.unwrap().indexers.is_empty());
}

/// One indexer is asked by its own word. What another one answered is left out, a release's link
/// stays beside it and a magnet goes first.
#[tokio::test]
async fn a_search_asks_one_indexer_and_keeps_the_links_beside_the_offers() {
    let hash = "C12FE1C06BBA254A9DC9F519B335AA7C1367A88A";
    let mut magnet = row("tracker-b", "g2", "Fixture.Film.1999.1080p.WEB-DL.x265-GRP");
    magnet["MagnetUri"] = json!(format!("magnet:?xt=urn:btih:{hash}"));
    magnet["TMDb"] = json!(603);
    magnet["Imdb"] = json!(133093);
    magnet["DownloadVolumeFactor"] = json!(0.0);
    let mut dateless = row("tracker-b", "g3", "Fixture.Film.1999.720p.HDTV.x264-GRP");
    dateless["PublishDate"] = json!("0001-01-01T00:00:00");
    dateless["Size"] = Value::Null;
    dateless["Seeders"] = Value::Null;
    let mut nameless = row("tracker-b", "g4", "");
    nameless["Title"] = Value::Null;
    let answer = answered(
        "tracker-b",
        vec![
            row("tracker-b", "g1", "Fixture.Film.1999.1080p.HDTV.x265-GRP"),
            row("tracker-b", "g1", "Fixture.Film.1999.1080p.HDTV.x265-GRP"),
            row("tracker-a", "g9", "Fixture.Film.1999.2160p.BluRay.x265-GRP"),
            magnet,
            dateless,
            nameless,
            row("tracker-b", "g5", "Fixture.Film.1999.480p.DVDRip.x264-GRP"),
        ],
    );
    let (jackett, asked) = adapter(LISTED, &answer);
    // The number alone is known: its word is read from the inventory first, and once.
    let page = jackett
        .search(&query(number("tracker-b"), true, 3))
        .await
        .unwrap();
    jackett
        .search(&query(number("tracker-b"), false, 3))
        .await
        .unwrap();
    let results = |category| {
        format!("{RESULTS}?Tracker[]=tracker-b&Category[]={category}&query=Fixture Film 1999")
    };
    assert_eq!(
        *asked.lock().unwrap(),
        [
            format!("{INDEXERS}?t=indexers&configured=true"),
            results(2000),
            results(5000)
        ]
    );
    assert_eq!((page.offers.len(), page.omitted, page.malformed), (4, 0, 1));
    let [hdtv, web, old, _] = &page.offers[..] else {
        panic!()
    };
    assert_eq!(hdtv.published.as_deref(), Some("2026-12-28T12:00:00Z"));
    assert_eq!(hdtv.attributes["seeders"], "12");
    assert_eq!((hdtv.size, hdtv.tmdb), (Some(4_294_967_296), None));
    assert_eq!(hdtv.flags, None);
    let link = hdtv.link.as_ref().unwrap();
    assert_eq!(
        (link.protocol.as_str(), &link.info_hash),
        ("torrent", &None)
    );
    assert!(link.url.starts_with("http://jackett:9117/dl/"));
    let link = web.link.as_ref().unwrap();
    assert!(link.url.starts_with("magnet:"));
    assert_eq!(link.info_hash.as_deref(), Some(hash));
    assert_eq!((web.tmdb, web.imdb), (Some(603), Some(133_093)));
    assert_eq!(web.flags.as_deref(), Some(&["FreeLeech".to_string()][..]));
    assert_eq!((&old.published, old.size), (&None, None));
    assert!(old.attributes.is_empty());
    let evidence = serde_json::to_string(&page.offers).unwrap();
    for secret in ["K3Y", "jackett:9117", "magnet", "g1\""] {
        assert!(!evidence.contains(secret), "{secret}: {evidence}");
    }
}

/// Jackett answers 200 when its indexer failed: that is a failure, not an empty result, and its
/// words stay out of the error.
#[tokio::test]
async fn a_failure_inside_jackett_is_no_empty_result() {
    let failed = json!({"Results": [], "Indexers": [{"ID": "tracker-b", "Name": "Tracker B",
        "Status": 1, "Results": 0, "Error": "https://tracker-b.example/?passkey=K3Y timed out"}]});
    let skipped = json!({"Results": [], "Indexers": []});
    let other = answered(
        "tracker-a",
        vec![row("tracker-a", "g1", "Fixture.Film.1999-GRP")],
    );
    for answer in [
        &failed,
        &skipped,
        &other,
        &json!([]),
        &json!({"Results": []}),
    ] {
        let (jackett, _) = adapter(LISTED, answer);
        let error = jackett
            .search(&query(number("tracker-b"), true, 15))
            .await
            .err()
            .unwrap_or_else(|| panic!("{answer}"));
        assert!(matches!(error, EngineError::Decode { .. }), "{error}");
        assert!(!format!("{error} {error:?}").contains("K3Y"), "{error}");
    }
    let (jackett, _) = adapter(LISTED, &answered("tracker-b", Vec::new()));
    let empty = jackett
        .search(&query(number("tracker-b"), true, 15))
        .await
        .unwrap();
    assert!(empty.offers.is_empty());
    // An indexer taken out of Jackett since.
    let gone = jackett.search(&query(number("gone"), true, 15)).await;
    assert!(matches!(gone, Err(EngineError::Decode { .. })));
}

#[tokio::test]
async fn the_newest_releases_come_without_words_newest_first() {
    let dated = |guid: &str, at: &str| {
        let mut one = row("tracker-b", guid, &format!("Example.{guid}.1080p-GRP"));
        one["PublishDate"] = json!(at);
        one
    };
    let answer = answered(
        "tracker-b",
        vec![
            dated("a", "2026-12-28T10:00:00+00:00"),
            dated("b", "2026-12-28T07:00:00-05:00"),
            dated("c", "2026-12-28T11:00:00"),
            dated("d", "0001-01-01T00:00:00"),
        ],
    );
    let (jackett, asked) = adapter(LISTED, &answer);
    let page = jackett.newest(number("tracker-b"), 3).await.unwrap();
    let names: Vec<&str> = page.offers.iter().map(|o| &o.name[8..9]).collect();
    assert_eq!(names, ["b", "c", "a"]);
    assert_eq!(
        asked.lock().unwrap()[1],
        format!("{RESULTS}?Tracker[]=tracker-b&Category[]=2000&Category[]=5000&query=")
    );
}

/// The answers of a real Jackett (0.25.307) to the calls of the adapter, taken by
/// `tools/drill-jackett.sh`: its inventory, a movie search, a tracker nobody reaches, and one that
/// answers with an error page, which Jackett itself reads as a list without releases.
#[tokio::test]
async fn the_answers_of_a_real_jackett_are_read() {
    let listed = include_str!("fixtures/indexers.xml");
    let read = |raw: &str| serde_json::from_str::<Value>(raw).unwrap();
    let (jackett, _) = adapter(listed, &read(include_str!("fixtures/results.json")));
    let inventory = jackett.inventory().await.unwrap();
    assert_eq!(
        inventory
            .indexers
            .iter()
            .map(|i| (i.name.as_str(), i.movies, i.shows, i.episodes))
            .collect::<Vec<_>>(),
        ["Drill One", "Drill Three", "Drill Two"].map(|n| (n, Some(true), Some(true), Some(true)))
    );
    let page = jackett
        .search(&query(number("drillone"), true, 15))
        .await
        .unwrap();
    assert_eq!((page.offers.len(), page.omitted, page.malformed), (2, 0, 0));
    let hd = page
        .offers
        .iter()
        .find(|o| o.name == "Fixture.Film.1999.1080p.BluRay.x264-GRP")
        .unwrap();
    assert_eq!(hd.size, Some(8 * 1024 * 1024 * 1024));
    assert_eq!(hd.attributes["seeders"], "12");
    assert_eq!(hd.published.as_deref(), Some("2026-12-29T04:53:38Z"));
    assert_eq!(hd.flags.as_deref(), Some(&["FreeLeech".to_string()][..]));
    assert!(
        hd.link
            .as_ref()
            .unwrap()
            .url
            .starts_with("http://127.0.0.1:9117/dl/drillone/")
    );

    let (jackett, _) = adapter(listed, &read(include_str!("fixtures/results_failed.json")));
    let lost = jackett.search(&query(number("drillthree"), true, 15)).await;
    assert!(matches!(lost, Err(EngineError::Decode { .. })));
    let (jackett, _) = adapter(
        listed,
        &read(include_str!("fixtures/results_error_page.json")),
    );
    let page = jackett
        .search(&query(number("drilltwo"), true, 15))
        .await
        .unwrap();
    assert!(page.offers.is_empty());
}
