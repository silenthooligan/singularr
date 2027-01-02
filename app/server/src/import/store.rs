//! SQL over `native_imports` and `native_import_files`, and what the import reads of the grabs,
//! the downloads and the libraries.

use super::model::{FileRow, ImportQuery, ImportRow};
use crate::catalog::defined::ImportMode;
use crate::core::model::Paging;
use chrono::{DateTime, Utc};
use singularr_platform::placement::Method;
use sqlx::{PgConnection, PgPool, Postgres, QueryBuilder};

const IMPORT: &str = "SELECT i.id, i.grab_act_id, i.client, i.download_id, i.library_id,
        i.library_revision, i.kind, i.tmdb_id, i.title_id, i.title, i.year, i.season, i.episodes,
        i.edition, i.profile, i.request_id, i.intent_id, i.release, i.protocol, i.content_path,
        i.size_bytes, i.save_path, i.state, i.wait_class, i.wait_reason, i.waiting_since,
        i.revision, i.created_at, i.updated_at, i.closed_at, i.closed_why, i.replace_problem,
        i.matched_by, i.method, i.picked, i.by_names, i.origin
    FROM native_imports i";

const FILE: &str = "SELECT f.import_id, f.ordinal, f.relative, f.source, f.size_bytes, f.version,
        f.print, f.links, f.kind, f.probe, f.season, f.episodes, f.cut, f.cut_label, f.matched_by,
        f.decision, f.destination, f.convention, f.state, f.reason, f.confirmed_by, f.content,
        f.placement, f.act_id, f.receipt, f.placed_at, f.plex_item, f.plex_part, f.plex_edition, f.in_server_at
    FROM native_import_files f";

/// An import for every completed download a confirmed grab names that no import names yet, with
/// the grab's facts and the download's save folder, in the caller's transaction. A grab for a
/// library whose revision is not Native is left alone, and so is a download that is not the
/// grab's own: one a manager's queue claims (its grab history alone claims nothing), one in
/// another category. A torrent added again under the hash gets its import, which holds at its
/// first step. The grab's act is the key: what another pass wrote first is not written again.
/// Returns the imports written.
pub async fn start(conn: &mut PgConnection) -> Result<Vec<ImportRow>, sqlx::Error> {
    sqlx::query_as::<_, ImportRow>(
        "INSERT INTO native_imports AS i (grab_act_id, client, download_id, library_id,
             library_revision, kind, tmdb_id, title_id, title, year, season, episodes, edition,
             profile, request_id, intent_id, release, protocol, content_path, size_bytes,
             save_path)
         SELECT g.act_id, g.client, g.download_id, g.library_id, g.library_revision, g.kind,
             g.tmdb_id, g.title_id, g.title, g.year, g.season, g.episodes, g.edition, g.profile,
             g.request_id, g.intent_id, g.release, g.protocol, d.content_path, d.size_bytes,
             d.save_path
         FROM native_grabs g
         JOIN acts a ON a.id = g.act_id AND a.state = 'confirmed'
         JOIN downloads d ON d.client = g.client AND d.hash = g.download_id
             AND d.absent_since IS NULL
         JOIN defined_library_revisions r ON r.library_id = g.library_id
             AND r.revision = g.library_revision
         WHERE g.download_id IS NOT NULL
           AND (d.owner IS NULL OR d.owner_source IS DISTINCT FROM 'queue')
           AND lower(nullif(d.category, '')) IS NOT DISTINCT FROM lower(nullif(g.category, ''))
           AND r.definition->'choices'->>'mode' = 'native'
           AND (CASE WHEN d.protocol = 'usenet' THEN coalesce(d.status = 'completed', false)
                ELSE d.progress >= 1 END)
           AND NOT EXISTS (SELECT 1 FROM native_imports n WHERE n.grab_act_id = g.act_id)
         ORDER BY g.act_id
         ON CONFLICT (grab_act_id) DO NOTHING
         RETURNING i.id, i.grab_act_id, i.client, i.download_id, i.library_id,
             i.library_revision, i.kind, i.tmdb_id, i.title_id, i.title, i.year, i.season,
             i.episodes, i.edition, i.profile, i.request_id, i.intent_id, i.release, i.protocol,
             i.content_path, i.size_bytes, i.save_path, i.state, i.wait_class, i.wait_reason,
             i.waiting_since, i.revision, i.created_at, i.updated_at, i.closed_at, i.closed_why,
             i.replace_problem, i.matched_by, i.method, i.picked, i.by_names, i.origin",
    )
    .fetch_all(conn)
    .await
}

/// An import the owner starts for a download no grab names, from the row as it would be, with the
/// download's added time as listed. `None`: another import by hand of the download is open.
pub async fn start_by_hand(
    conn: &mut PgConnection,
    row: &ImportRow,
    added: Option<DateTime<Utc>>,
) -> Result<Option<ImportRow>, sqlx::Error> {
    let id: Option<i64> = sqlx::query_scalar(
        "INSERT INTO native_imports (client, download_id, download_added_at, library_id,
             library_revision, kind, tmdb_id, title_id, title, year, season, episodes, profile,
             release, protocol, content_path, size_bytes, save_path, method, picked, by_names,
             origin)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18,
                 $19, $20, $21, $22)
         ON CONFLICT DO NOTHING RETURNING id",
    )
    .bind(&row.client)
    .bind(&row.download_id)
    .bind(added)
    .bind(&row.library_id)
    .bind(row.library_revision)
    .bind(&row.kind)
    .bind(row.tmdb_id)
    .bind(row.title_id)
    .bind(&row.title)
    .bind(row.year)
    .bind(row.season)
    .bind(&row.episodes)
    .bind(&row.profile)
    .bind(&row.release)
    .bind(&row.protocol)
    .bind(&row.content_path)
    .bind(row.size_bytes)
    .bind(&row.save_path)
    .bind(&row.method)
    .bind(&row.picked)
    .bind(&row.by_names)
    .bind(&row.origin)
    .fetch_optional(&mut *conn)
    .await?;
    match id {
        Some(id) => lock(conn, id).await,
        None => Ok(None),
    }
}

/// Whether another import of the download is open.
pub async fn another_open(
    conn: &mut PgConnection,
    client: &str,
    download: &str,
    id: i64,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM native_imports
          WHERE client = $1 AND download_id = $2 AND id <> $3 AND closed_at IS NULL)",
    )
    .bind(client)
    .bind(download)
    .bind(id)
    .fetch_one(conn)
    .await
}

/// Who matched an import's files by hand, in the transaction that writes the match.
pub async fn matched_by(conn: &mut PgConnection, id: i64, actor: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE native_imports SET matched_by = $2 WHERE id = $1")
        .bind(id)
        .bind(actor)
        .execute(conn)
        .await
        .map(|_| ())
}

/// The open imports a pass takes: those looked at longest ago first, at most `limit`, but none
/// before its next look.
pub async fn take_open(pool: &PgPool, limit: i64) -> Result<Vec<ImportRow>, sqlx::Error> {
    sqlx::query_as::<_, ImportRow>(sqlx::AssertSqlSafe(format!(
        "{IMPORT} WHERE i.closed_at IS NULL
           AND (i.next_look_at IS NULL OR i.next_look_at <= now())
         ORDER BY i.looked_at NULLS FIRST, i.id LIMIT $1"
    )))
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// One import, while it is open and due a look.
pub async fn due(pool: &PgPool, id: i64) -> Result<Option<ImportRow>, sqlx::Error> {
    sqlx::query_as::<_, ImportRow>(sqlx::AssertSqlSafe(format!(
        "{IMPORT} WHERE i.id = $1 AND i.closed_at IS NULL
           AND (i.next_look_at IS NULL OR i.next_look_at <= now())"
    )))
    .bind(id)
    .fetch_optional(pool)
    .await
}

/// An import a pass steps now: the next pass takes the others first.
pub async fn looked(pool: &PgPool, id: i64) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE native_imports SET looked_at = now() WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await
        .map(|_| ())
}

/// An import whose wait is read again later: no pass looks at it for `seconds`. A Retry asked
/// since the pass looked at it keeps its look now.
pub async fn look_later(pool: &PgPool, id: i64, seconds: i64) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE native_imports SET next_look_at = now() + make_interval(secs => $2::float8)
         WHERE id = $1 AND (retried_at IS NULL OR retried_at <= looked_at)",
    )
    .bind(id)
    .bind(seconds as f64)
    .execute(pool)
    .await
    .map(|_| ())
}

/// The owner's Retry of an import, in the caller's transaction: `false` when another was asked
/// within `seconds`. A pass looks at it at once.
pub async fn retried(conn: &mut PgConnection, id: i64, seconds: i64) -> Result<bool, sqlx::Error> {
    let done: Option<i64> = sqlx::query_scalar(
        "UPDATE native_imports SET retried_at = now(), next_look_at = NULL
         WHERE id = $1
           AND (retried_at IS NULL OR retried_at <= now() - make_interval(secs => $2::float8))
         RETURNING id",
    )
    .bind(id)
    .bind(seconds as f64)
    .fetch_optional(conn)
    .await?;
    Ok(done.is_some())
}

/// One import.
pub async fn one(pool: &PgPool, id: i64) -> Result<Option<ImportRow>, sqlx::Error> {
    sqlx::query_as::<_, ImportRow>(sqlx::AssertSqlSafe(format!("{IMPORT} WHERE i.id = $1")))
        .bind(id)
        .fetch_optional(pool)
        .await
}

/// One import, its row locked until the caller's transaction ends.
pub async fn lock(conn: &mut PgConnection, id: i64) -> Result<Option<ImportRow>, sqlx::Error> {
    sqlx::query_as::<_, ImportRow>(sqlx::AssertSqlSafe(format!(
        "{IMPORT} WHERE i.id = $1 FOR UPDATE"
    )))
    .bind(id)
    .fetch_optional(conn)
    .await
}

/// Whether the import is still at `revision`, its row locked for the caller's transaction. A row
/// another writer holds is skipped: `false`.
pub async fn hold(conn: &mut PgConnection, id: i64, revision: i64) -> Result<bool, sqlx::Error> {
    let found: Option<i64> = sqlx::query_scalar(
        "SELECT revision FROM native_imports WHERE id = $1 FOR UPDATE SKIP LOCKED",
    )
    .bind(id)
    .fetch_optional(conn)
    .await?;
    Ok(found == Some(revision))
}

/// The files of an import, in their order.
pub async fn files(pool: &PgPool, id: i64) -> Result<Vec<FileRow>, sqlx::Error> {
    sqlx::query_as::<_, FileRow>(sqlx::AssertSqlSafe(format!(
        "{FILE} WHERE f.import_id = $1 ORDER BY f.ordinal"
    )))
    .bind(id)
    .fetch_all(pool)
    .await
}

/// The files of these imports, each with its import.
pub async fn files_of(pool: &PgPool, ids: &[i64]) -> Result<Vec<(i64, FileRow)>, sqlx::Error> {
    #[derive(sqlx::FromRow)]
    struct Owned {
        import_id: i64,
        #[sqlx(flatten)]
        file: FileRow,
    }
    let rows = sqlx::query_as::<_, Owned>(sqlx::AssertSqlSafe(format!(
        "{FILE} WHERE f.import_id = ANY($1) ORDER BY f.import_id, f.ordinal"
    )))
    .bind(ids)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(|o| (o.import_id, o.file)).collect())
}

/// What one step writes of an import.
#[derive(Debug, Clone)]
pub struct Write<'a> {
    pub state: &'a str,
    /// The wait's class and reason; none clears it. A wait of the same class keeps its start.
    pub wait: Option<(&'a str, &'a str)>,
    /// Why it closed, with a closed state.
    pub closed_why: Option<&'a str>,
    pub content_path: Option<&'a str>,
    pub size_bytes: Option<i64>,
    pub library_revision: i64,
    /// Seconds until a pass looks at it again; none: the next pass.
    pub next_look: Option<i64>,
}

/// Write an import's state, its wait and its download's content, in the caller's transaction.
pub async fn write(conn: &mut PgConnection, id: i64, w: &Write<'_>) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE native_imports SET state = $2,
             waiting_since = CASE WHEN $3::text IS NULL THEN NULL
                 WHEN wait_class IS NOT DISTINCT FROM $3 THEN waiting_since ELSE now() END,
             wait_class = $3, wait_reason = $4,
             closed_at = CASE WHEN $2 = ANY($5) THEN coalesce(closed_at, now()) END,
             closed_why = CASE WHEN $2 = ANY($5) THEN $6 END,
             content_path = $7, size_bytes = $8, library_revision = $9,
             matched_by = CASE WHEN $2 <> 'found' THEN matched_by END,
             next_look_at = CASE WHEN retried_at IS NULL OR retried_at <= looked_at
                                 THEN now() + make_interval(secs => $10::float8) END,
             revision = revision + 1, updated_at = now()
         WHERE id = $1",
    )
    .bind(id)
    .bind(w.state)
    .bind(w.wait.map(|(class, _)| class))
    .bind(w.wait.map(|(_, reason)| reason))
    .bind(super::model::CLOSED.as_slice())
    .bind(w.closed_why)
    .bind(w.content_path)
    .bind(w.size_bytes)
    .bind(w.library_revision)
    .bind(w.next_look.map(|s| s as f64))
    .execute(conn)
    .await
    .map(|_| ())
}

/// Replace an import's files, in the caller's transaction. A file placed or past it
/// ([`super::model::KEPT`]) is the library's record of what it placed: its row, its receipt and
/// what Plex showed of it stay as they are, whatever the files given.
pub async fn put_files(
    conn: &mut PgConnection,
    id: i64,
    files: &[FileRow],
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM native_import_files WHERE import_id = $1 AND state <> ALL($2)")
        .bind(id)
        .bind(super::model::KEPT.as_slice())
        .execute(&mut *conn)
        .await?;
    for chunk in files.chunks(500) {
        let mut qb = QueryBuilder::<Postgres>::new(
            "INSERT INTO native_import_files (import_id, ordinal, relative, source, size_bytes,
                 version, print, links, kind, probe, season, episodes, cut, cut_label, matched_by,
                 decision, destination, convention, state, reason, confirmed_by, content,
                 placement, act_id, receipt, placed_at) ",
        );
        qb.push_values(chunk, |mut b, f| {
            b.push_bind(id)
                .push_bind(f.ordinal)
                .push_bind(&f.relative)
                .push_bind(&f.source)
                .push_bind(f.size_bytes)
                .push_bind(&f.version)
                .push_bind(&f.print)
                .push_bind(f.links)
                .push_bind(&f.kind)
                .push_bind(&f.probe)
                .push_bind(f.season)
                .push_bind(&f.episodes)
                .push_bind(&f.cut)
                .push_bind(&f.cut_label)
                .push_bind(&f.matched_by)
                .push_bind(&f.decision)
                .push_bind(&f.destination)
                .push_bind(&f.convention)
                .push_bind(&f.state)
                .push_bind(&f.reason)
                .push_bind(&f.confirmed_by)
                .push_bind(&f.content)
                .push_bind(&f.placement)
                .push_bind(f.act_id)
                .push_bind(&f.receipt)
                .push_bind(f.placed_at);
        });
        qb.push(" ON CONFLICT (import_id, ordinal) DO NOTHING");
        qb.build().execute(&mut *conn).await?;
    }
    Ok(())
}

/// The placed files Plex now lists under their title, episodes and cut: each moves to
/// `in_server` with its item, part and edition, in the caller's transaction. A file no longer
/// `placed` is left as it is.
pub async fn in_server(
    conn: &mut PgConnection,
    id: i64,
    files: &[FileRow],
) -> Result<(), sqlx::Error> {
    for f in files.iter().filter(|f| f.state == "in_server") {
        sqlx::query(
            "UPDATE native_import_files SET state = 'in_server', reason = NULL, plex_item = $3,
                 plex_part = $4, plex_edition = $5, in_server_at = coalesce($6, now()),
                 updated_at = now()
             WHERE import_id = $1 AND ordinal = $2 AND state = 'placed'",
        )
        .bind(id)
        .bind(f.ordinal)
        .bind(&f.plex_item)
        .bind(&f.plex_part)
        .bind(&f.plex_edition)
        .bind(f.in_server_at)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// The scans asked for an import's folders: when the read-back's schedule began (the latest file
/// placed, or a later Scan again by a person), the rounds asked since (a round asks one scan per
/// folder: the most scans of one folder), the highest attempt a scan key of the import holds (the
/// next key's attempt follows it), whether one is still open, and why the last was refused.
pub async fn scans(pool: &PgPool, id: i64, actor: &str) -> Result<Scans, sqlx::Error> {
    let key = format!("import:{id}:scan:%");
    let (since, auto, last_attempt, open, refused): (
        Option<DateTime<Utc>>,
        i64,
        i64,
        bool,
        Option<String>,
    ) = sqlx::query_as(
        "WITH s AS (SELECT greatest(
                        (SELECT max(placed_at) FROM native_import_files WHERE import_id = $1),
                        (SELECT max(created_at) FROM acts
                          WHERE idempotency_key LIKE $2 AND actor <> $3)) AS at)
         SELECT s.at,
                (SELECT coalesce(max(n), 0) FROM
                    (SELECT count(*) AS n FROM acts
                      WHERE idempotency_key LIKE $2 AND created_at >= s.at
                      GROUP BY request->>'folder') AS rounds),
                (SELECT coalesce(max(substring(idempotency_key FROM ':scan:([0-9]+)$')::bigint), 0)
                   FROM acts WHERE idempotency_key LIKE $2),
                EXISTS (SELECT 1 FROM acts WHERE idempotency_key LIKE $2
                        AND state NOT IN ('confirmed', 'failed', 'cancelled')),
                (SELECT CASE WHEN state = 'failed' AND error_class = 'refused' THEN error END
                   FROM acts WHERE idempotency_key LIKE $2 ORDER BY id DESC LIMIT 1)
         FROM s",
    )
    .bind(id)
    .bind(&key)
    .bind(actor)
    .fetch_one(pool)
    .await?;
    Ok(Scans {
        since,
        auto,
        last_attempt,
        open,
        refused,
    })
}

/// What [`scans`] reads.
#[derive(Debug, Clone)]
pub struct Scans {
    pub since: Option<DateTime<Utc>>,
    /// Rounds of scans asked since the schedule began, by the pass or a person: the most scans
    /// asked of one folder.
    pub auto: i64,
    /// The highest attempt a scan key of the import holds (`import:<id>:scan:<attempt>`): the
    /// next scans take the attempts after it. Not the count of the scans: a round written in part
    /// (a folder another act holds is left out) leaves an attempt unused, and a count would then
    /// ask a key a later scan of another folder holds.
    pub last_attempt: i64,
    /// A scan of the import not settled yet: no other is asked meanwhile.
    pub open: bool,
    /// The words of the last scan when Plex's adapter refused it: nothing was sent.
    pub refused: Option<String>,
}

/// One fulfillment per request and scope, in the transaction that closes the import: written
/// when no import wrote it before. Returns whether it was written now.
pub async fn fulfill(
    conn: &mut PgConnection,
    reference: &str,
    scope: &str,
    import: i64,
    ordinal: i32,
) -> Result<bool, sqlx::Error> {
    sqlx::query(
        "INSERT INTO native_fulfillments (reference, scope, import_id, ordinal)
         VALUES ($1, $2, $3, $4) ON CONFLICT (reference, scope) DO NOTHING",
    )
    .bind(reference)
    .bind(scope)
    .bind(import)
    .bind(ordinal)
    .execute(conn)
    .await
    .map(|r| r.rows_affected() == 1)
}

/// Whether the portal request an import serves still wants it: approved, and neither declined
/// nor removed since.
pub async fn wanted(conn: &mut PgConnection, intent: i64) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM native_requests n JOIN request_intents i ON i.id = n.intent_id
                        WHERE n.intent_id = $1 AND n.state <> 'declined')",
    )
    .bind(intent)
    .fetch_one(conn)
    .await
}

/// The placements made of an import's file, by their keys: how many, how many the worker
/// refused since the last Retry, and the last failure's words.
pub async fn place_tries(
    pool: &PgPool,
    import: i64,
    ordinal: i32,
) -> Result<(i64, i64, Option<String>), sqlx::Error> {
    sqlx::query_as(
        "SELECT count(a.id),
                count(a.id) FILTER (WHERE a.state = 'failed' AND a.error_class = 'refused'
                                      AND a.created_at > coalesce(i.retried_at, '-infinity')),
                (array_agg(a.error ORDER BY a.id DESC) FILTER (WHERE a.state = 'failed'))[1]
           FROM native_imports i
           LEFT JOIN acts a ON a.idempotency_key LIKE $2
          WHERE i.id = $1
          GROUP BY i.id",
    )
    .bind(import)
    .bind(format!("import:{import}:place:{ordinal}:%"))
    .fetch_optional(pool)
    .await
    .map(|r| r.unwrap_or((0, 0, None)))
}

/// Another act holds a placement's slot (its open key): pending, in hand or unconfirmed.
pub async fn slot_held(pool: &PgPool, open_key: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM acts WHERE open_key = $1 AND state = ANY($2))")
        .bind(open_key)
        .bind(crate::core::outbox::HOLDING.to_vec())
        .fetch_one(pool)
        .await
}

/// The file `p.path` is the download `d`'s, or lies in its folder.
const HOLDS: &str = "d.content_path IS NOT NULL AND (p.path = rtrim(d.content_path, '/')
    OR starts_with(p.path, rtrim(d.content_path, '/') || '/'))";

/// The files of these paths a download client still fetches.
pub async fn unfinished(pool: &PgPool, paths: &[&str]) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT DISTINCT p.path FROM unnest($1::text[]) AS p(path)
         JOIN downloads d ON d.absent_since IS NULL AND {HOLDS}
         WHERE NOT CASE WHEN d.protocol = 'usenet' THEN coalesce(d.status = 'completed', false)
                        ELSE d.progress >= 1 END"
    )))
    .bind(paths)
    .fetch_all(pool)
    .await
}

/// The files of these paths an open import has: one of its folder, or its download.
pub async fn importing(pool: &PgPool, paths: &[&str]) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT p.path FROM unnest($1::text[]) AS p(path)
         WHERE EXISTS (SELECT FROM native_imports d
                       WHERE d.closed_at IS NULL AND d.state <> 'placed'
                         AND CASE WHEN d.picked IS NULL THEN {HOLDS}
                                  ELSE p.path = ANY (SELECT rtrim(d.content_path, '/') || '/' || x
                                                     FROM unnest(d.picked) x) END)"
    )))
    .bind(paths)
    .fetch_all(pool)
    .await
}

/// How an import's files get into its library: as the owner chose for it, else as the library's do.
pub async fn method_of(pool: &PgPool, row: &ImportRow) -> Result<Method, sqlx::Error> {
    let word = match &row.method {
        Some(chosen) => Some(chosen.clone()),
        None => sqlx::query_scalar::<_, Option<String>>(
            "SELECT definition->>'importMode' FROM defined_libraries WHERE id=$1",
        )
        .bind(&row.library_id)
        .fetch_optional(pool)
        .await?
        .flatten(),
    };
    Ok(word
        .as_deref()
        .and_then(ImportMode::parse)
        .unwrap_or(ImportMode::Copy)
        .into())
}

/// Whether the client of a download still shares it: its file is not the library's to take. A
/// client that lists it no more shares nothing.
pub async fn still_shared(pool: &PgPool, row: &ImportRow) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT EXISTS (SELECT FROM downloads d
          WHERE protocol = 'torrent' AND absent_since IS NULL
            AND status IS DISTINCT FROM 'completed'
            AND ((client = $1 AND hash = $2)
                 OR EXISTS (SELECT FROM unnest($3::text[]) AS p(path) WHERE {HOLDS})))"
    )))
    .bind(&row.client)
    .bind(&row.download_id)
    .bind(row.picks())
    .fetch_one(pool)
    .await
}

/// A download as the client last listed it, for an import that reads it.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Listed {
    pub content_path: Option<String>,
    pub save_path: Option<String>,
    pub size_bytes: i64,
    pub state: String,
    pub status: Option<String>,
    /// The manager whose queue claims it: its grab history alone claims nothing.
    pub owner: Option<String>,
    /// In the category the grab sent it to. A client may write it in another case: a Deluge
    /// label is in lower case, NZBGet writes the name its own settings give.
    pub category_kept: bool,
    /// The instance the grab named, or the one listed when the owner started the import: for a
    /// torrent, added when that listing said. A time that reads as none on one side only is
    /// unknown: not the same. A client that gives no time at all ties nothing, and the import
    /// goes on.
    pub same: bool,
}

/// The download an import names, while its client lists it.
pub async fn listed(pool: &PgPool, row: &ImportRow) -> Result<Option<Listed>, sqlx::Error> {
    sqlx::query_as::<_, Listed>(
        "SELECT d.content_path, d.save_path, d.size_bytes, d.state, d.status,
                CASE WHEN d.owner_source = 'queue' THEN d.owner END AS owner,
                (g.act_id IS NULL
                 OR lower(nullif(d.category, ''))
                    IS NOT DISTINCT FROM lower(nullif(g.category, '')))
                    AS category_kept,
                (d.protocol = 'usenet'
                 OR CASE WHEN g.act_id IS NOT NULL
                         THEN g.download_added_at IS NOT DISTINCT FROM d.added_at
                         WHEN i.id IS NOT NULL
                         THEN i.download_added_at IS NOT DISTINCT FROM d.added_at
                         ELSE true END) AS same
         FROM downloads d
         LEFT JOIN native_grabs g ON g.act_id = $3
         LEFT JOIN native_imports i ON i.id = $4 AND i.grab_act_id IS NULL
         WHERE d.client = $1 AND d.hash = $2 AND d.absent_since IS NULL",
    )
    .bind(&row.client)
    .bind(&row.download_id)
    .bind(row.grab_act_id)
    .bind(row.id)
    .fetch_optional(pool)
    .await
}

/// Whether another listed download's content is at `content` or below it: the folder is not
/// this download's alone.
pub async fn shared(pool: &PgPool, row: &ImportRow, content: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM downloads
           WHERE absent_since IS NULL AND NOT (client = $1 AND hash = $2)
             AND content_path IS NOT NULL
             AND (rtrim(content_path, '/') = $3
                  OR starts_with(rtrim(content_path, '/'), $3 || '/')))",
    )
    .bind(&row.client)
    .bind(&row.download_id)
    .bind(content.trim_end_matches('/'))
    .fetch_one(pool)
    .await
}

/// The open imports that wait on something their owner can act on, those of a folder's files among
/// them, and the refused and failed ones of downloads listed and neither stuck nor without a manager: what Activity marks
/// as needing attention. `expected`: the wait classes that need nothing of the owner.
pub async fn attention(pool: &PgPool, expected: &[&str]) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM native_imports f
                 WHERE f.client = 'folder' AND f.closed_at IS NULL AND f.wait_class IS NOT NULL
                   AND f.wait_class <> ALL($1))
              + count(*) FROM downloads d
         JOIN LATERAL (SELECT n.state, n.wait_class, n.closed_at FROM native_imports n
                       WHERE n.client = d.client AND n.download_id = d.hash
                       ORDER BY n.id DESC LIMIT 1) i ON true
         WHERE d.absent_since IS NULL AND NOT d.stuck AND NOT d.orphan
           AND ((i.closed_at IS NULL AND i.wait_class IS NOT NULL
                 AND i.wait_class <> ALL($1))
                OR i.state IN ('refused', 'failed'))",
    )
    .bind(expected)
    .fetch_one(pool)
    .await
}

/// A library's name at a revision, and its revision now, whether it is archived and whether it
/// is Native now.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct LibraryNow {
    pub id: String,
    pub revision: i64,
    pub name: Option<String>,
    pub current: Option<i64>,
    pub archived: Option<bool>,
    pub native: Option<bool>,
    /// The kind of media server its section is on; `singularr` for a library Singularr reads itself.
    pub server: Option<String>,
}

/// The libraries of these imports: each at the revision named, with its revision now.
pub async fn libraries(
    pool: &PgPool,
    at: &[(String, i64)],
) -> Result<Vec<LibraryNow>, sqlx::Error> {
    let ids: Vec<String> = at.iter().map(|(id, _)| id.clone()).collect();
    let revisions: Vec<i64> = at.iter().map(|(_, r)| *r).collect();
    sqlx::query_as::<_, LibraryNow>(
        "SELECT x.id, x.revision, r.definition->'choices'->>'displayName' AS name,
                d.revision AS current, d.archived,
                (d.definition->'choices'->>'mode' = 'native') AS native,
                CASE WHEN EXISTS (SELECT FROM libraries o
                                  WHERE o.id = x.id AND o.integration = 'singularr')
                     THEN 'singularr' ELSE e.kind END AS server
         FROM unnest($1::text[], $2::bigint[]) AS x(id, revision)
         LEFT JOIN defined_library_revisions r ON r.library_id = x.id AND r.revision = x.revision
         LEFT JOIN defined_libraries d ON d.id = x.id
         LEFT JOIN engine_state e ON e.engine = r.definition->'plexSource'->>'source'",
    )
    .bind(&ids)
    .bind(&revisions)
    .fetch_all(pool)
    .await
}

/// The newest import of each of these downloads, by client and download id.
pub async fn of_downloads(
    pool: &PgPool,
    pairs: &[(String, String)],
) -> Result<Vec<ImportRow>, sqlx::Error> {
    if pairs.is_empty() {
        return Ok(Vec::new());
    }
    let clients: Vec<String> = pairs.iter().map(|(c, _)| c.clone()).collect();
    let ids: Vec<String> = pairs.iter().map(|(_, d)| d.clone()).collect();
    sqlx::query_as::<_, ImportRow>(sqlx::AssertSqlSafe(format!(
        "{IMPORT} JOIN (SELECT DISTINCT ON (n.client, n.download_id) n.id
                FROM native_imports n
                JOIN unnest($1::text[], $2::text[]) AS p(client, download_id)
                  ON p.client = n.client AND p.download_id = n.download_id
                ORDER BY n.client, n.download_id, n.id DESC) newest ON newest.id = i.id"
    )))
    .bind(&clients)
    .bind(&ids)
    .fetch_all(pool)
    .await
}

/// Which of these finished downloads a person imported from their folder: each with the title of
/// its files, when it is one, and its own name. Most of the download (four fifths of its size) is in
/// a library or on its way there: what is left are samples and extras.
pub async fn from_folders(
    pool: &PgPool,
    downloads: &[&crate::engines::ClientDownload],
) -> Result<Vec<(String, Option<i64>, String)>, sqlx::Error> {
    let of: Vec<_> = downloads
        .iter()
        .filter_map(|d| Some((d, d.content_path.as_deref()?.trim_end_matches('/'))))
        .filter(|(_, path)| !path.is_empty())
        .collect();
    if of.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<&str> = of.iter().map(|(d, _)| d.download_id.as_str()).collect();
    let paths: Vec<&str> = of.iter().map(|(_, path)| *path).collect();
    let sizes: Vec<i64> = of.iter().map(|(d, _)| d.size_bytes).collect();
    let names: Vec<&str> = of.iter().map(|(d, _)| d.name.as_str()).collect();
    sqlx::query_as(
        "WITH held AS (
             SELECT DISTINCT ON (d.id, f.source) d.id, d.size, d.name, i.title_id, f.size_bytes
             FROM unnest($1::text[], $2::text[], $3::bigint[], $4::text[]) AS d(id, path, size, name)
             JOIN native_imports i ON i.protocol = 'folder'
             JOIN native_import_files f ON f.import_id = i.id AND f.kind = 'video'
              AND (f.source = d.path OR starts_with(f.source, d.path || '/'))
             WHERE i.closed_at IS NULL OR f.placed_at IS NOT NULL
             ORDER BY d.id, f.source, i.id DESC)
         SELECT id, CASE WHEN count(DISTINCT title_id) = 1 THEN max(title_id) END, name
         FROM held GROUP BY id, name, size HAVING sum(size_bytes) * 5 >= size::numeric * 4",
    )
    .bind(&ids)
    .bind(&paths)
    .bind(&sizes)
    .bind(&names)
    .fetch_all(pool)
    .await
}

/// The imports of a title, by kind and TMDB id, newest first: the title page's history names
/// each with the library setup it used.
pub async fn of_title(
    pool: &PgPool,
    kind: &str,
    tmdb: i64,
    limit: i64,
) -> Result<Vec<ImportRow>, sqlx::Error> {
    sqlx::query_as::<_, ImportRow>(sqlx::AssertSqlSafe(format!(
        "{IMPORT} WHERE i.kind = $1 AND i.tmdb_id = $2 ORDER BY i.id DESC LIMIT $3"
    )))
    .bind(kind)
    .bind(tmdb)
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// The imports the filters name, newest first, and how many in all.
pub async fn list(
    pool: &PgPool,
    q: &ImportQuery,
    paging: Paging,
) -> Result<(Vec<ImportRow>, i64), sqlx::Error> {
    fn filters(qb: &mut QueryBuilder<Postgres>, q: &ImportQuery) {
        qb.push(" WHERE true");
        if let Some(state) = q.state.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            qb.push(" AND i.state = ").push_bind(state.to_string());
        }
        match q.open {
            Some(true) => {
                qb.push(" AND i.closed_at IS NULL");
            }
            Some(false) => {
                qb.push(" AND i.closed_at IS NOT NULL");
            }
            None => {}
        }
        if let Some(library) = q
            .library
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            qb.push(" AND i.library_id = ")
                .push_bind(library.to_string());
        }
        if let Some(client) = q.client.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            qb.push(" AND i.client = ").push_bind(client.to_string());
        }
    }
    let mut count = QueryBuilder::<Postgres>::new("SELECT count(*) FROM native_imports i");
    filters(&mut count, q);
    let total: i64 = count.build_query_scalar().fetch_one(pool).await?;
    let mut qb = QueryBuilder::<Postgres>::new(IMPORT);
    filters(&mut qb, q);
    qb.push(" ORDER BY i.id DESC LIMIT ")
        .push_bind(paging.limit())
        .push(" OFFSET ")
        .push_bind(paging.offset());
    let rows = qb.build_query_as::<ImportRow>().fetch_all(pool).await?;
    Ok((rows, total))
}
