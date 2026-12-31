//! The naming conventions a file is named by (`docs/profiles.md`, Naming), settled.
//!
//! A kind of name the saved model holds is named so. A kind it holds not is named as the manager
//! of its side names it: for movies the first Radarr, for shows the first Sonarr, in the
//! configuration's order, that has a format for the kind. The Naming page shows the same. The
//! first time Singularr names a file of a side, and when a library of that side moves to it, the
//! side is saved so ([`settle`]): from then on its names do not depend on a manager that is
//! disconnected later. Every kind of the side is saved at once, the Detailed preset for a kind no
//! manager has a format for. With no manager of the side nothing is saved, and the Detailed
//! preset names it.
//!
//! A manager's formats come with what it makes of a colon in a title ([`colon_of`]): each
//! convention taken from it writes a colon the same way, so `Mission: Impossible` gets the name
//! the manager gave it.
//!
//! A manager whose answer is needed and that does not give it holds the caller
//! ([`Unsettled::Unanswered`]): no file is named by another format meanwhile.

use super::saved::{self, Change, SaveError};
use crate::catalog::model::TitleKind;
use crate::core::journal::Journal;
use crate::engines::{ArrNaming, LibraryEngine};
use singularr_core::convention;
use singularr_core::profile::{Colon, Convention, Model, NameKind};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;

/// How long one manager is waited for.
const ASK: Duration = Duration::from_secs(10);
/// How often a save that met another save is tried again.
const TRIES: usize = 3;
/// What the save of a side is called in the saved model's versions.
pub const ADOPTED: &str = "naming_adopted";

/// Movies or shows: the side a kind of name belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Movies,
    Shows,
}

impl Side {
    /// The side of a title's kind as the catalog writes it: `movie`, else shows.
    pub fn of(kind: &str) -> Side {
        if kind == "movie" {
            Side::Movies
        } else {
            Side::Shows
        }
    }

    pub fn movies(self) -> bool {
        self == Side::Movies
    }

    fn holds(self, kind: NameKind) -> bool {
        kind.is_movie() == self.movies()
    }

    fn has(self, arr: &dyn LibraryEngine) -> bool {
        matches!(arr.engine().kind, TitleKind::Movie) == self.movies()
    }

    /// The subject of its save: `naming:movies`.
    fn subject(self) -> &'static str {
        if self.movies() {
            "naming:movies"
        } else {
            "naming:shows"
        }
    }
}

/// A manager's formats of its side in Singularr's tokens, a kind it has no usable format for
/// left out, and its tokens Singularr has none for.
pub fn translated(movies: bool, said: ArrNaming) -> (Vec<(NameKind, String)>, Vec<String>) {
    let formats = if movies {
        vec![
            (NameKind::MovieFolder, said.movie_folder),
            (NameKind::MovieFile, said.movie_file),
        ]
    } else {
        vec![
            (NameKind::SeriesFolder, said.series_folder),
            (NameKind::SeasonFolder, said.season_folder),
            (NameKind::EpisodeFile, said.episode_file),
        ]
    };
    let mut templates = Vec::new();
    let mut dropped = Vec::new();
    for (kind, format) in formats {
        let Some(format) = format else {
            continue;
        };
        let t = convention::from_manager(&format);
        dropped.extend(t.dropped);
        // A format that leaves nothing a name can be written from is no format.
        if convention::check(&t.template).is_ok() {
            templates.push((kind, t.template));
        }
    }
    (templates, dropped)
}

/// What a manager makes of a colon in a title, and whether it says so in a way Singularr has no
/// rule for (a replacement text of its own, Sonarr's "custom"): the smart rule then stands in.
/// A manager that says nothing of colons is read as smart, the way Sonarr wrote them before it
/// had the setting. One that replaces no refused character leaves the colon out, whatever its
/// rule.
pub fn colon_of(said: &ArrNaming) -> (Colon, bool) {
    if said.replace_illegal == Some(false) {
        return (Colon::Delete, false);
    }
    match said.colon.as_deref() {
        None => (Colon::Smart, false),
        Some(word) => match Colon::from_manager(word) {
            Some(colon) => (colon, false),
            None => (Colon::Smart, true),
        },
    }
}

/// The preset a manager's naming is offered and saved as: `from-radarr` for the first manager
/// of its side with a format, `from-<id>` for another.
pub fn preset_id(movies: bool, first: bool, id: &str) -> String {
    if first {
        format!("from-{}", if movies { "radarr" } else { "sonarr" })
    } else {
        format!("from-{id}")
    }
}

/// Why the conventions could not be settled.
#[derive(Debug)]
pub enum Unsettled {
    /// A manager whose naming the side needs did not say it: its integration id.
    Unanswered(String),
    Save(SaveError),
}

impl From<SaveError> for Unsettled {
    fn from(e: SaveError) -> Self {
        Unsettled::Save(e)
    }
}

/// The conventions as they are now, and what settling the side would save.
#[derive(Debug, Clone)]
pub struct Look {
    /// The convention of every kind.
    pub conventions: Vec<Convention>,
    /// The kinds of the side the saved model holds not, as its managers name them: what
    /// [`settle`] saves. Empty with the side saved, and with no manager of it.
    pub adopt: Vec<Convention>,
    /// The manager the first of them is from: its integration id.
    pub from: Option<String>,
    /// The side's first manager writes colons with a text of its own, which Singularr has no
    /// rule for: the smart rule was taken in its place.
    pub colon_unmatched: bool,
    /// The saved version this was read at; 0 with none.
    version: i64,
}

/// The conventions of every kind as they are now, the side's unsaved kinds as its managers name
/// them. Nothing is saved. Each manager of the side is asked in the configuration's order until
/// every kind the saved model holds not has a format; one that does not answer ends it.
pub async fn look(
    pool: &PgPool,
    arrs: &[Arc<dyn LibraryEngine>],
    side: Side,
) -> Result<Look, Unsettled> {
    let latest = saved::latest(pool).await?;
    let (held, version) = latest
        .as_ref()
        .map_or((&[][..], 0), |s| (&s.model.naming[..], s.version));
    let missing: Vec<NameKind> = NameKind::ALL
        .into_iter()
        .filter(|k| side.holds(*k) && !held.iter().any(|c| c.kind == *k))
        .collect();
    let mut adopt: Vec<Convention> = Vec::new();
    let mut from = None;
    // The colon rule of the side's first manager that has a format, and whether it has none
    // here.
    let mut side_colon: Option<(Colon, bool)> = None;
    // The managers of the side that had a format so far.
    let mut named = 0;
    for arr in arrs.iter().filter(|a| side.has(a.as_ref())) {
        if missing.iter().all(|k| adopt.iter().any(|c| c.kind == *k)) {
            break;
        }
        let id = arr.engine().id.clone();
        let said = match tokio::time::timeout(ASK, arr.naming()).await {
            Ok(Ok(said)) => said,
            Ok(Err(e)) => {
                tracing::warn!(manager = %id, error = %e, "a manager did not say how it names files");
                return Err(Unsettled::Unanswered(id));
            }
            Err(_) => {
                tracing::warn!(manager = %id, "a manager did not say in time how it names files");
                return Err(Unsettled::Unanswered(id));
            }
        };
        // An engine that has nothing to say about names.
        let Some(said) = said else {
            continue;
        };
        let (colon, unmatched) = colon_of(&said);
        let (templates, _) = translated(side.movies(), said);
        if templates.is_empty() {
            continue;
        }
        let preset = preset_id(side.movies(), named == 0, &id);
        named += 1;
        side_colon.get_or_insert((colon, unmatched));
        for (kind, template) in templates {
            if missing.contains(&kind) && !adopt.iter().any(|c| c.kind == kind) {
                adopt.push(Convention {
                    kind,
                    template,
                    preset: Some(preset.clone()),
                    rev: 0,
                    colon,
                });
                from.get_or_insert_with(|| id.clone());
            }
        }
    }
    let (side_colon, colon_unmatched) = side_colon.unwrap_or_default();
    if !adopt.is_empty() {
        // The side is saved whole: the default for a kind no manager has a format for, with the
        // colon rule of the side's first manager.
        for d in convention::defaults() {
            if missing.contains(&d.kind) && !adopt.iter().any(|c| c.kind == d.kind) {
                adopt.push(Convention {
                    colon: side_colon,
                    ..d
                });
            }
        }
    }
    Ok(Look {
        conventions: convention::in_force_with(held, &adopt),
        colon_unmatched: colon_unmatched && !adopt.is_empty(),
        adopt,
        from,
        version,
    })
}

/// A save that met another one: the saved model is read again.
fn met_another(e: &SaveError) -> bool {
    match e {
        SaveError::Conflict(_) => true,
        SaveError::Db(sqlx::Error::Database(d)) => d.is_unique_violation(),
        _ => false,
    }
}

/// The conventions of every kind, the side's saved: what [`look`] gives, and the kinds of the
/// side the saved model held not are saved as a new version of it (`naming_adopted`, by
/// `actor`). The policy in force does not change. With no saved model yet, `seed` gives the one
/// to start from. A save that meets another one reads again.
pub async fn settle(
    pool: &PgPool,
    journal: &Journal,
    arrs: &[Arc<dyn LibraryEngine>],
    side: Side,
    actor: &str,
    seed: &(dyn Fn() -> Model + Send + Sync),
) -> Result<Vec<Convention>, Unsettled> {
    let mut tries = 0;
    loop {
        let now = look(pool, arrs, side).await?;
        if now.adopt.is_empty() {
            return Ok(now.conventions);
        }
        tries += 1;
        let adopt = now.adopt.clone();
        let saved = saved::change_at(
            pool,
            journal,
            Change {
                action: ADOPTED,
                subject: side.subject(),
                actor,
            },
            Some(now.version),
            seed,
            |m| {
                for c in adopt {
                    if !m.naming.iter().any(|held| held.kind == c.kind) {
                        m.naming.push(c);
                    }
                }
                Ok(())
            },
        )
        .await;
        match saved {
            Ok(((), saved, _)) => {
                tracing::info!(
                    side = side.subject(),
                    version = saved.version,
                    from = now.from.as_deref().unwrap_or_default(),
                    "the naming conventions of a side are saved as its manager names files"
                );
                if now.colon_unmatched {
                    tracing::warn!(
                        side = side.subject(),
                        "the manager writes a colon with a text of its own; the smart rule was saved in its place"
                    );
                }
                return Ok(convention::in_force(&saved.model.naming));
            }
            Err(e) if met_another(&e) && tries < TRIES => {}
            Err(e) => return Err(e.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(templates: &[(NameKind, String)]) -> Vec<NameKind> {
        templates.iter().map(|(k, _)| *k).collect()
    }

    /// The formats the managers' guides recommend, as an installation has them: every kind of
    /// each side has a format a name can be written from.
    #[test]
    fn the_guides_formats_give_every_kind_of_a_side() {
        let radarr = ArrNaming {
            rename: true,
            movie_folder: Some("{Movie Title} ({Release Year}) {tmdb-{TmdbId}}".into()),
            movie_file: Some(
                "{Movie CleanTitle} {(Release Year)} {imdb-{ImdbId}} {edition-{Edition Tags}} \
                 {[Custom Formats]}{[Quality Full]}{[MediaInfo 3D]}\
                 {[MediaInfo VideoDynamicRangeType]}{[Mediainfo AudioCodec}\
                 { Mediainfo AudioChannels]}{[Mediainfo VideoCodec]}{-Release Group}"
                    .into(),
            ),
            ..ArrNaming::default()
        };
        let (templates, dropped) = translated(true, radarr);
        assert_eq!(
            kinds(&templates),
            [NameKind::MovieFolder, NameKind::MovieFile]
        );
        assert_eq!(templates[0].1, "{Title} ({Year}) {tmdb-{TmdbId}}");
        // The one token Singularr has none for is named, and left out of the template.
        assert_eq!(dropped, ["{[MediaInfo 3D]}"]);
        assert!(!templates[1].1.contains("3D"), "{}", templates[1].1);

        let sonarr = ArrNaming {
            rename: true,
            series_folder: Some("{Series Title} {tvdb-{TvdbId}}".into()),
            season_folder: Some("Season {season:00}".into()),
            episode_file: Some(
                "{Series TitleYear} - S{season:00}E{episode:00} - {Episode CleanTitle} \
                 [{Custom Formats}{Quality Full}]{[MediaInfo VideoDynamicRangeType]}\
                 {[Mediainfo AudioCodec}{ Mediainfo AudioChannels]}{[MediaInfo VideoCodec]}\
                 {-Release Group}"
                    .into(),
            ),
            ..ArrNaming::default()
        };
        let (templates, dropped) = translated(false, sonarr);
        assert_eq!(
            kinds(&templates),
            [
                NameKind::SeriesFolder,
                NameKind::SeasonFolder,
                NameKind::EpisodeFile
            ]
        );
        assert_eq!(templates[0].1, "{Title} {tvdb-{TvdbId}}");
        assert_eq!(templates[1].1, "Season {Season:00}");
        assert!(dropped.is_empty(), "{dropped:?}");
    }

    /// A format with a folder inside it, or one that leaves nothing after its unknown tokens,
    /// is no format: the kind is left to the next manager or to the detailed preset.
    #[test]
    fn a_format_no_name_can_be_written_from_is_left_out() {
        let said = ArrNaming {
            movie_folder: Some("{Movie Collection}/{Movie Title}".into()),
            movie_file: Some("{Movie Title} ({Release Year})".into()),
            ..ArrNaming::default()
        };
        let (templates, dropped) = translated(true, said);
        assert_eq!(
            templates,
            [(NameKind::MovieFile, "{Title} ({Year})".to_string())]
        );
        assert_eq!(dropped, ["{Movie Collection}"]);
        let nothing = ArrNaming {
            movie_folder: Some("{Movie Collection}".into()),
            ..ArrNaming::default()
        };
        assert!(translated(true, nothing).0.is_empty());
        // The other side's formats are not this side's.
        let shows_only = ArrNaming {
            series_folder: Some("{Series Title}".into()),
            ..ArrNaming::default()
        };
        assert!(translated(true, shows_only).0.is_empty());
    }

    #[test]
    fn a_manager_s_colon_rule_is_read_from_what_it_says() {
        let says = |colon: Option<&str>, replace: Option<bool>| ArrNaming {
            colon: colon.map(str::to_string),
            replace_illegal: replace,
            ..ArrNaming::default()
        };
        for (colon, replace, read) in [
            // Radarr's words and Sonarr's numbers.
            (Some("delete"), Some(true), (Colon::Delete, false)),
            (Some("dash"), Some(true), (Colon::Dash, false)),
            (Some("spaceDash"), Some(true), (Colon::SpaceDash, false)),
            (
                Some("spaceDashSpace"),
                Some(true),
                (Colon::SpaceDashSpace, false),
            ),
            (Some("smart"), Some(true), (Colon::Smart, false)),
            (Some("0"), None, (Colon::Delete, false)),
            (Some("3"), None, (Colon::SpaceDashSpace, false)),
            (Some("4"), Some(true), (Colon::Smart, false)),
            // Sonarr's own replacement text has no rule here: smart, and said.
            (Some("5"), Some(true), (Colon::Smart, true)),
            // Nothing said of colons: smart.
            (None, None, (Colon::Smart, false)),
            // No refused character is replaced: the colon is left out whatever the rule.
            (Some("smart"), Some(false), (Colon::Delete, false)),
            (Some("5"), Some(false), (Colon::Delete, false)),
        ] {
            assert_eq!(
                colon_of(&says(colon, replace)),
                read,
                "{colon:?} {replace:?}"
            );
        }
    }

    #[test]
    fn the_first_manager_of_a_side_is_its_preset_and_another_is_named_by_its_id() {
        assert_eq!(preset_id(true, true, "radarr-4k"), "from-radarr");
        assert_eq!(preset_id(false, true, "sonarr"), "from-sonarr");
        assert_eq!(preset_id(true, false, "radarr-4k"), "from-radarr-4k");
    }

    #[test]
    fn a_title_s_kind_gives_its_side() {
        assert_eq!(Side::of("movie"), Side::Movies);
        assert_eq!(Side::of("show"), Side::Shows);
        assert!(
            Side::Movies.holds(NameKind::MovieFile) && !Side::Movies.holds(NameKind::EpisodeFile)
        );
        assert!(Side::Shows.holds(NameKind::SeasonFolder));
    }
}
