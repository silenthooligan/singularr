use super::{AppResult, ComparisonQuery, DateTime, PgConnection, Serialize, ToSchema, Utc};
use singularr_core::policy::{Lane, Policy};

pub(super) const GROUPS: &[&str] = &[
    "managerOnly",
    "plexOnly",
    "shared",
    "duplicate",
    "unverified",
];
pub(super) const PAGE: i64 = 25;

pub(super) struct Selection<'a> {
    pub q: &'a ComparisonQuery,
    pub kind: &'a str,
    pub server: Option<&'a str>,
    pub definition: Option<&'a str>,
    pub verified: bool,
    pub coverage: bool,
    pub keep: Option<&'a [String]>,
}

#[derive(Serialize, ToSchema, sqlx::FromRow)]
pub(super) struct ComparisonCount {
    group: String,
    count: i64,
}

#[derive(Serialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub(super) struct ComparisonTitle {
    /// A negative number is a temporary row in this listing only, never a catalog id.
    pub id: i64,
    pub title: String,
    pub year: Option<i32>,
    pub tmdb_id: Option<i64>,
    pub tvdb_id: Option<i64>,
    pub imdb_id: Option<String>,
    pub original_language: Option<String>,
    #[serde(skip)]
    pub tags: Vec<String>,
    pub group: String,
    pub manager_ids: Vec<i64>,
    manager_at: Option<DateTime<Utc>>,
    server_at: Option<DateTime<Utc>>,
    editions: Vec<String>,
    retained: bool,
    pub profile: Option<String>,
    #[sqlx(default)]
    pub binding: Option<String>,
}

#[derive(Serialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub(super) struct ComparisonFile {
    id: i64,
    title_id: i64,
    engine: String,
    season_number: Option<i32>,
    episode_numbers: Vec<i32>,
    edition_label: String,
    edition_marked: bool,
    arr_score: Option<i32>,
    arr_custom_formats: Vec<String>,
    updated_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub(super) struct ComparisonScope {
    title_id: i64,
    season: Option<i32>,
    episode: Option<i32>,
    manager: Option<bool>,
    native: Option<bool>,
    set_at: Option<DateTime<Utc>>,
}

// An explicit binding can still be ambiguous. Never select the first lane by
// name or allow two different bindings to silently depend on config order.
pub(super) fn binding<'a>(policy: &'a Policy, manager: &str, profile: &str) -> Option<&'a Lane> {
    let key = format!("{manager}:{profile}");
    let mut found = policy
        .lanes
        .iter()
        .filter(|l| l.arr_profiles.iter().any(|p| p.eq_ignore_ascii_case(&key)));
    let lane = found.next()?;
    found.next().is_none().then_some(lane)
}

// Keep the union by catalog row. Neither a shared title string nor an external
// id on two different rows is enough to merge those rows in a preview.
const MEMBERS: &str = "WITH mgr AS (
    SELECT title_id,array_agg(engine_title_id ORDER BY engine_title_id) AS ids,
        max(updated_at) AS manager_at FROM title_engines
    WHERE engine=$1 AND library_id=$2 GROUP BY title_id
), srv AS (
    SELECT title_id,max(seen_at) AS server_at,
        array_agg(DISTINCT edition ORDER BY edition) FILTER (WHERE edition IS NOT NULL) AS editions
    FROM title_server WHERE server=$3 AND library_id=$4 AND server_kind='plex' GROUP BY title_id
), observations AS (
    SELECT t.id,t.title,t.year,t.tmdb_id,t.tvdb_id,t.imdb_id,t.original_language,m.ids,m.manager_at,
        p.server_at,p.editions,false AS conflict
    FROM mgr m FULL JOIN srv p USING(title_id) JOIN titles t ON t.id=coalesce(m.title_id,p.title_id)
    WHERE t.kind=$5
    UNION ALL
    SELECT -u.pos,u.item->>'title',(u.item->>'year')::int,(u.item->>'tmdb')::bigint,(u.item->>'tvdb')::bigint,
        u.item->>'imdb',NULL,NULL,NULL,x.observed_at,array_remove(ARRAY[u.item->>'edition'],NULL),
        coalesce((u.item->>'conflict')::bool,false) OR EXISTS(SELECT FROM titles t WHERE t.kind=$5
          AND (t.tvdb_id=(u.item->>'tvdb')::bigint OR t.imdb_id=u.item->>'imdb'))
    FROM section_evidence x JOIN libraries l ON x.library=l.id AND x.observed_at=l.updated_at
    CROSS JOIN LATERAL jsonb_array_elements(x.unmatched) WITH ORDINALITY u(item,pos)
    WHERE l.id=$4 AND l.integration=$3
), joined AS (
    SELECT o.*,count(*) OVER(PARTITION BY tmdb_id) AS matches,
        count(*) OVER(PARTITION BY tvdb_id) AS series_matches,
        EXISTS(SELECT FROM titles t WHERE t.kind=$5 AND t.tmdb_id=o.tmdb_id AND t.id<>o.id) AS elsewhere
    FROM observations o
), classified AS (
    SELECT *,CASE
        WHEN cardinality(ids)>1 OR (tmdb_id>0 AND (matches>1 OR elsewhere))
            OR ($5='show' AND tvdb_id>0 AND series_matches>1) THEN 'duplicate'
        WHEN coalesce(tmdb_id,0)<=0 OR conflict OR NOT $6 OR (server_at IS NULL AND NOT $7) THEN 'unverified'
        WHEN ids IS NULL THEN 'plexOnly'
        WHEN server_at IS NULL THEN 'managerOnly'
        ELSE 'shared' END AS class FROM joined
) ";

impl Selection<'_> {
    async fn rows<T>(
        &self,
        conn: &mut PgConnection,
        tail: &'static str,
        page: Option<u32>,
    ) -> AppResult<Vec<T>>
    where
        T: for<'a> sqlx::FromRow<'a, sqlx::postgres::PgRow> + Send + Unpin,
    {
        let sql = format!("{MEMBERS}{tail}");
        // Both fragments are static SQL. All selected identifiers are bound below.
        let mut query = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(&self.q.manager)
            .bind(&self.q.library)
            .bind(self.server)
            .bind(&self.q.section)
            .bind(self.kind)
            .bind(self.verified)
            .bind(self.coverage);
        if let Some(n) = page {
            query = query
                .bind(&self.q.group)
                .bind(self.q.title_id)
                .bind(self.keep)
                .bind(PAGE)
                .bind((i64::from(n) - 1) * PAGE);
        }
        Ok(query.fetch_all(&mut *conn).await?)
    }

    pub(super) async fn list(
        &self,
        conn: &mut PgConnection,
        policy: &Policy,
        page: u32,
    ) -> AppResult<(Vec<ComparisonCount>, Vec<ComparisonTitle>)> {
        let counts=self.rows(conn,"SELECT class AS \"group\",count(*) AS count FROM classified GROUP BY class ORDER BY class",None).await?;
        let mut titles: Vec<ComparisonTitle> = self
            .rows(
                conn,
                "SELECT c.id,c.title,c.year,c.tmdb_id,c.tvdb_id,c.imdb_id,c.original_language,
            coalesce(e.tags,'{}') AS tags,c.class AS \"group\",coalesce(c.ids,'{}') AS manager_ids,
            c.manager_at,c.server_at,coalesce(c.editions,'{}') AS editions,e.profile,
            (c.id>0 AND ($10::text[] IS NULL OR c.ids IS NULL OR
               EXISTS(SELECT FROM title_engines x WHERE x.title_id=c.id AND x.engine=ANY($10)) OR
               EXISTS(SELECT FROM title_server x WHERE x.title_id=c.id AND x.server=ANY($10)
                     AND (x.server_kind='plex' OR x.native_holding)) OR
               EXISTS(SELECT FROM native_monitoring n JOIN defined_libraries d ON d.id=n.library_id AND NOT d.archived
                     WHERE n.tmdb_id=c.tmdb_id AND n.kind=$5))) AS retained
         FROM classified c LEFT JOIN title_engines e ON e.engine=$1 AND e.engine_title_id=c.ids[1]
            AND cardinality(c.ids)=1
         WHERE ($8::text IS NULL OR c.class=$8) AND ($9::bigint IS NULL OR c.id=$9)
         ORDER BY lower(c.title),c.year,c.id LIMIT $11 OFFSET $12",
                Some(page),
            )
            .await?;
        for t in &mut titles {
            t.binding = t
                .profile
                .as_deref()
                .and_then(|p| binding(policy, &self.q.manager, p))
                .map(|l| l.id.clone());
        }
        Ok((counts, titles))
    }

    pub(super) async fn details(
        &self,
        conn: &mut PgConnection,
        ids: &[i64],
    ) -> AppResult<(Vec<ComparisonFile>, bool, Vec<ComparisonScope>, bool)> {
        let mut files=sqlx::query_as(
            "SELECT id,title_id,engine,season_number,episode_numbers,edition_label,edition_marked,
                arr_score,arr_custom_formats,updated_at
             FROM copies WHERE title_id=ANY($1) AND ((engine=$2 AND library_id=$3) OR (engine=$4 AND library_id=$5))
             ORDER BY title_id,season_number,episode_numbers,engine,id LIMIT 501")
            .bind(ids).bind(&self.q.manager).bind(&self.q.library).bind(self.server).bind(&self.q.section)
            .fetch_all(&mut *conn).await?;
        let more_files = files.len() > 500;
        files.truncate(500);
        let mut scopes=sqlx::query_as(
            "WITH managers AS (
                SELECT title_id,monitored,seasons FROM title_engines WHERE title_id=ANY($1)
                    AND engine=$2 AND library_id=$3
             ), choices AS (
                SELECT title_id,NULL::int AS season,NULL::int AS episode,monitored FROM managers
                UNION ALL SELECT title_id,(s->>'season_number')::int,NULL,(s->>'monitored')::bool
                FROM managers CROSS JOIN LATERAL jsonb_array_elements(seasons) s WHERE s->>'season_number' IS NOT NULL
             ), local AS (
                SELECT t.id AS title_id,n.season,n.episode,n.monitored,n.set_at FROM native_monitoring n
                JOIN titles t ON t.tmdb_id=n.tmdb_id AND t.kind=n.kind WHERE n.library_id=$4 AND t.id=ANY($1)
             ), keys AS (
                SELECT title_id,season,episode FROM choices
                UNION SELECT title_id,season,episode FROM local
                UNION SELECT unnest($1::bigint[]),NULL,NULL
                UNION SELECT title_id,season_number,unnest(episode_numbers) FROM copies WHERE title_id=ANY($1)
                    AND ((engine=$2 AND library_id=$3) OR (engine=$5 AND library_id=$6))
             )
             SELECT k.*,CASE WHEN count(c.monitored)=1 THEN bool_or(c.monitored) END AS manager,
                l.monitored AS native,l.set_at
             FROM keys k LEFT JOIN choices c ON c.title_id=k.title_id AND c.season IS NOT DISTINCT FROM k.season
                AND c.episode IS NOT DISTINCT FROM k.episode
             LEFT JOIN local l ON l.title_id=k.title_id AND l.season IS NOT DISTINCT FROM k.season
                AND l.episode IS NOT DISTINCT FROM k.episode
             GROUP BY k.title_id,k.season,k.episode,l.monitored,l.set_at
             ORDER BY k.title_id,k.season NULLS FIRST,k.episode NULLS FIRST LIMIT 1001")
            .bind(ids).bind(&self.q.manager).bind(&self.q.library).bind(self.definition)
            .bind(self.server).bind(&self.q.section).fetch_all(&mut *conn).await?;
        let more_scopes = scopes.len() > 1000;
        scopes.truncate(1000);
        Ok((files, more_files, scopes, more_scopes))
    }
}
