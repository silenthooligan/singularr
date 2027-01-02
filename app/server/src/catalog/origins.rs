//! The release a movie's file was made from, where the file itself no longer says its edition. A
//! tool that encodes a library's file gives it back under a name of the library's own form
//! (`{tmdb-1495}` in it), and what the release said of the cut is lost: the 194 minutes of
//! `Kingdom.of.Heaven.DC.Roadshow.Version` came back as plain "Kingdom of Heaven (2005)".
//!
//! The manager's history still has it ([`crate::lifecycle::history`]). The import that brought the
//! file is found by its size, else by its release group; one whose release carries a library's id
//! tag was made from the file imported before it, so that one is read next. A release that names an
//! edition gives it to the file; one that came from outside and names none ends the search. An
//! older file of another release says nothing of this one.
//!
//! The history also names a file the manager gives no release name of ([`keep_names`]). Sonarr
//! scores such a file by the name it had in its download, which only its history gives out, and it
//! has no release name for more than half of its files. The name a file has now leaves out the
//! streaming service and more: the file scored lower than in the manager, and its own release would
//! have been taken as an upgrade of it.

use sqlx::PgPool;
use std::collections::HashMap;

use singularr_core::EditionList;

/// How many encodes of encodes are followed.
const STEPS: usize = 4;

/// An import in a manager's history.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Import {
    pub tmdb_id: i64,
    pub release: String,
    pub release_group: Option<String>,
    pub size: Option<i64>,
}

/// A movie's file whose name and record say no edition.
#[derive(Debug, sqlx::FromRow)]
struct Unmarked {
    title_id: i64,
    tmdb_id: i64,
    file: String,
    size: Option<i64>,
    release_group: Option<String>,
}

/// The name carries a library's id tag: the file came out of a library.
fn from_a_library(release: &str) -> bool {
    let lower = release.to_ascii_lowercase();
    ["tmdb", "imdb", "tvdb"].iter().any(|id| {
        ['{', '['].iter().any(|open| {
            [format!("{open}{id}-"), format!("{open}{id}id-")]
                .iter()
                .any(|tag| lower.contains(tag.as_str()))
        })
    })
}

/// The release that names the file's edition, and that edition's label. `imports` are the movie's,
/// newest first.
pub fn origin<'a>(
    imports: &'a [Import],
    size: Option<i64>,
    group: Option<&str>,
    editions: &EditionList,
) -> Option<(&'a str, String)> {
    let same = |a: Option<&str>, b: Option<&str>| {
        a.zip(b)
            .is_some_and(|(a, b)| !a.is_empty() && a.eq_ignore_ascii_case(b))
    };
    let at = imports
        .iter()
        .position(|i| size.is_some_and(|s| s > 0) && i.size == size)
        .or_else(|| {
            let newest = imports.first()?;
            same(newest.release_group.as_deref(), group).then_some(0)
        })?;
    for import in imports[at..].iter().take(STEPS) {
        let read = editions.read_release(&singularr_core::release::parse(&import.release));
        if read.marked {
            return (read.key != editions.default_edition().key)
                .then_some((import.release.as_str(), read.label));
        }
        if !from_a_library(&import.release) {
            return None;
        }
    }
    None
}

/// Keep what a manager's history says of the edition of its movies' files. Returns how many files
/// have one.
pub async fn keep(
    pool: &PgPool,
    manager: &str,
    editions: &EditionList,
) -> Result<usize, sqlx::Error> {
    let files: Vec<Unmarked> = sqlx::query_as(
        "SELECT DISTINCT ON (c.title_id, file) c.title_id, t.tmdb_id,
                regexp_replace(c.relative_path, '^.*[/\\\\]', '') AS file, c.size_bytes AS size,
                c.arr_group AS release_group
           FROM copies c JOIN titles t ON t.id = c.title_id
          WHERE c.engine = $1 AND t.kind = 'movie' AND t.tmdb_id IS NOT NULL
            AND NOT c.edition_marked AND coalesce(btrim(c.arr_edition), '') = ''
            AND c.relative_path <> ''
            AND EXISTS (SELECT FROM manager_history h
                         WHERE h.manager = $1 AND h.kind = 'movie' AND h.tmdb_id = t.tmdb_id)
          ORDER BY c.title_id, file, c.id",
    )
    .bind(manager)
    .fetch_all(pool)
    .await?;
    if files.is_empty() {
        return Ok(0);
    }
    let ids: Vec<i64> = files.iter().map(|f| f.tmdb_id).collect();
    let rows: Vec<Import> = sqlx::query_as(
        "SELECT tmdb_id, release, release_group, size FROM manager_history
          WHERE manager = $1 AND kind = 'movie' AND tmdb_id = ANY($2) AND release <> ''
            AND event IN ('downloadFolderImported', 'movieFolderImported')
          ORDER BY tmdb_id, at DESC, record_id DESC",
    )
    .bind(manager)
    .bind(&ids)
    .fetch_all(pool)
    .await?;
    let mut imports: HashMap<i64, Vec<Import>> = HashMap::new();
    for r in rows {
        imports.entry(r.tmdb_id).or_default().push(r);
    }
    let (mut titles, mut names) = (Vec::new(), Vec::new());
    let (mut labels, mut releases) = (Vec::new(), Vec::new());
    for f in &files {
        let found = imports
            .get(&f.tmdb_id)
            .and_then(|i| origin(i, f.size, f.release_group.as_deref(), editions));
        titles.push(f.title_id);
        names.push(f.file.clone());
        labels.push(found.as_ref().map(|(_, label)| label.clone()));
        releases.push(found.map(|(release, _)| release.to_string()));
    }
    let count = labels.iter().flatten().count();
    let mut tx = pool.begin().await?;
    sqlx::query(
        "INSERT INTO file_releases (title_id, file, made_from, made_edition)
         SELECT * FROM UNNEST($1::bigint[], $2::text[], $3::text[], $4::text[])
                    AS x (title_id, file, made_from, made_edition)
          WHERE x.made_from IS NOT NULL
             ON CONFLICT (title_id, file) DO UPDATE
            SET made_from = EXCLUDED.made_from, made_edition = EXCLUDED.made_edition
          WHERE file_releases.made_from IS DISTINCT FROM EXCLUDED.made_from
             OR file_releases.made_edition IS DISTINCT FROM EXCLUDED.made_edition",
    )
    .bind(&titles)
    .bind(&names)
    .bind(&releases)
    .bind(&labels)
    .execute(&mut *tx)
    .await?;
    // What an earlier read found and this one does not.
    sqlx::query(
        "UPDATE file_releases r SET made_from = NULL, made_edition = NULL
           FROM UNNEST($1::bigint[], $2::text[], $3::text[]) AS x (title_id, file, made_from)
          WHERE r.title_id = x.title_id AND r.file = x.file AND x.made_from IS NULL
            AND r.made_from IS NOT NULL",
    )
    .bind(&titles)
    .bind(&names)
    .bind(&releases)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(count)
}

/// A file without a release name on its manager's record, and what its history calls it: its name in
/// the download, and the release.
#[derive(sqlx::FromRow)]
struct Named {
    title_id: i64,
    file: String,
    source_file: Option<String>,
    release: String,
    kept: Option<String>,
}

impl Named {
    /// The name to read the file by: the one it had in its download, as the manager itself does,
    /// else its release's. One that says no quality is no help, nor is a release that was made of a
    /// library's own file.
    fn name(&self) -> Option<&str> {
        let says = |n: &&str| singularr_core::release::parse(n).quality().is_some();
        let release = Some(self.release.as_str()).filter(|n| !from_a_library(n));
        self.source_file
            .as_deref()
            .filter(says)
            .or(release.filter(says))
    }
}

/// Keep the name each file came with, where the manager's own record of the file has none: from the
/// newest import that made this file, by the manager's number of the file, else by its name, else
/// by its size. Returns how many files got one now. The next titles pass reads the files of those
/// titles again and scores them by it.
pub async fn keep_names(pool: &PgPool, manager: &str) -> Result<usize, sqlx::Error> {
    let found: Vec<Named> = sqlx::query_as(
        "WITH lacking AS (
            SELECT DISTINCT ON (c.title_id, x.file) c.title_id, t.kind, t.tmdb_id, x.file,
                   c.season_number AS season, c.size_bytes AS size, c.engine_file_id AS id
              FROM copies c JOIN titles t ON t.id = c.title_id
             CROSS JOIN LATERAL (SELECT regexp_replace(c.relative_path, '^.*[/\\\\]', '')) x (file)
             WHERE c.engine = $1 AND t.tmdb_id IS NOT NULL AND x.file <> ''
               AND coalesce(btrim(c.scene_name), '') = ''
               AND coalesce(btrim(c.original_path), '') = ''
             ORDER BY c.title_id, x.file, c.id),
         imports AS (
            SELECT h.kind, h.tmdb_id, h.season, h.release, h.size, h.at, h.record_id, h.file_id,
                   h.source_file,
                   regexp_replace(coalesce(h.path, ''), '^.*[/\\\\]', '') AS file
              FROM manager_history h
             WHERE h.manager = $1 AND h.tmdb_id IS NOT NULL AND h.release <> ''
               AND h.event IN ('downloadFolderImported', 'movieFolderImported')),
         named AS (
            SELECT DISTINCT ON (l.title_id, l.file) l.title_id, l.file, i.release, i.source_file
              FROM lacking l
              JOIN imports i ON i.kind = l.kind AND i.tmdb_id = l.tmdb_id
                   AND (i.file_id = l.id OR i.file = l.file
                        OR (l.size > 0 AND i.size = l.size
                            AND i.season IS NOT DISTINCT FROM l.season))
             ORDER BY l.title_id, l.file, (i.file_id IS NOT DISTINCT FROM l.id) DESC,
                      (i.file = l.file) DESC, i.at DESC, i.record_id DESC)
         SELECT n.title_id, n.file, n.source_file, n.release, r.release_name AS kept FROM named n
           LEFT JOIN file_releases r ON r.title_id = n.title_id AND r.file = n.file",
    )
    .bind(manager)
    .fetch_all(pool)
    .await?;
    let (mut titles, mut files, mut releases) = (Vec::new(), Vec::new(), Vec::new());
    for n in found {
        let Some(name) = n.name().filter(|name| n.kept.as_deref() != Some(name)) else {
            continue;
        };
        titles.push(n.title_id);
        releases.push(name.to_string());
        files.push(n.file);
    }
    if titles.is_empty() {
        return Ok(0);
    }
    let mut tx = pool.begin().await?;
    sqlx::query(
        "INSERT INTO file_releases (title_id, file, release_name)
         SELECT * FROM UNNEST($1::bigint[], $2::text[], $3::text[])
             ON CONFLICT (title_id, file) DO UPDATE SET release_name = EXCLUDED.release_name",
    )
    .bind(&titles)
    .bind(&files)
    .bind(&releases)
    .execute(&mut *tx)
    .await?;
    // A show's files are read when they change, and a name found here changes none of them.
    sqlx::query(
        "UPDATE title_engines SET files_synced_at = NULL WHERE engine = $1 AND title_id = ANY($2)",
    )
    .bind(manager)
    .bind(&titles)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(titles.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_read_by_the_name_it_came_with() {
        let name = |source: Option<&str>, release: &str| {
            let n = Named {
                title_id: 1,
                file: "now.mkv".into(),
                source_file: source.map(str::to_string),
                release: release.into(),
                kept: None,
            };
            n.name().map(str::to_string)
        };
        let release = "Shrinking (2023) - S02E03 - A Title (1080p ATVP WEB-DL x265 GRP)";
        let source = "A Show - S02E03 - A Title [1080p AMZN WEB-DL H265 GRP].mkv";
        let own = "A Film (2011) {tmdb-48988} [BluRay-1080p][HEVC]-[OWN]";
        assert_eq!(name(Some(source), release).as_deref(), Some(source));
        assert_eq!(
            name(Some("8d1f5c0e2b.mkv"), release).as_deref(),
            Some(release)
        );
        assert_eq!(name(None, release).as_deref(), Some(release));
        // The name in a download stands also where the library gave it; a release made of it not.
        assert_eq!(name(Some(own), release).as_deref(), Some(own));
        assert_eq!(name(None, own), None);
        assert_eq!(name(Some("8d1f5c0e2b.mkv"), "8d1f5c0e2b"), None);
    }

    fn import(release: &str, group: &str, size: i64) -> Import {
        Import {
            tmdb_id: 1,
            release: release.into(),
            release_group: Some(group.into()),
            size: Some(size),
        }
    }

    fn found(imports: &[Import], size: i64, group: &str) -> Option<(String, String)> {
        origin(imports, Some(size), Some(group), EditionList::shipped())
            .map(|(release, label)| (release.to_string(), label))
    }

    /// The names are of releases as they came: an encode of the library's own file leads back to
    /// the release it was made from.
    #[test]
    fn an_encode_has_the_edition_of_the_release_it_was_made_from() {
        let roadshow =
            "Kingdom.of.Heaven.DC.Roadshow.Version.2005.2160p.DV.HDR10Plus.HEVC.DTS-HD.MA.5.1-GRP";
        let kingdom = [
            import(
                "Kingdom of Heaven (2005) {tmdb-1495} [WEB-DL-2160p PROPER][UHD][DV HDR10Plus][Opus 5.1][HEVC 10bit]-[GRP]",
                "GRP",
                36,
            ),
            import(roadshow, "GRP", 60),
        ];
        let expected = Some((roadshow.to_string(), "Director's Cut Roadshow".to_string()));
        assert_eq!(found(&kingdom, 36, "GRP"), expected);
        // Renamed since, or remuxed: the release group ties it to the newest import.
        assert_eq!(found(&kingdom, 35, "grp"), expected);
        let cut = "X-Men.Days.of.Future.Past.2014.The.Rogue.Cut.2160p.DV.HEVC-FIRST";
        let tag =
            "X-Men Days of Future Past (2014) {imdb-tt1877832} [BluRay-2160p][HEVC 10bit]-[OWN]";
        let twice = [
            import(tag, "OWN", 3),
            import(tag, "OWN", 4),
            import(cut, "FIRST", 5),
        ];
        assert_eq!(found(&twice, 3, "OWN").unwrap().0, cut);
    }

    #[test]
    fn another_files_release_says_nothing() {
        let earlier = import("Hall.Pass.2011.EXTENDED.1080p.BluRay.x265-ONE", "ONE", 1);
        let encode = import(
            "Hall Pass (2011) {tmdb-48988} [BluRay-1080p][HEVC]-[OWN]",
            "OWN",
            3,
        );
        // The encode was made from a release that names none.
        let plain = import("Hall Pass 2011 1080p BluRay x264-TWO", "TWO", 2);
        assert_eq!(
            found(&[encode.clone(), plain, earlier.clone()], 3, "OWN"),
            None
        );
        // The file is not the newest import's.
        assert_eq!(found(&[encode, earlier.clone()], 9, "OTHER"), None);
        assert_eq!(found(&[], 1, "ONE"), None);
        // The release calls it what a file without an edition is anyway.
        let named = import("Hall.Pass.2011.Theatrical.Cut.1080p-ONE", "ONE", 1);
        assert_eq!(found(&[named, earlier], 1, "ONE"), None);
    }
}
