//! What is known of a library's files, and what a reading of its folders changes of it.
//!
//! A file is known by its path. One that got another name keeps its row, by its size and the time
//! it was last written to. A file that is gone leaves, but for those in a folder that could not be
//! read, and but for a folder that is another one than at the last reading and holds none or less
//! than half of its files: a share that is not mounted leaves an empty folder behind.
//!
//! Listing a whole library takes a while, and an import may place a file meanwhile. Where the
//! listing and what is known differ, those folders are looked at once more ([`look_again`]).

use super::facts::{Facts, READER, Unread};
use super::outside::{self, Seen};
use super::walk::{Found, Walk};
use super::{Library, ReadingDeps};
use crate::catalog::defined::HERE;
use crate::catalog::file_releases;
use crate::catalog::folders::{ScanRefusal, trimmed};
use crate::core::model::SINGULARR;
use chrono::{DateTime, NaiveDate, Utc};
use serde::Serialize;
use singularr_sdk::kinds::SubtitleTrack;
use sqlx::types::Json;
use sqlx::{AssertSqlSafe, PgConnection, PgPool};
use std::collections::{BTreeSet, HashMap, HashSet};

/// The rows of one statement.
const ROWS: usize = 1000;
/// The most folders at the top of a library's folder that are looked at again.
const AGAIN: usize = 200;

/// What was read of one of a library's folders.
pub struct Read {
    pub walk: Walk,
    /// Which folder it is on this host.
    pub inode: Option<String>,
}

pub struct Place {
    pub folder: String,
    pub read: Result<Read, String>,
}

/// What a reading changed.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Applied {
    /// The library's files now.
    pub files: usize,
    pub added: usize,
    pub changed: usize,
    pub renamed: usize,
    pub removed: usize,
    /// A file was still being written: another reading takes it.
    pub again: bool,
    /// Why a folder was left as it was.
    pub errors: Vec<String>,
    pub refused: Option<ScanRefusal>,
    /// Every folder was read to its last file.
    pub whole: bool,
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct Known {
    id: i64,
    path: String,
    folder: String,
    size_bytes: i64,
    modified_at: DateTime<Utc>,
    inode: Option<String>,
    season: Option<i32>,
    episodes: Vec<i32>,
    air_date: Option<NaiveDate>,
    edition: Option<String>,
    #[sqlx(json)]
    subtitles: Vec<SubtitleTrack>,
    link: Option<String>,
}

/// A file as it is written.
#[derive(Serialize)]
struct Row<'a> {
    id: Option<i64>,
    path: &'a str,
    folder: &'a str,
    size: i64,
    modified: DateTime<Utc>,
    inode: Option<&'a str>,
    season: Option<i32>,
    episodes: &'a [i32],
    aired: Option<NaiveDate>,
    edition: Option<&'a str>,
    subtitles: &'a [SubtitleTrack],
    link: Option<&'a str>,
    /// It is another file now: what was in it no longer says what is.
    other: bool,
}

impl<'a> Row<'a> {
    fn of(f: &'a Found, known: Option<&'a Known>) -> Row<'a> {
        let e = &f.episode;
        let (mut season, mut episodes, mut aired) = (e.season, e.numbers.as_slice(), e.aired);
        // A name that says nothing takes nothing away.
        if let Some(k) = known
            && season.is_none()
            && episodes.is_empty()
            && (aired.is_none() || aired == k.air_date)
        {
            (season, episodes, aired) = (k.season, k.episodes.as_slice(), k.air_date);
        }
        Row {
            id: known.map(|k| k.id),
            path: &f.path,
            folder: &f.folder,
            size: f.size,
            modified: f.modified,
            inode: f.inode.as_deref(),
            season,
            episodes,
            aired,
            edition: f.edition.as_deref(),
            subtitles: &f.subtitles,
            link: f.link.as_deref(),
            other: known.is_none_or(|k| !same(k, f)),
        }
    }

    fn is(&self, k: &Known) -> bool {
        !self.other
            && self.path == k.path
            && self.folder == k.folder
            && self.inode == k.inode.as_deref()
            && self.season == k.season
            && self.episodes == k.episodes
            && self.aired == k.air_date
            && self.edition == k.edition.as_deref()
            && self.subtitles == k.subtitles
            && self.link == k.link.as_deref()
    }
}

fn same(k: &Known, f: &Found) -> bool {
    k.size_bytes == f.size && k.modified_at == f.modified
}

pub(super) fn within(folder: &str, path: &str) -> bool {
    path.strip_prefix(trimmed(folder))
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Whether so few files where so many are known say that the folder is not the one it was.
fn short(known: usize, found: usize) -> bool {
    (known > 0 && found == 0) || (known >= 20 && found * 2 < known)
}

/// The files a library's media server or manager listed below a folder before its first reading.
async fn listed(conn: &mut PgConnection, library: &str, folder: &str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(AssertSqlSafe(format!(
        "SELECT count(*) FROM copies c
         JOIN linked_server_sections s ON s.library = c.library_id AND s.source = c.engine
         JOIN defined_libraries d ON d.id = s.id
         WHERE d.id = $1 AND starts_with({HERE}, $2)"
    )))
    .bind(library)
    .bind(format!("{}/", trimmed(folder)))
    .fetch_one(conn)
    .await
}

/// The name at the top of a library's folder that a path lies below.
fn top<'a>(folder: &str, path: &'a str) -> Option<&'a str> {
    path.strip_prefix(trimmed(folder))?
        .strip_prefix('/')?
        .split('/')
        .next()
}

/// Look again where a listing of whole folders differs from what is known, now that nobody else
/// writes what is known: a file an import placed, replaced or renamed since the folders were listed
/// is seen as it is. A first reading, and one where more differs than can have changed in a moment,
/// stay as they were listed.
async fn look_again(
    library: &Library,
    stored: &HashMap<String, Option<String>>,
    known: &[Known],
    places: &mut [Place],
) {
    let by_path: HashMap<&str, &Known> = known.iter().map(|k| (k.path.as_str(), k)).collect();
    for place in places {
        let Ok(read) = &mut place.read else {
            continue;
        };
        let mount = library.folders.iter().find(|(_, f)| *f == place.folder);
        let (Some((mount, base)), true) = (mount, stored.contains_key(&place.folder)) else {
            continue;
        };
        let listed: HashSet<&str> = read.walk.files.iter().map(|f| f.path.as_str()).collect();
        let gone = known
            .iter()
            .map(|k| k.path.as_str())
            .filter(|p| !listed.contains(p));
        let other = read
            .walk
            .files
            .iter()
            .filter(|f| by_path.get(f.path.as_str()).is_none_or(|k| !same(k, f)))
            .map(|f| f.path.as_str());
        let tops: BTreeSet<String> = gone
            .chain(other)
            .filter_map(|p| top(base, p))
            .map(String::from)
            .collect();
        if tops.is_empty() || tops.len() > AGAIN {
            continue;
        }
        let (mount, folder, movies, names) =
            (mount.clone(), base.clone(), library.movies(), tops.clone());
        let now = tokio::task::spawn_blocking(move || {
            super::look(&mount, &folder, movies, Some(&names)).map(|(_, read)| read)
        })
        .await
        .unwrap_or_else(|e| Err(e.to_string()));
        match now {
            Ok(now) if now.inode == read.inode => {
                let files = &mut read.walk.files;
                files.retain(|f| top(base, &f.path).is_none_or(|t| !tops.contains(t)));
                files.extend(now.walk.files);
                read.walk.unread.extend(now.walk.unread);
            }
            Ok(_) => place.read = Err(format!("{base} became another folder while it was read")),
            Err(why) => place.read = Err(why),
        }
    }
}

/// Take what was read of a library's folders. `only`: the part that was read.
pub async fn apply(
    deps: &ReadingDeps,
    library: &Library,
    mut places: Vec<Place>,
    only: Option<&super::Only<'_>>,
) -> Result<Applied, sqlx::Error> {
    let mut tx = deps.pool.begin().await?;
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended('singularr.library.files:' || $1, 0))",
    )
    .bind(&library.id)
    .execute(&mut *tx)
    .await?;
    let stored: HashMap<String, Option<String>> = sqlx::query_as::<_, (String, Option<String>)>(
        "SELECT folder, inode FROM library_places WHERE library_id = $1 AND read_at IS NOT NULL",
    )
    .bind(&library.id)
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .collect();
    let known: Vec<Known> = sqlx::query_as(
        "SELECT id, path, folder, size_bytes, modified_at, inode, season, episodes, air_date,
                edition, subtitles, link
         FROM library_files WHERE library_id = $1",
    )
    .bind(&library.id)
    .fetch_all(&mut *tx)
    .await?;
    if only.is_none() {
        look_again(library, &stored, &known, &mut places).await;
    }
    let mut out = Applied {
        whole: true,
        ..Applied::default()
    };
    let mut found: Vec<Found> = Vec::new();
    let mut paths: HashSet<String> = HashSet::new();
    // Below these nothing leaves.
    let mut kept: Vec<String> = Vec::new();
    // The names at the top that were read, as paths.
    let mut tops: Vec<String> = Vec::new();
    // The folders read in part on the same disk as before: a file named there that is gone left.
    let mut same: Vec<String> = Vec::new();
    // The library's folders without a complete reading before this one: what is in them came to
    // be known, not to be there.
    let mut new_places: Vec<String> = Vec::new();
    for place in places {
        let read = match place.read {
            Ok(read) => read,
            Err(why) => {
                out.errors.push(why);
                out.whole = false;
                kept.push(place.folder);
                continue;
            }
        };
        let folder = trimmed(&place.folder);
        let first = !stored.contains_key(&place.folder);
        let now = read.walk.files.len();
        if first {
            new_places.push(folder.to_string());
        }
        if only.is_none() {
            let before = known.iter().filter(|k| within(folder, &k.path)).count();
            let before = if first && before == 0 {
                usize::try_from(listed(&mut tx, &library.id, folder).await?).unwrap_or(0)
            } else {
                before
            };
            let another =
                read.inode.is_none() || stored.get(&place.folder).is_none_or(|i| *i != read.inode);
            if another && short(before, now) {
                out.errors.push(format!(
                    "{folder} holds {now} files where {before} are known: nothing was changed"
                ));
                out.refused.get_or_insert(ScanRefusal {
                    folder: folder.to_string(),
                    known: before as i64,
                    found: now as i64,
                    gone: before.saturating_sub(now) as i64,
                });
                sqlx::query(
                    "INSERT INTO library_places (library_id, folder, refused) VALUES ($1, $2, $3)
                     ON CONFLICT (library_id, folder) DO UPDATE SET refused = EXCLUDED.refused",
                )
                .bind(&library.id)
                .bind(&place.folder)
                .bind(&read.inode)
                .execute(&mut *tx)
                .await?;
                out.whole = false;
                kept.push(place.folder);
                continue;
            }
            sqlx::query(
                "INSERT INTO library_places (library_id, folder, inode, read_at)
                 VALUES ($1, $2, $3, now())
                 ON CONFLICT (library_id, folder) DO UPDATE
                 SET inode = EXCLUDED.inode, read_at = EXCLUDED.read_at, refused = NULL",
            )
            .bind(&library.id)
            .bind(&place.folder)
            .bind(&read.inode)
            .execute(&mut *tx)
            .await?;
            if first {
                let bytes = read.walk.files.iter().map(|f| f.size).sum();
                outside::first(&mut tx, &library.id, folder, now, bytes).await?;
            }
        }
        if read.inode.is_some() && stored.get(&place.folder) == Some(&read.inode) {
            same.push(folder.to_string());
        }
        for name in only.iter().flat_map(|o| &o.tops) {
            let top = super::walk::under(folder, name);
            // A folder that is gone waits for the next reading of all of them, apart from the
            // files named.
            if read.walk.files.iter().any(|f| within(&top, &f.path)) {
                tops.push(top);
            }
        }
        out.whole &= read.walk.unread.is_empty();
        kept.extend(read.walk.unread);
        found.extend(
            read.walk
                .files
                .into_iter()
                .filter(|f| paths.insert(f.path.clone())),
        );
    }
    let first = stored.is_empty();
    let by_path: HashMap<&str, &Known> = known.iter().map(|k| (k.path.as_str(), k)).collect();
    let mut gone: Vec<&Known> = known
        .iter()
        .filter(|k| !paths.contains(&k.path) && !kept.iter().any(|f| within(f, &k.path)))
        .filter(|k| {
            only.is_none_or(|o| {
                tops.iter().any(|t| within(t, &k.path))
                    || (o.files.contains(&k.path) && same.iter().any(|f| within(f, &k.path)))
            })
        })
        .collect();
    let mut add: Vec<Row> = Vec::new();
    let mut change: Vec<Row> = Vec::new();
    let mut moved: Vec<(&Known, &Found)> = Vec::new();
    for f in &found {
        if let Some(k) = by_path.get(f.path.as_str()) {
            let row = Row::of(f, Some(k));
            if row.is(k) {
                continue;
            }
            if row.other && f.fresh {
                out.again = true;
                continue;
            }
            out.changed += 1;
            change.push(row);
            continue;
        }
        if let Some(at) = renamed(&gone, f) {
            let k = gone.swap_remove(at);
            out.renamed += 1;
            moved.push((k, f));
            change.push(Row::of(f, Some(k)));
            continue;
        }
        if f.fresh {
            out.again = true;
            continue;
        }
        out.added += 1;
        add.push(Row::of(f, None));
    }
    // A name goes free before another file takes it.
    out.removed = gone.len();
    let ids: Vec<i64> = gone.iter().map(|k| k.id).collect();
    sqlx::query("DELETE FROM library_files WHERE id = ANY($1)")
        .bind(&ids)
        .execute(&mut *tx)
        .await?;
    write(&mut tx, &library.id, first, &add, &change).await?;
    for (k, f) in &moved {
        if k.folder != f.folder {
            carry(&mut tx, &library.id, &k.folder, &f.folder).await?;
        }
        let title: Option<i64> = sqlx::query_scalar(
            "SELECT title_id FROM copies WHERE engine = $1 AND engine_file_id = $2",
        )
        .bind(SINGULARR)
        .bind(k.id)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(title) = title {
            file_releases::renamed(&mut tx, title, &k.path, &f.path).await?;
        }
    }
    let seen: Vec<Seen<'_>> = add
        .iter()
        .map(|r| (r, "found"))
        // Written to again and as large as before says nothing happened.
        .chain(change.iter().filter(|r| r.other).map(|r| (r, "changed")))
        .filter(|(r, what)| {
            *what == "found" || by_path.get(r.path).is_some_and(|k| k.size_bytes != r.size)
        })
        .map(|(r, what)| Seen {
            what,
            folder: r.folder,
            season: r.season,
            path: r.path,
            to: None,
            size: r.size,
        })
        .chain(moved.iter().map(|(k, f)| Seen {
            what: "renamed",
            folder: &f.folder,
            season: k.season,
            path: &k.path,
            to: Some(&f.path),
            size: f.size,
        }))
        .chain(
            // Those of a folder that is no longer the library's are still where they were.
            gone.iter()
                .filter(|k| library.folders.iter().any(|(_, f)| within(f, &k.path)))
                .map(|k| Seen {
                    what: "gone",
                    folder: &k.folder,
                    season: k.season,
                    path: &k.path,
                    to: None,
                    size: k.size_bytes,
                }),
        )
        .filter(|s| !new_places.iter().any(|p| within(p, s.to.unwrap_or(s.path))))
        .collect();
    outside::note(&mut tx, &library.id, &seen).await?;
    outside::name(&mut tx, &library.id).await?;
    tidy(&mut tx, library).await?;
    if first {
        // A file the catalog knows came when it says; any other, when it was last written to.
        sqlx::query(
            "UPDATE library_files f SET added_at = x.added
             FROM (SELECT n.id, min(c.date_added) AS added
                   FROM library_files n
                   JOIN copies c ON c.size_bytes = n.size_bytes AND c.engine <> $2
                    AND regexp_replace(c.relative_path, '^.*[/\\\\]', '')
                        = regexp_replace(n.path, '^.*/', '')
                   WHERE n.library_id = $1 AND c.date_added IS NOT NULL
                   GROUP BY n.id) x
             WHERE f.id = x.id",
        )
        .bind(&library.id)
        .bind(SINGULARR)
        .execute(&mut *tx)
        .await?;
    }
    let files: i64 = sqlx::query_scalar("SELECT count(*) FROM library_files WHERE library_id = $1")
        .bind(&library.id)
        .fetch_one(&mut *tx)
        .await?;
    out.files = usize::try_from(files).unwrap_or(0);
    deps.journal.check_fence(&mut tx).await?;
    tx.commit().await?;
    Ok(out)
}

/// The file among those gone that this one was: the same size, written to at the same time; of
/// several the one with the same inode.
fn renamed(gone: &[&Known], f: &Found) -> Option<usize> {
    let mut alike = gone.iter().enumerate().filter(|(_, k)| same(k, f));
    let (first, k) = alike.next()?;
    if alike.next().is_none() || (f.inode.is_some() && k.inode == f.inode) {
        return Some(first);
    }
    f.inode.as_ref()?;
    gone.iter().position(|k| same(k, f) && k.inode == f.inode)
}

async fn write(
    conn: &mut PgConnection,
    library: &str,
    first: bool,
    add: &[Row<'_>],
    change: &[Row<'_>],
) -> Result<(), sqlx::Error> {
    const COLUMNS: &str = "id bigint, path text, folder text, size bigint, modified timestamptz,
        inode text, season int, episodes int[], aired date, edition text, subtitles jsonb,
        link text, other boolean";
    // Two files may have changed their names with each other.
    let ids: Vec<i64> = change.iter().filter_map(|r| r.id).collect();
    sqlx::query("UPDATE library_files SET path = '/' || id WHERE id = ANY($1)")
        .bind(&ids)
        .execute(&mut *conn)
        .await?;
    for some in change.chunks(ROWS) {
        sqlx::query(AssertSqlSafe(format!(
            "UPDATE library_files f SET path = x.path, folder = x.folder, size_bytes = x.size,
                    modified_at = x.modified, inode = x.inode, season = x.season,
                    episodes = x.episodes, air_date = x.aired, edition = x.edition,
                    subtitles = x.subtitles, link = x.link,
                    reader = CASE WHEN x.other THEN 0 ELSE f.reader END,
                    tried_at = CASE WHEN x.other THEN NULL ELSE f.tried_at END,
                    problem = CASE WHEN x.other THEN NULL ELSE f.problem END
             FROM jsonb_to_recordset($1) AS x({COLUMNS}) WHERE f.id = x.id"
        )))
        .bind(Json(some))
        .execute(&mut *conn)
        .await?;
    }
    for some in add.chunks(ROWS) {
        sqlx::query(AssertSqlSafe(format!(
            "INSERT INTO library_files (library_id, path, folder, size_bytes, modified_at, inode,
                    season, episodes, air_date, edition, subtitles, link, added_at)
             SELECT $2, x.path, x.folder, x.size, x.modified, x.inode, x.season, x.episodes,
                    x.aired, x.edition, x.subtitles, x.link,
                    CASE WHEN $3 THEN least(x.modified, now()) ELSE now() END
             FROM jsonb_to_recordset($1) AS x({COLUMNS})"
        )))
        .bind(Json(some))
        .bind(library)
        .bind(first)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// A folder got another name: its title goes with it. The owner's word stays that; any other one
/// holds until the new name says something else.
async fn carry(
    conn: &mut PgConnection,
    library: &str,
    from: &str,
    to: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO library_folders (library_id, folder, tmdb_id, tvdb_id, imdb_id, title, year,
                                      named_by, set_by)
         SELECT library_id, $3, tmdb_id, tvdb_id, imdb_id, title, year,
                CASE WHEN named_by = 'owner' THEN named_by ELSE 'catalog' END, set_by
         FROM library_folders
         WHERE library_id = $1 AND folder = $2 AND named_by IS NOT NULL
         ON CONFLICT (library_id, folder) DO NOTHING",
    )
    .bind(library)
    .bind(from)
    .bind(to)
    .execute(conn)
    .await
    .map(|_| ())
}

/// The folders follow the files, and the places the definition.
async fn tidy(conn: &mut PgConnection, library: &Library) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO library_folders (library_id, folder)
         SELECT DISTINCT library_id, folder FROM library_files WHERE library_id = $1
         ON CONFLICT (library_id, folder) DO NOTHING",
    )
    .bind(&library.id)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "DELETE FROM library_folders l
         WHERE l.library_id = $1 AND l.named_by IS DISTINCT FROM 'owner'
           AND NOT EXISTS (SELECT FROM library_files f
                           WHERE f.library_id = l.library_id AND f.folder = l.folder)",
    )
    .bind(&library.id)
    .execute(&mut *conn)
    .await?;
    let folders: Vec<&str> = library.folders.iter().map(|(_, f)| f.as_str()).collect();
    sqlx::query("DELETE FROM library_places WHERE library_id = $1 AND NOT (folder = ANY($2))")
        .bind(&library.id)
        .bind(&folders)
        .execute(&mut *conn)
        .await
        .map(|_| ())
}

/// A file to open.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Due {
    pub id: i64,
    pub path: String,
    size_bytes: i64,
    modified_at: DateTime<Utc>,
}

/// Files not read since they changed, or read by an older reader; one the machine failed to read,
/// an hour later. Below the folders `$2`, those that were read.
const DUE: &str = "library_id = $1 AND reader < $3
    AND (tried_at IS NULL OR tried_at < now() - interval '1 hour')
    AND EXISTS (SELECT FROM unnest($2::text[]) b WHERE starts_with(path, b || '/'))";

pub async fn due(
    pool: &PgPool,
    library: &str,
    folders: &[String],
    limit: i64,
) -> Result<Vec<Due>, sqlx::Error> {
    sqlx::query_as(AssertSqlSafe(format!(
        "SELECT id, path, size_bytes, modified_at FROM library_files WHERE {DUE}
         ORDER BY facts IS NOT NULL, added_at DESC, id LIMIT $4"
    )))
    .bind(library)
    .bind(folders)
    .bind(READER)
    .bind(limit)
    .fetch_all(pool)
    .await
}

pub async fn left(pool: &PgPool, library: &str, folders: &[String]) -> Result<usize, sqlx::Error> {
    let n: i64 = sqlx::query_scalar(AssertSqlSafe(format!(
        "SELECT count(*) FROM library_files WHERE {DUE}"
    )))
    .bind(library)
    .bind(folders)
    .bind(READER)
    .fetch_one(pool)
    .await?;
    Ok(usize::try_from(n).unwrap_or(0))
}

/// Keep what the files gave, of those still as they were when they were opened.
pub async fn keep(
    deps: &ReadingDeps,
    read: &[(&Due, Result<Facts, Unread>)],
) -> Result<(), sqlx::Error> {
    let mut tx = deps.pool.begin().await?;
    for (f, got) in read {
        let (facts, problem, reader) = match got {
            Ok(facts) => (Some(Json(facts)), None, READER),
            Err(Unread::File(why)) => (None, Some(why.as_str()), READER),
            Err(Unread::Later(why)) => (None, Some(why.as_str()), 0),
        };
        sqlx::query(
            "UPDATE library_files SET facts = CASE WHEN $5 > 0 THEN $4 ELSE facts END,
                    problem = $6, reader = $5, tried_at = now()
             WHERE id = $1 AND size_bytes = $2 AND modified_at = $3",
        )
        .bind(f.id)
        .bind(f.size_bytes)
        .bind(f.modified_at)
        .bind(facts)
        .bind(reader)
        .bind(problem.map(|p| p.chars().take(300).collect::<String>()))
        .execute(&mut *tx)
        .await?;
    }
    deps.journal.check_fence(&mut tx).await?;
    tx.commit().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_that_lost_its_files_is_told_from_one_that_is_not_there() {
        assert!(short(1, 0));
        assert!(short(40, 19));
        assert!(!short(40, 20));
        assert!(!short(19, 1));
        assert!(!short(0, 0));
    }

    #[test]
    fn a_path_lies_within_a_folder_and_not_beside_it() {
        assert!(within("/m/Orbit", "/m/Orbit/a.mkv"));
        assert!(within("/m/Orbit/", "/m/Orbit"));
        assert!(!within("/m/Orbit", "/m/Orbit Two/a.mkv"));
    }
}
