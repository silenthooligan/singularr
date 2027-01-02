//! Guide data: the files a guide repository publishes for Radarr and Sonarr, read into types.
//!
//! A guide in the TRaSH layout names its folders in `metadata.json`. Each folder holds one kind
//! of file: custom formats, format groups, quality profiles and their groups, size tables,
//! naming templates and conflict sets, apart for each manager. This module reads those files.
//! It fetches nothing and stores nothing: the server's `guides` module does both.
//!
//! - [`blob`]: the git blob id of a file's bytes, the identity a listing gives each file.
//! - [`layout`]: `metadata.json`, the files of a listing that the catalog reads, the limits.
//! - [`item`]: one type per kind of file. A file that does not read as its kind has a reason.
//! - [`tables`]: the managers' numbers for sources, resolutions, languages and flags, named.
//! - [`text`]: a description reduced to plain text.
//! - [`catalog`]: the items of one revision together: what holds what.
//! - [`service`]: the profiles of a connected manager, put in the same shape.
//! - [`view`]: what a catalog answers to a page: the rows of each table, one item in full.
//!
//! Every text of a guide is data from outside. No path, key or size in it is trusted. A name,
//! a key or a label that is stored or shown has a length and holds no control character
//! ([`is_control`]). A description is reduced to plain text ([`text::Plain`]). No text of a
//! guide is markup-free by promise: whoever draws one escapes it.

pub mod blob;
pub mod catalog;
pub mod import;
pub mod item;
mod json;
pub mod layout;
pub mod scoring;
pub mod service;
pub mod tables;
pub mod text;
pub mod view;

#[cfg(test)]
mod hostile;
#[cfg(test)]
mod service_tests;
#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};
use std::fmt;

/// The manager a guide item is written for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum App {
    Radarr,
    Sonarr,
}

impl App {
    pub const ALL: [App; 2] = [App::Radarr, App::Sonarr];

    /// The word `metadata.json` and the catalog's rows use: `radarr`, `sonarr`.
    pub fn key(self) -> &'static str {
        match self {
            App::Radarr => "radarr",
            App::Sonarr => "sonarr",
        }
    }

    pub fn from_key(key: &str) -> Option<App> {
        App::ALL.into_iter().find(|app| app.key() == key)
    }
}

/// The app word of an item that belongs to no manager: a description serves both.
pub const SHARED: &str = "shared";

/// The kinds of item a catalog holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    CustomFormat,
    FormatGroup,
    QualityProfile,
    ProfileGroup,
    SizeTable,
    Naming,
    Conflicts,
    Description,
}

impl Kind {
    pub const ALL: [Kind; 8] = [
        Kind::CustomFormat,
        Kind::FormatGroup,
        Kind::QualityProfile,
        Kind::ProfileGroup,
        Kind::SizeTable,
        Kind::Naming,
        Kind::Conflicts,
        Kind::Description,
    ];

    /// The word the catalog's rows and the API use: `custom_format`, `size_table`.
    pub fn key(self) -> &'static str {
        match self {
            Kind::CustomFormat => "custom_format",
            Kind::FormatGroup => "format_group",
            Kind::QualityProfile => "quality_profile",
            Kind::ProfileGroup => "profile_group",
            Kind::SizeTable => "size_table",
            Kind::Naming => "naming",
            Kind::Conflicts => "conflicts",
            Kind::Description => "description",
        }
    }

    pub fn from_key(key: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|kind| kind.key() == key)
    }

    /// The key of `metadata.json` that names this kind's folders. A description has none: its
    /// folder is outside the layout `metadata.json` describes.
    pub fn metadata_key(self) -> Option<&'static str> {
        match self {
            Kind::CustomFormat => Some("custom_formats"),
            Kind::FormatGroup => Some("custom_format_groups"),
            Kind::QualityProfile => Some("quality_profiles"),
            Kind::ProfileGroup => Some("quality_profile_groups"),
            Kind::SizeTable => Some("qualities"),
            Kind::Naming => Some("naming"),
            Kind::Conflicts => Some("conflicts"),
            Kind::Description => None,
        }
    }

    pub fn from_metadata_key(key: &str) -> Option<Kind> {
        Kind::ALL
            .into_iter()
            .find(|kind| kind.metadata_key() == Some(key))
    }

    /// Whether a file of this kind carries a `trash_id`. The key of any other file is the
    /// token of its path ([`path_key`]).
    pub fn has_id(self) -> bool {
        matches!(
            self,
            Kind::CustomFormat | Kind::FormatGroup | Kind::QualityProfile | Kind::SizeTable
        )
    }
}

/// The reason a file does not read as its kind: 160 bytes at most, one line, no control
/// character. It is text from outside all the same: a reason can quote a key or a name of the
/// file.
///
/// A reason opens with its words: a few of them, the first with a capital, none of them a
/// place in the file. A place or a value to name follows a colon:
/// `Missing field: trash_id`, `Not text: specifications[2].fields.value`, `Not UTF-8 text`.
/// A person sees the words ([`Problem::words`]). The rest is the detail behind them
/// ([`Problem::detail`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct Problem(String);

impl Problem {
    /// The longest reason kept, in bytes. A file is data from outside: a key of any length
    /// must not become a reason of any length.
    pub const MAX: usize = 160;

    /// A reason from any text. Each control character becomes a space first
    /// ([`is_control`]). The text is then cut at [`Problem::MAX`] bytes, between two
    /// characters. The reason holds no more memory than its text.
    pub fn new(text: impl AsRef<str>) -> Problem {
        let text = text.as_ref();
        let mut out = String::with_capacity(text.len().min(Problem::MAX));
        for c in text.chars() {
            let c = if is_control(c) { ' ' } else { c };
            if out.len() + c.len_utf8() > Problem::MAX {
                break;
            }
            out.push(c);
        }
        Problem(out)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The reason in the words a person sees: what stands before its first colon.
    pub fn words(&self) -> &str {
        words_of(&self.0)
    }

    /// What follows the words: a place in the file, a value, a bound. None for a reason that
    /// is its words alone.
    pub fn detail(&self) -> Option<&str> {
        detail_of(&self.0)
    }

    /// The bytes of memory the reason holds, for the test of its bound.
    #[cfg(test)]
    pub(crate) fn held(&self) -> usize {
        self.0.capacity()
    }
}

/// The words of a reason as a store kept it: what stands before its first colon and space.
pub fn words_of(reason: &str) -> &str {
    reason.split_once(": ").map_or(reason, |(words, _)| words)
}

/// The detail of a reason as a store kept it: what follows its first colon and space.
pub fn detail_of(reason: &str) -> Option<&str> {
    reason
        .split_once(": ")
        .map(|(_, detail)| detail)
        .filter(|detail| !detail.is_empty())
}

impl<'de> Deserialize<'de> for Problem {
    /// A reason read back is bounded as a new one is.
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Problem, D::Error> {
        String::deserialize(deserializer).map(Problem::new)
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Whether a text is a key as a guide writes one: 1 to 64 characters of `A-Z a-z 0-9 . _ -`.
/// `.` and `..` are no keys: a key becomes a segment of an address. The guide's own keys are
/// 32 hexadecimal digits. The layout allows a slug.
pub fn is_key(text: &str) -> bool {
    (1..=64).contains(&text.len())
        && text != "."
        && text != ".."
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// The key of a file that has no `trash_id` that reads: `~` and the first twenty hexadecimal
/// digits of the SHA-1 of its whole path. A file of a kind without a `trash_id`, a file that is
/// no JSON, a file whose name this build does not read: each has such a key.
///
/// The key is one plain segment of an address, whatever the path holds. Two paths give two
/// keys. No key a guide writes can equal it: [`is_key`] takes no `~`.
pub fn path_key(path: &str) -> String {
    let digest = blob::sha1_hex(path.as_bytes());
    format!("~{}", &digest[..20])
}

/// Whether a text is a key of the catalog: a key a guide writes ([`is_key`]) or the token of a
/// path ([`path_key`]).
pub fn is_catalog_key(text: &str) -> bool {
    is_key(text)
        || text.strip_prefix('~').is_some_and(|rest| {
            rest.len() == 20
                && rest
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
}

/// Whether a character is one no name, key, label or reason of a guide may hold: a control
/// character (C0, DEL and C1), a bidirectional embedding, override or isolate (U+202A to
/// U+202E, U+2066 to U+2069), a line or paragraph separator (U+2028, U+2029).
///
/// A page shows such a text and a table stores it. A NUL is refused by PostgreSQL, a line
/// break splits a row of a log, an override turns the order of what follows it.
pub fn is_control(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{2028}' | '\u{2029}'
        )
}

/// Whether a character is one nobody sees on a page: a control character ([`is_control`]), a
/// character of no width (U+200B to U+200D, U+2060 to U+2064, U+FEFF), a mark of direction
/// (U+200E, U+200F, U+061C), the soft hyphen (U+00AD), a filler that shows as nothing
/// (U+115F, U+1160, U+3164, U+FFA0, U+180E) or a tag character (U+E0000 to U+E007F).
///
/// A pattern is shown with each of them written out ([`text::escaped`]). A name holds none of
/// them but the two joiners that scripts and emoji need ([`is_joiner`]).
pub fn is_unseen(c: char) -> bool {
    is_control(c)
        || matches!(
            c,
            '\u{00AD}'
                | '\u{061C}'
                | '\u{115F}'
                | '\u{1160}'
                | '\u{180E}'
                | '\u{200B}'..='\u{200F}'
                | '\u{2060}'..='\u{2064}'
                | '\u{3164}'
                | '\u{FEFF}'
                | '\u{FFA0}'
                | '\u{E0000}'..='\u{E007F}'
        )
}

/// The zero width non-joiner and joiner (U+200C, U+200D): Persian, the Indic scripts and
/// emoji are written with them. A name may hold them.
pub fn is_joiner(c: char) -> bool {
    matches!(c, '\u{200C}' | '\u{200D}')
}

/// Keys of a file that this build does not read: the guide's own notes on an item
/// (`trash_*`), a kind of episode that is new, an app or a kind `metadata.json` names that
/// this build does not know. The file still reads.
///
/// The keys are text from outside. A key is kept by name only if it keeps the rule of keys
/// ([`is_key`]: 64 characters, no control character). [`UnreadKeys::KEPT`] names are kept at
/// most. Every other one is counted.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UnreadKeys {
    /// The first keys by the file's order that keep the rule of keys.
    pub names: Vec<String>,
    /// How many more the file has: beyond the bound, or no key by the rule.
    pub more: usize,
}

impl UnreadKeys {
    /// The most names one list keeps.
    pub const KEPT: usize = 8;

    /// Note one key. `under` is the place of the key where it is not at the top of its file:
    /// `episodes`, `json_paths.radarr`. The name kept is the place, a dot and the key.
    pub fn note(&mut self, under: &str, key: &str) {
        if !is_key(key) || self.names.len() >= UnreadKeys::KEPT {
            self.more += 1;
            return;
        }
        let name = if under.is_empty() {
            key.to_owned()
        } else {
            format!("{under}.{key}")
        };
        if !self.names.contains(&name) {
            self.names.push(name);
        }
    }

    /// Take the keys of another list after this one's, under the same bound.
    pub fn take(&mut self, other: UnreadKeys) {
        self.more += other.more;
        for name in other.names {
            if self.names.len() >= UnreadKeys::KEPT {
                self.more += 1;
            } else if !self.names.contains(&name) {
                self.names.push(name);
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.names.is_empty() && self.more == 0
    }

    /// How many keys the list stands for.
    pub fn count(&self) -> usize {
        self.names.len() + self.more
    }

    /// The list as one line: the names, then the count of the others. Empty for no key.
    /// `trash_a trash_b and 3 more`.
    pub fn line(&self) -> String {
        let mut line = self.names.join(" ");
        if self.more > 0 {
            if !line.is_empty() {
                line.push_str(" and ");
            }
            line.push_str(&format!("{} more", self.more));
        }
        line
    }
}

/// A file's bytes as text: UTF-8 without a NUL. A text column holds no other file.
pub fn text_of(bytes: &[u8]) -> Result<&str, Problem> {
    match std::str::from_utf8(bytes) {
        Ok(text) if !text.contains('\0') => Ok(text),
        Ok(_) => Err(Problem::new("NUL character")),
        Err(_) => Err(Problem::new("Not UTF-8 text")),
    }
}
