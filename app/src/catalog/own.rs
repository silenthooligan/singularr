//! What one title has of its own in a Native library (0144): a quality profile in place of the
//! library's, and the folder its new title folder is made in. Everything else is the library's.
use super::defined::{DefinedLibrary, LibraryDestination};
use crate::core::journal::{NewEvent, event};
use crate::import::destination_path;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::PgConnection;

/// One title's own profile and folder, by its TMDB id.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct Own {
    pub tmdb: i64,
    pub profile: Option<String>,
    /// A destination of the library as its definition writes it: the mount and the folder below.
    pub root: Option<String>,
    pub relative: Option<String>,
}

impl Own {
    /// Nothing of its own: the title follows the library.
    pub fn is_empty(&self) -> bool {
        self.profile.is_none() && self.root.is_none()
    }

    /// The title's folder among the library's: none when it has none, or when the library no longer
    /// takes imports there.
    pub fn folder<'a>(
        &self,
        destinations: &'a [LibraryDestination],
    ) -> Option<&'a LibraryDestination> {
        let (root, relative) = (self.root.as_deref()?, self.relative.as_deref()?);
        destinations
            .iter()
            .find(|d| d.root == root && d.relative == relative)
    }
}

/// Whether the library keeps a folder for the titles of a quality profile.
pub fn by_profile(destinations: &[LibraryDestination]) -> bool {
    destinations.iter().any(|d| d.profile.is_some())
}

/// The folders for the titles of a quality profile: those kept for it, or else those that take
/// any title.
fn fitting<'a>(
    destinations: &'a [LibraryDestination],
    profile: Option<&str>,
) -> Vec<&'a LibraryDestination> {
    let of = |wanted: Option<&str>| -> Vec<_> {
        destinations
            .iter()
            .filter(|d| d.profile.as_deref() == wanted)
            .collect()
    };
    match profile.map(|p| of(Some(p))) {
        Some(kept) if !kept.is_empty() => kept,
        _ => of(None),
    }
}

/// The folders a new title's folder can be made in, in the order they are tried: those kept for
/// its quality profile, then those that take any title. The folders kept for other profiles take
/// it only when the library has no other.
pub fn folders_for(
    destinations: &[LibraryDestination],
    profile: Option<&str>,
) -> Vec<LibraryDestination> {
    let mut out: Vec<LibraryDestination> = fitting(destinations, profile)
        .into_iter()
        .cloned()
        .collect();
    out.extend(destinations.iter().filter(|d| d.profile.is_none()).cloned());
    let mut seen = std::collections::BTreeSet::new();
    out.retain(|d| seen.insert(destination_path(d)));
    if out.is_empty() {
        return destinations.to_vec();
    }
    out
}

/// Where the title a file belongs to should live by its quality profile. `None`: it is in such a
/// folder, or no folder of the library is kept for a profile.
pub fn belongs<'a>(
    destinations: &'a [LibraryDestination],
    profile: Option<&str>,
    file: &str,
) -> Option<&'a LibraryDestination> {
    if !by_profile(destinations) {
        return None;
    }
    let here = destinations
        .iter()
        .filter(|d| file.starts_with(&format!("{}/", destination_path(d))))
        .max_by_key(|d| destination_path(d).len())?;
    let fits = fitting(destinations, profile);
    if fits.contains(&here) {
        return None;
    }
    fits.first().copied()
}

/// A title's change of profile or folder, as the history tells it.
pub struct Told<'a> {
    pub kind: &'a str,
    pub title_id: Option<i64>,
    pub title: &'a str,
    pub library: &'a DefinedLibrary,
    pub before: &'a Own,
    pub after: &'a Own,
    pub actor: &'a str,
    /// Why it changed, when no person chose it.
    pub reason: Option<&'a str>,
}

impl Told<'_> {
    /// The entry, with each profile by the name `label` finds for its id.
    pub fn event(&self, label: impl Fn(&str) -> String) -> NewEvent {
        let side = |o: &Own| {
            json!({
                "profile": o.profile,
                "label": o.profile.as_deref().map(&label),
                "folder": o.folder(&self.library.definition.destinations).map(destination_path),
            })
        };
        let tmdb = self.after.tmdb;
        let mut body = json!({
            "title_id": self.title_id,
            "kind": self.kind,
            "tmdb_id": tmdb,
            "title": self.title,
            "library": self.library.id,
            "library_name": self.library.name(),
            "before": side(self.before),
            "after": side(self.after),
        });
        if let Some(reason) = self.reason {
            body["reason"] = json!(reason);
        }
        event(
            "title_profile_changed",
            "title",
            self.title_id
                .map_or_else(|| format!("{}-{tmdb}", self.kind), |id| id.to_string()),
            self.actor,
            body,
        )
    }
}

/// What a library keeps for these titles, by TMDB id; a title that follows the library has none.
pub async fn of(
    conn: &mut PgConnection,
    library: &str,
    kind: &str,
    ids: &[i64],
) -> Result<Vec<Own>, sqlx::Error> {
    sqlx::query_as(
        "SELECT tmdb_id AS tmdb,profile,folder_root AS root,folder_relative AS relative
         FROM native_title_profiles WHERE library_id=$1 AND kind=$2 AND tmdb_id=ANY($3)
         ORDER BY tmdb_id",
    )
    .bind(library)
    .bind(kind)
    .bind(ids)
    .fetch_all(conn)
    .await
}

/// The library as one title sees it: with the title's own quality profile, where it has one. The
/// folders stay all of the library's: the title's files are looked for in each.
pub async fn seen_by(
    conn: &mut PgConnection,
    mut library: DefinedLibrary,
    kind: &str,
    tmdb: i64,
) -> Result<DefinedLibrary, sqlx::Error> {
    let own = of(conn, &library.id, kind, &[tmdb]).await?.pop();
    if let Some(profile) = own.and_then(|o| o.profile) {
        library.definition.choices.profile = Some(profile);
    }
    Ok(library)
}

/// The library as one edition of a movie sees it: with the quality profile that edition has of its
/// own, where it has one. `cut`: its key; none for a search of any edition, or of a show.
pub async fn of_edition(
    conn: &mut PgConnection,
    mut library: DefinedLibrary,
    tmdb: i64,
    cut: Option<&str>,
) -> Result<DefinedLibrary, sqlx::Error> {
    if let Some(cut) = cut
        && let Some(profile) = super::cuts::profile(conn, &library.id, tmdb, cut).await?
    {
        library.definition.choices.profile = Some(profile);
    }
    Ok(library)
}

/// A library by its id, as one title sees it ([`seen_by`]).
pub async fn library(
    conn: &mut PgConnection,
    id: &str,
    kind: &str,
    tmdb: i64,
) -> Result<Option<DefinedLibrary>, sqlx::Error> {
    match super::defined::read(conn, id).await? {
        Some(library) => seen_by(conn, library, kind, tmdb).await.map(Some),
        None => Ok(None),
    }
}

/// Keep these for their titles, in place of what each had; an empty one takes the title's away.
/// The titles that changed are read again by the schedule, and what was collected for them so far
/// is judged once more: a release another profile refused may fit now.
pub async fn set(
    conn: &mut PgConnection,
    library: &str,
    kind: &str,
    wanted: &[Own],
    actor: &str,
) -> Result<Vec<i64>, sqlx::Error> {
    let changed: Vec<i64> = sqlx::query_scalar(
        "WITH w AS (
             SELECT * FROM jsonb_to_recordset($3) AS w(tmdb bigint,profile text,root text,relative text)
         ), gone AS (
             DELETE FROM native_title_profiles p USING w
             WHERE p.library_id=$1 AND p.kind=$2 AND p.tmdb_id=w.tmdb
               AND w.profile IS NULL AND w.root IS NULL
             RETURNING p.tmdb_id
         ), kept AS (
             INSERT INTO native_title_profiles AS p
                    (library_id,kind,tmdb_id,profile,folder_root,folder_relative,set_by)
             SELECT $1,$2,w.tmdb,w.profile,w.root,w.relative,$4 FROM w
             WHERE w.profile IS NOT NULL OR w.root IS NOT NULL
             ON CONFLICT(library_id,kind,tmdb_id) DO UPDATE SET profile=excluded.profile,
                folder_root=excluded.folder_root,folder_relative=excluded.folder_relative,
                set_by=excluded.set_by,set_at=now()
             WHERE (p.profile,p.folder_root,p.folder_relative)
                IS DISTINCT FROM (excluded.profile,excluded.folder_root,excluded.folder_relative)
             RETURNING p.tmdb_id
         )
         SELECT tmdb_id FROM gone UNION ALL SELECT tmdb_id FROM kept ORDER BY 1",
    )
    .bind(library)
    .bind(kind)
    .bind(sqlx::types::Json(wanted))
    .bind(actor)
    .fetch_all(&mut *conn)
    .await?;
    if !changed.is_empty() {
        sqlx::query(
            "UPDATE native_search_titles SET next_at=now() WHERE library_id=$1 AND tmdb_id=ANY($2)",
        )
        .bind(library)
        .bind(&changed)
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            "UPDATE native_search_checks SET collected_due=true
             WHERE library_id=$1 AND tmdb_id=ANY($2) AND wanted",
        )
        .bind(library)
        .bind(&changed)
        .execute(conn)
        .await?;
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_counts_while_the_library_has_it() {
        let destination = |root: &str, relative: &str| LibraryDestination {
            root: root.into(),
            relative: relative.into(),
            plex_folder: None,
            profile: None,
        };
        let all = [
            destination("/library/movies", ""),
            destination("/library/4k", "Films"),
        ];
        let own = |root: &str, relative: &str| Own {
            tmdb: 603,
            profile: None,
            root: Some(root.into()),
            relative: Some(relative.into()),
        };
        assert_eq!(own("/library/4k", "Films").folder(&all), Some(&all[1]));
        assert_eq!(own("/library/movies", "").folder(&all), Some(&all[0]));
        assert_eq!(own("/library/4k", "").folder(&all), None);
        assert!(Own::default().folder(&all).is_none());
        assert!(Own::default().is_empty());
        assert!(!own("/library/movies", "").is_empty());
    }

    #[test]
    fn a_folder_kept_for_a_profile_takes_its_titles() {
        let kept = |relative: &str, profile: Option<&str>| LibraryDestination {
            root: "/media".into(),
            relative: relative.into(),
            plex_folder: None,
            profile: profile.map(Into::into),
        };
        let names = |found: Vec<LibraryDestination>| -> Vec<String> {
            found.into_iter().map(|d| d.relative).collect()
        };
        let all = [kept("movies", None), kept("4k", Some("uhd"))];
        assert_eq!(names(folders_for(&all, Some("uhd"))), ["4k", "movies"]);
        assert_eq!(names(folders_for(&all, Some("hd"))), ["movies"]);
        assert_eq!(names(folders_for(&all, None)), ["movies"]);
        let film = |folder: &str| format!("/media/{folder}/Film (1999)/Film.mkv");
        let goes = |profile, folder| {
            belongs(&all, Some(profile), &film(folder)).map(|d| d.relative.as_str())
        };
        assert_eq!(goes("uhd", "movies"), Some("4k"));
        assert_eq!(goes("uhd", "4k"), None);
        assert_eq!(goes("hd", "4k"), Some("movies"));
        assert_eq!(goes("hd", "movies"), None);
        // A file outside the library's folders belongs to none of them.
        assert_eq!(goes("uhd", "4kids"), None);

        // Every folder kept for a profile: a title of another one takes them in order, and stays.
        let both = [kept("movies", Some("hd")), kept("4k", Some("uhd"))];
        assert_eq!(names(folders_for(&both, Some("sd"))), ["movies", "4k"]);
        assert_eq!(names(folders_for(&both, Some("uhd"))), ["4k"]);
        assert!(belongs(&both, Some("sd"), &film("4k")).is_none());

        // None kept for a profile: the library as it was.
        let plain = [kept("movies", None), kept("4k", None)];
        assert_eq!(names(folders_for(&plain, Some("uhd"))), ["movies", "4k"]);
        assert!(belongs(&plain, Some("uhd"), &film("movies")).is_none());
    }
}
