//! Reads for the API: titles, their lists, links, lanes, engines and seasons.
use super::*;
use std::collections::HashMap;

pub(super) fn title_filters(
    qb: &mut QueryBuilder<Postgres>,
    q: &TitleQuery,
    uhd_lanes: &[String],
    edition_key: Option<&str>,
) {
    qb.push(" WHERE true");
    if let Some(kind) = q.kind.as_deref().and_then(super::model::TitleKind::parse) {
        qb.push(" AND t.kind = ").push_bind(kind.as_str());
    }
    if let Some(library) = q.library.as_deref().filter(|v| !v.is_empty()) {
        qb.push(" AND (EXISTS (SELECT 1 FROM title_server ts WHERE ts.title_id = t.id AND ts.native_holding AND ts.library_id = ")
            .push_bind(library.to_string())
            .push(") OR EXISTS (SELECT 1 FROM defined_plex_titles linked WHERE linked.title_id=t.id AND linked.id=")
            .push_bind(library.to_string())
            .push(") OR EXISTS (SELECT 1 FROM native_monitoring m
                    JOIN defined_libraries d ON d.id = m.library_id AND NOT d.archived
                    AND d.definition->'choices'->>'mode' = 'native' AND d.definition->>'kind' = t.kind
                    WHERE m.kind = t.kind AND m.tmdb_id = t.tmdb_id AND m.library_id = ")
            .push_bind(library.to_string())
            .push(") OR EXISTS (SELECT 1 FROM title_engines te WHERE te.title_id = t.id AND te.library_id = ")
            .push_bind(library.to_string())
            .push("))");
    }
    if let Some(lane) = q.lane.as_deref().filter(|v| !v.is_empty()) {
        qb.push(" AND (EXISTS (SELECT 1 FROM copies c WHERE c.title_id = t.id AND c.lane = ")
            .push_bind(lane.to_string())
            .push(") OR EXISTS (SELECT 1 FROM title_engines te WHERE te.title_id = t.id AND te.lane = ")
            .push_bind(lane.to_string())
            .push("))");
    }
    if let Some(protected) = q.protected {
        qb.push(if protected {
            " AND EXISTS"
        } else {
            " AND NOT EXISTS"
        });
        qb.push(
            " (SELECT 1 FROM copies c WHERE c.title_id = t.id AND cardinality(c.protections) > 0)",
        );
    }
    if let Some(has_uhd) = q.has_uhd {
        qb.push(if has_uhd {
            " AND EXISTS"
        } else {
            " AND NOT EXISTS"
        });
        qb.push(" (SELECT 1 FROM copies c WHERE c.title_id = t.id AND c.lane = ANY(")
            .push_bind(uhd_lanes.to_vec())
            .push("))");
    }
    if let Some(key) = edition_key {
        // An edition the title holds: a copy of it, or a file on disk no engine tracks.
        for (prefix, table) in [(" AND (", "copies"), (" OR ", "untracked_files")] {
            qb.push(prefix)
                .push("EXISTS (SELECT 1 FROM ")
                .push(table)
                .push(" f WHERE f.title_id=t.id AND (f.edition_key=")
                .push_bind(key.to_string());
            match key {
                "unrated" | "extended" => {
                    qb.push(" OR f.edition_key='other:unrated-extended'");
                }
                "anniversary" => {
                    qb.push(" OR f.edition_key ~ '^other:[0-9]+(st|nd|rd|th)-anniversary$'");
                }
                _ => {}
            }
            qb.push("))");
        }
        qb.push(")");
    } else if let Some(edition) = q
        .edition
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        // A name the edition list does not know: the edition names of the copy as held.
        qb.push(
            " AND EXISTS (SELECT 1 FROM copies c, jsonb_array_elements_text(c.held -> 'editions') AS e(name)
                          WHERE c.title_id = t.id AND lower(e.name) = lower(",
        )
        .push_bind(edition.to_string())
        .push("))");
    }
    if let Some(source) = q
        .quality
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        // The source part of the quality the copy is scored as: `webdl` of `WEBDL-1080p`.
        qb.push(
            " AND EXISTS (SELECT 1 FROM copies c WHERE c.title_id = t.id
                          AND split_part(lower(COALESCE(c.verdict ->> 'quality', c.arr_quality, '')), '-', 1) = ",
        )
        .push_bind(source.to_ascii_lowercase())
        .push(")");
    }
    if let Some(missing) = q.missing {
        // A Plex series observation alone gives no evidence about episode completeness.
        qb.push(" AND NOT (t.kind = 'show'
                      AND EXISTS (SELECT 1 FROM title_server ts WHERE ts.title_id = t.id AND ts.native_holding)
                      AND NOT EXISTS (SELECT 1 FROM title_engines te WHERE te.title_id = t.id)
                      AND NOT EXISTS (SELECT 1 FROM own_episodes o WHERE o.title_id = t.id))");
        qb.push(if missing { " AND (" } else { " AND NOT (" });
        qb.push(
            "(NOT EXISTS (SELECT 1 FROM copies c WHERE c.title_id = t.id)
              AND NOT EXISTS (SELECT 1 FROM title_server ts WHERE ts.title_id = t.id AND ts.native_holding))
             OR EXISTS (SELECT 1 FROM title_engines te WHERE te.title_id = t.id
                        AND te.episode_count IS NOT NULL AND te.file_count < te.episode_count)
             OR EXISTS (SELECT 1 FROM own_episodes o WHERE t.kind = 'show' AND o.title_id = t.id
                        AND o.have < o.episodes))",
        );
    }
    if let Some(status) = q.status.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
        qb.push(" AND lower(t.status) = ")
            .push_bind(status.to_ascii_lowercase());
    }
    if let Some(airing) = q.airing {
        qb.push(if airing {
            " AND t.next_airing > now()"
        } else {
            " AND (t.next_airing IS NULL OR t.next_airing <= now())"
        });
    }
    if let Some(text) = q.q.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
        let lower = text.to_ascii_lowercase();
        let id_of = |prefix: &str| {
            lower
                .strip_prefix(prefix)
                .and_then(|n| n.parse::<i64>().ok())
        };
        if let Some(id) = id_of("tmdb:") {
            qb.push(" AND t.tmdb_id = ").push_bind(id);
        } else if let Some(id) = id_of("tvdb:") {
            qb.push(" AND t.tvdb_id = ").push_bind(id);
        } else if lower.starts_with("tt")
            && lower[2..].chars().all(|c| c.is_ascii_digit())
            && lower.len() > 2
        {
            qb.push(" AND t.imdb_id = ").push_bind(lower);
        } else {
            // Every word must appear in the title; LIKE wildcards in the input are literal.
            for word in text.split_whitespace() {
                let escaped = word
                    .replace('\\', "\\\\")
                    .replace('%', "\\%")
                    .replace('_', "\\_");
                qb.push(" AND t.title ILIKE ")
                    .push_bind(format!("%{escaped}%"));
            }
        }
    }
}

pub(super) const TITLE_SUMMARY: &str = "SELECT t.id, t.kind, t.title, t.year, t.poster_url, t.status, t.tmdb_id, t.tvdb_id, t.imdb_id,
        t.overview, t.genres, t.runtime_minutes, t.certification, t.studio, t.network, t.collection,
        t.collection_tmdb_id, t.original_title, t.rating, t.imdb_rating, t.fanart_url, t.banner_url, t.first_aired, t.next_airing,
        t.in_cinemas, t.digital_release,
        CASE WHEN t.kind = 'show' AND (NOT native.held OR own.have IS NOT NULL OR EXISTS
                  (SELECT 1 FROM title_engines te WHERE te.title_id = t.id)) THEN (SELECT count(*) FROM seasons se
                  WHERE se.title_id = t.id AND se.season_number > 0)::int END AS season_count,
        COALESCE((SELECT max(te.episode_count) FROM title_engines te WHERE te.title_id = t.id),
                 own.episodes) AS episode_count,
        CASE WHEN t.kind = 'show' THEN COALESCE((SELECT max(te.file_count) FROM title_engines te
                  WHERE te.title_id = t.id), own.have) END AS episode_file_count,
        ARRAY(SELECT library_id FROM title_engines WHERE title_id = t.id
              UNION SELECT library_id FROM title_server WHERE title_id = t.id AND native_holding
                  AND library_id IS NOT NULL ORDER BY library_id) AS libraries,
        native.held AS native_holding,
        COALESCE((SELECT array_agg(DISTINCT te.lane ORDER BY te.lane)
                  FROM title_engines te WHERE te.title_id = t.id AND te.lane IS NOT NULL), '{}') AS lanes,
        s.copies, s.size_bytes, s.protected,
        COALESCE((SELECT min(te.added_at) FROM title_engines te WHERE te.title_id = t.id), native.added) AS added_at,
        s.best_score, s.newest_copy_at
     FROM titles t
     LEFT JOIN LATERAL (
        SELECT count(*) AS copies, COALESCE(sum(c.size_bytes), 0)::bigint AS size_bytes,
               COALESCE(bool_or(cardinality(c.protections) > 0), false) AS protected,
               max(c.mq_score) AS best_score, max(c.date_added) AS newest_copy_at
        FROM counted_copies c WHERE c.title_id = t.id
     ) s ON true
     LEFT JOIN LATERAL (
        SELECT count(*) > 0 AS held, min(ts.added_at) AS added
        FROM title_server ts WHERE ts.title_id = t.id AND ts.native_holding
     ) native ON true
     LEFT JOIN LATERAL (
        SELECT o.episodes, o.have FROM own_episodes o WHERE t.kind = 'show' AND o.title_id = t.id
     ) own ON true";

/// The sorts of the title list: the column, and whether its natural order is descending.
/// The column comes from this table, never from the request text.
pub fn title_sort(name: &str) -> Option<(&'static str, bool)> {
    Some(match name {
        "added" => ("COALESCE(s.newest_copy_at, native.added)", true),
        "title" => ("t.sort_title", false),
        "year" => ("t.year", true),
        "score" => ("s.best_score", true),
        "size" => ("s.size_bytes", true),
        "copies" => ("s.copies", true),
        "next" => ("t.next_airing", false),
        _ => return None,
    })
}

/// The lead copy of each title: the highest score, then the newest file.
pub async fn lead_copies(
    pool: &PgPool,
    title_ids: &[i64],
) -> Result<Vec<super::model::LeadCopy>, sqlx::Error> {
    if title_ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as::<_, super::model::LeadCopy>(
        "SELECT DISTINCT ON (c.title_id)
                c.id AS copy_id, c.title_id, c.library_id AS library, c.lane,
                COALESCE(c.verdict ->> 'quality', c.arr_quality) AS quality,
                COALESCE(c.held ->> 'group', c.arr_group) AS \"group\",
                CASE WHEN c.edition_marked THEN c.edition_label END AS edition,
                c.mq_score AS score, c.size_bytes, c.date_added, c.protections
         FROM copies c JOIN counted_copies k ON k.id = c.id
         WHERE c.title_id = ANY($1)
         ORDER BY c.title_id, c.mq_score DESC NULLS LAST, c.date_added DESC NULLS LAST, c.id",
    )
    .bind(title_ids.to_vec())
    .fetch_all(pool)
    .await
}

/// Totals over the titles of one kind: how many, how many hold a file, episodes for shows,
/// and the size of their copies.
pub async fn kind_totals(
    pool: &PgPool,
    kind: &str,
) -> Result<super::model::KindTotals, sqlx::Error> {
    sqlx::query_as::<_, super::model::KindTotals>(
        "SELECT count(*)::bigint AS titles,
                (count(*) FILTER (WHERE s.copies > 0))::bigint AS with_file,
                COALESCE(sum(COALESCE(e.episodes, own.episodes)), 0)::bigint AS episodes,
                COALESCE(sum(COALESCE(e.files, own.have)), 0)::bigint AS episode_files,
                COALESCE(sum(s.size), 0)::bigint AS size_bytes
         FROM titles t
         LEFT JOIN LATERAL (
            SELECT count(*) AS copies, COALESCE(sum(c.size_bytes), 0) AS size
            FROM counted_copies c WHERE c.title_id = t.id
         ) s ON true
         LEFT JOIN LATERAL (
            SELECT max(te.episode_count) AS episodes, max(te.file_count) AS files
            FROM title_engines te WHERE te.title_id = t.id
         ) e ON true
         LEFT JOIN LATERAL (
            SELECT o.episodes, o.have FROM own_episodes o WHERE t.kind = 'show' AND o.title_id = t.id
         ) own ON true
         WHERE t.kind = $1",
    )
    .bind(kind)
    .fetch_one(pool)
    .await
}

/// One row per season, quality and group of a title's files.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct SeasonFileRow {
    pub season_number: i32,
    pub quality: Option<String>,
    pub release_group: Option<String>,
    pub files: i64,
    pub size_bytes: i64,
    pub last_added: Option<DateTime<Utc>>,
}

pub async fn season_files(pool: &PgPool, title_id: i64) -> Result<Vec<SeasonFileRow>, sqlx::Error> {
    sqlx::query_as::<_, SeasonFileRow>(
        "SELECT c.season_number,
                COALESCE(c.verdict ->> 'quality', c.arr_quality) AS quality,
                COALESCE(c.held ->> 'group', c.arr_group) AS release_group,
                count(*)::bigint AS files,
                COALESCE(sum(c.size_bytes), 0)::bigint AS size_bytes,
                max(c.date_added) AS last_added
         FROM copies c JOIN counted_copies k ON k.id = c.id
         WHERE c.title_id = $1 AND c.season_number IS NOT NULL
         GROUP BY 1, 2, 3
         ORDER BY 1, 4 DESC",
    )
    .bind(title_id)
    .fetch_all(pool)
    .await
}

/// The names of a title's episodes, read from the library file names.
pub async fn episode_names(
    pool: &PgPool,
    title_id: i64,
    season: Option<i32>,
) -> Result<Vec<super::model::EpisodeName>, sqlx::Error> {
    sqlx::query_as::<_, super::model::EpisodeName>(
        "SELECT season_number, episode_number, name FROM episodes
         WHERE title_id = $1 AND ($2::int IS NULL OR season_number = $2)
         ORDER BY season_number, episode_number",
    )
    .bind(title_id)
    .bind(season)
    .fetch_all(pool)
    .await
}

/// Copies held per lane.
pub async fn lane_copy_counts(pool: &PgPool) -> Result<Vec<(String, i64)>, sqlx::Error> {
    sqlx::query_as::<_, (String, i64)>(
        "SELECT c.lane, count(*)::bigint FROM copies c JOIN counted_copies k ON k.id = c.id
         WHERE c.lane IS NOT NULL GROUP BY c.lane",
    )
    .fetch_all(pool)
    .await
}

/// Titles with at least one copy guarded by each protection.
pub async fn protection_title_counts(pool: &PgPool) -> Result<Vec<(String, i64)>, sqlx::Error> {
    sqlx::query_as::<_, (String, i64)>(
        "SELECT p.id, count(DISTINCT c.title_id)::bigint
         FROM copies c, unnest(c.protections) AS p(id)
         GROUP BY p.id",
    )
    .fetch_all(pool)
    .await
}

/// Titles per lane (a profile in the interface): as the managers place them, and a title without a
/// manager as its files are and as a library here monitors it.
pub async fn lane_title_counts(pool: &PgPool) -> Result<Vec<(String, i64)>, sqlx::Error> {
    sqlx::query_as::<_, (String, i64)>(
        "SELECT lane, count(DISTINCT title_id)::bigint FROM (
             SELECT lane, title_id FROM title_engines
             UNION ALL
             SELECT own.lane, own.title_id FROM (
                 SELECT c.lane, c.title_id FROM copies c
                 UNION ALL
                 SELECT COALESCE(p.profile, d.definition->'choices'->>'profile'), t.id
                   FROM native_monitoring m
                   JOIN defined_libraries d ON d.id = m.library_id AND NOT d.archived
                        AND d.definition->>'kind' = m.kind
                        AND d.definition->'choices'->>'mode' = 'native'
                   JOIN titles t ON t.kind = m.kind AND t.tmdb_id = m.tmdb_id
                   LEFT JOIN native_title_profiles p ON p.library_id = m.library_id
                        AND p.kind = m.kind AND p.tmdb_id = m.tmdb_id
                  WHERE m.monitored) own
              WHERE NOT EXISTS (SELECT FROM title_engines e WHERE e.title_id = own.title_id)) placed
         WHERE lane IS NOT NULL GROUP BY lane ORDER BY lane",
    )
    .fetch_all(pool)
    .await
}

/// `edition_key`: the `edition` filter as a key of the edition list, when it names one.
pub async fn list_titles(
    pool: &PgPool,
    q: &TitleQuery,
    uhd_lanes: &[String],
    edition_key: Option<&str>,
    paging: Paging,
) -> Result<(Vec<TitleSummary>, i64), sqlx::Error> {
    let mut count = QueryBuilder::<Postgres>::new("SELECT count(*) FROM titles t");
    title_filters(&mut count, q, uhd_lanes, edition_key);
    let total: i64 = count.build_query_scalar().fetch_one(pool).await?;

    let mut list = QueryBuilder::<Postgres>::new(TITLE_SUMMARY);
    title_filters(&mut list, q, uhd_lanes, edition_key);
    // `sort=added` is the default. A leading `-` asks for descending; `order` decides when
    // it is given.
    let sort = q.sort.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let (name, minus) = match sort.and_then(|s| s.strip_prefix('-')) {
        Some(rest) => (rest, true),
        None => (sort.unwrap_or("added"), false),
    };
    let (column, natural_desc) =
        title_sort(name).unwrap_or(("COALESCE(s.newest_copy_at, native.added)", true));
    let descending = match q.order.as_deref().map(str::to_ascii_lowercase).as_deref() {
        Some("asc") => false,
        Some("desc") => true,
        _ => minus || natural_desc,
    };
    list.push(" ORDER BY ").push(column);
    list.push(if descending {
        " DESC NULLS LAST"
    } else {
        " ASC NULLS LAST"
    });
    list.push(", t.sort_title ASC, t.id ASC LIMIT ")
        .push_bind(paging.limit())
        .push(" OFFSET ")
        .push_bind(paging.offset());
    let rows = list
        .build_query_as::<TitleSummary>()
        .fetch_all(pool)
        .await?;
    Ok((rows, total))
}

/// A catalog title found by an outside id, with the number of files it holds.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct TitleLink {
    pub poster_url: Option<String>,
    pub native_holding: bool,
    pub id: i64,
    pub kind: String,
    pub tmdb_id: Option<i64>,
    pub tvdb_id: Option<i64>,
    pub copies: i64,
}

/// The titles with one of these TMDB or TVDB ids. Requests and the discover lists link to
/// the catalog through this.
pub async fn title_links(
    pool: &PgPool,
    tmdb_ids: &[i64],
    tvdb_ids: &[i64],
) -> Result<Vec<TitleLink>, sqlx::Error> {
    if tmdb_ids.is_empty() && tvdb_ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as::<_, TitleLink>(
        "SELECT t.id, t.kind, t.tmdb_id, t.tvdb_id,t.poster_url,
                EXISTS (SELECT 1 FROM title_server ts WHERE ts.title_id = t.id AND ts.native_holding) AS native_holding,
                (SELECT count(*) FROM counted_copies c WHERE c.title_id = t.id) AS copies
         FROM titles t
         WHERE t.tmdb_id = ANY($1) OR t.tvdb_id = ANY($2)
         ORDER BY t.id",
    )
    .bind(tmdb_ids.to_vec())
    .bind(tvdb_ids.to_vec())
    .fetch_all(pool)
    .await
}

/// Shows by catalog id, each with the episodes held and the episodes wanted, as its own page
/// counts them: the manager's count first, then the library's own.
pub async fn episode_counts(
    pool: &PgPool,
    shows: &[i64],
) -> Result<HashMap<i64, (i32, i32)>, sqlx::Error> {
    if shows.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<(i64, i32, i32)> = sqlx::query_as(
        "SELECT t.id,
                COALESCE((SELECT max(te.file_count) FROM title_engines te WHERE te.title_id = t.id),
                    (SELECT o.have FROM own_episodes o WHERE o.title_id = t.id), 0)::int,
                COALESCE((SELECT max(te.episode_count) FROM title_engines te WHERE te.title_id = t.id),
                    (SELECT o.episodes FROM own_episodes o WHERE o.title_id = t.id), 0)::int
         FROM titles t
         WHERE t.id = ANY($1) AND t.kind = 'show'",
    )
    .bind(shows.to_vec())
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, have, episodes)| (id, (have, episodes)))
        .collect())
}

/// A title as the pages link it: its kind and TMDB id (`movie-603`), its name and year.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct TitleRef {
    pub id: i64,
    pub kind: String,
    pub tmdb_id: Option<i64>,
    pub title: String,
    pub year: Option<i32>,
}

/// Other catalog identities that share this title, for a release without provider IDs.
pub async fn namesake_years(
    pool: &PgPool,
    kind: &str,
    tmdb: i64,
    name: &str,
) -> Result<Vec<Option<i32>>, sqlx::Error> {
    sqlx::query_scalar("SELECT DISTINCT year FROM titles WHERE kind=$1 AND tmdb_id IS DISTINCT FROM $2 AND lower(title)=lower($3)")
        .bind(kind).bind(tmdb).bind(name).fetch_all(pool).await
}

/// Other catalog titles with the same name, including those without provider IDs.
pub async fn other_title_years(
    pool: &PgPool,
    id: i64,
    kind: &str,
    name: &str,
) -> Result<Vec<Option<i32>>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT DISTINCT year FROM titles WHERE id <> $1 AND kind = $2 AND lower(title) = lower($3)",
    )
    .bind(id)
    .bind(kind)
    .bind(name)
    .fetch_all(pool)
    .await
}

/// The titles with these catalog ids. The Journal names its subjects through this.
pub async fn title_refs(pool: &PgPool, ids: &[i64]) -> Result<Vec<TitleRef>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as::<_, TitleRef>(
        "SELECT id, kind, tmdb_id, title, year FROM titles WHERE id = ANY($1) ORDER BY id",
    )
    .bind(ids.to_vec())
    .fetch_all(pool)
    .await
}

/// The lanes a title holds a copy in, with the library of each.
pub async fn title_lanes(
    pool: &PgPool,
    title_id: i64,
) -> Result<Vec<(String, String)>, sqlx::Error> {
    sqlx::query_as::<_, (String, String)>(
        "SELECT DISTINCT lane, library_id FROM copies WHERE title_id = $1 AND lane IS NOT NULL",
    )
    .bind(title_id)
    .fetch_all(pool)
    .await
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct TitleRow {
    pub server_libraries: Vec<String>,
    #[sqlx(json)]
    pub native_holdings: Vec<super::model::NativeHolding>,
    pub id: i64,
    pub kind: String,
    pub title: String,
    pub year: Option<i32>,
    pub original_language: Option<String>,
    pub poster_url: Option<String>,
    pub status: Option<String>,
    pub tmdb_id: Option<i64>,
    pub tvdb_id: Option<i64>,
    pub imdb_id: Option<String>,
    #[sqlx(flatten)]
    pub about: TitleAbout,
}

pub async fn title(pool: &PgPool, id: i64) -> Result<Option<TitleRow>, sqlx::Error> {
    sqlx::query_as::<_, TitleRow>(
        "SELECT id, kind, title, year, original_language, poster_url, status, tmdb_id, tvdb_id, imdb_id,
                overview, genres, runtime_minutes, certification, studio, network, collection,
                collection_tmdb_id, original_title, rating, imdb_rating, fanart_url, banner_url,
                first_aired, next_airing, in_cinemas, digital_release,
                ARRAY(SELECT DISTINCT library_id FROM title_server WHERE title_id = titles.id
                      AND library_id IS NOT NULL AND server <> 'singularr'
                      ORDER BY library_id) AS server_libraries,
                COALESCE((SELECT jsonb_agg(to_jsonb(h) ORDER BY h.library, h.library_id, h.edition)
                    FROM (SELECT DISTINCT l.id AS library_id, l.name AS library, ts.edition
                          FROM title_server ts JOIN libraries l ON l.id = ts.library_id
                          WHERE ts.title_id = titles.id AND ts.native_holding) h), '[]'::jsonb) AS native_holdings
         FROM titles WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await
}

pub async fn title_engines(pool: &PgPool, title_id: i64) -> Result<Vec<EngineFacts>, sqlx::Error> {
    sqlx::query_as::<_, EngineFacts>(
        "SELECT engine, library_id AS library, engine_title_id, path, monitored, profile, lane, tags,
                status, added_at, file_count, size_bytes, episode_count, total_episode_count,
                seasons
         FROM title_engines WHERE title_id = $1 ORDER BY library_id DESC, engine",
    )
    .bind(title_id)
    .fetch_all(pool)
    .await
}

pub async fn title_seasons(pool: &PgPool, title_id: i64) -> Result<Vec<Season>, sqlx::Error> {
    sqlx::query_as::<_, Season>(
        "SELECT s.season_number, s.episode_count, s.total_episode_count, s.episode_file_count,
                (SELECT count(*) FROM copies c JOIN counted_copies k ON k.id = c.id
                 WHERE c.title_id = s.title_id AND c.season_number = s.season_number) AS copies
         FROM seasons s WHERE s.title_id = $1 ORDER BY s.season_number",
    )
    .bind(title_id)
    .fetch_all(pool)
    .await
}
