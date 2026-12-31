//! A short-lived, per-installation index for Shows. Keep the search and sort facts,
//! not posters, display rows or a separate copy for every filter combination.
//! Recheck membership on every request and resolve only the page's display cells.
use super::{
    BrowseQuery, Filter, MEDIA_TERMS, RATINGS, WORDS, filters, projection_fields, rating_scale,
};
use crate::api::pages::{cache::LIBRARY_KEEP, library, show_scope};
use crate::api::state::AppState;
use crate::catalog::{model::TitleKind, store};
use crate::core::error::{AppError, AppResult};
use chrono::{DateTime, NaiveDate, TimeDelta, Utc};
use serde::Serialize;
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};
use utoipa::ToSchema;

const VIEWS: [&str; 10] = [
    "all",
    "missing",
    "below",
    "soon",
    "recent",
    "continuing",
    "ended",
    "monitored",
    "wanted",
    "unmonitored",
];
const FACETS: [&str; 12] = [
    "network",
    "status",
    "video",
    "depth",
    "range",
    "audio",
    "channels",
    "genre",
    "decade",
    "certification",
    "profile",
    "library",
];
const SORTS: [&str; 16] = [
    "title",
    "network",
    "status",
    "seasons",
    "episodes",
    "nextAir",
    "size",
    "added",
    "state",
    "certification",
    "library",
    "profile",
    "plays",
    "video",
    "audio",
    "year",
];

#[derive(Default, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(in crate::api::pages) struct ShowBrowse {
    pub(in crate::api::pages) columns: Vec<String>,
    #[schema(value_type = Vec<Vec<Object>>)]
    pub(in crate::api::pages) rows: Vec<Vec<Value>>,
    words: BTreeMap<String, Vec<String>>,
    total: usize,
    library_total: usize,
    library_bytes: i64,
    episodes: i64,
    have: i64,
    views: BTreeMap<String, usize>,
    facets: BTreeMap<String, BTreeMap<String, usize>>,
    sources: Vec<String>,
    ready: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    ids: Option<Vec<String>>,
}

pub(in crate::api::pages) struct Index {
    inventory: Vec<(i64, i64)>,
    rows: Vec<Show>,
}

struct Show {
    id: i64,
    title_key: Option<Vec<u8>>,
    sort_title: String,
    search: String,
    facets: BTreeMap<String, Vec<String>>,
    state: String,
    monitored: Option<bool>,
    seasons: i64,
    episodes: i64,
    have: i64,
    size: Option<i64>,
    plays: i64,
    year: Option<i64>,
    added: Option<DateTime<Utc>>,
    airing: Option<NaiveDate>,
    library: String,
    video: String,
    audio: String,
}

impl Show {
    fn new(
        id: i64,
        sort_title: String,
        row: Vec<Value>,
        names: &HashMap<String, String>,
    ) -> AppResult<Self> {
        let item = Value::Object(
            library::SHOW_COLUMNS
                .into_iter()
                .map(str::to_owned)
                .zip(row)
                .collect(),
        );
        let (facets, search) = projection_fields(&item);
        let facets: BTreeMap<String, Vec<String>> =
            serde_json::from_value(facets).map_err(|e| AppError::Internal(e.to_string()))?;
        let library = facets
            .get("library")
            .into_iter()
            .flatten()
            .map(|id| names.get(id).unwrap_or(id).as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let media = &item["media"][0];
        let video = [
            media["video"].as_str().map(str::to_owned),
            media["bitDepth"].as_i64().map(|n| format!("{n}-bit")),
            media["range"].as_str().map(str::to_owned),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
        let audio = [media["audio"].as_str(), media["channels"].as_str()]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" ");
        Ok(Self {
            id,
            sort_title,
            search,
            facets,
            library,
            video,
            audio,
            title_key: library::movie_sort_key(item["title"].as_str().unwrap_or_default()),
            state: match item["state"].as_str().unwrap_or_default() {
                "inPlex" => "In Plex",
                "attention" => "Needs attention",
                "unaired" => "Not aired",
                value => value,
            }
            .to_owned(),
            monitored: item["monitored"].as_bool(),
            seasons: item["seasons"].as_i64().unwrap_or_default(),
            episodes: item["episodes"].as_i64().unwrap_or_default(),
            have: item["have"].as_i64().unwrap_or_default(),
            size: item["size"].as_i64(),
            plays: item["plays"].as_i64().unwrap_or_default(),
            year: item["year"].as_i64(),
            added: item["added"].as_str().and_then(|s| s.parse().ok()),
            airing: item["nextAir"].as_str().and_then(|s| s.parse().ok()),
        })
    }

    fn first(&self, key: &str) -> Option<&str> {
        self.facets.get(key)?.first().map(String::as_str)
    }

    fn rating(&self, key: &str) -> Option<f64> {
        self.first(key)?.parse().ok()
    }

    fn in_view(
        &self,
        view: &str,
        now: DateTime<Utc>,
        monitored: Option<bool>,
        missing: bool,
        below: bool,
    ) -> bool {
        match view {
            "missing" => missing,
            "below" => below,
            "soon" => self
                .airing
                .is_some_and(|day| (0..=14).contains(&(day - now.date_naive()).num_days())),
            "recent" => self
                .added
                .is_some_and(|date| date >= now - TimeDelta::days(30)),
            "continuing" | "ended" => self.first("status") == Some(view),
            "wanted" => monitored == Some(true) && (below || missing),
            "monitored" => monitored == Some(true),
            "unmonitored" => monitored == Some(false),
            _ => true,
        }
    }

    fn matches(&self, key: &str, filter: &Filter) -> bool {
        match filter {
            Filter::Values(wanted) => self
                .facets
                .get(key)
                .is_some_and(|values| values.iter().any(|v| wanted.contains(v))),
            Filter::Rating { min, max } => self
                .rating(key)
                .is_some_and(|n| min.is_none_or(|m| n >= m) && max.is_none_or(|m| n <= m)),
        }
    }

    fn counts(&self, choices: Option<&super::scope::Scope>) -> (i64, i64) {
        choices.map_or((self.have, self.episodes), |c| {
            c.counts.get(&self.id).map_or((0, 0), |(have, total)| {
                (i64::from(*have), i64::from(total.unwrap_or_default()))
            })
        })
    }

    fn compare(
        &self,
        other: &Self,
        key: &str,
        desc: bool,
        choices: Option<&super::scope::Scope>,
    ) -> Ordering {
        fn cmp<T: PartialOrd>(a: Option<T>, b: Option<T>, desc: bool) -> Ordering {
            match (a, b) {
                (Some(x), Some(y)) => {
                    let order = x.partial_cmp(&y).unwrap_or(Ordering::Equal);
                    if desc { order.reverse() } else { order }
                }
                (a, b) => a.is_none().cmp(&b.is_none()),
            }
        }
        let progress = |s: &Self| {
            let (have, episodes) = s.counts(choices);
            if episodes > 0 {
                10_000_000. * have as f64 / episodes as f64 + episodes as f64
            } else {
                0.
            }
        };
        let text = |a: &str, b: &str| {
            cmp(
                (!a.is_empty()).then(|| a.to_lowercase()),
                (!b.is_empty()).then(|| b.to_lowercase()),
                desc,
            )
        };
        match key {
            "title" => cmp(self.title_key.as_ref(), other.title_key.as_ref(), desc),
            "episodes" => cmp(Some(progress(self)), Some(progress(other)), desc),
            "seasons" => cmp(Some(self.seasons), Some(other.seasons), desc),
            "plays" => cmp(Some(self.plays), Some(other.plays), desc),
            "year" => cmp(self.year, other.year, desc),
            "size" => cmp(self.size, other.size, desc),
            "added" => cmp(self.added, other.added, desc),
            "nextAir" => cmp(self.airing, other.airing, desc),
            "state" => text(
                choices
                    .and_then(|c| c.show_state(self.id, &self.state))
                    .unwrap_or(&self.state),
                choices
                    .and_then(|c| c.show_state(other.id, &other.state))
                    .unwrap_or(&other.state),
            ),
            "profile" if choices.is_some() => text(
                choices
                    .and_then(|c| c.profiles.get(&self.id))
                    .map_or("", String::as_str),
                choices
                    .and_then(|c| c.profiles.get(&other.id))
                    .map_or("", String::as_str),
            ),
            "video" => text(&self.video, &other.video),
            "audio" => text(&self.audio, &other.audio),
            "library" => text(&self.library, &other.library),
            k if rating_scale(k).is_some() => cmp(self.rating(k), other.rating(k), desc),
            k => text(
                self.first(k).unwrap_or_default(),
                other.first(k).unwrap_or_default(),
            ),
        }
        .then_with(|| self.sort_title.cmp(&other.sort_title))
        .then_with(|| self.id.cmp(&other.id))
    }
}

async fn build(state: &AppState, inventory: &[(i64, i64)]) -> AppResult<Index> {
    let mut ids: Vec<_> = inventory.iter().map(|&(id, _)| id).collect();
    ids.dedup();
    let names: HashMap<_, _> =
        sqlx::query_as::<_, (String, String)>("SELECT id, name FROM workspace_library_sources")
            .fetch_all(&state.pool)
            .await?
            .into_iter()
            .collect();
    let mut rows = Vec::with_capacity(ids.len());
    let policy = state.policy.current();
    // Bound the intermediate catalog rows even on a cold read of a large library.
    for batch in ids.chunks(512) {
        let cells = library::cells(
            &state.pool,
            TitleKind::Show,
            &policy.policy,
            Some(batch),
            false,
        )
        .await?;
        for (id, sort, row) in cells {
            rows.push(Show::new(id, sort, row, &names)?);
        }
    }
    // Most reads are title ascending, including every subsequent block in the default view.
    rows.sort_unstable_by(|a, b| a.compare(b, "title", false, None));
    Ok(Index {
        inventory: inventory.to_vec(),
        rows,
    })
}

fn selection(id: i64) -> String {
    format!("local-show-{id}")
}

pub(in crate::api::pages) async fn answer(
    state: &AppState,
    q: BrowseQuery,
    acquire: bool,
) -> AppResult<ShowBrowse> {
    let view = q.view.as_deref().unwrap_or("all");
    let sort = q.sort.as_deref().unwrap_or(match view {
        "recent" => "added",
        "soon" => "nextAir",
        _ => "title",
    });
    let dir = q
        .dir
        .as_deref()
        .unwrap_or(if view == "recent" && q.sort.is_none() {
            "desc"
        } else {
            "asc"
        });
    let page = q.page.unwrap_or(1);
    let size = q.size.unwrap_or(100);
    if !VIEWS.contains(&view)
        || (!SORTS.contains(&sort) && rating_scale(sort).is_none())
        || !matches!(dir, "asc" | "desc")
        || !matches!(q.select.as_deref(), None | Some("ids"))
    {
        return Err(AppError::bad_request(
            "Unknown show view, sort, direction or selection",
        ));
    }
    if page < 1 || !(1..=250).contains(&size) {
        return Err(AppError::bad_request(
            "page starts at one and size must be between 1 and 250",
        ));
    }
    let filters = filters(q.filters.as_deref(), &FACETS)?;
    let mut result = ShowBrowse {
        columns: library::SHOW_COLUMNS
            .into_iter()
            .chain(["cutoffMet", "selectionId"])
            .map(str::to_owned)
            .collect(),
        views: VIEWS.iter().map(|&v| (v.to_owned(), 0)).collect(),
        words: WORDS.clone(),
        ready: true,
        ids: q.select.is_some().then(Vec::new),
        ..Default::default()
    };
    let scope: Option<HashSet<i64>> = if let Some(library) = &q.library {
        let mut ids = show_scope(state, library, acquire).await?;
        ids.extend(store::discovered_shows(&state.pool, library).await?);
        if ids.is_empty() {
            return Ok(result);
        }
        Some(ids.into_iter().collect())
    } else {
        None
    };
    let (choices, below, gaps) = {
        let mut db = state.pool.begin().await?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
            .execute(&mut *db)
            .await?;
        let mut choices = if let Some(id) = &q.library {
            let active = state.policy.current();
            super::scope::scope(&mut db, id, "show", acquire, &active.policy).await?
        } else {
            None
        };
        let below = super::scope::below(state, &mut db, choices.as_ref(), "show").await?;
        let gaps = if let (Some(id), Some(c)) = (&q.library, &mut choices)
            && c.source.as_ref().is_some_and(|s| s.native)
        {
            Some(super::scope::native_episodes(state, &mut db, id, c).await?)
        } else {
            None
        };
        db.commit().await?;
        (choices, below, gaps)
    };
    let inventory = store::show_inventory(&state.pool).await?;
    let index = state
        .pages
        .show_index
        .get_if(
            |idx| idx.inventory == inventory,
            || async { Ok::<_, AppError>((build(state, &inventory).await?, LIBRARY_KEEP)) },
        )
        .await?;
    let scoped: Vec<_> = index
        .rows
        .iter()
        .filter(|s| scope.as_ref().is_none_or(|ids| ids.contains(&s.id)))
        .collect();
    let terms: Vec<_> =
        q.q.as_deref()
            .unwrap_or_default()
            .split_whitespace()
            .map(str::to_lowercase)
            .map(|term| {
                let word = MEDIA_TERMS.contains(&term)
                    || scoped.iter().any(|s| {
                        s.facets
                            .get("_terms")
                            .is_some_and(|values| values.contains(&term))
                    });
                (term, word)
            })
            .collect();
    let now = Utc::now();
    let mut matches = Vec::new();
    let mut sources = [false; RATINGS.len()];
    let facets = q.facets.unwrap_or(true) && q.select.is_none();
    for s in scoped {
        result.library_total += 1;
        result.library_bytes = result
            .library_bytes
            .saturating_add(s.size.unwrap_or_default());
        let (have, episodes) = s.counts(choices.as_ref());
        result.episodes += episodes;
        result.have += have;
        let monitored = choices.as_ref().map_or(s.monitored, |c| c.monitored(s.id));
        let gap = gaps
            .as_ref()
            .map_or(episodes > have, |ids| ids.contains(&s.id));
        let low = below.contains(&s.id);
        for (name, count) in &mut result.views {
            *count += usize::from(s.in_view(name, now, monitored, gap, low));
        }
        for (i, (_, key, _)) in RATINGS.iter().enumerate() {
            sources[i] |= s.facets.contains_key(*key);
        }
        if !s.in_view(view, now, monitored, gap, low)
            || !terms.iter().all(|(term, word)| {
                s.search
                    .match_indices(term)
                    .any(|(i, _)| !word || !s.search[..i].ends_with(char::is_alphanumeric))
            })
        {
            continue;
        }
        // A facet's alternatives exclude every other filter but its own. A row
        // missing two filters contributes to neither counts nor results.
        let mut unmet = filters
            .iter()
            .filter(|(key, f)| {
                if key.as_str() == "profile"
                    && let (Some(c), Filter::Values(wanted)) = (&choices, f)
                {
                    !c.profiles.get(&s.id).is_some_and(|p| wanted.contains(p))
                } else {
                    !s.matches(key, f)
                }
            })
            .map(|(key, _)| key);
        let missing = unmet.next();
        if unmet.next().is_some() {
            continue;
        }
        if facets {
            if let Some(c) = &choices
                && missing.is_none_or(|m| m == "profile")
                && let Some(value) = c.profiles.get(&s.id)
            {
                *result
                    .facets
                    .entry("profile".into())
                    .or_default()
                    .entry(value.clone())
                    .or_default() += 1;
            }
            for (key, values) in &s.facets {
                if key == "profile" && choices.is_some() {
                    continue;
                }
                if !FACETS.contains(&key.as_str()) || missing.is_some_and(|m| m != key) {
                    continue;
                }
                let counts = result.facets.entry(key.clone()).or_default();
                for value in values {
                    *counts.entry(value.clone()).or_default() += 1;
                }
            }
        }
        if missing.is_none() {
            matches.push(s);
        }
    }
    result.sources = RATINGS
        .iter()
        .zip(sources)
        .filter(|(_, used)| *used)
        .map(|((source, _, _), _)| (*source).to_owned())
        .collect();
    if sort != "title" || dir == "desc" {
        matches.sort_unstable_by(|a, b| a.compare(b, sort, dir == "desc", choices.as_ref()));
    }
    result.total = matches.len();
    if q.select.is_some() {
        result.ids = Some(matches.iter().map(|s| selection(s.id)).collect());
        return Ok(result);
    }
    if matches.is_empty() {
        return Ok(result);
    }
    let last = (matches.len() as i64 - 1) / size + 1;
    let start = ((page.min(last) - 1) * size) as usize;
    let ids: Vec<_> = matches
        .iter()
        .skip(start)
        .take(size as usize)
        .map(|s| s.id)
        .collect();
    let cells = library::library_cells(
        &state.pool,
        TitleKind::Show,
        &state.policy.current().policy,
        Some(&ids),
    )
    .await?;
    let mut rows: HashMap<_, _> = cells.into_iter().map(|(id, _, row)| (id, row)).collect();
    for id in ids {
        if let Some(mut row) = rows.remove(&id) {
            if let Some(c) = &choices {
                for (i, key) in library::SHOW_COLUMNS.iter().enumerate() {
                    match *key {
                        "state" => {
                            if let Some(value) =
                                c.show_state(id, row[i].as_str().unwrap_or_default())
                            {
                                row[i] = Value::String(value.to_owned());
                            }
                        }
                        "monitored" => row[i] = serde_json::json!(c.monitored(id)),
                        "profile" => row[i] = serde_json::json!(c.profiles.get(&id)),
                        "have" => row[i] = serde_json::json!(c.counts.get(&id).map(|v| v.0)),
                        "episodes" => {
                            row[i] = serde_json::json!(c.counts.get(&id).and_then(|v| v.1))
                        }
                        _ => {}
                    }
                }
            }
            row.push(if below.contains(&id) {
                Value::Bool(false)
            } else {
                Value::Null
            });
            row.push(Value::String(selection(id)));
            result.rows.push(row);
        } else {
            // A deletion raced this page. Let the table retry against fresh membership.
            result.ready = false;
            result.rows.clear();
            break;
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn show_search_and_filters_keep_the_network_media_aliases_and_rating_scale() {
        let item = json!({
            "title": "Signal", "network": "Example", "status": "continuing",
            "media": [{"video":"H.264","bitDepth":10},{"video":"HEVC"}],
            "ratingSources": [{"source":"rtCritics","score":85,"scale":100}]
        });
        let row = library::SHOW_COLUMNS
            .iter()
            .map(|&k| item[k].clone())
            .collect();
        let show = Show::new(1, "signal".into(), row, &HashMap::new()).unwrap();
        assert!(show.search.contains("example"));
        assert!(show.search.contains("x264"));
        let choices = filters(
            Some(r#"{"video":["HEVC"],"network":["Example"],"rt":["min=83","max=90"]}"#),
            &FACETS,
        )
        .unwrap();
        assert!(choices.iter().all(|(k, v)| show.matches(k, v)));
        assert!(!show.matches(
            "rt",
            &Filter::Rating {
                min: Some(90.),
                max: None
            }
        ));
    }
}
