//! The titles an archived library takes out of the catalog, set aside until it comes back.
//!
//! Archiving removes the titles only that library held, and everything that hangs on a title goes
//! with it. They are kept here row by row first, so that bringing the library back gives the same
//! titles under the same ids: with their tags, files, episodes and release records, and with the
//! plays, requests and runs that were theirs.
use super::store::{ServerTitleChange, UNHELD};
use sqlx::{AssertSqlSafe, PgConnection};

/// What goes with a title and comes back with it. Managers' and media servers' own rows do not:
/// their next pass writes them.
const WITH: [&str; 8] = [
    "title_tags",
    "file_releases",
    "seasons",
    "episodes",
    "title_editions",
    "title_reads",
    "title_days",
    "copies",
];

/// What only points at a title, by its own id, with that id's type.
const POINTING: [(&str, &str); 4] = [
    ("plays", "bigint"),
    ("requests", "bigint"),
    ("processing_runs", "text"),
    ("processing_rule_log", "bigint"),
];

/// How many of `candidates` leave the catalog when `library` holds nothing any more: neither
/// through a choice nor through the files Singularr found in its folders ([`release`]).
pub async fn leaving(
    conn: &mut PgConnection,
    library: &str,
    candidates: &[i64],
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT count(*) FROM titles t WHERE t.id = ANY($1)
         AND NOT EXISTS (SELECT 1 FROM title_server ts WHERE ts.title_id=t.id AND ts.native_holding
                         AND NOT (ts.server = 'singularr' AND ts.library_id = $2))
         AND NOT EXISTS (SELECT 1 FROM title_server p
                         JOIN libraries l ON l.id = p.library_id AND l.integration = p.server
                         WHERE p.title_id = t.id AND p.server_kind = 'plex')
         AND NOT EXISTS (SELECT 1 FROM title_engines te WHERE te.title_id=t.id)
         AND NOT EXISTS (SELECT 1 FROM native_monitoring m
                         JOIN defined_libraries d ON d.id = m.library_id AND NOT d.archived
                         WHERE m.kind = t.kind AND m.tmdb_id = t.tmdb_id AND m.library_id <> $2)",
    )
    .bind(candidates)
    .bind(library)
    .fetch_one(conn)
    .await
}

/// The managers and Plex servers that list any of `candidates` themselves: those titles stay in
/// the catalog.
pub async fn others_with(
    conn: &mut PgConnection,
    candidates: &[i64],
) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT engine FROM title_engines WHERE title_id = ANY($1)
         UNION SELECT p.server FROM title_server p
               JOIN libraries l ON l.id = p.library_id AND l.integration = p.server
               WHERE p.title_id = ANY($1) AND p.server_kind = 'plex'
                 AND NOT EXISTS (SELECT 1 FROM title_engines te WHERE te.title_id = p.title_id)
         ORDER BY 1",
    )
    .bind(candidates)
    .fetch_all(conn)
    .await
}

/// The library gives up what Singularr found in its folders, as it gives up its choices by being
/// archived: a title Plex lists is held through Plex from now on, and one nothing else holds is
/// set aside next ([`shelve`]). The next reading of the folders would only remove it. It takes
/// the library's files away, and finds them again when the library is back.
pub async fn release(
    conn: &mut PgConnection,
    library: &str,
    candidates: &[i64],
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM title_server WHERE server = 'singularr' AND library_id = $1")
        .bind(library)
        .execute(&mut *conn)
        .await?;
    super::store::hand_to_plex(conn, candidates).await
}

/// Set those of `candidates` aside that nothing holds: the ones `remove_unheld_titles` removes
/// right after, in the same transaction.
pub async fn shelve(
    conn: &mut PgConnection,
    library: &str,
    candidates: &[i64],
) -> Result<u64, sqlx::Error> {
    if candidates.is_empty() {
        return Ok(0);
    }
    let mut parts = vec!["'titles', jsonb_build_array(to_jsonb(t))".to_string()];
    for table in WITH {
        parts.push(format!(
            "'{table}', (SELECT coalesce(jsonb_agg(to_jsonb(x)), '[]') FROM {table} x WHERE x.title_id = t.id)"
        ));
    }
    for (table, _) in POINTING {
        parts.push(format!(
            "'{table}', (SELECT coalesce(jsonb_agg(x.id), '[]') FROM {table} x WHERE x.title_id = t.id)"
        ));
    }
    let held = parts.join(", ");
    Ok(sqlx::query(AssertSqlSafe(format!(
        "INSERT INTO shelved_titles (library_id, title_id, kind, tmdb_id, held)
         SELECT $2, t.id, t.kind, t.tmdb_id, jsonb_build_object({held})
         FROM titles t WHERE t.id = ANY($1) AND {UNHELD}
         ON CONFLICT (library_id, title_id) DO UPDATE SET held = EXCLUDED.held, shelved_at = now()"
    )))
    .bind(candidates)
    .bind(library)
    .execute(conn)
    .await?
    .rows_affected())
}

/// The columns of `table` the rows set aside have. A column added since takes its default, and a
/// generated one is worked out again.
async fn columns(
    conn: &mut PgConnection,
    library: &str,
    table: &str,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT string_agg(quote_ident(a.attname), ', ' ORDER BY a.attnum)
         FROM pg_attribute a
         WHERE a.attrelid = to_regclass($2) AND a.attnum > 0 AND NOT a.attisdropped
           AND a.attgenerated = '' AND a.attname IN (
               SELECT jsonb_object_keys(one.held) FROM (
                   SELECT s.held->$2->0 AS held FROM shelved_titles s
                   WHERE s.library_id = $1 AND jsonb_array_length(s.held->$2) > 0 LIMIT 1) one)",
    )
    .bind(library)
    .bind(table)
    .fetch_one(conn)
    .await
}

/// Bring a library's titles back. One the catalog has again meanwhile, from another library or a
/// service, stays as it is there and takes its tags, plays, requests and runs back. Returns the
/// titles that are in the catalog again through this.
pub async fn unshelve(
    conn: &mut PgConnection,
    library: &str,
) -> Result<Vec<ServerTitleChange>, sqlx::Error> {
    // Where each title is now: itself, or the one that stands for it since.
    sqlx::query(
        "CREATE TEMPORARY TABLE unshelved ON COMMIT DROP AS
         SELECT s.title_id AS was, coalesce(now.id, s.title_id) AS id, now.id IS NULL AS back
         FROM shelved_titles s LEFT JOIN LATERAL (
             SELECT t.id FROM titles t
             WHERE t.kind = s.kind AND (t.tmdb_id = s.tmdb_id OR t.id = s.title_id
                OR t.ext_key = s.held->'titles'->0->>'ext_key')
             ORDER BY t.tmdb_id IS DISTINCT FROM s.tmdb_id, t.id LIMIT 1) now ON true
         WHERE s.library_id = $1",
    )
    .bind(library)
    .execute(&mut *conn)
    .await?;
    for table in std::iter::once("titles").chain(WITH) {
        let Some(list) = columns(conn, library, table).await? else {
            continue;
        };
        // A file of a library row that is gone is left to the next reading of the folders.
        let only = if table == "copies" {
            " AND EXISTS (SELECT FROM libraries l WHERE l.id = r.library_id)"
        } else {
            ""
        };
        sqlx::query(AssertSqlSafe(format!(
            "INSERT INTO {table} ({list}) OVERRIDING SYSTEM VALUE
             SELECT {} FROM shelved_titles s JOIN unshelved u ON u.was = s.title_id AND u.back
             CROSS JOIN LATERAL jsonb_populate_recordset(NULL::{table}, s.held->'{table}') r
             WHERE s.library_id = $1{only} ON CONFLICT DO NOTHING",
            list.split(", ")
                .map(|c| format!("r.{c}"))
                .collect::<Vec<_>>()
                .join(", ")
        )))
        .bind(library)
        .execute(&mut *conn)
        .await?;
    }
    sqlx::query(
        "INSERT INTO title_tags (title_id, tag, set_by)
         SELECT u.id, r.tag, r.set_by FROM shelved_titles s
         JOIN unshelved u ON u.was = s.title_id AND NOT u.back
         CROSS JOIN LATERAL jsonb_populate_recordset(NULL::title_tags, s.held->'title_tags') r
         WHERE s.library_id = $1 ON CONFLICT DO NOTHING",
    )
    .bind(library)
    .execute(&mut *conn)
    .await?;
    for (table, id) in POINTING {
        sqlx::query(AssertSqlSafe(format!(
            "UPDATE {table} x SET title_id = p.title FROM (
                 SELECT e.value::{id} AS id, u.id AS title
                 FROM shelved_titles s JOIN unshelved u ON u.was = s.title_id
                 CROSS JOIN LATERAL jsonb_array_elements_text(s.held->'{table}') e
                 WHERE s.library_id = $1) p
             WHERE x.id = p.id AND x.title_id IS NULL
               AND EXISTS (SELECT FROM titles t WHERE t.id = p.title)"
        )))
        .bind(library)
        .execute(&mut *conn)
        .await?;
    }
    let back = sqlx::query_as(
        "SELECT t.id, t.kind, t.title, t.tmdb_id FROM titles t JOIN unshelved u ON u.id = t.id AND u.back
         ORDER BY t.id",
    )
    .fetch_all(&mut *conn)
    .await?;
    sqlx::query("DELETE FROM shelved_titles WHERE library_id = $1")
        .bind(library)
        .execute(&mut *conn)
        .await?;
    sqlx::query("DROP TABLE unshelved").execute(conn).await?;
    Ok(back)
}
