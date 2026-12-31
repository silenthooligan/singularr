//! SQL of the backup module: what a manifest reads in the snapshot, the digests of the tables'
//! rows, whether a database holds anything, the privileges the migrations set, the sealed values
//! and the records of backups and checks (`backups`, `restore_checks`).

use chrono::{DateTime, Utc};
use sqlx::PgConnection;

/// The session settings the rows of every table are read under for their digests: the same
/// rows give the same text on any server of the same major version.
pub const SESSION: &[(&str, &str)] = &[
    ("TimeZone", "UTC"),
    ("DateStyle", "ISO"),
    ("IntervalStyle", "postgres"),
    ("extra_float_digits", "3"),
    ("bytea_output", "hex"),
    ("client_encoding", "UTF8"),
];

/// The settings of [`SESSION`] for the rest of the caller's transaction.
async fn set_session(conn: &mut PgConnection) -> Result<(), sqlx::Error> {
    for (name, value) in SESSION {
        sqlx::query("SELECT set_config($1, $2, true)")
            .bind(name)
            .bind(value)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

/// A read-only transaction that sees one snapshot, under [`SESSION`]. Ended with [`end`].
pub async fn begin_reading(conn: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::raw_sql("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *conn)
        .await?;
    set_session(conn).await
}

/// The snapshot of a transaction of [`begin_reading`], exported for `pg_dump --snapshot`, and
/// when it was taken.
pub async fn export_snapshot(
    conn: &mut PgConnection,
) -> Result<(String, DateTime<Utc>), sqlx::Error> {
    sqlx::query_as("SELECT pg_export_snapshot(), now()")
        .fetch_one(conn)
        .await
}

/// The end of a transaction of [`begin_reading`].
pub async fn end(conn: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::raw_sql("COMMIT").execute(conn).await.map(|_| ())
}

/// The end of a transaction of [`begin_reading`] after an error.
pub async fn abort(conn: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::raw_sql("ROLLBACK").execute(conn).await.map(|_| ())
}

/// The server's version: `server_version_num`, and its words.
pub async fn server_version(conn: &mut PgConnection) -> Result<(i32, String), sqlx::Error> {
    sqlx::query_as(
        "SELECT current_setting('server_version_num')::int, current_setting('server_version')",
    )
    .fetch_one(conn)
    .await
}

/// Whether the schema public has the table.
pub async fn has_table(conn: &mut PgConnection, name: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
        .bind(format!("public.\"{name}\""))
        .fetch_one(conn)
        .await
}

/// Whether the column `table.column` (a name of `backup::SEALED`) is in the schema public: a
/// database of a version before has no column a later migration added.
pub async fn has_column(conn: &mut PgConnection, column: &str) -> Result<bool, sqlx::Error> {
    let (table, field) = column.split_once('.').unwrap_or((column, column));
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pg_attribute
                         WHERE attrelid = to_regclass($1) AND attname = $2 AND NOT attisdropped)",
    )
    .bind(format!("public.\"{table}\""))
    .bind(field)
    .fetch_one(conn)
    .await
}

/// What the schema public holds that no extension made: every object that depends on the schema
/// (a table, view, sequence, routine, type, collation, operator and the rest; an index, a
/// trigger or a constraint goes with its table), but an extension and its members.
pub async fn held(conn: &mut PgConnection) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT count(*) FROM pg_depend d
         WHERE d.refclassid = 'pg_namespace'::regclass
           AND d.refobjid = 'public'::regnamespace
           AND d.deptype = 'n'
           AND d.classid <> 'pg_extension'::regclass
           AND NOT EXISTS (SELECT 1 FROM pg_depend e
                           WHERE e.classid = d.classid AND e.objid = d.objid
                             AND e.deptype = 'e')",
    )
    .fetch_one(conn)
    .await
}

/// Drop what a load made in the schema public (it held nothing before the load): every
/// relation, routine, type and collation that no extension made. The extensions stay. What
/// remains after ([`held`]): 0 when the database holds nothing again.
pub async fn empty_again(conn: &mut PgConnection) -> Result<i64, sqlx::Error> {
    sqlx::raw_sql(
        "DO $$
         DECLARE
             drops text[];
             one text;
         BEGIN
             drops := ARRAY(
                 SELECT format('DROP %s IF EXISTS %s CASCADE',
                               CASE c.relkind WHEN 'v' THEN 'VIEW'
                                              WHEN 'm' THEN 'MATERIALIZED VIEW'
                                              WHEN 'S' THEN 'SEQUENCE'
                                              WHEN 'f' THEN 'FOREIGN TABLE'
                                              WHEN 'c' THEN 'TYPE'
                                              ELSE 'TABLE' END,
                               c.oid::regclass)
                 FROM pg_class c
                 WHERE c.relnamespace = 'public'::regnamespace
                   AND c.relkind IN ('r', 'p', 'v', 'm', 'S', 'f', 'c')
                   AND NOT EXISTS (SELECT 1 FROM pg_depend d
                                   WHERE d.classid = 'pg_class'::regclass AND d.objid = c.oid
                                     AND d.deptype = 'e'))
             || ARRAY(
                 SELECT format('DROP %s IF EXISTS %s CASCADE',
                               CASE p.prokind WHEN 'a' THEN 'AGGREGATE'
                                              WHEN 'p' THEN 'PROCEDURE'
                                              ELSE 'FUNCTION' END,
                               p.oid::regprocedure)
                 FROM pg_proc p
                 WHERE p.pronamespace = 'public'::regnamespace
                   AND NOT EXISTS (SELECT 1 FROM pg_depend d
                                   WHERE d.classid = 'pg_proc'::regclass AND d.objid = p.oid
                                     AND d.deptype = 'e'))
             || ARRAY(
                 SELECT format('DROP %s IF EXISTS %s CASCADE',
                               CASE t.typtype WHEN 'd' THEN 'DOMAIN' ELSE 'TYPE' END,
                               t.oid::regtype)
                 FROM pg_type t
                 WHERE t.typnamespace = 'public'::regnamespace AND t.typtype IN ('e', 'd', 'r')
                   AND NOT EXISTS (SELECT 1 FROM pg_depend d
                                   WHERE d.classid = 'pg_type'::regclass AND d.objid = t.oid
                                     AND d.deptype = 'e'))
             || ARRAY(
                 SELECT format('DROP COLLATION IF EXISTS public.%I CASCADE', o.collname)
                 FROM pg_collation o
                 WHERE o.collnamespace = 'public'::regnamespace
                   AND NOT EXISTS (SELECT 1 FROM pg_depend d
                                   WHERE d.classid = 'pg_collation'::regclass
                                     AND d.objid = o.oid AND d.deptype = 'e'));
             FOREACH one IN ARRAY drops LOOP
                 EXECUTE one;
             END LOOP;
         END $$",
    )
    .execute(&mut *conn)
    .await?;
    held(conn).await
}

/// The database's name, and whether it is a template.
pub async fn database(conn: &mut PgConnection) -> Result<(String, bool), sqlx::Error> {
    sqlx::query_as(
        "SELECT d.datname::text, d.datistemplate FROM pg_database d
         WHERE d.datname = current_database()",
    )
    .fetch_one(conn)
    .await
}

/// The table that says a restore into this database has begun and not finished
/// (`core::db::RESTORE_OPEN`), committed before the load.
pub async fn open_restore(conn: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE TABLE public.{} (started_at timestamptz NOT NULL DEFAULT now())",
        crate::core::db::RESTORE_OPEN
    )))
    .execute(conn)
    .await
    .map(|_| ())
}

/// The restore's table dropped, in the transaction that finishes the restore.
pub async fn close_restore(conn: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "DROP TABLE public.{}",
        crate::core::db::RESTORE_OPEN
    )))
    .execute(conn)
    .await
    .map(|_| ())
}

/// Every session of the backup ended, in the transaction that finishes the restore: the owner's
/// password sessions are deleted (their sign-out) and each live session of the portal gets its
/// end (the portal's sign-out), so the owner and every viewer sign in again. A backup from
/// before the owner's sign-in (0077) has no owner session. The sessions ended: the owner's, then
/// the viewers'.
pub async fn end_sessions(conn: &mut PgConnection) -> Result<(u64, u64), sqlx::Error> {
    // A newer installation may already have sent a restored queue entry.
    // Keep the private timeline. Reverify recipients before any new mail.
    if has_table(conn, "request_watchlists").await? {
        sqlx::query("DELETE FROM request_inventory_checks")
            .execute(&mut *conn)
            .await?;
        sqlx::query("DELETE FROM request_watchlists")
            .execute(&mut *conn)
            .await?;
    }
    if has_table(conn, "request_recipients").await? {
        sqlx::query("UPDATE request_updates SET mail_state='cancelled' WHERE mail_state IN ('pending','refused')")
            .execute(&mut *conn).await?;
        sqlx::query("DELETE FROM request_recipients")
            .execute(&mut *conn)
            .await?;
    }
    // Who may have email is what each person's next sign-in says. A letter that waited at the
    // backup may have gone since, so none goes again.
    if has_table(conn, "request_letters").await? {
        sqlx::query(
            "UPDATE request_letters SET state='cancelled' WHERE state IN ('pending','refused')",
        )
        .execute(&mut *conn)
        .await?;
        sqlx::query("DELETE FROM request_addresses")
            .execute(&mut *conn)
            .await?;
    }
    // A device may have moved to another person since. Its owner turns it on again.
    if has_table(conn, "request_devices").await? {
        sqlx::query("DELETE FROM request_devices")
            .execute(&mut *conn)
            .await?;
    }
    let owner = if has_table(conn, "owner_sessions").await? {
        sqlx::query("DELETE FROM owner_sessions")
            .execute(&mut *conn)
            .await?
            .rows_affected()
    } else {
        0
    };
    // Earlier dumps can contain sign-in codes and remembered browsers. Keep the
    // account and its recovery codes, but end all transient sign-in state together.
    if has_table(conn, "owner_codes").await? {
        sqlx::query("DELETE FROM owner_codes")
            .execute(&mut *conn)
            .await?;
    }
    if has_table(conn, "owner_devices").await? {
        sqlx::query("DELETE FROM owner_devices")
            .execute(&mut *conn)
            .await?;
    }
    let viewers = sqlx::query(
        "INSERT INTO request_session_ends (token_sha256)
         SELECT s.token_sha256 FROM request_sessions s
         WHERE s.expires_at > now()
           AND NOT EXISTS (SELECT FROM request_session_ends e
                           WHERE e.token_sha256 = s.token_sha256)
         ON CONFLICT DO NOTHING",
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    Ok((owner, viewers))
}

/// Who a database is: the server's start, the database's name and its oid. Two addresses of
/// one database give the same.
pub async fn identity(conn: &mut PgConnection) -> Result<String, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT format('%s %s %s', pg_postmaster_start_time(), current_database(),
                       (SELECT oid FROM pg_database WHERE datname = current_database()))",
    )
    .fetch_one(conn)
    .await
}

/// An applied migration: its version, description and checksum.
pub type MigrationRow = (i64, String, Vec<u8>);

/// Every applied migration.
pub async fn migrations(conn: &mut PgConnection) -> Result<Vec<MigrationRow>, sqlx::Error> {
    sqlx::query_as(
        "SELECT version, description, checksum FROM _sqlx_migrations WHERE success
         ORDER BY version",
    )
    .fetch_all(conn)
    .await
}

/// The installation id, where `plex_connection` exists.
pub async fn installation(conn: &mut PgConnection) -> Result<Option<String>, sqlx::Error> {
    if !has_table(conn, "plex_connection").await? {
        return Ok(None);
    }
    sqlx::query_scalar("SELECT installation::text FROM plex_connection WHERE singleton")
        .fetch_optional(conn)
        .await
}

/// The extensions of the database but plpgsql, with their versions.
pub async fn extensions(conn: &mut PgConnection) -> Result<Vec<(String, String)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT extname::text, extversion FROM pg_extension WHERE extname <> 'plpgsql'
         ORDER BY 1",
    )
    .fetch_all(conn)
    .await
}

/// Whether this login can make the extension here: made in a transaction that is undone.
pub async fn can_make_extension(conn: &mut PgConnection, name: &str) -> Result<(), sqlx::Error> {
    sqlx::raw_sql("BEGIN").execute(&mut *conn).await?;
    let made = sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE EXTENSION IF NOT EXISTS \"{}\"",
        name.replace('"', "\"\"")
    )))
    .execute(&mut *conn)
    .await;
    sqlx::raw_sql("ROLLBACK").execute(&mut *conn).await?;
    made.map(|_| ())
}

/// A table of the schema public, with what its rows are ordered by for their digest.
#[derive(Debug, Clone)]
pub struct Listed {
    pub name: String,
    /// `public."name"`.
    pub quoted: String,
    /// Its primary key's columns, each that takes a collation in `C`'s order.
    pub key: Option<String>,
    /// All its columns, the same way: the order of a table without a primary key.
    pub columns: Option<String>,
}

/// Every table of the schema public that no extension made, by name.
pub async fn tables(conn: &mut PgConnection) -> Result<Vec<Listed>, sqlx::Error> {
    let rows: Vec<(String, String, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT c.relname::text, format('public.%I', c.relname),
                (SELECT string_agg(format('%I', a.attname)
                                   || CASE WHEN a.attcollation <> 0 THEN ' COLLATE \"C\"' ELSE '' END,
                                   ', ' ORDER BY k.n)
                 FROM pg_index i
                 CROSS JOIN LATERAL unnest(i.indkey::int2[]) WITH ORDINALITY AS k(attnum, n)
                 JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = k.attnum
                 WHERE i.indrelid = c.oid AND i.indisprimary),
                (SELECT string_agg(format('%I', a.attname)
                                   || CASE WHEN a.attcollation <> 0 THEN ' COLLATE \"C\"' ELSE '' END,
                                   ', ' ORDER BY a.attnum)
                 FROM pg_attribute a
                 WHERE a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped)
         FROM pg_class c
         WHERE c.relnamespace = 'public'::regnamespace AND c.relkind IN ('r', 'p')
           AND NOT c.relispartition
           AND NOT EXISTS (SELECT 1 FROM pg_depend d
                           WHERE d.classid = 'pg_class'::regclass AND d.objid = c.oid
                             AND d.deptype = 'e')
         ORDER BY c.relname COLLATE \"C\"",
    )
    .fetch_all(conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(name, quoted, key, columns)| Listed {
            name,
            quoted,
            key,
            columns,
        })
        .collect())
}

/// The rows of a table: how many, and the SHA-256 of their text as `COPY` gives them in order.
/// `None` when the table has no primary key and a column of a type without an order.
pub async fn rows(
    conn: &mut PgConnection,
    table: &Listed,
) -> Result<(i64, Option<String>), sqlx::Error> {
    let copy = |order: Option<&str>| match order {
        Some(order) => format!(
            "COPY (SELECT * FROM {} ORDER BY {order}) TO STDOUT",
            table.quoted
        ),
        None => format!("COPY {} TO STDOUT", table.quoted),
    };
    if table.key.is_some() || table.columns.is_none() {
        let (rows, sha) = copied(conn, &copy(table.key.as_deref())).await?;
        return Ok((rows, Some(sha)));
    }
    // No primary key: ordered by every column, when each has an order.
    sqlx::raw_sql("SAVEPOINT backup_rows")
        .execute(&mut *conn)
        .await?;
    match copied(conn, &copy(table.columns.as_deref())).await {
        Ok((rows, sha)) => {
            sqlx::raw_sql("RELEASE SAVEPOINT backup_rows")
                .execute(&mut *conn)
                .await?;
            Ok((rows, Some(sha)))
        }
        Err(_) => {
            sqlx::raw_sql("ROLLBACK TO SAVEPOINT backup_rows")
                .execute(&mut *conn)
                .await?;
            let rows = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT count(*) FROM {}",
                table.quoted
            )))
            .fetch_one(conn)
            .await?;
            Ok((rows, None))
        }
    }
}

/// A `COPY ... TO STDOUT`: its lines (a row each; COPY writes a line end inside a value as
/// `\n`) and the SHA-256 of its bytes.
async fn copied(conn: &mut PgConnection, statement: &str) -> Result<(i64, String), sqlx::Error> {
    use futures::StreamExt;
    use sha2::{Digest, Sha256};
    let mut stream = conn.copy_out_raw(statement).await?;
    let mut hasher = Sha256::new();
    let mut rows = 0i64;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        rows += chunk.iter().filter(|b| **b == b'\n').count() as i64;
        hasher.update(&chunk[..]);
    }
    Ok((rows, hex::encode(hasher.finalize())))
}

/// The number of values in a sealed column (`table.column`, a name of `backup::SEALED`).
pub async fn sealed_count(conn: &mut PgConnection, column: &str) -> Result<i64, sqlx::Error> {
    let (table, field) = column.split_once('.').unwrap_or((column, column));
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT count(\"{field}\") FROM public.\"{table}\""
    )))
    .fetch_one(conn)
    .await
}

/// The credentials bound to this installation and each manager's fixed identity.
pub async fn manager_keys(
    conn: &mut PgConnection,
) -> Result<Vec<crate::engines::manager_connection::Saved>, sqlx::Error> {
    sqlx::query_as(
        "SELECT installation::text, manager, kind, m.endpoint, display_name, m.revision, sealed_key
                  FROM manager_connections m CROSS JOIN plex_connection p WHERE p.singleton",
    )
    .fetch_all(conn)
    .await
}

/// The saved Plex token: the installation, the address, the revision and the sealed token.
pub type PlexToken = (String, String, i64, Vec<u8>);

/// The saved Plex token, when there is one.
pub async fn plex_tokens(conn: &mut PgConnection) -> Result<Vec<PlexToken>, sqlx::Error> {
    sqlx::query_as(
        "SELECT installation::text, endpoint, revision, sealed_token FROM plex_connection
         WHERE sealed_token IS NOT NULL AND endpoint IS NOT NULL",
    )
    .fetch_all(conn)
    .await
}

/// A native indexer's sealed key: the id, the revision, the protocol, the address and the
/// sealed key.
pub type IndexerKey = (String, i64, String, String, Vec<u8>);

/// The native indexers' sealed keys.
pub async fn indexer_keys(conn: &mut PgConnection) -> Result<Vec<IndexerKey>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id::text, revision, protocol, endpoint, sealed_key FROM native_indexers
         WHERE sealed_key IS NOT NULL ORDER BY id",
    )
    .fetch_all(conn)
    .await
}

/// The owner's sealed authenticator keys: the one in force and the one being set up.
pub async fn owner_keys(conn: &mut PgConnection) -> Result<Vec<Vec<u8>>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT v FROM owner_account a,
                LATERAL (VALUES (a.totp_key_sealed), (a.totp_pending_sealed)) AS s(v)
         WHERE v IS NOT NULL",
    )
    .fetch_all(conn)
    .await
}

/// A sealed release link: the source, the indexer, the offer and the sealed link.
pub type ReleaseLink = (String, i64, String, Vec<u8>);

/// The sealed release links.
pub async fn release_links(conn: &mut PgConnection) -> Result<Vec<ReleaseLink>, sqlx::Error> {
    sqlx::query_as(
        "SELECT source, indexer, item_key, sealed FROM release_links
         ORDER BY source, indexer, item_key",
    )
    .fetch_all(conn)
    .await
}

// The privileges the migrations set, by migration, each statement as the migration has it (a
// test holds them to the migrations' text). A restore runs those of each migration the backup
// holds, as the restoring login: `pg_restore --no-acl` loads none of the dump's grants, which
// name the roles of the cluster the backup came from. 0062's first block takes an insert from
// the roles an earlier role script gave it: after a load with no grant there is none to take.
const PRIVILEGES: &[(i64, &[&str])] = &[
    (
        168,
        &[
            r#"REVOKE ALL ON TABLE request_letter_settings FROM PUBLIC;"#,
            r#"REVOKE ALL ON TABLE request_letter_server FROM PUBLIC;"#,
            r#"REVOKE ALL ON TABLE request_addresses FROM PUBLIC;"#,
            r#"REVOKE ALL ON TABLE request_current_addresses FROM PUBLIC;"#,
            r#"REVOKE ALL ON FUNCTION public.request_update_kind(text,text) FROM PUBLIC;"#,
            r#"REVOKE ALL ON FUNCTION public.request_kind_is_ready(text) FROM PUBLIC;"#,
            r#"REVOKE ALL ON TABLE face_request_letters FROM PUBLIC;"#,
            r#"REVOKE ALL ON TABLE request_letters FROM PUBLIC;"#,
            r#"REVOKE ALL ON TABLE request_letter_choices FROM PUBLIC;"#,
            r#"REVOKE ALL ON FUNCTION public.choose_request_letters() FROM PUBLIC;"#,
        ],
    ),
    (
        165,
        &[
            r#"REVOKE ALL ON TABLE request_devices FROM PUBLIC;"#,
            r#"REVOKE ALL ON TABLE request_current_devices FROM PUBLIC;"#,
            r#"REVOKE ALL ON TABLE face_request_devices FROM PUBLIC;"#,
            r#"REVOKE ALL ON TABLE face_push_key FROM PUBLIC;"#,
            r#"REVOKE ALL ON TABLE request_device_notices FROM PUBLIC;"#,
            r#"REVOKE ALL ON FUNCTION public.request_update_told(text,text) FROM PUBLIC;"#,
            r#"REVOKE ALL ON FUNCTION public.queue_request_notices() FROM PUBLIC;"#,
            r#"REVOKE ALL ON TABLE request_device_choices FROM PUBLIC;"#,
            r#"REVOKE ALL ON FUNCTION public.choose_request_device() FROM PUBLIC;"#,
        ],
    ),
    (
        162,
        &[r#"REVOKE ALL ON TABLE push_signing_key FROM PUBLIC;"#],
    ),
    (
        159,
        &[r#"REVOKE ALL ON TABLE service_connections FROM PUBLIC;"#],
    ),
    (40, &[r#"REVOKE ALL ON TABLE plex_connection FROM PUBLIC;"#]),
    (
        42,
        &[r#"REVOKE ALL ON episode_fulfillments, episode_fulfillment_facts FROM PUBLIC;"#],
    ),
    (
        43,
        &[r#"REVOKE ALL ON FUNCTION public.reconfirm_requested_episode() FROM PUBLIC;"#],
    ),
    (
        44,
        &[
            r#"REVOKE ALL ON public.request_viewer_grants, public.request_viewer_access FROM PUBLIC;"#,
            r#"REVOKE ALL ON FUNCTION public.lock_request_viewer(bigint) FROM PUBLIC;"#,
            r#"REVOKE ALL ON FUNCTION public.request_sessions_from_account() FROM PUBLIC;"#,
            r#"REVOKE ALL ON FUNCTION public.request_intents_from_session() FROM PUBLIC;"#,
            r#"REVOKE ALL ON FUNCTION public.end_removed_viewer_sessions() FROM PUBLIC;"#,
        ],
    ),
    (
        50,
        &[
            r#"REVOKE ALL ON FUNCTION movie_browse_enqueue(bigint[]), movie_browse_enqueue_sources(text,text[]),
    movie_browse_expand_sources(integer), movie_browse_title_changed(), movie_browse_child_changed(),
    movie_browse_provider_changed(), movie_browse_library_changed(), movie_browse_policy_changed(),
    movie_browse_truncated() FROM PUBLIC;"#,
        ],
    ),
    (
        62,
        &[
            r#"REVOKE ALL ON FUNCTION public.end_face_session() FROM PUBLIC;"#,
            r#"DO $$
DECLARE
    owner text := (SELECT pg_get_userbyid(c.relowner) FROM pg_class c
                   WHERE c.oid = '_sqlx_migrations'::regclass);
    f regprocedure;
BEGIN
    IF (SELECT rolsuper FROM pg_roles WHERE rolname = current_user) THEN
        FOR f IN
            SELECT p.oid::regprocedure FROM pg_proc p
            WHERE p.pronamespace = 'pg_catalog'::regnamespace
              AND (p.proname ~ '^pg_(try_)?advisory_'
                   OR p.proname IN ('lo_creat', 'lo_create', 'lo_from_bytea'))
        LOOP
            EXECUTE format('REVOKE EXECUTE ON FUNCTION %s FROM PUBLIC', f);
            EXECUTE format('GRANT EXECUTE ON FUNCTION %s TO %I', f, owner);
        END LOOP;
    END IF;
    IF pg_has_role(current_user,
                   (SELECT d.datdba FROM pg_database d WHERE d.datname = current_database()),
                   'USAGE') THEN
        EXECUTE format('REVOKE TEMPORARY ON DATABASE %I FROM PUBLIC', current_database());
        EXECUTE format('GRANT TEMPORARY ON DATABASE %I TO %I', current_database(), owner);
    END IF;
    IF pg_has_role(current_user,
                   (SELECT n.nspowner FROM pg_namespace n WHERE n.nspname = 'public'),
                   'USAGE') THEN
        EXECUTE format('GRANT CREATE ON SCHEMA public TO %I', owner);
        REVOKE CREATE ON SCHEMA public FROM PUBLIC;
    END IF;
END $$;"#,
        ],
    ),
    (
        73,
        &[
            r#"REVOKE ALL ON FUNCTION native_monitoring_kind(), native_monitoring_library_changed() FROM PUBLIC;"#,
        ],
    ),
    (
        79,
        &[
            r#"REVOKE ALL ON native_requests FROM PUBLIC;"#,
            r#"REVOKE EXECUTE ON FUNCTION native_requests_notify() FROM PUBLIC;"#,
            r#"REVOKE ALL ON native_request_states FROM PUBLIC;"#,
        ],
    ),
    (
        120,
        &[
            r#"REVOKE ALL ON TABLE request_approval_versions FROM PUBLIC;"#,
            r#"REVOKE ALL ON TABLE request_approval_current FROM PUBLIC;"#,
            r#"REVOKE ALL ON FUNCTION public.bind_request_approvals() FROM PUBLIC;"#,
            r#"REVOKE ALL ON TABLE request_automatic_intents FROM PUBLIC;"#,
        ],
    ),
    (
        121,
        &[
            r#"REVOKE ALL ON TABLE request_targets FROM PUBLIC;"#,
            r#"REVOKE ALL ON FUNCTION public.bind_request_target() FROM PUBLIC;"#,
            r#"REVOKE ALL ON TABLE face_request_targets FROM PUBLIC;"#,
            r#"REVOKE ALL ON TABLE request_plex_parts FROM PUBLIC;"#,
            r#"REVOKE ALL ON TABLE face_target_parts FROM PUBLIC;"#,
        ],
    ),
    (
        122,
        &[
            r#"REVOKE ALL ON TABLE request_recipients FROM PUBLIC;"#,
            r#"REVOKE ALL ON TABLE request_current_recipients FROM PUBLIC;"#,
            r#"REVOKE ALL ON TABLE face_request_mail FROM PUBLIC;"#,
            r#"REVOKE ALL ON TABLE request_updates FROM PUBLIC;"#,
            r#"REVOKE ALL ON TABLE request_update_details FROM PUBLIC;"#,
            r#"REVOKE ALL ON TABLE face_request_updates FROM PUBLIC;"#,
            r#"REVOKE ALL ON FUNCTION public.record_request_update() FROM PUBLIC;"#,
            r#"REVOKE ALL ON TABLE request_mail_choices FROM PUBLIC;"#,
            r#"REVOKE ALL ON FUNCTION public.choose_request_mail() FROM PUBLIC;"#,
        ],
    ),
    (
        123,
        &[
            r#"REVOKE ALL ON TABLE seerr_transfers FROM PUBLIC;"#,
            r#"REVOKE ALL ON TABLE seerr_transfer_history FROM PUBLIC;"#,
            r#"REVOKE ALL ON TABLE seerr_transfer_reservations FROM PUBLIC;"#,
        ],
    ),
    (
        124,
        &[
            r#"REVOKE ALL ON TABLE face_request_decisions FROM PUBLIC;"#,
            r#"REVOKE ALL ON TABLE request_withdrawals FROM PUBLIC;"#,
            r#"REVOKE ALL ON FUNCTION public.accept_request_withdrawal() FROM PUBLIC;"#,
        ],
    ),
    (
        125,
        &[r#"REVOKE ALL ON TABLE public.request_availability FROM PUBLIC;"#],
    ),
    (
        126,
        &[
            r#"REVOKE ALL ON TABLE public.request_issues FROM PUBLIC;"#,
            r#"REVOKE ALL ON TABLE public.face_request_issues FROM PUBLIC;"#,
            r#"REVOKE ALL ON FUNCTION public.accept_request_issue() FROM PUBLIC;"#,
        ],
    ),
    (
        127,
        &[
            r#"REVOKE ALL ON TABLE public.request_inventory_checks FROM PUBLIC;"#,
            r#"REVOKE ALL ON TABLE public.request_watchlists FROM PUBLIC;"#,
            r#"REVOKE ALL ON TABLE public.face_watchlist FROM PUBLIC;"#,
            r#"REVOKE ALL ON TABLE public.request_watchlist_choices FROM PUBLIC;"#,
            r#"REVOKE ALL ON FUNCTION public.accept_watchlist_choice() FROM PUBLIC;"#,
        ],
    ),
    (89, &[r#"REVOKE ALL ON native_fulfillments FROM PUBLIC;"#]),
    (
        118,
        &[
            r#"REVOKE ALL ON TABLE request_portal_policy FROM PUBLIC;"#,
            r#"REVOKE ALL ON TABLE request_plex_server FROM PUBLIC;"#,
            r#"REVOKE ALL ON TABLE face_plex_enrollment FROM PUBLIC;"#,
        ],
    ),
    (
        115,
        &[r#"REVOKE ALL ON TABLE section_evidence FROM PUBLIC;"#],
    ),
    (
        114,
        &[r#"REVOKE ALL ON TABLE native_decisions FROM PUBLIC;"#],
    ),
    (
        113,
        &[r#"REVOKE ALL ON TABLE manager_connections FROM PUBLIC;"#],
    ),
];

/// The privileges of the migrations among `versions`, set again in the caller's transaction.
pub async fn set_privileges(conn: &mut PgConnection, versions: &[i64]) -> Result<(), sqlx::Error> {
    for (version, statements) in PRIVILEGES {
        if !versions.contains(version) {
            continue;
        }
        for statement in *statements {
            sqlx::raw_sql(*statement).execute(&mut *conn).await?;
        }
    }
    Ok(())
}

/// The relations the migrations take every privilege of from PUBLIC.
const CLOSED_RELATIONS: &[&str] = &[
    "request_letter_settings",
    "request_letter_server",
    "request_addresses",
    "request_current_addresses",
    "face_request_letters",
    "request_letters",
    "request_letter_choices",
    "request_devices",
    "request_current_devices",
    "face_request_devices",
    "face_push_key",
    "request_device_notices",
    "request_device_choices",
    "request_withdrawals",
    "request_availability",
    "face_request_decisions",
    "request_issues",
    "face_watchlist",
    "request_watchlists",
    "request_inventory_checks",
    "request_watchlist_choices",
    "face_request_issues",
    "seerr_transfers",
    "seerr_transfer_history",
    "seerr_transfer_reservations",
    "request_recipients",
    "request_current_recipients",
    "face_request_mail",
    "request_updates",
    "request_update_details",
    "face_request_updates",
    "request_mail_choices",
    "request_targets",
    "face_request_targets",
    "request_plex_parts",
    "face_target_parts",
    "request_approval_current",
    "request_approval_versions",
    "request_automatic_intents",
    "request_portal_policy",
    "request_plex_server",
    "face_plex_enrollment",
    "section_evidence",
    "native_decisions",
    "manager_connections",
    "service_connections",
    "push_signing_key",
    "plex_connection",
    "episode_fulfillments",
    "episode_fulfillment_facts",
    "request_viewer_grants",
    "request_viewer_access",
    "native_requests",
    "native_request_states",
    "native_fulfillments",
];

/// The functions the migrations take EXECUTE of from PUBLIC.
const CLOSED_FUNCTIONS: &[&str] = &[
    "request_update_kind",
    "request_kind_is_ready",
    "choose_request_letters",
    "request_update_told",
    "queue_request_notices",
    "choose_request_device",
    "accept_request_withdrawal",
    "accept_request_issue",
    "accept_watchlist_choice",
    "record_request_update",
    "choose_request_mail",
    "bind_request_target",
    "bind_request_approvals",
    "reconfirm_requested_episode",
    "lock_request_viewer",
    "request_sessions_from_account",
    "request_intents_from_session",
    "end_removed_viewer_sessions",
    "movie_browse_enqueue",
    "movie_browse_enqueue_sources",
    "movie_browse_expand_sources",
    "movie_browse_title_changed",
    "movie_browse_child_changed",
    "movie_browse_provider_changed",
    "movie_browse_library_changed",
    "movie_browse_policy_changed",
    "movie_browse_truncated",
    "end_face_session",
    "native_monitoring_kind",
    "native_monitoring_library_changed",
    "native_requests_notify",
];

/// Of what the migrations closed to PUBLIC: how many objects there are, and those that grant
/// PUBLIC a privilege, by name. With them what 0062 closes where this login can, as its block
/// does: the database's TEMPORARY when the login has its owner's role, CREATE on the schema
/// public when it has the schema owner's, and the advisory-lock and large-object functions of
/// pg_catalog when it is a superuser.
pub async fn closed_to_public(conn: &mut PgConnection) -> Result<(i64, Vec<String>), sqlx::Error> {
    let rows: Vec<(String, bool)> = sqlx::query_as(
        "SELECT c.oid::regclass::text,
                EXISTS (SELECT 1 FROM aclexplode(coalesce(c.relacl, acldefault('r', c.relowner))) a
                        WHERE a.grantee = 0)
         FROM pg_class c
         WHERE c.relnamespace = 'public'::regnamespace AND c.relname::text = ANY($1)
         UNION ALL
         SELECT p.oid::regprocedure::text,
                EXISTS (SELECT 1 FROM aclexplode(coalesce(p.proacl, acldefault('f', p.proowner))) a
                        WHERE a.grantee = 0)
         FROM pg_proc p
         WHERE p.pronamespace = 'public'::regnamespace AND p.proname::text = ANY($2)
         UNION ALL
         SELECT ('TEMPORARY on the database ' || d.datname::text)::text,
                EXISTS (SELECT 1 FROM aclexplode(coalesce(d.datacl, acldefault('d', d.datdba))) a
                        WHERE a.grantee = 0 AND a.privilege_type = 'TEMPORARY')
         FROM pg_database d
         WHERE d.datname = current_database() AND pg_has_role(current_user, d.datdba, 'USAGE')
         UNION ALL
         SELECT 'CREATE on the schema public'::text,
                EXISTS (SELECT 1 FROM aclexplode(coalesce(n.nspacl, acldefault('n', n.nspowner))) a
                        WHERE a.grantee = 0 AND a.privilege_type = 'CREATE')
         FROM pg_namespace n
         WHERE n.nspname = 'public' AND pg_has_role(current_user, n.nspowner, 'USAGE')
         UNION ALL
         SELECT p.oid::regprocedure::text,
                EXISTS (SELECT 1 FROM aclexplode(coalesce(p.proacl, acldefault('f', p.proowner))) a
                        WHERE a.grantee = 0)
         FROM pg_proc p
         WHERE p.pronamespace = 'pg_catalog'::regnamespace
           AND (p.proname ~ '^pg_(try_)?advisory_'
                OR p.proname IN ('lo_creat', 'lo_create', 'lo_from_bytea'))
           AND (SELECT rolsuper FROM pg_roles WHERE rolname = current_user)
         ORDER BY 1",
    )
    .bind(CLOSED_RELATIONS)
    .bind(CLOSED_FUNCTIONS)
    .fetch_all(conn)
    .await?;
    let open = rows
        .iter()
        .filter(|(_, open)| *open)
        .map(|(name, _)| name.clone())
        .collect();
    Ok((rows.len() as i64, open))
}

/// A backup's record, made or failed.
pub struct BackupRecord<'a> {
    pub started: DateTime<Utc>,
    pub folder: &'a str,
    pub bytes: Option<i64>,
    pub sha256: Option<&'a str>,
    pub manifest: Option<serde_json::Value>,
    /// Why it failed. `None`: made.
    pub error: Option<&'a str>,
}

pub async fn record_backup(
    conn: &mut PgConnection,
    r: BackupRecord<'_>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO backups (started_at, folder, bytes, dump_sha256, manifest, result, error)
         VALUES ($1, $2, $3, $4, $5, CASE WHEN $6::text IS NULL THEN 'made' ELSE 'failed' END, $6)",
    )
    .bind(r.started)
    .bind(r.folder)
    .bind(r.bytes)
    .bind(r.sha256)
    .bind(r.manifest)
    .bind(r.error)
    .execute(conn)
    .await
    .map(|_| ())
}

/// A check's record: verified when `reason` is `None`.
pub struct CheckRecord<'a> {
    pub folder: &'a str,
    pub sha256: Option<&'a str>,
    pub started: DateTime<Utc>,
    pub reason: Option<&'a str>,
    /// Whether the manifest's seal verified; `None` when the manifest was not read.
    pub seal_verified: Option<bool>,
    pub groups: &'a serde_json::Value,
}

pub async fn record_check(conn: &mut PgConnection, r: CheckRecord<'_>) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO restore_checks (folder, dump_sha256, started_at, result, reason, groups,
                                     seal_verified)
         VALUES ($1, $2, $3, CASE WHEN $4::text IS NULL THEN 'verified' ELSE 'failed' END, $4, $5,
                 $6)",
    )
    .bind(r.folder)
    .bind(r.sha256)
    .bind(r.started)
    .bind(r.reason)
    .bind(r.groups)
    .bind(r.seal_verified)
    .execute(conn)
    .await
    .map(|_| ())
}

/// When it finished, and what: a backup's folder, or why an attempt or a check failed.
pub type Run = (DateTime<Utc>, String);

pub use singularr_platform::api::integrations::BackupHistory;

/// A successful check can refer to a different backup. Use the dump identity
/// even when the owner moved its folder. Keep only failures after a success.
pub async fn history(pool: &sqlx::PgPool) -> Result<BackupHistory, sqlx::Error> {
    sqlx::query_as(
        "WITH made AS (
             SELECT id, finished_at, dump_sha256 FROM backups WHERE result = 'made'
             ORDER BY finished_at DESC, id DESC LIMIT 1
         ), verified AS (
             SELECT id, finished_at, dump_sha256 FROM restore_checks WHERE result = 'verified'
             ORDER BY finished_at DESC, id DESC LIMIT 1
         )
         SELECT m.finished_at AS made_at, v.finished_at AS verified_at,
                (SELECT b.finished_at FROM backups b
                 WHERE b.result = 'made' AND b.dump_sha256 = v.dump_sha256
                   AND b.finished_at <= v.finished_at
                 ORDER BY b.finished_at DESC, b.id DESC LIMIT 1) AS verified_backup_at,
                (SELECT b.finished_at FROM backups b WHERE b.result = 'failed'
                   AND (m.id IS NULL OR (b.finished_at, b.id) > (m.finished_at, m.id))
                 ORDER BY b.finished_at DESC, b.id DESC LIMIT 1) AS failed_at,
                (SELECT c.finished_at FROM restore_checks c WHERE c.result = 'failed'
                   AND (v.id IS NULL OR (c.finished_at, c.id) > (v.finished_at, v.id))
                 ORDER BY c.finished_at DESC, c.id DESC LIMIT 1) AS check_failed_at,
                CASE WHEN recent.result = 'failed' THEN recent.finished_at END AS latest_check_failed_at,
                coalesce(recent.result = 'verified', false) AS latest_verified
         FROM (SELECT 1) one LEFT JOIN made m ON true LEFT JOIN verified v ON true
         LEFT JOIN LATERAL (
             SELECT c.result, c.finished_at FROM restore_checks c
             WHERE c.dump_sha256 = m.dump_sha256 AND c.finished_at >= m.finished_at
             ORDER BY c.finished_at DESC, c.id DESC LIMIT 1
         ) recent ON true",
    )
    .fetch_one(pool)
    .await
}

/// What the doctor reads of the record.
pub struct LastRuns {
    /// The last backup made.
    pub made: Option<Run>,
    /// The last attempt, when it failed after the last backup made.
    pub failed: Option<Run>,
    /// The last check: when it finished, and why it failed (`None`: verified).
    pub checked: Option<(DateTime<Utc>, Option<String>)>,
}

/// The last backup, attempt and check of the record. `None` before the migration that makes it.
pub async fn last_runs(conn: &mut PgConnection) -> Result<Option<LastRuns>, sqlx::Error> {
    if !has_table(conn, "backups").await? {
        return Ok(None);
    }
    let made: Option<Run> = sqlx::query_as(
        "SELECT finished_at, folder FROM backups WHERE result = 'made'
         ORDER BY finished_at DESC, id DESC LIMIT 1",
    )
    .fetch_optional(&mut *conn)
    .await?;
    let failed: Option<Run> = sqlx::query_as(
        "SELECT finished_at, error FROM backups
         WHERE result = 'failed'
           AND finished_at > coalesce(
               (SELECT max(finished_at) FROM backups WHERE result = 'made'), '-infinity')
         ORDER BY finished_at DESC, id DESC LIMIT 1",
    )
    .fetch_optional(&mut *conn)
    .await?;
    let checked: Option<(DateTime<Utc>, Option<String>)> = sqlx::query_as(
        "SELECT finished_at, reason FROM restore_checks ORDER BY finished_at DESC, id DESC LIMIT 1",
    )
    .fetch_optional(&mut *conn)
    .await?;
    Ok(Some(LastRuns {
        made,
        failed,
        checked,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::db::MIGRATOR;

    #[test]
    fn every_privilege_a_migration_sets_is_set_again_as_the_migration_has_it() {
        for (version, statements) in PRIVILEGES {
            let m = MIGRATOR
                .iter()
                .find(|m| m.version == *version)
                .unwrap_or_else(|| panic!("no migration {version}"));
            for statement in *statements {
                assert!(
                    m.sql.as_str().contains(statement),
                    "{version} has no such statement: {statement}"
                );
            }
        }
        for m in MIGRATOR.iter() {
            let sql = m.sql.as_str();
            if sql.contains("GRANT ") || sql.contains("REVOKE ") {
                assert!(
                    PRIVILEGES.iter().any(|(v, _)| *v == m.version),
                    "migration {} sets privileges: a restore sets them again only when backup::store::PRIVILEGES lists them",
                    m.version
                );
            }
        }
    }

    /// The words of SQL text outside its line comments, in lower case.
    fn words(sql: &str) -> Vec<String> {
        sql.lines()
            .map(|l| l.split("--").next().unwrap_or_default())
            .flat_map(|l| l.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')))
            .filter(|w| !w.is_empty())
            .map(str::to_ascii_lowercase)
            .collect()
    }

    /// pg_restore skips comments. Review this choice before adding
    /// a migration whose schema relies on one.
    #[test]
    fn no_migration_writes_comments_a_restore_would_drop() {
        let comments = regex::Regex::new(r"(?s)/\*.*?\*/").unwrap();
        let writes_comment = |sql: &str| {
            words(&comments.replace_all(sql, " "))
                .windows(2)
                .any(|pair| pair == ["comment", "on"])
        };
        assert!(writes_comment(
            "CoMmEnT -- note\n ON TABLE items IS 'note';"
        ));
        assert!(writes_comment(
            "COMMENT /* note */ ON COLUMN items.name IS NULL;"
        ));
        assert!(!writes_comment("/* COMMENT ON TABLE items */ SELECT 1;"));
        assert!(!writes_comment("-- COMMENT ON TABLE items\nSELECT 1;"));
        for m in MIGRATOR.iter() {
            assert!(
                !writes_comment(m.sql.as_str()),
                "migration {} writes COMMENT ON, which a restore would omit",
                m.version
            );
        }
    }

    /// The privilege statements of the migrations a restore does not run again, each with why.
    const NOT_SET_AGAIN: &[(i64, &str)] = &[
        // 0062's first block takes an insert from the roles an earlier role script gave it: a
        // load with no grant (`pg_restore --no-acl`) gives none to take.
        (
            62,
            "EXECUTE format('REVOKE INSERT ON public.request_session_ends FROM %s', r);",
        ),
    ];

    /// Review N8: every GRANT and REVOKE of a migration, in any case, is one of the statements
    /// a restore runs again: with those of `PRIVILEGES` (and of `NOT_SET_AGAIN`) taken out, no
    /// migration holds another.
    #[test]
    fn no_migration_sets_a_privilege_a_restore_does_not_set_again() {
        assert!(
            words("revoke all on t from public; -- grant")
                .iter()
                .any(|w| w == "revoke")
        );
        assert!(!words("SELECT 1; -- grant").iter().any(|w| w == "grant"));
        for m in MIGRATOR.iter() {
            let mut rest = m.sql.as_str().to_string();
            if let Some((_, statements)) = PRIVILEGES.iter().find(|(v, _)| *v == m.version) {
                for statement in *statements {
                    rest = rest.replacen(statement, "", 1);
                }
            }
            for (_, statement) in NOT_SET_AGAIN.iter().filter(|(v, _)| *v == m.version) {
                assert!(rest.contains(statement), "{}: {statement}", m.version);
                rest = rest.replacen(statement, "", 1);
            }
            let found: Vec<String> = words(&rest)
                .into_iter()
                .filter(|w| w == "grant" || w == "revoke")
                .collect();
            assert!(
                found.is_empty(),
                "migration {} has {found:?} outside backup::store::PRIVILEGES: a restore does not set it again",
                m.version
            );
        }
    }

    /// The objects of a list, split at its commas outside parentheses.
    fn objects(list: &str) -> Vec<String> {
        let mut out = vec![String::new()];
        let mut depth = 0;
        for c in list.chars() {
            match c {
                '(' => depth += 1,
                ')' => depth -= 1,
                ',' if depth == 0 => {
                    out.push(String::new());
                    continue;
                }
                _ => {}
            }
            out.last_mut().unwrap().push(c);
        }
        out.iter().map(|o| o.trim().to_string()).collect()
    }

    /// Review N8: every relation and function a statement of `PRIVILEGES` takes from PUBLIC is
    /// one restore-check looks at (`CLOSED_RELATIONS`, `CLOSED_FUNCTIONS`).
    #[test]
    fn everything_the_migrations_close_to_public_is_checked() {
        for (version, statements) in PRIVILEGES {
            for statement in *statements {
                if statement.starts_with("DO $$") {
                    continue;
                }
                let list = ["REVOKE ALL ON ", "REVOKE EXECUTE ON "]
                    .iter()
                    .find_map(|p| statement.strip_prefix(p))
                    .and_then(|r| r.strip_suffix(" FROM PUBLIC;"))
                    .unwrap_or_else(|| {
                        panic!("{version}: a statement this test does not read: {statement}")
                    });
                let (functions, list) = match list.strip_prefix("FUNCTION ") {
                    Some(list) => (true, list),
                    None => (false, list.strip_prefix("TABLE ").unwrap_or(list)),
                };
                for object in objects(list) {
                    let name = object.split('(').next().unwrap_or_default().trim();
                    let name = name.strip_prefix("public.").unwrap_or(name);
                    let closed = if functions {
                        CLOSED_FUNCTIONS
                    } else {
                        CLOSED_RELATIONS
                    };
                    assert!(
                        closed.contains(&name),
                        "migration {version} closes {name} to PUBLIC: restore-check looks at it only when backup::store::CLOSED_* name it"
                    );
                }
            }
        }
    }
}
