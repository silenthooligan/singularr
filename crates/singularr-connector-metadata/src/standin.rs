//! A show read from TVDB or TVmaze, given in the shape of TMDB's answers. TMDB lacks some shows,
//! splits others another way and drops records now and then. Whatever reads a TMDB record then reads
//! this one instead, and knows of no other shape.

use serde_json::{Map, Value, json};
use singularr_sdk::numbers::Source;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Show {
    pub name: String,
    pub overview: Option<String>,
    /// In TMDB's words: `Returning Series`, `Ended`.
    pub status: Option<String>,
    pub first: Option<String>,
    /// Two letters.
    pub language: Option<String>,
    pub country: Option<String>,
    pub genres: Vec<String>,
    pub network: Option<String>,
    pub runtime: Option<i64>,
    /// Country (two letters) and rating.
    pub ratings: Vec<(String, String)>,
    pub imdb: Option<String>,
    pub tvdb: Option<i64>,
    pub homepage: Option<String>,
    /// The address of its poster, where the source is one images are read from.
    pub poster: Option<String>,
    pub seasons: BTreeMap<i32, Option<String>>,
    pub episodes: Vec<Episode>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Episode {
    pub id: i64,
    pub season: i32,
    pub number: i32,
    pub name: Option<String>,
    pub overview: Option<String>,
    pub aired: Option<String>,
    pub runtime: Option<i64>,
}

fn text(v: &Value, key: &str) -> Option<String> {
    v[key]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
}

/// `2018-10-12`, of a day or of a point in time.
fn day(v: &Value, key: &str) -> Option<String> {
    text(v, key)
        .and_then(|d| d.get(..10).map(String::from))
        .filter(|d| d.as_bytes()[4] == b'-' && !d.starts_with("0000"))
}

fn number(v: &Value, key: &str) -> Option<i32> {
    v[key].as_i64().and_then(|n| i32::try_from(n).ok())
}

/// Two letters for the languages and the countries TVDB writes with three.
fn short(code: &str) -> String {
    match code {
        "eng" => "en",
        "deu" => "de",
        "fra" => "fr",
        "spa" => "es",
        "ita" => "it",
        "por" | "pt" => "pt",
        "jpn" => "ja",
        "kor" => "ko",
        "zho" => "zh",
        "nld" => "nl",
        "swe" => "sv",
        "dan" => "da",
        "nor" => "no",
        "fin" => "fi",
        "pol" => "pl",
        "rus" => "ru",
        "tur" => "tr",
        "ces" => "cs",
        "hun" => "hu",
        "heb" => "he",
        "ara" => "ar",
        "hin" => "hi",
        "tha" => "th",
        "usa" => "US",
        "gbr" => "GB",
        "can" => "CA",
        "aus" => "AU",
        "nzl" => "NZ",
        "irl" => "IE",
        other => other,
    }
    .to_string()
}

impl Show {
    /// TVDB's `/series/{id}/extended?meta=translations` and the rows of its aired order.
    pub fn tvdb(series: &Value, rows: &[Value]) -> Option<Show> {
        let id = series["id"].as_i64().filter(|n| *n > 0)?;
        let english = |list: &str, field: &str| {
            series["translations"][list]
                .as_array()?
                .iter()
                .find(|t| t["language"] == "eng" && t["isAlias"] != true)
                .and_then(|t| text(t, field))
        };
        let imdb = series["remoteIds"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|r| text(r, "id"))
            .find(|id| {
                id.strip_prefix("tt")
                    .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            });
        let mut seasons = BTreeMap::new();
        for s in series["seasons"].as_array().into_iter().flatten() {
            if s["type"]["type"] == "official"
                && let Some(n) = number(s, "number").filter(|n| *n >= 0)
            {
                seasons.insert(n, text(s, "name"));
            }
        }
        let network = ["originalNetwork", "latestNetwork"]
            .iter()
            .find_map(|key| text(&series[*key], "name"));
        let ratings = series["contentRatings"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|r| Some((short(&text(r, "country")?), text(r, "name")?)))
            .collect();
        Some(Show {
            name: english("nameTranslations", "name").or_else(|| text(series, "name"))?,
            overview: english("overviewTranslations", "overview")
                .or_else(|| text(series, "overview")),
            status: status(series["status"]["name"].as_str()),
            first: day(series, "firstAired"),
            language: text(series, "originalLanguage").map(|l| short(&l)),
            country: text(series, "originalCountry").map(|c| short(&c)),
            genres: series["genres"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|g| text(g, "name"))
                .collect(),
            network,
            runtime: series["averageRuntime"].as_i64().filter(|n| *n > 0),
            ratings,
            imdb,
            tvdb: Some(id),
            homepage: None,
            poster: text(series, "image")
                .filter(|u| u.starts_with("https://artworks.thetvdb.com/")),
            seasons,
            episodes: rows
                .iter()
                .filter(|e| e["isMovie"] != 1)
                .filter_map(|e| {
                    Some(Episode {
                        id: e["id"].as_i64().filter(|n| *n > 0)?,
                        season: number(e, "seasonNumber").filter(|n| *n >= 0)?,
                        number: number(e, "number").filter(|n| *n > 0)?,
                        name: text(e, "name"),
                        overview: text(e, "overview"),
                        aired: day(e, "aired"),
                        runtime: e["runtime"].as_i64().filter(|n| *n > 0),
                    })
                })
                .collect(),
        })
    }

    /// TVmaze's `/shows/{id}?embed[]=episodes&embed[]=seasons`. It has no numbers for specials.
    pub fn tvmaze(show: &Value) -> Option<Show> {
        let list = |key: &str| show["_embedded"][key].as_array().into_iter().flatten();
        let channel = ["network", "webChannel"]
            .iter()
            .map(|key| &show[*key])
            .find(|c| c.is_object());
        Some(Show {
            name: text(show, "name")?,
            overview: text(show, "summary").map(|s| plain(&s)),
            status: status(show["status"].as_str()),
            first: day(show, "premiered"),
            language: text(show, "language").and_then(|l| {
                Some(
                    match l.as_str() {
                        "English" => "en",
                        "German" => "de",
                        "French" => "fr",
                        "Spanish" => "es",
                        "Italian" => "it",
                        "Japanese" => "ja",
                        "Korean" => "ko",
                        "Polish" => "pl",
                        "Danish" => "da",
                        "Swedish" => "sv",
                        "Norwegian" => "no",
                        "Dutch" => "nl",
                        _ => return None,
                    }
                    .to_string(),
                )
            }),
            country: channel.and_then(|c| text(&c["country"], "code")),
            genres: show["genres"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|g| g.as_str().map(String::from))
                .collect(),
            network: channel.and_then(|c| text(c, "name")),
            runtime: show["averageRuntime"].as_i64().filter(|n| *n > 0),
            ratings: Vec::new(),
            imdb: text(&show["externals"], "imdb"),
            tvdb: show["externals"]["thetvdb"].as_i64().filter(|n| *n > 0),
            homepage: text(show, "officialSite").filter(|u| u.starts_with("http")),
            poster: None,
            seasons: list("seasons")
                .filter_map(|s| Some((number(s, "number").filter(|n| *n > 0)?, text(s, "name"))))
                .collect(),
            episodes: list("episodes")
                .filter_map(|e| {
                    Some(Episode {
                        id: e["id"].as_i64().filter(|n| *n > 0)?,
                        season: number(e, "season").filter(|n| *n > 0)?,
                        number: number(e, "number").filter(|n| *n > 0)?,
                        name: text(e, "name"),
                        overview: text(e, "summary").map(|s| plain(&s)),
                        aired: day(e, "airdate"),
                        runtime: e["runtime"].as_i64().filter(|n| *n > 0),
                    })
                })
                .collect(),
        })
    }

    fn of_season(&self, season: i32) -> impl Iterator<Item = &Episode> {
        self.episodes.iter().filter(move |e| e.season == season)
    }

    /// A season as the show's record lists it.
    fn season(&self, season: i32) -> Value {
        let mut days: Vec<&str> = self
            .of_season(season)
            .filter_map(|e| e.aired.as_deref())
            .collect();
        days.sort_unstable();
        json!({
            "season_number": season,
            "name": self.season_name(season),
            "episode_count": self.of_season(season).count(),
            "air_date": days.first(),
        })
    }

    fn season_name(&self, season: i32) -> String {
        self.seasons
            .get(&season)
            .cloned()
            .flatten()
            .unwrap_or_else(|| match season {
                0 => "Specials".to_string(),
                n => format!("Season {n}"),
            })
    }

    /// TMDB's `/tv/{number}` with everything that is known appended. `today`: `2026-12-31`.
    pub fn title(&self, number: i64, today: &str) -> Value {
        let mut numbers: Vec<i32> = self.episodes.iter().map(|e| e.season).collect();
        numbers.sort_unstable();
        numbers.dedup();
        let regular = || self.episodes.iter().filter(|e| e.season > 0);
        let dated = |e: &&Episode| e.aired.is_some();
        let aired = |e: &&Episode| e.aired.as_deref().is_some_and(|d| d <= today);
        let by_day = |e: &&Episode| (e.aired.clone(), e.season, e.number);
        let last = regular().filter(aired).max_by_key(by_day);
        let next = regular()
            .filter(dated)
            .filter(|e| !aired(e))
            .min_by_key(by_day);
        let episode = |e: &Episode| {
            json!({"id": own(number, e.id), "season_number": e.season, "episode_number": e.number,
                   "name": e.name, "air_date": e.aired, "runtime": e.runtime})
        };
        let mut out = Map::new();
        let mut put = |key: &str, value: Value| {
            if !value.is_null() {
                out.insert(key.to_string(), value);
            }
        };
        put("id", json!(number));
        put("name", json!(self.name));
        put("overview", json!(self.overview));
        put("status", json!(self.status));
        put("first_air_date", json!(self.first));
        put("last_air_date", json!(last.and_then(|e| e.aired.clone())));
        put("last_episode_to_air", last.map_or(Value::Null, episode));
        put("next_episode_to_air", next.map_or(Value::Null, episode));
        put("original_language", json!(self.language));
        put("homepage", json!(self.homepage));
        // No path of TMDB's: whatever reads images from TMDB passes it by.
        put("poster_url", json!(self.poster));
        put(
            "origin_country",
            json!(self.country.iter().collect::<Vec<_>>()),
        );
        put(
            "episode_run_time",
            json!(self.runtime.iter().collect::<Vec<_>>()),
        );
        put(
            "genres",
            Value::Array(self.genres.iter().map(|g| json!({"name": g})).collect()),
        );
        put(
            "networks",
            Value::Array(self.network.iter().map(|n| json!({"name": n})).collect()),
        );
        put(
            "content_ratings",
            json!({"results": self.ratings.iter()
                .map(|(country, rating)| json!({"iso_3166_1": country, "rating": rating}))
                .collect::<Vec<_>>()}),
        );
        put(
            "external_ids",
            json!({"imdb_id": self.imdb, "tvdb_id": self.tvdb}),
        );
        put("number_of_episodes", json!(regular().count()));
        put(
            "seasons",
            Value::Array(numbers.iter().map(|n| self.season(*n)).collect()),
        );
        Value::Object(out)
    }

    /// TMDB's `/tv/{number}/season/{season}`. `None`: the show has no such season.
    pub fn season_record(&self, number: i64, season: i32) -> Option<Value> {
        let mut episodes: Vec<&Episode> = self.of_season(season).collect();
        if episodes.is_empty() {
            return None;
        }
        episodes.sort_by_key(|e| e.number);
        let mut days: Vec<&str> = episodes.iter().filter_map(|e| e.aired.as_deref()).collect();
        days.sort_unstable();
        Some(json!({
            "season_number": season,
            "name": self.season_name(season),
            "air_date": days.first(),
            "episodes": episodes.iter().map(|e| json!({
                "id": own(number, e.id), "show_id": number, "season_number": season,
                "episode_number": e.number, "name": e.name, "overview": e.overview,
                "air_date": e.aired, "runtime": e.runtime,
            })).collect::<Vec<_>>(),
        }))
    }
}

/// An episode's number as its show's: in the range of the source both are from.
fn own(show: i64, episode: i64) -> i64 {
    match Source::of(show) {
        Source::Tvdb(_) => Source::Tvdb(episode).number(),
        Source::Tvmaze(_) => Source::Tvmaze(episode).number(),
        Source::Tmdb(_) => episode,
    }
}

/// Both sources say `Ended`; what runs, returns or is planned is a returning series at TMDB.
fn status(said: Option<&str>) -> Option<String> {
    Some(match said? {
        "Ended" => "Ended".to_string(),
        "" => return None,
        _ => "Returning Series".to_string(),
    })
}

/// A summary without its marks: TVmaze writes HTML.
fn plain(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut inside = false;
    for c in html.chars() {
        match c {
            '<' => inside = true,
            '>' if inside => inside = false,
            c if !inside => out.push(c),
            _ => {}
        }
    }
    out.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn haunting() -> Show {
        let series = json!({
            "id": 345246, "name": "La maldición", "overview": "x", "firstAired": "2018-10-12",
            "status": {"name": "Ended"}, "originalLanguage": "eng", "originalCountry": "usa",
            "image": "https://artworks.thetvdb.com/banners/series/345246/posters/a.jpg",
            "averageRuntime": 57, "genres": [{"name": "Horror"}],
            "originalNetwork": {"name": "Netflix"},
            "contentRatings": [{"name": "TV-MA", "country": "usa"}],
            "remoteIds": [{"id": "haunting", "type": 6}, {"id": "tt6763664", "type": 2}],
            "translations": {"nameTranslations": [{"name": "Spuk", "language": "deu"},
                {"name": "The Haunting", "language": "eng"}]},
            "seasons": [{"number": 0, "type": {"type": "official"}},
                {"number": 1, "type": {"type": "official"}, "name": "The Haunting of Hill House"},
                {"number": 1, "type": {"type": "absolute"}},
                {"number": 2, "type": {"type": "official"}, "name": "The Haunting of Bly Manor"}]
        });
        let row = |id: i64, season: i32, number: i32, aired: &str| {
            json!({"id": id, "seasonNumber": season, "number": number, "name": format!("E{id}"),
                   "aired": aired, "runtime": 60, "isMovie": 0})
        };
        let rows = [
            row(1, 1, 1, "2018-10-12"),
            row(2, 1, 2, "2018-10-12"),
            row(4, 2, 2, "2027-02-01"),
            row(3, 2, 1, "2020-10-09"),
        ];
        Show::tvdb(&series, &rows).unwrap()
    }

    #[test]
    fn a_tvdb_show_reads_as_a_tmdb_record() {
        let show = haunting();
        let number = Source::Tvdb(345_246).number();
        let title = show.title(number, "2026-12-31");
        assert_eq!(title["id"], number);
        assert_eq!(title["name"], "The Haunting");
        assert_eq!(title["status"], "Ended");
        assert_eq!(title["external_ids"]["tvdb_id"], 345_246);
        assert_eq!(title["external_ids"]["imdb_id"], "tt6763664");
        assert_eq!(title["origin_country"], json!(["US"]));
        assert_eq!(title["original_language"], "en");
        assert_eq!(title["content_ratings"]["results"][0]["iso_3166_1"], "US");
        let seasons = title["seasons"].as_array().unwrap();
        assert_eq!(seasons.len(), 2, "a season without episodes is none");
        assert_eq!(seasons[1]["name"], "The Haunting of Bly Manor");
        assert_eq!(seasons[1]["episode_count"], 2);
        // What has aired and what comes, by the day it is asked on.
        assert_eq!(title["last_episode_to_air"]["air_date"], "2020-10-09");
        assert_eq!(title["next_episode_to_air"]["air_date"], "2027-02-01");

        let season = show.season_record(number, 2).unwrap();
        let of = |key: &str| -> Vec<&Value> {
            season["episodes"]
                .as_array()
                .unwrap()
                .iter()
                .map(|e| &e[key])
                .collect()
        };
        assert_eq!(of("episode_number"), [1, 2]);
        assert_eq!(of("id")[0], &json!(Source::Tvdb(3).number()));
        assert_eq!(of("show_id")[0], &json!(number));
        assert_eq!(show.season_record(number, 3), None);
    }

    #[test]
    fn a_tvmaze_show_reads_as_a_tmdb_record() {
        let show = Show::tvmaze(&json!({
            "id": 3593, "name": "Taboo", "status": "Running", "premiered": "2017-01-07",
            "language": "English", "genres": ["Drama"], "averageRuntime": 58,
            "network": {"name": "BBC One", "country": {"code": "GB"}},
            "externals": {"thetvdb": 292157, "imdb": "tt3647998"},
            "summary": "<p>1814: James &amp; London</p>", "officialSite": "http://example.org/",
            "_embedded": {"seasons": [{"number": 1, "name": ""}], "episodes": [
                {"id": 989920, "season": 1, "number": 1, "name": "Episode 1", "airdate": "2017-01-07"},
                {"id": 989921, "season": 1, "number": null, "name": "A special", "airdate": ""}]}
        }))
        .unwrap();
        let number = Source::Tvmaze(3593).number();
        let title = show.title(number, "2026-12-31");
        assert_eq!(title["status"], "Returning Series");
        assert_eq!(title["overview"], "1814: James & London");
        assert_eq!(title["networks"][0]["name"], "BBC One");
        assert_eq!(title["seasons"][0]["name"], "Season 1");
        assert_eq!(title["seasons"][0]["episode_count"], 1);
        assert_eq!(
            show.season_record(number, 1).unwrap()["episodes"][0]["name"],
            "Episode 1"
        );
    }
}
