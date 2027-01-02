use serde_json::{Value, json};
use singularr_connector_prowlarr::{INDEXERS, PROFILES, Prowlarr, REGISTRATION, SEARCH, STATUS};
use singularr_sdk::{
    async_trait,
    error::OutboundError,
    http::{OutResponse, QueryEndpoint},
    indexers::IndexerSource,
};
use std::sync::Arc;

struct Endpoint(Option<Value>);
#[async_trait]
impl QueryEndpoint for Endpoint {
    async fn get(&self, params: &[(&str, String)]) -> Result<OutResponse, OutboundError> {
        assert!(params.is_empty());
        let data = self.0.as_ref().ok_or(OutboundError::AuthorityUnavailable)?;
        Ok(OutResponse {
            status: 200,
            headers: Vec::new(),
            body: serde_json::to_vec(data).unwrap(),
        })
    }
}

fn adapter(
    id: &str,
    rows: Option<Value>,
    profiles: Option<Value>,
    status: Option<Value>,
) -> Prowlarr {
    REGISTRATION.connect(id.into(), |path| {
        Arc::new(Endpoint(match path {
            INDEXERS => rows.clone(),
            PROFILES => profiles.clone(),
            STATUS => status.clone(),
            SEARCH => None,
            _ => panic!("unexpected path"),
        }))
    })
}

fn row(id: i64, tv: Value) -> Value {
    json!({"id":id,"name":format!("Source {id}"),"enable":true,"appProfileId":7,"protocol":"torrent",
        "supportsSearch":true,"capabilities":{"movieSearchParams":["q"],"tvSearchParams":tv},
        "fields":[{"value":"private-provider-configuration"}],"baseUrl":"https://private-provider.example"})
}
fn profiles() -> Value {
    json!([{"id":7,"enableInteractiveSearch":true,"enableAutomaticSearch":false}])
}

#[tokio::test]
async fn capabilities_policy_and_active_failures_are_independent() {
    let rows = json!([row(2, json!(["q", "season", "ep"])), row(1, json!([]))]);
    let failures = json!([{"indexerId":2,"disabledTill":"2070-01-01T00:00:00Z"},
        {"indexerId":1,"disabledTill":"2001-01-01T00:00:00Z"}]);
    let a = adapter(
        "first",
        Some(rows.clone()),
        Some(profiles()),
        Some(failures),
    )
    .inventory()
    .await
    .unwrap();
    let b = adapter("second", Some(rows), Some(profiles()), Some(json!([])))
        .inventory()
        .await
        .unwrap();
    assert_ne!(a.connector_id, b.connector_id);
    let one = &a.indexers[0];
    let two = &a.indexers[1];
    assert_eq!(
        (
            one.movies,
            one.shows,
            one.episodes,
            one.interactive,
            one.automatic
        ),
        (
            Some(true),
            Some(false),
            Some(false),
            Some(true),
            Some(false)
        )
    );
    assert!(one.unavailable_until.is_none());
    assert_eq!(
        (two.shows, two.episodes, two.interactive),
        (Some(true), Some(true), Some(false))
    );
    assert!(
        two.enabled && two.unavailable_until.is_some() && b.indexers[1].interactive == Some(true)
    );
    let wire = serde_json::to_string(&a).unwrap();
    for secret in ["private-provider", "baseUrl", "fields"] {
        assert!(!wire.contains(secret));
    }
}

#[tokio::test]
async fn unavailable_data_is_distinct_from_denied_search_or_an_empty_installation() {
    let mut unknown = row(2, Value::Null);
    unknown["appProfileId"] = json!(999);
    let mut disabled = row(1, json!(["q"]));
    disabled["enable"] = json!(false);
    let a = adapter(
        "ref",
        Some(json!([disabled, unknown])),
        Some(profiles()),
        None,
    )
    .inventory()
    .await
    .unwrap();
    assert!(!a.status_available && a.profiles_available);
    assert_eq!(a.indexers[0].interactive, Some(false));
    assert!(!a.indexers[1].profile_known);
    assert_eq!(
        (a.indexers[1].shows, a.indexers[1].interactive),
        (None, None)
    );
    let no_profile = adapter(
        "ref",
        Some(json!([row(2, json!(["q"]))])),
        None,
        Some(json!([])),
    )
    .inventory()
    .await
    .unwrap();
    assert_eq!(
        (
            no_profile.profiles_available,
            no_profile.indexers[0].interactive,
            no_profile.indexers[0].episodes
        ),
        (false, None, Some(false))
    );
    assert!(
        adapter("empty", Some(json!([])), Some(json!([])), Some(json!([])))
            .inventory()
            .await
            .unwrap()
            .indexers
            .is_empty()
    );
    assert!(
        adapter("offline", None, None, None)
            .inventory()
            .await
            .is_err()
    );
    assert!(
        adapter(
            "invalid",
            Some(json!({"message":"private-provider-configuration"})),
            None,
            None
        )
        .inventory()
        .await
        .is_err()
    );
    assert!(
        adapter(
            "duplicate",
            Some(json!([row(1, json!([])), row(1, json!([]))])),
            None,
            None
        )
        .inventory()
        .await
        .is_err()
    );
}

/// An indexer says which numbers it can search by, for movies and for shows, and how many releases
/// it gives at once.
#[tokio::test]
async fn an_indexer_s_numbers_and_page_come_from_its_capabilities() {
    let mut first = row(1, json!(["q", "season", "ep", "tvdbId"]));
    first["capabilities"]["movieSearchParams"] = json!(["q", "imdbId", "tmdbId"]);
    first["capabilities"]["limitsMax"] = json!(50);
    let found = adapter(
        "ref",
        Some(json!([first, row(2, Value::Null)])),
        Some(profiles()),
        Some(json!([])),
    )
    .inventory()
    .await
    .unwrap();
    let takes = found.indexers[0].takes;
    assert!(takes.movie.imdb && takes.movie.tmdb && !takes.movie.tvdb);
    assert!(takes.episode.tvdb && !takes.episode.imdb && !takes.episode.tmdb);
    assert_eq!(takes.page, Some(50));
    assert_eq!(found.indexers[1].takes, Default::default());
}
