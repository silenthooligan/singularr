//! What the sync reads, and the writes, always inside the caller's transaction.
use super::*;
use crate::catalog::numbers;
use crate::core::model::SINGULARR;

// Reads for the sync -----------------------------------------------------------------------------

/// One title of one engine, as stored.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct LinkRow {
    pub engine_title_id: i64,
    pub title_id: i64,
    pub title: String,
    /// A movie's TMDB id.
    pub movie: Option<i64>,
    pub facts_hash: String,
    pub lane: Option<String>,
    pub tags: Vec<String>,
    pub original_language: Option<String>,
    pub file_count: i32,
    pub files_synced_count: Option<i32>,
    pub files_synced_at: Option<DateTime<Utc>>,
}

pub async fn engine_links(pool: &PgPool, engine: &str) -> Result<Vec<LinkRow>, sqlx::Error> {
    sqlx::query_as::<_, LinkRow>(
        "SELECT te.engine_title_id, te.title_id, t.title,
                CASE WHEN t.kind = 'movie' THEN t.tmdb_id END AS movie, te.facts_hash, te.lane, te.tags,
                t.original_language, te.file_count, te.files_synced_count, te.files_synced_at
         FROM title_engines te JOIN titles t ON t.id = te.title_id
         WHERE te.engine = $1",
    )
    .bind(engine)
    .fetch_all(pool)
    .await
}

/// The catalog's id for an engine's title.
pub async fn title_id_of(
    pool: &PgPool,
    engine: &str,
    engine_title_id: i64,
) -> Result<Option<i64>, sqlx::Error> {
    sqlx::query_scalar::<_, i64>(
        "SELECT title_id FROM title_engines WHERE engine = $1 AND engine_title_id = $2",
    )
    .bind(engine)
    .bind(engine_title_id)
    .fetch_optional(pool)
    .await
}

/// The light form of a stored copy the sync compares against.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct CopyKey {
    pub id: i64,
    pub title_id: i64,
    pub engine_title_id: i64,
    pub engine_file_id: i64,
    pub facts_hash: String,
    pub season_number: Option<i32>,
    pub episode_numbers: Vec<i32>,
}

pub async fn copy_keys(
    pool: &PgPool,
    engine: &str,
    engine_title_id: Option<i64>,
) -> Result<Vec<CopyKey>, sqlx::Error> {
    sqlx::query_as::<_, CopyKey>(
        "SELECT id, title_id, engine_title_id, engine_file_id, facts_hash, season_number, episode_numbers
         FROM copies WHERE engine = $1 AND ($2::bigint IS NULL OR engine_title_id = $2)",
    )
    .bind(engine)
    .bind(engine_title_id)
    .fetch_all(pool)
    .await
}

/// Copies assessed under another stamp, oldest id first: those of Singularr's own reading, or
/// the others.
pub async fn stale_copies(
    pool: &PgPool,
    stamp: &str,
    own: bool,
    after_id: i64,
    limit: i64,
) -> Result<Vec<(CopyRow, Vec<String>)>, sqlx::Error> {
    #[derive(sqlx::FromRow)]
    struct Stale {
        #[sqlx(flatten)]
        copy: CopyRow,
        tags: Vec<String>,
    }
    let mut qb = QueryBuilder::<Postgres>::new(COPY_SELECT.replacen(
        " FROM copies c",
        ", COALESCE(te.tags, title_tags_of(c.title_id)) AS tags FROM copies c",
        1,
    ));
    qb.push(
        " LEFT JOIN title_engines te ON te.engine = c.engine AND te.engine_title_id = c.engine_title_id
          WHERE c.assessed_with <> ",
    )
    .push_bind(stamp.to_string())
    .push(if own {
        " AND c.engine = "
    } else {
        " AND c.engine <> "
    })
    .push_bind(SINGULARR)
    .push(" AND c.id > ")
    .push_bind(after_id)
    .push(" ORDER BY c.id LIMIT ")
    .push_bind(limit);
    let rows = qb.build_query_as::<Stale>().fetch_all(pool).await?;
    Ok(rows.into_iter().map(|s| (s.copy, s.tags)).collect())
}

// Writes, always inside the caller's transaction ------------------------------------------------

/// Insert the title or refresh its facts. Returns its id and whether it is new.
///
/// A fact the engine does not give keeps its stored value: two engines can hold one title,
/// and one of them may know less. The next airing is the exception, because "none" is an
/// answer there: it takes the engine's date, and without one keeps the stored date only
/// while that date is still ahead.
pub async fn upsert_title(
    conn: &mut PgConnection,
    engine: &str,
    t: &TitleFacts,
) -> Result<(i64, bool), sqlx::Error> {
    // The number the title goes by, where that is another than the manager says.
    let tmdb = numbers::of(&mut *conn, t.kind.as_str(), t.tmdb_id, t.tvdb_id).await?;
    let key = if tmdb == t.tmdb_id {
        ingest::ext_key(t, engine)
    } else {
        let t = TitleFacts {
            tmdb_id: tmdb,
            ..t.clone()
        };
        ingest::ext_key(&t, engine)
    };
    // A title Plex holds and no manager links takes the manager's key and ids before the
    // upsert (a show first identified by TMDB arrives at Sonarr with a TVDB key), keeping its id
    // and what hangs on it. Several titles sharing an id are left as they are: none is removed.
    sqlx::query(include_str!("adopt_native_title.sql"))
        .bind(&key)
        .bind(t.kind.as_str())
        .bind(tmdb.filter(|n| *n > 0))
        .bind(t.tvdb_id.filter(|n| *n > 0))
        .bind(super::server_identity::imdb_id(t.imdb_id.as_deref()))
        .execute(&mut *conn)
        .await?;
    sqlx::query_as::<_, (i64, bool)>(
        "INSERT INTO titles (ext_key, kind, tmdb_id, tvdb_id, imdb_id, title, sort_title, year,
                             original_language, poster_url, status, overview, genres,
                             runtime_minutes, certification, studio, network, collection,
                             rating, imdb_rating, fanart_url, banner_url, first_aired,
                             next_airing, in_cinemas, digital_release, collection_tmdb_id,
                             original_title)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17,
                 $18, $19, $20, $21, $22, $23, $24, $25, $26, $27, $28)
         ON CONFLICT (ext_key) DO UPDATE SET
             tmdb_id = COALESCE(EXCLUDED.tmdb_id, titles.tmdb_id),
             tvdb_id = COALESCE(EXCLUDED.tvdb_id, titles.tvdb_id),
             imdb_id = COALESCE(EXCLUDED.imdb_id, titles.imdb_id),
             title = EXCLUDED.title,
             sort_title = EXCLUDED.sort_title,
             year = COALESCE(EXCLUDED.year, titles.year),
             original_language = COALESCE(EXCLUDED.original_language, titles.original_language),
             poster_url = COALESCE(EXCLUDED.poster_url, titles.poster_url),
             status = COALESCE(EXCLUDED.status, titles.status),
             overview = COALESCE(EXCLUDED.overview, titles.overview),
             genres = CASE WHEN cardinality(EXCLUDED.genres) > 0 THEN EXCLUDED.genres
                           ELSE titles.genres END,
             runtime_minutes = COALESCE(EXCLUDED.runtime_minutes, titles.runtime_minutes),
             certification = COALESCE(EXCLUDED.certification, titles.certification),
             studio = COALESCE(EXCLUDED.studio, titles.studio),
             network = COALESCE(EXCLUDED.network, titles.network),
             collection = COALESCE(EXCLUDED.collection, titles.collection),
             rating = COALESCE(EXCLUDED.rating, titles.rating),
             imdb_rating = COALESCE(EXCLUDED.imdb_rating, titles.imdb_rating),
             fanart_url = COALESCE(EXCLUDED.fanart_url, titles.fanart_url),
             banner_url = COALESCE(EXCLUDED.banner_url, titles.banner_url),
             first_aired = COALESCE(EXCLUDED.first_aired, titles.first_aired),
             next_airing = CASE WHEN EXCLUDED.next_airing IS NOT NULL THEN EXCLUDED.next_airing
                                WHEN titles.next_airing > now() THEN titles.next_airing END,
             in_cinemas = COALESCE(EXCLUDED.in_cinemas, titles.in_cinemas),
             digital_release = COALESCE(EXCLUDED.digital_release, titles.digital_release),
             collection_tmdb_id = COALESCE(EXCLUDED.collection_tmdb_id, titles.collection_tmdb_id),
             original_title = COALESCE(EXCLUDED.original_title, titles.original_title),
             updated_at = now()
         RETURNING id, (xmax = 0) AS inserted",
    )
    .bind(&key)
    .bind(t.kind.as_str())
    .bind(tmdb.filter(|n| *n > 0))
    .bind(t.tvdb_id.filter(|n| *n > 0))
    .bind(t.imdb_id.as_deref().filter(|s| !s.is_empty()))
    .bind(&t.title)
    .bind(ingest::sort_key(t))
    .bind(t.year.filter(|y| *y > 0))
    .bind(&t.original_language)
    .bind(&t.poster_url)
    .bind(&t.status)
    .bind(&t.about.overview)
    .bind(&t.about.genres)
    .bind(t.about.runtime_minutes)
    .bind(&t.about.certification)
    .bind(&t.about.studio)
    .bind(&t.about.network)
    .bind(&t.about.collection)
    .bind(t.about.rating)
    .bind(t.about.imdb_rating)
    .bind(&t.about.fanart_url)
    .bind(&t.about.banner_url)
    .bind(t.about.first_aired)
    .bind(t.about.next_airing)
    .bind(t.about.in_cinemas)
    .bind(t.about.digital_release)
    .bind(t.about.collection_tmdb_id)
    .bind(&t.about.original_title)
    .fetch_one(conn)
    .await
}

pub async fn upsert_link(
    conn: &mut PgConnection,
    engine: &EngineRef,
    title_id: i64,
    t: &TitleFacts,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO title_engines (engine, engine_title_id, title_id, library_id, path, monitored,
                                    profile, lane, tags, status, added_at, file_count, size_bytes,
                                    facts_hash, episode_count, total_episode_count, seasons, rating_sources, ratings_observed_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, now())
         ON CONFLICT (engine, engine_title_id) DO UPDATE SET
             title_id = EXCLUDED.title_id, library_id = EXCLUDED.library_id, path = EXCLUDED.path,
             monitored = EXCLUDED.monitored, profile = EXCLUDED.profile, lane = EXCLUDED.lane,
             tags = EXCLUDED.tags, status = EXCLUDED.status, added_at = EXCLUDED.added_at,
             file_count = EXCLUDED.file_count, size_bytes = EXCLUDED.size_bytes,
             facts_hash = EXCLUDED.facts_hash, episode_count = EXCLUDED.episode_count,
             total_episode_count = EXCLUDED.total_episode_count, seasons = EXCLUDED.seasons,
             rating_sources = EXCLUDED.rating_sources, ratings_observed_at = CASE WHEN title_engines.rating_sources = EXCLUDED.rating_sources THEN COALESCE(title_engines.ratings_observed_at, now()) ELSE now() END,
             updated_at = now()",
    )
    .bind(&engine.id)
    .bind(t.engine_title_id)
    .bind(title_id)
    .bind(&engine.library)
    .bind(&t.path)
    .bind(t.monitored)
    .bind(&t.profile)
    .bind(&t.lane)
    .bind(&t.tags)
    .bind(&t.status)
    .bind(t.added_at)
    .bind(t.file_count)
    .bind(t.size_bytes)
    .bind(ingest::title_facts_hash(t))
    .bind(t.episode_count)
    .bind(t.total_episode_count)
    .bind(Json(&t.seasons))
    .bind(Json(&t.about.rating_sources))
    .execute(conn)
    .await
    .map(|_| ())
}

/// Rebuild a show's seasons from what its engines say (`title_engines.seasons`): one row
/// per season any engine lists, each count the largest any engine reports. A season no
/// engine lists any more goes.
pub async fn refresh_seasons(conn: &mut PgConnection, title_id: i64) -> Result<(), sqlx::Error> {
    sqlx::query(
        "WITH said AS (
             SELECT (e ->> 'season_number')::int AS season_number,
                    COALESCE(max((e ->> 'episode_count')::int), 0) AS episode_count,
                    COALESCE(max((e ->> 'total_episode_count')::int), 0) AS total_episode_count,
                    COALESCE(max((e ->> 'episode_file_count')::int), 0) AS episode_file_count
             FROM title_engines te, jsonb_array_elements(te.seasons) AS e
             WHERE te.title_id = $1 AND e ->> 'season_number' IS NOT NULL
             GROUP BY 1
         ), gone AS (
             DELETE FROM seasons s
             WHERE s.title_id = $1
               AND NOT EXISTS (SELECT 1 FROM said WHERE said.season_number = s.season_number)
         )
         INSERT INTO seasons (title_id, season_number, episode_count, total_episode_count,
                              episode_file_count)
         SELECT $1, season_number, episode_count, total_episode_count, episode_file_count
         FROM said
         ON CONFLICT (title_id, season_number) DO UPDATE SET
             episode_count = EXCLUDED.episode_count,
             total_episode_count = EXCLUDED.total_episode_count,
             episode_file_count = EXCLUDED.episode_file_count",
    )
    .bind(title_id)
    .execute(conn)
    .await
    .map(|_| ())
}

pub async fn upsert_episodes(
    conn: &mut PgConnection,
    title_id: i64,
    season_number: i32,
    episode_numbers: &[i32],
    name: Option<&str>,
) -> Result<(), sqlx::Error> {
    if episode_numbers.is_empty() {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO episodes (title_id, season_number, episode_number, name)
         SELECT $1, $2, e, $4 FROM UNNEST($3::int[]) AS x(e)
         ON CONFLICT (title_id, season_number, episode_number) DO UPDATE
         SET name = EXCLUDED.name
         WHERE episodes.name IS NULL OR EXCLUDED.name !~* $5",
    )
    .bind(title_id)
    .bind(season_number)
    .bind(episode_numbers)
    .bind(name)
    .bind(singularr_core::convention::PLACEHOLDER_TITLE)
    .execute(conn)
    .await
    .map(|_| ())
}

pub async fn delete_link(
    conn: &mut PgConnection,
    engine: &str,
    engine_title_id: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM title_engines WHERE engine = $1 AND engine_title_id = $2")
        .bind(engine)
        .bind(engine_title_id)
        .execute(conn)
        .await
        .map(|_| ())
}

/// Hold these titles again through their rows on these Plex servers (the configured ones) when
/// no manager links them any more: a title Plex lists and no manager links stays, whether one
/// manager stops listing it or a whole manager goes.
pub async fn hold_through_plex(
    conn: &mut PgConnection,
    servers: &[String],
    titles: &[i64],
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE title_server ts SET native_holding = true
         WHERE ts.server_kind = 'plex' AND NOT ts.native_holding
           AND ts.server = ANY($1) AND ts.title_id = ANY($2)
           AND NOT EXISTS (SELECT 1 FROM title_engines te WHERE te.title_id = ts.title_id)",
    )
    .bind(servers)
    .bind(titles)
    .execute(conn)
    .await
    .map(|_| ())
}

/// The same for the titles a library Singularr reads itself gives up, through every Plex server
/// that lists a section here.
pub async fn hand_to_plex(conn: &mut PgConnection, titles: &[i64]) -> Result<(), sqlx::Error> {
    let servers: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT p.server FROM title_server p
         JOIN libraries l ON l.id = p.library_id AND l.integration = p.server
         WHERE p.server_kind = 'plex'",
    )
    .fetch_all(&mut *conn)
    .await?;
    hold_through_plex(conn, &servers, titles).await
}

/// Whether a manager still links the title.
pub async fn linked(conn: &mut PgConnection, title_id: i64) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM title_engines WHERE title_id = $1)")
        .bind(title_id)
        .fetch_one(conn)
        .await
}

/// What still holds a title: its managers' links, the media server rows that hold it, and a
/// Native library's choice, on or off, in a library that is not archived (`native_monitoring`,
/// 0073, by kind and TMDB id).
pub async fn links_left(conn: &mut PgConnection, title_id: i64) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar::<_, i64>(
        "SELECT (SELECT count(*) FROM title_engines WHERE title_id = $1)
        + (SELECT count(*) FROM title_server WHERE title_id = $1 AND native_holding)
        + (SELECT count(*) FROM titles t WHERE t.id = $1 AND EXISTS (
               SELECT 1 FROM native_monitoring m
               JOIN defined_libraries d ON d.id = m.library_id AND NOT d.archived
               WHERE m.kind = t.kind AND m.tmdb_id = t.tmdb_id))",
    )
    .bind(title_id)
    .fetch_one(conn)
    .await
}

pub async fn delete_title(conn: &mut PgConnection, title_id: i64) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM titles WHERE id = $1")
        .bind(title_id)
        .execute(conn)
        .await
        .map(|_| ())
}

/// What a copy row is written from.
pub struct CopyWrite<'a> {
    pub engine: &'a EngineRef,
    pub title_id: i64,
    pub engine_title_id: i64,
    pub lane: Option<&'a str>,
    pub file: &'a FileFacts,
    pub assessment: &'a Assessment,
    pub facts_hash: &'a str,
    /// The title inside the file, where it was read with the file.
    pub edition_tag: Option<&'a str>,
    pub stamp: &'a str,
}

pub async fn insert_copy(conn: &mut PgConnection, w: &CopyWrite<'_>) -> Result<i64, sqlx::Error> {
    let a = w.assessment;
    let f = w.file;
    sqlx::query_scalar::<_, i64>(
        "INSERT INTO copies (title_id, library_id, engine, engine_title_id, engine_file_id, lane,
                             season_number, episode_numbers, relative_path, scene_name,
                             original_path, release_name, name_source, size_bytes, date_added,
                             arr_quality, arr_group, arr_edition, arr_custom_formats, arr_score,
                             languages, media_info, parsed, verdict, mq_quality, mq_group,
                             mq_edition, mq_score, diff_quality, diff_group, diff_edition,
                             diff_score, protections, assessed_with, facts_hash, held,
                             arr_only_formats, mq_only_traits, arr_proper, arr_repack,
                             edition_key, edition_label, edition_marked, edition_rank, indexer_flags,
                             edition_tag, recorded_languages)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18,
                 $19, $20, $21, $22, $23, $24, $25, $26, $27, $28, $29, $30, $31, $32, $33, $34, $35,
                 $36, $37, $38, $39, $40, $41, $42, $43, $44, $45, $46, $47)
         ON CONFLICT (engine, engine_file_id) DO UPDATE SET
             title_id = EXCLUDED.title_id, engine_title_id = EXCLUDED.engine_title_id,
             lane = EXCLUDED.lane, season_number = EXCLUDED.season_number,
             episode_numbers = EXCLUDED.episode_numbers, relative_path = EXCLUDED.relative_path,
             scene_name = EXCLUDED.scene_name, original_path = EXCLUDED.original_path,
             release_name = EXCLUDED.release_name, name_source = EXCLUDED.name_source,
             size_bytes = EXCLUDED.size_bytes, date_added = EXCLUDED.date_added,
             arr_quality = EXCLUDED.arr_quality, arr_group = EXCLUDED.arr_group,
             arr_edition = EXCLUDED.arr_edition, arr_custom_formats = EXCLUDED.arr_custom_formats,
             indexer_flags = EXCLUDED.indexer_flags, arr_score = EXCLUDED.arr_score, languages = EXCLUDED.languages,
             recorded_languages = EXCLUDED.recorded_languages,
             media_info = EXCLUDED.media_info, parsed = EXCLUDED.parsed, verdict = EXCLUDED.verdict,
             mq_quality = EXCLUDED.mq_quality, mq_group = EXCLUDED.mq_group,
             mq_edition = EXCLUDED.mq_edition, mq_score = EXCLUDED.mq_score,
             diff_quality = EXCLUDED.diff_quality, diff_group = EXCLUDED.diff_group,
             diff_edition = EXCLUDED.diff_edition, diff_score = EXCLUDED.diff_score,
             protections = EXCLUDED.protections, assessed_with = EXCLUDED.assessed_with,
             facts_hash = EXCLUDED.facts_hash, held = EXCLUDED.held,
             edition_tag = EXCLUDED.edition_tag, edition_probe_path = NULL,
             edition_probe_mtime = NULL,
             arr_only_formats = EXCLUDED.arr_only_formats,
             mq_only_traits = EXCLUDED.mq_only_traits, arr_proper = EXCLUDED.arr_proper,
             arr_repack = EXCLUDED.arr_repack, edition_key = EXCLUDED.edition_key,
             edition_label = EXCLUDED.edition_label, edition_marked = EXCLUDED.edition_marked,
             edition_rank = EXCLUDED.edition_rank, updated_at = now()
         RETURNING id",
    )
    .bind(w.title_id)
    .bind(&w.engine.library)
    .bind(&w.engine.id)
    .bind(w.engine_title_id)
    .bind(f.engine_file_id)
    .bind(w.lane)
    .bind(f.season_number)
    .bind(&f.episode_numbers)
    .bind(&f.relative_path)
    .bind(&f.scene_name)
    .bind(&f.original_path)
    .bind(&a.release_name)
    .bind(a.name_source)
    .bind(f.size_bytes)
    .bind(f.date_added)
    .bind(&f.arr_quality)
    .bind(&f.arr_group)
    .bind(&f.arr_edition)
    .bind(&f.arr_custom_formats)
    .bind(f.arr_score)
    .bind(&f.languages)
    .bind(f.media_info.as_ref().map(Json))
    .bind(Json(&a.parsed))
    .bind(a.verdict_view().map(Json))
    .bind(&a.mq_quality)
    .bind(&a.mq_group)
    .bind(&a.mq_edition)
    .bind(a.mq_score)
    .bind(a.diff_quality)
    .bind(a.diff_group)
    .bind(a.diff_edition)
    .bind(a.diff_score)
    .bind(&a.protections)
    .bind(w.stamp)
    .bind(w.facts_hash)
    .bind(Json(&a.held))
    .bind(&a.arr_only_formats)
    .bind(&a.singularr_only_traits)
    .bind(f.arr_proper)
    .bind(f.arr_repack)
    .bind(&a.edition.key)
    .bind(&a.edition.label)
    .bind(a.edition.marked)
    .bind(a.edition_rank)
    .bind(&f.indexer_flags)
    .bind(w.edition_tag)
    .bind(&f.recorded_languages)
    .fetch_one(conn)
    .await
}

pub async fn delete_copy(conn: &mut PgConnection, id: i64) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM copies WHERE id = $1")
        .bind(id)
        .execute(conn)
        .await
        .map(|_| ())
}

/// Store a fresh assessment of a copy whose file did not change.
pub async fn update_assessment(
    conn: &mut PgConnection,
    id: i64,
    a: &Assessment,
    stamp: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE copies SET release_name = $2, name_source = $3, parsed = $4, verdict = $5,
                mq_quality = $6, mq_group = $7, mq_edition = $8, mq_score = $9, diff_quality = $10,
                diff_group = $11, diff_edition = $12, diff_score = $13, protections = $14,
                assessed_with = $15, held = $16, arr_only_formats = $17, mq_only_traits = $18,
                edition_key = $19, edition_label = $20, edition_marked = $21, edition_rank = $22,
                updated_at = now()
         WHERE id = $1",
    )
    .bind(id)
    .bind(&a.release_name)
    .bind(a.name_source)
    .bind(Json(&a.parsed))
    .bind(a.verdict_view().map(Json))
    .bind(&a.mq_quality)
    .bind(&a.mq_group)
    .bind(&a.mq_edition)
    .bind(a.mq_score)
    .bind(a.diff_quality)
    .bind(a.diff_group)
    .bind(a.diff_edition)
    .bind(a.diff_score)
    .bind(&a.protections)
    .bind(stamp)
    .bind(Json(&a.held))
    .bind(&a.arr_only_formats)
    .bind(&a.singularr_only_traits)
    .bind(&a.edition.key)
    .bind(&a.edition.label)
    .bind(a.edition.marked)
    .bind(a.edition_rank)
    .execute(conn)
    .await
    .map(|_| ())
}

/// Stamp copies whose assessment came out the same.
pub async fn stamp_copies(
    conn: &mut PgConnection,
    ids: &[i64],
    stamp: &str,
) -> Result<(), sqlx::Error> {
    if ids.is_empty() {
        return Ok(());
    }
    sqlx::query("UPDATE copies SET assessed_with = $2 WHERE id = ANY($1)")
        .bind(ids)
        .bind(stamp)
        .execute(conn)
        .await
        .map(|_| ())
}

/// Note that a title's files were read, and how many the engine said it has.
pub async fn mark_files_synced(
    conn: &mut PgConnection,
    engine: &str,
    engine_title_id: i64,
    file_count: i32,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE title_engines SET files_synced_at = now(), files_synced_count = $3
         WHERE engine = $1 AND engine_title_id = $2",
    )
    .bind(engine)
    .bind(engine_title_id)
    .bind(file_count)
    .execute(conn)
    .await
    .map(|_| ())
}

/// A library's root folders are the parents of its titles' folders.
/// Copies per library, by library id: the gauges at /metrics.
pub async fn copies_by_library(pool: &PgPool) -> Result<Vec<(String, i64)>, sqlx::Error> {
    sqlx::query_as::<_, (String, i64)>(
        "SELECT library_id, count(*) FROM copies GROUP BY library_id ORDER BY library_id",
    )
    .fetch_all(pool)
    .await
}

/// What one library has: titles with a file, and for shows the episodes and those with a file
/// as the managers count them.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct LibraryHoldings {
    pub library_id: String,
    pub with_file: i64,
    pub episodes: i64,
    pub episode_files: i64,
}

/// [`LibraryHoldings`] of every library that holds titles: the Settings page's libraries.
pub async fn library_holdings(pool: &PgPool) -> Result<Vec<LibraryHoldings>, sqlx::Error> {
    sqlx::query_as::<_, LibraryHoldings>(
        "SELECT te.library_id,
                (count(DISTINCT te.title_id) FILTER (WHERE EXISTS (
                    SELECT 1 FROM copies c
                    WHERE c.title_id = te.title_id AND c.library_id = te.library_id)))::bigint
                    AS with_file,
                COALESCE(sum(te.episode_count), 0)::bigint AS episodes,
                COALESCE(sum(te.file_count), 0)::bigint AS episode_files
         FROM title_engines te
         GROUP BY te.library_id
         ORDER BY te.library_id",
    )
    .fetch_all(pool)
    .await
}

/// A library as the configuration names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryWrite {
    pub id: String,
    pub name: String,
    /// `movie` or `show`.
    pub kind: String,
    /// The integration it belongs to.
    pub integration: String,
}

/// Make sure an engine's library exists before rows name it. It is named by its id until the
/// configuration names it ([`upsert_libraries`]).
pub async fn ensure_library(
    conn: &mut PgConnection,
    id: &str,
    kind: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO libraries (id, name, kind, integration) VALUES ($1, $1, $2, $1)
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(id)
    .bind(kind)
    .execute(conn)
    .await
    .map(|_| ())
}

/// Write the libraries of the configuration: their names, kinds and integrations.
pub async fn upsert_libraries(
    pool: &PgPool,
    libraries: &[LibraryWrite],
) -> Result<(), sqlx::Error> {
    for l in libraries {
        sqlx::query(
            "INSERT INTO libraries (id, name, kind, integration, updated_at)
             VALUES ($1, $2, $3, $4, now())
             ON CONFLICT (id) DO UPDATE SET name = EXCLUDED.name, kind = EXCLUDED.kind,
                 integration = EXCLUDED.integration, updated_at = now()",
        )
        .bind(&l.id)
        .bind(&l.name)
        .bind(&l.kind)
        .bind(&l.integration)
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// What [`prune_engines`] removed.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct Pruned {
    /// The engines whose rows went.
    pub engines: Vec<String>,
    pub copies: u64,
    pub untracked_files: u64,
    pub title_links: u64,
    pub titles: u64,
    pub libraries: u64,
}

/// Remove what engines outside `keep` reported: their copies, untracked files and title
/// links, the titles no engine holds any more, the worked-out editions no file holds, and the
/// libraries of integrations outside `keep` that nothing names. A title a kept Plex server lists
/// is held by it again and stays ([`hold_through_plex`]). What Singularr reads itself always stays.
pub async fn prune_engines(
    conn: &mut PgConnection,
    keep: &[String],
) -> Result<Pruned, sqlx::Error> {
    lock_inventory(conn).await?;
    let keep: &[String] = &[keep, &[SINGULARR.to_string()]].concat();
    let mut removed: Vec<i64> = sqlx::query_scalar(
        "DELETE FROM title_server WHERE native_holding AND NOT (server = ANY($1)) RETURNING title_id",
    )
    .bind(keep)
    .fetch_all(&mut *conn)
    .await?;
    let engines: Vec<String> = sqlx::query_scalar(
        "SELECT engine FROM title_engines WHERE NOT (engine = ANY($1))
         UNION SELECT engine FROM copies WHERE NOT (engine = ANY($1))
         UNION SELECT engine FROM untracked_files WHERE NOT (engine = ANY($1))
         ORDER BY 1",
    )
    .bind(keep)
    .fetch_all(&mut *conn)
    .await?;
    let mut pruned = Pruned {
        engines,
        ..Pruned::default()
    };
    if !pruned.engines.is_empty() {
        let gone = &pruned.engines;
        pruned.copies = sqlx::query("DELETE FROM copies WHERE engine = ANY($1)")
            .bind(gone)
            .execute(&mut *conn)
            .await?
            .rows_affected();
        pruned.untracked_files = sqlx::query("DELETE FROM untracked_files WHERE engine = ANY($1)")
            .bind(gone)
            .execute(&mut *conn)
            .await?
            .rows_affected();
        let links: Vec<i64> = sqlx::query_scalar(
            "DELETE FROM title_engines WHERE engine = ANY($1) RETURNING title_id",
        )
        .bind(gone)
        .fetch_all(&mut *conn)
        .await?;
        pruned.title_links = links.len() as u64;
        // A title a kept Plex server lists stays when its last manager goes, as a Plex pass holds
        // a title no manager links. A title only the removed managers tracked leaves with them.
        hold_through_plex(conn, keep, &links).await?;
        removed.extend(links);
        sqlx::query(
            "DELETE FROM title_editions te
             WHERE te.set_by IS NULL
               AND NOT EXISTS (SELECT 1 FROM copies c
                               WHERE c.title_id = te.title_id AND c.edition_key = te.key)
               AND NOT EXISTS (SELECT 1 FROM untracked_files u
                               WHERE u.title_id = te.title_id AND u.edition_key = te.key)",
        )
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            "UPDATE title_editions te SET is_default = true
             FROM (SELECT DISTINCT ON (t.title_id) t.title_id, t.key FROM title_editions t
                   WHERE NOT EXISTS (SELECT 1 FROM title_editions d
                                     WHERE d.title_id = t.title_id AND d.is_default)
                   ORDER BY t.title_id, (t.key <> 'theatrical'), t.rank, t.key) d
             WHERE te.title_id = d.title_id AND te.key = d.key",
        )
        .execute(&mut *conn)
        .await?;
    }
    pruned.titles = remove_unheld_titles(conn, &removed).await?.len() as u64;
    pruned.libraries = sqlx::query(
        "DELETE FROM libraries l
         WHERE NOT (COALESCE(l.integration, l.id) = ANY($1))
           AND NOT EXISTS (SELECT 1 FROM title_engines te WHERE te.library_id = l.id)
           AND NOT EXISTS (SELECT 1 FROM copies c WHERE c.library_id = l.id)
           AND NOT EXISTS (SELECT 1 FROM untracked_files u WHERE u.library_id = l.id)",
    )
    .bind(keep)
    .execute(&mut *conn)
    .await?
    .rows_affected();
    Ok(pruned)
}

pub async fn refresh_library_roots(
    conn: &mut PgConnection,
    library: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE libraries l SET updated_at = now(), root_folders = COALESCE((
             SELECT array_agg(DISTINCT regexp_replace(te.path, '[/\\\\][^/\\\\]+[/\\\\]?$', ''))
             FROM title_engines te WHERE te.library_id = l.id AND te.path IS NOT NULL), '{}')
         WHERE l.id = $1",
    )
    .bind(library)
    .execute(conn)
    .await
    .map(|_| ())
}
