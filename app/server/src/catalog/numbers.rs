//! The number each title goes by (`title_numbers`). A manager, a media server and a folder's name
//! say TMDB's number of a title, and sometimes none, another title's, or one TMDB gave up. Then the
//! number is found by the title's other ids ([`identify`]), kept here, and used wherever that title
//! comes in again. A title whose record is gone moves to its new number with all it has.

use crate::core::error::{AppError, AppResult};
use crate::core::journal::{Journal, event};
use crate::core::outbox;
use crate::import::model::CLOSED;
use crate::metadata::MetadataError;
use crate::metadata::numbers::{Known, Settled, holds, identify};
use crate::metadata::service::ProviderSet;
use serde_json::json;
use singularr_sdk::numbers::{Source, at_tmdb};
use sqlx::{Connection, PgConnection, PgPool};
use std::collections::{BTreeMap, HashMap};

pub const ACTOR: &str = "system:title-numbers";

/// The titles one run asks about, and after how many without an answer it ends.
const TITLES: i64 = 60;
const REFUSED: usize = 4;

fn known(tmdb: Option<i64>, tvdb: Option<i64>, show: bool) -> Vec<String> {
    let id = |name: &str, id: Option<i64>| id.filter(|n| *n > 0).map(|n| format!("{name}:{n}"));
    let tvdb = tvdb.filter(|_| show);
    [id("tvdb", tvdb), id("tmdb", tmdb)]
        .into_iter()
        .flatten()
        .collect()
}

/// The number a title goes by, of what is said of it. TVDB's id says more than TMDB's number: it is
/// the one a wrong number came with.
pub async fn of(
    conn: &mut PgConnection,
    kind: &str,
    tmdb: Option<i64>,
    tvdb: Option<i64>,
) -> Result<Option<i64>, sqlx::Error> {
    let keys = known(tmdb, tvdb, kind == "show");
    let found: Option<i64> = sqlx::query_scalar(
        "SELECT number FROM title_numbers WHERE kind = $1 AND known = ANY($2) AND number IS NOT NULL
         ORDER BY array_position($2, known) LIMIT 1",
    )
    .bind(kind)
    .bind(&keys)
    .fetch_optional(conn)
    .await?;
    Ok(found.or(tmdb.filter(|n| *n > 0)))
}

/// Every number found, for a pass over many titles.
#[derive(Debug, Default)]
pub struct Numbers(HashMap<(String, String), i64>);

impl Numbers {
    pub async fn read(pool: &PgPool) -> Result<Numbers, sqlx::Error> {
        let rows: Vec<(String, String, i64)> = sqlx::query_as(
            "SELECT kind, known, number FROM title_numbers WHERE number IS NOT NULL",
        )
        .fetch_all(pool)
        .await?;
        Ok(Numbers(
            rows.into_iter()
                .map(|(kind, known, number)| ((kind, known), number))
                .collect(),
        ))
    }

    pub fn of(&self, kind: &str, tmdb: Option<i64>, tvdb: Option<i64>) -> Option<i64> {
        known(tmdb, tvdb, kind == "show")
            .into_iter()
            .find_map(|key| self.0.get(&(kind.to_string(), key)).copied())
            .or(tmdb)
    }
}

/// A title of the catalog whose number is missing or has no record.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Title {
    pub id: i64,
    pub kind: String,
    pub tmdb_id: Option<i64>,
    pub tvdb_id: Option<i64>,
    pub imdb_id: Option<String>,
    pub title: String,
    pub year: Option<i32>,
}

const TITLE: &str =
    "SELECT t.id, t.kind, t.tmdb_id, t.tvdb_id, t.imdb_id, t.title, t.year FROM titles t";

pub async fn title(conn: &mut PgConnection, id: i64) -> Result<Option<Title>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!("{TITLE} WHERE t.id = $1")))
        .bind(id)
        .fetch_optional(conn)
        .await
}

impl Title {
    fn show(&self) -> bool {
        self.kind == "show"
    }

    /// What is known of it without TMDB: its other ids, its name and the seasons it has files of.
    pub async fn known(&self, conn: &mut PgConnection) -> Result<Known, sqlx::Error> {
        let seasons: Vec<(i32, i64)> = if self.show() {
            sqlx::query_as(
                "SELECT c.season_number, count(DISTINCT e.n) FROM copies c
                 CROSS JOIN LATERAL unnest(c.episode_numbers) AS e(n)
                 WHERE c.title_id = $1 AND c.season_number > 0 GROUP BY 1",
            )
            .bind(self.id)
            .fetch_all(conn)
            .await?
        } else {
            Vec::new()
        };
        Ok(Known {
            show: self.show(),
            tvdb: self.tvdb_id.filter(|_| self.show()),
            imdb: self.imdb_id.clone().filter(|id| !id.is_empty()),
            title: self.title.clone(),
            year: self.year,
            seasons: seasons
                .into_iter()
                .map(|(n, count)| (n, usize::try_from(count).unwrap_or(0)))
                .collect::<BTreeMap<_, _>>(),
        })
    }
}

/// What became of a title's number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// It goes by this number now.
    Now(i64),
    /// No record proves to be its own.
    None,
    /// It is the number it has.
    Same,
    /// Another title goes by the number that was found.
    Taken,
    /// Something of it is still on its way: later.
    Busy,
}

/// See to a title's number: the one it has when its record holds, else the one that is found.
pub async fn verify(
    pool: &PgPool,
    journal: &Journal,
    set: &ProviderSet,
    id: i64,
) -> AppResult<Outcome> {
    let Some(title) = title(&mut *pool.acquire().await?, id).await? else {
        return Ok(Outcome::None);
    };
    if let Some(number) = title.tmdb_id.filter(|n| *n > 0) {
        let known = title.known(&mut *pool.acquire().await?).await?;
        let word = if title.show() { "tv" } else { "movie" };
        let path = format!("/{word}/{number}?append_to_response=external_ids");
        let raw = set.tmdb.get_json(&path).await.map_err(silent)?;
        if holds(&known, raw.as_ref()) {
            return Ok(Outcome::Same);
        }
    }
    settle(pool, journal, set, &title).await
}

fn silent(e: MetadataError) -> AppError {
    AppError::Upstream(e.to_string())
}

/// Find the number of a title that has none, or none with a record, and give it to it.
pub async fn settle(
    pool: &PgPool,
    journal: &Journal,
    set: &ProviderSet,
    title: &Title,
) -> AppResult<Outcome> {
    let known = title.known(&mut *pool.acquire().await?).await?;
    let found = identify(set, &known).await.map_err(silent)?;
    let episodes = match (title.tmdb_id, found) {
        (Some(before), Some(s)) if title.show() && before != s.number => {
            episodes(pool, set, before, s.number).await?
        }
        _ => Vec::new(),
    };
    give(pool, journal, title, found, &episodes, ACTOR).await
}

/// The numbers the episodes have in the new record, of the seasons in which one of them is held by
/// its own: a choice, a request or a download.
async fn episodes(
    pool: &PgPool,
    set: &ProviderSet,
    before: i64,
    number: i64,
) -> AppResult<Vec<(i32, i32, i64)>> {
    let seasons: Vec<i32> = sqlx::query_scalar(
        "SELECT season FROM native_monitoring
          WHERE kind = 'show' AND tmdb_id = $1 AND episode IS NOT NULL
         UNION SELECT seasons[1] FROM request_intents
          WHERE kind = 'show' AND tmdb_id = $1 AND episode_number IS NOT NULL
         UNION SELECT season FROM native_grabs
          WHERE kind = 'show' AND tmdb_id = $1 AND episode_tmdb_id IS NOT NULL AND season IS NOT NULL",
    )
    .bind(before)
    .fetch_all(pool)
    .await?;
    let records = set.records(pool);
    let mut out = Vec::new();
    for season in seasons {
        let listed = match records.season(number, season).await {
            Ok(record) => record.episodes,
            Err(AppError::NotFound(_)) => continue,
            Err(e) => return Err(e),
        };
        out.extend(
            listed
                .iter()
                .filter_map(|e| Some((season, e.number, e.tmdb_episode_id?))),
        );
    }
    Ok(out)
}

/// Give a title the number that was found for it.
async fn give(
    pool: &PgPool,
    journal: &Journal,
    title: &Title,
    found: Option<Settled>,
    episodes: &[(i32, i32, i64)],
    actor: &str,
) -> AppResult<Outcome> {
    let mut tx = journal.begin(pool).await?;
    let keys = known(title.tmdb_id, title.tvdb_id, title.show());
    let before = title.tmdb_id.filter(|n| *n > 0);
    let outcome = match found {
        None => Outcome::None,
        Some(s) if before == Some(s.number) => Outcome::Same,
        Some(s) => {
            // What another title holds under the number shows as a second row of one key.
            let mut moving = tx.conn().begin().await?;
            match take(&mut moving, title, before, s.number, episodes).await {
                Ok(outcome) => {
                    moving.commit().await?;
                    outcome
                }
                Err(sqlx::Error::Database(e)) if e.is_unique_violation() => {
                    moving.rollback().await?;
                    Outcome::Taken
                }
                Err(e) => return Err(e.into()),
            }
        }
    };
    let found = found.filter(|_| matches!(outcome, Outcome::Now(_)));
    for key in &keys {
        // The number it had said nothing wrong while it was the right one.
        if outcome == Outcome::Same && key.starts_with("tmdb:") {
            continue;
        }
        remember(tx.conn(), &title.kind, key, found).await?;
    }
    if let (Outcome::Now(number), Some(s)) = (outcome, found) {
        tx.append_one(event(
            "title_number_changed",
            "title",
            title.id,
            actor,
            json!({
                "title_id": title.id, "kind": title.kind, "tmdb_id": number, "title": title.title,
                "before": before, "after": number, "found_by": s.by,
                "source": Source::of(number).name(),
            }),
        ))
        .await?;
    }
    tx.commit().await?;
    Ok(outcome)
}

/// Keep what was found for a title known as `key`, or that nothing was.
async fn remember(
    conn: &mut PgConnection,
    kind: &str,
    key: &str,
    found: Option<Settled>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO title_numbers (kind, known, number, found_by) VALUES ($1, $2, $3, $4)
         ON CONFLICT (kind, known) DO UPDATE SET asked_at = now(),
             number = COALESCE(EXCLUDED.number, title_numbers.number),
             found_by = COALESCE(EXCLUDED.found_by, title_numbers.found_by)",
    )
    .bind(kind)
    .bind(key)
    .bind(found.map(|s| s.number))
    .bind(found.map(|s| s.by))
    .execute(conn)
    .await
    .map(|_| ())
}

/// The number of a show another source stands in for, found by its folder's name.
pub async fn stands_in(
    conn: &mut PgConnection,
    kind: &str,
    tvdb: Option<i64>,
    found: Settled,
) -> Result<(), sqlx::Error> {
    if at_tmdb(found.number).is_some() {
        return Ok(());
    }
    for key in known(None, tvdb, kind == "show") {
        remember(conn, kind, &key, Some(found)).await?;
    }
    Ok(())
}

/// The title and all that hangs on its number take the new one, unless another title has it or
/// something of this one is on its way.
async fn take(
    conn: &mut PgConnection,
    title: &Title,
    before: Option<i64>,
    number: i64,
    episodes: &[(i32, i32, i64)],
) -> Result<Outcome, sqlx::Error> {
    let kind = title.kind.as_str();
    super::store::lock_inventory(&mut *conn).await?;
    let taken: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM titles WHERE kind = $1 AND tmdb_id = $2 AND id <> $3)
             OR EXISTS (SELECT FROM native_monitoring WHERE kind = $1 AND tmdb_id = $2)",
    )
    .bind(kind)
    .bind(number)
    .bind(title.id)
    .fetch_one(&mut *conn)
    .await?;
    if taken {
        return Ok(Outcome::Taken);
    }
    if let Some(before) = before {
        let busy: bool = sqlx::query_scalar(BUSY)
            .bind(kind)
            .bind(before)
            .bind(CLOSED.as_slice())
            .bind([outbox::FAILED, outbox::CANCELLED])
            .fetch_one(&mut *conn)
            .await?;
        if busy {
            return Ok(Outcome::Busy);
        }
        for sql in MOVES {
            sqlx::query(*sql)
                .bind(kind)
                .bind(before)
                .bind(number)
                .execute(&mut *conn)
                .await?;
        }
        if title.show() {
            let of = |at: usize| -> Vec<i32> {
                let pick = |e: &(i32, i32, i64)| if at == 0 { e.0 } else { e.1 };
                episodes.iter().map(pick).collect()
            };
            for sql in EPISODES {
                sqlx::query(*sql)
                    .bind(number)
                    .bind(of(0))
                    .bind(of(1))
                    .bind(episodes.iter().map(|e| e.2).collect::<Vec<_>>())
                    .execute(&mut *conn)
                    .await?;
            }
        }
    }
    sqlx::query(
        "UPDATE titles t SET tmdb_id = $2, updated_at = now(),
             ext_key = CASE WHEN t.ext_key = t.kind || ':tmdb:' || $3::bigint
                 THEN t.kind || ':tmdb:' || $2::bigint ELSE t.ext_key END
         WHERE t.id = $1",
    )
    .bind(title.id)
    .bind(number)
    .bind(before)
    .execute(&mut *conn)
    .await?;
    Ok(Outcome::Now(number))
}

/// Something of a title is on its way, or its move from a manager can still be taken back.
const BUSY: &str = "SELECT
    EXISTS (SELECT FROM native_imports WHERE kind = $1 AND tmdb_id = $2 AND state <> ALL($3))
    OR EXISTS (SELECT FROM native_file_changes c JOIN acts a ON a.id = c.act_id
               WHERE c.kind = $1 AND c.tmdb_id = $2 AND c.done_at IS NULL AND a.state <> ALL($4))
    OR EXISTS (SELECT FROM native_grabs g JOIN acts a ON a.id = g.act_id
               WHERE g.kind = $1 AND g.tmdb_id = $2 AND a.created_at > now() - interval '24 hours'
                 AND a.state <> ALL($4)
                 AND NOT EXISTS (SELECT FROM native_imports i WHERE i.grab_act_id = g.act_id)
                 AND NOT EXISTS (SELECT FROM failed_releases f WHERE f.act_id = g.act_id))
    OR EXISTS (SELECT FROM monitoring_transfers
               WHERE kind = $1 AND $2 = ANY(titles) AND restored_at IS NULL
                 AND finalized_at IS NULL)";

/// The episodes held by a number of their own take the one the new record has at the same place:
/// the show's number, the seasons, the episodes and their numbers. One it does not list has none,
/// and is shown for a review.
const EPISODES: &[&str] = &[
    "UPDATE native_monitoring m SET episode_tmdb_id = (SELECT x.id
         FROM unnest($2::int[], $3::int[], $4::bigint[]) AS x(season, episode, id)
         WHERE x.season = m.season AND x.episode = m.episode LIMIT 1)
     WHERE m.kind = 'show' AND m.tmdb_id = $1 AND m.episode IS NOT NULL",
    "UPDATE request_intents i SET episode_tmdb_id = (SELECT x.id
         FROM unnest($2::int[], $3::int[], $4::bigint[]) AS x(season, episode, id)
         WHERE x.season = i.seasons[1] AND x.episode = i.episode_number LIMIT 1)
     WHERE i.kind = 'show' AND i.tmdb_id = $1 AND i.episode_tmdb_id IS NOT NULL",
    "UPDATE native_grabs g SET episode_tmdb_id = (SELECT x.id
         FROM unnest($2::int[], $3::int[], $4::bigint[]) AS x(season, episode, id)
         WHERE x.season = g.season AND x.episode = coalesce(g.asked_episode, g.episodes[1]) LIMIT 1)
     WHERE g.kind = 'show' AND g.tmdb_id = $1 AND g.episode_tmdb_id IS NOT NULL",
];

/// What holds a title by its number: each takes the kind, the number before and the one after. A
/// table with a TMDB number that is not here is named with its reason in [`STAYS`]; a test compares
/// both with the database.
const MOVES: &[&str] = &[
    "UPDATE native_monitoring SET tmdb_id = $3 WHERE kind = $1 AND tmdb_id = $2",
    "UPDATE native_title_profiles SET tmdb_id = $3 WHERE kind = $1 AND tmdb_id = $2",
    "UPDATE native_title_editions SET tmdb_id = $3 WHERE $1 = 'movie' AND tmdb_id = $2",
    "UPDATE native_grabs SET tmdb_id = $3 WHERE kind = $1 AND tmdb_id = $2",
    "UPDATE native_imports SET tmdb_id = $3 WHERE kind = $1 AND tmdb_id = $2",
    "UPDATE native_replacements SET tmdb_id = $3 WHERE kind = $1 AND tmdb_id = $2",
    "UPDATE native_file_changes SET tmdb_id = $3 WHERE kind = $1 AND tmdb_id = $2",
    "UPDATE library_folders SET tmdb_id = $3 WHERE tmdb_id = $2 AND library_id IN
         (SELECT id FROM defined_libraries WHERE definition->>'kind' = $1)",
    "UPDATE library_outside_changes SET tmdb_id = $3 WHERE tmdb_id = $2 AND library_id IN
         (SELECT id FROM defined_libraries WHERE definition->>'kind' = $1)",
    "UPDATE library_keeps SET tmdb_id = $3 WHERE kind = $1 AND tmdb_id = $2",
    "UPDATE library_leaving SET tmdb_id = $3 WHERE kind = $1 AND tmdb_id = $2",
    "UPDATE shelved_titles SET tmdb_id = $3,
         held = jsonb_set(held, '{titles,0,tmdb_id}', to_jsonb($3::bigint))
         WHERE kind = $1 AND tmdb_id = $2",
    "UPDATE library_subtitles SET tmdb_id = $3 WHERE kind = $1 AND tmdb_id = $2",
    "UPDATE subtitle_videos SET tmdb_id = $3 WHERE kind = $1 AND tmdb_id = $2",
    "UPDATE subtitle_refusals SET tmdb_id = $3 WHERE kind = $1 AND tmdb_id = $2",
    "UPDATE processing_protections SET tmdb_id = $3 WHERE kind = $1 AND tmdb_id = $2",
    "UPDATE failed_releases SET tmdb_id = $3 WHERE kind = $1 AND tmdb_id = $2",
    "UPDATE manager_history SET tmdb_id = $3 WHERE kind = $1 AND tmdb_id = $2",
    "UPDATE title_exclusions SET tmdb_id = $3 WHERE kind = $1 AND tmdb_id = $2",
    "UPDATE title_list_added SET tmdb_id = $3 WHERE kind = $1 AND tmdb_id = $2",
    "UPDATE request_intents SET tmdb_id = $3 WHERE kind = $1 AND tmdb_id = $2",
    "UPDATE requests SET tmdb_id = $3 WHERE kind = $1 AND tmdb_id = $2",
    // Read again from the new record, or filled again by the next search.
    "DELETE FROM request_media WHERE kind = $1 AND tmdb_id IN ($2, $3)",
    "DELETE FROM request_rating_sets WHERE kind = $1 AND tmdb_id IN ($2, $3)",
    "DELETE FROM title_reads r USING titles t
         WHERE t.id = r.title_id AND t.kind = $1 AND t.tmdb_id IN ($2, $3)",
    "DELETE FROM native_search_offers WHERE kind = $1 AND tmdb_id IN ($2, $3)",
    "DELETE FROM native_search_checks WHERE tmdb_id IN ($2, $3) AND library_id IN
         (SELECT id FROM defined_libraries WHERE definition->>'kind' = $1)",
    "DELETE FROM native_search_titles WHERE tmdb_id IN ($2, $3) AND library_id IN
         (SELECT id FROM defined_libraries WHERE definition->>'kind' = $1)",
];

/// The tables with a TMDB number that keep the one they have, and why.
pub const STAYS: &[(&str, &str)] = &[
    ("titles", "written with the title itself"),
    ("metadata_cache", "the number of the record it is"),
    ("discover_items", "TMDB's own lists"),
    ("title_list_entries", "what the list says"),
    ("release_observations", "what the indexer says"),
    ("seerr_transfer_history", "what Seerr said"),
    (
        "monitoring_transfers",
        "a move that can be taken back keeps its title's number",
    ),
];

/// The tables [`MOVES`] changes.
pub fn moved() -> Vec<&'static str> {
    MOVES
        .iter()
        .filter_map(|sql| {
            let mut words = sql.split_whitespace();
            match words.next()? {
                "UPDATE" => words.next(),
                _ => words.nth(1),
            }
        })
        .collect()
}

/// The titles whose number is due: shows without one, and titles whose record is gone. Radarr holds
/// its movies by the number it says.
async fn due(pool: &PgPool) -> Result<Vec<Title>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{TITLE} LEFT JOIN title_reads r ON r.title_id = t.id AND r.tmdb_id = t.tmdb_id
         WHERE ((t.kind = 'show' AND t.tmdb_id IS NULL AND t.tvdb_id > 0)
                OR (r.lost_at IS NOT NULL AND (t.kind = 'show'
                    OR NOT EXISTS (SELECT FROM title_engines e WHERE e.title_id = t.id))))
           AND NOT EXISTS (SELECT FROM title_numbers n WHERE n.kind = t.kind
                AND n.known IN ('tvdb:' || t.tvdb_id, 'tmdb:' || t.tmdb_id)
                AND n.asked_at > now() - interval '7 days')
         ORDER BY t.id LIMIT $1"
    )))
    .bind(TITLES)
    .fetch_all(pool)
    .await
}

/// Give the titles that are due their number. How many have a new one.
pub async fn pass(pool: &PgPool, journal: &Journal, set: &ProviderSet) -> AppResult<usize> {
    let (mut given, mut refused) = (0, 0);
    for title in due(pool).await? {
        match settle(pool, journal, set, &title).await {
            Ok(Outcome::Now(_)) => given += 1,
            Ok(_) => {}
            Err(e @ (AppError::Db(_) | AppError::Internal(_))) => return Err(e),
            Err(e) => {
                tracing::debug!(title = title.id, error = %e, "a title's number could not be read");
                refused += 1;
                if refused >= REFUSED {
                    break;
                }
            }
        }
    }
    Ok(given)
}
