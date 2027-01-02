//! A file that holds several episodes of a season in one video, where its name says only one: the
//! episodes the owner says it holds, and the ones its length says it may hold.
use super::changes::Given;
use crate::metadata::record::{EpisodeRecord, EpisodeSpan};
use std::collections::HashMap;

/// Episodes one file can be said to hold.
const LONGEST: i32 = 50;
/// How far a file's length may be from its episodes' together: the minutes a listed time is rounded
/// by, the titles that run once, and a source at 25 frames a second.
const MINUTES: f64 = 5.0;
const SHARE: f64 = 0.08;

impl EpisodeSpan {
    pub fn numbers(self) -> Vec<i32> {
        (self.first..=self.last).collect()
    }

    /// From the first to the last, and no more than one file holds.
    pub fn usable(self) -> bool {
        self.first >= 0 && self.last >= self.first && self.last - self.first < LONGEST
    }
}

/// The videos of one season and the episodes each holds: as the owner says, else as its name does.
pub(super) struct Season<'a> {
    pub season: Option<i32>,
    /// By path.
    pub files: HashMap<String, Vec<i32>>,
    /// None: the record of the season could not be read.
    pub listed: Option<&'a [EpisodeRecord]>,
    /// The minutes an episode of the show usually runs.
    pub usual: Option<i32>,
}

impl<'a> Season<'a> {
    pub fn of(
        season: Option<i32>,
        listed: Option<&'a [EpisodeRecord]>,
        usual: Option<i32>,
        files: impl Iterator<Item = (String, Vec<i32>)>,
        given: &Given,
    ) -> Season<'a> {
        let holds = |path: &str, named| given.episodes.get(path).map_or(named, |s| s.numbers());
        Season {
            season,
            files: files
                .map(|(path, named)| {
                    let holds = holds(&path, named);
                    (path, holds)
                })
                .collect(),
            listed,
            usual,
        }
    }

    /// Whether another file than this one holds an episode.
    fn held(&self, path: &str, episode: i32) -> bool {
        self.files
            .iter()
            .any(|(other, holds)| other != path && holds.contains(&episode))
    }

    /// Why a file cannot be given these episodes: the season does not have one, or another file has
    /// it. `named`: what its name says it holds.
    pub fn refuses(&self, path: &str, named: &[i32], span: EpisodeSpan) -> Option<String> {
        let (Some(listed), Some(season)) = (self.listed, self.season) else {
            return Some("The season's episodes could not be read.".to_string());
        };
        let numbers = span.numbers();
        if let Some(n) = numbers
            .iter()
            .find(|n| !listed.iter().any(|e| e.number == **n))
        {
            return Some(format!("Season {season} has no episode {n}."));
        }
        numbers
            .iter()
            .find(|n| !named.contains(n) && self.held(path, **n))
            .map(|n| format!("Episode {n} has a file of its own."))
    }

    /// The episodes a file holds going by its length, where its name says fewer.
    pub fn likely(&self, path: &str, named: &[i32], seconds: Option<f64>) -> Option<EpisodeSpan> {
        if self.season == Some(0) {
            return None;
        }
        likely(named, seconds? / 60.0, self.listed?, self.usual, |n| {
            self.held(path, n)
        })
    }
}

/// The episodes in a row, from a file's own on, that run together as long as the file does: its
/// own, and those after it that are out and have no file. An episode listed without a running time
/// counts with the show's `usual` one. None when its own fit best, when nothing fits, or when
/// nobody says how long an episode runs. `named` is in order.
pub fn likely(
    named: &[i32],
    minutes: f64,
    season: &[EpisodeRecord],
    usual: Option<i32>,
    held: impl Fn(i32) -> bool,
) -> Option<EpisodeSpan> {
    let (first, own) = (*named.first()?, *named.last()?);
    let runs = |n: i32| {
        let e = season.iter().find(|e| e.number == n)?;
        let minutes = e.runtime.filter(|m| *m > 0);
        minutes.or(usual.filter(|m| *m > 0)).map(f64::from)
    };
    let mut listed = (first..=own).map(runs).sum::<Option<f64>>()?;
    let mut best = (own, listed);
    for n in own + 1..first + LONGEST {
        let out = season
            .iter()
            .any(|e| e.number == n && e.state != "unaired" && e.file.is_none());
        let Some(more) = runs(n).filter(|_| out && !held(n)) else {
            break;
        };
        listed += more;
        if (minutes - listed).abs() < (minutes - best.1).abs() {
            best = (n, listed);
        }
    }
    let (last, listed) = best;
    let near = (minutes - listed).abs() <= MINUTES.max(listed * SHARE);
    (last > own && near).then_some(EpisodeSpan { first, last })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn season(runtimes: &[Option<i32>]) -> Vec<EpisodeRecord> {
        (1..)
            .zip(runtimes)
            .map(|(number, runtime)| EpisodeRecord {
                tmdb_episode_id: None,
                number,
                title: None,
                air_date: None,
                runtime: *runtime,
                overview: None,
                still: None,
                state: "missing".into(),
                file: None,
            })
            .collect()
    }

    fn likely(
        named: &[i32],
        minutes: f64,
        season: &[EpisodeRecord],
        held: impl Fn(i32) -> bool,
    ) -> Option<EpisodeSpan> {
        super::likely(named, minutes, season, None, held)
    }

    fn span(first: i32, last: i32) -> Option<EpisodeSpan> {
        Some(EpisodeSpan { first, last })
    }

    #[test]
    fn a_file_as_long_as_its_season_holds_the_season() {
        let three = season(&[Some(33); 3]);
        assert_eq!(likely(&[1], 100.65, &three, |_| false), span(1, 3));
        // Two of them, or the one its name says.
        assert_eq!(likely(&[1], 67.0, &three, |_| false), span(1, 2));
        assert_eq!(likely(&[1], 34.0, &three, |_| false), None);
        assert_eq!(likely(&[2], 64.0, &three, |_| false), span(2, 3));
        // Its name says two already.
        assert_eq!(likely(&[1, 2], 67.0, &three, |_| false), None);
        assert_eq!(likely(&[1, 2], 100.0, &three, |_| false), span(1, 3));
    }

    #[test]
    fn a_long_episode_is_one_episode() {
        // A double-length opening, listed as such, and one whose next episode has its own file.
        let opening = season(&[Some(90), Some(45), Some(45)]);
        assert_eq!(likely(&[1], 88.0, &opening, |_| false), None);
        let even = season(&[Some(45); 3]);
        assert_eq!(likely(&[1], 90.0, &even, |n| n == 2), None);
        // Longer than all there is, or between two.
        assert_eq!(likely(&[1], 180.0, &even, |_| false), None);
        assert_eq!(likely(&[1], 66.0, &even, |_| false), None);
    }

    #[test]
    fn nothing_is_said_without_every_running_time_or_before_an_episode_is_out() {
        let gap = season(&[Some(45), None, Some(45)]);
        assert_eq!(likely(&[1], 135.0, &gap, |_| false), None);
        assert_eq!(
            likely(&[1], 45.0, &season(&[None, Some(45)]), |_| false),
            None
        );
        let mut soon = season(&[Some(45); 2]);
        soon[1].state = "unaired".into();
        assert_eq!(likely(&[1], 90.0, &soon, |_| false), None);
        assert_eq!(likely(&[], 90.0, &soon, |_| false), None);
    }

    /// As TMDB lists a docuseries of three parts: no episode's time, and the show's three.
    #[test]
    fn an_episode_without_a_running_time_runs_as_long_as_the_show_usually_does() {
        let bare = season(&[None; 3]);
        let usual = |minutes| super::likely(&[1], minutes, &bare, Some(33), |_| false);
        assert_eq!(usual(100.65), span(1, 3));
        assert_eq!(usual(34.0), None);
        // Its own time counts where it has one.
        let mixed = season(&[Some(60), None]);
        assert_eq!(
            super::likely(&[1], 93.0, &mixed, Some(33), |_| false),
            span(1, 2)
        );
    }

    #[test]
    fn a_file_is_not_given_an_episode_of_another_file_or_of_no_season() {
        let listed = season(&[Some(33); 3]);
        let files = [("a", vec![1]), ("b", vec![3])].map(|(p, e)| (p.to_string(), e));
        let given = Given::default();
        let of = |listed, n| Season::of(Some(n), listed, None, files.clone().into_iter(), &given);
        let one = of(Some(&listed[..]), 1);
        let asks = |first, last| one.refuses("a", &[1], EpisodeSpan { first, last });
        assert_eq!(asks(1, 2), None);
        assert_eq!(
            asks(1, 3).as_deref(),
            Some("Episode 3 has a file of its own.")
        );
        assert_eq!(asks(1, 4).as_deref(), Some("Season 1 has no episode 4."));
        assert!(
            of(None, 1)
                .refuses("a", &[1], EpisodeSpan { first: 1, last: 2 })
                .is_some()
        );
        assert_eq!(one.likely("a", &[1], Some(4000.0)), span(1, 2));
        // Specials follow no order.
        assert_eq!(
            of(Some(&listed[..]), 0).likely("a", &[1], Some(4000.0)),
            None
        );
    }

    #[test]
    fn a_span_has_an_order_and_an_end() {
        let usable = |first, last| EpisodeSpan { first, last }.usable();
        assert!(usable(1, 1) && usable(1, 50) && usable(0, 2));
        assert!(!usable(2, 1) && !usable(1, 51) && !usable(-1, 2));
    }
}
