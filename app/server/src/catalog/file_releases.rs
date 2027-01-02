//! How each file of a title was released: the name of its release, and what the manager that
//! imported it recorded of it. A library's own file name leaves most of that out, so a file read
//! by its name alone scores lower than it did and may lose its protection. A trigger on `copies`
//! keeps it when a manager lets the file go or is disconnected (0151).

use super::ingest::FileFacts;
use crate::releases::assess::file_name;
use sqlx::{AssertSqlSafe, PgConnection, PgPool};
use std::collections::HashMap;

/// The names a manager's history gives its files ([`super::origins::keep_names`]), by the manager's
/// number of the title and the file's name.
pub struct Names(HashMap<(i64, String), String>);

impl Names {
    pub async fn of(pool: &PgPool, manager: &str) -> Result<Names, sqlx::Error> {
        let rows: Vec<(i64, String, String)> = sqlx::query_as(
            "SELECT e.engine_title_id, r.file, r.release_name
               FROM file_releases r JOIN title_engines e ON e.title_id = r.title_id
              WHERE e.engine = $1 AND r.release_name IS NOT NULL",
        )
        .bind(manager)
        .fetch_all(pool)
        .await?;
        let named = |(title, file, name)| ((title, file), name);
        Ok(Names(rows.into_iter().map(named).collect()))
    }

    /// Give the files of a title that the manager names no release of the name its history has.
    pub fn fill(&self, title: i64, files: &mut [FileFacts]) {
        let none = |v: &Option<String>| v.as_deref().is_none_or(|s| s.trim().is_empty());
        for f in files {
            if none(&f.scene_name) && none(&f.original_path) {
                let file = file_name(&f.relative_path).to_string();
                f.scene_name = self.0.get(&(title, file)).cloned();
            }
        }
    }
}

/// What is known of a file's release. `scene_name` is the manager's record of it, else the release
/// its history names ([`super::origins::keep_names`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, sqlx::FromRow)]
pub struct Released {
    pub scene_name: Option<String>,
    pub original_path: Option<String>,
    pub quality: Option<String>,
    pub release_group: Option<String>,
    pub edition: Option<String>,
    /// The edition the owner gave the file by hand. It outranks what the record and the file say.
    pub edition_set: Option<String>,
    /// The release the file was made from, when `edition` comes from that release's name.
    pub made_from: Option<String>,
    pub proper: bool,
    pub repack: bool,
    /// The languages the manager recorded.
    pub languages: Vec<String>,
}

#[derive(sqlx::FromRow)]
struct Row {
    title_id: i64,
    file: String,
    #[sqlx(flatten)]
    released: Released,
}

/// The releases of the files of the titles in `$1`: from the copies `of` names, else as kept.
fn known(of: &str) -> String {
    format!(
        "SELECT DISTINCT ON (x.title_id, x.file) x.title_id, x.file,
                coalesce(nullif(btrim(x.scene_name), ''),
                         CASE WHEN coalesce(btrim(x.original_path), '') = '' THEN s.release_name END)
                    AS scene_name, x.original_path,
                x.quality, x.release_group, coalesce(x.edition, s.made_edition) AS edition,
                s.edition_set, CASE WHEN x.edition IS NULL THEN s.made_from END AS made_from,
                x.proper, x.repack, x.languages
           FROM (SELECT c.title_id, regexp_replace(c.relative_path, '^.*[/\\\\]', '') AS file,
                        c.scene_name, c.original_path, c.arr_quality AS quality,
                        c.arr_group AS release_group,
                        coalesce(nullif(btrim(c.arr_edition), ''),
                                 CASE WHEN c.edition_marked THEN c.edition_label END) AS edition,
                        c.arr_proper AS proper, c.arr_repack AS repack,
                        CASE WHEN c.arr_score IS NULL THEN c.recorded_languages ELSE c.languages END
                            AS languages, true AS held, c.id
                   FROM copies c
                  WHERE c.title_id = ANY($1) AND {of}
                    AND (c.scene_name <> '' OR c.original_path <> '' OR c.arr_quality <> ''
                         OR c.arr_group <> '')
                 UNION ALL
                 SELECT r.title_id, r.file, r.scene_name, r.original_path, r.quality,
                        r.release_group, r.edition, r.proper, r.repack, r.languages, false, 0
                   FROM file_releases r WHERE r.title_id = ANY($1)) x
           LEFT JOIN file_releases s ON s.title_id = x.title_id AND s.file = x.file
          ORDER BY x.title_id, x.file, x.held DESC, x.quality IS NULL, x.id DESC"
    )
}

/// How the files of these titles were released, by title and file name: as a manager that holds
/// the file records it, else as it was kept.
pub async fn of_titles(
    conn: &mut PgConnection,
    titles: &[i64],
) -> Result<HashMap<i64, HashMap<String, Released>>, sqlx::Error> {
    let rows: Vec<Row> = sqlx::query_as(AssertSqlSafe(known(
        "c.engine IN (SELECT engine FROM title_engines)",
    )))
    .bind(titles)
    .fetch_all(conn)
    .await?;
    let mut out: HashMap<i64, HashMap<String, Released>> = HashMap::new();
    for r in rows {
        out.entry(r.title_id)
            .or_default()
            .insert(r.file, r.released);
    }
    Ok(out)
}

/// A file of a title got another name: what is known of its release goes with it.
pub async fn renamed(
    conn: &mut PgConnection,
    title: i64,
    from: &str,
    to: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(AssertSqlSafe(format!(
        "INSERT INTO file_releases (title_id, file, scene_name, original_path, quality,
                                    release_group, edition, edition_set, made_from,
                                    made_edition, proper, repack, languages)
         SELECT k.title_id, $3, k.scene_name, k.original_path, k.quality, k.release_group,
                CASE WHEN k.made_from IS NULL THEN k.edition END, k.edition_set, k.made_from,
                CASE WHEN k.made_from IS NOT NULL THEN k.edition END, k.proper, k.repack,
                k.languages
           FROM ({}) k WHERE k.file = $2
             ON CONFLICT (title_id, file) DO UPDATE SET scene_name = EXCLUDED.scene_name,
                original_path = EXCLUDED.original_path, quality = EXCLUDED.quality,
                release_group = EXCLUDED.release_group, edition = EXCLUDED.edition,
                edition_set = EXCLUDED.edition_set, made_from = EXCLUDED.made_from,
                made_edition = EXCLUDED.made_edition,
                proper = EXCLUDED.proper, repack = EXCLUDED.repack,
                languages = EXCLUDED.languages, kept_at = now()",
        known("true")
    )))
    .bind([title].as_slice())
    .bind(file_name(from))
    .bind(file_name(to))
    .execute(conn)
    .await
    .map(|_| ())
}

/// The edition the owner gave a file by hand.
pub async fn edition_set(
    conn: &mut PgConnection,
    title: i64,
    file: &str,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT edition_set FROM file_releases WHERE title_id = $1 AND file = $2")
        .bind(title)
        .bind(file_name(file))
        .fetch_optional(conn)
        .await
        .map(Option::flatten)
}

/// Keep the edition the owner gave a file by hand. None: the file and its record say it again.
pub async fn set_edition(
    conn: &mut PgConnection,
    title: i64,
    file: &str,
    label: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO file_releases (title_id, file, edition_set) VALUES ($1, $2, $3)
             ON CONFLICT (title_id, file) DO UPDATE SET edition_set = EXCLUDED.edition_set,
                kept_at = now()",
    )
    .bind(title)
    .bind(file_name(file))
    .bind(label)
    .execute(conn)
    .await
    .map(|_| ())
}

/// Forget the files long gone from titles whose files are read.
pub async fn forget(conn: &mut PgConnection) -> Result<u64, sqlx::Error> {
    Ok(sqlx::query(
        "DELETE FROM file_releases r
          WHERE r.kept_at < now() - interval '90 days'
            AND EXISTS (SELECT FROM copies c WHERE c.title_id = r.title_id)
            AND NOT EXISTS (SELECT FROM copies c WHERE c.title_id = r.title_id
                   AND regexp_replace(c.relative_path, '^.*[/\\\\]', '') = r.file)",
    )
    .execute(conn)
    .await?
    .rows_affected())
}
