//! Bounded owner review of standing Native choices. Reading the backlog uses
//! only previously fetched records, including when metadata is unavailable.
use super::*;
use crate::metadata::{records, store as cache};
use singularr_core::{decision::Holding, policy::evaluate};

const PAGE: i64 = 20;

// Old catalog imports and journal entries may predate label filtering.
// Keep the observation while withholding any transport details.
pub(super) fn label(value: String) -> String {
    if crate::core::safe_label(&value) {
        value
    } else {
        "Label withheld".into()
    }
}

/// The library shown when none is named: the one that monitors the most titles of this kind,
/// so that an empty library whose name comes first does not open the page with nothing.
pub(super) async fn fullest<'a>(
    pool: &PgPool,
    kind: TitleKind,
    libraries: &'a [DefinedLibrary],
) -> AppResult<Option<&'a DefinedLibrary>> {
    if libraries.len() < 2 {
        return Ok(libraries.first());
    }
    let ids: Vec<&str> = libraries.iter().map(|l| l.id.as_str()).collect();
    let most: Option<String> = sqlx::query_scalar(
        "SELECT library_id FROM native_monitoring WHERE kind=$1 AND library_id=ANY($2)
         GROUP BY library_id ORDER BY count(DISTINCT tmdb_id) FILTER (WHERE monitored) DESC,library_id
         LIMIT 1",
    )
    .bind(kind.as_str())
    .bind(&ids)
    .fetch_optional(pool)
    .await?;
    Ok(libraries
        .iter()
        .find(|l| Some(&l.id) == most.as_ref())
        .or_else(|| libraries.first()))
}

pub(super) async fn verify_library(
    s: &AppState,
    kind: TitleKind,
    lib: &DefinedLibrary,
    policy: &str,
) -> AppResult<()> {
    if !native_libraries(&s.pool, kind)
        .await?
        .iter()
        .any(|l| l.id == lib.id && l.revision == lib.revision)
        || s.policy.current().hash != policy
    {
        return Err(AppError::bad_request(
            "Library or policy changed. Refresh Wanted.",
        ));
    }
    Ok(())
}

#[derive(Deserialize, IntoParams)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[into_params(parameter_in=Query,rename_all="camelCase")]
pub(super) struct BacklogQuery {
    library: Option<String>,
    page: Option<u32>,
    q: Option<String>,
    /// Up to 100 TMDB movie ids for a single read-only list comparison.
    list: Option<String>,
    /// Temporary exclusions. Never saves a do-not-add rule.
    exclude: Option<String>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct BacklogLibrary {
    id: String,
    name: String,
    revision: i64,
    profile: Option<String>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct NativeBacklog {
    libraries: Vec<BacklogLibrary>,
    library: Option<String>,
    page: u32,
    page_size: i64,
    more: bool,
    collection_gap: Option<DateTime<Utc>>,
    rows: Vec<BacklogTitle>,
    list: Vec<MovieListCheck>,
}

#[derive(sqlx::FromRow)]
struct MovieChoice {
    tmdb: i64,
    id: Option<i64>,
    name: Option<String>,
    year: Option<i32>,
    matches: i64,
    monitored: bool,
    changed: DateTime<Utc>,
}

#[derive(Serialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
struct PriorSearch {
    #[serde(skip)]
    tmdb: String,
    at: DateTime<Utc>,
    edition: Option<String>,
    reason: Option<String>,
    action: Option<String>,
    not_sent: Option<String>,
    queued: bool,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct BacklogMovieFile {
    edition: String,
    score: i32,
    quality: Option<String>,
    protections: Vec<String>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct BacklogTitle {
    tmdb: i64,
    name: Option<String>,
    year: Option<i32>,
    monitored: bool,
    changed: DateTime<Utc>,
    metadata_at: Option<DateTime<Utc>>,
    digital: Option<String>,
    physical: Option<String>,
    theatrical: Option<String>,
    state: Option<Wanted>,
    reason: Option<&'static str>,
    cutoff: Option<i32>,
    files: Vec<BacklogMovieFile>,
    last_search: Option<PriorSearch>,
}

async fn choices(
    pool: &PgPool,
    library: &str,
    query: &str,
    page: u32,
) -> AppResult<Vec<MovieChoice>> {
    Ok(sqlx::query_as(
        "SELECT m.tmdb_id AS tmdb,min(t.id) AS id,min(t.title) AS name,min(t.year) AS year,
            count(t.id) AS matches,m.monitored,m.set_at AS changed
         FROM native_monitoring m LEFT JOIN titles t ON t.tmdb_id=m.tmdb_id AND t.kind=m.kind
         WHERE m.library_id=$1 AND m.kind='movie' AND m.season IS NULL AND m.episode IS NULL
         GROUP BY m.tmdb_id,m.monitored,m.set_at
         HAVING $2='' OR m.tmdb_id::text=$2 OR bool_or(strpos(lower(t.title),lower($2))>0)
         ORDER BY m.monitored DESC,m.set_at DESC,m.tmdb_id LIMIT $3 OFFSET $4",
    )
    .bind(library)
    .bind(query)
    .bind(PAGE + 1)
    .bind((i64::from(page) - 1) * PAGE)
    .fetch_all(pool)
    .await?)
}

async fn history(
    pool: &PgPool,
    library: &str,
    rows: &[MovieChoice],
) -> AppResult<BTreeMap<String, PriorSearch>> {
    let ids = rows.iter().map(|r| r.tmdb.to_string()).collect::<Vec<_>>();
    let events:Vec<PriorSearch>=sqlx::query_as(
        "SELECT DISTINCT ON (body->>'tmdb_id') body->>'tmdb_id' AS tmdb,at,body->>'edition' AS edition,
           body->'reason'->>'label' AS reason,body->>'action' AS action,body->>'not_sent' AS not_sent,
           body->>'act' IS NOT NULL AS queued
         FROM events WHERE kind='search_decided' AND body->>'kind'='movie'
           AND body->>'library'=$1 AND body->>'tmdb_id'=ANY($2)
         ORDER BY body->>'tmdb_id',id DESC")
        .bind(library).bind(&ids).fetch_all(pool).await?;
    Ok(events
        .into_iter()
        .map(|mut e| {
            e.reason = e.reason.map(label);
            e.edition = e.edition.map(label);
            e.action = e.action.map(label);
            e.not_sent = e.not_sent.map(label);
            (e.tmdb.clone(), e)
        })
        .collect())
}

#[derive(Serialize, ToSchema, sqlx::FromRow)]
struct MovieListCheck {
    tmdb: i64,
    title: Option<String>,
    outcome: String,
}

fn ids(text: Option<&str>) -> AppResult<Vec<i64>> {
    let Some(raw) = text else { return Ok(vec![]) };
    let invalid =
        || AppError::bad_request("Provide up to 100 positive TMDB movie IDs separated by commas.");
    let mut set = BTreeSet::new();
    for token in raw.split(',') {
        let id = token
            .trim()
            .parse::<i64>()
            .ok()
            .filter(|id| *id > 0 && *id <= i64::from(i32::MAX))
            .ok_or_else(invalid)?;
        set.insert(id);
        if set.len() > 100 {
            return Err(invalid());
        }
    }
    Ok(set.into_iter().collect())
}

// A movie list proposes candidates. It never changes an explicit off choice,
// joins by display name or uses another library's copy to satisfy this one.
async fn check_list(
    pool: &PgPool,
    library: &str,
    list: Option<&str>,
    exclude: Option<&str>,
) -> AppResult<Vec<MovieListCheck>> {
    let candidates = ids(list)?;
    let exclude = ids(exclude)?;
    Ok(sqlx::query_as(
        "SELECT k.tmdb,CASE WHEN count(t.id)=1 THEN max(t.title) END AS title,
            CASE WHEN k.tmdb=ANY($3) THEN 'Excluded from this preview'
                 WHEN count(t.id)>1 THEN 'Conflicting catalog IDs'
                 WHEN m.monitored=false THEN 'Monitoring off'
                 WHEN bool_or(h.held) THEN 'Listed in Plex'
                 WHEN m.monitored=true THEN 'Already monitored'
                 ELSE 'Review before adding' END AS outcome
         FROM unnest($1::bigint[]) k(tmdb)
         LEFT JOIN titles t ON t.kind='movie' AND t.tmdb_id=k.tmdb
         LEFT JOIN native_monitoring m ON m.tmdb_id=k.tmdb AND m.library_id=$2 AND m.kind='movie'
         LEFT JOIN LATERAL (SELECT EXISTS(SELECT FROM defined_plex_titles p
            WHERE p.id=$2 AND p.title_id=t.id) AS held) h ON true
         GROUP BY k.tmdb,m.monitored ORDER BY k.tmdb",
    )
    .bind(candidates)
    .bind(library)
    .bind(exclude)
    .fetch_all(pool)
    .await?)
}

#[utoipa::path(get,path="/api/v1/acquire/backlog",tag="acquire",params(BacklogQuery),responses(
    (status=200,body=NativeBacklog),(status=400,body=ProblemDoc),(status=401,body=ProblemDoc),(status=403,body=ProblemDoc)))]
pub(super) async fn backlog(
    State(s): State<AppState>,
    ApiQuery(q): ApiQuery<BacklogQuery>,
) -> AppResult<impl IntoResponse> {
    let kind = TitleKind::Movie;
    let libraries = native_libraries(&s.pool, kind).await?;
    let page = q.page.unwrap_or(1);
    let query = q.q.as_deref().unwrap_or_default().trim();
    if page == 0 || query.len() > 256 {
        return Err(AppError::bad_request(
            "Choose a page and a short title or TMDB ID.",
        ));
    }
    let library = match q.library.as_deref() {
        Some(id) => Some(
            libraries
                .iter()
                .find(|l| l.id == id)
                .ok_or_else(|| AppError::bad_request("Choose an active Native movie library."))?,
        ),
        None => fullest(&s.pool, kind, &libraries).await?,
    };
    let mut result = NativeBacklog {
        libraries: libraries
            .iter()
            .map(|l| BacklogLibrary {
                name: label(library_name(l)),
                id: l.id.clone(),
                revision: l.revision,
                profile: l.definition.choices.profile.clone().map(label),
            })
            .collect(),
        library: library.map(|l| l.id.clone()),
        page,
        page_size: PAGE,
        more: false,
        collection_gap: None,
        rows: vec![],
        list: vec![],
    };
    let headers = [(header::CACHE_CONTROL, "private, no-store")];
    let Some(library) = library else {
        return Ok((headers, Json(result)));
    };
    if q.list.is_some() || q.exclude.is_some() {
        result.list = check_list(
            &s.pool,
            &library.id,
            q.list.as_deref(),
            q.exclude.as_deref(),
        )
        .await?;
    }
    result.collection_gap = crate::acquire::inbox::source_routes(&s.pool, &s.config, true)
        .await?
        .into_iter()
        .filter(|r| r.enabled && r.accepts_kind && r.collection != "off")
        .filter_map(|r| r.collection_gap)
        .min();
    let mut rows = choices(&s.pool, &library.id, query, page).await?;
    result.more = rows.len() > PAGE as usize;
    rows.truncate(PAGE as usize);
    let source = s.metadata.records(&s.pool);
    let keys: Vec<_> = rows
        .iter()
        .map(|r| records::localized(&records::title_path(kind, r.tmdb), &source.language))
        .collect();
    let entries: BTreeMap<_, _> = cache::get_many(&s.pool, &keys).await?.into_iter().collect();
    let mut previous = history(&s.pool, &library.id, &rows).await?;
    let now = Utc::now();
    let active = s.policy.current();
    let own = {
        let ids: Vec<_> = rows.iter().map(|r| r.tmdb).collect();
        let mut conn = s.pool.acquire().await?;
        own::of(&mut conn, &library.id, kind.as_str(), &ids).await?
    };
    let wants = {
        let ids: Vec<_> = rows.iter().map(|r| r.tmdb).collect();
        cuts::of_many(&s.pool, &library.id, &ids).await?
    };
    let editions = edition_list(&s)?;
    for (r, key) in rows.into_iter().zip(keys) {
        let entry = entries.get(&key);
        let fresh = entry
            .filter(|c| {
                c.fetched_at <= now
                    && now - c.fetched_at < chrono::Duration::days(records::RECORD_TTL)
            })
            .and_then(|c| c.body.as_ref())
            .filter(|raw| raw["id"].as_i64() == Some(r.tmdb));
        let lane = own
            .iter()
            .find(|o| o.tmdb == r.tmdb)
            .and_then(|o| o.profile.as_deref())
            .or(library.definition.choices.profile.as_deref())
            .and_then(|p| active.policy.lane(p));
        let mut row = BacklogTitle {
            tmdb: r.tmdb,
            name: r.name.map(label),
            year: r.year,
            monitored: r.monitored,
            changed: r.changed,
            metadata_at: entry.map(|c| c.fetched_at),
            state: None,
            reason: None,
            cutoff: lane.map(|l| l.cutoff_score),
            files: vec![],
            last_search: previous.remove(&r.tmdb.to_string()),
            digital: None,
            physical: None,
            theatrical: None,
        };
        let Some(id) = r.id.filter(|_| r.matches == 1) else {
            row.name = None;
            row.year = None;
            row.reason = Some("Check catalog identity");
            result.rows.push(row);
            continue;
        };
        let tags = title_tags(&s.pool, id).await?;
        let holding = wanted::holding(&s.pool, library, r.id, None, &editions, &tags).await?;
        let out = fresh.is_some_and(|raw| {
            let dates = records::title_record(kind, raw, &source.region).dates;
            let out = wanted::released(&dates, now);
            row.digital = dates.digital;
            row.theatrical = dates.theatrical;
            row.physical = dates.physical;
            out
        });
        let parts = wanted::parts(wants.get(&r.tmdb).map_or(&[][..], Vec::as_slice), &holding);
        let reading = wanted::movie_overall(r.monitored, out, &parts, &active.policy, lane);
        row.state = Some(reading.state);
        row.reason = reading.reason;
        if r.monitored && fresh.is_none() && matches!(holding, Holding::Nothing) {
            row.state = None;
            row.reason = Some("Refresh metadata before checking release dates");
        }
        if let Holding::Files(files) = &holding {
            for f in files {
                let mine = parts.iter().filter_map(|p| p.cut.as_ref());
                let mine = mine.into_iter().find(|c| c.key == f.edition.key);
                let Some(lane) = wanted::lane_of(mine, &active.policy, lane) else {
                    continue;
                };
                let score = evaluate(&active.policy, lane, &f.parsed, &f.ctx);
                row.files.push(BacklogMovieFile {
                    edition: label(f.edition.label.clone()),
                    score: score.score,
                    quality: score.quality.map(label),
                    protections: crate::policy::protections_on(&active.policy, &f.parsed, &f.ctx)
                        .into_iter()
                        .map(label)
                        .collect(),
                });
            }
        }
        if lane.is_none() {
            row.reason = Some(NO_PROFILE)
        }
        result.rows.push(row);
    }
    for item in &mut result.list {
        item.title = item.title.take().map(label);
    }
    verify_library(&s, kind, library, &active.hash).await?;
    Ok((headers, Json(result)))
}
