//! What a file's sound and subtitle tracks say of themselves: read alike by the reading of a library
//! and by the step runner.

use crate::flow::languages::{common_name, terminology};
use std::collections::BTreeMap;

/// What a title says of a track that is not the film's own sound.
const ASIDE: [&str; 6] = [
    "commentary",
    "director",
    "descriptive",
    "description",
    "narration",
    "sdh",
];
/// The flags of such a track, as ffprobe names them.
pub const ASIDE_FLAGS: [&str; 3] = ["comment", "visual_impaired", "descriptions"];
/// What the name of a track for the hard of hearing has as a word of its own.
const HEARING: [&str; 4] = ["sdh", "cc", "hi", "hearing"];

/// A forced track has at most this share of the full one's cues,
pub const MOST_CUES: f64 = 0.92;
/// and at least this many.
pub const LEAST_CUES: usize = 5;

/// The names of a sound track call it a commentary or a description.
pub fn aside(names: &str) -> bool {
    let names = names.to_lowercase();
    ASIDE.iter().any(|w| names.contains(w))
}

/// The language a track's code names, one Norwegian and one Chinese. `None`: it names none.
pub fn spoken(code: &str) -> Option<&'static str> {
    common_name(terminology(code).unwrap_or(code))
}

/// A sound track in another language than the title's original one. One whose language is not named
/// is none.
pub fn dub(language: &str, original: &str) -> bool {
    spoken(language).is_some_and(|l| spoken(original).is_some_and(|o| l != o))
}

/// A name has one of these as a word of its own.
fn says(name: &str, words: &[&str]) -> bool {
    name.split(|c: char| !c.is_alphanumeric() && c != '_')
        .any(|w| words.iter().any(|l| w.eq_ignore_ascii_case(l)))
}

/// A subtitle track's name calls it forced.
pub fn forced(name: &str) -> bool {
    says(name, &["forced"])
}

/// A subtitle track's name calls it one for the hard of hearing.
pub fn hearing(name: &str) -> bool {
    says(name, &HEARING)
}

/// A subtitle track of text inside a file.
#[derive(Debug, Clone, Copy)]
pub struct Text<'a> {
    pub language: &'a str,
    pub name: &'a str,
    pub forced: bool,
    pub hearing: bool,
    /// How many cues it has, where the file says.
    pub cues: Option<u64>,
}

/// Whether a language may have a forced track that is not marked as one: a track named so, or one
/// with clearly fewer cues than another. Only their text tells for certain.
pub fn unmarked_forced(tracks: &[Text<'_>]) -> bool {
    let mut languages: BTreeMap<&str, Vec<&Text<'_>>> = BTreeMap::new();
    for t in tracks {
        languages.entry(t.language).or_default().push(t);
    }
    languages.values().any(|of| {
        if of.iter().any(|t| t.forced) {
            return false;
        }
        if of.iter().any(|t| forced(t.name)) {
            return true;
        }
        let cues: Vec<u64> = of
            .iter()
            .filter(|t| !t.hearing && !hearing(t.name))
            .filter_map(|t| t.cues)
            .collect();
        let (Some(least), Some(most)) = (cues.iter().min(), cues.iter().max()) else {
            return false;
        };
        *least >= LEAST_CUES as u64 && *least as f64 <= MOST_CUES * *most as f64
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dub_is_in_another_known_language() {
        assert!(dub("fra", "eng") && dub("deu", "en"));
        for (language, original) in [
            ("eng", "en"),
            ("nob", "nor"),
            ("yue", "zho"),
            ("und", "eng"),
            ("zxx", "eng"),
            ("mul", "eng"),
            ("qaa", "eng"),
            ("fra", "und"),
        ] {
            assert!(!dub(language, original), "{language} {original}");
        }
        assert!(aside("Director's Commentary") && !aside("Surround 5.1"));
    }

    #[test]
    fn a_language_with_a_smaller_track_may_have_a_forced_one() {
        let text = |name: &'static str, cues: u64| Text {
            language: "eng",
            name,
            forced: false,
            hearing: false,
            cues: Some(cues),
        };
        let full = text("English", 1200);
        assert!(unmarked_forced(&[full, text("", 40)]));
        assert!(unmarked_forced(&[text("Forced", 40)]));
        // One that is mostly in another language has many.
        assert!(unmarked_forced(&[full, text("", 900)]));
        let marked = Text {
            forced: true,
            ..text("", 40)
        };
        let french = Text {
            language: "fra",
            ..text("", 40)
        };
        let unknown = Text {
            cues: None,
            ..text("", 0)
        };
        let deaf = Text {
            hearing: true,
            ..text("", 1500)
        };
        for none in [
            vec![],
            vec![full],
            vec![full, marked],
            vec![full, french],
            vec![full, unknown],
            vec![full, deaf],
            vec![full, text("English SDH", 1500)],
            vec![full, text("", 1190)],
            vec![full, text("", 3)],
        ] {
            assert!(!unmarked_forced(&none), "{none:?}");
        }
    }
}
