//! Public lists of titles on the internet: StevenLu's popular movies, and any public list of MDBList,
//! which has those of IMDb, Trakt and Letterboxd too. Each is a file read whole: GET, no account, and
//! nothing is said of the installation. A list at any other address is not read.

use crate::http::Calls;
use url::Url;

/// The rule's name. No integration's id holds a colon.
pub const LABEL: &str = "singularr:title-lists";

pub const STEVENLU_HOST: &str = "popular-movies-data.stevenlu.com";
/// Every movie, or those above a rating.
const STEVENLU_FILES: [&str; 4] = [
    "/movies.json",
    "/movies-imdb-min5.json",
    "/movies-metacritic-min50.json",
    "/movies-rottentomatoes-min50.json",
];

pub const MDBLIST_HOST: &str = "mdblist.com";
/// A person's list by its names.
const MDBLIST_LIST: &str = "/lists/{any}/{any}/json";

/// The largest file read: some 100,000 titles.
pub const LIST_MAX: usize = 16 << 20;

/// Each host with what is read of it.
pub fn hosts() -> [(&'static str, Calls); 2] {
    let steven = STEVENLU_FILES
        .iter()
        .fold(Calls::default(), |c, path| c.get_exact(path, &[], &[]));
    [
        (STEVENLU_HOST, steven),
        (
            MDBLIST_HOST,
            Calls::default().get_exact(MDBLIST_LIST, &[], &[]),
        ),
    ]
}

/// The address a list is read at, from the one its owner gives: the page of the list will do. None
/// for an address of another site.
pub fn address(given: &str) -> Option<String> {
    let given = given.trim();
    let given = if given.contains("://") {
        given.to_string()
    } else {
        format!("https://{given}")
    };
    let url = Url::parse(&given).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    let host = url.host_str()?.trim_start_matches("www.");
    let parts: Vec<&str> = url.path_segments()?.filter(|p| !p.is_empty()).collect();
    match (host, parts.as_slice()) {
        ("stevenlu.com" | "movies.stevenlu.com", _) => {
            Some(format!("https://{STEVENLU_HOST}{}", STEVENLU_FILES[0]))
        }
        (STEVENLU_HOST, []) => Some(format!("https://{STEVENLU_HOST}{}", STEVENLU_FILES[0])),
        (STEVENLU_HOST, [file]) => STEVENLU_FILES
            .iter()
            .find(|f| f.trim_start_matches('/') == *file)
            .map(|f| format!("https://{STEVENLU_HOST}{f}")),
        (MDBLIST_HOST, ["lists", person, list] | ["lists", person, list, "json"])
            if named(person) && named(list) =>
        {
            Some(format!("https://{MDBLIST_HOST}/lists/{person}/{list}/json"))
        }
        _ => None,
    }
}

/// A name in an MDBList address.
fn named(part: &str) -> bool {
    part.len() <= 120
        && part
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        && part.bytes().any(|b| b.is_ascii_alphanumeric())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::{Allowlist, Body, Method};

    #[test]
    fn an_address_of_a_known_list_is_read_as_its_file() {
        let movies = "https://popular-movies-data.stevenlu.com/movies.json";
        let list = "https://mdblist.com/lists/someone/best-of-the-week/json";
        for (given, read) in [
            (movies, Some(movies)),
            ("https://movies.stevenlu.com/", Some(movies)),
            ("https://popular-movies-data.stevenlu.com", Some(movies)),
            (
                "https://popular-movies-data.stevenlu.com/movies-imdb-min5.json",
                Some("https://popular-movies-data.stevenlu.com/movies-imdb-min5.json"),
            ),
            (list, Some(list)),
            (" mdblist.com/lists/someone/best-of-the-week ", Some(list)),
            (
                "https://www.mdblist.com/lists/someone/best-of-the-week/?x=1",
                Some(list),
            ),
            ("https://mdblist.com/lists/someone", None),
            ("https://mdblist.com/lists/someone/..%2f/json", None),
            ("https://mdblist.com:8443/lists/someone/best/json", None),
            ("https://user:@mdblist.com/lists/someone/best/json", None),
            ("https://popular-movies-data.stevenlu.com/other.json", None),
            ("http://192.0.2.1/movies.json", None),
            ("https://mdblist.com.example.net/lists/a/b/json", None),
            ("ftp://mdblist.com/lists/a/b/json", None),
            ("", None),
        ] {
            assert_eq!(address(given).as_deref(), read, "{given}");
        }
    }

    #[test]
    fn only_the_lists_are_read() {
        let allow = Allowlist::with_metadata_providers();
        let asked = |method: Method, url: &str| allow.classify(method, url, &Body::None).is_ok();
        for good in [
            "https://popular-movies-data.stevenlu.com/movies.json",
            "https://mdblist.com/lists/someone/best-of-the-week/json",
        ] {
            assert!(asked(Method::Get, good), "{good}");
            assert!(!asked(Method::Post, good), "{good}");
        }
        for wrong in [
            "https://mdblist.com/lists/someone/best-of-the-week",
            "https://mdblist.com/api/lists/someone/best/json",
            "https://popular-movies-data.stevenlu.com/other.json",
            "http://mdblist.com/lists/someone/best/json",
        ] {
            assert!(!asked(Method::Get, wrong), "{wrong}");
        }
    }
}
