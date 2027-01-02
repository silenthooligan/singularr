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
//! The history also names the release of a file the manager keeps no scene name for
//! ([`keep_names`]). Sonarr gives that name for about a third of its files, and a file's own name
//! leaves out the streaming service and more, so such a file scored lower than in the manager, and
//! its own release would have been taken as an upgrade of it.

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

/// A file without a release name on its manager's record, and the release its history names.
#[derive(sqlx::FromRow)]
struct Named {
    title_id: i64,
    file: String,
    release: String,
}

/// Whether a release's name is worth reading a file by: one from outside that says what it is.
fn says_more(release: &str) -> bool {
    !from_a_library(release) && singularr_core::release::parse(release).quality().is_some()
}

/// Keep the release each file was imported from, where the manager's own record of the file names
/// none: the newest import that made this file, by its name, else by its size. Returns how many
/// files got one now.
pub async fn keep_names(pool: &PgPool, manager: &str) -> Result<usize, sqlx::Error> {
    let found: Vec<Named> = sqlx::query_as(
        "WITH lacking AS (
            SELECT DISTINCT ON (c.title_id, x.file) c.title_id, t.kind, t.tmdb_id, x.file,
                   c.season_number AS season, c.size_bytes AS size
              FROM copies c JOIN titles t ON t.id = c.title_id
             CROSS JOIN LATERAL (SELECT regexp_replace(c.relative_path, '^.*[/\\\\]', '')) x (file)
             WHERE c.engine = $1 AND t.tmdb_id IS NOT NULL AND x.file <> ''
               AND coalesce(btrim(c.scene_name), '') = ''
               AND coalesce(btrim(c.original_path), '') = ''
             ORDER BY c.title_id, x.file, c.id),
         imports AS (
            SELECT h.kind, h.tmdb_id, h.season, h.release, h.size, h.at, h.record_id,
                   regexp_replace(coalesce(h.path, ''), '^.*[/\\\\]', '') AS file
              FROM manager_history h
             WHERE h.manager = $1 AND h.tmdb_id IS NOT NULL AND h.release <> ''
               AND h.event IN ('downloadFolderImported', 'movieFolderImported')),
         named AS (
            SELECT DISTINCT ON (l.title_id, l.file) l.title_id, l.file, i.release
              FROM lacking l
              JOIN imports i ON i.kind = l.kind AND i.tmdb_id = l.tmdb_id
                   AND (i.file = l.file
                        OR (l.size > 0 AND i.size = l.size
                            AND i.season IS NOT DISTINCT FROM l.season))
             ORDER BY l.title_id, l.file, (i.file = l.file) DESC, i.at DESC, i.record_id DESC)
         SELECT n.title_id, n.file, n.release FROM named n
           LEFT JOIN file_releases r ON r.title_id = n.title_id AND r.file = n.file
          WHERE r.release_name IS DISTINCT FROM n.release",
    )
    .bind(manager)
    .fetch_all(pool)
    .await?;
    let found: Vec<Named> = found
        .into_iter()
        .filter(|n| says_more(&n.release))
        .collect();
    if found.is_empty() {
        return Ok(0);
    }
    let (mut titles, mut files, mut releases) = (Vec::new(), Vec::new(), Vec::new());
    for n in found {
        titles.push(n.title_id);
        files.push(n.file);
        releases.push(n.release);
    }
    sqlx::query(
        "INSERT INTO file_releases (title_id, file, release_name)
         SELECT * FROM UNNEST($1::bigint[], $2::text[], $3::text[])
             ON CONFLICT (title_id, file) DO UPDATE SET release_name = EXCLUDED.release_name",
    )
    .bind(&titles)
    .bind(&files)
    .bind(&releases)
    .execute(pool)
    .await?;
    Ok(titles.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_release_from_outside_that_names_a_quality_says_more() {
        assert!(says_more(
            "Shrinking (2023) - S02E03 - A Title (1080p ATVP WEB-DL x265 GRP)"
        ));
        assert!(!says_more("8d1f5c0e2b"));
        assert!(!says_more(
            "A Film (2011) {tmdb-48988} [BluRay-1080p][HEVC]-[OWN]"
        ));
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
