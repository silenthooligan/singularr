//! Reads for the API: copies, the differences with the managers, counts and rule files.
use super::*;
use crate::catalog::defined::own_file;

/// The catalog identity to look up again after a trial. A replacement has a new
/// file id, but still belongs to this title, edition and set of episodes.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TrialSource {
    pub library: String,
    pub engine: String,
    pub engine_title: i64,
    pub edition: String,
    pub season: Option<i32>,
    pub episodes: Vec<i32>,
}

impl TrialSource {
    pub fn of(copy: &CopyRow, season: Option<i32>, episodes: &[i32]) -> Option<Self> {
        if copy.kind != "movie" && (season.is_none() || episodes.is_empty()) {
            return None;
        }
        Some(Self {
            library: copy.library_id.clone(),
            engine: copy.engine.clone(),
            engine_title: copy.engine_title_id,
            edition: copy.edition_key.clone(),
            season,
            episodes: episodes.to_vec(),
        })
    }

    /// Two matches are enough to know that a single comparison would be ambiguous.
    pub async fn current(&self, pool: &PgPool, title: i64) -> Result<Vec<CopyRow>, sqlx::Error> {
        let mut qb = QueryBuilder::<Postgres>::new(COPY_SELECT);
        // A missing season or episode list may never select an unknown episode file.
        let kind = match (self.season, self.episodes.is_empty()) {
            (None, true) => "movie",
            (Some(_), false) => "show",
            _ => return Ok(Vec::new()),
        };
        qb.push(" WHERE t.kind = ").push_bind(kind);
        qb.push(" AND c.title_id = ")
            .push_bind(title)
            .push(" AND c.library_id = ")
            .push_bind(&self.library)
            .push(" AND c.engine = ")
            .push_bind(&self.engine)
            .push(" AND c.engine_title_id = ")
            .push_bind(self.engine_title)
            .push(" AND c.edition_key = ")
            .push_bind(&self.edition)
            .push(" AND c.season_number IS NOT DISTINCT FROM ")
            .push_bind(self.season)
            .push(" AND c.episode_numbers = ")
            .push_bind(&self.episodes)
            .push(" LIMIT 2");
        qb.build_query_as::<CopyRow>().fetch_all(pool).await
    }
}

/// A stored copy with its title, as the database holds it.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct CopyRow {
    pub id: i64,
    pub title_id: i64,
    pub title: String,
    pub kind: String,
    pub tmdb_id: Option<i64>,
    pub year: Option<i32>,
    pub library_id: String,
    pub engine: String,
    pub engine_title_id: i64,
    pub engine_file_id: i64,
    pub lane: Option<String>,
    pub season_number: Option<i32>,
    pub episode_numbers: Vec<i32>,
    pub relative_path: String,
    pub scene_name: Option<String>,
    pub original_path: Option<String>,
    pub release_name: String,
    pub name_source: String,
    pub size_bytes: i64,
    pub date_added: Option<DateTime<Utc>>,
    pub arr_quality: Option<String>,
    pub arr_group: Option<String>,
    pub arr_edition: Option<String>,
    pub arr_custom_formats: Vec<String>,
    pub arr_score: Option<i32>,
    pub languages: Vec<String>,
    pub recorded_languages: Vec<String>,
    pub indexer_flags: Option<Vec<String>>,
    pub media_info: Option<serde_json::Value>,
    pub parsed: serde_json::Value,
    pub held: serde_json::Value,
    pub verdict: Option<serde_json::Value>,
    pub mq_quality: Option<String>,
    pub mq_group: Option<String>,
    pub mq_edition: Option<String>,
    pub mq_score: Option<i32>,
    pub diff_quality: bool,
    pub diff_group: bool,
    pub diff_edition: bool,
    pub diff_score: bool,
    pub protections: Vec<String>,
    pub arr_only_formats: Vec<String>,
    pub mq_only_traits: Vec<String>,
    pub arr_proper: bool,
    pub arr_repack: bool,
    /// The title's original language.
    pub original_language: Option<String>,
    pub assessed_with: String,
    pub edition_tag: Option<String>,
    pub first_seen_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub edition_key: String,
    pub edition_label: String,
    pub edition_marked: bool,
    pub edition_rank: i32,
}

impl CopyRow {
    /// The movie the copy is of, by its TMDB id.
    pub fn movie(&self) -> Option<i64> {
        self.tmdb_id.filter(|_| self.kind == "movie")
    }

    /// The stored parse. A row written by an older build whose JSON no longer reads is
    /// parsed again from its name, which always works.
    pub fn parsed(&self) -> ParsedRelease {
        serde_json::from_value(self.parsed.clone())
            .unwrap_or_else(|_| singularr_core::release::parse(&self.release_name))
    }

    /// The release as it was scored. A row whose JSON no longer reads falls back to the
    /// plain parse until the copy is assessed again.
    pub fn held(&self) -> ParsedRelease {
        serde_json::from_value(self.held.clone()).unwrap_or_else(|_| self.parsed())
    }

    pub fn verdict(&self) -> Option<VerdictView> {
        self.verdict
            .clone()
            .and_then(|v| serde_json::from_value(v).ok())
    }

    /// The file facts the copy was built from, to assess it again.
    pub fn file_facts(&self) -> FileFacts {
        FileFacts {
            engine_file_id: self.engine_file_id,
            season_number: self.season_number,
            episode_numbers: self.episode_numbers.clone(),
            episode_name: None,
            relative_path: self.relative_path.clone(),
            scene_name: self.scene_name.clone(),
            original_path: self.original_path.clone(),
            size_bytes: self.size_bytes,
            date_added: self.date_added,
            arr_quality: self.arr_quality.clone(),
            arr_group: self.arr_group.clone(),
            arr_edition: self.arr_edition.clone(),
            arr_proper: self.arr_proper,
            arr_repack: self.arr_repack,
            arr_custom_formats: self.arr_custom_formats.clone(),
            indexer_flags: self.indexer_flags.clone(),
            arr_score: self.arr_score,
            languages: self.languages.clone(),
            recorded_languages: self.recorded_languages.clone(),
            media_info: self.media_info.clone(),
        }
    }

    pub fn view(self) -> CopyView {
        let parsed = self.parsed();
        let held = self.held();
        let verdict = self.verdict();
        let differs = [
            (self.diff_quality, "quality"),
            (self.diff_group, "group"),
            (self.diff_edition, "edition"),
            (self.diff_score, "score"),
        ]
        .into_iter()
        .filter(|(on, _)| *on)
        .map(|(_, name)| name.to_string())
        .collect();
        CopyView {
            id: self.id,
            assessed_with: self.assessed_with,
            title_id: self.title_id,
            title: self.title,
            kind: self.kind,
            year: self.year,
            library: self.library_id,
            engine: self.engine,
            lane: self.lane,
            season_number: self.season_number,
            episode_numbers: self.episode_numbers,
            relative_path: self.relative_path,
            scene_name: self.scene_name,
            original_path: self.original_path,
            release_name: self.release_name,
            name_source: self.name_source,
            size_bytes: self.size_bytes,
            date_added: self.date_added,
            languages: self.languages,
            media_info: self.media_info,
            arr: ArrReading {
                quality: self.arr_quality,
                group: self.arr_group,
                edition: self.arr_edition,
                custom_formats: self.arr_custom_formats,
                score: self.arr_score,
            },
            singularr: SingularrReading {
                quality: self.mq_quality,
                group: self.mq_group,
                edition: self.mq_edition,
                score: self.mq_score,
            },
            differs,
            parsed,
            verdict,
            held,
            arr_only_formats: self.arr_only_formats,
            singularr_only_traits: self.mq_only_traits,
            protected: !self.protections.is_empty(),
            protections: self.protections,
            first_seen_at: self.first_seen_at,
            updated_at: self.updated_at,
            edition: CopyEdition {
                key: self.edition_key,
                label: self.edition_label,
                marked: self.edition_marked,
            },
        }
    }
}

pub(super) const COPY_SELECT: &str =
    "SELECT c.id, c.title_id, t.title, t.kind, t.tmdb_id, t.year, c.library_id, c.engine,
        c.engine_title_id, c.engine_file_id, c.lane, c.season_number, c.episode_numbers,
        c.relative_path, c.scene_name, c.original_path, c.release_name, c.name_source,
        c.size_bytes, c.date_added, c.arr_quality, c.arr_group, c.arr_edition,
        c.arr_custom_formats, c.arr_score, c.languages, c.recorded_languages, c.indexer_flags, c.media_info, c.parsed, c.verdict,
        c.mq_quality, c.mq_group, c.mq_edition, c.mq_score, c.diff_quality, c.diff_group,
        c.diff_edition, c.diff_score, c.protections, c.assessed_with, c.edition_tag, c.first_seen_at, c.updated_at,
        c.held, c.arr_only_formats, c.mq_only_traits, c.arr_proper, c.arr_repack,
        t.original_language, c.edition_key, c.edition_label, c.edition_marked, c.edition_rank
     FROM copies c JOIN titles t ON t.id = c.title_id";

pub async fn copy(pool: &PgPool, id: i64) -> Result<Option<CopyRow>, sqlx::Error> {
    let mut qb = QueryBuilder::<Postgres>::new(COPY_SELECT);
    qb.push(" WHERE c.id = ").push_bind(id);
    qb.build_query_as::<CopyRow>().fetch_optional(pool).await
}

/// The same row inside a transaction, for the event that records its removal.
pub async fn copy_in(conn: &mut PgConnection, id: i64) -> Result<Option<CopyRow>, sqlx::Error> {
    let mut qb = QueryBuilder::<Postgres>::new(COPY_SELECT);
    qb.push(" WHERE c.id = ").push_bind(id);
    qb.build_query_as::<CopyRow>().fetch_optional(conn).await
}

pub async fn title_copies(
    pool: &PgPool,
    title_id: i64,
    q: &CopyQuery,
    paging: Paging,
) -> Result<(Vec<CopyRow>, i64), sqlx::Error> {
    fn filters(qb: &mut QueryBuilder<Postgres>, title_id: i64, q: &CopyQuery) {
        qb.push(" WHERE c.title_id = ").push_bind(title_id);
        if let Some(library) = q.library.as_deref().filter(|v| !v.is_empty()) {
            qb.push(" AND c.library_id = ")
                .push_bind(library.to_string());
        }
        if let Some(season) = q.season {
            qb.push(" AND c.season_number = ").push_bind(season);
        }
    }
    let mut count = QueryBuilder::<Postgres>::new("SELECT count(*) FROM copies c");
    filters(&mut count, title_id, q);
    let total: i64 = count.build_query_scalar().fetch_one(pool).await?;
    let mut list = QueryBuilder::<Postgres>::new(COPY_SELECT);
    filters(&mut list, title_id, q);
    list.push(
        " ORDER BY c.library_id DESC, c.season_number NULLS FIRST, c.episode_numbers, c.id LIMIT ",
    )
    .push_bind(paging.limit())
    .push(" OFFSET ")
    .push_bind(paging.offset());
    let rows = list.build_query_as::<CopyRow>().fetch_all(pool).await?;
    Ok((rows, total))
}

/// Filters of the list of copies whose reading differs from the arr's.
#[derive(Debug, Clone, Default)]
pub struct DiffFilter {
    pub engine: Option<String>,
    /// `quality`, `group`, `edition`, `score`, or `any`. `None` lists every copy.
    pub differs: Option<String>,
    pub lane: Option<String>,
    pub q: Option<String>,
}

pub(super) fn diff_filters(qb: &mut QueryBuilder<Postgres>, f: &DiffFilter) {
    qb.push(" WHERE true");
    if let Some(engine) = f.engine.as_deref().filter(|v| !v.is_empty()) {
        qb.push(" AND c.engine = ").push_bind(engine.to_string());
    }
    if let Some(lane) = f.lane.as_deref().filter(|v| !v.is_empty()) {
        qb.push(" AND c.lane = ").push_bind(lane.to_string());
    }
    qb.push(match f.differs.as_deref() {
        Some("quality") => " AND c.diff_quality",
        Some("group") => " AND c.diff_group",
        Some("edition") => " AND c.diff_edition",
        Some("score") => " AND c.diff_score",
        Some("any") => " AND (c.diff_quality OR c.diff_group OR c.diff_edition OR c.diff_score)",
        _ => "",
    });
    if let Some(text) = f.q.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
        let escaped = text
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        qb.push(" AND (t.title ILIKE ")
            .push_bind(format!("%{escaped}%"))
            .push(" OR c.release_name ILIKE ")
            .push_bind(format!("%{escaped}%"))
            .push(")");
    }
}

pub async fn list_differing(
    pool: &PgPool,
    f: &DiffFilter,
    paging: Paging,
) -> Result<(Vec<CopyRow>, i64), sqlx::Error> {
    let mut count = QueryBuilder::<Postgres>::new(
        "SELECT count(*) FROM copies c JOIN titles t ON t.id = c.title_id",
    );
    diff_filters(&mut count, f);
    let total: i64 = count.build_query_scalar().fetch_one(pool).await?;
    let mut list = QueryBuilder::<Postgres>::new(COPY_SELECT);
    diff_filters(&mut list, f);
    list.push(
        " ORDER BY t.sort_title, c.season_number NULLS FIRST, c.episode_numbers, c.id LIMIT ",
    )
    .push_bind(paging.limit())
    .push(" OFFSET ")
    .push_bind(paging.offset());
    let rows = list.build_query_as::<CopyRow>().fetch_all(pool).await?;
    Ok((rows, total))
}

/// Counts per kind of difference, for one engine or for all.
pub async fn diff_counts(pool: &PgPool, engine: Option<&str>) -> Result<DiffCounts, sqlx::Error> {
    sqlx::query_as::<_, DiffCounts>(
        "SELECT count(*) AS copies,
                count(*) FILTER (WHERE diff_quality OR diff_group OR diff_edition OR diff_score) AS \"any\",
                count(*) FILTER (WHERE diff_quality) AS quality,
                count(*) FILTER (WHERE diff_group) AS \"group\",
                count(*) FILTER (WHERE diff_edition) AS edition,
                count(*) FILTER (WHERE diff_score) AS score
         FROM copies WHERE ($1::text IS NULL OR engine = $1)",
    )
    .bind(engine)
    .fetch_one(pool)
    .await
}

pub async fn counts(pool: &PgPool) -> Result<CatalogCounts, sqlx::Error> {
    sqlx::query_as::<_, CatalogCounts>(
        "SELECT (SELECT count(*) FROM titles WHERE kind = 'movie') AS movies,
                (SELECT count(*) FROM titles WHERE kind = 'show') AS shows,
                c.copies, c.protected_copies, c.size_bytes
         FROM (SELECT count(*) AS copies,
                      count(*) FILTER (WHERE cardinality(protections) > 0) AS protected_copies,
                      COALESCE(sum(size_bytes), 0)::bigint AS size_bytes
               FROM counted_copies) c",
    )
    .fetch_one(pool)
    .await
}

/// Every copy with what a simulation needs: its parse, its verdict and its title's tags.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct SimRow {
    pub id: i64,
    pub title_id: i64,
    pub title: String,
    pub library_id: String,
    pub lane: Option<String>,
    pub release_name: String,
    pub relative_path: String,
    pub size_bytes: i64,
    pub held: serde_json::Value,
    pub indexer_flags: Option<Vec<String>>,
    pub media_info: Option<serde_json::Value>,
    pub languages: Vec<String>,
    pub original_language: Option<String>,
    pub tags: Vec<String>,
}

pub async fn sim_rows(pool: &PgPool) -> Result<Vec<SimRow>, sqlx::Error> {
    sqlx::query_as::<_, SimRow>(
        "SELECT c.id, c.title_id, t.title, c.library_id, c.lane, c.release_name, c.relative_path,
                c.size_bytes, c.held, c.indexer_flags, c.media_info, c.languages,
                t.original_language, COALESCE(te.tags, title_tags_of(c.title_id)) AS tags
         FROM copies c JOIN counted_copies k ON k.id = c.id
         JOIN titles t ON t.id = c.title_id
         LEFT JOIN title_engines te
                ON te.engine = c.engine AND te.engine_title_id = c.engine_title_id
         ORDER BY c.id",
    )
    .fetch_all(pool)
    .await
}

// The same seven-day window for a preview, a pass, a retry and the final
// claim. A reassigned title id cannot inherit the previous title's reports.
macro_rules! recent_demand {
    () => {
        "(SELECT count(*) FROM demand_events d
          WHERE d.title_id = t.id AND d.title_key = t.kind || '-' || t.tmdb_id::text
            AND d.observed_at > statement_timestamp() - interval '168 hours'
            AND d.observed_at <= statement_timestamp())"
    };
}

/// Lock the facts used by the plan in copy order. A changed or missing
/// manager link must invalidate the old path, even under the same copy id.
/// Demand is checked in a later statement after any wait for these locks.
pub async fn lock_rule_demand(
    conn: &mut sqlx::PgConnection,
    copies: &[i64],
) -> Result<Vec<RuleFileRow>, sqlx::Error> {
    if copies.is_empty() {
        return Ok(Vec::new());
    }
    let mut rows: Vec<RuleFileRow> = sqlx::query_as(
        "SELECT 0::bigint AS demand, c.id, c.title_id, t.title, t.kind, t.tmdb_id, t.year, c.library_id,
                jsonb_build_array(c.engine,c.engine_title_id,c.engine_file_id,t.kind,t.tmdb_id) AS import_identity,
                te.path AS folder, c.relative_path, c.size_bytes, c.held, c.indexer_flags, c.media_info,
                c.languages, t.original_language, COALESCE(te.tags, '{}') AS tags
         FROM copies c
         JOIN titles t ON t.id = c.title_id
         JOIN title_engines te ON te.engine=c.engine AND te.engine_title_id=c.engine_title_id
              AND te.title_id=c.title_id
         WHERE c.id=ANY($1) ORDER BY c.id FOR SHARE OF c,t,te"
    )
    .bind(copies)
    .fetch_all(&mut *conn)
    .await?;
    // The files of the libraries Singularr manages have no manager's record to hold.
    rows.extend(
        sqlx::query_as::<_, RuleFileRow>(sqlx::AssertSqlSafe(format!(
            "SELECT 0::bigint AS demand, {OWN_COLUMNS} FROM copies c
             JOIN titles t ON t.id = c.title_id CROSS JOIN LATERAL ({}) own
             WHERE c.id=ANY($1) ORDER BY c.id FOR SHARE OF c,t",
            own_file()
        )))
        .bind(copies)
        .fetch_all(conn)
        .await?,
    );
    Ok(rows)
}

/// What a rule reads of a file in a library Singularr manages (`own`, [`own_file`]): its place on
/// this host, and every tag of its title.
const OWN_COLUMNS: &str = "c.id, c.title_id, t.title, t.kind, t.tmdb_id, t.year, c.library_id,
    jsonb_build_array(c.engine,c.engine_title_id,c.engine_file_id,t.kind,t.tmdb_id) AS import_identity,
    own.folder, own.name AS relative_path, c.size_bytes, c.held, c.indexer_flags, c.media_info,
    c.languages, t.original_language, title_tags_of(t.id) AS tags";

/// The eligibility window starts when this statement runs, after any lock wait.
pub async fn current_rule_demand(
    conn: &mut sqlx::PgConnection,
    title: i64,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(concat!(
        "SELECT ",
        recent_demand!(),
        " FROM titles t WHERE t.id=$1"
    ))
    .bind(title)
    .fetch_one(conn)
    .await
}

/// A file of the library with what a processing rule asks of it: its parse, its probe, its
/// title's tags and where it lies.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct RuleFileRow {
    pub id: i64,
    pub demand: i64,
    /// Manager, record, file and title identity when the rule saw this copy.
    pub import_identity: serde_json::Value,
    pub title_id: i64,
    pub title: String,
    pub kind: String,
    pub tmdb_id: Option<i64>,
    pub year: Option<i32>,
    pub library_id: String,
    /// The title's folder as its manager names it.
    pub folder: Option<String>,
    pub relative_path: String,
    pub size_bytes: i64,
    pub held: serde_json::Value,
    pub indexer_flags: Option<Vec<String>>,
    pub media_info: Option<serde_json::Value>,
    pub languages: Vec<String>,
    pub original_language: Option<String>,
    pub tags: Vec<String>,
}

impl RuleFileRow {
    /// The whole path of the file. `None` when its manager names no folder.
    pub fn full_path(&self) -> Option<String> {
        TitleFile {
            copy_id: Some(self.id),
            folder: self.folder.clone(),
            path: self.relative_path.clone(),
            size_bytes: self.size_bytes,
            resolution: None,
            tags: Vec::new(),
        }
        .full_path()
    }
}

/// The files of the library a processing rule is asked about: these copies, or every copy.
pub async fn rule_files(
    pool: &PgPool,
    copies: Option<&[i64]>,
) -> Result<Vec<RuleFileRow>, sqlx::Error> {
    use futures::TryStreamExt;
    rule_file_rows(pool, copies, 0, i64::MAX, None, false)
        .try_collect()
        .await
}

/// The manager record and file as well as the facts checked by the rule.
#[derive(Debug, PartialEq, sqlx::FromRow)]
pub struct ImportCopy {
    #[sqlx(flatten)]
    pub file: RuleFileRow,
    // Edition, scene, episode membership and any other naming inputs.
    copy_facts: serde_json::Value,
}

/// Recheck the catalog facts used to plan one held import, keeping them stable
/// through the claim. A missing manager link is no longer a usable source.
pub async fn lock_rule_copy(
    conn: &mut sqlx::PgConnection,
    copy: i64,
    include_demand: bool,
) -> Result<Option<ImportCopy>, sqlx::Error> {
    let managed = sqlx::query_as::<_,ImportCopy>(
        // The planner can fill the probe cache on the first read of a restored mount.
        // Keep the actual title tag and assessed edition in the comparison.
        concat!("SELECT CASE WHEN $2 THEN ",recent_demand!()," ELSE 0 END AS demand, to_jsonb(c) - 'edition_probe_path' - 'edition_probe_mtime' AS copy_facts,
                jsonb_build_array(c.engine,c.engine_title_id,c.engine_file_id,t.kind,t.tmdb_id) AS import_identity,
                c.id, c.title_id, t.title, t.kind, t.tmdb_id, t.year, c.library_id,
                te.path AS folder, c.relative_path, c.size_bytes, c.held, c.indexer_flags, c.media_info,
                c.languages, t.original_language, COALESCE(te.tags, '{}') AS tags
         FROM copies c
         JOIN titles t ON t.id = c.title_id
         JOIN title_engines te ON te.engine=c.engine AND te.engine_title_id=c.engine_title_id
              AND te.title_id=c.title_id
         WHERE c.id=$1 FOR SHARE OF c,t,te")
    ).bind(copy).bind(include_demand).fetch_optional(&mut *conn).await?;
    if managed.is_some() {
        return Ok(managed);
    }
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT CASE WHEN $2 THEN {} ELSE 0 END AS demand,
                to_jsonb(c) - 'edition_probe_path' - 'edition_probe_mtime' AS copy_facts, {OWN_COLUMNS}
         FROM copies c JOIN titles t ON t.id = c.title_id CROSS JOIN LATERAL ({}) own
         WHERE c.id=$1 FOR SHARE OF c,t",
        recent_demand!(),
        own_file()
    )))
    .bind(copy)
    .bind(include_demand)
    .fetch_optional(conn)
    .await
}

/// Which rows of a title's files a page shows: each file once, as the library or the manager that
/// decides for the title lists it.
pub async fn shown_copies(pool: &PgPool, title_id: i64) -> Result<Vec<i64>, sqlx::Error> {
    sqlx::query_scalar("SELECT id FROM counted_copies WHERE title_id = $1")
        .bind(title_id)
        .fetch_all(pool)
        .await
}

/// Yield copies in catalog order from a single PostgreSQL snapshot. Without named copies each file
/// comes once.
pub fn rule_file_rows<'p>(
    pool: &'p PgPool,
    copies: Option<&[i64]>,
    after: i64,
    through: i64,
    limit: Option<i64>,
    include_demand: bool,
) -> futures::stream::BoxStream<'p, Result<RuleFileRow, sqlx::Error>> {
    sqlx::query_as::<_, RuleFileRow>(sqlx::AssertSqlSafe(format!(
        // Count once per distinct title in this page, in the same snapshot.
        // The false branch never reads the events or scans candidate copies.
        "WITH demand AS MATERIALIZED (
            SELECT t.id, {demand} AS reports
            FROM titles t JOIN (
                SELECT DISTINCT title_id FROM (
                    SELECT title_id FROM copies
                    WHERE $5 AND CASE WHEN $1::bigint[] IS NULL
                                      THEN id IN (SELECT id FROM counted_copies) ELSE id = ANY($1) END
                      AND id > $2 AND id <= $3
                    ORDER BY id LIMIT $4
                ) page
            ) wanted ON wanted.title_id=t.id
         )
         SELECT COALESCE(d.reports,0) AS demand, c.id, c.title_id, t.title, t.kind, t.tmdb_id, t.year, c.library_id,
                jsonb_build_array(c.engine,c.engine_title_id,c.engine_file_id,t.kind,t.tmdb_id) AS import_identity,
                COALESCE(own.folder, te.path) AS folder,
                COALESCE(own.name, c.relative_path) AS relative_path,
                c.size_bytes, c.held, c.indexer_flags, c.media_info,
                c.languages, t.original_language, COALESCE(te.tags, title_tags_of(c.title_id)) AS tags
         FROM copies c
         JOIN titles t ON t.id = c.title_id
         LEFT JOIN demand d ON d.id=t.id
         LEFT JOIN LATERAL ({own}) own ON true
         LEFT JOIN title_engines te
                ON te.engine = c.engine AND te.engine_title_id = c.engine_title_id
         WHERE CASE WHEN $1::bigint[] IS NULL
                    THEN c.id IN (SELECT id FROM counted_copies) ELSE c.id = ANY($1) END
           AND c.id > $2 AND c.id <= $3
         ORDER BY c.id LIMIT $4",
        demand = recent_demand!(),
        own = own_file(),
    )))
    .bind(copies.map(<[i64]>::to_vec))
    .bind(after)
    .bind(through)
    .bind(limit)
    .bind(include_demand)
    .fetch(pool)
}
