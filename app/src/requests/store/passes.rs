//! What the request and account passes keep across runs (`request_site_reads`), and their writes of
//! one row each under a savepoint of the caller's transaction.
use super::*;

/// Whether the database refused a row for what it holds (its data, a check, a trigger's
/// exception), not for the connection or the transaction. Such a row is skipped and counted,
/// and the rest of the pass commits (the review's rule 2).
pub fn refused(e: &sqlx::Error) -> bool {
    e.as_database_error()
        .and_then(|d| d.code())
        .is_some_and(|code| {
            ["22", "23", "P0"]
                .iter()
                .any(|class| code.starts_with(class))
        })
}

/// [`insert`] under a savepoint of the caller's transaction: `None` when the database refused
/// the row, which is rolled back alone.
pub async fn insert_kept(
    conn: &mut PgConnection,
    f: &RequestFacts,
) -> Result<Option<i64>, sqlx::Error> {
    let mut point = conn.begin().await?;
    match insert(&mut point, f).await {
        Ok(id) => point.commit().await.map(|()| Some(id)),
        Err(e) if refused(&e) => {
            tracing::warn!(seerr_id = f.seerr_id, error = %e, "a request the database refused is skipped");
            point.rollback().await.map(|()| None)
        }
        Err(e) => Err(e),
    }
}

/// [`update`] under a savepoint: false when the database refused the row.
pub async fn update_kept(
    conn: &mut PgConnection,
    id: i64,
    f: &RequestFacts,
) -> Result<bool, sqlx::Error> {
    let mut point = conn.begin().await?;
    match update(&mut point, id, f).await {
        Ok(()) => point.commit().await.map(|()| true),
        Err(e) if refused(&e) => {
            tracing::warn!(seerr_id = f.seerr_id, error = %e, "a request the database refused is skipped");
            point.rollback().await.map(|()| false)
        }
        Err(e) => Err(e),
    }
}

/// [`delete`] under a savepoint: false when the database refused it.
pub async fn delete_kept(conn: &mut PgConnection, id: i64) -> Result<bool, sqlx::Error> {
    let mut point = conn.begin().await?;
    match delete(&mut point, id).await {
        Ok(()) => point.commit().await.map(|()| true),
        Err(e) if refused(&e) => {
            tracing::warn!(request = id, error = %e, "a removal the database refused is skipped");
            point.rollback().await.map(|()| false)
        }
        Err(e) => Err(e),
    }
}

/// The stored requests of one site among these Seerr ids.
pub async fn stored_of(
    conn: &mut PgConnection,
    site: &str,
    seerr_ids: &[i64],
) -> Result<Vec<StoredRequest>, sqlx::Error> {
    let mut qb = QueryBuilder::<Postgres>::new(STORED_SELECT);
    qb.push(" WHERE r.site = ")
        .push_bind(site.to_string())
        .push(" AND r.seerr_id = ANY(")
        .push_bind(seerr_ids.to_vec())
        .push(")");
    qb.build_query_as::<StoredRequest>().fetch_all(conn).await
}

// What the passes of a site keep across runs ----------------------------------------------------

/// The requests pass's name in `request_site_reads`.
pub const REQUESTS: &str = "requests";
/// The accounts pass's name in `request_site_reads`.
pub const ACCOUNTS: &str = "accounts";

/// What one pass of a site keeps across runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiteRead {
    /// When its last complete read began (its first read's, complete or not): a row made before
    /// it was there for that read.
    pub read_at: DateTime<Utc>,
    /// The removals it holds.
    pub held: Held,
}

/// A `request_site_reads` row as it is read.
#[derive(sqlx::FromRow)]
struct SiteReadRow {
    read_at: DateTime<Utc>,
    held: Vec<i64>,
    held_reads: i32,
    held_since: Option<DateTime<Utc>>,
    held_set_since: Option<DateTime<Utc>>,
}

/// What one pass of a site keeps, its row locked for the transaction. `None`: the pass never
/// read the site (or the site's rows were removed since).
pub async fn site_read(
    conn: &mut PgConnection,
    site: &str,
    what: &str,
) -> Result<Option<SiteRead>, sqlx::Error> {
    let row: Option<SiteReadRow> = sqlx::query_as(
        "SELECT read_at, held, held_reads, held_since, held_set_since FROM request_site_reads
         WHERE site = $1 AND what = $2 FOR UPDATE",
    )
    .bind(site)
    .bind(what)
    .fetch_optional(conn)
    .await?;
    Ok(row.map(|r| SiteRead {
        read_at: r.read_at,
        held: Held {
            ids: r.held,
            reads: r.held_reads,
            since: r.held_since,
            set_since: r.held_set_since,
        },
    }))
}

/// Record a read of one pass of a site: what it holds after it, and when the pass's last complete
/// read began (`read_at`).
pub async fn put_site_read(
    conn: &mut PgConnection,
    site: &str,
    what: &str,
    held: &Held,
    read_at: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO request_site_reads
             (site, what, read_at, held, held_reads, held_since, held_set_since)
         VALUES ($1, $2, $6, $3, $4, $5, $7)
         ON CONFLICT (site, what) DO UPDATE SET read_at = EXCLUDED.read_at, held = EXCLUDED.held,
             held_reads = EXCLUDED.held_reads, held_since = EXCLUDED.held_since,
             held_set_since = EXCLUDED.held_set_since",
    )
    .bind(site)
    .bind(what)
    .bind(&held.ids)
    .bind(held.reads)
    .bind(held.since)
    .bind(read_at)
    .bind(held.set_since)
    .execute(conn)
    .await
    .map(|_| ())
}

/// Let go of what one pass of a site holds, as the owner's apply does. When the pass last read
/// the site stays as it was.
pub async fn clear_held(
    conn: &mut PgConnection,
    site: &str,
    what: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE request_site_reads
         SET held = '{}', held_reads = 0, held_since = NULL, held_set_since = NULL
         WHERE site = $1 AND what = $2",
    )
    .bind(site)
    .bind(what)
    .execute(conn)
    .await
    .map(|_| ())
}

/// Removals a pass has held for a while: the site, the pass, how many, since when holding began
/// and since when the rows held now were first lacked together.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct HeldRemovals {
    pub site: String,
    pub what: String,
    pub count: i64,
    pub since: DateTime<Utc>,
    pub set_since: DateTime<Utc>,
}

/// The removals held for at least `seconds`, by site and pass.
pub async fn held_removals(pool: &PgPool, seconds: i64) -> Result<Vec<HeldRemovals>, sqlx::Error> {
    sqlx::query_as(
        "SELECT site, what, cardinality(held)::bigint AS count, held_since AS since,
                held_set_since AS set_since
         FROM request_site_reads
         WHERE cardinality(held) > 0 AND held_since <= now() - make_interval(secs => $1::float8)
         ORDER BY site, what",
    )
    .bind(seconds as f64)
    .fetch_all(pool)
    .await
}
