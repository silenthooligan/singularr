//! The editions of a movie a Native library wants (0154, #732), by library and TMDB id. None: any
//! edition will do. Each is missing, searched and upgraded by itself (`acquire::wanted::parts`),
//! and none takes another's place. Files of other editions stay; nothing better is looked for.
use serde::Serialize;
use singularr_core::edition::EditionList;
use sqlx::{PgConnection, PgExecutor};
use std::collections::BTreeMap;

/// The most editions one movie can want in a library.
pub const MOST: usize = 12;

/// An edition by its key and the words it is named by.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, sqlx::FromRow)]
pub struct Cut {
    pub key: String,
    pub label: String,
}

impl Cut {
    /// The edition a key, a name or an alias stands for; one the list does not know keeps the words
    /// it was named by. None: the text names nothing.
    pub fn read(editions: &EditionList, text: &str) -> Option<Cut> {
        let read = editions.read_text(text)?;
        Some(Cut {
            key: read.key,
            label: read.label,
        })
    }

    /// The ways a grab, an import or a replacement kept it: its label or its key, in lower case.
    pub fn names(&self) -> Vec<String> {
        vec![self.label.trim().to_lowercase(), self.key.clone()]
    }
}

/// The editions a library wants of a movie. Empty: any.
pub async fn of(
    conn: impl PgExecutor<'_>,
    library: &str,
    tmdb: i64,
) -> Result<Vec<Cut>, sqlx::Error> {
    sqlx::query_as(
        "SELECT key,label FROM native_title_editions WHERE library_id=$1 AND tmdb_id=$2
         ORDER BY key",
    )
    .bind(library)
    .bind(tmdb)
    .fetch_all(conn)
    .await
}

/// The same for several movies; one that wants any edition is left out.
pub async fn of_many(
    conn: impl PgExecutor<'_>,
    library: &str,
    ids: &[i64],
) -> Result<BTreeMap<i64, Vec<Cut>>, sqlx::Error> {
    let rows: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT tmdb_id,key,label FROM native_title_editions
         WHERE library_id=$1 AND tmdb_id=ANY($2) ORDER BY tmdb_id,key",
    )
    .bind(library)
    .bind(ids)
    .fetch_all(conn)
    .await?;
    let mut out: BTreeMap<i64, Vec<Cut>> = BTreeMap::new();
    for (tmdb, key, label) in rows {
        out.entry(tmdb).or_default().push(Cut { key, label });
    }
    Ok(out)
}

/// The editions a library's own files of a movie are.
pub async fn held(
    conn: impl PgExecutor<'_>,
    library: &str,
    tmdb: i64,
) -> Result<Vec<Cut>, sqlx::Error> {
    sqlx::query_as(
        "SELECT c.edition_key AS key,min(c.edition_label) AS label
         FROM copies c JOIN titles t ON t.id=c.title_id AND t.kind='movie' AND t.tmdb_id=$2
         WHERE c.library_id IN (SELECT library FROM defined_plex_sections WHERE id=$1)
         GROUP BY c.edition_key ORDER BY 1",
    )
    .bind(library)
    .bind(tmdb)
    .fetch_all(conn)
    .await
}

/// Whether the library keeps the movie by a choice of its own, on or off.
pub async fn kept(
    conn: impl PgExecutor<'_>,
    library: &str,
    tmdb: i64,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM native_monitoring
         WHERE library_id=$1 AND kind='movie' AND tmdb_id=$2)",
    )
    .bind(library)
    .bind(tmdb)
    .fetch_one(conn)
    .await
}

/// Want these editions of a movie in place of those wanted before, none for any. The library's
/// search reads the movie again. What was wanted before, or None when nothing changed.
pub async fn set(
    conn: &mut PgConnection,
    library: &str,
    tmdb: i64,
    wanted: &[Cut],
    actor: &str,
) -> Result<Option<Vec<Cut>>, sqlx::Error> {
    let before = of(&mut *conn, library, tmdb).await?;
    let mut after = wanted.to_vec();
    after.sort();
    after.dedup_by(|a, b| a.key == b.key);
    if before == after {
        return Ok(None);
    }
    let (keys, labels): (Vec<String>, Vec<String>) =
        after.into_iter().map(|c| (c.key, c.label)).unzip();
    sqlx::query(
        "DELETE FROM native_title_editions
         WHERE library_id=$1 AND tmdb_id=$2 AND key<>ALL($3)",
    )
    .bind(library)
    .bind(tmdb)
    .bind(&keys)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "INSERT INTO native_title_editions AS e (library_id,tmdb_id,key,label,set_by)
         SELECT $1,$2,w.key,w.label,$5 FROM unnest($3::text[],$4::text[]) AS w(key,label)
         ON CONFLICT(library_id,tmdb_id,key) DO UPDATE
            SET label=excluded.label,set_by=excluded.set_by,set_at=now()
         WHERE e.label<>excluded.label",
    )
    .bind(library)
    .bind(tmdb)
    .bind(&keys)
    .bind(&labels)
    .bind(actor)
    .execute(&mut *conn)
    .await?;
    sqlx::query("UPDATE native_search_titles SET next_at=now() WHERE library_id=$1 AND tmdb_id=$2")
        .bind(library)
        .bind(tmdb)
        .execute(conn)
        .await?;
    Ok(Some(before))
}

/// Want one edition more. A movie that wanted any keeps those it holds. What was wanted before and
/// what is now, or None when it was wanted already.
pub async fn add(
    conn: &mut PgConnection,
    library: &str,
    tmdb: i64,
    cut: &Cut,
    actor: &str,
) -> Result<Option<(Vec<Cut>, Vec<Cut>)>, sqlx::Error> {
    let mut wanted = of(&mut *conn, library, tmdb).await?;
    if wanted.is_empty() {
        wanted = held(&mut *conn, library, tmdb).await?;
    }
    if !wanted.iter().any(|c| c.key == cut.key) {
        wanted.push(cut.clone());
    }
    wanted.sort();
    Ok(set(conn, library, tmdb, &wanted, actor)
        .await?
        .map(|before| (before, wanted)))
}

/// Whether a search made for `cut` (None: any edition) is still one the library wants. `held`: it
/// looked for a better file of an edition the library has.
pub async fn asked(
    conn: impl PgExecutor<'_>,
    library: &str,
    tmdb: i64,
    cut: Option<&str>,
    held: bool,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT CASE WHEN count(*)=0 THEN $3::text IS NULL OR $4
                     ELSE coalesce(bool_or(key=$3),false) END
         FROM native_title_editions WHERE library_id=$1 AND tmdb_id=$2",
    )
    .bind(library)
    .bind(tmdb)
    .bind(cut)
    .bind(held)
    .fetch_one(conn)
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_edition_is_read_by_key_name_alias_or_its_own_words() {
        let list = EditionList::shipped();
        let read = |text: &str| Cut::read(list, text).map(|c| (c.key, c.label));
        let known = Some(("directors-cut".to_string(), "Director's Cut".to_string()));
        assert_eq!(read("directors-cut"), known);
        assert_eq!(read(" Director's Cut "), known);
        assert_eq!(
            read("theatrical"),
            Some(("theatrical".to_string(), "Theatrical".to_string()))
        );
        let own = read("Ulysses Cut").unwrap();
        assert_eq!(own.0, "other:ulysses-cut");
        assert_eq!(read(&own.1), Some(own.clone()), "its own words lead back");
        assert_eq!(read("  "), None);
    }
}
