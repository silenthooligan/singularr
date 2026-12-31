use super::projection_fields;
use serde_json::json;

#[test]
fn browse_cache_reuses_one_generation_and_scope_until_the_absolute_expiry() {
    use super::cache::Entries;
    use chrono::{TimeDelta, Utc};

    let cache = Entries::<&str, i64, 2>::default();
    let at = Utc::now();
    let end = at + TimeDelta::minutes(10);
    cache.put(1, "all", at, end, 7);
    assert_eq!(
        *cache.get(1, "all", end - TimeDelta::seconds(1)).unwrap(),
        7
    );
    assert!(cache.get(1, "another section", at).is_none());
    assert!(cache.get(1, "all", end).is_none());
    assert!(cache.get(2, "all", at).is_none());
    cache.put(2, "all", at, end, 8);
    cache.put(1, "all", at, end, 7);
    assert_eq!(*cache.get(2, "all", at).unwrap(), 8);
    assert!(cache.get(1, "all", at).is_none());
    cache.put(2, "one", at + TimeDelta::seconds(1), end, 2);
    cache.put(2, "two", at + TimeDelta::seconds(2), end, 3);
    assert!(cache.get(2, "all", at).is_none());
    assert_eq!(
        *cache.get(2, "one", end - TimeDelta::seconds(1)).unwrap(),
        2
    );
}

#[test]
fn movie_projection_facets_count_titles_once_and_keep_publisher_identity() {
    let item = json!({
        "title":"A Film", "year":1998, "studio":"Studio", "group":"Group", "resolution":2160,
        "genres":["Drama","Drama"], "editions":["Theatrical"], "library":"Other",
        "nativeLibraries":["screen-1","screen-2"], "media":[
            {"video":"H.264","bitDepth":10,"range":"SDR","audio":"AAC","channels":"2.0","files":3},
            {"video":"H.264","bitDepth":8,"range":"SDR","audio":"AC3","channels":"5.1","files":1}
        ],
        "rating":9.5, "rt":98, "ratingSources":[
            {"source":"rtAudience","scale":100,"score":0},
            {"source":"rtCritics","scale":10,"score":9},
            {"source":"imdb","scale":10,"score":11},
            {"source":"tmdb","scale":10,"score":8.2}
        ]
    });
    let (facets, search) = projection_fields(&item);
    assert_eq!(facets["resolution"], json!(["4K"]));
    assert_eq!(facets["decade"], json!(["1990s"]));
    assert_eq!(facets["genre"], json!(["Drama"]));
    assert_eq!(facets["library"], json!(["screen-1", "screen-2"]));
    assert_eq!(facets["depth"], json!(["10-bit", "8-bit"]));
    assert_eq!(facets["video"], json!(["H.264"]));
    assert_eq!(facets["rating"], json!(["8.2"]));
    assert_eq!(facets["rtAudience"], json!(["0"]));
    assert!(facets.get("rt").is_none() && facets.get("imdb").is_none());
    for word in ["x264", "5.1", "studio", "group", "1998", "theatrical"] {
        assert!(search.contains(word), "{word}");
    }
}
