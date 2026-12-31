//! A run linked to its title: by the folder its file lies in, by the ids its path names, or by its name.
use super::*;

/// The catalog's title folders, to find the title a file lies in.
#[derive(Debug, Clone, Default)]
pub struct Folders(pub(super) HashMap<String, i64>);

impl Folders {
    /// From (title id, folder) as the managers name the folders.
    pub fn new(rows: impl IntoIterator<Item = (i64, String)>) -> Folders {
        Folders(
            rows.into_iter()
                .filter_map(|(id, path)| {
                    let folder = path.trim().trim_end_matches(['/', '\\']);
                    (!folder.is_empty()).then(|| (folder.to_string(), id))
                })
                .collect(),
        )
    }

    /// The title whose folder holds this file: the nearest folder above it that is a title's.
    pub fn title_of(&self, path: &str) -> Option<i64> {
        let mut at = path.trim();
        while let Some(cut) = at.rfind(['/', '\\']) {
            at = &at[..cut];
            if let Some(id) = self.0.get(at) {
                return Some(*id);
            }
        }
        None
    }
}

/// The season and the first episode a file's name reads as.
pub fn episode_of(path: &str) -> Option<(i32, i32)> {
    let parsed = singularr_core::release::parse(file_name(path));
    let season = parsed.season?;
    let episode = parsed.episodes.first()?;
    Some((i32::from(season), i32::from(*episode)))
}

/// The ids a path carries in its own names, as the managers and the media servers write them:
/// `{tmdb-N}` or `{tvdb-N}` in the name of a folder, `{imdb-ttN}` in any name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PathIds {
    pub tmdb: Option<i64>,
    pub tvdb: Option<i64>,
    /// In lower case: `tt0320661`.
    pub imdb: Option<String>,
}

/// Read the ids a path names. The folders are asked from the file upward, since a title's own
/// folder lies below the folders of its library.
pub fn path_ids(path: &str) -> PathIds {
    let mut names: Vec<&str> = path
        .split(['/', '\\'])
        .filter(|n| !n.trim().is_empty())
        .collect();
    let file = names.pop();
    let mut out = PathIds {
        imdb: file.and_then(|f| parse_library_name(f).imdb),
        ..PathIds::default()
    };
    for folder in names.iter().rev() {
        let name = parse_library_name(folder);
        if out.tmdb.is_none() && out.tvdb.is_none() {
            out.tmdb = name.tmdb.and_then(|n| i64::try_from(n).ok());
            out.tvdb = name.tvdb.and_then(|n| i64::try_from(n).ok());
        }
        if out.imdb.is_none() {
            out.imdb = name.imdb;
        }
    }
    out.imdb = out.imdb.map(|i| i.to_lowercase());
    out
}

/// The catalog's titles by the ids paths name, to find the title of a file that no title's
/// folder holds: a title whose folder moved since the run.
#[derive(Debug, Clone, Default)]
pub struct Named {
    /// By (is a show, TMDB id): a movie and a show may carry the same number.
    pub(super) tmdb: HashMap<(bool, i64), i64>,
    /// Shows by TVDB id.
    pub(super) tvdb: HashMap<i64, i64>,
    /// By (is a show, IMDb id).
    pub(super) imdb: HashMap<(bool, String), i64>,
}

impl Named {
    pub fn new(titles: impl IntoIterator<Item = catalog_store::TitleIds>) -> Named {
        let mut out = Named::default();
        for t in titles {
            let show = t.kind == "show";
            if let Some(n) = t.tmdb_id {
                out.tmdb.entry((show, n)).or_insert(t.id);
            }
            if let (true, Some(n)) = (show, t.tvdb_id) {
                out.tvdb.entry(n).or_insert(t.id);
            }
            if let Some(i) = t.imdb_id {
                out.imdb.entry((show, i.to_lowercase())).or_insert(t.id);
            }
        }
        out
    }

    /// The title a path names: by the TMDB or TVDB id in a folder's name first, then by an
    /// IMDb id anywhere in it. A TVDB id names a show. For the other two the kind is the
    /// file's: a file whose name reads as an episode belongs to a show, any other to a movie.
    pub fn title_of(&self, path: &str) -> Option<i64> {
        let ids = path_ids(path);
        let show = episode_of(path).is_some();
        ids.tvdb
            .and_then(|n| self.tvdb.get(&n))
            .or_else(|| ids.tmdb.and_then(|n| self.tmdb.get(&(show, n))))
            .or_else(|| ids.imdb.and_then(|i| self.imdb.get(&(show, i))))
            .copied()
    }
}

/// The paths a job names that say where it belongs: its source and its result.
pub(super) fn job_paths(run: &ProcessorRun) -> Vec<&str> {
    [run.source.as_ref(), run.result.as_ref()]
        .into_iter()
        .flatten()
        .map(|f| f.path.as_str())
        .collect()
}

/// Where a job belongs: the title whose folder its source or its result lies in, else the
/// title one of the two paths names by an id, and the episode the name of one of them reads
/// as.
pub fn link(run: &ProcessorRun, folders: &Folders, named: &Named) -> Link {
    let paths = job_paths(run);
    let (season, episode) = paths.iter().find_map(|p| episode_of(p)).unzip();
    Link {
        title_id: paths
            .iter()
            .find_map(|p| folders.title_of(p))
            .or_else(|| paths.iter().find_map(|p| named.title_of(p))),
        season,
        episode,
    }
}

/// The titles that carry the ids named by the paths of the jobs no title's folder holds,
/// asked with one query for all of them.
pub(super) async fn named_titles(
    pool: &PgPool,
    jobs: &[ProcessorRun],
    folders: &Folders,
) -> Result<Named, sqlx::Error> {
    let (mut tmdb, mut tvdb, mut imdb) = (Vec::new(), Vec::new(), Vec::new());
    for job in jobs {
        let paths = job_paths(job);
        if paths.iter().any(|p| folders.title_of(p).is_some()) {
            continue;
        }
        for ids in paths.into_iter().map(path_ids) {
            tmdb.extend(ids.tmdb);
            tvdb.extend(ids.tvdb);
            imdb.extend(ids.imdb);
        }
    }
    for ids in [&mut tmdb, &mut tvdb] {
        ids.sort_unstable();
        ids.dedup();
    }
    imdb.sort_unstable();
    imdb.dedup();
    Ok(Named::new(
        catalog_store::titles_with_ids(pool, &tmdb, &tvdb, &imdb).await?,
    ))
}
