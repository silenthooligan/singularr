//! Reads for the pages (`api::pages`): totals, rows, cards, recent items, names and held files.
use super::*;

// Reads for the pages (`api::pages`) ------------------------------------------------------------

/// What one engine's library holds, by library id.
#[derive(Debug, Clone, Default, PartialEq, Eq, sqlx::FromRow)]
pub struct LibraryTotals {
    pub library_id: String,
    pub titles: i64,
    /// Titles with at least one file.
    pub with_file: i64,
    /// Shows: episodes counted toward completion, and episodes with a file.
    pub episodes: i64,
    pub episode_files: i64,
    pub size_bytes: i64,
}

pub async fn library_totals(pool: &PgPool) -> Result<Vec<LibraryTotals>, sqlx::Error> {
    sqlx::query_as::<_, LibraryTotals>(
        "WITH t AS (
             SELECT te.library_id,
                    count(DISTINCT te.title_id) AS titles,
                    count(DISTINCT te.title_id) FILTER (WHERE te.file_count > 0) AS with_file,
                    sum(te.episode_count) AS episodes,
                    sum(te.file_count) FILTER (WHERE te.episode_count IS NOT NULL) AS episode_files
             FROM title_engines te GROUP BY te.library_id),
         s AS (SELECT c.library_id, sum(c.size_bytes) AS size FROM copies c GROUP BY c.library_id)
         SELECT t.library_id, t.titles::bigint AS titles, t.with_file::bigint AS with_file,
                COALESCE(t.episodes, 0)::bigint AS episodes,
                COALESCE(t.episode_files, 0)::bigint AS episode_files,
                COALESCE(s.size, 0)::bigint AS size_bytes
         FROM t LEFT JOIN s ON s.library_id = t.library_id
         ORDER BY t.library_id",
    )
    .fetch_all(pool)
    .await
}

/// One title of the library tables, with its lead copy (movies) and what the server says.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct LibraryRow {
    pub id: i64,
    pub sort_title: String,
    pub tmdb_id: Option<i64>,
    pub title: String,
    pub year: Option<i32>,
    pub poster_url: Option<String>,
    pub rating: Option<f64>,
    pub imdb_rating: Option<f64>,
    pub certification: Option<String>,
    pub runtime_minutes: Option<i32>,
    pub genres: Vec<String>,
    pub studio: Option<String>,
    pub network: Option<String>,
    pub collection: Option<String>,
    pub collection_tmdb_id: Option<i64>,
    pub status: Option<String>,
    pub in_cinemas: Option<DateTime<Utc>>,
    pub digital_release: Option<DateTime<Utc>>,
    pub next_airing: Option<DateTime<Utc>>,
    /// The managers' monitoring, else the Native libraries' choice: monitored in any active
    /// Native library of its kind, unmonitored when its section holds it and nothing monitors it.
    /// Null for a title a media server holds that neither manager nor Native library covers.
    pub monitored: Option<bool>,
    /// Whether the title's files are known: false for a title a Native media server section
    /// holds and no manager tracks, whose files were not read.
    pub files_known: bool,
    pub native_libraries: Vec<String>,
    /// The manager's profile, by its name.
    pub profile: Option<String>,
    /// Without a manager: the id of the title's own profile in the Native library that monitors
    /// it, else of the library's.
    pub own_profile: Option<String>,
    /// The server's section that holds the title, else the section its engine manages, else
    /// the engine's own library, else the Native library that monitors it.
    pub library: Option<String>,
    pub engine_added: Option<DateTime<Utc>>,
    pub server_added: Option<DateTime<Utc>>,
    pub plays: i64,
    /// Rotten Tomatoes' critics score in percent, as the server reports it.
    pub critics: Option<i32>,
    pub seasons: i32,
    pub episodes: Option<i32>,
    pub have: Option<i32>,
    /// Files held: copies and files no engine tracks.
    pub files: i64,
    pub size_bytes: i64,
    /// Edition labels, in the list's order.
    pub editions: Vec<String>,
    /// The lead copy, movies only: the release as held (without its notes), the probe's
    /// words, the score, the lane and when it came in.
    pub held: Option<serde_json::Value>,
    pub probe_codec: Option<String>,
    pub probe_hdr: Option<String>,
    pub probe_audio: Option<String>,
    pub probe_channels: Option<String>,
    pub score: Option<i32>,
    pub lane: Option<String>,
    pub copy_added: Option<DateTime<Utc>>,
    /// The media info of every file the managers track, for the names of what each is: each
    /// distinct `{info, files}` with how many files have it, the most first, then by the order
    /// of the lead copy.
    pub media: Option<serde_json::Value>,
}

/// Recheck the facts which can change a show's membership in a saved view
/// without changing the title ID. PostgreSQL replaces a row's xmin on update.
/// Only compare for equality within the short lifetime of the in-memory index.
pub async fn show_inventory(pool: &PgPool) -> Result<Vec<(i64, i64)>, sqlx::Error> {
    sqlx::query_as(
        "WITH shows AS MATERIALIZED (
            SELECT id, tmdb_id, xmin::text::bigint AS revision FROM titles WHERE kind='show'
         )
         SELECT id, revision FROM shows
         UNION ALL SELECT e.title_id, e.xmin::text::bigint FROM title_engines e JOIN shows s ON s.id=e.title_id
         UNION ALL SELECT t.title_id, t.xmin::text::bigint FROM title_server t JOIN shows s ON s.id=t.title_id
         UNION ALL SELECT s.id, m.xmin::text::bigint FROM native_monitoring m
           JOIN shows s ON s.tmdb_id=m.tmdb_id
           JOIN defined_libraries d ON d.id=m.library_id AND NOT d.archived
            AND d.definition->'choices'->>'mode'='native'
           WHERE m.kind='show'
         ORDER BY 1,2",
    )
    .fetch_all(pool)
    .await
}

/// A discovered server section can belong to Plex, Jellyfin or Emby. Physical
/// holdings take precedence over a manager's fallback section. Owner-defined
/// scopes use only their explicit links and Native choices.
pub async fn discovered_shows(pool: &PgPool, id: &str) -> Result<Vec<i64>, sqlx::Error> {
    sqlx::query_scalar(
        "WITH section AS (
            SELECT l.id,l.integration,l.section_key,s.managed_by
            FROM libraries l JOIN workspace_library_sources s ON s.id=l.id
            WHERE l.id=$1 AND l.kind='show'
              AND NOT EXISTS (SELECT FROM defined_libraries WHERE id=$1)
         )
         SELECT t.title_id FROM title_server t JOIN section s
           ON s.id=t.library_id AND s.integration=t.server
         UNION
         SELECT e.title_id FROM title_engines e JOIN section s ON s.id=e.library_id
           WHERE s.section_key IS NULL
         UNION
         SELECT e.title_id FROM title_engines e JOIN section s ON s.managed_by=e.engine
           WHERE s.section_key IS NOT NULL
             AND NOT EXISTS (SELECT FROM title_server t JOIN libraries l ON l.id=t.library_id
                             WHERE t.title_id=e.title_id)
             AND s.id=(SELECT sl.id FROM workspace_library_sources sl
                       WHERE sl.managed_by=e.engine AND sl.section_key IS NOT NULL
                       ORDER BY sl.section_key,sl.id LIMIT 1)",
    )
    .bind(id)
    .fetch_all(pool)
    .await
}

/// The small index used to draw a library before loading its file and policy data.
#[derive(sqlx::FromRow)]
pub struct PosterIndexRow {
    pub tmdb_id: Option<i64>,
    pub title: String,
    pub year: Option<i32>,
    pub poster_url: Option<String>,
    pub native: bool,
}

pub async fn poster_index(pool: &PgPool, kind: &str) -> Result<Vec<PosterIndexRow>, sqlx::Error> {
    sqlx::query_as(
        "SELECT t.tmdb_id, t.title, t.year, t.poster_url,
            EXISTS(SELECT 1 FROM title_server s WHERE s.title_id = t.id AND s.native_holding) AS native
         FROM titles t WHERE t.kind = $1 ORDER BY t.sort_title, t.id",
    )
    .bind(kind)
    .fetch_all(pool)
    .await
}

/// Every title of one kind, in one query: the library tables.
pub async fn library_rows(pool: &PgPool, kind: &str) -> Result<Vec<LibraryRow>, sqlx::Error> {
    library_rows_for(pool, kind, None).await
}

/// A bounded projection refresh uses the same facts as the detailed API.
pub async fn library_rows_for(
    pool: &PgPool,
    kind: &str,
    ids: Option<&[i64]>,
) -> Result<Vec<LibraryRow>, sqlx::Error> {
    // The sections the active Native libraries stand for: a title one of them holds is
    // unmonitored until a choice monitors it (`native_monitoring`, 0073).
    const SELECT: &str = "WITH native_sections AS MATERIALIZED (
             SELECT s.source, s.library, s.kind FROM defined_plex_sections s
             JOIN defined_libraries d ON d.id = s.id
             WHERE d.definition->'choices'->>'mode' = 'native')
         SELECT t.id, t.sort_title, t.tmdb_id, t.title, t.year, t.poster_url, t.rating, t.imdb_rating,
                t.certification, t.runtime_minutes, t.genres, t.studio, t.network, t.collection,
                t.collection_tmdb_id, t.status, t.in_cinemas, t.digital_release, t.next_airing,
                CASE WHEN e.monitored IS NOT NULL THEN e.monitored
                     WHEN nm.monitored IS NOT NULL THEN nm.monitored
                     WHEN srv.native_defined THEN false
                     WHEN cardinality(srv.native_libraries) > 0 THEN NULL
                     ELSE false END AS monitored,
                NOT (COALESCE(cardinality(srv.native_libraries), 0) > 0 AND e.monitored IS NULL)
                    AS files_known,
                e.profile, nm.profile AS own_profile,
                COALESCE(srv.native_libraries, '{}') AS native_libraries,
                COALESCE(srv.library, e.section, e.library, nm.library) AS library,
                e.added AS engine_added, srv.added AS server_added,
                COALESCE(srv.plays, 0)::bigint AS plays, srv.critics,
                (SELECT count(*) FROM seasons se
                 WHERE se.title_id = t.id AND se.season_number > 0)::int AS seasons,
                COALESCE(e.episodes, own.episodes) AS episodes, COALESCE(e.have, own.have) AS have,
                (f.copies + f.untracked)::bigint AS files,
                (f.copy_size + f.untracked_size)::bigint AS size_bytes,
                COALESCE((SELECT array_agg(x.label ORDER BY x.rank, x.key) FROM title_editions x
                          WHERE x.title_id = t.id), '{}') AS editions,
                lead.held, lead.probe_codec, lead.probe_hdr, lead.probe_audio, lead.probe_channels,
                lead.score, lead.lane, lead.copy_added, med.media
         FROM titles t
         LEFT JOIN LATERAL (
             SELECT bool_or(te.monitored) AS monitored,
                    (array_agg(te.profile ORDER BY te.engine))[1] AS profile,
                    (array_agg(l.name ORDER BY te.engine))[1] AS library,
                    (array_agg(s.name ORDER BY te.engine) FILTER (WHERE s.name IS NOT NULL))[1]
                        AS section,
                    min(te.added_at) AS added,
                    max(te.episode_count) AS episodes,
                    max(te.file_count) AS have
             FROM title_engines te
             LEFT JOIN libraries l ON l.id = te.library_id
             LEFT JOIN LATERAL (
                 SELECT sl.name FROM workspace_library_sources sl
                 WHERE sl.managed_by = te.engine AND sl.section_key IS NOT NULL
                 ORDER BY sl.section_key, sl.id LIMIT 1
             ) s ON true
             WHERE te.title_id = t.id
         ) e ON true
         LEFT JOIN LATERAL (
             SELECT sum(ts.plays)::bigint AS plays, min(ts.added_at) AS added,
                    array_agg(DISTINCT ts.library_id ORDER BY ts.library_id)
                        FILTER (WHERE ts.native_holding AND ts.library_id IS NOT NULL) AS native_libraries,
                    (array_agg(sl.name ORDER BY ts.server = 'singularr' DESC, ts.plays DESC,
                               ts.rating_key)
                         FILTER (WHERE sl.name IS NOT NULL))[1] AS library,
                    max(CASE WHEN ts.server_kind = 'plex' AND ts.critic_image IN ('rottentomatoes://image.rating.ripe','rottentomatoes://image.rating.rotten','rottentomatoes://image.rating.certified') AND ts.critic_rating BETWEEN 0 AND 10
                             THEN round(ts.critic_rating * 10)::int END) AS critics,
                    bool_or(EXISTS (SELECT 1 FROM native_sections ns
                                    WHERE ns.source = ts.server AND ns.library = ts.library_id
                                      AND ns.kind = t.kind)) AS native_defined
             FROM title_server ts LEFT JOIN workspace_library_sources sl ON sl.id = ts.library_id
             WHERE ts.title_id = t.id
         ) srv ON true
         LEFT JOIN LATERAL (
             SELECT bool_or(m.monitored) AS monitored,
                    (array_agg(d.definition->'choices'->>'displayName'
                               ORDER BY m.monitored DESC, d.id))[1] AS library,
                    (array_agg(COALESCE(p.profile, d.definition->'choices'->>'profile')
                               ORDER BY m.monitored DESC, d.id))[1] AS profile
             FROM native_monitoring m
             JOIN defined_libraries d ON d.id = m.library_id AND NOT d.archived
                  AND d.definition->>'kind' = m.kind
                  AND d.definition->'choices'->>'mode' = 'native'
             LEFT JOIN native_title_profiles p ON p.library_id = m.library_id
                  AND p.kind = m.kind AND p.tmdb_id = m.tmdb_id
             WHERE m.kind = t.kind AND m.tmdb_id = t.tmdb_id
         ) nm ON true
         LEFT JOIN LATERAL (
             SELECT o.episodes, o.have FROM own_episodes o
             WHERE t.kind = 'show' AND o.title_id = t.id
         ) own ON true
         LEFT JOIN LATERAL (
             SELECT (SELECT count(*) FROM counted_copies c WHERE c.title_id = t.id) AS copies,
                    (SELECT COALESCE(sum(c.size_bytes), 0) FROM counted_copies c
                     WHERE c.title_id = t.id) AS copy_size,
                    (SELECT count(*) FROM untracked_files u WHERE u.title_id = t.id) AS untracked,
                    (SELECT COALESCE(sum(u.size_bytes), 0) FROM untracked_files u
                     WHERE u.title_id = t.id) AS untracked_size
         ) f ON true
         LEFT JOIN LATERAL (
             SELECT c.held - 'notes' - 'raw' AS held,
                    c.media_info ->> 'videoCodec' AS probe_codec,
                    c.media_info ->> 'videoDynamicRangeType' AS probe_hdr,
                    c.media_info ->> 'audioCodec' AS probe_audio,
                    c.media_info ->> 'audioChannels' AS probe_channels,
                    c.mq_score AS score, c.lane, c.date_added AS copy_added
             FROM copies c JOIN counted_copies k ON k.id = c.id
             WHERE c.title_id = t.id AND t.kind = 'movie'
             ORDER BY c.mq_score DESC NULLS LAST, c.date_added DESC NULLS LAST, c.id
             LIMIT 1
         ) lead ON true
         LEFT JOIN LATERAL (
             SELECT jsonb_agg(jsonb_build_object('info', p.info, 'files', p.files)
                              ORDER BY p.files DESC, p.first) AS media
             FROM (
                 SELECT jsonb_build_object(
                            'videoCodec', r.media_info -> 'videoCodec',
                            'videoBitDepth', r.media_info -> 'videoBitDepth',
                            'videoDynamicRange', r.media_info -> 'videoDynamicRange',
                            'videoDynamicRangeType', r.media_info -> 'videoDynamicRangeType',
                            'audioCodec', r.media_info -> 'audioCodec',
                            'audioChannels', r.media_info -> 'audioChannels') AS info,
                        count(*) AS files, min(r.rank) AS first
                 FROM (SELECT c.media_info,
                              row_number() OVER (ORDER BY c.mq_score DESC NULLS LAST,
                                                 c.date_added DESC NULLS LAST, c.id) AS rank
                       FROM copies c JOIN counted_copies k ON k.id = c.id
                       WHERE c.title_id = t.id) r
                 WHERE r.media_info IS NOT NULL
                 GROUP BY 1
             ) p
         ) med ON true
         WHERE t.kind = $1";
    let filter = if ids.is_some() {
        " AND t.id = ANY($2::bigint[])"
    } else {
        ""
    };
    let query = format!("{SELECT}{filter} ORDER BY t.sort_title, t.id");
    let mut query = sqlx::query_as::<_, LibraryRow>(sqlx::AssertSqlSafe(query)).bind(kind);
    if let Some(ids) = ids {
        query = query.bind(ids);
    }
    query.fetch_all(pool).await
}

/// One engine's word on a title, as a card needs it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct CardLink {
    pub engine: String,
    pub engine_title_id: i64,
    pub profile: Option<String>,
    pub lane: Option<String>,
    pub monitored: bool,
}

/// A title as a card shows it, with what decides its library state.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct CardRow {
    pub native_holding: bool,
    pub id: i64,
    pub kind: String,
    pub tmdb_id: Option<i64>,
    pub title: String,
    pub year: Option<i32>,
    pub poster_url: Option<String>,
    pub rating: Option<f64>,
    pub status: Option<String>,
    pub copies: i64,
    pub episodes: Option<i32>,
    pub have: Option<i32>,
    #[sqlx(json)]
    pub links: Vec<CardLink>,
}

pub(super) const CARD_SELECT: &str = "SELECT t.id, t.kind, t.tmdb_id, t.title, t.year, t.poster_url, t.rating,
        t.status,
        EXISTS (SELECT 1 FROM title_server ts WHERE ts.title_id = t.id AND ts.native_holding) AS native_holding,
        (SELECT count(*) FROM counted_copies c WHERE c.title_id = t.id) AS copies,
        COALESCE((SELECT max(te.episode_count) FROM title_engines te WHERE te.title_id = t.id),
                 (SELECT o.episodes FROM own_episodes o
                  WHERE t.kind = 'show' AND o.title_id = t.id)) AS episodes,
        COALESCE((SELECT max(te.file_count) FROM title_engines te WHERE te.title_id = t.id),
                 (SELECT o.have FROM own_episodes o
                  WHERE t.kind = 'show' AND o.title_id = t.id)) AS have,
        COALESCE((SELECT jsonb_agg(jsonb_build_object(
                      'engine', te.engine, 'engine_title_id', te.engine_title_id,
                      'profile', te.profile, 'lane', te.lane, 'monitored', te.monitored)
                      ORDER BY te.engine)
                  FROM title_engines te WHERE te.title_id = t.id), '[]'::jsonb) AS links
     FROM titles t";

/// The cards of these titles.
pub async fn title_cards(pool: &PgPool, ids: &[i64]) -> Result<Vec<CardRow>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as::<_, CardRow>(sqlx::AssertSqlSafe(format!(
        "{CARD_SELECT} WHERE t.id = ANY($1)"
    )))
    .bind(ids.to_vec())
    .fetch_all(pool)
    .await
}

/// The cards of the titles an engine knows by these ids of its own.
pub async fn engine_title_cards(
    pool: &PgPool,
    engine: &str,
    engine_ids: &[i64],
) -> Result<Vec<CardRow>, sqlx::Error> {
    if engine_ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as::<_, CardRow>(sqlx::AssertSqlSafe(format!(
        "{CARD_SELECT} WHERE t.id IN (SELECT te.title_id FROM title_engines te
                                      WHERE te.engine = $1 AND te.engine_title_id = ANY($2))"
    )))
    .bind(engine)
    .bind(engine_ids.to_vec())
    .fetch_all(pool)
    .await
}

/// The movies whose newest file came in last: title id and when.
pub async fn recent_movies(
    pool: &PgPool,
    limit: i64,
) -> Result<Vec<(i64, DateTime<Utc>)>, sqlx::Error> {
    sqlx::query_as::<_, (i64, DateTime<Utc>)>(
        "SELECT c.title_id, max(c.date_added) AS added
         FROM counted_copies c JOIN titles t ON t.id = c.title_id AND t.kind = 'movie'
         WHERE c.date_added IS NOT NULL
         GROUP BY c.title_id ORDER BY added DESC, c.title_id DESC LIMIT $1",
    )
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// An episode file that came in, with the episode's name when the catalog knows it.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct RecentEpisode {
    pub title_id: i64,
    pub season_number: i32,
    pub episode_number: i32,
    pub name: Option<String>,
    pub added: DateTime<Utc>,
}

/// The episode files that came in last, newest first; a file of several episodes stands for
/// its first.
pub async fn recent_episodes(pool: &PgPool, limit: i64) -> Result<Vec<RecentEpisode>, sqlx::Error> {
    sqlx::query_as::<_, RecentEpisode>(
        "SELECT c.title_id, c.season_number, c.episode_numbers[1] AS episode_number, e.name,
                c.date_added AS added
         FROM copies c JOIN counted_copies k ON k.id = c.id
         JOIN titles t ON t.id = c.title_id AND t.kind = 'show'
         LEFT JOIN episodes e ON e.title_id = c.title_id AND e.season_number = c.season_number
                             AND e.episode_number = c.episode_numbers[1]
         WHERE c.date_added IS NOT NULL AND c.season_number IS NOT NULL
           AND cardinality(c.episode_numbers) > 0
         ORDER BY c.date_added DESC, c.id DESC LIMIT $1",
    )
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// The name of one episode of one title, read from its library file name.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct TitleEpisodeName {
    pub title_id: i64,
    pub season_number: i32,
    pub episode_number: i32,
    pub name: Option<String>,
}

/// The names of these episodes, given as (title id, season, episode).
pub async fn episode_names_of(
    pool: &PgPool,
    keys: &[(i64, i32, i32)],
) -> Result<Vec<TitleEpisodeName>, sqlx::Error> {
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    let titles: Vec<i64> = keys.iter().map(|k| k.0).collect();
    let seasons: Vec<i32> = keys.iter().map(|k| k.1).collect();
    let numbers: Vec<i32> = keys.iter().map(|k| k.2).collect();
    sqlx::query_as::<_, TitleEpisodeName>(
        "SELECT e.title_id, e.season_number, e.episode_number, e.name
         FROM episodes e
         JOIN unnest($1::bigint[], $2::int[], $3::int[]) AS k(title_id, season, number)
           ON e.title_id = k.title_id AND e.season_number = k.season
          AND e.episode_number = k.number",
    )
    .bind(titles)
    .bind(seasons)
    .bind(numbers)
    .fetch_all(pool)
    .await
}

/// The catalog titles of these items of the media servers, each item as (server, key): two
/// servers may use one key for two items. Answers (server, key, title). No lookup goes by the
/// key alone.
pub async fn server_items_titles(
    pool: &PgPool,
    items: &[(String, String)],
) -> Result<Vec<(String, String, i64)>, sqlx::Error> {
    if items.is_empty() {
        return Ok(Vec::new());
    }
    let servers: Vec<String> = items.iter().map(|(s, _)| s.clone()).collect();
    let keys: Vec<String> = items.iter().map(|(_, k)| k.clone()).collect();
    sqlx::query_as::<_, (String, String, i64)>(
        "SELECT ts.server, ts.rating_key, ts.title_id
         FROM title_server ts
         JOIN unnest($1::text[], $2::text[]) AS i(server, key)
           ON ts.server = i.server AND ts.rating_key = i.key",
    )
    .bind(servers)
    .bind(keys)
    .fetch_all(pool)
    .await
}

/// What a server says about a catalog title: Plex first, then the most played item.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct TitleServerRow {
    pub server: String,
    pub rating_key: String,
    pub library_id: Option<String>,
    pub critic_rating: Option<f64>,
    pub critic_image: Option<String>,
    pub audience_rating: Option<f64>,
    pub audience_image: Option<String>,
    pub plays: i64,
    pub last_played: Option<DateTime<Utc>>,
    pub edition: Option<String>,
}

/// The server's machine identifier on the libraries of its sections, so an item's address in
/// the server's web app can be built.
pub async fn write_server_machine(
    conn: &mut PgConnection,
    server: &str,
    machine_id: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE libraries SET machine_id = $2
         WHERE integration = $1 AND section_key IS NOT NULL
           AND machine_id IS DISTINCT FROM $2",
    )
    .bind(server)
    .bind(machine_id)
    .execute(conn)
    .await
    .map(|_| ())
}

/// A library by id with what a title record names of it: the name, the kind, the server
/// section and its server's machine identifier, the folders, and who manages it.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct LibraryName {
    pub id: String,
    pub name: String,
    pub kind: Option<String>,
    pub integration: Option<String>,
    pub section_key: Option<String>,
    pub managed_by: Option<String>,
    pub machine_id: Option<String>,
    pub locations: Vec<String>,
}

/// Every library, without counting what it holds.
pub async fn library_names(pool: &PgPool) -> Result<Vec<LibraryName>, sqlx::Error> {
    sqlx::query_as::<_, LibraryName>(
        "SELECT id, name, kind, integration, section_key, managed_by, machine_id, locations
         FROM libraries ORDER BY (section_key IS NULL), name, id",
    )
    .fetch_all(pool)
    .await
}

/// The episodes of a show with a file, as (season, episode), in order.
pub async fn held_episodes(pool: &PgPool, title_id: i64) -> Result<Vec<(i32, i32)>, sqlx::Error> {
    sqlx::query_as::<_, (i32, i32)>(
        "SELECT DISTINCT c.season_number, e.n
         FROM copies c, unnest(c.episode_numbers) AS e(n)
         WHERE c.title_id = $1 AND c.season_number IS NOT NULL
         ORDER BY 1, 2",
    )
    .bind(title_id)
    .fetch_all(pool)
    .await
}

/// A movie of the library that belongs to a collection TMDB knows.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct CollectionMember {
    pub collection_tmdb_id: i64,
    pub collection: Option<String>,
    pub tmdb_id: i64,
    pub title: String,
    pub year: Option<i32>,
    pub poster_url: Option<String>,
    pub rating: Option<f64>,
}

/// A title as the search index takes it.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct SearchTitle {
    pub kind: String,
    pub tmdb_id: i64,
    pub title: String,
    pub original_title: Option<String>,
    pub year: Option<i32>,
    pub collection: Option<String>,
    pub collection_tmdb_id: Option<i64>,
    pub studio: Option<String>,
    pub network: Option<String>,
    pub poster_url: Option<String>,
    pub rating: Option<f64>,
}

/// Every title with a TMDB id (the interface names titles by it), for the search index.
pub async fn search_titles(pool: &PgPool) -> Result<Vec<SearchTitle>, sqlx::Error> {
    sqlx::query_as::<_, SearchTitle>(
        "SELECT kind, tmdb_id, title, original_title, year, collection, collection_tmdb_id,
                studio, network, poster_url, rating
         FROM titles WHERE tmdb_id IS NOT NULL ORDER BY kind, sort_title, id",
    )
    .fetch_all(pool)
    .await
}

/// The studios of the library's movies (`studio`) or the networks of its shows (`network`),
/// with how many titles name each, the most first, at most 40.
pub async fn name_counts(pool: &PgPool, field: &str) -> Result<Vec<(String, i64)>, sqlx::Error> {
    let query = if field == "network" {
        sqlx::query_as::<_, (String, i64)>(
            "SELECT network, count(*)::bigint FROM titles
             WHERE kind = 'show' AND network IS NOT NULL AND network <> ''
             GROUP BY network ORDER BY 2 DESC, 1 LIMIT 40",
        )
    } else {
        sqlx::query_as::<_, (String, i64)>(
            "SELECT studio, count(*)::bigint FROM titles
             WHERE kind = 'movie' AND studio IS NOT NULL AND studio <> ''
             GROUP BY studio ORDER BY 2 DESC, 1 LIMIT 40",
        )
    };
    query.fetch_all(pool).await
}

/// Titles of these studios (`studio`) or networks (`network`) by their TMDB number, to learn the
/// studio or network from: one of each name first, then a second and a third of each.
pub async fn titles_of_names(
    pool: &PgPool,
    field: &str,
    names: &[String],
) -> Result<Vec<i64>, sqlx::Error> {
    let query = if field == "network" {
        sqlx::query_scalar::<_, i64>(
            "SELECT tmdb_id FROM (
                 SELECT t.tmdb_id, n.at,
                        row_number() OVER (PARTITION BY n.at ORDER BY min(t.id)) AS turn
                 FROM unnest($1::text[]) WITH ORDINALITY AS n(name, at)
                 JOIN titles t ON t.kind = 'show' AND t.network = n.name
                 WHERE t.tmdb_id BETWEEN 1 AND $2
                 GROUP BY n.at, t.tmdb_id
             ) of_name WHERE turn <= 3 ORDER BY turn, at",
        )
    } else {
        sqlx::query_scalar::<_, i64>(
            "SELECT tmdb_id FROM (
                 SELECT t.tmdb_id, n.at,
                        row_number() OVER (PARTITION BY n.at ORDER BY min(t.id)) AS turn
                 FROM unnest($1::text[]) WITH ORDINALITY AS n(name, at)
                 JOIN titles t ON t.kind = 'movie' AND t.studio = n.name
                 WHERE t.tmdb_id BETWEEN 1 AND $2
                 GROUP BY n.at, t.tmdb_id
             ) of_name WHERE turn <= 3 ORDER BY turn, at",
        )
    };
    query
        .bind(names.to_vec())
        .bind(singularr_sdk::numbers::TMDB_LAST)
        .fetch_all(pool)
        .await
}

// Shared by the advertised poster URL and its retrieval. $1 lists this process's Plex connectors.
macro_rules! plex_poster_query {
    ($prefix:literal, $suffix:literal) => {
        concat!(
            $prefix,
            "ts.native_holding AND ts.server_kind='plex' AND ts.server=ANY($1)
            AND ts.rating_key ~ '^[0-9]{1,10}$'",
            $suffix
        )
    };
}

pub async fn available_plex_posters(
    pool: &PgPool,
    ids: &[i64],
    servers: &[String],
) -> Result<Vec<i64>, sqlx::Error> {
    sqlx::query_scalar(plex_poster_query!("SELECT t.id FROM titles t WHERE t.id=ANY($2)
        AND NOT EXISTS (SELECT FROM titles other WHERE other.kind=t.kind AND other.tmdb_id=t.tmdb_id AND other.id<>t.id)
        AND EXISTS (SELECT FROM title_server ts WHERE ts.title_id=t.id AND ", ")"))
        .bind(servers).bind(ids).fetch_all(pool).await
}

/// Current Plex observations of one unambiguous, typed owner catalog identity. A second
/// configured server gets a turn before a second edition from the first server.
pub async fn native_poster_sources(
    pool: &PgPool,
    kind: TitleKind,
    tmdb: i64,
    servers: &[String],
) -> Result<Vec<(String, String)>, sqlx::Error> {
    sqlx::query_as(plex_poster_query!("WITH title AS (SELECT min(id) AS id FROM titles WHERE kind=$2 AND tmdb_id=$3 HAVING count(*)=1)
        SELECT ts.server,ts.rating_key FROM title JOIN title_server ts ON ts.title_id=title.id WHERE ", "
        ORDER BY row_number() OVER (PARTITION BY ts.server ORDER BY ts.rating_key),ts.server LIMIT 8"))
        .bind(servers).bind(kind.as_str()).bind(tmdb).fetch_all(pool).await
}

/// Every movie of the library that belongs to a collection, by collection, then year.
pub async fn collection_members(pool: &PgPool) -> Result<Vec<CollectionMember>, sqlx::Error> {
    sqlx::query_as::<_, CollectionMember>(
        "SELECT collection_tmdb_id, collection, tmdb_id, title, year, poster_url, rating
         FROM titles
         WHERE kind = 'movie' AND collection_tmdb_id IS NOT NULL AND tmdb_id IS NOT NULL
         ORDER BY collection_tmdb_id, year NULLS LAST, sort_title",
    )
    .fetch_all(pool)
    .await
}

/// What each media server knows of a title: Plex's items first, then the most played.
pub async fn title_server(
    pool: &PgPool,
    title_id: i64,
) -> Result<Vec<TitleServerRow>, sqlx::Error> {
    sqlx::query_as::<_, TitleServerRow>(
        "SELECT server, rating_key, library_id, critic_rating, critic_image, audience_rating,
                audience_image, plays, last_played, edition
         FROM title_server WHERE title_id = $1 AND server <> 'singularr'
         ORDER BY server_kind IS DISTINCT FROM 'plex', plays DESC, rating_key",
    )
    .bind(title_id)
    .fetch_all(pool)
    .await
}

/// One file of a title as it lies on disk: a copy an engine tracks, or a file in the title's
/// folder that no engine tracks.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct TitleFile {
    /// The copy, when an engine tracks the file.
    pub copy_id: Option<i64>,
    /// The title's folder as the engine that tracks the file names it.
    pub folder: Option<String>,
    /// A tracked file: its path below the folder. A file no engine tracks: its whole path.
    pub path: String,
    pub size_bytes: i64,
    /// What the folder scan read of a file no engine tracks: `2160p`, `1080p`.
    pub resolution: Option<String>,
    /// The tags the title carries in the manager whose file this is.
    pub tags: Vec<String>,
}

impl TitleFile {
    /// The whole path of the file. `None` for a tracked file whose engine names no folder.
    pub fn full_path(&self) -> Option<String> {
        if self.copy_id.is_none() {
            return Some(self.path.clone());
        }
        let folder = self.folder.as_deref()?.trim().trim_end_matches(['/', '\\']);
        if folder.is_empty() {
            return None;
        }
        // The folder's own separator: a manager on Windows names it with backslashes.
        let between = if folder.contains('\\') && !folder.contains('/') {
            '\\'
        } else {
            '/'
        };
        Some(format!("{folder}{between}{}", self.path))
    }
}

/// The files of a title whose own name (the last part of the path) is `name`: the copies its
/// engines track first, then the files in its folders no engine tracks.
pub async fn title_files_named(
    pool: &PgPool,
    title_id: i64,
    name: &str,
) -> Result<Vec<TitleFile>, sqlx::Error> {
    sqlx::query_as::<_, TitleFile>(sqlx::AssertSqlSafe(format!(
        r"SELECT copy_id, folder, path, size_bytes, resolution, tags
          FROM (
              SELECT c.id AS copy_id, COALESCE(own.folder, te.path) AS folder,
                     COALESCE(own.name, c.relative_path) AS path, c.size_bytes,
                     NULL::text AS resolution, COALESCE(te.tags, title_tags_of(c.title_id)) AS tags,
                     0 AS untracked, c.id AS ord
              FROM copies c
              LEFT JOIN LATERAL ({own}) own ON true
              LEFT JOIN title_engines te
                     ON te.engine = c.engine AND te.engine_title_id = c.engine_title_id
                    AND te.title_id = c.title_id AND te.library_id = c.library_id
              WHERE c.title_id = $1
              UNION ALL
              SELECT NULL, NULL, u.path, u.size_bytes, u.resolution,
                     COALESCE((SELECT array_agg(DISTINCT tag)
                               FROM title_engines tu, unnest(tu.tags) AS tag
                               WHERE tu.title_id = u.title_id AND tu.engine = u.engine),
                              '{{}}'::text[]),
                     1, u.id
              FROM untracked_files u WHERE u.title_id = $1
          ) f
          WHERE regexp_replace(f.path, '^.*[/\\]', '') = $2
          ORDER BY untracked, ord",
        own = crate::catalog::defined::own_file(),
    )))
    .bind(title_id)
    .bind(name)
    .fetch_all(pool)
    .await
}

/// Every title's folder, as each engine that manages the title names it: (title id, folder).
/// A file outside the catalog's own records (a processing run's source or result) is linked to
/// its title through the folder it lies in.
pub async fn title_folders(pool: &PgPool) -> Result<Vec<(i64, String)>, sqlx::Error> {
    sqlx::query_as::<_, (i64, String)>(
        "SELECT title_id, path FROM title_engines
         WHERE path IS NOT NULL AND path <> '' ORDER BY title_id, engine",
    )
    .fetch_all(pool)
    .await
}

/// A title with the ids other things name it by.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct TitleIds {
    pub id: i64,
    /// `movie` or `show`.
    pub kind: String,
    pub tmdb_id: Option<i64>,
    pub tvdb_id: Option<i64>,
    pub imdb_id: Option<String>,
}

/// The titles that carry one of these TMDB, TVDB or IMDb ids (the last in lower case). A file
/// that lies in no title's folder (a title that moved since) is linked to its title through
/// the ids its path names.
pub async fn titles_with_ids(
    pool: &PgPool,
    tmdb_ids: &[i64],
    tvdb_ids: &[i64],
    imdb_ids: &[String],
) -> Result<Vec<TitleIds>, sqlx::Error> {
    if tmdb_ids.is_empty() && tvdb_ids.is_empty() && imdb_ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as::<_, TitleIds>(
        "SELECT id, kind, tmdb_id, tvdb_id, imdb_id FROM titles
         WHERE tmdb_id = ANY($1) OR tvdb_id = ANY($2) OR imdb_id = ANY($3)
         ORDER BY id",
    )
    .bind(tmdb_ids.to_vec())
    .bind(tvdb_ids.to_vec())
    .bind(imdb_ids.to_vec())
    .fetch_all(pool)
    .await
}

/// How many files of the library carry one release group, collective and service, as each
/// file was scored.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct ReleaseTags {
    pub release_group: Option<String>,
    pub collective: Option<String>,
    pub service: Option<String>,
    pub files: i64,
}

/// The release groups, collectives and services of the library's files, with their counts.
pub async fn release_tags(pool: &PgPool) -> Result<Vec<ReleaseTags>, sqlx::Error> {
    sqlx::query_as::<_, ReleaseTags>(
        "SELECT held->>'group' AS release_group, held->>'collective' AS collective,
                held->>'service' AS service, count(*)::bigint AS files
         FROM copies JOIN counted_copies USING (id)
         GROUP BY 1, 2, 3
         ORDER BY 4 DESC",
    )
    .fetch_all(pool)
    .await
}

/// A file of the library as it was scored: the release, what is known beyond the name, and
/// its title.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct HeldFile {
    pub copy_id: i64,
    pub title_id: i64,
    pub title: String,
    pub year: Option<i32>,
    pub kind: String,
    pub tmdb_id: Option<i64>,
    pub tvdb_id: Option<i64>,
    pub imdb_id: Option<String>,
    pub season_number: Option<i32>,
    pub episode_numbers: Vec<i32>,
    pub relative_path: String,
    /// The title's folder, as its manager names it.
    pub folder: Option<String>,
    /// The episode's name, for an episode file.
    pub episode_title: Option<String>,
    pub size_bytes: i64,
    pub edition_label: String,
    pub edition_marked: bool,
    pub held: serde_json::Value,
    pub indexer_flags: Option<Vec<String>>,
    pub media_info: Option<serde_json::Value>,
    pub languages: Vec<String>,
    pub original_language: Option<String>,
    pub tags: Vec<String>,
    /// What the file's manager reports, which it names the file from: the quality and its
    /// revision, the release group, Radarr's edition and the custom formats.
    pub arr_quality: Option<String>,
    pub arr_proper: bool,
    pub arr_repack: bool,
    pub arr_group: Option<String>,
    pub arr_edition: Option<String>,
    pub arr_custom_formats: Vec<String>,
}

/// The files of one title, episodes in order, at most `limit`.
pub async fn held_files_of_title(
    pool: &PgPool,
    title_id: i64,
    limit: i64,
) -> Result<Vec<HeldFile>, sqlx::Error> {
    Ok(title_file_inventory(pool, title_id, limit)
        .await?
        .into_iter()
        .map(|row| row.file)
        .collect())
}

/// A copy with the local facts needed to compare names inside one folder.
/// Server files are held in the section of the Native library. Other copies
/// are matched to their own manager's title, never by the filename alone.
#[derive(Debug, sqlx::FromRow)]
pub struct RenameFile {
    #[sqlx(flatten)]
    pub file: HeldFile,
    pub library_id: String,
    pub engine: String,
    pub managed: bool,
    pub native: bool,
}

/// A cataloged video in a movie folder that no manager tracks. Its name
/// still occupies a slot even though we have no owner to rename it.
#[derive(Debug, sqlx::FromRow)]
pub struct ScannedFile {
    pub id: i64,
    pub library_id: String,
    pub engine: String,
    pub path: String,
    pub edition: Option<String>,
}

pub async fn scanned_files_of_title(
    pool: &PgPool,
    title_id: i64,
    limit: i64,
) -> Result<Vec<ScannedFile>, sqlx::Error> {
    sqlx::query_as::<_, ScannedFile>(
        "SELECT id, library_id, engine, path,
                CASE WHEN edition_marked THEN edition_label END AS edition
         FROM untracked_files WHERE title_id = $1 ORDER BY id LIMIT $2",
    )
    .bind(title_id)
    .bind(limit)
    .fetch_all(pool)
    .await
}

pub async fn title_file_inventory(
    pool: &PgPool,
    title_id: i64,
    limit: i64,
) -> Result<Vec<RenameFile>, sqlx::Error> {
    scoped_files(pool, title_id, limit, None).await
}

/// Read enough copies to prove whether one episode has a unique holding.
/// The displayed page can end anywhere in the episode list.
pub async fn preview_episode_files(
    pool: &PgPool,
    title_id: i64,
    season: i32,
    episode: i32,
) -> Result<Vec<HeldFile>, sqlx::Error> {
    Ok(scoped_files(pool, title_id, 2, Some((season, episode)))
        .await?
        .into_iter()
        .map(|row| row.file)
        .collect())
}

async fn scoped_files(
    pool: &PgPool,
    title_id: i64,
    limit: i64,
    episode: Option<(i32, i32)>,
) -> Result<Vec<RenameFile>, sqlx::Error> {
    sqlx::query_as::<_, RenameFile>(
        "SELECT c.library_id, c.engine, te.title_id IS NOT NULL AS managed,
                (l.integration IS NOT DISTINCT FROM c.engine AND l.section_key IS NOT NULL) AS native,
                c.id AS copy_id, c.title_id, t.title, t.year, t.kind, t.tmdb_id, t.tvdb_id,
                t.imdb_id, c.season_number, c.episode_numbers, c.relative_path,
                te.path AS folder, e.name AS episode_title, c.size_bytes,
                c.edition_label, c.edition_marked, c.held, c.indexer_flags, c.media_info, c.languages,
                t.original_language, COALESCE(te.tags, title_tags_of(c.title_id)) AS tags, c.arr_quality,
                c.arr_proper, c.arr_repack, c.arr_group, c.arr_edition, c.arr_custom_formats
         FROM copies c
         JOIN titles t ON t.id = c.title_id
         LEFT JOIN libraries l ON l.id = c.library_id
         LEFT JOIN title_engines te
                ON te.engine = c.engine AND te.engine_title_id = c.engine_title_id
               AND te.title_id = c.title_id
         LEFT JOIN episodes e
                ON e.title_id = c.title_id AND e.season_number = c.season_number
               AND e.episode_number = c.episode_numbers[1]
         WHERE c.title_id = $1
           AND ($3::integer IS NULL OR (c.season_number = $3 AND $4::integer = ANY(c.episode_numbers)))
         ORDER BY c.season_number NULLS FIRST, c.episode_numbers, c.id
         LIMIT $2",
    )
    .bind(title_id)
    .bind(limit)
    .bind(episode.map(|e|e.0))
    .bind(episode.map(|e|e.1))
    .fetch_all(pool)
    .await
}

/// Files of one kind of title (`movie` or `show`), those of `lane` first, newest first, at
/// most `limit`.
pub async fn held_files_sample(
    pool: &PgPool,
    kind: &str,
    lane: &str,
    limit: i64,
) -> Result<Vec<HeldFile>, sqlx::Error> {
    sqlx::query_as::<_, HeldFile>(
        "SELECT c.id AS copy_id, c.title_id, t.title, t.year, t.kind, t.tmdb_id, t.tvdb_id,
                t.imdb_id, c.season_number, c.episode_numbers, c.relative_path,
                te.path AS folder, e.name AS episode_title, c.size_bytes,
                c.edition_label, c.edition_marked, c.held, c.indexer_flags, c.media_info, c.languages,
                t.original_language, COALESCE(te.tags, title_tags_of(c.title_id)) AS tags, c.arr_quality,
                c.arr_proper, c.arr_repack, c.arr_group, c.arr_edition, c.arr_custom_formats
         FROM copies c
         JOIN titles t ON t.id = c.title_id
         LEFT JOIN title_engines te
                ON te.engine = c.engine AND te.engine_title_id = c.engine_title_id
         LEFT JOIN episodes e
                ON e.title_id = c.title_id AND e.season_number = c.season_number
               AND e.episode_number = c.episode_numbers[1]
         WHERE t.kind = $1 AND c.id IN (SELECT id FROM counted_copies)
         ORDER BY (c.lane = $2) DESC NULLS LAST, c.date_added DESC NULLS LAST, c.id DESC
         LIMIT $3",
    )
    .bind(kind)
    .bind(lane)
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// What one name of a naming convention stands for: a file, a title's folder or a season's
/// folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameScope {
    File,
    Title,
    Season,
}

/// The files that stand for the names of one scope, for a kind of title (`$1`, `movie` or
/// `show`): every file; a title's first file whose folder its manager names; a season's first file
/// that lies in a folder. `filter` narrows further (to titles). Each row is the file's id and what
/// the library's order sorts by.
pub(super) fn named_files_of(scope: NameScope, filter: &str) -> String {
    match scope {
        NameScope::File => format!(
            "SELECT c.id, t.sort_title, c.season_number, c.episode_numbers
             FROM copies c JOIN counted_copies k ON k.id = c.id JOIN titles t ON t.id = c.title_id
             WHERE t.kind = $1{filter}"
        ),
        NameScope::Title => format!(
            "SELECT DISTINCT ON (c.title_id) c.id, t.sort_title, c.season_number, c.episode_numbers
             FROM copies c JOIN titles t ON t.id = c.title_id
             JOIN title_engines te ON te.engine = c.engine AND te.engine_title_id = c.engine_title_id
             WHERE t.kind = $1 AND te.path IS NOT NULL{filter}
             ORDER BY c.title_id, c.season_number NULLS FIRST, c.episode_numbers, c.id"
        ),
        NameScope::Season => format!(
            "SELECT DISTINCT ON (c.title_id, c.season_number) c.id, t.sort_title, c.season_number,
                    c.episode_numbers
             FROM copies c JOIN counted_copies k ON k.id = c.id JOIN titles t ON t.id = c.title_id
             WHERE t.kind = $1
               AND (strpos(c.relative_path, '/') > 0 OR strpos(c.relative_path, chr(92)) > 0){filter}
             ORDER BY c.title_id, c.season_number, c.episode_numbers, c.id"
        ),
    }
}

/// How many names of one scope the library holds for a kind of title: what a naming convention
/// would name.
pub async fn names_of_kind(
    pool: &PgPool,
    kind: &str,
    scope: NameScope,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(format!(
        "SELECT count(*)::bigint FROM ({}) named",
        named_files_of(scope, "")
    )))
    .bind(kind)
    .fetch_one(pool)
    .await
}

/// Which of a scope's names to read, for a naming convention to be checked against.
#[derive(Debug, Clone, Default)]
pub struct NamePick {
    /// Titles by TMDB id and by id; both empty for the whole library.
    pub tmdb_ids: Vec<i64>,
    pub title_ids: Vec<i64>,
    /// Spread over the library (by an md5 of each file's id, the same every time) rather than
    /// the first in the library's order.
    pub spread: bool,
    /// A part of the whole library in the order of the files' ids: the names after this id.
    /// The next part starts after the last id read (keyset paging: no part reads the parts
    /// before it).
    pub after: Option<i64>,
    pub limit: i64,
}

/// The files that stand for some names of one scope, at most `pick.limit`, in the library's order
/// (by title, season, episode). Reads only those: a pass over part of a large library.
pub async fn named_files(
    pool: &PgPool,
    kind: &str,
    scope: NameScope,
    pick: &NamePick,
) -> Result<Vec<HeldFile>, sqlx::Error> {
    let narrowed = !(pick.tmdb_ids.is_empty() && pick.title_ids.is_empty());
    // The parameters: $1 the kind, then the titles when narrowed, then the cursor when walking,
    // the limit last.
    let (titles, cursor, limit) = match (narrowed, pick.after.is_some()) {
        (true, true) => (Some((2, 3)), Some(4), 5),
        (true, false) => (Some((2, 3)), None, 4),
        (false, true) => (None, Some(2), 3),
        (false, false) => (None, None, 2),
    };
    let filter = titles
        .map(|(tmdb, ids)| {
            format!(" AND (t.tmdb_id = ANY(${tmdb}::bigint[]) OR t.id = ANY(${ids}::bigint[]))")
        })
        .unwrap_or_default();
    let order = match (cursor, pick.spread) {
        (Some(after), _) => format!("WHERE id > ${after} ORDER BY id"),
        (None, true) => "ORDER BY md5(id::text), id".to_string(),
        (None, false) => {
            "ORDER BY sort_title, season_number NULLS FIRST, episode_numbers, id".to_string()
        }
    };
    let sql = format!(
        "WITH named AS ({named}),
         pick AS (SELECT id FROM named {order} LIMIT ${limit})
         SELECT c.id AS copy_id, c.title_id, t.title, t.year, t.kind, t.tmdb_id, t.tvdb_id,
                t.imdb_id, c.season_number, c.episode_numbers, c.relative_path,
                te.path AS folder, e.name AS episode_title, c.size_bytes,
                c.edition_label, c.edition_marked, c.held, c.indexer_flags, c.media_info, c.languages,
                t.original_language, COALESCE(te.tags, title_tags_of(c.title_id)) AS tags, c.arr_quality,
                c.arr_proper, c.arr_repack, c.arr_group, c.arr_edition, c.arr_custom_formats
         FROM pick
         JOIN copies c ON c.id = pick.id
         JOIN titles t ON t.id = c.title_id
         LEFT JOIN title_engines te
                ON te.engine = c.engine AND te.engine_title_id = c.engine_title_id
         LEFT JOIN episodes e
                ON e.title_id = c.title_id AND e.season_number = c.season_number
               AND e.episode_number = c.episode_numbers[1]
         ORDER BY t.sort_title, c.season_number NULLS FIRST, c.episode_numbers, c.id",
        named = named_files_of(scope, &filter)
    );
    let mut query = sqlx::query_as::<_, HeldFile>(sqlx::AssertSqlSafe(sql)).bind(kind);
    if narrowed {
        query = query.bind(&pick.tmdb_ids).bind(&pick.title_ids);
    }
    if let Some(after) = pick.after {
        query = query.bind(after);
    }
    query.bind(pick.limit.max(0)).fetch_all(pool).await
}
