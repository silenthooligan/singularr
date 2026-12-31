//! Which title a folder holds. The owner's word comes first, then an import of Singularr's own, an
//! id in the folder's or a file's name, the manager that holds the same file, the name and the year
//! in the catalog, what the catalog said of the file before, and TMDB, asked by name and year. Each
//! has to name one title and no second one. A folder nothing names keeps why ([`NO_NAME`] and the
//! others), and is asked again after a week.

use super::names::{self, Says};
use super::{Library, ReadingDeps};
use crate::catalog::model::TitleKind;
use crate::catalog::numbers;
use crate::core::error::{AppError, AppResult};
use crate::core::model::SINGULARR;
use crate::metadata::numbers::{Known, identify};
use crate::metadata::service::ProviderSet;
use singularr_core::decision::title_key;
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap, HashSet};
use tokio::time::Instant;

pub const NO_NAME: &str = "Its name gives no title";
pub const NO_YEAR: &str = "Its name gives no year";
pub const NONE_FOUND: &str = "TMDB has no title of this name";
pub const SEVERAL: &str = "Several titles have this name";
pub const NO_ANSWER: &str = "TMDB did not answer";

/// The folders one run asks TMDB for, how many at a time, and after how many failures it stops.
const ASKED: usize = 3000;
const AT_ONCE: usize = 6;
const REFUSED: usize = 4;

/// How a library's folders stand after a run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Naming {
    /// Not asked yet.
    pub pending: usize,
    pub unnamed: usize,
}

/// A folder that has no title yet, or one another name may correct.
#[derive(Debug, sqlx::FromRow)]
struct Unit {
    folder: String,
    /// It has a title: the one of the folder its files came from.
    held: bool,
    /// Its files, by path.
    paths: Vec<String>,
    /// TMDB may be asked.
    due: bool,
}

/// A title of the catalog.
#[derive(Debug, Clone, sqlx::FromRow)]
struct Title {
    id: i64,
    tmdb_id: Option<i64>,
    tvdb_id: Option<i64>,
    imdb_id: Option<String>,
    title: String,
    year: Option<i32>,
}

struct Catalog {
    all: Vec<Title>,
    names: HashMap<String, Vec<usize>>,
}

impl Catalog {
    async fn read(pool: &PgPool, kind: TitleKind) -> Result<Catalog, sqlx::Error> {
        let all: Vec<Title> = sqlx::query_as(
            "SELECT id, tmdb_id, tvdb_id, imdb_id, title, year FROM titles
             WHERE kind = $1 AND (tmdb_id IS NOT NULL OR tvdb_id IS NOT NULL OR imdb_id IS NOT NULL)
             ORDER BY id",
        )
        .bind(kind.as_str())
        .fetch_all(pool)
        .await?;
        Ok(Catalog::of(all))
    }

    fn of(all: Vec<Title>) -> Catalog {
        let mut names: HashMap<String, Vec<usize>> = HashMap::new();
        for (at, t) in all.iter().enumerate() {
            names.entry(title_key(&t.title)).or_default().push(at);
        }
        Catalog { all, names }
    }

    fn by_id(&self, says: &Says) -> Option<&Title> {
        let of = |t: &&Title| {
            (says.tmdb.is_some() && t.tmdb_id == says.tmdb)
                || (says.tvdb.is_some() && t.tvdb_id == says.tvdb)
                || (says.imdb.is_some() && t.imdb_id == says.imdb)
        };
        let mut found = self.all.iter().filter(of);
        found.next().filter(|_| found.next().is_none())
    }

    /// The one title of the name and the year, or of a year beside it. A show may be known by its
    /// name alone.
    fn by_name(&self, says: &Says, movies: bool) -> Option<&Title> {
        let key = title_key(says.title.as_deref()?);
        let same: Vec<&Title> = self
            .names
            .get(&key)
            .filter(|_| !key.is_empty())?
            .iter()
            .map(|at| &self.all[*at])
            .collect();
        let one = |of: Vec<&Title>| -> Option<Title> { (of.len() == 1).then(|| of[0].clone()) };
        let Some(year) = says.year else {
            return (!movies && same.len() == 1).then(|| same[0]);
        };
        for by in [0, 1] {
            let near: Vec<&Title> = same
                .iter()
                .copied()
                .filter(|t| t.year.is_some_and(|y| (y - year).abs() == by))
                .collect();
            if !near.is_empty() {
                let id = one(near)?.id;
                return self.all.iter().find(|t| t.id == id);
            }
        }
        None
    }
}

/// A title a folder was given.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Named {
    tmdb: Option<i64>,
    tvdb: Option<i64>,
    imdb: Option<String>,
    title: String,
    year: Option<i32>,
    by: &'static str,
}

impl Title {
    fn named(&self, by: &'static str) -> Named {
        Named {
            tmdb: self.tmdb_id,
            tvdb: self.tvdb_id,
            imdb: self.imdb_id.clone(),
            title: self.title.clone(),
            year: self.year,
            by,
        }
    }
}

/// What the names of a folder and of its files say, the folder first.
fn said(unit: &Unit, movies: bool) -> Vec<Says> {
    let last = |path: &str| path.rsplit('/').next().unwrap_or(path).to_string();
    let stem = |name: String| {
        name.rsplit_once('.')
            .map(|(stem, _)| stem.to_string())
            .unwrap_or(name)
    };
    // A file at the library's top is its own folder.
    let file = unit.paths.contains(&unit.folder);
    let folder = last(&unit.folder);
    let folder = if file { stem(folder) } else { folder };
    let mut out = vec![if movies {
        names::says(&folder)
    } else {
        names::says_show(&folder)
    }];
    if movies {
        out.extend(unit.paths.iter().map(|p| names::says(&stem(last(p)))));
    }
    out
}

/// Give every folder that has none its title.
pub async fn name(
    deps: &ReadingDeps,
    library: &Library,
    until: Instant,
) -> Result<Naming, sqlx::Error> {
    let pool = &deps.pool;
    imported(pool, library).await?;
    let units: Vec<Unit> = sqlx::query_as(
        "SELECT l.folder, l.named_by IS NOT NULL AS held,
                l.asked_at IS NULL OR l.asked_at < now() - interval '7 days' AS due,
                ARRAY(SELECT f.path FROM library_files f
                      WHERE f.library_id = l.library_id AND f.folder = l.folder
                      ORDER BY f.path) AS paths
         FROM library_folders l
         WHERE l.library_id = $1
           AND (l.named_by IS NULL OR (l.named_by = 'catalog' AND l.asked_at IS NULL))
         ORDER BY l.folder",
    )
    .bind(&library.id)
    .fetch_all(pool)
    .await?;
    if !units.is_empty() {
        let movies = library.movies();
        let catalog = Catalog::read(pool, library.kind).await?;
        let managers = managers(pool, library).await?;
        let before = before(pool, library).await?;
        let of = |id: Option<&i64>| id.and_then(|id| catalog.all.iter().find(|t| t.id == *id));
        let mut asked: Vec<(&Unit, Says)> = Vec::new();
        let mut ids: Vec<(&Unit, Says)> = Vec::new();
        for unit in &units {
            let said = said(unit, movies);
            let id = said.iter().find(|s| s.id());
            let known = id
                .and_then(|s| catalog.by_id(s))
                .map(|t| t.named("id"))
                .or_else(|| {
                    // An id the catalog does not know is asked for below.
                    if id.is_some() {
                        return None;
                    }
                    let named = said.iter().find_map(|s| catalog.by_name(s, movies));
                    of(managers.get(&unit.folder))
                        .map(|t| t.named("manager"))
                        .or_else(|| named.map(|t| t.named("name")))
                        .or_else(|| of(before.get(&unit.folder)).map(|t| t.named("catalog")))
                });
            if let Some(named) = known {
                save(pool, library, &unit.folder, &named).await?;
            } else if unit.held {
                settled(pool, library, &unit.folder).await?;
            } else if let Some(s) = id {
                if unit.due {
                    ids.push((unit, s.clone()));
                }
            } else if unit.due {
                match searchable(&said, movies) {
                    Ok(s) => asked.push((unit, s)),
                    Err(why) => problem(pool, library, &unit.folder, why, true).await?,
                }
            }
        }
        ids.append(&mut asked);
        ask(deps, library, &ids, until).await?;
    }
    if !library.movies() {
        episodes(pool, library).await?;
    }
    let (pending, unnamed): (i64, i64) = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE asked_at IS NULL AND problem IS NULL), count(*)
         FROM library_folders WHERE library_id = $1 AND named_by IS NULL",
    )
    .bind(&library.id)
    .fetch_one(pool)
    .await?;
    let of = |n: i64| usize::try_from(n).unwrap_or(0);
    Ok(Naming {
        pending: of(pending),
        unnamed: of(unnamed),
    })
}

/// The name to ask TMDB for: a movie's with its year.
fn searchable(said: &[Says], movies: bool) -> Result<Says, &'static str> {
    let named: Vec<&Says> = said.iter().filter(|s| s.title.is_some()).collect();
    let with_year = named.iter().find(|s| s.year.is_some());
    match (with_year, named.first()) {
        (Some(s), _) => Ok((*s).clone()),
        (None, Some(s)) if !movies => Ok((*s).clone()),
        (None, Some(_)) => Err(NO_YEAR),
        (None, None) => Err(NO_NAME),
    }
}

/// Ask TMDB for the folders the catalog does not know.
async fn ask(
    deps: &ReadingDeps,
    library: &Library,
    units: &[(&Unit, Says)],
    until: Instant,
) -> Result<(), sqlx::Error> {
    let mut refused = 0;
    for some in units[..units.len().min(ASKED)].chunks(AT_ONCE) {
        if Instant::now() >= until {
            return Ok(());
        }
        let answers = some.iter().map(|(unit, says)| async move {
            let answer = match seasons(&deps.pool, library, &unit.folder).await {
                Ok(seasons) => found(&deps.pool, &deps.metadata, library.kind, says, seasons).await,
                Err(e) => Err(e.into()),
            };
            (unit, answer)
        });
        for (unit, answer) in futures::future::join_all(answers).await {
            match answer {
                Ok(Ok(named)) => save(&deps.pool, library, &unit.folder, &named).await?,
                Ok(Err(why)) => problem(&deps.pool, library, &unit.folder, why, true).await?,
                Err(AppError::Db(e)) => return Err(e),
                Err(e) => {
                    tracing::debug!(folder = %unit.folder, error = %e, "TMDB did not name a folder");
                    refused += 1;
                }
            }
        }
        if refused >= REFUSED {
            break;
        }
    }
    if refused > 0 {
        // Asked again at the next run; until then nothing waits for them.
        for (unit, _) in units {
            problem(&deps.pool, library, &unit.folder, NO_ANSWER, false).await?;
        }
    }
    Ok(())
}

/// The regular seasons a folder's files are of, with how many episodes. A movie has none.
async fn seasons(
    pool: &PgPool,
    library: &Library,
    folder: &str,
) -> Result<BTreeMap<i32, usize>, sqlx::Error> {
    if library.movies() {
        return Ok(BTreeMap::new());
    }
    let rows: Vec<(i32, i64)> = sqlx::query_as(
        "SELECT f.season, count(DISTINCT e.n) FROM library_files f
         CROSS JOIN LATERAL unnest(f.episodes) AS e(n)
         WHERE f.library_id = $1 AND f.folder = $2 AND f.season > 0 GROUP BY 1",
    )
    .bind(&library.id)
    .bind(folder)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(n, count)| (n, usize::try_from(count).unwrap_or(0)))
        .collect())
}

/// The title a source has for what a folder says, or why there is none.
async fn found(
    pool: &PgPool,
    metadata: &ProviderSet,
    kind: TitleKind,
    says: &Says,
    seasons: BTreeMap<i32, usize>,
) -> AppResult<Result<Named, &'static str>> {
    let records = metadata.records(pool);
    let show = kind == TitleKind::Show;
    let tvdb = says.tvdb.filter(|_| show);
    let mut conn = pool.acquire().await?;
    let mut tmdb = numbers::of(&mut conn, kind.as_str(), says.tmdb, tvdb).await?;
    drop(conn);
    let mut by = "id";
    let gone = match tmdb {
        Some(id) if tvdb.is_some() || says.imdb.is_some() => {
            records.for_catalog(kind, id, false).await?.is_none()
        }
        _ => tmdb.is_none(),
    };
    if gone && (tvdb.is_some() || says.imdb.is_some()) {
        let known = Known {
            show,
            tvdb,
            imdb: says.imdb.clone(),
            title: says.title.clone().unwrap_or_default(),
            year: says.year,
            seasons,
        };
        let settled = identify(metadata, &known)
            .await
            .map_err(|e| AppError::Upstream(e.to_string()))?;
        tmdb = settled.map(|s| s.number);
        if let Some(s) = settled {
            let mut conn = pool.acquire().await?;
            numbers::stands_in(&mut conn, kind.as_str(), tvdb, s).await?;
            if s.by == "name" {
                by = "search";
            }
        }
    }
    if tmdb.is_none() {
        by = "search";
        let Some(name) = &says.title else {
            return Ok(Err(NO_NAME));
        };
        if kind == TitleKind::Movie && says.year.is_none() {
            return Ok(Err(NO_YEAR));
        }
        let found = records.called(kind, name, says.year).await?;
        tmdb = match found.as_slice() {
            [] => return Ok(Err(NONE_FOUND)),
            [one] => Some(one.tmdb),
            _ => return Ok(Err(SEVERAL)),
        };
    }
    let Some(id) = tmdb else {
        return Ok(Err(NONE_FOUND));
    };
    let Some(record) = records.for_catalog(kind, id, false).await? else {
        return Ok(Err(NONE_FOUND));
    };
    Ok(Ok(Named {
        tmdb: Some(id),
        tvdb: record.tvdb.or(says.tvdb),
        imdb: record.imdb.or_else(|| says.imdb.clone()),
        title: record.title,
        year: record.year,
        by,
    }))
}

/// A title for files that are no library's yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggested {
    pub tmdb: i64,
    pub title: String,
    pub year: Option<i32>,
}

/// The title of each group of files, by what the names of its files and folders say: the catalog's,
/// else TMDB's, asked until `until`. Or why there is none.
pub async fn suggest(
    pool: &PgPool,
    metadata: &ProviderSet,
    kind: TitleKind,
    groups: &[Vec<Says>],
    until: Instant,
) -> Result<Vec<Result<Suggested, &'static str>>, sqlx::Error> {
    if groups.is_empty() {
        return Ok(Vec::new());
    }
    let movies = kind == TitleKind::Movie;
    let catalog = Catalog::read(pool, kind).await?;
    let title = |t: &Title| {
        t.tmdb_id.map(|tmdb| Suggested {
            tmdb,
            title: t.title.clone(),
            year: t.year,
        })
    };
    let mut out = Vec::new();
    let mut ask: Vec<(usize, Says)> = Vec::new();
    for (at, said) in groups.iter().enumerate() {
        let id = said.iter().find(|s| s.id());
        let known = match id {
            Some(s) => catalog.by_id(s),
            None => said.iter().find_map(|s| catalog.by_name(s, movies)),
        };
        out.push(match known.and_then(title) {
            Some(known) => Ok(known),
            None => match id.cloned().map_or_else(|| searchable(said, movies), Ok) {
                Ok(says) => {
                    ask.push((at, says));
                    Err(NO_ANSWER)
                }
                Err(why) => Err(why),
            },
        });
    }
    let mut refused = 0;
    for some in ask.chunks(AT_ONCE) {
        if refused >= REFUSED || Instant::now() >= until {
            break;
        }
        let answers = some.iter().map(|(at, says)| async move {
            let answer = found(pool, metadata, kind, says, BTreeMap::new()).await;
            (*at, answer)
        });
        for (at, answer) in futures::future::join_all(answers).await {
            match answer {
                Ok(Ok(named)) => {
                    out[at] = named.tmdb.ok_or(NONE_FOUND).map(|tmdb| Suggested {
                        tmdb,
                        title: named.title,
                        year: named.year,
                    });
                }
                Ok(Err(why)) => out[at] = Err(why),
                Err(AppError::Db(e)) => return Err(e),
                Err(_) => refused += 1,
            }
        }
    }
    Ok(out)
}

/// The folders Singularr's own imports placed files in hold the titles those were for.
async fn imported(pool: &PgPool, library: &Library) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE library_folders l SET tmdb_id = x.tmdb_id, tvdb_id = t.tvdb_id, imdb_id = t.imdb_id,
                title = coalesce(t.title, x.title), year = coalesce(t.year, x.year),
                named_by = 'import', problem = NULL, changed_at = now()
         FROM (SELECT DISTINCT ON (f.folder) f.folder, i.kind, i.tmdb_id, i.title, i.year
               FROM library_files f
               JOIN native_import_files n ON n.destination = f.path
               JOIN native_imports i ON i.id = n.import_id AND i.library_id = f.library_id
               WHERE f.library_id = $1 AND i.kind = $2
               ORDER BY f.folder, i.id DESC) x
         LEFT JOIN LATERAL (SELECT tvdb_id, imdb_id, title, year FROM titles
                            WHERE kind = x.kind AND tmdb_id = x.tmdb_id ORDER BY id LIMIT 1) t ON true
         WHERE l.library_id = $1 AND l.folder = x.folder
           AND (l.named_by IS NULL OR l.named_by NOT IN ('owner', 'import', 'id')
                OR (l.named_by = 'import' AND l.tmdb_id IS DISTINCT FROM x.tmdb_id))",
    )
    .bind(&library.id)
    .bind(library.kind.as_str())
    .execute(pool)
    .await
    .map(|_| ())
}

/// One title for each folder where there is one, and no second.
fn single(rows: Vec<(String, i64)>) -> HashMap<String, i64> {
    let mut out: HashMap<String, i64> = HashMap::new();
    let mut several: HashSet<String> = HashSet::new();
    for (folder, title) in rows {
        if out
            .insert(folder.clone(), title)
            .is_some_and(|t| t != title)
        {
            several.insert(folder);
        }
    }
    out.retain(|folder, _| !several.contains(folder));
    out
}

/// The titles Radarr and Sonarr have the same files under, or had while they were connected.
async fn managers(pool: &PgPool, library: &Library) -> Result<HashMap<String, i64>, sqlx::Error> {
    let rows = sqlx::query_as(
        "WITH mine AS (
             SELECT f.folder, f.size_bytes, regexp_replace(f.path, '^.*/', '') AS file
             FROM library_files f JOIN library_folders l USING (library_id, folder)
             WHERE f.library_id = $1 AND (l.named_by IS NULL OR l.named_by = 'catalog'))
         SELECT m.folder, c.title_id FROM mine m
         JOIN copies c ON c.size_bytes = m.size_bytes
          AND regexp_replace(c.relative_path, '^.*[/\\\\]', '') = m.file
         JOIN titles t ON t.id = c.title_id AND t.kind = $2
         WHERE c.engine IN (SELECT engine FROM title_engines)
         UNION
         SELECT m.folder, r.title_id FROM mine m
         JOIN file_releases r ON r.file = m.file
         JOIN titles t ON t.id = r.title_id AND t.kind = $2",
    )
    .bind(&library.id)
    .bind(library.kind.as_str())
    .fetch_all(pool)
    .await?;
    Ok(single(rows))
}

/// The titles the library's files had in the catalog before Singularr read its folders.
async fn before(pool: &PgPool, library: &Library) -> Result<HashMap<String, i64>, sqlx::Error> {
    let rows = sqlx::query_as(
        "SELECT DISTINCT f.folder, c.title_id
         FROM library_files f JOIN library_folders l USING (library_id, folder)
         JOIN linked_server_sections s ON s.id = f.library_id
         JOIN copies c ON c.library_id = s.library AND c.engine = s.source
          AND regexp_replace(c.relative_path, '^.*[/\\\\]', '') = regexp_replace(f.path, '^.*/', '')
         JOIN titles t ON t.id = c.title_id AND t.kind = $2
         WHERE f.library_id = $1 AND l.named_by IS NULL",
    )
    .bind(&library.id)
    .bind(library.kind.as_str())
    .fetch_all(pool)
    .await?;
    Ok(single(rows))
}

/// A file whose name gives no season has the one the catalog knows the same file by.
async fn episodes(pool: &PgPool, library: &Library) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE library_files f SET season = x.season_number, episodes = x.episode_numbers
         FROM (SELECT DISTINCT ON (n.id) n.id, c.season_number, c.episode_numbers
               FROM library_files n
               JOIN copies c ON c.size_bytes = n.size_bytes AND c.engine <> $2
                AND regexp_replace(c.relative_path, '^.*[/\\\\]', '')
                    = regexp_replace(n.path, '^.*/', '')
               WHERE n.library_id = $1 AND n.season IS NULL AND cardinality(n.episodes) = 0
                 AND c.season_number IS NOT NULL AND cardinality(c.episode_numbers) > 0
               ORDER BY n.id, c.id DESC) x
         WHERE f.id = x.id",
    )
    .bind(&library.id)
    .bind(SINGULARR)
    .execute(pool)
    .await
    .map(|_| ())
}

async fn save(
    pool: &PgPool,
    library: &Library,
    folder: &str,
    named: &Named,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE library_folders SET tmdb_id = $3, tvdb_id = $4, imdb_id = $5, title = $6, year = $7,
                named_by = $8, problem = NULL, asked_at = now(), changed_at = now()
         WHERE library_id = $1 AND folder = $2 AND named_by IS DISTINCT FROM 'owner'",
    )
    .bind(&library.id)
    .bind(folder)
    .bind(named.tmdb)
    .bind(named.tvdb)
    .bind(&named.imdb)
    .bind(&named.title)
    .bind(named.year)
    .bind(named.by)
    .execute(pool)
    .await
    .map(|_| ())
}

/// Nothing speaks against the title a folder came with.
async fn settled(pool: &PgPool, library: &Library, folder: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE library_folders SET asked_at = now() WHERE library_id = $1 AND folder = $2")
        .bind(&library.id)
        .bind(folder)
        .execute(pool)
        .await
        .map(|_| ())
}

async fn problem(
    pool: &PgPool,
    library: &Library,
    folder: &str,
    why: &str,
    answered: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE library_folders SET problem = $3, asked_at = CASE WHEN $4 THEN now() END
         WHERE library_id = $1 AND folder = $2 AND named_by IS NULL
           AND ($4 OR asked_at IS NULL OR asked_at < now() - interval '7 days')",
    )
    .bind(&library.id)
    .bind(folder)
    .bind(why)
    .bind(answered)
    .execute(pool)
    .await
    .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn title(id: i64, name: &str, year: i32) -> Title {
        Title {
            id,
            tmdb_id: Some(id * 10),
            tvdb_id: None,
            imdb_id: None,
            title: name.into(),
            year: Some(year),
        }
    }

    fn unit(folder: &str, paths: &[&str]) -> Unit {
        Unit {
            folder: folder.into(),
            held: false,
            paths: paths.iter().map(|p| p.to_string()).collect(),
            due: true,
        }
    }

    #[test]
    fn a_name_finds_the_one_title_of_its_year() {
        let catalog = Catalog::of(vec![
            title(1, "The Orbit", 2019),
            title(2, "Orbit", 2004),
            title(3, "Lanterns", 2010),
        ]);
        let of = |name: &str, year: Option<i32>, movies: bool| {
            let says = Says {
                title: Some(name.into()),
                year,
                ..Says::default()
            };
            catalog.by_name(&says, movies).map(|t| t.id)
        };
        assert_eq!(of("Orbit", Some(2019), true), Some(1));
        assert_eq!(of("Orbit", Some(2005), true), Some(2));
        assert_eq!(of("Orbit", Some(2012), true), None);
        assert_eq!(of("Orbit", None, false), None);
        assert_eq!(of("Lanterns", None, false), Some(3));
        assert_eq!(of("Lanterns", None, true), None);
    }

    #[test]
    fn a_movie_is_asked_for_with_its_year() {
        let at = |folder: &str, files: &[&str], movies| {
            searchable(&said(&unit(folder, files), movies), movies).map(|s| (s.title, s.year))
        };
        assert_eq!(
            at(
                "/m/Orbit",
                &["/m/Orbit/Orbit.2019.1080p.BluRay.x264-GRP.mkv"],
                true
            ),
            Ok((Some("Orbit".into()), Some(2019)))
        );
        assert_eq!(at("/m/Orbit", &["/m/Orbit/movie.mkv"], true), Err(NO_YEAR));
        assert_eq!(
            at("/m/Orbit (2019).mkv", &["/m/Orbit (2019).mkv"], true),
            Ok((Some("Orbit".into()), Some(2019)))
        );
        assert_eq!(
            at("/tv/Lanterns", &["/tv/Lanterns/S01E01.mkv"], false),
            Ok((Some("Lanterns".into()), None))
        );
    }

    #[test]
    fn a_folder_of_two_titles_has_neither() {
        let rows = vec![
            ("a".into(), 1),
            ("b".into(), 1),
            ("b".into(), 2),
            ("a".into(), 1),
        ];
        assert_eq!(single(rows), HashMap::from([("a".to_string(), 1)]));
    }
}
