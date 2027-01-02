//! The media server: its libraries, its inventory and the titles it holds.
use super::*;

// The media server ------------------------------------------------------------------------------

/// A library section of the media server, as the server pass writes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerLibraryWrite {
    pub id: String,
    pub name: String,
    /// `movie`, `show`, `music`, `homevideo` or `photo`.
    pub kind: String,
    pub integration: String,
    pub section_key: String,
    pub managed_by: Option<String>,
    pub locations: Vec<String>,
}

/// Write the server's sections as libraries. A section the server no longer lists goes when
/// nothing names it. Returns the libraries removed.
pub async fn write_server_libraries(
    conn: &mut PgConnection,
    server: &str,
    libraries: &[ServerLibraryWrite],
) -> Result<u64, sqlx::Error> {
    for l in libraries {
        sqlx::query(
            "INSERT INTO libraries (id, name, kind, integration, section_key, managed_by, locations,
                                    updated_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, now())
             ON CONFLICT (id) DO UPDATE SET name = EXCLUDED.name, kind = EXCLUDED.kind,
                 integration = EXCLUDED.integration, section_key = EXCLUDED.section_key,
                 managed_by = EXCLUDED.managed_by, locations = EXCLUDED.locations,
                 updated_at = now()",
        )
        .bind(&l.id)
        .bind(&l.name)
        .bind(&l.kind)
        .bind(&l.integration)
        .bind(&l.section_key)
        .bind(&l.managed_by)
        .bind(&l.locations)
        .execute(&mut *conn)
        .await?;
    }
    let keep: Vec<String> = libraries.iter().map(|l| l.id.clone()).collect();
    sqlx::query(
        "DELETE FROM libraries l
         WHERE l.integration = $1 AND l.section_key IS NOT NULL AND NOT (l.id = ANY($2))
           AND NOT EXISTS (SELECT 1 FROM title_engines te WHERE te.library_id = l.id)
           AND NOT EXISTS (SELECT 1 FROM copies c WHERE c.library_id = l.id)
           AND NOT EXISTS (SELECT 1 FROM untracked_files u WHERE u.library_id = l.id)",
    )
    .bind(server)
    .bind(&keep)
    .execute(&mut *conn)
    .await
    .map(|r| r.rows_affected())
}

/// Legacy installations used the connector id across their inventory and playback history.
pub async fn legacy_plex_servers(conn: &mut PgConnection) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT candidate FROM (
            SELECT engine AS candidate FROM engine_state WHERE kind = 'plex'
            UNION SELECT server FROM title_server WHERE server_kind = 'plex'
            UNION SELECT server FROM plays WHERE server_kind = 'plex' AND (raw ? 'server' OR raw ? 'live')
            UNION SELECT integration FROM libraries WHERE section_key IS NOT NULL
                  AND (machine_id IS NOT NULL OR integration = 'plex')
         ) AS legacy
         WHERE candidate IS NOT NULL AND candidate NOT LIKE 'retired:%'
           AND NOT EXISTS (SELECT 1 FROM engine_state e WHERE e.engine = candidate AND e.kind <> 'plex')"
    ).fetch_all(conn).await
}

/// A different Plex authority must not inherit the previous token's sections or ratings, and a
/// change of credential or address removes no title. A row that holds a title keeps holding it,
/// with nothing the old credential said (section, ratings, plays, edition, added date), until the
/// new credential's first accepted pass reconciles it ([`write_title_server`]): a title that pass
/// no longer finds leaves then, with its event. The rows that hold nothing go. Libraries that
/// anchor manager-owned files stay, without their server attribution.
pub async fn clear_server_inventory(conn: &mut PgConnection, id: &str) -> Result<(), sqlx::Error> {
    lock_inventory(conn).await?;
    sqlx::query("DELETE FROM section_evidence WHERE library IN (SELECT id FROM libraries WHERE integration=$1)")
        .bind(id).execute(&mut *conn).await?;
    // Part numbers and file details belong to the old authority. Keep the titles
    // and any files from other sources even if the next listing never succeeds.
    let affected: Vec<i64> =
        sqlx::query_scalar("DELETE FROM copies WHERE engine = $1 RETURNING title_id")
            .bind(id)
            .fetch_all(&mut *conn)
            .await?;
    if !affected.is_empty() {
        sqlx::query(
            "DELETE FROM title_editions e WHERE e.title_id = ANY($1) AND e.set_by IS NULL
             AND NOT EXISTS (SELECT 1 FROM copies c
                             WHERE c.title_id = e.title_id AND c.edition_key = e.key)
             AND NOT EXISTS (SELECT 1 FROM untracked_files u
                             WHERE u.title_id = e.title_id AND u.edition_key = e.key)",
        )
        .bind(&affected)
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            "UPDATE title_editions e SET is_default = true, updated_at = now()
             FROM (SELECT DISTINCT ON (title_id) title_id, key FROM title_editions
                   WHERE title_id = ANY($1) ORDER BY title_id, rank, key) chosen
             WHERE e.title_id = chosen.title_id AND e.key = chosen.key
               AND NOT EXISTS (SELECT 1 FROM title_editions d
                               WHERE d.title_id = e.title_id AND d.is_default)",
        )
        .bind(&affected)
        .execute(&mut *conn)
        .await?;
    }
    sqlx::query("DELETE FROM title_server WHERE server = $1 AND NOT native_holding")
        .bind(id)
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        "UPDATE title_server SET library_id = NULL, critic_rating = NULL, critic_image = NULL,
                audience_rating = NULL, audience_image = NULL, plays = 0, last_played = NULL,
                edition = NULL, added_at = NULL, rating_sources = '[]'
         WHERE server = $1",
    )
    .bind(id)
    .execute(&mut *conn)
    .await?;
    write_server_libraries(conn, id, &[]).await?;
    sqlx::query(
        "UPDATE libraries SET section_key=NULL, machine_id=NULL, locations='{}', managed_by=NULL,
                name=id, integration=NULL
         WHERE integration=$1 AND section_key IS NOT NULL",
    )
    .bind(id)
    .execute(conn)
    .await?;
    Ok(())
}

/// What the server says about one of its items.
#[derive(Debug, Clone, PartialEq)]
pub struct TitleServerWrite {
    pub server_kind: &'static str,
    pub rating_sources: Vec<singularr_sdk::model::RatingSource>,
    pub rating_key: String,
    pub title: String,
    pub year: Option<i32>,
    /// `movie` or `show`.
    pub kind: String,
    pub library_id: String,
    pub tmdb: Option<i64>,
    pub tvdb: Option<i64>,
    pub imdb: Option<String>,
    /// A provider the server listed with two or more different ids: its ids. The item then
    /// stands alone (`server_identity::lists_ids`) and only links, to a title whose id for that
    /// provider, if it has one, is one of them; it never introduces or refreshes a title.
    pub listed: singularr_sdk::kinds::ListedIds,
    pub critic_rating: Option<f64>,
    pub critic_image: Option<String>,
    pub audience_rating: Option<f64>,
    pub audience_image: Option<String>,
    pub plays: i64,
    pub last_played: Option<DateTime<Utc>>,
    pub edition: Option<String>,
    pub added_at: Option<DateTime<Utc>>,
}

/// How many sections and how many matched items of a media server the read model holds: what
/// a new listing is compared with before it may replace them; and how many rows a change of
/// credential or address kept that still hold a title ([`clear_server_inventory`], no section).
/// Those count as no section and no item, so the new credential's first listing starts from an
/// empty baseline; while they hold titles, a listing with nothing in it is no answer.
pub async fn server_counts(pool: &PgPool, server: &str) -> Result<(i64, i64, i64), sqlx::Error> {
    sqlx::query_as::<_, (i64, i64, i64)>(
        "SELECT (SELECT count(*) FROM libraries
                 WHERE integration = $1 AND section_key IS NOT NULL),
                (SELECT count(*) FROM title_server WHERE server = $1 AND library_id IS NOT NULL),
                (SELECT count(*) FROM title_server
                 WHERE server = $1 AND library_id IS NULL AND native_holding)",
    )
    .bind(server)
    .fetch_one(pool)
    .await
}

/// Serialize catalog identity decisions across server inventories, manager listings and pruning.
/// Different jobs can claim or release the last reference to the same title. Reads use MVCC.
pub async fn lock_inventory(conn: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('singularr.catalog.inventory', 0))")
        .execute(conn)
        .await
        .map(|_| ())
}

#[derive(Debug, sqlx::FromRow)]
pub struct ServerTitleChange {
    pub id: i64,
    pub kind: String,
    pub title: String,
    pub tmdb_id: Option<i64>,
}

#[derive(Default)]
pub struct ServerInventory {
    pub matched: u64,
    pub added: Vec<ServerTitleChange>,
    pub updated: Vec<ServerTitleChange>,
    pub removed: Vec<ServerTitleChange>,
    /// The titles the pass holds that, before it, nothing but a Native library's choice held:
    /// wanted titles that arrived.
    pub arrived: Vec<ServerTitleChange>,
}

impl ServerInventory {
    /// What the journal says of a pass. A wanted title listed for the first time (`arrived`, Native
    /// monitoring) is a title added that is not new to the catalog: the notifier sends it as a new
    /// title. `quiet`: titles that were there before and are no news.
    pub fn events(
        &self,
        engine: &str,
        actor: &str,
        quiet: &std::collections::HashSet<i64>,
    ) -> Vec<crate::core::journal::NewEvent> {
        let mut out = Vec::new();
        for (kind, arrived, changes) in [
            ("title_added", false, &self.added),
            ("title_added", true, &self.arrived),
            ("title_updated", false, &self.updated),
            ("title_removed", false, &self.removed),
        ] {
            for change in changes {
                let quiet = quiet.contains(&change.id);
                if arrived && quiet {
                    continue;
                }
                let mut body = serde_json::json!({
                    "title_id": change.id,
                    "kind": change.kind,
                    "title": change.title,
                    "tmdb_id": change.tmdb_id,
                    "engine": engine,
                    "new_to_catalog": kind == "title_added" && !arrived && !quiet,
                    "gone_from_catalog": kind == "title_removed",
                });
                if arrived {
                    body["arrived"] = serde_json::json!(true);
                }
                out.push(crate::core::journal::event(
                    kind, "title", change.id, actor, body,
                ));
            }
        }
        out
    }
}

/// Which of the titles a server lists are the catalog's own.
#[derive(Debug, Clone, Copy)]
pub(crate) enum OwnTitles<'a> {
    /// Every one it lists: the Native path.
    All,
    /// Every one but those of these sections, whose libraries Singularr reads itself: they only
    /// link to its titles.
    AllBut(&'a std::collections::HashSet<String>),
    /// Those of the sections Native libraries stand for (library ids; none: no title): the
    /// Connected path, where a manager brings in the titles of every other section.
    Sections(&'a std::collections::HashSet<String>),
}

impl OwnTitles<'_> {
    fn holds(self, library: &str) -> bool {
        match self {
            Self::All => true,
            Self::AllBut(ids) => !ids.contains(library),
            Self::Sections(ids) => ids.contains(library),
        }
    }
}

/// Reconcile the complete listing for one server, inside the inventory transaction.
/// Connected listings identify existing titles. A server whose titles are the catalog's own on the
/// Native path (`native`) can additionally introduce a navigable title whose media kind and TMDB
/// identity are known, and holds the titles it lists. A Plex row holds its title on either path
/// while no manager links the title: a title leaves when the server no longer lists it, never
/// because the path changed.
pub async fn write_title_server(
    conn: &mut PgConnection,
    server: &str,
    rows: &[TitleServerWrite],
    native: bool,
) -> Result<ServerInventory, sqlx::Error> {
    let none = std::collections::HashSet::new();
    let own = if native {
        OwnTitles::All
    } else {
        OwnTitles::Sections(&none)
    };
    write_title_server_at(conn, server, rows, own, None).await
}

/// A collected Native listing is only as fresh as the start of its read.
pub(crate) async fn write_title_server_at(
    conn: &mut PgConnection,
    server: &str,
    rows: &[TitleServerWrite],
    own: OwnTitles<'_>,
    observed_at: Option<chrono::DateTime<chrono::Utc>>,
) -> Result<ServerInventory, sqlx::Error> {
    let none = std::collections::HashSet::new();
    reconcile(conn, server, rows, own, &none, observed_at).await
}

/// The same for the libraries Singularr reads itself. `same`: the items written as they are
/// already, which are only seen again.
pub(crate) async fn write_own_titles(
    conn: &mut PgConnection,
    server: &str,
    rows: &[TitleServerWrite],
    same: &std::collections::HashSet<String>,
    observed_at: Option<chrono::DateTime<chrono::Utc>>,
) -> Result<ServerInventory, sqlx::Error> {
    let keys: Vec<&str> = same.iter().map(String::as_str).collect();
    sqlx::query(
        "UPDATE title_server SET seen_at = coalesce($3, clock_timestamp()), listed_episodes = NULL,
                readable_movie_parts = NULL, readable_episode_parts = NULL
         WHERE server = $1 AND rating_key = ANY($2)",
    )
    .bind(server)
    .bind(&keys)
    .bind(observed_at)
    .execute(&mut *conn)
    .await?;
    reconcile(conn, server, rows, OwnTitles::All, same, observed_at).await
}

async fn reconcile(
    conn: &mut PgConnection,
    server: &str,
    rows: &[TitleServerWrite],
    own: OwnTitles<'_>,
    same: &std::collections::HashSet<String>,
    observed_at: Option<chrono::DateTime<chrono::Utc>>,
) -> Result<ServerInventory, sqlx::Error> {
    // Include replaced rating keys as well as removed items.
    let previous: Vec<i64> = sqlx::query_scalar(
        "SELECT DISTINCT title_id FROM title_server WHERE server = $1 AND native_holding",
    )
    .bind(server)
    .fetch_all(&mut *conn)
    .await?;
    let held_before: std::collections::HashSet<i64> = previous.iter().copied().collect();
    // The titles the pass finds that this server did not hold: each may be a wanted title that
    // arrived. A title this pass brought in through another item is new to the catalog, never
    // arrived.
    let mut fresh = Vec::new();
    let mut introduced = std::collections::HashSet::new();
    let identities = super::server_identity::identities(rows);
    let mut inventory = ServerInventory::default();
    let mut observed = Vec::with_capacity(rows.len());
    let mut conflicts = std::collections::HashSet::new();
    for (r, identity) in rows.iter().zip(identities) {
        if same.contains(&r.rating_key) {
            observed.push(r.rating_key.as_str());
            inventory.matched += 1;
            continue;
        }
        let Some(super::server_identity::Identity {
            tmdb,
            tvdb,
            imdb,
            description,
        }) = identity
        else {
            conflicts.insert(r.rating_key.as_str());
            continue;
        };
        if !matches!(r.kind.as_str(), "movie" | "show") {
            continue;
        }
        let lists_ids = super::server_identity::lists_ids(r);
        if tmdb.is_none() && tvdb.is_none() && imdb.is_none() && !lists_ids {
            continue;
        }
        let listed_imdb = super::server_identity::imdb_ids(&r.listed.imdb);
        let record =
            sqlx::query_as::<_, (i64, bool, bool)>(include_str!("record_server_title.sql"))
                .bind(server)
                .bind(&r.rating_key)
                .bind(&r.library_id)
                .bind(r.critic_rating)
                .bind(&r.critic_image)
                .bind(r.audience_rating)
                .bind(&r.audience_image)
                .bind(r.plays)
                .bind(r.last_played)
                .bind(&r.edition)
                .bind(r.added_at)
                .bind(&r.kind)
                .bind(tmdb)
                .bind(tvdb)
                .bind(imdb)
                .bind(r.server_kind)
                .bind(Json(&r.rating_sources))
                .bind(own.holds(&r.library_id))
                .bind(description.title.trim())
                .bind(ingest::sort_name(description.title.trim()))
                .bind(description.year.filter(|y| *y > 0))
                .bind(r.server_kind == "plex")
                .bind(&r.listed.tmdb)
                .bind(&r.listed.tvdb)
                .bind(&listed_imdb)
                .bind(observed_at)
                .fetch_optional(&mut *conn)
                .await?;
        if let Some((id, added, updated)) = record {
            observed.push(r.rating_key.as_str());
            inventory.matched += 1;
            if added {
                introduced.insert(id);
            } else if !held_before.contains(&id) && !introduced.contains(&id) {
                fresh.push(id);
            }
            if added || updated {
                let change = ServerTitleChange {
                    id,
                    kind: r.kind.clone(),
                    title: description.title.trim().into(),
                    tmdb_id: tmdb,
                };
                if added {
                    inventory.added.push(change);
                } else {
                    inventory.updated.push(change);
                }
            }
        }
    }
    sqlx::query("DELETE FROM title_server WHERE server = $1 AND NOT (rating_key = ANY($2))")
        .bind(server)
        .bind(&observed)
        .execute(&mut *conn)
        .await?;
    record_coverage(conn, server, rows, &observed, &conflicts).await?;
    inventory.arrived = arrived_titles(conn, server, &fresh).await?;
    if !inventory.arrived.is_empty() {
        // An arrival is journaled as one; its refresh is part of it.
        let arrived: std::collections::HashSet<i64> =
            inventory.arrived.iter().map(|t| t.id).collect();
        inventory.updated.retain(|t| !arrived.contains(&t.id));
    }
    inventory.removed = remove_unheld_titles(conn, &previous).await?;
    Ok(inventory)
}

// Connected cannot create a title for an unseen Plex entry. Keep unmatched
// labels and provider ids outside the catalog, in the same transaction as the
// successful observations. Never store links, keys, paths or arbitrary payloads.
async fn record_coverage(
    conn: &mut PgConnection,
    server: &str,
    rows: &[TitleServerWrite],
    observed: &[&str],
    conflicts: &std::collections::HashSet<&str>,
) -> Result<(), sqlx::Error> {
    let observed: std::collections::HashSet<_> = observed.iter().copied().collect();
    let mut sections = std::collections::HashMap::<&str, (i64, Vec<serde_json::Value>)>::new();
    for r in rows {
        let (total, list) = sections.entry(&r.library_id).or_default();
        *total += 1;
        if observed.contains(r.rating_key.as_str()) || list.len() >= 5000 {
            continue;
        }
        let label = |s: &str| {
            if crate::core::safe_label(s) {
                s.chars().take(240).collect::<String>()
            } else {
                "Hidden".to_owned()
            }
        };
        list.push(
            serde_json::json!({"title":label(&r.title),"year":r.year,"tmdb":r.tmdb,"tvdb":r.tvdb,
            "imdb":super::server_identity::imdb_id(r.imdb.as_deref()),"edition":r.edition.as_deref().map(label),
            "conflict":conflicts.contains(r.rating_key.as_str()) || super::server_identity::lists_ids(r)}),
        );
    }
    let libraries:Vec<String>=sqlx::query_scalar("SELECT id FROM libraries WHERE integration=$1 AND section_key IS NOT NULL AND kind IN ('movie','show') AND updated_at=now()")
        .bind(server).fetch_all(&mut *conn).await?;
    for id in libraries {
        let (total, items) = sections.remove(id.as_str()).unwrap_or_default();
        sqlx::query("INSERT INTO section_evidence(library,observed_at,total,unmatched) VALUES($1,now(),$2,$3)
            ON CONFLICT(library) DO UPDATE SET observed_at=EXCLUDED.observed_at,total=EXCLUDED.total,unmatched=EXCLUDED.unmatched")
        .bind(id).bind(total).bind(Json(items)).execute(&mut *conn).await?;
    }
    Ok(())
}

/// Of the titles a pass found that this server did not hold before it, those it holds now that
/// nothing but a Native library's choice held: no other server's row that holds them, no
/// manager's link, and a choice, on or off, in a library that is not archived. They arrived.
async fn arrived_titles(
    conn: &mut PgConnection,
    server: &str,
    fresh: &[i64],
) -> Result<Vec<ServerTitleChange>, sqlx::Error> {
    if fresh.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        "SELECT t.id, t.kind, t.title, t.tmdb_id FROM titles t
         WHERE t.id = ANY($1)
           AND EXISTS (SELECT 1 FROM title_server ts
                       WHERE ts.title_id = t.id AND ts.server = $2 AND ts.native_holding)
           AND NOT EXISTS (SELECT 1 FROM title_server ts
                           WHERE ts.title_id = t.id AND ts.server <> $2 AND ts.native_holding)
           AND NOT EXISTS (SELECT 1 FROM title_engines te WHERE te.title_id = t.id)
           AND EXISTS (SELECT 1 FROM native_monitoring m
                       JOIN defined_libraries d ON d.id = m.library_id AND NOT d.archived
                       WHERE m.kind = t.kind AND m.tmdb_id = t.tmdb_id)
         ORDER BY t.id",
    )
    .bind(fresh)
    .bind(server)
    .fetch_all(conn)
    .await
}

/// What makes a title `t` nobody's: see [`remove_unheld_titles`].
pub const UNHELD: &str =
    "NOT EXISTS (SELECT 1 FROM title_server ts WHERE ts.title_id=t.id AND ts.native_holding)
     AND NOT EXISTS (SELECT 1 FROM title_engines te WHERE te.title_id=t.id)
     AND NOT EXISTS (SELECT 1 FROM native_monitoring m
                     JOIN defined_libraries d ON d.id = m.library_id AND NOT d.archived
                     WHERE m.kind = t.kind AND m.tmdb_id = t.tmdb_id)";

/// Remove the candidates nothing holds: no media server row that holds them, no manager's link,
/// and no Native library's choice, on or off, in a library that is not archived
/// (`native_monitoring`, 0073, by kind and TMDB id). A title a choice holds stays when the
/// server drops it, and reads Missing or Unmonitored; a title only choices held leaves when
/// Remove from library takes the last of them or their library is archived
/// (`api/monitoring.rs`, `api/defined_libraries.rs`), which sets it aside first (`shelf`).
pub async fn remove_unheld_titles(
    conn: &mut PgConnection,
    candidates: &[i64],
) -> Result<Vec<ServerTitleChange>, sqlx::Error> {
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "DELETE FROM titles t WHERE t.id = ANY($1) AND {UNHELD}
         RETURNING id,kind,title,tmdb_id"
    )))
    .bind(candidates)
    .fetch_all(conn)
    .await
}
