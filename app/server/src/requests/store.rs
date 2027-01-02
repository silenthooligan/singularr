//! SQL over the tables `requests` owns: `requests`, `request_media`, `seerr_users`,
//! `discover_items`, `face_settings`, `request_intents`, `request_sessions`,
//! `request_session_ends` and `request_site_reads`, and the `face_*` views Singularr Requests
//! reads. The statements that keep the portal's role (`requests::role`) are here too.

use super::diff::{Held, RequestFacts, StoredRequest};
use super::model::{
    FaceAccount, FaceDiscoverItem, FaceMyRequest, FaceRules, FaceSession, PortalViewer,
    RequestCounts, RequestIntent,
};
use crate::core::model::Paging;
use chrono::{DateTime, Utc};
use sqlx::types::Json;
use sqlx::{Connection, PgConnection, PgPool, Postgres, QueryBuilder};

pub mod approvals;
pub mod devices;
pub mod letters;
mod passes;
mod portal;
pub mod targets;
pub mod transfer;
pub mod updates;
pub mod watchlists;

pub const REQUESTS_PER_HOUR: usize = 10;

pub use portal::*;

pub use passes::*;

/// A stored request with the title Seerr gave for it.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct RequestRow {
    pub id: i64,
    #[sqlx(flatten)]
    pub facts: RequestFacts,
    pub first_seen_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub title: Option<String>,
    pub year: Option<i32>,
    pub poster_path: Option<String>,
    pub backdrop_path: Option<String>,
}

const ROW_SELECT: &str = "SELECT r.id, r.site, r.seerr_id, r.kind, r.tmdb_id, r.tvdb_id, r.is_4k,
        r.request_status, r.media_status, r.status, r.requested_by, r.requested_by_id,
        r.requested_at, r.seerr_updated_at, r.seasons, r.title_id, r.first_seen_at, r.updated_at,
        m.title, m.year, m.poster_path, m.backdrop_path
     FROM requests r LEFT JOIN request_media m ON m.kind = r.kind AND m.tmdb_id = r.tmdb_id";

/// The requests `r` of Seerr, without those that went on as Singularr's own: each is that one from
/// then on, until it is given back.
macro_rules! not_moved {
    () => {
        "NOT EXISTS (SELECT FROM seerr_transfer_history h
             JOIN seerr_transfers x ON x.id = h.transfer_id
             JOIN native_requests o ON o.intent_id = h.intent_id
             WHERE h.request_id = r.seerr_id
               AND (x.reverted_revision IS NULL OR o.state <> 'declined'))"
    };
}

/// Singularr's own requests `i` that wait for the owner: `n` is their state.
macro_rules! own_waiting {
    () => {
        "n.status = 'requested' AND i.tmdb_id > 0
         AND NOT EXISTS (SELECT FROM request_withdrawals w WHERE w.intent_id = i.id)"
    };
}

const STORED_SELECT: &str =
    "SELECT r.id, r.site, r.seerr_id, r.kind, r.tmdb_id, r.tvdb_id, r.is_4k,
        r.request_status, r.media_status, r.status, r.requested_by, r.requested_by_id,
        r.requested_at, r.seerr_updated_at, r.seasons, r.title_id
     FROM requests r";

/// The checked filters of a request list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filter {
    pub statuses: Vec<String>,
    pub site: Option<String>,
    /// Lower case.
    pub person: Option<String>,
    pub kind: Option<String>,
    pub words: Vec<String>,
    pub title_id: Option<i64>,
}

fn like(word: &str) -> String {
    let escaped = word
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    format!("%{escaped}%")
}

fn push_filters(qb: &mut QueryBuilder<Postgres>, f: &Filter, status: bool, person: bool) {
    qb.push(" WHERE true");
    if status && !f.statuses.is_empty() {
        qb.push(" AND r.status = ANY(")
            .push_bind(f.statuses.clone())
            .push(")");
    }
    if let Some(site) = &f.site {
        qb.push(" AND r.site = ").push_bind(site.clone());
    }
    if person && let Some(p) = &f.person {
        qb.push(" AND lower(r.requested_by) = ")
            .push_bind(p.clone());
    }
    if let Some(kind) = &f.kind {
        qb.push(" AND r.kind = ").push_bind(kind.clone());
    }
    if let Some(title) = f.title_id {
        qb.push(" AND r.title_id = ").push_bind(title);
    }
    for word in &f.words {
        qb.push(" AND m.title ILIKE ").push_bind(like(word));
    }
}

const FROM_JOINED: &str =
    " FROM requests r LEFT JOIN request_media m ON m.kind = r.kind AND m.tmdb_id = r.tmdb_id";

/// One page of requests. `sort` is `created`, `updated` or `title`; `descending` reverses
/// the natural order (newest first for the dates, A to Z for the title).
pub async fn list(
    pool: &PgPool,
    f: &Filter,
    sort: &str,
    reversed: bool,
    paging: Paging,
) -> Result<(Vec<RequestRow>, i64), sqlx::Error> {
    let mut count = QueryBuilder::<Postgres>::new("SELECT count(*)");
    count.push(FROM_JOINED);
    push_filters(&mut count, f, true, true);
    let total: i64 = count.build_query_scalar().fetch_one(pool).await?;

    let mut list = QueryBuilder::<Postgres>::new(ROW_SELECT);
    push_filters(&mut list, f, true, true);
    // The column and its natural direction come from this table, never from the request.
    let (column, natural_desc) = match sort {
        "updated" => ("COALESCE(r.seerr_updated_at, r.requested_at)", true),
        "title" => ("lower(m.title)", false),
        _ => ("r.requested_at", true),
    };
    list.push(" ORDER BY ").push(column);
    list.push(if natural_desc != reversed {
        " DESC NULLS LAST"
    } else {
        " ASC NULLS LAST"
    });
    list.push(", r.id DESC LIMIT ")
        .push_bind(paging.limit())
        .push(" OFFSET ")
        .push_bind(paging.offset());
    let rows = list.build_query_as::<RequestRow>().fetch_all(pool).await?;
    Ok((rows, total))
}

/// Requests per status under every filter but the status.
pub async fn counts(pool: &PgPool, f: &Filter) -> Result<RequestCounts, sqlx::Error> {
    let mut qb = QueryBuilder::<Postgres>::new(
        "SELECT count(*) AS \"all\",
                count(*) FILTER (WHERE r.status = 'pending') AS pending,
                count(*) FILTER (WHERE r.status = 'approved') AS approved,
                count(*) FILTER (WHERE r.status = 'processing') AS processing,
                count(*) FILTER (WHERE r.status = 'available') AS available,
                count(*) FILTER (WHERE r.status = 'removed') AS removed,
                count(*) FILTER (WHERE r.status = 'declined') AS declined,
                count(*) FILTER (WHERE r.status = 'failed') AS failed,
                count(*) FILTER (WHERE r.status = 'unknown') AS unknown",
    );
    qb.push(FROM_JOINED);
    push_filters(&mut qb, f, false, true);
    qb.build_query_as::<RequestCounts>().fetch_one(pool).await
}

/// Requesters by display name and their number of requests under every filter but the
/// person, most first, with the accounts behind each name as `site:user id`.
pub async fn people(
    pool: &PgPool,
    f: &Filter,
) -> Result<Vec<(String, i64, Vec<String>)>, sqlx::Error> {
    let mut qb = QueryBuilder::<Postgres>::new(
        "SELECT r.requested_by, count(*), \
         coalesce(array_agg(DISTINCT r.site || ':' || r.requested_by_id::text) \
         FILTER (WHERE r.requested_by_id IS NOT NULL), '{}'::text[])",
    );
    qb.push(FROM_JOINED);
    push_filters(&mut qb, f, true, false);
    qb.push(" GROUP BY r.requested_by ORDER BY count(*) DESC, r.requested_by");
    qb.build_query_as::<(String, i64, Vec<String>)>()
        .fetch_all(pool)
        .await
}

/// Every name a request carries, of any site and of Singularr's own requests, in order.
pub async fn requester_names(pool: &PgPool) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar::<_, String>(
        "SELECT name FROM (
             SELECT requested_by AS name FROM requests
             UNION SELECT display_name FROM request_intents) people
         WHERE btrim(name) <> '' ORDER BY lower(name), name",
    )
    .fetch_all(pool)
    .await
}

pub async fn get(pool: &PgPool, id: i64) -> Result<Option<RequestRow>, sqlx::Error> {
    let mut qb = QueryBuilder::<Postgres>::new(ROW_SELECT);
    qb.push(" WHERE r.id = ").push_bind(id);
    qb.build_query_as::<RequestRow>().fetch_optional(pool).await
}

/// Rich records only for the slice selected by inbox paging.
pub async fn inbox_rows(pool: &PgPool, ids: &[i64]) -> Result<Vec<RequestRow>, sqlx::Error> {
    let mut qb = QueryBuilder::<Postgres>::new(ROW_SELECT);
    qb.push(" WHERE r.id = ANY(").push_bind(ids).push(")");
    qb.build_query_as().fetch_all(pool).await
}

/// Every show request for one of these TMDB ids, on either site: what the season gate counts.
pub async fn show_requests<'e>(
    db: impl sqlx::PgExecutor<'e>,
    tmdb_ids: &[i64],
) -> Result<Vec<StoredRequest>, sqlx::Error> {
    if tmdb_ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut qb = QueryBuilder::<Postgres>::new(STORED_SELECT);
    qb.push(" WHERE r.kind = 'show' AND r.tmdb_id = ANY(")
        .push_bind(tmdb_ids.to_vec())
        .push(")");
    qb.build_query_as::<StoredRequest>().fetch_all(db).await
}

/// The other requests for one title, newest first.
pub async fn related(
    pool: &PgPool,
    kind: &str,
    tmdb_id: i64,
    except: i64,
) -> Result<Vec<StoredRequest>, sqlx::Error> {
    let mut qb = QueryBuilder::<Postgres>::new(STORED_SELECT);
    qb.push(" WHERE r.kind = ")
        .push_bind(kind.to_string())
        .push(" AND r.tmdb_id = ")
        .push_bind(tmdb_id)
        .push(" AND r.id <> ")
        .push_bind(except)
        .push(" ORDER BY r.requested_at DESC, r.id DESC LIMIT 50");
    qb.build_query_as::<StoredRequest>().fetch_all(pool).await
}

/// The titles among these TMDB ids somebody asked for and has not got yet, in Seerr or here.
pub async fn asked_for(
    pool: &PgPool,
    tmdb_ids: &[i64],
) -> Result<std::collections::HashSet<(String, i64)>, sqlx::Error> {
    if tmdb_ids.is_empty() {
        return Ok(Default::default());
    }
    let rows: Vec<(String, i64)> = sqlx::query_as(
        "SELECT kind, tmdb_id FROM requests
         WHERE tmdb_id = ANY($1) AND status IN ('pending', 'approved', 'processing')
         UNION
         SELECT i.kind, i.tmdb_id FROM request_intents i JOIN native_request_states n ON n.id = i.id
         WHERE i.tmdb_id = ANY($1)
           AND n.status IN ('requested', 'approved', 'downloading', 'importing', 'awaitingPlex')
           AND NOT EXISTS (SELECT FROM request_withdrawals w WHERE w.intent_id = i.id)",
    )
    .bind(tmdb_ids.to_vec())
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().collect())
}

/// Seerr's open requests (pending, approved, processing) for these TMDB ids: kind, TMDB id and the
/// request's id, newest first.
pub async fn open_requests(
    pool: &PgPool,
    tmdb_ids: &[i64],
) -> Result<Vec<(String, i64, i64)>, sqlx::Error> {
    if tmdb_ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as::<_, (String, i64, i64)>(
        "SELECT kind, tmdb_id, id FROM requests
         WHERE tmdb_id = ANY($1) AND status IN ('pending', 'approved', 'processing')
         ORDER BY requested_at DESC, id DESC",
    )
    .bind(tmdb_ids.to_vec())
    .fetch_all(pool)
    .await
}

/// One request of a title, as its page lists it.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct TitleRequestRow {
    /// `r-<id>` of Seerr's, `native-<id>` of Singularr's own.
    pub id: String,
    pub requested_by: String,
    pub requested_by_id: Option<i64>,
    pub requested_at: chrono::DateTime<chrono::Utc>,
    pub status: String,
    pub is_4k: bool,
    pub seasons: Vec<i32>,
}

/// Every request for a title by kind and TMDB id, newest first, at most 50.
pub async fn title_requests(
    pool: &PgPool,
    kind: &str,
    tmdb_id: i64,
) -> Result<Vec<TitleRequestRow>, sqlx::Error> {
    sqlx::query_as::<_, TitleRequestRow>(
        concat!(
            "SELECT 'r-' || r.id AS id, r.requested_by, r.requested_by_id, r.requested_at,
                    CASE WHEN r.request_status = 'withdrawn' THEN 'withdrawn' ELSE r.status END AS status,
                    r.is_4k, r.seasons
             FROM requests r WHERE r.kind = $1 AND r.tmdb_id = $2 AND ",
            not_moved!(),
            " UNION ALL
             SELECT 'native-' || i.id, i.display_name, i.seerr_user_id, i.created_at,
                    CASE WHEN EXISTS (SELECT FROM request_withdrawals w WHERE w.intent_id = i.id)
                              THEN 'withdrawn'
                         WHEN n.status = 'requested' THEN 'pending'
                         WHEN n.status IN ('downloading', 'importing', 'awaitingPlex') THEN 'processing'
                         ELSE n.status END,
                    i.is_4k, coalesce(n.seasons, i.seasons)
             FROM request_intents i JOIN native_request_states n ON n.id = i.id
             WHERE i.kind = $1 AND i.tmdb_id = $2
             ORDER BY requested_at DESC, id DESC LIMIT 50"
        ),
    )
    .bind(kind)
    .bind(tmdb_id)
    .fetch_all(pool)
    .await
}

/// Every request, newest first, at most `limit`: the Requests page.
pub async fn newest(pool: &PgPool, limit: i64) -> Result<Vec<RequestRow>, sqlx::Error> {
    let mut qb = QueryBuilder::<Postgres>::new(ROW_SELECT);
    qb.push(" ORDER BY r.requested_at DESC, r.id DESC LIMIT ")
        .push_bind(limit);
    qb.build_query_as::<RequestRow>().fetch_all(pool).await
}

#[derive(sqlx::FromRow)]
pub struct WaitingOnHome {
    pub id: String,
    pub title: String,
    pub at: chrono::DateTime<chrono::Utc>,
}

/// Home shows pending ids and titles from the same bounded history as the full inbox, and
/// Singularr's own requests that wait for the owner.
pub async fn waiting_on_home(pool: &PgPool, limit: i64) -> Result<Vec<WaitingOnHome>, sqlx::Error> {
    sqlx::query_as(concat!(
        "SELECT 'r-' || r.id AS id, coalesce(m.title, t.title, 'Unknown title') AS title, r.requested_at AS at
         FROM (SELECT id, seerr_id, kind, tmdb_id, title_id, requested_at, request_status FROM requests
               ORDER BY requested_at DESC, id DESC LIMIT $1) r
         LEFT JOIN request_media m ON m.kind = r.kind AND m.tmdb_id = r.tmdb_id
         LEFT JOIN titles t ON t.id = r.title_id
         WHERE r.request_status = 'pending' AND ",
        not_moved!(),
        " UNION ALL
         SELECT 'native-' || i.id, coalesce(i.title, 'Unknown title'), i.created_at
         FROM request_intents i JOIN native_request_states n ON n.id = i.id
         WHERE ",
        own_waiting!(),
        " ORDER BY at DESC, id DESC LIMIT $1"
    ))
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// An account of a request site, by its display name.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct SiteAccount {
    pub seerr_user_id: i64,
    pub display_name: String,
    pub is_owner: bool,
}

/// Requester totals cover the same visible history as a filtered inbox window.
pub async fn directory(
    pool: &PgPool,
    site: &str,
    episodes_visible: bool,
    person: Option<i64>,
) -> Result<Vec<(i64, String, bool, i64)>, sqlx::Error> {
    sqlx::query_as(concat!(
        include_str!("connected/inbox.sql"),
        ", recent AS (
             SELECT requested_by_id, requested_by, requested_at, r.id FROM requests r
             WHERE NOT EXISTS (SELECT FROM connected c WHERE c.synced_id=r.id)
               AND NOT EXISTS (SELECT FROM moved m WHERE m.request_id=r.seerr_id)
             UNION ALL
             SELECT person_id,person,at,-id FROM connected
             UNION ALL
             SELECT i.seerr_user_id,i.display_name,i.created_at,-i.id FROM request_intents i
             WHERE $1 AND i.tmdb_id>0 AND i.seerr_user_id IS NOT NULL
               AND ((i.episode_number>0 AND i.seasons[1]>=0
                     AND EXISTS (SELECT FROM episode_fulfillment_facts f WHERE f.id=i.id))
                    OR (i.kind IN ('movie','show') AND EXISTS
                        (SELECT FROM native_request_states n WHERE n.id=i.id)))
         ), counts AS (
             SELECT requested_by_id AS id, count(*) AS total,
                    (array_agg(requested_by ORDER BY requested_at DESC, id DESC))[1] AS name
             FROM recent WHERE requested_by_id IS NOT NULL
               AND ($3::bigint IS NULL OR requested_by_id=$3) GROUP BY requested_by_id
         ), accounts AS (
             SELECT seerr_user_id, display_name, is_owner FROM seerr_users WHERE site=$2
               AND ($3::bigint IS NULL OR seerr_user_id=$3)
         )
         SELECT COALESCE(a.seerr_user_id,c.id), COALESCE(a.display_name,c.name),
                COALESCE(a.is_owner,false), COALESCE(c.total,0)
         FROM accounts a FULL JOIN counts c ON a.seerr_user_id=c.id
         ORDER BY COALESCE(c.total,0) DESC, lower(COALESCE(a.display_name,c.name)), COALESCE(a.seerr_user_id,c.id)"
    ))
    .bind(episodes_visible).bind(site).bind(person).fetch_all(pool).await
}

/// The accounts of a request site, by name.
pub async fn site_accounts(pool: &PgPool, site: &str) -> Result<Vec<SiteAccount>, sqlx::Error> {
    sqlx::query_as::<_, SiteAccount>(
        "SELECT seerr_user_id, display_name, is_owner FROM seerr_users
         WHERE site = $1 ORDER BY lower(display_name), seerr_user_id",
    )
    .bind(site)
    .fetch_all(pool)
    .await
}

/// A title asked for, with what the site said of it.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct RecentTitle {
    pub kind: String,
    pub tmdb_id: i64,
    pub title: Option<String>,
    pub year: Option<i32>,
    pub poster_path: Option<String>,
    pub requested_at: DateTime<Utc>,
}

/// The titles asked for most recently, each once, the newest request first.
pub async fn recent_titles(pool: &PgPool, limit: i64) -> Result<Vec<RecentTitle>, sqlx::Error> {
    sqlx::query_as::<_, RecentTitle>(
        "SELECT kind, tmdb_id, title, year, poster_path, requested_at FROM (
            SELECT DISTINCT ON (r.kind, r.tmdb_id) r.kind, r.tmdb_id, m.title, m.year,
                   m.poster_path, r.requested_at
            FROM requests r
            LEFT JOIN request_media m ON m.kind = r.kind AND m.tmdb_id = r.tmdb_id
            WHERE r.tmdb_id IS NOT NULL
            ORDER BY r.kind, r.tmdb_id, r.requested_at DESC
         ) x
         ORDER BY requested_at DESC, tmdb_id LIMIT $1",
    )
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// The requests that wait for the owner, in Seerr and here.
pub async fn pending_count(pool: &PgPool) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar::<_, i64>(concat!(
        "SELECT (SELECT count(*) FROM requests r WHERE r.status = 'pending' AND ",
        not_moved!(),
        ") + (SELECT count(*) FROM request_intents i JOIN native_request_states n ON n.id = i.id
              WHERE ",
        own_waiting!(),
        ")"
    ))
    .fetch_one(pool)
    .await
}

/// Whether new requests are Singularr's alone: the switch of the request site.
pub async fn taken_here(pool: &PgPool) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT singularr_only FROM request_portal_policy")
        .fetch_one(pool)
        .await
}

// The sync's writes ---------------------------------------------------------------------------

/// Every stored request of one site.
pub async fn stored(
    conn: &mut PgConnection,
    site: &str,
) -> Result<Vec<StoredRequest>, sqlx::Error> {
    let mut qb = QueryBuilder::<Postgres>::new(STORED_SELECT);
    qb.push(" WHERE r.site = ").push_bind(site.to_string());
    qb.build_query_as::<StoredRequest>().fetch_all(conn).await
}

pub async fn insert(conn: &mut PgConnection, f: &RequestFacts) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar::<_, i64>(
        "INSERT INTO requests (site, seerr_id, kind, tmdb_id, tvdb_id, is_4k, request_status,
                               media_status, status, requested_by, requested_by_id, requested_at,
                               seerr_updated_at, seasons, title_id)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15)
         RETURNING id",
    )
    .bind(&f.site)
    .bind(f.seerr_id)
    .bind(&f.kind)
    .bind(f.tmdb_id)
    .bind(f.tvdb_id)
    .bind(f.is_4k)
    .bind(&f.request_status)
    .bind(&f.media_status)
    .bind(&f.status)
    .bind(&f.requested_by)
    .bind(f.requested_by_id)
    .bind(f.requested_at)
    .bind(f.seerr_updated_at)
    .bind(f.seasons.as_slice())
    .bind(f.title_id)
    .fetch_one(conn)
    .await
}

pub async fn update(conn: &mut PgConnection, id: i64, f: &RequestFacts) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE requests SET kind = $2, tmdb_id = $3, tvdb_id = $4, is_4k = $5,
                request_status = $6, media_status = $7, status = $8, requested_by = $9,
                requested_by_id = $10, requested_at = $11, seerr_updated_at = $12, seasons = $13,
                title_id = $14, updated_at = now()
         WHERE id = $1",
    )
    .bind(id)
    .bind(&f.kind)
    .bind(f.tmdb_id)
    .bind(f.tvdb_id)
    .bind(f.is_4k)
    .bind(&f.request_status)
    .bind(&f.media_status)
    .bind(&f.status)
    .bind(&f.requested_by)
    .bind(f.requested_by_id)
    .bind(f.requested_at)
    .bind(f.seerr_updated_at)
    .bind(f.seasons.as_slice())
    .bind(f.title_id)
    .execute(conn)
    .await
    .map(|_| ())
}

pub async fn delete(conn: &mut PgConnection, id: i64) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM requests WHERE id = $1")
        .bind(id)
        .execute(conn)
        .await
        .map(|_| ())
}

// The title cache ----------------------------------------------------------------------------

/// The titles that need no lookup: looked up, or failed less than a day ago. Kind and TMDB id.
pub async fn known_media(pool: &PgPool) -> Result<Vec<(String, i64)>, sqlx::Error> {
    sqlx::query_as::<_, (String, i64)>(
        "SELECT kind, tmdb_id FROM request_media
         WHERE lookup_error IS NULL OR looked_up_at > now() - interval '1 day'",
    )
    .fetch_all(pool)
    .await
}

/// What a lookup found, or why it found nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MediaWrite<'a> {
    pub title: Option<&'a str>,
    pub year: Option<i32>,
    pub poster_path: Option<&'a str>,
    pub backdrop_path: Option<&'a str>,
    pub tvdb_id: Option<i64>,
    pub error: Option<&'a str>,
}

pub async fn upsert_media(
    pool: &PgPool,
    kind: &str,
    tmdb_id: i64,
    m: &MediaWrite<'_>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO request_media (kind, tmdb_id, title, year, poster_path, backdrop_path, tvdb_id,
                                   lookup_error, looked_up_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, now())
         ON CONFLICT (kind, tmdb_id) DO UPDATE SET
             title = COALESCE(EXCLUDED.title, request_media.title),
             year = COALESCE(EXCLUDED.year, request_media.year),
             poster_path = COALESCE(EXCLUDED.poster_path, request_media.poster_path),
             backdrop_path = COALESCE(EXCLUDED.backdrop_path, request_media.backdrop_path),
             tvdb_id = COALESCE(EXCLUDED.tvdb_id, request_media.tvdb_id),
             lookup_error = EXCLUDED.lookup_error, looked_up_at = now()",
    )
    .bind(kind)
    .bind(tmdb_id)
    .bind(m.title)
    .bind(m.year)
    .bind(m.poster_path)
    .bind(m.backdrop_path)
    .bind(m.tvdb_id)
    .bind(m.error)
    .execute(pool)
    .await
    .map(|_| ())
}

/// The looked-up titles for these TMDB ids: kind, TMDB id, title.
pub async fn media_titles<'e>(
    db: impl sqlx::PgExecutor<'e>,
    tmdb_ids: &[i64],
) -> Result<Vec<(String, i64, Option<String>)>, sqlx::Error> {
    if tmdb_ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as::<_, (String, i64, Option<String>)>(
        "SELECT kind, tmdb_id, title FROM request_media WHERE tmdb_id = ANY($1)",
    )
    .bind(tmdb_ids.to_vec())
    .fetch_all(db)
    .await
}

/// Titles still waiting for a lookup.
pub async fn unknown_titles(pool: &PgPool) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar::<_, i64>(
        "SELECT count(DISTINCT (r.kind, r.tmdb_id)) FROM requests r
         LEFT JOIN request_media m ON m.kind = r.kind AND m.tmdb_id = r.tmdb_id
         WHERE r.tmdb_id IS NOT NULL AND m.title IS NULL",
    )
    .fetch_one(pool)
    .await
}

// The full process's side of Singularr Requests ---------------------------------------------------

/// One Seerr account as it is stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeerrUserWrite {
    pub seerr_user_id: i64,
    pub display_name: String,
    pub plex_id: Option<i64>,
    pub plex_username: Option<String>,
    pub user_type: Option<i32>,
    pub is_owner: bool,
}

/// Write a site's accounts, each under a savepoint: an account the database refuses is skipped
/// and the others are written. Returns (written, refused).
pub async fn write_seerr_users(
    conn: &mut PgConnection,
    site: &str,
    users: &[SeerrUserWrite],
) -> Result<(usize, usize), sqlx::Error> {
    let (mut written, mut skipped) = (0, 0);
    for u in users {
        let mut point = conn.begin().await?;
        // The removal trigger locks the previous viewer. A new or
        // reassigned account must also wait for that viewer's submission.
        if site == "plex"
            && let Some(viewer) = u.plex_id.filter(|id| *id > 0)
        {
            sqlx::query(
                "SELECT lock_request_viewer($1) WHERE NOT EXISTS
                 (SELECT FROM seerr_users WHERE site='plex' AND plex_id=$1 AND seerr_user_id=$2)",
            )
            .bind(viewer)
            .bind(u.seerr_user_id)
            .execute(&mut *point)
            .await?;
        }
        let upsert = sqlx::query(
            "INSERT INTO seerr_users (site, seerr_user_id, display_name, plex_id, plex_username,
                                      user_type, is_owner, synced_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, now())
             ON CONFLICT (site, seerr_user_id) DO UPDATE SET
                 display_name = EXCLUDED.display_name, plex_id = EXCLUDED.plex_id,
                 plex_username = EXCLUDED.plex_username,
                 user_type = EXCLUDED.user_type,
                 is_owner = EXCLUDED.is_owner, synced_at = now()",
        )
        .bind(site)
        .bind(u.seerr_user_id)
        .bind(&u.display_name)
        .bind(u.plex_id)
        .bind(&u.plex_username)
        .bind(u.user_type)
        .bind(u.is_owner)
        .execute(&mut *point)
        .await;
        match upsert {
            Ok(_) => {
                point.commit().await?;
                written += 1;
            }
            Err(e) if refused(&e) => {
                tracing::warn!(account = u.seerr_user_id, error = %e, "an account the database refused is skipped");
                point.rollback().await?;
                skipped += 1;
            }
            Err(e) => return Err(e),
        }
    }
    Ok((written, skipped))
}

/// The Seerr ids of a site's stored accounts.
pub async fn seerr_user_ids(conn: &mut PgConnection, site: &str) -> Result<Vec<i64>, sqlx::Error> {
    sqlx::query_scalar("SELECT seerr_user_id FROM seerr_users WHERE site = $1")
        .bind(site)
        .fetch_all(conn)
        .await
}

/// An account removed from a site's accounts: who it was, and what became of its portal access
/// (`portal_access`): `ended` with it, `kept` by the owner's grant of its Plex account, or `none`
/// when it had none (no Plex account).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct RemovedAccount {
    pub seerr_user_id: i64,
    pub display_name: String,
    pub portal_access: String,
}

/// Remove these accounts of a site; returns them by id. Their portal sessions end with them
/// (the trigger `end_removed_viewer_sessions`), unless the owner admitted the Plex account on its
/// own.
pub async fn remove_seerr_users(
    conn: &mut PgConnection,
    site: &str,
    seerr_user_ids: &[i64],
) -> Result<Vec<RemovedAccount>, sqlx::Error> {
    if seerr_user_ids.is_empty() {
        return Ok(Vec::new());
    }
    // As the trigger decides: a Plex account of the request site keeps its sessions only by
    // the owner's grant.
    let mut removed: Vec<RemovedAccount> = sqlx::query_as(
        "DELETE FROM seerr_users u WHERE u.site = $1 AND u.seerr_user_id = ANY($2)
         RETURNING u.seerr_user_id, u.display_name,
             CASE WHEN u.site <> 'plex' OR u.plex_id IS NULL THEN 'none'
                  WHEN EXISTS (SELECT FROM request_viewer_grants g
                               WHERE g.plex_account_id = u.plex_id AND g.allowed) THEN 'kept'
                  ELSE 'ended' END AS portal_access",
    )
    .bind(site)
    .bind(seerr_user_ids)
    .fetch_all(conn)
    .await?;
    removed.sort_by_key(|a| a.seerr_user_id);
    Ok(removed)
}

/// Whether requests are Singularr's: it takes the new ones alone, or Seerr's were copied and not
/// given back. What Seerr knew is then part of this household's history.
pub async fn taken_over(conn: &mut PgConnection) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT coalesce((SELECT singularr_only FROM request_portal_policy), false)
             OR EXISTS (SELECT FROM seerr_transfers WHERE reverted_revision IS NULL)",
    )
    .fetch_one(conn)
    .await
}

/// Seerr is gone and its requests stay as history. One that goes on as Singularr's own is only that
/// one; one that was still open there and has no file here ends: nobody works on it, and it can be
/// asked for again. Returns how many ended. A Seerr that is connected again is read anew.
pub async fn close_site(conn: &mut PgConnection, site: &str) -> Result<u64, sqlx::Error> {
    sqlx::query("DELETE FROM request_site_reads WHERE site = $1")
        .bind(site)
        .execute(&mut *conn)
        .await?;
    sqlx::query(sqlx::AssertSqlSafe(concat!(
        "DELETE FROM requests r WHERE r.site = $1 AND NOT (",
        not_moved!(),
        ")"
    )))
    .bind(site)
    .execute(&mut *conn)
    .await?;
    history_held(&mut *conn).await?;
    Ok(sqlx::query(
        "UPDATE requests SET request_status = 'withdrawn', status = 'declined', updated_at = now()
         WHERE site = $1 AND (request_status = 'pending'
             OR (request_status = 'approved' AND media_status <> 'available'))",
    )
    .bind(site)
    .execute(&mut *conn)
    .await?
    .rows_affected())
}

/// Keep the history of a Seerr that is gone true to the library: what was asked for is available
/// while a file of it is here. No service says so any more.
pub async fn history_held(conn: &mut PgConnection) -> Result<u64, sqlx::Error> {
    Ok(sqlx::query(
        "WITH history AS (
             SELECT r.id, r.kind, r.is_4k, r.seasons, r.request_status, r.media_status, t.id AS title_id
             FROM requests r LEFT JOIN LATERAL (
                 SELECT t.id FROM titles t WHERE t.kind = r.kind AND t.tmdb_id = r.tmdb_id
                 ORDER BY t.id LIMIT 1) t ON true
             WHERE r.request_status IN ('pending', 'approved', 'completed')
               AND NOT EXISTS (SELECT FROM request_site_reads s WHERE s.site = r.site)
         ), held AS (
             SELECT h.*, h.title_id IS NOT NULL AND CASE
                 WHEN EXISTS (SELECT FROM copies c WHERE c.title_id = h.title_id) THEN
                     h.kind = 'movie' OR cardinality(h.seasons) = 0 OR EXISTS (
                         SELECT FROM copies c WHERE c.title_id = h.title_id
                           AND c.season_number = ANY(h.seasons))
                 ELSE EXISTS (SELECT FROM title_server s WHERE s.title_id = h.title_id)
                 END AS here
             FROM history h
         ), said AS (
             SELECT h.id, h.title_id, 'completed' AS request,
                    CASE WHEN NOT h.here THEN 'deleted'
                         WHEN h.media_status = 'partially_available' THEN h.media_status
                         ELSE 'available' END AS media,
                    CASE WHEN h.here THEN 'available' ELSE 'removed' END AS word
             FROM held h
             -- A file in HD says nothing of a request in 4K.
             WHERE h.request_status = 'completed' OR h.media_status = 'available'
                OR (h.here AND NOT h.is_4k)
         )
         UPDATE requests r SET request_status = s.request, media_status = s.media, status = s.word,
                title_id = s.title_id, updated_at = now()
         FROM said s WHERE r.id = s.id
           AND (r.request_status, r.media_status, r.status, r.title_id)
               IS DISTINCT FROM (s.request, s.media, s.word, s.title_id)",
    )
    .execute(conn)
    .await?
    .rows_affected())
}

/// Remove the requests and accounts of request sites other than `keep` (all of them when no
/// Seerr integration is configured). Returns how many requests went, and each account that went
/// with its site, as [`remove_seerr_users`] removes it.
pub async fn prune_sites(
    conn: &mut PgConnection,
    keep: Option<&str>,
) -> Result<(u64, Vec<(String, RemovedAccount)>), sqlx::Error> {
    let requests = sqlx::query("DELETE FROM requests WHERE $1::text IS NULL OR site <> $1")
        .bind(keep)
        .execute(&mut *conn)
        .await?
        .rows_affected();
    let sites: Vec<(String, Vec<i64>)> = sqlx::query_as(
        "SELECT site, array_agg(seerr_user_id ORDER BY seerr_user_id) FROM seerr_users
         WHERE $1::text IS NULL OR site <> $1 GROUP BY site ORDER BY site",
    )
    .bind(keep)
    .fetch_all(&mut *conn)
    .await?;
    let mut accounts = Vec::new();
    for (site, ids) in sites {
        let removed = remove_seerr_users(&mut *conn, &site, &ids).await?;
        accounts.extend(removed.into_iter().map(|a| (site.clone(), a)));
    }
    // A site whose rows went is read again from nothing: that read is a first read.
    sqlx::query("DELETE FROM request_site_reads WHERE $1::text IS NULL OR site <> $1")
        .bind(keep)
        .execute(&mut *conn)
        .await?;
    Ok((requests, accounts))
}

/// One account of a site with what it asked for, for the People list. No address is stored.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct AccountRow {
    pub seerr_user_id: i64,
    pub display_name: String,
    pub plex_id: Option<i64>,
    pub user_type: Option<i32>,
    pub is_owner: bool,
    pub requests: i64,
    pub last_request: Option<DateTime<Utc>>,
    /// The newest sign-in on Singularr Requests.
    pub last_sign_in: Option<DateTime<Utc>>,
}

/// Every account of a site: the owner's first, then by name.
pub async fn accounts(pool: &PgPool, site: &str) -> Result<Vec<AccountRow>, sqlx::Error> {
    sqlx::query_as::<_, AccountRow>(
        "SELECT u.seerr_user_id, u.display_name, u.plex_id, u.user_type, u.is_owner,
                (SELECT count(*) FROM requests r
                 WHERE r.site = u.site AND r.requested_by_id = u.seerr_user_id)::bigint AS requests,
                (SELECT max(r.requested_at) FROM requests r
                 WHERE r.site = u.site AND r.requested_by_id = u.seerr_user_id) AS last_request,
                (SELECT max(s.created_at) FROM request_sessions s
                 WHERE s.site = u.site AND s.seerr_user_id = u.seerr_user_id) AS last_sign_in
         FROM seerr_users u
         WHERE u.site = $1
         ORDER BY u.is_owner DESC, lower(u.display_name), u.seerr_user_id",
    )
    .bind(site)
    .fetch_all(pool)
    .await
}

/// One title of a discover list, to store.
#[derive(Debug, Clone, PartialEq)]
pub struct DiscoverWrite {
    pub rating_votes: Option<i64>,
    pub kind: String,
    pub tmdb_id: i64,
    pub title: String,
    pub year: Option<i32>,
    pub overview: Option<String>,
    pub rating: Option<f64>,
    pub poster_path: Option<String>,
    pub backdrop_path: Option<String>,
}

/// Replace one stored discover list, read from `via` (`seerr` or `tmdb`).
pub async fn replace_discover(
    conn: &mut PgConnection,
    list: &str,
    via: &str,
    items: &[DiscoverWrite],
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM discover_items WHERE list = $1")
        .bind(list)
        .execute(&mut *conn)
        .await?;
    for (position, item) in items.iter().enumerate() {
        sqlx::query(
            "INSERT INTO discover_items (list, position, kind, tmdb_id, title, year, overview,
                                         rating, poster_path, backdrop_path, rating_votes, via, fetched_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, now())",
        )
        .bind(list)
        .bind(i32::try_from(position).unwrap_or(i32::MAX))
        .bind(&item.kind)
        .bind(item.tmdb_id)
        .bind(&item.title)
        .bind(item.year)
        .bind(&item.overview)
        .bind(item.rating)
        .bind(&item.poster_path)
        .bind(&item.backdrop_path)
        .bind(item.rating_votes)
        .bind(via)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// The request rules and the owner face's address, as the face reads them.
pub async fn write_face_settings(
    pool: &PgPool,
    max_seasons: i32,
    gated_sites: &[String],
    owner_url: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO face_settings (id, max_seasons, gated_sites, owner_url, updated_at)
         VALUES (1, $1, $2, $3, now())
         ON CONFLICT (id) DO UPDATE SET max_seasons = EXCLUDED.max_seasons,
             gated_sites = EXCLUDED.gated_sites, owner_url = EXCLUDED.owner_url, updated_at = now()",
    )
    .bind(max_seasons)
    .bind(gated_sites)
    .bind(owner_url)
    .execute(pool)
    .await
    .map(|_| ())
}

const INTENT_SELECT: &str = "SELECT id, site, display_name AS requested_by, seerr_user_id, kind, is_4k,
        tmdb_id, seasons, episode_number, title, year, created_at AS asked_at, state, processed_at, preferred_edition,
        CASE WHEN jsonb_typeof(outcome) = 'object' THEN outcome - '_delivery' - 'policy' ELSE outcome END AS outcome,
        (SELECT f.state FROM episode_fulfillment_facts f WHERE f.id=request_intents.id
           AND NOT EXISTS(SELECT FROM request_withdrawals w WHERE w.intent_id=f.id)) AS episode_state,
        EXISTS(SELECT FROM request_withdrawals w WHERE w.intent_id=request_intents.id) AS withdrawn,
        (SELECT m.status FROM native_request_states m WHERE m.id=request_intents.id) AS native_state,
        (SELECT m.reason FROM native_request_states m WHERE m.id=request_intents.id) AS native_reason,
        (SELECT m.seasons FROM native_request_states m WHERE m.id=request_intents.id) AS native_seasons
     FROM request_intents";

/// One intent, read in the caller's transaction.
pub(super) async fn intent_on(
    conn: &mut PgConnection,
    id: i64,
) -> Result<Option<RequestIntent>, sqlx::Error> {
    let mut qb = QueryBuilder::<Postgres>::new(INTENT_SELECT);
    qb.push(" WHERE id=").push_bind(id);
    qb.build_query_as().fetch_optional(conn).await
}

pub(super) async fn intent(pool: &PgPool, id: i64) -> Result<Option<RequestIntent>, sqlx::Error> {
    let mut qb = QueryBuilder::<Postgres>::new(INTENT_SELECT);
    qb.push(" WHERE id=").push_bind(id);
    qb.build_query_as().fetch_optional(pool).await
}

/// Intents not picked up yet, oldest first.
pub async fn new_intents(pool: &PgPool, limit: i64) -> Result<Vec<RequestIntent>, sqlx::Error> {
    let mut qb = QueryBuilder::<Postgres>::new(INTENT_SELECT);
    qb.push(" WHERE state = 'new' ORDER BY id LIMIT ")
        .push_bind(limit);
    qb.build_query_as::<RequestIntent>().fetch_all(pool).await
}

/// The intents not picked up yet after `after`, oldest first: each id with its viewer's Plex
/// account. Each is read on its own ([`intent`]), so one that cannot be read stops no other.
pub(super) async fn new_intent_ids(
    pool: &PgPool,
    after: Option<(DateTime<Utc>, i64)>,
    limit: i64,
) -> Result<Vec<(i64, i64, DateTime<Utc>)>, sqlx::Error> {
    // Sequence values are allocated before the viewer lock, so an
    // earlier receipt can have a higher id. Use the trigger's ordering.
    sqlx::query_as(
        "SELECT id, plex_account_id, created_at FROM request_intents
         WHERE state='new' AND ($1::timestamptz IS NULL OR (created_at,id)>($1,$2))
         ORDER BY created_at,id LIMIT $3",
    )
    .bind(after.map(|p| p.0))
    .bind(after.map(|p| p.1))
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// Bound every lock wait of the transaction to `wait`: a portal transaction that holds a
/// viewer's lock, or a row of that viewer's intents, holds the worker that long at most (the
/// statement then fails with 55P03). The journal's own lock keeps its wait.
pub async fn bound_lock_waits(
    conn: &mut PgConnection,
    wait: std::time::Duration,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT set_config('lock_timeout', $1, true)")
        .bind(format!("{}ms", wait.as_millis().max(1)))
        .execute(conn)
        .await
        .map(|_| ())
}

/// Set an intent that cannot be read failed, with its outcome; its seasons keep what is a
/// season, so it reads again. Only an intent still `new` changes; returns whether it did.
pub async fn fail_intent(
    conn: &mut PgConnection,
    id: i64,
    outcome: &serde_json::Value,
) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query(
        "UPDATE request_intents SET state = 'failed', outcome = $2, processed_at = now(),
                seasons = ARRAY(SELECT s FROM unnest(seasons) s WHERE s >= 0)
         WHERE id = $1 AND state = 'new'",
    )
    .bind(id)
    .bind(Json(outcome))
    .execute(conn)
    .await?
    .rows_affected()
        == 1)
}

/// Compare the original requester with the portal's current account selection.
/// This is a preview at intake, never permission to dispatch a request later.
pub(super) async fn connected_requester_matches(
    conn: &mut PgConnection,
    intent: &RequestIntent,
) -> Result<bool, sqlx::Error> {
    // Show intake already holds this viewer lock. Take it for movies too,
    // then read admission in a fresh statement after any pending change.
    if intent.kind != "show" {
        sqlx::query(
            "SELECT lock_request_viewer(plex_account_id) FROM request_intents WHERE id = $1",
        )
        .bind(intent.id)
        .execute(&mut *conn)
        .await?;
    }
    sqlx::query_scalar(
        "SELECT EXISTS (
            SELECT FROM request_intents i
            JOIN request_viewer_access a USING (plex_account_id)
            WHERE i.id = $1 AND i.site = 'plex' AND a.allowed
              AND i.seerr_user_id = $2 AND a.seerr_user_id = i.seerr_user_id
        )",
    )
    .bind(intent.id)
    .bind(intent.seerr_user_id)
    .fetch_one(conn)
    .await
}

/// Settle a viewer's outstanding receipts for this show through the selected one. Both
/// scheduled intake and an immediate owner approval take the same lock as portal inserts.
pub(super) async fn pending_show_through(
    conn: &mut PgConnection,
    intent: &RequestIntent,
) -> Result<Vec<RequestIntent>, sqlx::Error> {
    sqlx::query("SELECT lock_request_viewer(plex_account_id) FROM request_intents WHERE id = $1")
        .bind(intent.id)
        .execute(&mut *conn)
        .await?;
    let mut qb = QueryBuilder::<Postgres>::new(INTENT_SELECT);
    qb.push(" WHERE state = 'new' AND kind = 'show' AND NOT is_4k AND tmdb_id = ")
        .push_bind(intent.tmdb_id)
        .push(" AND plex_account_id = (SELECT plex_account_id FROM request_intents WHERE id = ")
        .push_bind(intent.id)
        .push(" AND state = 'new') AND (created_at, id) <= (")
        .push_bind(intent.asked_at)
        .push(", ")
        .push_bind(intent.id)
        .push(") ORDER BY created_at, id");
    qb.build_query_as().fetch_all(conn).await
}

/// Parallel submissions across different titles share one allowance. For a policy receipt
/// settle all earlier Singularr rows of the same kind before deciding it, in receipt order.
pub(super) async fn policy_queue(
    conn: &mut PgConnection,
    intent: &RequestIntent,
) -> Result<Option<Vec<RequestIntent>>, sqlx::Error> {
    let enabled: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM request_intents i
           JOIN request_intents e USING(plex_account_id,kind)
           JOIN request_approval_versions v ON v.revision=e.approval_revision
           WHERE i.id=$1 AND v.enabled AND e.state='new' AND e.seerr_user_id IS NULL
             AND (e.created_at,e.id)<=(i.created_at,i.id))",
    )
    .bind(intent.id)
    .fetch_one(&mut *conn)
    .await?;
    if !enabled {
        return Ok(None);
    }
    // A linked request has its own preparation and delivery. Never have that path
    // settle an earlier local policy receipt out of order. The worker visits it first.
    if intent.seerr_user_id.is_some() {
        return Ok(Some(Vec::new()));
    }
    sqlx::query("SELECT lock_request_viewer(plex_account_id) FROM request_intents WHERE id=$1")
        .bind(intent.id)
        .execute(&mut *conn)
        .await?;
    let mut qb = QueryBuilder::<Postgres>::new(INTENT_SELECT);
    qb.push(" WHERE state='new' AND seerr_user_id IS NULL AND kind=").push_bind(&intent.kind)
        .push(" AND plex_account_id=(SELECT plex_account_id FROM request_intents WHERE state='new' AND id=")
        .push_bind(intent.id).push(") AND (created_at,id)<=(").push_bind(intent.asked_at)
        .push(",").push_bind(intent.id).push(") ORDER BY created_at,id");
    qb.build_query_as().fetch_all(conn).await.map(Some)
}

pub(super) async fn held_policy_seasons(
    conn: &mut PgConnection,
    id: i64,
) -> Result<Vec<i32>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT DISTINCT h.season FROM request_intents i
         JOIN request_intents e USING(plex_account_id,tmdb_id,is_4k)
         CROSS JOIN LATERAL unnest(e.seasons) AS h(season)
         LEFT JOIN native_requests n ON n.intent_id=e.id
         WHERE i.id=$1 AND e.kind='show' AND e.seerr_user_id IS NULL
           AND (e.created_at,e.id)<(i.created_at,i.id) AND e.state='shadow'
           AND e.outcome->'gate'->>'result' IN ('approve','trim','exempt','not_gated')
           AND (e.outcome->'gate'->'approved') @> to_jsonb(ARRAY[h.season])
           AND n.state IS DISTINCT FROM 'declined'
           AND NOT EXISTS (SELECT FROM request_availability ra WHERE ra.intent_id=e.id
              AND ra.season=h.season AND ra.retired)
         UNION
         SELECT unnest(h.seasons) AS season FROM request_intents i
         JOIN seerr_transfer_reservations h USING(plex_account_id,tmdb_id,kind,is_4k)
         WHERE i.id=$1 AND i.approval_revision>=h.applied_revision
           AND (h.reverted_revision IS NULL OR i.approval_revision<h.reverted_revision)
           AND (h.released_revision IS NULL OR i.approval_revision<h.released_revision)
         ORDER BY season",
    )
    .bind(id)
    .fetch_all(conn)
    .await
}

/// Only accepted seasons occupy a slot. A trimmed receipt contributes its approved subset; one the
/// owner declined (a Native request, #66) none. Account identity comes from the receipt,
/// including when its connected mapping changed.
pub(super) async fn held_portal_seasons(
    conn: &mut PgConnection,
    id: i64,
) -> Result<Vec<i32>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT DISTINCT h.season FROM request_intents current
         JOIN request_intents earlier USING (plex_account_id, tmdb_id)
         CROSS JOIN LATERAL unnest(earlier.seasons) AS h(season)
         WHERE current.id = $1 AND earlier.kind = 'show' AND NOT earlier.is_4k
           AND (earlier.created_at, earlier.id) < (current.created_at, current.id)
           AND earlier.state = 'shadow'
           AND earlier.outcome -> 'gate' ->> 'result' IN ('approve', 'trim', 'exempt', 'not_gated')
           AND (earlier.outcome -> 'gate' -> 'approved') @> to_jsonb(ARRAY[h.season])
           AND NOT EXISTS (SELECT FROM request_availability ra WHERE ra.intent_id=earlier.id
              AND ra.season=h.season AND ra.retired)
           AND NOT EXISTS (SELECT FROM native_requests n
                           WHERE n.intent_id = earlier.id AND n.state = 'declined')
         ORDER BY h.season",
    )
    .bind(id)
    .fetch_all(conn)
    .await
}

/// Record what was made of an intent. Only an intent still `new` is changed; returns whether
/// it was.
pub async fn finish_intent(
    conn: &mut PgConnection,
    id: i64,
    state: &str,
    outcome: &serde_json::Value,
) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query(
        "UPDATE request_intents SET state = $2, outcome = $3, processed_at = now()
         WHERE id = $1 AND state = 'new'",
    )
    .bind(id)
    .bind(state)
    .bind(Json(outcome))
    .execute(conn)
    .await?
    .rows_affected()
        == 1)
}

/// Intents, newest first.
pub async fn list_intents(
    pool: &PgPool,
    state: Option<&str>,
    scope: Option<&str>,
    id: Option<i64>,
    paging: Paging,
) -> Result<(Vec<RequestIntent>, i64), sqlx::Error> {
    // `episode`: individual episodes; `native`: the requests fulfilled by Singularr Native.
    let scoped = match scope {
        Some("episode") => "episode_number IS NOT NULL",
        Some("native") => "id IN (SELECT id FROM native_request_states)",
        // Of these, the ones the owner has to decide.
        Some("waiting") => {
            "id IN (SELECT i.id FROM request_intents i JOIN native_request_states n ON n.id = i.id
                    WHERE n.status = 'requested' AND i.tmdb_id > 0 AND NOT EXISTS
                        (SELECT FROM request_withdrawals w WHERE w.intent_id = i.id))"
        }
        _ => "true",
    };
    let total: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT count(*) FROM request_intents WHERE ($1::text IS NULL OR state = $1) AND {scoped} AND ($2::bigint IS NULL OR id = $2)"
    )))
    .bind(state)
    .bind(id)
    .fetch_one(pool)
    .await?;
    let mut qb = QueryBuilder::<Postgres>::new(INTENT_SELECT);
    qb.push(" WHERE ").push(scoped);
    if let Some(id) = id {
        qb.push(" AND id = ").push_bind(id);
    }
    qb.push(" AND (");
    qb.push_bind(state.map(str::to_string))
        .push("::text IS NULL OR state = ")
        .push_bind(state.map(str::to_string))
        .push(") ORDER BY id DESC LIMIT ")
        .push_bind(paging.limit())
        .push(" OFFSET ")
        .push_bind(paging.offset());
    let rows = qb.build_query_as::<RequestIntent>().fetch_all(pool).await?;
    Ok((rows, total))
}

// The face's side: the `face_*` views and three inserts, as the portal's role ----------------------

/// A view the portal reads and the columns it reads there (in its statements' select lists,
/// filters and orders), or a table it inserts into and the columns it fills.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FaceGrant {
    pub relation: &'static str,
    pub columns: &'static str,
}

impl FaceGrant {
    /// `SELECT <columns> FROM <relation> <rest>`.
    fn select(&self, rest: &str) -> String {
        format!("SELECT {} FROM {} {rest}", self.columns, self.relation)
    }

    /// `INSERT INTO <relation> (<columns>) <rest>`.
    fn insert(&self, rest: &str) -> String {
        format!("INSERT INTO {} ({}) {rest}", self.relation, self.columns)
    }

    /// Each column, alone.
    pub fn each_column(&self) -> impl Iterator<Item = &'static str> {
        self.columns.split(',').map(str::trim)
    }
}

pub const FACE_SESSION: FaceGrant = FaceGrant {
    relation: "face_session",
    columns: "plex_account_id, display_name, site, seerr_user_id, expires_at, is_owner",
};
pub const FACE_ACCOUNT: FaceGrant = FaceGrant {
    relation: "face_account",
    columns: "plex_account_id, display_name, seerr_user_id, is_owner",
};
pub const FACE_AVAILABILITY: FaceGrant = FaceGrant {
    relation: "face_availability",
    columns: "kind, tmdb_id, state",
};
pub const FACE_SEASONS: FaceGrant = FaceGrant {
    relation: "face_seasons",
    columns: "season_number, state, tmdb_id",
};
pub const FACE_EPISODES: FaceGrant = FaceGrant {
    relation: "face_episodes",
    columns: "episode_number, tmdb_id, season_number",
};
pub const FACE_DISCOVER: FaceGrant = FaceGrant {
    relation: "face_discover",
    columns: "list, position, kind, tmdb_id, title, year, overview, rating, poster_path, backdrop_path, fetched_at, poster_hash, backdrop_hash",
};
pub const FACE_RATING_SOURCES: FaceGrant = FaceGrant {
    relation: "face_rating_sources",
    columns: "kind, tmdb_id, reading",
};
pub const FACE_RULES: FaceGrant = FaceGrant {
    relation: "face_rules",
    columns: "max_seasons, gated_sites, owner_url",
};
pub const FACE_MY_REQUESTS: FaceGrant = FaceGrant {
    relation: "face_my_requests",
    columns: "source, id, kind, tmdb_id, seasons, episode_number, title, year, asked_at, status, gate, gate_reason, poster_path, is_4k, needs_identity, native",
};
pub const REQUEST_INTENTS: FaceGrant = FaceGrant {
    relation: "request_intents",
    columns: "kind, tmdb_id, seasons, title, year, episode_number, episode_tmdb_id, episode_tvdb_id",
};
pub const REQUEST_SESSIONS: FaceGrant = FaceGrant {
    relation: "request_sessions",
    columns: "token_sha256, plex_account_id, expires_at, sign_in_sha256",
};

/// Every view the portal reads: the one list its statements below, its readiness
/// ([`face_ready`]), the role script's grants and the doctor's reading of the role
/// ([`role_state`]) are made from or checked against.
pub const FACE_READS: [FaceGrant; 20] = [
    FaceGrant {
        relation: "face_request_letters",
        columns: "public_key, shown, decisions, ready, tells_decisions, tells_ready",
    },
    FaceGrant {
        relation: "face_request_devices",
        columns: "id, name, mark, created_at, last_at, last_ok",
    },
    FaceGrant {
        relation: "face_push_key",
        columns: "public_key",
    },
    FaceGrant {
        relation: "face_watchlist",
        columns: "revision, movies, shows, follow_movies, follow_shows, baseline, seen, scan_offset, checked_at, last_result",
    },
    FaceGrant {
        relation: "face_request_issues",
        columns: "intent_id, category, resolved_at",
    },
    FaceGrant {
        relation: "face_request_decisions",
        columns: "intent_id, withdrawn, can_withdraw, verdict, charged, remaining, days, season_cap, preferred_edition, approved_edition, asked, kept",
    },
    FaceGrant {
        relation: "face_request_mail",
        columns: "id, verified, decisions, availability",
    },
    FaceGrant {
        relation: "face_request_updates",
        columns: "id, intent_id, stage, happened_at, kind, tmdb_id, title, is_4k, episode_number, seasons, kept, decision",
    },
    FaceGrant {
        relation: "face_target_parts",
        columns: "kind, tmdb_id, is_4k, season_number, episode_number",
    },
    FaceGrant {
        relation: "face_request_targets",
        columns: "kind, is_4k, revision, whole, episode",
    },
    FaceGrant {
        relation: "face_plex_enrollment",
        columns: "revision",
    },
    FACE_SESSION,
    FACE_ACCOUNT,
    FACE_AVAILABILITY,
    FACE_SEASONS,
    FACE_EPISODES,
    FACE_DISCOVER,
    FACE_RATING_SOURCES,
    FACE_RULES,
    FACE_MY_REQUESTS,
];

/// Every table the portal inserts into, each from a sequence `<table>_id_seq`.
pub const FACE_INSERTS: [FaceGrant; 8] = [
    FaceGrant {
        relation: "request_letter_choices",
        columns: "action, sealed, shown, origin, decisions, ready",
    },
    FaceGrant {
        relation: "request_device_choices",
        columns: "action, device, name, endpoint, p256dh, auth, origin",
    },
    FaceGrant {
        relation: "request_watchlist_choices",
        columns: "revision, command, items",
    },
    FaceGrant {
        relation: "request_issues",
        columns: "intent_id, category",
    },
    FaceGrant {
        relation: "request_withdrawals",
        columns: "intent_id",
    },
    REQUEST_INTENTS,
    REQUEST_SESSIONS,
    FaceGrant {
        relation: "request_mail_choices",
        columns: "recipient, proof, decisions, availability",
    },
];

/// The sign-out's function (migration 0062), the one function the portal calls.
pub const END_FACE_SESSION: &str = "public.end_face_session()";

/// The table of end markers, which the portal's role no longer inserts into.
const SESSION_ENDS: &str = "public.request_session_ends";

/// Begin a transaction that names the session: the views and the intent trigger read the
/// token from `marquee.session_token` and hash it themselves.
async fn as_session(
    pool: &PgPool,
    token: &str,
) -> Result<sqlx::Transaction<'static, Postgres>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    // Named by migration 0005 (its views read it); the name must not change.
    sqlx::query("SELECT set_config('marquee.session_token', $1, true)")
        .bind(token)
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

/// The live session of a token.
pub async fn face_session(pool: &PgPool, token: &str) -> Result<Option<FaceSession>, sqlx::Error> {
    let mut tx = as_session(pool, token).await?;
    let row = sqlx::query_as::<_, FaceSession>(sqlx::AssertSqlSafe(FACE_SESSION.select("")))
        .fetch_optional(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(row)
}

/// The owner can see native decisions and inherited access in the same list.
pub async fn portal_viewers(pool: &PgPool) -> Result<Vec<PortalViewer>, sqlx::Error> {
    sqlx::query_as(
        "SELECT a.plex_account_id, a.display_name, a.allowed, a.source,
                a.seerr_user_id IS NOT NULL AS seerr_linked,
                COALESCE(g.auto_approve, false) AS auto_approve
         FROM request_viewer_access a
         LEFT JOIN request_viewer_grants g ON g.plex_account_id = a.plex_account_id
         ORDER BY lower(a.display_name), a.plex_account_id",
    )
    .fetch_all(pool)
    .await
}

/// Keep an inherited viewer independently of Seerr. Recheck under the same account lock as
/// revocation and mirror removal. A stale confirmation must never overwrite a grant or block.
pub async fn retain_synced_viewer(
    pool: &PgPool,
    plex_account_id: i64,
) -> Result<Option<PortalViewer>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT lock_request_viewer($1)")
        .bind(plex_account_id)
        .execute(&mut *tx)
        .await?;
    let viewer = sqlx::query_as(
        "INSERT INTO request_viewer_grants (plex_account_id, display_name, allowed, generation, auto_approve)
         SELECT plex_account_id,
                CASE WHEN length(btrim(display_name)) BETWEEN 1 AND 120 AND display_name !~ '[[:cntrl:]@]'
                     THEN btrim(display_name) ELSE 'Plex account ' || plex_account_id::text END,
                true, 0, false
         FROM request_viewer_access WHERE plex_account_id = $1 AND allowed AND source = 'seerr'
         ON CONFLICT (plex_account_id) DO NOTHING
         RETURNING plex_account_id, display_name, allowed, 'native'::text AS source, auto_approve, true AS seerr_linked",
    )
    .bind(plex_account_id)
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(viewer)
}

/// An explicit block also suppresses inherited access. Each transition to blocked retires
/// all previously issued cookies, even if the same identity is admitted again.
pub async fn set_portal_viewer(
    pool: &PgPool,
    plex_account_id: i64,
    display_name: &str,
    allowed: bool,
) -> Result<PortalViewer, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT lock_request_viewer($1)")
        .bind(plex_account_id)
        .execute(&mut *tx)
        .await?;
    let viewer = sqlx::query_as(
        "INSERT INTO request_viewer_grants AS g (plex_account_id, display_name, allowed, generation)
         VALUES ($1, CASE WHEN $3 THEN $2 ELSE COALESCE(
             (SELECT display_name FROM request_viewer_access WHERE plex_account_id = $1
                AND length(btrim(display_name)) BETWEEN 1 AND 120 AND display_name !~ '[[:cntrl:]@]'), $2) END,
             $3, CASE WHEN $3 THEN 0 ELSE 1 END)
         ON CONFLICT (plex_account_id) DO UPDATE SET
             display_name = CASE WHEN EXCLUDED.allowed THEN EXCLUDED.display_name ELSE g.display_name END,
             generation = g.generation + (g.allowed AND NOT EXCLUDED.allowed)::integer,
             allowed = EXCLUDED.allowed
         RETURNING plex_account_id, display_name, allowed, 'native'::text AS source",
    )
    .bind(plex_account_id)
    .bind(display_name)
    .bind(allowed)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(viewer)
}

/// Approval is never a grant. Serialize with routing, household policy and account changes.
pub async fn change_individual_approval(
    pool: &PgPool,
    id: i64,
    value: bool,
) -> Result<Option<PortalViewer>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    bound_lock_waits(&mut tx, std::time::Duration::from_secs(3)).await?;
    sqlx::query("SELECT revision FROM request_portal_policy FOR SHARE")
        .execute(&mut *tx)
        .await?;
    sqlx::query("SELECT revision FROM request_approval_current FOR SHARE")
        .execute(&mut *tx)
        .await?;
    sqlx::query("SELECT lock_request_viewer($1)")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    let viewer=sqlx::query_as("UPDATE request_viewer_grants g SET auto_approve=$2
        FROM request_viewer_access a
        WHERE g.plex_account_id=$1 AND g.allowed AND a.plex_account_id=g.plex_account_id
        AND a.source='native' AND a.seerr_user_id IS NULL
        AND EXISTS(SELECT FROM request_approval_current JOIN request_approval_versions USING(revision) WHERE NOT enabled)
        RETURNING g.plex_account_id,g.display_name,g.allowed,a.source,false AS seerr_linked,g.auto_approve")
        .bind(id).bind(value).fetch_optional(&mut *tx).await?;
    tx.commit().await?;
    Ok(viewer)
}

/// Set a viewer's automatic approval: their Native requests are approved at once. Only a viewer
/// the owner admitted (a grant) takes it; false when there is none.
pub async fn set_auto_approve(
    pool: &PgPool,
    plex_account_id: i64,
    on: bool,
) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT lock_request_viewer($1)")
        .bind(plex_account_id)
        .execute(&mut *tx)
        .await?;
    let done = sqlx::query(
        "UPDATE request_viewer_grants SET auto_approve = $2 WHERE plex_account_id = $1",
    )
    .bind(plex_account_id)
    .bind(on)
    .execute(&mut *tx)
    .await?
    .rows_affected()
        == 1;
    tx.commit().await?;
    Ok(done)
}

/// Look up the single verified Plex identity for the portal's sign-in callback.
pub async fn face_account(
    pool: &PgPool,
    plex_account_id: i64,
) -> Result<Option<FaceAccount>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    // Named by migration 0005 (the face_account view reads it); the name must not change.
    sqlx::query("SELECT set_config('marquee.plex_account', $1, true)")
        .bind(plex_account_id.to_string())
        .execute(&mut *tx)
        .await?;
    let row = sqlx::query_as::<_, FaceAccount>(sqlx::AssertSqlSafe(FACE_ACCOUNT.select("")))
        .fetch_optional(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(row)
}

/// Start a viewer session without a sign-in: the insert of the previous release's portal. The
/// database rechecks admission and supplies the name and mapping. The tests make sessions with
/// it, also on that release's schema and role; the portal itself inserts through
/// [`start_session`], one of the statements of the one list.
pub async fn insert_session(
    pool: &PgPool,
    token_sha256: &str,
    plex_account_id: i64,
    expires_at: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO request_sessions (token_sha256, plex_account_id, expires_at)
         VALUES ($1, $2, $3)",
    )
    .bind(token_sha256)
    .bind(plex_account_id)
    .bind(expires_at)
    .execute(pool)
    .await
    .map(|_| ())
}

/// Start the session of a Plex sign-in. `sign_in_sha256` is the SHA-256 of that sign-in's client
/// identifier: a second session from the same sign-in is refused (23505, unique violation).
pub async fn start_session(
    pool: &PgPool,
    token_sha256: &str,
    plex_account_id: i64,
    expires_at: DateTime<Utc>,
    sign_in_sha256: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(sqlx::AssertSqlSafe(
        REQUEST_SESSIONS.insert("VALUES ($1, $2, $3, $4)"),
    ))
    .bind(token_sha256)
    .bind(plex_account_id)
    .bind(expires_at)
    .bind(sign_in_sha256)
    .execute(pool)
    .await
    .map(|_| ())
}

/// End the session of `token` (sign-out): true when one was ended now. A token of no session,
/// or of one that ended or expired, writes nothing (`end_face_session`, migration 0062).
pub async fn end_session(pool: &PgPool, token: &str) -> Result<bool, sqlx::Error> {
    let mut tx = as_session(pool, token).await?;
    let ended: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT {END_FACE_SESSION}")))
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(ended)
}

/// The state of each title, by kind and TMDB id: `available`, `processing` or `requested`.
/// A title with no row is not here.
pub async fn face_availability(
    pool: &PgPool,
    tmdb_ids: &[i64],
) -> Result<Vec<(String, i64, String)>, sqlx::Error> {
    if tmdb_ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as::<_, (String, i64, String)>(sqlx::AssertSqlSafe(
        FACE_AVAILABILITY.select("WHERE tmdb_id = ANY($1)"),
    ))
    .bind(tmdb_ids.to_vec())
    .fetch_all(pool)
    .await
}

/// The state of each season of a show that has one.
pub async fn face_seasons(pool: &PgPool, tmdb_id: i64) -> Result<Vec<(i32, String)>, sqlx::Error> {
    // The list's columns lead with the two read here; the tuple takes those.
    sqlx::query_as::<_, (i32, String)>(sqlx::AssertSqlSafe(
        FACE_SEASONS.select("WHERE tmdb_id = $1 ORDER BY season_number"),
    ))
    .bind(tmdb_id)
    .fetch_all(pool)
    .await
}

/// The viewer's own fulfillment stage takes precedence over general catalog inventory. A request
/// fulfilled by Singularr (#66) reads its own states too: Downloading, Declined by the owner (the
/// episode may be asked again) and Failed.
pub async fn face_episode_states(
    pool: &PgPool,
    token: &str,
    tmdb_id: i64,
    season: i32,
) -> Result<Vec<(i32, String)>, sqlx::Error> {
    let mut tx = as_session(pool, token).await?;
    // Columns of the two views as their entries in the one list name them.
    let rows = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "WITH mine AS (
             SELECT DISTINCT ON (episode_number) episode_number,
                    CASE WHEN needs_identity THEN 'needsIdentity'
                         WHEN status IN ('new','shadow') THEN 'recorded' ELSE status END AS state
             FROM {mine}
             WHERE tmdb_id=$1 AND NOT is_4k AND seasons=ARRAY[$2] AND source='intent' AND episode_number IS NOT NULL
               AND (status IN ('new','shadow','requested','approved','importing','awaitingPlex','available')
                    OR (native AND status IN ('downloading','declined','failed') AND gate IS NOT NULL))
               AND gate IS DISTINCT FROM 'decline'
             ORDER BY episode_number,id DESC
         ), held AS (
             SELECT DISTINCT episode_number FROM {held} WHERE tmdb_id=$1 AND season_number=$2
         )
         SELECT episode_number,coalesce(mine.state,'catalogOnly') FROM mine FULL JOIN held USING(episode_number)
         ORDER BY episode_number",
        mine = FACE_MY_REQUESTS.relation,
        held = FACE_EPISODES.relation,
    ))).bind(tmdb_id).bind(season).fetch_all(&mut *tx).await?;
    tx.commit().await?;
    Ok(rows)
}

/// Reserve one background batch per connector and interval, including manual job runs.
pub async fn claim_rating_batch(
    pool: &PgPool,
    site: &str,
    interval: i32,
) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query("INSERT INTO request_rating_windows (connector,next_batch_at)
                    VALUES ($1,now()+make_interval(secs => $2::int))
                    ON CONFLICT (connector) DO UPDATE SET next_batch_at=EXCLUDED.next_batch_at
                    WHERE request_rating_windows.next_batch_at <= now() AND request_rating_windows.blocked_until <= now()")
        .bind(site).bind(interval).execute(pool).await?.rows_affected() == 1)
}

/// Respect a ratings provider's deadline across scheduled work and title detail requests. The
/// wait is held to a day, and replaces the stored one: a later answer says when the site takes
/// reads again, sooner or later than the last.
pub async fn block_rating_site(pool: &PgPool, site: &str, seconds: i64) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO request_rating_windows (connector,blocked_until)
                 VALUES ($1,now()+(least(greatest($2::bigint,1),86400) * interval '1 second'))
                 ON CONFLICT (connector) DO UPDATE SET blocked_until=EXCLUDED.blocked_until",
    )
    .bind(site)
    .bind(seconds)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn claim_rating(
    pool: &PgPool,
    site: &str,
    kind: &str,
    tmdb: i64,
) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO request_rating_sets (connector,kind,tmdb_id,retry_at)
         SELECT $1,$2,$3,now()+interval '5 minutes' WHERE NOT EXISTS
           (SELECT 1 FROM request_rating_windows WHERE connector=$1 AND blocked_until>now())
         ON CONFLICT (kind,tmdb_id,connector) DO UPDATE SET retry_at=EXCLUDED.retry_at
         WHERE request_rating_sets.retry_at <= now() RETURNING retry_at",
    )
    .bind(site)
    .bind(kind)
    .bind(tmdb)
    .fetch_optional(pool)
    .await
}

pub async fn record_ratings(
    pool: &PgPool,
    site: &str,
    kind: &str,
    tmdb: i64,
    fence: DateTime<Utc>,
    readings: &[singularr_sdk::model::RatingSource],
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE request_rating_sets SET readings=$5, observed_at=now(), failures=0, error=NULL,
                 retry_at=now()+CASE WHEN $5='[]'::jsonb THEN interval '7 days' ELSE interval '1 day' END
                 WHERE connector=$1 AND kind=$2 AND tmdb_id=$3 AND retry_at=$4")
        .bind(site).bind(kind).bind(tmdb).bind(fence).bind(Json(readings)).execute(pool).await?;
    Ok(())
}

/// A failed read of a title's ratings: its short reason is kept. A read the site answered with
/// an error is the title's: it waits longer each time it fails in a row, 5 minutes, then an hour,
/// then a day. A read the site did not answer (`answered` false: no connection, none in time) is
/// no fault of the title: it counts no failure and the title waits 5 minutes. Returns the
/// failures in a row, `None` when another read claimed the title since.
pub async fn record_rating_failure(
    pool: &PgPool,
    site: &str,
    kind: &str,
    tmdb: i64,
    fence: DateTime<Utc>,
    reason: &str,
    answered: bool,
) -> Result<Option<i32>, sqlx::Error> {
    sqlx::query_scalar(
        "UPDATE request_rating_sets SET failures=failures+$6::int, error=left($5,200),
             retry_at=now()+CASE WHEN $6::int=0 THEN interval '5 minutes'
                                 WHEN failures>=2 THEN interval '1 day'
                                 WHEN failures=1 THEN interval '1 hour'
                                 ELSE interval '5 minutes' END
         WHERE connector=$1 AND kind=$2 AND tmdb_id=$3 AND retry_at=$4 RETURNING failures",
    )
    .bind(site)
    .bind(kind)
    .bind(tmdb)
    .bind(fence)
    .bind(reason)
    .bind(i32::from(answered))
    .fetch_optional(pool)
    .await
}

/// The titles whose ratings wait for their next read after a failed one, by the reason kept on
/// them, the most first: a connector's, among the titles its batches read (the catalog's and the
/// discover lists').
pub async fn waiting_ratings(pool: &PgPool, site: &str) -> Result<Vec<(String, i64)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT r.error, count(*) FROM request_rating_sets r
         WHERE r.connector=$1 AND r.error IS NOT NULL AND r.tmdb_id>0
           AND (EXISTS (SELECT FROM titles t WHERE t.kind=r.kind AND t.tmdb_id=r.tmdb_id)
                OR EXISTS (SELECT FROM discover_items d WHERE d.kind=r.kind AND d.tmdb_id=r.tmdb_id))
         GROUP BY r.error ORDER BY count(*) DESC, r.error",
    )
    .bind(site)
    .fetch_all(pool)
    .await
}

/// Each lane advances unseen gaps, due revisits, and unseen titles that already have an RT
/// critic score. Empty lanes and queues give their unused places back to the others.
pub async fn due_ratings(
    pool: &PgPool,
    site: &str,
    limit: i64,
) -> Result<Vec<(String, i64)>, sqlx::Error> {
    sqlx::query_as(include_str!("due_ratings.sql"))
        .bind(site)
        .bind(limit)
        .fetch_all(pool)
        .await
}

/// Source-labelled public metadata for exactly these (kind, TMDB) pairs.
pub async fn face_ratings(
    pool: &PgPool,
    keys: &[(String, i64)],
) -> Result<
    std::collections::HashMap<(String, i64), Vec<crate::metadata::record::RatingSource>>,
    sqlx::Error,
> {
    let mut result = std::collections::HashMap::new();
    if keys.is_empty() {
        return Ok(result);
    }
    let (kinds, ids): (Vec<_>, Vec<_>) = keys.iter().cloned().unzip();
    let rows: Vec<(String, i64, Json<crate::metadata::record::RatingSource>)> = sqlx::query_as(
        sqlx::AssertSqlSafe(format!(
            "SELECT r.kind, r.tmdb_id, r.reading FROM {} r JOIN
             (SELECT DISTINCT * FROM unnest($1::text[], $2::bigint[]) AS k(kind,tmdb_id)) k
             USING (kind,tmdb_id) WHERE r.tmdb_id=ANY($2) ORDER BY r.kind,r.tmdb_id,r.reading->>'source'",
            FACE_RATING_SOURCES.relation
        )),
    )
    .bind(kinds)
    .bind(ids)
    .fetch_all(pool)
    .await?;
    for (kind, id, Json(mut reading)) in rows {
        reading.url = reading.publisher_url();
        result
            .entry((kind, id))
            .or_insert_with(Vec::new)
            .push(reading);
    }
    Ok(result)
}

/// One bounded read for the page. Never project private title metadata,
/// manager ids or file locations into the Requests service.
pub async fn face_artwork(
    pool: &PgPool,
    ids: &[i64],
) -> Result<crate::metadata::tmdb::ViewerArtwork, sqlx::Error> {
    use crate::metadata::tmdb::ViewerArtwork;
    if ids.is_empty() || ids.len() > 250 {
        return Ok(ViewerArtwork::default());
    }
    let rows = sqlx::query_as::<
        _,
        (
            String,
            i64,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
        ),
    >(
        "SELECT DISTINCT kind, tmdb_id, poster_path, poster_hash, backdrop_path, backdrop_hash
         FROM face_discover WHERE tmdb_id=ANY($1) AND tmdb_id>0
          AND (poster_hash IS NOT NULL OR backdrop_hash IS NOT NULL) LIMIT 250",
    )
    .bind(ids)
    .fetch_all(pool)
    .await?;
    let mut images = ViewerArtwork::default();
    for (kind, id, poster, small, backdrop, wide) in rows {
        if let Some((path, hash)) = poster.zip(small) {
            images.posters.insert((kind.clone(), id, path), hash);
        }
        if let Some((path, hash)) = backdrop.zip(wide) {
            images.backdrops.insert((kind, id, path), hash);
        }
    }
    Ok(images)
}

/// Every stored discover list, in order.
pub async fn face_discover(pool: &PgPool) -> Result<Vec<FaceDiscoverItem>, sqlx::Error> {
    let mut items = sqlx::query_as::<_, FaceDiscoverItem>(sqlx::AssertSqlSafe(
        FACE_DISCOVER.select("ORDER BY list, position"),
    ))
    .fetch_all(pool)
    .await?;
    let keys: Vec<_> = items.iter().map(|i| (i.kind.clone(), i.tmdb_id)).collect();
    let sources = face_ratings(pool, &keys).await?;
    for item in &mut items {
        item.rating_sources = sources
            .get(&(item.kind.clone(), item.tmdb_id))
            .cloned()
            .unwrap_or_default();
    }
    Ok(items)
}

/// Why the portal is not ready.
#[derive(Debug)]
pub enum FaceNotReady {
    /// The database did not answer.
    Database(sqlx::Error),
    /// The portal's role does not match this version: a grant is missing, or one the script no
    /// longer gives is still held.
    Role(sqlx::Error),
}

/// What the start and the log say when the portal's role does not match this version.
pub const ROLE_BEHIND: &str = "The portal's database role does not match this version. Run deploy/requests-role.sql after every upgrade, or give the full Singularr the portal's password (SINGULARR_REQUESTS_DB_PASSWORD) so it keeps the role at each start.";

/// What the start and the log say when the database does not answer the portal.
pub const DATABASE_SILENT: &str =
    "The database does not answer the portal's login (SINGULARR_REQUESTS_DATABASE_URL).";

impl FaceNotReady {
    /// The fixed words for the start and the log.
    pub fn words(&self) -> &'static str {
        match self {
            FaceNotReady::Database(_) => DATABASE_SILENT,
            FaceNotReady::Role(_) => ROLE_BEHIND,
        }
    }
}

impl std::fmt::Display for FaceNotReady {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FaceNotReady::Database(e) => write!(f, "the database did not answer: {e}"),
            FaceNotReady::Role(e) => {
                write!(f, "the portal's role does not match this version: {e}")
            }
        }
    }
}

/// Every read and insert of the portal, with no row read or written, made from the one list
/// ([`FACE_READS`], [`FACE_INSERTS`]): the columns of each view, the inserts with their column
/// lists, the sequences of those inserts and the sign-out's function. And the end markers'
/// table, which the role no longer inserts into. A statement here that fails names a grant the
/// role lacks or holds.
fn face_statements() -> String {
    let mut sql = String::from("DO $$\nBEGIN\n");
    for read in FACE_READS {
        sql += &format!(
            "    PERFORM {} FROM {} LIMIT 0;\n",
            read.columns, read.relation
        );
    }
    for insert in FACE_INSERTS {
        let nulls = vec!["NULL"; insert.each_column().count()].join(", ");
        sql += &format!(
            "    INSERT INTO {} ({}) SELECT {nulls} WHERE false;\n",
            insert.relation, insert.columns
        );
    }
    let mut granted: Vec<String> = FACE_INSERTS
        .iter()
        .map(|i| {
            format!(
                "has_sequence_privilege('public.{}_id_seq', 'USAGE')",
                i.relation
            )
        })
        .collect();
    granted.push(format!(
        "has_function_privilege('{END_FACE_SESSION}', 'EXECUTE')"
    ));
    sql += &format!(
        "    IF NOT ({}) THEN\n        RAISE EXCEPTION 'a grant of the portal is missing' USING ERRCODE = '42501';\n    END IF;\n",
        granted.join(" AND ")
    );
    sql += &format!(
        "    IF has_any_column_privilege('{SESSION_ENDS}', 'INSERT') THEN\n        RAISE EXCEPTION 'the portal may still insert end markers itself' USING ERRCODE = '42501';\n    END IF;\nEND $$"
    );
    sql
}

/// The portal's readiness, as its role: the start check and `/readyz`. Every view the portal
/// reads is read and every insert it makes is tried, in one transaction that is rolled back
/// ([`face_statements`]). A role whose grants are behind the schema is [`FaceNotReady::Role`].
pub async fn face_ready(pool: &PgPool) -> Result<(), FaceNotReady> {
    let mut tx = pool.begin().await.map_err(FaceNotReady::Database)?;
    let checked = sqlx::raw_sql(sqlx::AssertSqlSafe(face_statements()))
        .execute(&mut *tx)
        .await;
    let _ = tx.rollback().await;
    match checked {
        Ok(_) => Ok(()),
        Err(e) => {
            // Insufficient privilege, and a view, column or function this version names that
            // the database does not have.
            let behind = matches!(
                e.as_database_error().and_then(|d| d.code()).as_deref(),
                Some("42501" | "42P01" | "42703" | "42883")
            );
            if behind {
                Err(FaceNotReady::Role(e))
            } else {
                Err(FaceNotReady::Database(e))
            }
        }
    }
}

/// What PostgreSQL gives every login of a database and the role script takes from the portal's
/// role, as one condition on the role `role` (an SQL expression of type name): the advisory
/// locks, temporary tables, new large objects, and new tables in `public` (on a database made
/// before PostgreSQL 15).
fn public_powers(role: &str) -> String {
    format!(
        "(has_function_privilege({role}, 'pg_catalog.pg_advisory_lock(bigint)', 'EXECUTE')
          OR has_database_privilege({role}, current_database(), 'TEMPORARY')
          OR has_function_privilege({role}, 'pg_catalog.lo_create(oid)', 'EXECUTE')
          OR has_schema_privilege({role}, 'public', 'CREATE'))"
    )
}

/// Whether the portal's login still has, in this database, what PostgreSQL gives every login
/// and the role script takes away ([`public_powers`]).
pub async fn face_has_public_powers(pool: &PgPool) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT {}",
        public_powers("current_user")
    )))
    .fetch_one(pool)
    .await
}

/// The portal's role as the owner sees it (`singularrd doctor`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RoleState {
    /// The grants of this version the role lacks: `view.column` (SELECT), `table.column`
    /// (INSERT), a sequence, the sign-out's function.
    pub missing: Vec<String>,
    /// The role may still insert end markers itself (a grant of an earlier version).
    pub inserts_end_markers: bool,
    /// The role still has what PostgreSQL gives every login and the role script takes away:
    /// the advisory locks, temporary tables, new large objects, tables in `public`.
    pub public_powers: bool,
}

/// The state of the portal's role `role`, read as this login: `None` when no such role exists.
/// What it lacks comes from the one list ([`FACE_READS`], [`FACE_INSERTS`]), as the portal's
/// readiness does.
pub async fn role_state(pool: &PgPool, role: &str) -> Result<Option<RoleState>, sqlx::Error> {
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = $1::name)")
            .bind(role)
            .fetch_one(pool)
            .await?;
    if !exists {
        return Ok(None);
    }
    // Each grant of this version, with the word the doctor says when the role lacks it. The
    // names are the list's own, never the caller's: the role is bound.
    let mut checks: Vec<(String, String)> = Vec::new();
    for read in FACE_READS {
        for column in read.each_column() {
            checks.push((
                format!(
                    "has_column_privilege($1::name, 'public.{}', '{column}', 'SELECT')",
                    read.relation
                ),
                format!("{}.{column}", read.relation),
            ));
        }
    }
    for insert in FACE_INSERTS {
        for column in insert.each_column() {
            checks.push((
                format!(
                    "has_column_privilege($1::name, 'public.{}', '{column}', 'INSERT')",
                    insert.relation
                ),
                format!("{}.{column}", insert.relation),
            ));
        }
        checks.push((
            format!(
                "has_sequence_privilege($1::name, 'public.{}_id_seq', 'USAGE')",
                insert.relation
            ),
            format!("{}_id_seq", insert.relation),
        ));
    }
    checks.push((
        format!("has_function_privilege($1::name, '{END_FACE_SESSION}', 'EXECUTE')"),
        END_FACE_SESSION.trim_start_matches("public.").to_string(),
    ));
    let lacking: Vec<String> = checks
        .iter()
        .map(|(granted, word)| format!("CASE WHEN {granted} THEN NULL ELSE '{word}' END"))
        .collect();
    let (missing, inserts_end_markers, public_powers): (Vec<String>, bool, bool) =
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT array_remove(ARRAY[{}]::text[], NULL),
                    has_any_column_privilege($1::name, '{SESSION_ENDS}', 'INSERT'),
                    {}",
            lacking.join(", "),
            public_powers("$1::name")
        )))
        .bind(role)
        .fetch_one(pool)
        .await?;
    Ok(Some(RoleState {
        missing,
        inserts_end_markers,
        public_powers,
    }))
}

/// The sessions deleted in one statement at most.
const PRUNE_BATCH: i64 = 5000;

/// Delete the portal's sessions that ended or expired longer than `kept` ago, except the newest
/// session of each Plex account (its last sign-in, on the owner's Viewer access), and then
/// every end marker no session holds. A session that is kept keeps its marker: it stays ended.
/// The deleted sessions and markers, in that order.
pub async fn prune_sessions(
    pool: &PgPool,
    kept: chrono::Duration,
) -> Result<(u64, u64), sqlx::Error> {
    let seconds = kept.num_seconds().max(0);
    let mut sessions = 0;
    loop {
        let n = sqlx::query(
            "DELETE FROM request_sessions WHERE id IN (
                 SELECT s.id FROM request_sessions s
                 LEFT JOIN request_session_ends e ON e.token_sha256 = s.token_sha256
                 WHERE least(s.expires_at, e.at) < now() - make_interval(secs => $1)
                   AND s.id <> (SELECT n.id FROM request_sessions n
                                WHERE n.plex_account_id = s.plex_account_id
                                ORDER BY n.created_at DESC, n.id DESC LIMIT 1)
                 LIMIT $2)",
        )
        .bind(seconds as f64)
        .bind(PRUNE_BATCH)
        .execute(pool)
        .await?
        .rows_affected();
        sessions += n;
        if n < PRUNE_BATCH as u64 {
            break;
        }
    }
    let mut markers = 0;
    loop {
        let n = sqlx::query(
            "DELETE FROM request_session_ends WHERE token_sha256 IN (
                 SELECT e.token_sha256 FROM request_session_ends e
                 WHERE NOT EXISTS (SELECT FROM request_sessions s
                                   WHERE s.token_sha256 = e.token_sha256)
                 LIMIT $1)",
        )
        .bind(PRUNE_BATCH)
        .execute(pool)
        .await?
        .rows_affected();
        markers += n;
        if n < PRUNE_BATCH as u64 {
            break;
        }
    }
    Ok((sessions, markers))
}

pub async fn face_rules(pool: &PgPool) -> Result<Option<FaceRules>, sqlx::Error> {
    sqlx::query_as::<_, FaceRules>(sqlx::AssertSqlSafe(FACE_RULES.select("")))
        .fetch_optional(pool)
        .await
}

/// The signed-in person's own requests, newest first.
pub async fn face_my_requests(
    pool: &PgPool,
    token: &str,
) -> Result<Vec<FaceMyRequest>, sqlx::Error> {
    let mut tx = as_session(pool, token).await?;
    let rows = sqlx::query_as::<_, FaceMyRequest>(sqlx::AssertSqlSafe(
        FACE_MY_REQUESTS.select("ORDER BY asked_at DESC, id DESC LIMIT 200"),
    ))
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows)
}

/// Page only this session's history. A site request and an intent can have
/// the same timestamp and id, so include the source as the last tie breaker.
pub async fn face_history(
    pool: &PgPool,
    token: &str,
    page: u32,
) -> Result<(Vec<FaceMyRequest>, bool), sqlx::Error> {
    const PAGE: i64 = 40;
    let mut tx = as_session(pool, token).await?;
    let mut rows = sqlx::query_as::<_, FaceMyRequest>(sqlx::AssertSqlSafe(
        FACE_MY_REQUESTS.select("ORDER BY asked_at DESC, id DESC, source LIMIT $1 OFFSET $2"),
    ))
    .bind(PAGE + 1)
    .bind(i64::from(page.saturating_sub(1)) * PAGE)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let more = rows.len() > PAGE as usize;
    rows.truncate(PAGE as usize);
    Ok((rows, more))
}

/// What the face asks for: kind, TMDB id, seasons, title and year. Who asks comes from the
/// session of the token (a trigger), never from here.
pub struct IntentWrite<'a> {
    pub episode_tmdb_id: Option<i64>,
    pub episode_tvdb_id: Option<i64>,
    pub kind: &'a str,
    pub tmdb_id: i64,
    pub seasons: &'a [i32],
    pub episode_number: Option<i32>,
    pub title: Option<&'a str>,
    pub year: Option<i32>,
}

pub async fn insert_intent(
    pool: &PgPool,
    token: &str,
    w: &IntentWrite<'_>,
) -> Result<(), sqlx::Error> {
    let mut tx = as_session(pool, token).await?;
    record_intent(&mut tx, w).await?;
    tx.commit().await
}

#[derive(Debug, PartialEq, Eq)]
pub enum Submitted {
    Recorded,
    Unchanged,
    HourlyLimit,
}

/// The existing database trigger serializes writes for each viewer. Count the
/// viewer's own requests again while that lock is held, in a new statement
/// that can see an earlier simultaneous submission. No session can observe
/// an over-limit row. An identity confirmation updates an existing receipt.
pub async fn submit_intent(
    pool: &PgPool,
    token: &str,
    w: &IntentWrite<'_>,
    limit: i64,
) -> Result<Submitted, sqlx::Error> {
    submit_for_quality(pool, token, w, limit, None).await
}

pub async fn submit_for_quality(
    pool: &PgPool,
    token: &str,
    w: &IntentWrite<'_>,
    limit: i64,
    four_k: Option<i64>,
) -> Result<Submitted, sqlx::Error> {
    submit_preference(pool, token, w, limit, four_k, None).await
}

/// Only the owner's later approval can choose a cut. A preference always waits for review.
pub async fn submit_preference(
    pool: &PgPool,
    token: &str,
    w: &IntentWrite<'_>,
    limit: i64,
    four_k: Option<i64>,
    preference: Option<&str>,
) -> Result<Submitted, sqlx::Error> {
    let mut tx = as_session(pool, token).await?;
    sqlx::query("SELECT set_config('singularr.edition_preference',$1,true)")
        .bind(preference.unwrap_or_default())
        .execute(&mut *tx)
        .await?;
    sqlx::query("SELECT set_config('singularr.request_4k',$1,true)")
        .bind(four_k.map(|r| r.to_string()).unwrap_or_default())
        .execute(&mut *tx)
        .await?;
    if !record_intent(&mut tx, w).await? {
        tx.commit().await?;
        return Ok(Submitted::Unchanged);
    }
    let recent: i64 = sqlx::query_scalar(
        "SELECT count(asked_at) FROM face_my_requests WHERE source='intent'
         AND asked_at>statement_timestamp()-interval '1 hour'",
    )
    .fetch_one(&mut *tx)
    .await?;
    if recent > limit {
        tx.rollback().await?;
        return Ok(Submitted::HourlyLimit);
    }
    tx.commit().await?;
    Ok(Submitted::Recorded)
}

async fn record_intent(conn: &mut PgConnection, w: &IntentWrite<'_>) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(sqlx::AssertSqlSafe(
        REQUEST_INTENTS.insert("VALUES ($1, $2, $3, $4, $5, $6, $7, $8) ON CONFLICT DO NOTHING"),
    ))
    .bind(w.kind)
    .bind(w.tmdb_id)
    .bind(w.seasons)
    .bind(w.title)
    .bind(w.year)
    .bind(w.episode_number)
    .bind(w.episode_tmdb_id)
    .bind(w.episode_tvdb_id)
    .execute(conn)
    .await?;
    Ok(result.rows_affected() > 0)
}

// The portal's role, as the full process keeps it (requests::role) ------------------------------

/// What the full process needs to know before it keeps the portal's role.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct RoleFacts {
    /// This login's name.
    pub login: String,
    /// This login may create roles: superuser or CREATEROLE.
    pub may_create_roles: bool,
    /// The role's name needs no quotes in SQL: it is no word SQL reserves.
    pub plain_name: bool,
    pub role_exists: bool,
    /// The role holds more than a login: superuser, CREATEROLE, CREATEDB, replication or
    /// BYPASSRLS.
    pub powers: bool,
    pub can_login: bool,
    /// A role other than this login is a member of the role. (A role this login created has
    /// this login as a member, with ADMIN OPTION.)
    pub has_members: bool,
    /// The role is a member of another role.
    pub is_member: bool,
    /// The role owns the database this login is connected to.
    pub owns_database: bool,
    /// The role owns the schema `public` or a relation, function or type in it.
    pub owns_objects: bool,
    /// The role reads the signed-in session: what every version of `deploy/requests-role.sql`
    /// gives, and nothing else does.
    pub reads_the_site: bool,
}

impl RoleFacts {
    /// Whether `role` is the site's already: a login and nothing more, which holds the site's
    /// grants of some version.
    pub fn serves_the_site(&self, role: &str) -> bool {
        self.role_exists
            && self.plain_name
            && self.can_login
            && self.reads_the_site
            && self.login != role
            && !self.powers
            && !self.has_members
            && !self.is_member
            && !self.owns_database
            && !self.owns_objects
    }
}

pub async fn role_facts(
    connection: &mut PgConnection,
    role: &str,
) -> Result<RoleFacts, sqlx::Error> {
    sqlx::query_as::<_, RoleFacts>(
        "SELECT current_user::text AS login,
                coalesce((SELECT rolsuper OR rolcreaterole FROM pg_roles
                          WHERE rolname = current_user), false) AS may_create_roles,
                quote_ident($1::text) = $1::text AS plain_name,
                r.oid IS NOT NULL AS role_exists,
                coalesce(r.rolsuper OR r.rolcreaterole OR r.rolcreatedb OR r.rolreplication
                         OR r.rolbypassrls, false) AS powers,
                coalesce(r.rolcanlogin, false) AS can_login,
                EXISTS (SELECT 1 FROM pg_auth_members m
                        WHERE m.roleid = r.oid
                          AND m.member <> (SELECT oid FROM pg_roles WHERE rolname = current_user))
                    AS has_members,
                EXISTS (SELECT 1 FROM pg_auth_members m WHERE m.member = r.oid) AS is_member,
                EXISTS (SELECT 1 FROM pg_database d
                        WHERE d.datname = current_database() AND d.datdba = r.oid) AS owns_database,
                (EXISTS (SELECT 1 FROM pg_namespace n WHERE n.nspname = 'public' AND n.nspowner = r.oid)
                 OR EXISTS (SELECT 1 FROM pg_class c
                            WHERE c.relowner = r.oid AND c.relnamespace = 'public'::regnamespace)
                 OR EXISTS (SELECT 1 FROM pg_proc p
                            WHERE p.proowner = r.oid AND p.pronamespace = 'public'::regnamespace)
                 OR EXISTS (SELECT 1 FROM pg_type t
                            WHERE t.typowner = r.oid AND t.typnamespace = 'public'::regnamespace))
                    AS owns_objects,
                coalesce(has_table_privilege(r.oid, to_regclass('public.face_session')::oid, 'SELECT'),
                         false) AS reads_the_site
         FROM (SELECT 1) AS one LEFT JOIN pg_roles r ON r.rolname::text = $1::text",
    )
    .bind(role)
    .fetch_one(connection)
    .await
}

/// Runs the role script, then gives the role a password verifier when one is passed. One
/// transaction: a new role never exists without its grants and its password.
pub async fn apply_role_script(
    connection: &mut PgConnection,
    script: String,
    role: &str,
    verifier: Option<&str>,
) -> Result<(), sqlx::Error> {
    let mut tx = connection.begin().await?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(script))
        .execute(&mut *tx)
        .await?;
    if let Some(verifier) = verifier {
        alter_role_password(&mut tx, role, verifier).await?;
    }
    tx.commit().await
}

/// Gives the role a password verifier.
pub async fn set_role_password(
    connection: &mut PgConnection,
    role: &str,
    verifier: &str,
) -> Result<(), sqlx::Error> {
    alter_role_password(connection, role, verifier).await
}

/// `ALTER ROLE ... PASSWORD` with a SCRAM-SHA-256 verifier. PostgreSQL keeps a verifier as it is
/// sent. A statement of this kind takes no parameters: the role must be a plain name and the
/// verifier holds letters, digits and `+/=$:-` alone. Neither needs quoting.
async fn alter_role_password(
    connection: &mut PgConnection,
    role: &str,
    verifier: &str,
) -> Result<(), sqlx::Error> {
    let scram = verifier.starts_with("SCRAM-SHA-256$")
        && verifier
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "+/=$:-".contains(c));
    if !crate::core::config::plain_role_name(role) || !scram {
        return Err(sqlx::Error::InvalidArgument(
            "ALTER ROLE takes a plain role name and a SCRAM-SHA-256 verifier".to_string(),
        ));
    }
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "ALTER ROLE {role} PASSWORD '{verifier}'"
    )))
    .execute(connection)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The words between `start` and the next `end` in `text`, with lines joined.
    fn between<'a>(text: &'a str, start: &str, end: &str) -> &'a str {
        let from = text.find(start).map(|i| i + start.len()).unwrap_or(0);
        let to = text[from..]
            .find(end)
            .map(|i| from + i)
            .unwrap_or(text.len());
        &text[from..to]
    }

    /// The role script grants SELECT on exactly the views of the one list, and INSERT on exactly
    /// the columns of each table of it: the portal's statements, its readiness and the doctor's
    /// reading of the role, all made from the list, check what the script gives.
    #[test]
    fn the_role_script_grants_the_one_list() {
        let script = crate::requests::role::SCRIPT;
        let mut granted: Vec<&str> = between(script, "\nGRANT SELECT ON ", " TO ")
            .split(',')
            .map(str::trim)
            .collect();
        granted.sort_unstable();
        let mut listed: Vec<&str> = FACE_READS.iter().map(|r| r.relation).collect();
        listed.sort_unstable();
        assert_eq!(granted, listed);
        let overlay = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../tools/public/overlay/app/deploy/requests-role.sql");
        if overlay.exists() {
            let packaged = std::fs::read_to_string(overlay).unwrap();
            let mut views = between(&packaged, "\nGRANT SELECT ON ", " TO ")
                .split(',')
                .map(str::trim)
                .collect::<Vec<_>>();
            views.sort_unstable();
            assert_eq!(views, listed);
        }
        for insert in FACE_INSERTS {
            let line = format!(") ON {} TO", insert.relation);
            let at = script
                .find(&line)
                .unwrap_or_else(|| panic!("the script grants INSERT on {}", insert.relation));
            let open = script[..at].rfind("GRANT INSERT (").expect("a column list") + 14;
            assert_eq!(&script[open..at], insert.columns, "{}", insert.relation);
        }
        assert!(
            script.contains(&format!(
                "GRANT EXECUTE ON FUNCTION {} TO",
                END_FACE_SESSION.trim_start_matches("public.")
            )),
            "the sign-out's function"
        );
    }

    /// The readiness check names every view and column of the one list, every insert's columns,
    /// sequences and the sign-out's function.
    #[test]
    fn readiness_is_made_from_the_one_list() {
        let sql = face_statements();
        for read in FACE_READS {
            assert!(
                sql.contains(&format!(
                    "PERFORM {} FROM {} LIMIT 0;",
                    read.columns, read.relation
                )),
                "{}",
                read.relation
            );
        }
        for insert in FACE_INSERTS {
            assert!(
                sql.contains(&format!(
                    "INSERT INTO {} ({})",
                    insert.relation, insert.columns
                )),
                "{}",
                insert.relation
            );
            assert!(sql.contains(&format!("public.{}_id_seq", insert.relation)));
        }
        assert!(sql.contains(END_FACE_SESSION) && sql.contains(SESSION_ENDS));
        assert!(sql.starts_with("DO $$") && sql.ends_with("END $$"));
    }
}
