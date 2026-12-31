//! The editions of a movie a Native library wants (0154, #732), by library and TMDB id. None: any
//! edition will do. Each is missing, searched and upgraded by itself (`acquire::wanted::parts`),
//! and none takes another's place. Files of other editions stay; nothing better is looked for.
//! Each can have a quality profile of its own (0166, #793), in place of the title's.
//!
//! A named edition that comes in goes on the list by itself ([`came`], [`brought`]): once its file
//! is lost, the library looks for that edition again and not for any other.
use crate::acquire::schedule;
use serde::Serialize;
use singularr_core::edition::{EditionList, OTHER};
use sqlx::{PgConnection, PgExecutor};
use std::collections::BTreeMap;

/// The most editions one movie can want in a library.
pub const MOST: usize = 12;

/// The longest name of an edition the list does not know.
const LONGEST: usize = 60;
pub const UNNAMED: &str = "Name each edition in up to 60 letters and digits.";

/// An edition by its key and the words it is named by, and the quality profile it is wanted in.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, sqlx::FromRow)]
pub struct Cut {
    pub key: String,
    pub label: String,
    /// Its own quality profile. None: the title's, else the library's.
    #[sqlx(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
}

impl Cut {
    pub fn of(key: impl Into<String>, label: impl Into<String>) -> Cut {
        Cut {
            key: key.into(),
            label: label.into(),
            profile: None,
        }
    }

    /// The edition a key, a name or an alias stands for; one the list does not know keeps the words
    /// it was named by. None: the text names nothing.
    pub fn read(editions: &EditionList, text: &str) -> Option<Cut> {
        let read = editions.read_text(text)?;
        Some(Cut::of(read.key, read.label))
    }

    /// The edition a person names, as [`read`](Cut::read) has it. One of its own is not named by its
    /// key, and its name has an end.
    pub fn named(editions: &EditionList, text: &str) -> Option<Cut> {
        if text.trim().starts_with(OTHER) || text.chars().count() > LONGEST {
            return None;
        }
        Cut::read(editions, text)
    }

    /// The ways a grab, an import or a replacement kept it: its label or its key, in lower case.
    pub fn names(&self) -> Vec<String> {
        vec![self.label.trim().to_lowercase(), self.key.clone()]
    }
}

/// How many minutes longer (or shorter, below zero) a file runs than its movie is listed with, when
/// it is likely another edition than the one listed. A listed time is a round number, and a source
/// at 25 frames a second (PAL) runs 4 % shorter.
pub fn off_by(file: f64, listed: f64) -> Option<i32> {
    let longer = file - listed >= 4.0 && file > listed * 1.03;
    let shorter = listed - file >= 6.0 && listed > file * 1.06;
    (listed > 0.0 && (longer || shorter)).then(|| (file - listed).round() as i32)
}

/// [`off_by`] as SQL, over a copy `c` and its movie `t`: a file whose edition nobody says and whose
/// length is not the listed one.
pub const UNLIKE_LISTED: &str = "(NOT c.edition_marked AND t.runtime_minutes>0
    AND CASE WHEN c.media_info->>'runTime' ~ '^[0-9]{1,3}:[0-9]{2}:[0-9]{2}$' THEN
        (SELECT (m-t.runtime_minutes>=4 AND m>t.runtime_minutes*1.03)
             OR (t.runtime_minutes-m>=6 AND t.runtime_minutes>m*1.06)
         FROM (SELECT extract(epoch FROM (c.media_info->>'runTime')::interval)/60 AS m) x)
        ELSE false END)";

/// The editions a library wants of a movie. Empty: any.
pub async fn of(
    conn: impl PgExecutor<'_>,
    library: &str,
    tmdb: i64,
) -> Result<Vec<Cut>, sqlx::Error> {
    sqlx::query_as(
        "SELECT key,label,profile FROM native_title_editions WHERE library_id=$1 AND tmdb_id=$2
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
    let rows: Vec<(i64, String, String, Option<String>)> = sqlx::query_as(
        "SELECT tmdb_id,key,label,profile FROM native_title_editions
         WHERE library_id=$1 AND tmdb_id=ANY($2) ORDER BY tmdb_id,key",
    )
    .bind(library)
    .bind(ids)
    .fetch_all(conn)
    .await?;
    let mut out: BTreeMap<i64, Vec<Cut>> = BTreeMap::new();
    for (tmdb, key, label, profile) in rows {
        let cut = Cut {
            key,
            label,
            profile,
        };
        out.entry(tmdb).or_default().push(cut);
    }
    Ok(out)
}

/// The quality profile an edition has of its own in a library.
pub async fn profile(
    conn: impl PgExecutor<'_>,
    library: &str,
    tmdb: i64,
    key: &str,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT profile FROM native_title_editions
         WHERE library_id=$1 AND tmdb_id=$2 AND key=$3 AND profile IS NOT NULL",
    )
    .bind(library)
    .bind(tmdb)
    .bind(key)
    .fetch_optional(conn)
    .await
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

/// The edition a library's file is taken for although its length is not the listed one
/// ([`off_by`]), and by how many minutes.
pub async fn unlike_listed(
    conn: impl PgExecutor<'_>,
    library: &str,
    tmdb: i64,
) -> Result<Option<(String, i32)>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT c.edition_key,round(extract(epoch FROM (c.media_info->>'runTime')::interval)/60
                                    -t.runtime_minutes)::int
         FROM copies c JOIN titles t ON t.id=c.title_id AND t.kind='movie' AND t.tmdb_id=$2
         WHERE c.library_id IN (SELECT library FROM defined_plex_sections WHERE id=$1)
           AND {UNLIKE_LISTED} ORDER BY c.id LIMIT 1"
    )))
    .bind(library)
    .bind(tmdb)
    .fetch_optional(conn)
    .await
}

/// Whether a library wants or holds another edition of a movie than this one.
pub async fn beside(
    conn: &mut PgConnection,
    library: &str,
    tmdb: i64,
    key: &str,
) -> Result<bool, sqlx::Error> {
    let mut cuts = of(&mut *conn, library, tmdb).await?;
    cuts.extend(held(conn, library, tmdb).await?);
    Ok(cuts.iter().any(|c| c.key != key))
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

/// Want these editions of a movie in place of those wanted before, none for any, each in the
/// quality profile it names. The library's search reads the movie again, and what was collected is
/// judged once more when a profile changed. What was wanted before, or None when nothing changed.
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
    let mut keys = Vec::with_capacity(after.len());
    let mut labels = Vec::with_capacity(after.len());
    let mut profiles = Vec::with_capacity(after.len());
    for cut in after {
        keys.push(cut.key);
        labels.push(cut.label);
        profiles.push(cut.profile);
    }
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
        "INSERT INTO native_title_editions AS e (library_id,tmdb_id,key,label,profile,set_by)
         SELECT $1,$2,w.key,w.label,w.profile,$6
           FROM unnest($3::text[],$4::text[],$5::text[]) AS w(key,label,profile)
         ON CONFLICT(library_id,tmdb_id,key) DO UPDATE SET label=excluded.label,
            profile=excluded.profile,set_by=excluded.set_by,set_at=now()
         WHERE (e.label,e.profile) IS DISTINCT FROM (excluded.label,excluded.profile)",
    )
    .bind(library)
    .bind(tmdb)
    .bind(&keys)
    .bind(&labels)
    .bind(&profiles)
    .bind(actor)
    .execute(&mut *conn)
    .await?;
    let was = |key: &str| before.iter().find(|c| c.key == key);
    if keys
        .iter()
        .zip(&profiles)
        .any(|(key, profile)| was(key).map(|c| &c.profile) != Some(profile))
    {
        sqlx::query(
            "UPDATE native_search_checks SET collected_due=true
             WHERE library_id=$1 AND tmdb_id=$2 AND wanted",
        )
        .bind(library)
        .bind(tmdb)
        .execute(&mut *conn)
        .await?;
    }
    schedule::title_due(conn, library, tmdb).await?;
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
    match wanted.iter_mut().find(|c| c.key == cut.key) {
        Some(kept) => kept.profile = cut.profile.clone().or(kept.profile.take()),
        None => wanted.push(cut.clone()),
    }
    wanted.sort();
    Ok(set(conn, library, tmdb, &wanted, actor)
        .await?
        .map(|before| (before, wanted)))
}

/// A file of an edition came into the library beside what it held. The edition is wanted from now
/// on, with those held: a named one that is lost is looked for by its name. A movie held in the
/// default edition alone (`standard`) goes on wanting any. What was wanted before and is now, or None when it
/// stays as it was.
pub async fn came(
    conn: &mut PgConnection,
    library: &str,
    tmdb: i64,
    cut: &Cut,
    standard: &str,
    actor: &str,
) -> Result<Option<(Vec<Cut>, Vec<Cut>)>, sqlx::Error> {
    if !kept(&mut *conn, library, tmdb).await? {
        return Ok(None);
    }
    if cut.key == standard && of(&mut *conn, library, tmdb).await?.is_empty() {
        let held = held(&mut *conn, library, tmdb).await?;
        if held.iter().all(|c| c.key == standard) {
            return Ok(None);
        }
    }
    add(conn, library, tmdb, cut, actor).await
}

/// The same for the movies a manager hands over: each held in a named edition is wanted in the
/// editions it is held in, by the manager's files and the library's own. A file both know is of the
/// edition the library read: the manager may have lost its name. One with a list keeps it.
pub async fn brought(
    conn: &mut PgConnection,
    library: &str,
    manager: &str,
    ids: &[i64],
    standard: &str,
    actor: &str,
) -> Result<u64, sqlx::Error> {
    Ok(sqlx::query(
        "WITH files AS (
             SELECT t.tmdb_id,c.edition_key AS key,c.edition_label AS label,
                    c.edition_marked AS marked,
                    regexp_replace(c.relative_path,'^.*[/\\\\]','') AS name,
                    c.library_id IN (SELECT library FROM defined_plex_sections WHERE id=$1) AS own
             FROM copies c JOIN titles t ON t.id=c.title_id AND t.kind='movie'
             WHERE t.tmdb_id=ANY($2) AND c.edition_key<>'' AND c.edition_label<>''
               AND (c.engine=$3 OR c.library_id IN
                    (SELECT library FROM defined_plex_sections WHERE id=$1))),
         held AS (
             SELECT f.tmdb_id,f.key,min(f.label) AS label,bool_or(f.marked) AS marked
             FROM files f
             WHERE f.own OR NOT EXISTS (SELECT FROM files o WHERE o.own AND o.tmdb_id=f.tmdb_id
                                        AND o.name=f.name)
             GROUP BY f.tmdb_id,f.key)
         INSERT INTO native_title_editions (library_id,tmdb_id,key,label,set_by)
         SELECT $1,h.tmdb_id,h.key,h.label,$5 FROM held h
         WHERE EXISTS (SELECT FROM held n WHERE n.tmdb_id=h.tmdb_id AND n.marked AND n.key<>$4)
           AND EXISTS (SELECT FROM native_monitoring m WHERE m.library_id=$1 AND m.kind='movie'
                       AND m.tmdb_id=h.tmdb_id)
           AND NOT EXISTS (SELECT FROM native_title_editions e WHERE e.library_id=$1
                           AND e.tmdb_id=h.tmdb_id)",
    )
    .bind(library)
    .bind(ids)
    .bind(manager)
    .bind(standard)
    .bind(actor)
    .execute(conn)
    .await?
    .rows_affected())
}

/// The owner said that a file (`name`) is of another edition than it was taken for: the list
/// follows. The edition it was taken for stays wanted when another file is of it, or when both
/// were asked for.
pub async fn corrected(
    conn: &mut PgConnection,
    library: &str,
    tmdb: i64,
    (name, from): (&str, &str),
    to: &Cut,
    standard: &str,
    actor: &str,
) -> Result<Option<(Vec<Cut>, Vec<Cut>)>, sqlx::Error> {
    if from == to.key || !kept(&mut *conn, library, tmdb).await? {
        return Ok(None);
    }
    let wanted = of(&mut *conn, library, tmdb).await?;
    let others: Vec<Cut> = sqlx::query_as(
        "SELECT c.edition_key AS key,min(c.edition_label) AS label
         FROM copies c JOIN titles t ON t.id=c.title_id AND t.kind='movie' AND t.tmdb_id=$2
         WHERE c.library_id IN (SELECT library FROM defined_plex_sections WHERE id=$1)
           AND regexp_replace(c.relative_path,'^.*[/\\\\]','')<>$3
         GROUP BY c.edition_key",
    )
    .bind(library)
    .bind(tmdb)
    .bind(name)
    .fetch_all(&mut *conn)
    .await?;
    let still = others.iter().any(|c| c.key == from);
    let mut after = if wanted.is_empty() {
        others
    } else {
        wanted.clone()
    };
    if !after.iter().any(|c| c.key == to.key) {
        let old = after.iter().position(|c| c.key == from).filter(|_| !still);
        let profile = old.and_then(|at| after.remove(at).profile);
        after.push(Cut {
            profile,
            ..to.clone()
        });
    }
    if after
        .iter()
        .all(|c| c.key == standard && c.profile.is_none())
    {
        after.clear();
    }
    after.sort();
    Ok(set(conn, library, tmdb, &after, actor)
        .await?
        .map(|before| (before, after)))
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
    fn a_length_far_from_the_listed_one_is_told_and_pal_is_not() {
        assert_eq!(off_by(194.0, 144.0), Some(50));
        assert_eq!(off_by(121.0, 117.0), Some(4));
        assert_eq!(off_by(100.0, 117.0), Some(-17));
        for near in [120.0, 117.4, 112.3, 111.5] {
            assert_eq!(off_by(near, 117.0), None, "{near}");
        }
        assert_eq!(off_by(90.0, 0.0), None);
    }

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
