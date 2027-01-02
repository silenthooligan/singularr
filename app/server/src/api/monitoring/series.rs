//! A local calendar and file review. Reading Wanted must not fetch metadata
//! or start a search. Keep saved exceptions visible even after renumbering.
use super::*;
use crate::metadata::{records, store as cache};
use singularr_core::decision::Holding;

const PAGE: i64 = 20;

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in=Query)]
pub(super) struct CalendarQuery {
    library: Option<String>,
    q: Option<String>,
    page: Option<u32>,
    show: Option<i64>,
    season: Option<i32>,
}

#[derive(Serialize, ToSchema)]
struct CalendarLibrary {
    id: String,
    name: String,
    profile: Option<String>,
}

#[derive(Serialize, ToSchema, sqlx::FromRow)]
struct CalendarShow {
    tmdb: i64,
    name: Option<String>,
    #[serde(skip)]
    id: Option<i64>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct SeriesCalendar {
    libraries: Vec<CalendarLibrary>,
    library: Option<String>,
    page: u32,
    more: bool,
    shows: Vec<CalendarShow>,
    show: Option<i64>,
    status: Option<String>,
    seasons: Vec<CalendarSeason>,
    season: Option<i32>,
    recorded_at: Option<DateTime<Utc>>,
    reason: Option<&'static str>,
    verified: usize,
    episodes: Vec<CalendarEpisode>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct CalendarSeason {
    number: i32,
    monitored: bool,
    total: Option<i32>,
    air_date: Option<String>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct CalendarEpisode {
    number: i32,
    title: Option<String>,
    air_date: Option<String>,
    monitored: bool,
    source: &'static str,
    state: Option<Wanted>,
    reason: Option<&'static str>,
    copies: usize,
    saved_id: Option<i64>,
    current_id: Option<i64>,
}

fn fresh(entry: &cache::Cached, now: DateTime<Utc>) -> Option<&serde_json::Value> {
    entry
        .body
        .as_ref()
        .filter(|_| records::fresh_record(entry.fetched_at, now))
}

#[utoipa::path(get,path="/api/v1/acquire/series-backlog",tag="acquire",params(CalendarQuery),responses(
    (status=200,body=SeriesCalendar),(status=400,body=ProblemDoc),(status=401,body=ProblemDoc),(status=403,body=ProblemDoc)))]
pub(super) async fn calendar(
    State(s): State<AppState>,
    ApiQuery(q): ApiQuery<CalendarQuery>,
) -> AppResult<impl IntoResponse> {
    let kind = TitleKind::Show;
    let libs = native_libraries(&s.pool, kind).await?;
    let page = q.page.unwrap_or(1);
    let query = q.q.as_deref().unwrap_or_default().trim();
    if page == 0 || query.len() > 256 || q.season.is_some_and(|n| n < 0) {
        return Err(AppError::bad_request(
            "Choose a page, season and short search.",
        ));
    }
    let lib = match q.library.as_deref() {
        None => backlog::fullest(&s.pool, kind, &libs).await?,
        Some(id) => Some(
            libs.iter()
                .find(|l| l.id == id)
                .ok_or_else(|| AppError::bad_request("Choose an active Native series library."))?,
        ),
    };
    let mut report = SeriesCalendar {
        libraries: libs
            .iter()
            .map(|l| CalendarLibrary {
                id: l.id.clone(),
                name: backlog::label(library_name(l)),
                profile: l.definition.choices.profile.clone().map(backlog::label),
            })
            .collect(),
        library: lib.map(|l| l.id.clone()),
        page,
        more: false,
        shows: vec![],
        show: None,
        status: None,
        seasons: vec![],
        season: None,
        recorded_at: None,
        reason: None,
        verified: 0,
        episodes: vec![],
    };
    let headers = [(header::CACHE_CONTROL, "private, no-store")];
    let Some(lib) = lib else {
        return Ok((headers, Json(report)));
    };
    let active = s.policy.current();
    report.shows = sqlx::query_as(
        "WITH saved AS (SELECT tmdb_id,max(set_at) changed FROM native_monitoring
           WHERE library_id=$1 AND kind='show' GROUP BY tmdb_id)
         SELECT m.tmdb_id AS tmdb,CASE WHEN count(t.id)=1 THEN max(t.title) END AS name,
            CASE WHEN count(t.id)=1 THEN min(t.id) END AS id
         FROM saved m LEFT JOIN titles t ON t.kind='show' AND t.tmdb_id=m.tmdb_id
         GROUP BY m.tmdb_id,m.changed
         HAVING $2='' OR m.tmdb_id::text=$2 OR bool_or(strpos(lower(t.title),lower($2))>0)
         ORDER BY m.changed DESC,m.tmdb_id LIMIT $3 OFFSET $4",
    )
    .bind(&lib.id)
    .bind(query)
    .bind(PAGE + 1)
    .bind((i64::from(page) - 1) * PAGE)
    .fetch_all(&s.pool)
    .await?;
    report.more = report.shows.len() > PAGE as usize;
    report.shows.truncate(PAGE as usize);
    for row in &mut report.shows {
        row.name = row.name.take().map(backlog::label);
    }
    let selection = match q.show {
        Some(id) => Some(
            report
                .shows
                .iter()
                .find(|r| r.tmdb == id)
                .ok_or_else(|| AppError::bad_request("Choose a series on this page."))?,
        ),
        None => report.shows.first(),
    };
    let Some(show) = selection else {
        return Ok((headers, Json(report)));
    };
    let tmdb = show.tmdb;
    report.show = Some(tmdb);
    let mut conn = s.pool.acquire().await?;
    let choices = store::show_choices(&mut conn, &lib.id, tmdb).await?;
    let own = own::of(&mut conn, &lib.id, kind.as_str(), &[tmdb])
        .await?
        .pop();
    drop(conn);
    if choices.is_empty() {
        return Err(AppError::bad_request(
            "Series choices changed. Refresh Wanted.",
        ));
    }
    let chosen = Chosen::of(&choices);
    let source = s.metadata.records(&s.pool);
    let now = Utc::now();
    let title_key = records::localized(&records::title_path(kind, tmdb), &source.language);
    let entry = cache::get(&s.pool, &title_key).await?;
    let record = entry
        .as_ref()
        .and_then(|c| fresh(c, now))
        .filter(|r| r["id"].as_i64() == Some(tmdb))
        .map(|r| records::title_record(kind, r, &source.region));
    report.status = record
        .as_ref()
        .and_then(|r| r.status.clone())
        .map(backlog::label);
    let mut index = BTreeMap::new();
    for summary in record.iter().flat_map(|r| r.seasons.iter().flatten()) {
        if index.insert(summary.number, summary).is_some() {
            report.reason = Some("Duplicate season numbers. Check metadata.");
        }
    }
    let numbers: BTreeSet<_> = index
        .keys()
        .copied()
        .chain(choices.iter().filter_map(|c| c.season))
        .collect();
    report.seasons = numbers
        .iter()
        .map(|n| CalendarSeason {
            number: *n,
            monitored: chosen.season(*n),
            total: index.get(n).map(|r| r.total),
            air_date: index.get(n).and_then(|r| r.air_date.clone()),
        })
        .collect();
    report.season = q
        .season
        .or_else(|| {
            numbers
                .iter()
                .copied()
                .find(|n| *n > 0 && chosen.touches(*n))
        })
        .or_else(|| numbers.first().copied());
    if record.is_none() || numbers.is_empty() {
        report.reason = Some("Open the series to refresh its calendar.");
    }
    if show.id.is_none() {
        report.reason = Some("Check catalog identity.");
    }
    if let Some(n) = report.season {
        if !numbers.contains(&n) {
            return Err(AppError::bad_request("Choose a listed season."));
        }
        let key = records::localized(&records::season_path(tmdb, n), &source.language);
        let cached = cache::get(&s.pool, &key).await?;
        report.recorded_at = cached.as_ref().map(|c| c.fetched_at);
        let raw = cached.as_ref().and_then(|c| fresh(c, now));
        let season = raw.and_then(|r| records::season_record(tmdb, n, r));
        let mut eps = BTreeMap::new();
        if let Some(season) = season.as_ref() {
            for ep in &season.episodes {
                eps.insert(ep.number, ep);
            }
            let inconsistent = raw.is_none_or(|r| !records::valid_episode_rows(r, tmdb, season));
            report.reason = report
                .reason
                .or_else(|| wanted::calendar_issue(season, &choices, &lib.id));
            if inconsistent || index.get(&n).is_none_or(|r| r.total != season.total) {
                report
                    .reason
                    .get_or_insert("Incomplete or conflicting season. Review episode order.");
            }
        } else {
            report
                .reason
                .get_or_insert("Open the season to refresh its episodes.");
        }
        let all: BTreeSet<_> = eps
            .keys()
            .copied()
            .chain(
                chosen
                    .episodes
                    .keys()
                    .filter_map(|(s, e)| (*s == n).then_some(*e)),
            )
            .collect();
        let lane = own
            .as_ref()
            .and_then(|o| o.profile.as_deref())
            .or(lib.definition.choices.profile.as_deref())
            .and_then(|p| active.policy.lane(p));
        let holding = if let Some(id) = show.id
            && report.reason.is_none()
        {
            let tags = title_tags(&s.pool, id).await?;
            Some(wanted::show_holding(&s.pool, lib, Some(id), &edition_list(&s)?, &tags).await?)
        } else {
            None
        };
        for number in all {
            let ep = eps.get(&number);
            let monitored = chosen.episode(n, number);
            let source = if chosen.episodes.contains_key(&(n, number)) {
                "Episode override"
            } else if chosen.seasons.contains_key(&n) {
                "Season"
            } else if n == 0 {
                "Special"
            } else {
                "Series"
            };
            let air_date = ep.and_then(|e| e.air_date.clone());
            let mut row = CalendarEpisode {
                number,
                title: ep.and_then(|e| e.title.clone()).map(backlog::label),
                air_date,
                monitored,
                source,
                state: None,
                reason: report.reason,
                copies: 0,
                saved_id: choices
                    .iter()
                    .find(|r| r.season == Some(n) && r.episode == Some(number))
                    .and_then(|r| r.episode_tmdb_id),
                current_id: ep.and_then(|e| e.tmdb_episode_id),
            };
            if let Some(holding) = &holding
                && ep.is_some()
            {
                let files = holding.episode(n, number);
                if let Holding::Files(items) = &files {
                    row.copies = items.len();
                    report.verified += 1;
                }
                let reading = wanted::episode_state(
                    monitored,
                    wanted::aired(row.air_date.as_deref(), now),
                    &files,
                    &active.policy,
                    lane,
                );
                row.state = Some(reading.state);
                row.reason = if lane.is_none() && monitored {
                    Some(NO_PROFILE)
                } else {
                    reading.reason
                };
            }
            report.episodes.push(row);
        }
    }
    backlog::verify_library(&s, kind, lib, &active.hash).await?;
    let mut conn = s.pool.acquire().await?;
    if store::show_choices(&mut conn, &lib.id, tmdb).await? != choices {
        return Err(AppError::bad_request(
            "Series choices changed. Refresh Wanted.",
        ));
    }
    Ok((headers, Json(report)))
}
