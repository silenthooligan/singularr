//! How long the editions of a movie run: `rules/edition-lengths.tsv`, from TheDiscDB's open data
//! (`tools/edition_lengths.py`). TMDB keeps one running time per movie; the discs name the edition
//! each of their movies is, to the second. A file nothing else names the edition of is the one
//! whose length it has: 3:13:55 of Kingdom of Heaven is the Director's Cut Roadshow.

use super::{EditionList, EditionRead};
use std::collections::HashMap;
use std::sync::LazyLock;

const SHIPPED: &str = include_str!("../../../../rules/edition-lengths.tsv");

/// How many seconds a file may run longer or shorter than the disc: a studio logo, a cut at a
/// frame. The list keeps no two editions of a movie closer than twice this and more.
const WITHIN: i64 = 8;

/// The editions of a movie as the discs name them, each with its lengths in seconds.
type Listed = Vec<(&'static str, Vec<i64>)>;

static LENGTHS: LazyLock<HashMap<i64, Listed>> = LazyLock::new(|| {
    let mut out: HashMap<i64, Listed> = HashMap::new();
    for line in SHIPPED.lines().filter(|l| !l.starts_with('#')) {
        let mut fields = line.split('\t');
        let (Some(id), Some(name), Some(lengths)) = (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        if let Ok(id) = id.parse() {
            let lengths = lengths.split(',').filter_map(|s| s.parse().ok()).collect();
            out.entry(id).or_default().push((name, lengths));
        }
    }
    out
});

/// The edition of the movie (a TMDB id) that runs this many seconds, as the disc names it. None:
/// the movie is not on the list, or no edition of it has this length.
pub fn edition_of(tmdb: i64, seconds: i64) -> Option<&'static str> {
    LENGTHS
        .get(&tmdb)?
        .iter()
        .find(|(_, lengths)| lengths.iter().any(|l| (l - seconds).abs() <= WITHIN))
        .map(|(name, _)| *name)
}

/// The edition of a movie's file by how long it runs, for one nothing else names. None too for the
/// default edition: a file that says nothing already is that one.
pub fn read(list: &EditionList, tmdb: Option<i64>, seconds: Option<i64>) -> Option<EditionRead> {
    let read = list.read_text(edition_of(tmdb?, seconds?)?)?;
    (read.key != list.default_edition().key).then_some(read)
}

/// `3:13:55`, as media info writes a running time.
pub fn seconds(run_time: &str) -> Option<i64> {
    let parts: Vec<i64> = run_time
        .trim()
        .split(':')
        .map(|p| p.split('.').next().unwrap_or(p).parse().ok())
        .collect::<Option<_>>()?;
    match parts[..] {
        [h, m, s] => Some(h * 3600 + m * 60 + s),
        [m, s] => Some(m * 60 + s),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_length_names_the_edition_the_disc_has() {
        let runs = |tmdb, time| edition_of(tmdb, seconds(time).unwrap());
        let list = EditionList::shipped();
        let roadshow = runs(1495, "3:13:55").unwrap();
        assert_eq!(
            list.read_text(roadshow).unwrap().key,
            "directors-cut-roadshow"
        );
        let plain = runs(1495, "3:09:33").unwrap();
        assert_eq!(list.read_text(plain).unwrap().key, "directors-cut");
        assert_eq!(runs(1495, "2:24:37"), Some("Theatrical Cut"));
        assert_eq!(read(list, Some(1495), Some(8677)), None);
        assert_eq!(
            read(list, Some(1495), Some(11633)).unwrap().label,
            "Director's Cut Roadshow"
        );
        // Neither of them, and a movie nobody listed.
        assert_eq!(runs(1495, "3:11:00"), None);
        assert_eq!(runs(1, "3:13:55"), None);
        assert_eq!(seconds("01:52"), Some(112));
        assert_eq!(seconds("long"), None);
    }

    /// The list is written by a script: each name reads as one edition, and no length of a movie
    /// is two editions'.
    #[test]
    fn every_listed_edition_reads_and_stands_apart() {
        let list = EditionList::shipped();
        assert!(LENGTHS.len() >= 60, "{} movies", LENGTHS.len());
        for (id, editions) in LENGTHS.iter() {
            for (name, lengths) in editions {
                let read = list
                    .read_text(name)
                    .unwrap_or_else(|| panic!("{id}: {name}"));
                assert!(read.marked && !lengths.is_empty(), "{id}: {name}");
                for l in lengths {
                    assert_eq!(edition_of(*id, *l), Some(*name), "{id}: {l}");
                    for (other, theirs) in editions.iter().filter(|(o, _)| o != name) {
                        assert!(
                            theirs.iter().all(|t| (t - l).abs() > 2 * WITHIN),
                            "{id}: {name} and {other}"
                        );
                    }
                }
            }
        }
    }
}
