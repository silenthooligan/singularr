//! Paged movie reads over the persistent, incrementally maintained title projection.

mod cache;
mod scope;
pub(super) mod shows;
use super::{labels, library::MOVIE_COLUMNS};
use crate::api::state::AppState;
use crate::core::error::{AppError, AppResult};
pub(super) use cache::BrowseCache;
use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgConnection, Postgres, QueryBuilder};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;
use utoipa::{IntoParams, ToSchema};

const PAGE_SIZE: i64 = 24;
const SELECTION_ID: &str = "'local-movie-' || b.title_id::text";
const VIEWS: [&str; 10] = [
    "all",
    "missing",
    "below",
    "editions",
    "check",
    "recent",
    "unreleased",
    "monitored",
    "wanted",
    "unmonitored",
];
const FACETS: [&str; 13] = [
    "resolution",
    "source",
    "video",
    "depth",
    "range",
    "audio",
    "channels",
    "genre",
    "decade",
    "certification",
    "profile",
    "edition",
    "library",
];
// The source names are stable provider identities. The facet keys preserve saved table addresses.
const RATINGS: [(&str, &str, f64); 7] = [
    ("rtCritics", "rt", 100.),
    ("rtAudience", "rtAudience", 100.),
    ("imdb", "imdb", 10.),
    ("tmdb", "rating", 10.),
    ("metacritic", "metacritic", 100.),
    ("trakt", "trakt", 10.),
    ("tvdb", "tvdb", 10.),
];
static WORDS: LazyLock<BTreeMap<String, Vec<String>>> = LazyLock::new(labels::media_words);
static MEDIA_TERMS: LazyLock<BTreeSet<String>> = LazyLock::new(|| {
    WORDS
        .iter()
        .flat_map(|(name, aliases)| std::iter::once(name).chain(aliases))
        .flat_map(|s| s.split_whitespace().map(str::to_lowercase))
        .collect()
});

fn strings(v: &Value) -> impl Iterator<Item = &str> {
    v.as_array().into_iter().flatten().filter_map(Value::as_str)
}

/// Derive search aliases and unique facet values once when writing a title. A movie
/// contributes at most once to each facet value even when several files share it.
pub(super) fn projection_fields(item: &Value) -> (Value, String) {
    let mut facets: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    let mut add = |key, value: &str| {
        if !value.is_empty() {
            facets.entry(key).or_default().insert(value.to_owned());
        }
    };
    let mut search = Vec::new();
    for key in ["title", "studio", "collection", "group", "network"] {
        if let Some(value) = item[key].as_str() {
            search.push(value.to_owned());
        }
    }
    if let Some(year) = item["year"].as_i64().filter(|n| *n != 0) {
        search.push(year.to_string());
        add("decade", &format!("{}s", year.div_euclid(10) * 10));
    }
    for (column, key) in [("genres", "genre"), ("editions", "edition")] {
        for value in strings(&item[column]) {
            add(key, value);
            search.push(value.to_owned());
        }
    }
    for key in ["source", "certification", "profile", "network", "status"] {
        if let Some(value) = item[key].as_str() {
            add(key, value);
        }
    }
    if let Some(lines) = item["resolution"].as_i64().filter(|&n| n > 0) {
        add(
            "resolution",
            match lines {
                2160.. => "4K",
                1080.. => "1080p",
                720.. => "720p",
                _ => "SD",
            },
        );
    }
    let mut sections = strings(&item["nativeLibraries"]).peekable();
    if sections.peek().is_some() {
        for section in sections {
            add("library", section);
        }
    } else if let Some(library) = item["library"].as_str() {
        add("library", library);
    }
    for media in item["media"].as_array().into_iter().flatten() {
        for key in ["video", "range", "audio", "channels", "depth"] {
            let depth;
            let name = if key == "depth" {
                let Some(n) = media["bitDepth"].as_u64().filter(|n| *n > 0) else {
                    continue;
                };
                depth = format!("{n}-bit");
                &depth
            } else {
                let Some(name) = media[key].as_str() else {
                    continue;
                };
                name
            };
            add(key, name);
            if matches!(key, "video" | "range" | "audio") {
                for term in name.split_whitespace() {
                    add("_terms", &term.to_lowercase());
                }
            }
            search.push(name.to_owned());
            if let Some(aliases) = WORDS.get(name) {
                search.extend(aliases.iter().cloned());
            }
        }
    }
    for (source, key, scale) in RATINGS {
        if let Some(score) = item["ratingSources"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|f| f["source"] == source && f["scale"].as_f64() == Some(scale))
            .filter_map(|f| f["score"].as_f64())
            .find(|s| (0.0..=scale).contains(s))
        {
            add(key, &score.to_string());
        }
    }
    (json!(facets), search.join(" ").to_lowercase())
}

#[derive(Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(super) struct BrowseQuery {
    /// Search titles, genres and media names, plus movie studios and editions or show networks.
    q: Option<String>,
    /// Saved view. Shows also support soon, continuing and ended. Movies support editions and unreleased.
    view: Option<String>,
    /// Media server library ID.
    library: Option<String>,
    /// Table column key. Defaults to title, added for recent or nextAir for soon.
    sort: Option<String>,
    /// asc or desc.
    dir: Option<String>,
    /// One-based page number. A page beyond the final page returns the final page.
    page: Option<i64>,
    /// Rows per page (1 to 250, default 24 for movies or 100 for shows).
    size: Option<i64>,
    /// JSON object of facet keys and selected string values. Rating ranges use min=N and max=N.
    filters: Option<String>,
    /// Set to false to skip filter counts and return an empty facets object. Defaults to true.
    facets: Option<bool>,
    /// Set to ids for every matching selectionId, including local titles without a TMDB ID.
    select: Option<String>,
}

#[derive(Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct MovieBrowse {
    pub(in crate::api::pages) columns: Vec<String>,
    #[schema(value_type = Vec<Vec<Object>>)]
    pub(in crate::api::pages) rows: Vec<Vec<Value>>,
    words: BTreeMap<String, Vec<String>>,
    total: i64,
    library_total: i64,
    library_bytes: i64,
    views: BTreeMap<String, i64>,
    facets: BTreeMap<String, BTreeMap<String, i64>>,
    sources: Vec<String>,
    ready: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    ids: Option<Vec<String>>,
}

impl MovieBrowse {
    fn empty(select: bool, ready: bool) -> Self {
        Self {
            columns: MOVIE_COLUMNS
                .into_iter()
                .chain(["selectionId"])
                .map(str::to_owned)
                .collect(),
            rows: Vec::new(),
            words: WORDS.clone(),
            total: 0,
            library_total: 0,
            library_bytes: 0,
            views: VIEWS.iter().map(|&v| (v.to_owned(), 0)).collect(),
            facets: BTreeMap::new(),
            sources: Vec::new(),
            ready,
            ids: select.then(Vec::new),
        }
    }
}

type Builder = QueryBuilder<Postgres>;
type Choices = BTreeMap<String, Vec<String>>;
type SummaryRow = (
    i64,
    sqlx::types::Json<BTreeMap<String, i64>>,
    Vec<String>,
    Option<DateTime<Utc>>,
);

fn rating_scale(key: &str) -> Option<f64> {
    RATINGS
        .iter()
        .find(|(_, k, _)| *k == key)
        .map(|(_, _, scale)| *scale)
}

enum Filter {
    Values(Vec<String>),
    Rating { min: Option<f64>, max: Option<f64> },
}

fn filters(input: Option<&str>, facets: &[&str]) -> AppResult<BTreeMap<String, Filter>> {
    let choices: Choices = serde_json::from_str(input.unwrap_or("{}"))
        .map_err(|_| AppError::bad_request("filters must be a JSON object of string arrays"))?;
    let mut out = BTreeMap::new();
    for (key, values) in choices {
        let filter = if let Some(scale) = rating_scale(&key) {
            let (mut min, mut max) = (None, None);
            for value in &values {
                let (edge, text) = value
                    .split_once('=')
                    .ok_or_else(|| AppError::bad_request("ratings use min=N and max=N"))?;
                let n = text
                    .parse::<f64>()
                    .ok()
                    .filter(|n| (0.0..=scale).contains(n))
                    .ok_or_else(|| {
                        AppError::bad_request("rating bound outside the source scale")
                    })?;
                match edge {
                    "min" if min.is_none() => min = Some(n),
                    "max" if max.is_none() => max = Some(n),
                    _ => return Err(AppError::bad_request("ratings use one min and one max")),
                }
            }
            Filter::Rating { min, max }
        } else if facets.contains(&key.as_str()) {
            Filter::Values(values.clone())
        } else {
            return Err(AppError::bad_request("unknown library facet"));
        };
        if !values.is_empty() {
            out.insert(key, filter);
        }
    }
    Ok(out)
}

fn order(key: &str) -> AppResult<String> {
    let expr = match key {
        "title" => "b.sort_key",
        "quality" => {
            "COALESCE((b.item->>'resolution')::bigint,0)*10 + (NULLIF(b.item->>'hdr','') IS NOT NULL)::integer"
        }
        "editions" => {
            "COALESCE(jsonb_array_length(b.item->'editions'),0)*100 + CASE WHEN b.item#>>'{editions,0}'='Theatrical' THEN 0 ELSE 1 END"
        }
        "runtime" | "files" | "size" | "score" | "plays" | "year" => {
            return Ok(format!("(b.item->>'{key}')::bigint"));
        }
        "added" => r#"rtrim(b.item->>'added','Z') COLLATE "C""#,
        "released" => "b.item->>'released'",
        "video" => {
            "concat_ws(' · ', b.item#>>'{media,0,video}', (b.item#>>'{media,0,bitDepth}')||'-bit', b.item#>>'{media,0,range}')"
        }
        "audio" => {
            "COALESCE(NULLIF(concat_ws(' ',b.item#>>'{media,0,audio}',b.item#>>'{media,0,channels}'),''),b.item->>'audio')"
        }
        "state" => {
            "CASE b.item->>'state' WHEN 'inPlex' THEN 'In Plex' WHEN 'unreleased' THEN 'Not released' WHEN 'attention' THEN 'Needs attention' ELSE b.item->>'state' END"
        }
        "library" => {
            "(SELECT string_agg(COALESCE(l.name,k.value), ', ' ORDER BY k.ord) FROM jsonb_array_elements_text(b.facets->'library') WITH ORDINALITY k(value,ord) LEFT JOIN workspace_library_sources l ON l.id=k.value)"
        }
        "studio" | "certification" | "collection" | "profile" | "group" => {
            return Ok(format!(
                "NULLIF(b.item->>'{key}','') COLLATE movie_browse_text"
            ));
        }
        key if rating_scale(key).is_some() => {
            return Ok(format!("(b.facets->'{key}'->>0)::double precision"));
        }
        _ => return Err(AppError::bad_request("unknown movie sort")),
    };
    if matches!(key, "video" | "audio" | "library" | "state") {
        Ok(format!("NULLIF({expr},'') COLLATE movie_browse_text"))
    } else {
        Ok(expr.to_owned())
    }
}

struct Search {
    terms: Vec<(String, bool)>,
    library: Option<String>,
    library_name: Option<String>,
    owner_defined: bool,
    manager: Option<String>,
    acquire: bool,
    choices: Option<scope::Scope>,
    view: String,
    sort: String,
    descending: bool,
    page: i64,
    size: i64,
    filters: BTreeMap<String, Filter>,
    facets: bool,
    ids: bool,
    since: DateTime<Utc>,
}

impl Search {
    fn parse(q: BrowseQuery) -> AppResult<Self> {
        let view = q.view.as_deref().unwrap_or("all");
        if !VIEWS.contains(&view) {
            return Err(AppError::bad_request("unknown movie view"));
        }
        let dir = q
            .dir
            .as_deref()
            .unwrap_or(if view == "recent" && q.sort.is_none() {
                "desc"
            } else {
                "asc"
            });
        if !matches!(dir, "asc" | "desc") || !matches!(q.select.as_deref(), None | Some("ids")) {
            return Err(AppError::bad_request(
                "dir must be asc or desc and select must be ids",
            ));
        }
        let size = q.size.unwrap_or(PAGE_SIZE);
        let page = q.page.unwrap_or(1);
        if page < 1 || !(1..=250).contains(&size) {
            return Err(AppError::bad_request(
                "page starts at one and size must be between 1 and 250",
            ));
        }
        Ok(Self {
            terms: q
                .q
                .unwrap_or_default()
                .split_whitespace()
                .map(str::to_lowercase)
                .map(|s| {
                    let word = MEDIA_TERMS.contains(&s);
                    (s, word)
                })
                .collect(),
            view: view.to_owned(),
            library: q.library.filter(|s| !s.is_empty()),
            library_name: None,
            owner_defined: false,
            manager: None,
            acquire: false,
            choices: None,
            sort: order(q.sort.as_deref().unwrap_or(if view == "recent" {
                "added"
            } else {
                "title"
            }))?,
            descending: dir == "desc",
            page,
            size,
            filters: filters(q.filters.as_deref(), &FACETS)?,
            facets: q.facets.unwrap_or(true),
            ids: q.select.is_some(),
            since: Utc::now() - TimeDelta::days(30),
        })
    }

    // Apply profile and availability before counting, sorting, selecting IDs
    // or slicing a page. A missing movie has no local file facts.
    fn from(&self, b: &mut Builder) {
        let Some(c) = &self.choices else {
            b.push(" FROM movie_browse_titles b ");
            return;
        };
        b.push(" FROM (SELECT r.title_id,r.sort_title,r.sort_key,r.search_text,
              CASE WHEN gap THEN (r.item - ARRAY['resolution','source','codec','hdr','audio','group','media','score','size'])
                      || jsonb_build_object('files',0,'editions','[]'::jsonb,'state',
                        CASE WHEN r.item->>'state' IN ('attention','importing','downloading','requested')
                             THEN r.item->>'state' ELSE 'missing' END)
                   ELSE r.item END || jsonb_build_object('profile',e.profile) AS item,
              (CASE WHEN gap THEN r.facets - ARRAY['source','video','audio','depth','range','resolution','channels','edition','_terms']
                    ELSE r.facets END - 'profile') ||
                CASE WHEN nullif(e.profile,'') IS NULL THEN '{}'::jsonb
                     ELSE jsonb_build_object('profile',jsonb_build_array(e.profile)) END AS facets
             FROM movie_browse_titles r
             LEFT JOIN (");
        if c.source.as_ref().is_some_and(|s| s.native) {
            let (titles, names): (Vec<i64>, Vec<String>) = c.profiles.clone().into_iter().unzip();
            b.push("SELECT * FROM unnest(")
                .push_bind(titles)
                .push("::bigint[],")
                .push_bind(names)
                .push("::text[]) AS p(title_id,profile)");
        } else {
            b.push("SELECT title_id, max(profile) AS profile FROM title_engines WHERE engine=")
                .push_bind(c.manager())
                .push(" GROUP BY title_id HAVING count(*)=1");
        }
        b.push(
            ") e ON e.title_id=r.title_id
                CROSS JOIN LATERAL (SELECT r.title_id=ANY(",
        )
        .push_bind(c.missing.clone())
        .push(") AND r.item->>'state'<>'unreleased' AS gap) evidence) b ");
    }

    fn scope(&self, b: &mut Builder) {
        if let Some(id) = &self.library {
            if let Some(manager) = &self.manager {
                // A movie present in two managers can have only one display
                // library in the index. Scope by identity, never the label.
                b.push(" AND b.title_id IN (SELECT title_id FROM title_engines WHERE library_id=")
                    .push_bind(id.clone())
                    .push(" AND engine=")
                    .push_bind(manager.clone())
                    .push(")");
                return;
            }
            if self.owner_defined {
                // What the library's section holds, and what an active Native library has a
                // choice for (`native_monitoring`), held or not.
                b.push(" AND b.title_id IN (SELECT title_id FROM defined_plex_titles WHERE id=")
                    .push_bind(id.clone())
                    .push(
                        " UNION SELECT t.id FROM native_monitoring m
                          JOIN titles t ON t.kind = m.kind AND t.tmdb_id = m.tmdb_id
                          JOIN defined_libraries d ON d.id = m.library_id AND NOT d.archived
                           AND d.definition->'choices'->>'mode' = 'native'
                          WHERE m.library_id=",
                    )
                    .push_bind(id.clone())
                    .push(" AND ")
                    .push_bind(self.acquire)
                    .push(")");
                return;
            }
            b.push(" AND (b.facets @> ")
                .push_bind(json!({"library": [id]}));
            if let Some(name) = &self.library_name {
                b.push(" OR (COALESCE(jsonb_array_length(b.item->'nativeLibraries'),0)=0 AND b.item->>'library'=")
                    .push_bind(name.clone()).push(")");
            }
            b.push(")");
        }
    }

    fn base(&self, b: &mut Builder) {
        self.scope(b);
        b.push(" AND ");
        view_predicate(b, &self.view, self.since, self.choices.as_ref());
        for (term, word) in &self.terms {
            if *word {
                b.push(" AND b.search_text ~ ")
                    .push_bind(format!("(^|[^[:alnum:]]){}", regex::escape(term)));
            } else {
                let escaped = term
                    .replace('!', "!!")
                    .replace('%', "!%")
                    .replace('_', "!_");
                b.push(" AND b.search_text LIKE ")
                    .push_bind(format!("%{escaped}%"))
                    .push(" ESCAPE '!'");
            }
        }
    }

    fn chosen(&self, b: &mut Builder, counting_facets: bool) {
        for (key, filter) in &self.filters {
            b.push(" AND (");
            if counting_facets {
                b.push("f.key=").push_bind(key.clone()).push(" OR ");
            }
            match filter {
                Filter::Values(values) => {
                    for (i, value) in values.iter().enumerate() {
                        if i > 0 {
                            b.push(" OR ");
                        }
                        b.push("b.facets @> ").push_bind(json!({(key): [value]}));
                    }
                }
                Filter::Rating { min, max } => {
                    // Rating keys have been validated by rating_scale.
                    let score = format!("(b.facets->'{key}'->>0)::double precision");
                    b.push(format!("({score} IS NOT NULL"));
                    if let Some(n) = min {
                        b.push(format!(" AND {score} >= ")).push_bind(*n);
                    }
                    if let Some(n) = max {
                        b.push(format!(" AND {score} <= ")).push_bind(*n);
                    }
                    b.push(")");
                }
            }
            b.push(")");
        }
    }

    fn ordered(&self, b: &mut Builder) {
        let direction = if self.descending {
            " DESC NULLS LAST"
        } else {
            " ASC NULLS LAST"
        };
        b.push(" ORDER BY ");
        if self.sort == "b.sort_key" {
            // Match the bounded index, then compare the complete ICU keys inside each prefix.
            b.push("substring(b.sort_key FROM 1 FOR 256)")
                .push(direction)
                .push(",");
        }
        b.push(&self.sort)
            .push(direction)
            .push(",b.sort_title,b.title_id");
    }

    fn cached(&self) -> bool {
        self.library.is_none()
            && self.terms.is_empty()
            && self.filters.is_empty()
            && self.facets
            && !self.ids
            && self.page == 1
            && self.sort == "b.sort_key"
            && !self.descending
            && matches!(self.view.as_str(), "all" | "missing" | "below")
            && matches!(self.size, 24 | 25 | 50 | 100 | 250)
    }
}

fn view_predicate(
    b: &mut Builder,
    view: &str,
    since: DateTime<Utc>,
    choices: Option<&scope::Scope>,
) {
    // A catalog shortlist. The title still checks the target scope and release rules.
    if view == "wanted" {
        view_predicate(b, "monitored", since, choices);
        b.push(" AND (");
        view_predicate(b, "missing", since, choices);
        b.push(" OR ");
        view_predicate(b, "below", since, choices);
        b.push(")");
        return;
    }
    if let Some(c) = choices {
        let ids = match view {
            "monitored" => Some(&c.on),
            "unmonitored" => Some(&c.off),
            "below" => Some(&c.below),
            "missing" => Some(&c.missing),
            _ => None,
        };
        if let Some(ids) = ids {
            b.push("b.title_id = ANY(").push_bind(ids.clone()).push(")");
            if view == "missing" {
                b.push(" AND b.item->>'state'<>'unreleased'");
            }
            return;
        }
    }
    match view {
        "missing" => b.push("(b.item->>'files')::bigint=0 AND b.item->>'state'<>'unreleased' AND COALESCE(jsonb_array_length(b.item->'nativeLibraries'),0)=0"),
        "below" => b.push("b.item->>'cutoffMet'='false'"),
        "editions" => b.push("(jsonb_array_length(b.item->'editions')>1 OR (b.item->>'files')::bigint>1)"),
        "check" => b
            .push("EXISTS(SELECT FROM copies c JOIN titles t ON t.id=c.title_id WHERE c.title_id=b.title_id AND ")
            .push(crate::catalog::cuts::UNLIKE_LISTED)
            .push(")"),
        "recent" => b.push("(b.item->>'added')::timestamptz >= ").push_bind(since),
        "unreleased" => b.push("b.item->>'state'='unreleased'"),
        "monitored" => b.push("b.item->>'monitored'='true'"),
        "unmonitored" => b.push("b.item->>'monitored'='false'"),
        _ => b.push("TRUE"),
    };
}

struct LibrarySummary {
    bytes: i64,
    views: BTreeMap<String, i64>,
    sources: Vec<String>,
    expires: DateTime<Utc>,
}

const STATE: &str = "SELECT generation,ready FROM movie_browse_state WHERE singleton";

pub(super) async fn warm(state: &AppState) -> AppResult<()> {
    for view in ["all", "missing", "below"] {
        answer(
            state,
            BrowseQuery {
                view: Some(view.to_owned()),
                ..BrowseQuery::default()
            },
            true,
        )
        .await?;
    }
    Ok(())
}

pub(super) async fn answer(
    state: &AppState,
    query: BrowseQuery,
    acquire: bool,
) -> AppResult<MovieBrowse> {
    let mut q = Search::parse(query)?;
    q.acquire = acquire;
    if q.cached() {
        let (generation, ready): (i64, bool) = sqlx::query_as(STATE).fetch_one(&state.pool).await?;
        if !ready {
            return Ok(MovieBrowse::empty(false, false));
        }
        let at = q.since + TimeDelta::days(30);
        if let Some(page) =
            state
                .pages
                .movie_browse
                .pages
                .get(generation, (q.view.clone(), q.size), at)
        {
            return Ok((*page).clone());
        }
    }
    read(state, q).await
}

/// All metadata, IDs and page rows in an answer belong to the same committed projection.
async fn read(state: &AppState, mut q: Search) -> AppResult<MovieBrowse> {
    let mut tx = state.pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;
    let (generation, ready): (i64, bool) = sqlx::query_as(STATE).fetch_one(&mut *tx).await?;
    let mut result = MovieBrowse::empty(q.ids, ready);
    if !ready {
        tx.commit().await?;
        return Ok(result);
    }
    if let Some(id) = &q.library {
        q.owner_defined =
            sqlx::query_scalar("SELECT EXISTS(SELECT FROM defined_libraries WHERE id=$1)")
                .bind(id)
                .fetch_one(&mut *tx)
                .await?;
        let active = state.policy.current();
        q.choices = scope::scope(&mut tx, id, "movie", q.acquire, &active.policy).await?;
        if let Some(c) = &mut q.choices {
            c.below = scope::below(state, &mut tx, Some(c), "movie")
                .await?
                .into_iter()
                .collect();
        }
        if !q.owner_defined {
            q.manager = state
                .engines
                .arrs
                .iter()
                .map(|a| a.engine())
                .find(|e| e.library == *id && e.kind.as_str() == "movie")
                .map(|e| e.id.clone());
            q.library_name =
                sqlx::query_scalar("SELECT name FROM workspace_library_sources WHERE id=$1")
                    .bind(id)
                    .fetch_optional(&mut *tx)
                    .await?;
        }
    }
    // Media names without aliases can vary with the indexed files. A name is a prefix-only
    // search term when the library actually uses it, just like the table's media.terms.
    let unknown: Vec<_> = q
        .terms
        .iter()
        .filter(|(_, known)| !known)
        .map(|(term, _)| term.clone())
        .collect();
    if !unknown.is_empty() {
        let mut b = Builder::new("SELECT DISTINCT words.term FROM unnest(");
        b.push_bind(unknown).push(
            "::text[]) AS words(term) WHERE EXISTS (
            SELECT 1 FROM movie_browse_titles b
            WHERE b.facets @> jsonb_build_object('_terms',jsonb_build_array(words.term))",
        );
        q.scope(&mut b);
        b.push(")");
        let found: BTreeSet<String> = b
            .build_query_scalar()
            .fetch_all(&mut *tx)
            .await?
            .into_iter()
            .collect();
        for (term, known) in &mut q.terms {
            *known |= found.contains(term);
        }
    }
    let cache = &state.pages.movie_browse;
    let at = q.since + TimeDelta::days(30);
    let scope = (q.library.clone(), q.library_name.clone());
    // Link edits and inventory removal become visible at commit, independently of the movie index generation.
    let summary = if q.owner_defined || q.manager.is_some() || q.choices.is_some() {
        std::sync::Arc::new(library_summary(&mut tx, &q).await?)
    } else {
        match cache.libraries.get(generation, scope.clone(), at) {
            Some(summary) => summary,
            None => {
                let summary = library_summary(&mut tx, &q).await?;
                cache
                    .libraries
                    .put(generation, scope, at, summary.expires, summary)
            }
        }
    };
    result.library_bytes = summary.bytes;
    result.library_total = summary.views["all"];
    result.views.clone_from(&summary.views);
    result.sources.clone_from(&summary.sources);
    if result.library_total > 0 {
        if q.facets {
            facet_counts(&mut tx, &q, &mut result).await?;
        }
        result.total = if q.terms.is_empty() && q.filters.is_empty() {
            result.views[&q.view]
        } else {
            let mut b = Builder::new("SELECT count(*)");
            q.from(&mut b);
            b.push("WHERE TRUE");
            q.base(&mut b);
            q.chosen(&mut b, false);
            b.build_query_scalar().fetch_one(&mut *tx).await?
        };
        if result.total > 0 {
            let last = (result.total - 1) / q.size + 1;
            let offset = (q.page.min(last) - 1) * q.size;
            let mut b = Builder::new(format!("SELECT b.title_id,b.item,{SELECTION_ID}"));
            q.from(&mut b);
            b.push("WHERE TRUE");
            q.base(&mut b);
            q.chosen(&mut b, false);
            q.ordered(&mut b);
            b.push(" LIMIT ")
                .push_bind(q.size)
                .push(" OFFSET ")
                .push_bind(offset);
            let page: Vec<(i64, Value, String)> = b.build_query_as().fetch_all(&mut *tx).await?;
            result.rows = page
                .into_iter()
                .map(|(title_id, mut item, selection_id)| {
                    if let Some(c) = &q.choices {
                        item["monitored"] = json!(c.monitored(title_id));
                        item["cutoffMet"] = if c.below.contains(&title_id) {
                            json!(false)
                        } else {
                            Value::Null
                        };
                    }
                    MOVIE_COLUMNS
                        .iter()
                        .map(|&k| item.get_mut(k).map(Value::take).unwrap_or_default())
                        .chain([Value::String(selection_id)])
                        .collect()
                })
                .collect();
            if q.ids {
                let mut b = Builder::new(format!("SELECT {SELECTION_ID}"));
                q.from(&mut b);
                b.push("WHERE TRUE");
                q.base(&mut b);
                q.chosen(&mut b, false);
                q.ordered(&mut b);
                result.ids = Some(b.build_query_scalar().fetch_all(&mut *tx).await?);
            }
        }
    }
    tx.commit().await?;
    if q.cached() {
        cache.pages.put(
            generation,
            (q.view, q.size),
            at,
            summary.expires,
            result.clone(),
        );
    }
    Ok(result)
}

async fn library_summary(db: &mut PgConnection, q: &Search) -> AppResult<LibrarySummary> {
    let mut b = Builder::new(
        "SELECT COALESCE(sum((b.item->>'size')::bigint),0)::bigint, jsonb_build_object(",
    );
    for (i, view) in VIEWS.iter().enumerate() {
        if i > 0 {
            b.push(",");
        }
        b.push(format!("'{view}',count(*) FILTER (WHERE "));
        view_predicate(&mut b, view, q.since, q.choices.as_ref());
        b.push(")");
    }
    b.push("), array_remove(ARRAY[");
    for (i, (source, key, _)) in RATINGS.iter().enumerate() {
        if i > 0 {
            b.push(",");
        }
        b.push(format!(
            "CASE WHEN bool_or(b.facets ? '{key}') THEN '{source}'::text END"
        ));
    }
    b.push("], NULL), min((b.item->>'added')::timestamptz) FILTER (WHERE ");
    view_predicate(&mut b, "recent", q.since, None);
    b.push(")");
    q.from(&mut b);
    b.push("WHERE TRUE");
    q.scope(&mut b);
    let (bytes, sqlx::types::Json(views), sources, oldest_recent): SummaryRow =
        b.build_query_as().fetch_one(db).await?;
    // An absolute deadline includes the time still spent on facets, page rows and IDs.
    let tomorrow = q.since + TimeDelta::days(31);
    let expires = oldest_recent
        .map(|added| added + TimeDelta::days(30))
        .unwrap_or(tomorrow)
        .min(tomorrow);
    Ok(LibrarySummary {
        bytes,
        views,
        sources,
        expires,
    })
}

async fn facet_counts(
    db: &mut PgConnection,
    q: &Search,
    result: &mut MovieBrowse,
) -> AppResult<()> {
    let mut b = Builder::new("SELECT f.key,v.value,count(*)");
    q.from(&mut b);
    b.push(
        "
        CROSS JOIN LATERAL jsonb_each(b.facets) f(key,entries)
        CROSS JOIN LATERAL jsonb_array_elements_text(f.entries) v(value)
        WHERE f.key = ANY(",
    );
    b.push_bind(FACETS.iter().map(|&s| s.to_owned()).collect::<Vec<_>>())
        .push(")");
    q.base(&mut b);
    q.chosen(&mut b, true);
    b.push(" GROUP BY f.key,v.value");
    let counts: Vec<(String, String, i64)> = b.build_query_as().fetch_all(db).await?;
    for (key, value, count) in counts {
        result.facets.entry(key).or_default().insert(value, count);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
