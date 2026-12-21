//! Metadata adapters need a reader, not a database, real credentials or network access.
use singularr_connector_metadata::{Connection, Endpoint, TMDB, TVDB, TVMAZE};
use singularr_sdk::async_trait;
use singularr_sdk::http::{Allowlist, Method, OutResponse, check_calls};
use singularr_sdk::metadata::{MetadataError, MetadataProvider, PROVIDERS, TitleIds};
use singularr_sdk::model::TitleKind;
use std::sync::Arc;

struct Answers;

#[async_trait]
impl Endpoint for Answers {
    async fn get(&self, path: &str) -> Result<OutResponse, MetadataError> {
        let mut headers = vec![];
        let mut status = 200;
        let body = match path {
            "/find/7?external_source=tvdb_id" => r#"{"tv_results":[{"id":8}]}"#,
            "/tv/8" => {
                r#"{"id":8,"name":"Fixture","first_air_date":"2026-01-04","seasons":[{"season_number":0,"episode_count":2}]}"#
            }
            "/search/multi?query=Tea%20%26%20Coffee&page=20&include_adult=false" => {
                r#"{"results":[{"id":1,"media_type":"person","name":"A"},{"id":2,"media_type":"tv","name":"B","poster_path":"/ok.jpg"},{"id":3,"media_type":"movie","title":"C","poster_path":"https://other.example/a.jpg"}]}"#
            }
            "/lookup/shows?thetvdb=7" => {
                status = 302;
                headers.push((
                    "location".into(),
                    "https://other.example/shows/99?source=fixture".into(),
                ));
                ""
            }
            "/shows/99?embed=episodes" => {
                r#"{"id":99,"name":"Fixture","_embedded":{"episodes":[{"season":1,"airdate":"2025-12-02"},{"season":1,"airdate":"2025-11-02"},{"season":0}]}}"#
            }
            "/search/remoteid/tt1234567" => r#"{"data":[{"movie":{"id":10}}]}"#,
            "/movies/10" => r#"{"data":{"id":10,"name":"Fixture","year":"2025"}}"#,
            "/movie/42" => {
                status = 404;
                ""
            }
            "/lookup/shows?thetvdb=56" => {
                status = 301;
                ""
            }
            _ => panic!("unexpected metadata path {path}"),
        };
        Ok(OutResponse {
            status,
            headers,
            body: body.as_bytes().to_vec(),
        })
    }
}

fn fixture() -> Connection {
    Connection {
        configured: true,
        endpoint: Arc::new(Answers),
    }
}

fn show() -> TitleIds {
    TitleIds {
        kind: TitleKind::Show,
        tmdb: None,
        tvdb: Some(7),
        imdb: None,
    }
}

#[test]
fn registration_agrees_with_host_and_the_viewer_only_reads_tmdb() {
    let all = Allowlist::with_metadata_providers();
    let viewer = Allowlist::for_requests_face();
    let specs = [TMDB.spec, TVDB.spec, TVMAZE.spec];
    assert_eq!(specs.len(), PROVIDERS.len());
    let reported = [
        (TMDB.connect)(fixture()).info(),
        (TVDB.connect)(fixture()).info(),
        (TVMAZE.connect)(fixture()).info(),
    ];
    for ((spec, from_sdk), info) in specs.into_iter().zip(PROVIDERS).zip(reported) {
        assert_eq!(spec.id, from_sdk.id);
        assert_eq!(info, spec.info(true));
        check_calls(&spec.calls()).unwrap();
        let url = format!("https://{}/titles", spec.host);
        assert_eq!(all.check(Method::Get, &url).unwrap().1.label, spec.id);
        assert_eq!(viewer.check(Method::Get, &url).is_ok(), spec.id == "tmdb");
        assert!(all.check(Method::Post, &url).is_err());
        let login = format!("https://{}/v4/login", spec.host);
        assert_eq!(all.check(Method::Post, &login).is_ok(), spec.id == "tvdb");
        assert!(viewer.check(Method::Post, &login).is_err());
    }
    assert!(
        !(TVDB.connect)(Connection {
            configured: false,
            ..fixture()
        })
        .info()
        .configured
    );
    assert!(
        !(TMDB.connect)(Connection {
            configured: false,
            ..fixture()
        })
        .info()
        .configured
    );
}

#[tokio::test]
async fn find_and_search_preserve_specials_and_filter_untrusted_posters() {
    let tmdb = (TMDB.connect)(fixture());
    let found = tmdb.lookup(&show()).await.unwrap().unwrap();
    assert_eq!(found.year, Some(2026));
    assert_eq!(found.seasons[0].season, 0);
    assert_eq!(found.seasons[0].episodes, 2);
    let results = tmdb.search(" Tea & Coffee ", 99).await.unwrap();
    assert_eq!(results.len(), 2);
    assert_eq!(results[0].poster_path.as_deref(), Some("/ok.jpg"));
    assert_eq!(results[1].poster_path, None);
    assert!(tmdb.details(TitleKind::Movie, 42).await.unwrap().is_none());
}

#[tokio::test]
async fn tvdb_resolves_movies_and_tvmaze_uses_only_the_redirect_id() {
    let movie = TitleIds {
        kind: TitleKind::Movie,
        tmdb: None,
        tvdb: None,
        imdb: Some("tt1234567".into()),
    };
    let tvdb = (TVDB.connect)(fixture());
    let tvmaze = (TVMAZE.connect)(fixture());
    let found = tvdb.lookup(&movie).await.unwrap().unwrap();
    assert_eq!(found.provider_id, "10");
    assert_eq!(found.year, Some(2025));
    assert!(matches!(
        tvmaze.lookup(&movie).await,
        Err(MetadataError::Unsupported(_))
    ));
    let found = tvmaze.lookup(&show()).await.unwrap().unwrap();
    assert_eq!(found.seasons[0].season, 0);
    let s = &found.seasons[1];
    assert_eq!(s.episodes, 2);
    assert_eq!(s.first_air_date.as_deref(), Some("2025-11-02"));
    assert!(matches!(
        tvmaze
            .lookup(&TitleIds {
                tvdb: Some(56),
                ..show()
            })
            .await,
        Err(MetadataError::Decode(_))
    ));
}
