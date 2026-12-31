//! SQL over `release_links`, `native_search_offers` and `native_grabs`: the sealed links of the
//! offers a search or a collection kept, the offers each search returned for its title, and what
//! each grab was for. The saved access of an action, read again at a send.

use super::{Grab, Part};
use chrono::{DateTime, Utc};
use singularr_platform::credentials::CredentialKey;
use singularr_sdk::indexers::IndexerOffer;
use sqlx::{PgConnection, PgPool};
use std::collections::BTreeMap;

/// The states of an act that may still come to a download.
const OPEN: [&str; 4] = ["pending", "sending", "sent", "unknown"];

/// What a link is sealed for: its source, its indexer and its offer. A sealed link moved to
/// another row does not open.
pub fn link_context(source: &str, indexer: i64, key: &str) -> String {
    format!("singularr/release-link/v1\0{source}\0{indexer}\0{key}")
}

/// A link as it is kept, to tell whether an offer seen again changed.
#[derive(sqlx::FromRow)]
struct KeptLink {
    item_key: String,
    protocol: String,
    sealed: Vec<u8>,
    info_hash: Option<String>,
    name: String,
    indexer_name: String,
    size_bytes: Option<i64>,
    /// Not seen for a day.
    stale: bool,
}

/// Keep the links of these offers of one indexer, each sealed. An offer seen again with the same
/// link, protocol, hash, names and size is left as it is: no new seal, no new row, only its time
/// moved on once a day, so that a link still offered outlives the 30 days. An offer without a
/// link keeps none. How many were sealed anew.
pub async fn keep_links(
    conn: &mut PgConnection,
    key: &CredentialKey,
    source: &str,
    indexer: i64,
    indexer_name: &str,
    offers: &[IndexerOffer],
) -> Result<usize, sqlx::Error> {
    let linked: Vec<(&IndexerOffer, &singularr_sdk::indexers::ReleaseLink)> = offers
        .iter()
        .filter(|o| !o.item_key.is_empty())
        .filter_map(|o| Some((o, o.link.as_ref()?)))
        .collect();
    if linked.is_empty() {
        return Ok(0);
    }
    let keys: Vec<&str> = linked.iter().map(|(o, _)| o.item_key.as_str()).collect();
    let kept: Vec<KeptLink> = sqlx::query_as(
        "SELECT item_key, protocol, sealed, info_hash, name, indexer_name, size_bytes,
                seen_at < now() - interval '1 day' AS stale
         FROM release_links WHERE source = $1 AND indexer = $2 AND item_key = ANY($3)",
    )
    .bind(source)
    .bind(indexer)
    .bind(keys)
    .fetch_all(&mut *conn)
    .await?;
    let mut sealed_anew = 0;
    for (offer, link) in linked {
        let context = link_context(source, indexer, &offer.item_key);
        let size = offer.size.and_then(|s| i64::try_from(s).ok());
        let before = kept.iter().find(|k| k.item_key == offer.item_key);
        let same = before.is_some_and(|k| {
            k.protocol == link.protocol
                && k.info_hash == link.info_hash
                && k.name == offer.name
                && k.indexer_name == indexer_name
                && k.size_bytes == size
                && key
                    .open(context.as_bytes(), &k.sealed)
                    .is_ok_and(|url| url == link.url.as_bytes())
        });
        if same {
            if before.is_some_and(|k| k.stale) {
                sqlx::query(
                    "UPDATE release_links SET seen_at = now()
                     WHERE source = $1 AND indexer = $2 AND item_key = $3",
                )
                .bind(source)
                .bind(indexer)
                .bind(&offer.item_key)
                .execute(&mut *conn)
                .await?;
            }
            continue;
        }
        let Ok(sealed) = key.seal(context.as_bytes(), link.url.as_bytes()) else {
            continue;
        };
        sqlx::query(
            "INSERT INTO release_links
                 (source, indexer, item_key, protocol, sealed, info_hash, name, indexer_name,
                  size_bytes)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
             ON CONFLICT (source, indexer, item_key) DO UPDATE
             SET protocol = excluded.protocol, sealed = excluded.sealed,
                 info_hash = excluded.info_hash, name = excluded.name,
                 indexer_name = excluded.indexer_name, size_bytes = excluded.size_bytes,
                 seen_at = now()",
        )
        .bind(source)
        .bind(indexer)
        .bind(&offer.item_key)
        .bind(&link.protocol)
        .bind(sealed)
        .bind(&link.info_hash)
        .bind(&offer.name)
        .bind(indexer_name)
        .bind(size)
        .execute(&mut *conn)
        .await?;
        sealed_anew += 1;
    }
    Ok(sealed_anew)
}

/// Links not seen for 30 days go: the observations they belong to go then too. So do the offers
/// of searches as old.
pub async fn forget_old_links(pool: &PgPool) -> Result<u64, sqlx::Error> {
    let links = sqlx::query("DELETE FROM release_links WHERE seen_at < now() - interval '30 days'")
        .execute(pool)
        .await?
        .rows_affected();
    let searched = sqlx::query(
        "DELETE FROM native_search_offers WHERE searched_at < now() - interval '30 days'",
    )
    .execute(pool)
    .await?
    .rows_affected();
    Ok(links + searched)
}

/// One kept link, still sealed, with what the search showed of its offer.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct LinkRow {
    pub protocol: String,
    pub sealed: Vec<u8>,
    pub info_hash: Option<String>,
    pub name: String,
    pub indexer_name: String,
    pub size_bytes: Option<i64>,
}

pub async fn link_of(
    pool: &PgPool,
    source: &str,
    indexer: i64,
    key: &str,
) -> Result<Option<LinkRow>, sqlx::Error> {
    sqlx::query_as(
        "SELECT protocol, sealed, info_hash, name, indexer_name, size_bytes FROM release_links
         WHERE source = $1 AND indexer = $2 AND item_key = $3",
    )
    .bind(source)
    .bind(indexer)
    .bind(key)
    .fetch_optional(pool)
    .await
}

/// The protocol of each offer whose link is kept, by its source, indexer and identifier.
pub async fn protocols(
    pool: &PgPool,
    offers: &[(String, i64, String)],
) -> Result<Vec<(String, i64, String, String)>, sqlx::Error> {
    if offers.is_empty() {
        return Ok(Vec::new());
    }
    let sources: Vec<&str> = offers.iter().map(|o| o.0.as_str()).collect();
    let indexers: Vec<i64> = offers.iter().map(|o| o.1).collect();
    let keys: Vec<&str> = offers.iter().map(|o| o.2.as_str()).collect();
    sqlx::query_as(
        "SELECT l.source, l.indexer, l.item_key, l.protocol
         FROM unnest($1::text[], $2::bigint[], $3::text[]) AS o(source, indexer, item_key)
         JOIN release_links l USING (source, indexer, item_key)",
    )
    .bind(sources)
    .bind(indexers)
    .bind(keys)
    .fetch_all(pool)
    .await
}

/// A Native search's title, library and revision: what its offers were returned for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Searched {
    pub library: String,
    pub revision: i64,
    /// `movie` or `show`.
    pub kind: String,
    pub tmdb: i64,
    /// The title's scope: a movie's cut, a show's episodes ([`super::scope_of`]).
    pub scope: String,
}

/// One offer a search returned, with the verdict it showed and what that verdict was judged
/// against: the policy, by its hash, and the files the library held, by their fingerprint
/// (`singularr_core::decision::Basis`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchedOffer<'a> {
    pub source: &'a str,
    pub indexer: i64,
    pub key: &'a str,
    /// `accepted`, `unconfirmed` or `refused` (`acquire::native::Verdict`).
    pub verdict: &'static str,
    pub policy: &'a str,
    pub held: &'a str,
    /// The episodes a grab of it is for; empty for a movie.
    pub episodes: &'a [i32],
    /// What the library held of the season, when others of it were judged too
    /// (`singularr_core::decision::Season::fingerprint`).
    pub season_held: Option<&'a str>,
}

/// How far a verdict holds a release back: an offer the same search gave twice keeps the
/// stricter verdict.
fn strictness(verdict: &str) -> u8 {
    match verdict {
        "accepted" => 0,
        "unconfirmed" => 1,
        _ => 2,
    }
}

/// The offers a search returned for its title, library and revision, by source, indexer and
/// identifier, each with its verdict and its basis: a grab of the title names one of these.
pub async fn remember_search(
    pool: &PgPool,
    searched: &Searched,
    offers: &[SearchedOffer<'_>],
) -> Result<(), sqlx::Error> {
    let mut kept: BTreeMap<(&str, i64, &str), &SearchedOffer<'_>> = BTreeMap::new();
    for offer in offers {
        let held = kept
            .entry((offer.source, offer.indexer, offer.key))
            .or_insert(offer);
        if strictness(offer.verdict) > strictness(held.verdict) {
            *held = offer;
        }
    }
    if kept.is_empty() {
        return Ok(());
    }
    let column = |f: fn(&SearchedOffer<'_>) -> String| -> Vec<String> {
        kept.values().copied().map(f).collect()
    };
    let indexers: Vec<i64> = kept.values().map(|o| o.indexer).collect();
    sqlx::query(
        "INSERT INTO native_search_offers
             (library_id, library_revision, kind, tmdb_id, scope, source, indexer, item_key,
              verdict, policy_hash, held, episodes, season_held)
         SELECT $1, $2, $3, $4, $5, o.source, o.indexer, o.item_key, o.verdict, o.policy_hash,
                o.held, string_to_array(o.episodes, ',')::integer[], nullif(o.season_held, '')
         FROM unnest($6::text[], $7::bigint[], $8::text[], $9::text[], $10::text[], $11::text[],
                     $12::text[], $13::text[])
              AS o(source, indexer, item_key, verdict, policy_hash, held, episodes, season_held)
         ON CONFLICT (library_id, library_revision, kind, tmdb_id, scope, source, indexer,
                      item_key)
         DO UPDATE SET searched_at = now(), verdict = excluded.verdict,
                       policy_hash = excluded.policy_hash, held = excluded.held,
                       episodes = excluded.episodes, season_held = excluded.season_held",
    )
    .bind(&searched.library)
    .bind(searched.revision)
    .bind(&searched.kind)
    .bind(searched.tmdb)
    .bind(&searched.scope)
    .bind(column(|o| o.source.to_string()))
    .bind(indexers)
    .bind(column(|o| o.key.to_string()))
    .bind(column(|o| o.verdict.to_string()))
    .bind(column(|o| o.policy.to_string()))
    .bind(column(|o| o.held.to_string()))
    .bind(column(|o| {
        let numbers: Vec<String> = o.episodes.iter().map(i32::to_string).collect();
        numbers.join(",")
    }))
    .bind(column(|o| o.season_held.unwrap_or_default().to_string()))
    .execute(pool)
    .await
    .map(|_| ())
}

/// What the search for a title, library and revision last said of an offer: when, its verdict,
/// and what the verdict was judged against.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct SearchTie {
    pub searched_at: DateTime<Utc>,
    pub verdict: String,
    pub policy_hash: String,
    pub held: String,
    /// As [`SearchedOffer`] has them.
    pub episodes: Vec<i32>,
    pub season_held: Option<String>,
}

/// The search's last word on this offer for this title, library and revision. `None`: no such
/// search returned it.
pub async fn searched(
    pool: &PgPool,
    searched: &Searched,
    source: &str,
    indexer: i64,
    key: &str,
) -> Result<Option<SearchTie>, sqlx::Error> {
    sqlx::query_as(
        "SELECT searched_at, verdict, policy_hash, held, episodes, season_held
         FROM native_search_offers
         WHERE library_id = $1 AND library_revision = $2 AND kind = $3 AND tmdb_id = $4
           AND scope = $5 AND source = $6 AND indexer = $7 AND item_key = $8",
    )
    .bind(&searched.library)
    .bind(searched.revision)
    .bind(&searched.kind)
    .bind(searched.tmdb)
    .bind(&searched.scope)
    .bind(source)
    .bind(indexer)
    .bind(key)
    .fetch_optional(pool)
    .await
}

/// The grab record of a new act, in the transaction that enqueues it. It names no download:
/// only a read that names it writes `download_id`.
pub async fn insert(conn: &mut PgConnection, act: i64, g: &Grab) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO native_grabs
             (act_id, library_id, library_revision, library_name, kind, tmdb_id, title_id, title,
              year, season, episodes, edition, profile, request_id, source, indexer_id, indexer,
              release_key, release, size_bytes, protocol, info_hash, client, category, mark,
              searched_at, verdict, asked_episode)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17,
                 $18, $19, $20, $21, $22, $23, $24, $25, $26, $27, $28)
         ON CONFLICT (act_id) DO NOTHING",
    )
    .bind(act)
    .bind(&g.library.id)
    .bind(g.library.revision)
    .bind(&g.library.name)
    .bind(&g.title.kind)
    .bind(g.title.tmdb_id)
    .bind(g.title.id)
    .bind(&g.title.title)
    .bind(g.title.year)
    .bind(g.season)
    .bind(&g.episodes)
    .bind(&g.edition)
    .bind(&g.profile)
    .bind(g.request)
    .bind(&g.release.source)
    .bind(g.release.indexer_id)
    .bind(&g.release.indexer)
    .bind(&g.release.key)
    .bind(&g.release.name)
    .bind(g.release.size)
    .bind(&g.release.protocol)
    .bind(&g.release.info_hash)
    .bind(&g.client)
    .bind(&g.category)
    .bind(&g.mark)
    .bind(g.searched_at)
    .bind(&g.verdict)
    .bind(g.asked)
    .execute(conn)
    .await
    .map(|_| ())
}

/// The Native request a new grab serves (its portal intent), in the transaction that records it.
pub async fn serves(conn: &mut PgConnection, act: i64, intent: i64) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE native_grabs SET intent_id = $2 WHERE act_id = $1")
        .bind(act)
        .bind(intent)
        .execute(conn)
        .await
        .map(|_| ())
}

/// The id the client's row carries, once a read named the download. A name once given stays.
pub async fn named(conn: &mut PgConnection, act: i64, download: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE native_grabs SET download_id = $2 WHERE act_id = $1 AND download_id IS NULL",
    )
    .bind(act)
    .bind(download.trim().to_ascii_uppercase())
    .execute(conn)
    .await
    .map(|_| ())
}

/// A grab record with its act's state.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct GrabRow {
    pub act_id: i64,
    pub state: String,
    pub error: Option<String>,
    pub error_class: Option<String>,
    pub settled_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub library_id: String,
    /// The library's revision the grab went by.
    pub library_revision: i64,
    pub library_name: String,
    pub kind: String,
    pub tmdb_id: i64,
    pub title_id: Option<i64>,
    pub title: String,
    pub year: Option<i32>,
    pub season: Option<i32>,
    pub episodes: Vec<i32>,
    pub edition: Option<String>,
    pub profile: String,
    pub request_id: Option<i64>,
    pub intent_id: Option<i64>,
    pub indexer: String,
    pub release: String,
    pub size_bytes: Option<i64>,
    pub protocol: String,
    pub info_hash: Option<String>,
    pub client: String,
    pub category: Option<String>,
    pub mark: String,
    pub download_id: Option<String>,
    pub listed_at: Option<DateTime<Utc>>,
    pub download_added_at: Option<DateTime<Utc>>,
}

/// Request evidence for a Native grab. A matching title alone does not
/// establish which request, library, cut or episode the owner approved.
pub(crate) const APPROVED: &str = "LEFT JOIN (request_intents r JOIN native_requests nr
        ON nr.intent_id=r.id AND nr.state<>'declined')
    ON r.id=g.intent_id AND r.tmdb_id=g.tmdb_id AND r.kind=g.kind AND nr.library_id=g.library_id
      AND nr.episode IS NOT DISTINCT FROM r.episode_number
      AND ((g.kind='movie' AND (nr.approved_edition IS NULL
                OR lower(trim(g.edition))=lower(trim(nr.approved_edition))))
        OR (g.kind='show' AND g.season=ANY(nr.seasons)
               AND (nr.episode IS NULL OR (g.episodes=ARRAY[nr.episode] AND g.season=ANY(r.seasons)))))";

/// All claims count, even if one attempt lost its approval or later failed.
/// A torrent can reuse its hash when added again at a different time.
pub(crate) const UNIQUE_JOB: &str = "NOT EXISTS (
    SELECT 1 FROM native_grabs other WHERE other.client=g.client AND other.download_id=g.download_id
      AND other.act_id<>g.act_id
      AND (g.protocol='usenet' OR other.download_added_at IS NOT DISTINCT FROM g.download_added_at))";

const ROW: &str = "SELECT g.act_id, a.state, a.error, a.error_class, a.settled_at, g.created_at,
        g.library_id, g.library_revision, g.library_name, g.kind, g.tmdb_id, g.title_id, g.title, g.year, g.season,
        g.episodes, g.edition, g.profile, g.request_id, g.intent_id, g.indexer, g.release, g.size_bytes,
        g.protocol, g.info_hash, g.client, g.category, g.mark, g.download_id, g.listed_at, g.download_added_at
    FROM native_grabs g JOIN acts a ON a.id = g.act_id";

pub async fn one(pool: &PgPool, act: i64) -> Result<Option<GrabRow>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!("{ROW} WHERE g.act_id = $1")))
        .bind(act)
        .fetch_optional(pool)
        .await
}

/// The downloads of one client that a grab names, each with the catalog's title the grab was
/// for and the release's name: a grab whose act failed or was cancelled names none. One the
/// owner imported by hand is named by that import, until it is canceled.
pub async fn claimed(
    pool: &PgPool,
    client: &str,
    ids: &[String],
) -> Result<Vec<(String, Option<i64>, String)>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        "SELECT DISTINCT ON (c.download_id) c.download_id, c.title_id, c.release
         FROM (SELECT g.download_id, g.title_id, g.release, g.act_id, false AS by_hand
               FROM native_grabs g JOIN acts a ON a.id = g.act_id
               WHERE g.client = $1 AND g.download_id = ANY($2)
                 AND a.state NOT IN ('failed', 'cancelled')
               UNION ALL
               SELECT i.download_id, i.title_id, i.release, i.id, true
               FROM native_imports i
               WHERE i.client = $1 AND i.download_id = ANY($2)
                 AND i.grab_act_id IS NULL AND i.state <> 'cancelled') c
         ORDER BY c.download_id, c.by_hand, c.act_id DESC",
    )
    .bind(client)
    .bind(ids)
    .fetch_all(pool)
    .await
}

/// The grabs of a title, by kind and TMDB id, newest first: the title page's history names each
/// with the library setup it used.
pub async fn of_title(
    pool: &PgPool,
    kind: &str,
    tmdb: i64,
    limit: i64,
) -> Result<Vec<GrabRow>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{ROW} WHERE g.kind = $1 AND g.tmdb_id = $2 ORDER BY g.act_id DESC LIMIT $3"
    )))
    .bind(kind)
    .bind(tmdb)
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// The grabs of one client sent (or asked, while pending) within the last hour and not settled
/// yet: their act is open, or the owner marked it done and no read has named its download. The
/// downloads pass reads them again. An older one is the owner's to settle: it holds nothing.
pub async fn unsettled(pool: &PgPool, client: &str) -> Result<Vec<GrabRow>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{ROW} WHERE g.client = $1
           AND COALESCE(a.sent_at, a.created_at) > now() - interval '1 hour'
           AND (a.state = ANY($2) OR (a.state = 'confirmed' AND g.download_id IS NULL))
         ORDER BY g.act_id"
    )))
    .bind(client)
    .bind(OPEN.to_vec())
    .fetch_all(pool)
    .await
}

/// Whether a row `r` with a grab's columns and the open key `key` is about a [`Part`]: the same
/// one, or several episodes of its season with one of its own. Bound from $1: the part's open key,
/// library, TMDB id, season and episodes.
pub(crate) fn about(r: &str, key: &str) -> String {
    format!(
        "({key} = $1 OR ({r}.kind = 'show' AND {r}.library_id = $2 AND {r}.tmdb_id = $3
                         AND {r}.season = $4 AND {r}.episodes && $5))"
    )
}

/// The grab open now for a part of a title: of that part, or of several episodes with one of it.
/// `but`: the act that asks.
pub async fn open_of(
    conn: &mut PgConnection,
    part: &Part,
    but: Option<i64>,
) -> Result<Option<i64>, sqlx::Error> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT a.id FROM acts a JOIN native_grabs g ON g.act_id = a.id
         WHERE {} AND a.state = ANY($6) AND a.id IS DISTINCT FROM $7
         ORDER BY a.id DESC LIMIT 1",
        about("g", "a.open_key")
    )))
    .bind(part.open_key())
    .bind(&part.library)
    .bind(part.tmdb)
    .bind(part.season)
    .bind(&part.episodes)
    .bind(OPEN.to_vec())
    .bind(but)
    .fetch_optional(conn)
    .await
}

/// The grabs about a part of a title ([`about`]) confirmed with their download named,
/// newest first, by act, client, download and release name: each holds the scope while its
/// client lists the download (`workflows::automatic`). A grab no read named, done by hand, holds
/// nothing, nor one whose download's failure is recorded (`acquire::failed`), nor one whose files
/// are in the library or were not needed there: a torrent seeds on for weeks, and its title can be
/// upgraded meanwhile.
pub async fn named_of(
    pool: &PgPool,
    part: &Part,
) -> Result<Vec<(i64, String, String, String)>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT g.act_id, g.client, g.download_id, g.release
         FROM acts a JOIN native_grabs g ON g.act_id = a.id
         WHERE {} AND a.state = 'confirmed' AND g.download_id IS NOT NULL
           AND NOT EXISTS (SELECT 1 FROM failed_releases f WHERE f.act_id = g.act_id)
           AND NOT EXISTS (SELECT 1 FROM native_imports i
                           WHERE i.grab_act_id = g.act_id AND i.state IN ('imported', 'not_needed'))
         ORDER BY a.id DESC
         LIMIT 20",
        about("g", "a.open_key")
    )))
    .bind(part.open_key())
    .bind(&part.library)
    .bind(part.tmdb)
    .bind(part.season)
    .bind(&part.episodes)
    .fetch_all(pool)
    .await
}

/// The downloads other grabs of this client and release name name, as a read named them or the
/// client's answer did: a usenet job looked for by its name is never one of these.
pub async fn taken(
    pool: &PgPool,
    client: &str,
    act: i64,
    release: &str,
) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT DISTINCT upper(n.id)
         FROM native_grabs g JOIN acts a ON a.id = g.act_id
         CROSS JOIN LATERAL unnest(ARRAY[g.download_id, a.result->>'download',
                                         a.result#>>'{confirmed,download}']) AS n(id)
         WHERE g.client = $1 AND g.act_id <> $2 AND g.release = $3
           AND n.id IS NOT NULL AND n.id <> ''",
    )
    .bind(client)
    .bind(act)
    .bind(release)
    .fetch_all(pool)
    .await
}

/// The torrents of one client a read named in the last hour whose mark is still on, by act and
/// mark: the downloads pass takes each mark off once.
pub async fn marked(pool: &PgPool, client: &str) -> Result<Vec<(i64, String)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT g.act_id, g.mark FROM native_grabs g JOIN acts a ON a.id = g.act_id
         WHERE g.client = $1 AND g.protocol = 'torrent' AND a.state = 'confirmed'
           AND g.download_id IS NOT NULL AND g.unmarked_at IS NULL
           AND COALESCE(a.settled_at, a.sent_at, a.created_at) > now() - interval '1 hour'
         ORDER BY g.act_id",
    )
    .bind(client)
    .fetch_all(pool)
    .await
}

/// A grab's mark taken off its torrent.
pub async fn unmarked(pool: &PgPool, act: i64) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE native_grabs SET unmarked_at = now() WHERE act_id = $1")
        .bind(act)
        .execute(pool)
        .await
        .map(|_| ())
}

/// The downloads of a client the pass lists: their grabs are listed from now on, each with when
/// the client added its download, which ties the grab to this instance of it. A grab without
/// that time (listed before it was kept, or when it read as none) gets it from the next listing
/// that reads one. A recorded torrent failure keeps its original identity even
/// if the timestamp was unknown. A later job can reuse the same hash.
pub async fn listed(
    conn: &mut PgConnection,
    client: &str,
    ids: &[String],
) -> Result<(), sqlx::Error> {
    if ids.is_empty() {
        return Ok(());
    }
    sqlx::query(
        "UPDATE native_grabs g SET listed_at = coalesce(g.listed_at, now()),
             download_added_at = coalesce(g.download_added_at,
                 (SELECT d.added_at FROM downloads d
                  WHERE d.client = g.client AND d.hash = g.download_id
                    AND (g.protocol = 'usenet' OR NOT EXISTS (
                        SELECT FROM failed_releases f WHERE f.act_id = g.act_id))))
         WHERE g.client = $1 AND g.download_id = ANY($2)
           AND (g.listed_at IS NULL
                OR (g.download_added_at IS NULL
                    AND EXISTS (SELECT 1 FROM downloads d
                                WHERE d.client = g.client AND d.hash = g.download_id
                                  AND d.added_at IS NOT NULL)))",
    )
    .bind(client)
    .bind(ids)
    .execute(conn)
    .await
    .map(|_| ())
}

/// Grabs with an unambiguous claim on a download, newest first.
pub async fn of_downloads(
    pool: &PgPool,
    downloads: &[(String, String)],
) -> Result<Vec<GrabRow>, sqlx::Error> {
    if downloads.is_empty() {
        return Ok(Vec::new());
    }
    let clients: Vec<&str> = downloads.iter().map(|d| d.0.as_str()).collect();
    let ids: Vec<&str> = downloads.iter().map(|d| d.1.as_str()).collect();
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{ROW} JOIN unnest($1::text[], $2::text[]) AS d(client, id)
            ON d.client = g.client AND d.id = g.download_id
         {APPROVED}
         WHERE {UNIQUE_JOB} AND a.state NOT IN ('failed', 'cancelled')
           AND (g.intent_id IS NULL OR r.id IS NOT NULL)
         ORDER BY g.act_id DESC"
    )))
    .bind(clients)
    .bind(ids)
    .fetch_all(pool)
    .await
}

/// The grabs Activity shows on their own, no download listed for them yet: an open one, one a
/// read confirmed and the downloads pass has not listed in the day since, and one that failed in
/// the last day.
pub async fn unlisted(pool: &PgPool) -> Result<Vec<GrabRow>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{ROW} WHERE g.listed_at IS NULL
           AND (a.state = ANY($1)
                OR (a.state IN ('confirmed', 'failed', 'cancelled')
                    AND a.settled_at > now() - interval '1 day'))
         ORDER BY g.act_id DESC
         LIMIT 500"
    )))
    .bind(OPEN.to_vec())
    .fetch_all(pool)
    .await
}

/// Whether the saved access of an action acts now, read under the shared lock the caller holds
/// (`integrations::lock_access`): a grant taken back in another process counts.
pub async fn allowed_now(
    conn: &mut PgConnection,
    integration: &str,
    action: &str,
) -> Result<bool, sqlx::Error> {
    let grant: Option<String> = sqlx::query_scalar(
        "SELECT access FROM integration_access
         WHERE integration = $1 AND (action = $2 OR (action = '*' AND NOT $3))
         ORDER BY (action = $2) DESC LIMIT 1",
    )
    .bind(integration)
    .bind(action)
    .bind(singularr_sdk::http::requires_named_grant(action))
    .fetch_optional(conn)
    .await?;
    Ok(grant.as_deref() == Some("act"))
}
