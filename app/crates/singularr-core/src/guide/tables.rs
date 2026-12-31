//! The managers' numbers, named.
//!
//! A specification of a custom format names a source, a resolution, a language or a flag by
//! the number the manager gives it. The two managers number sources and flags differently.
//! Each table here states one manager's numbers. A number outside its table has no name.

use super::App;

type Table = &'static [(i64, &'static str)];

const RADARR_SOURCES: Table = &[
    (0, "Unknown"),
    (1, "CAM"),
    (2, "TELESYNC"),
    (3, "TELECINE"),
    (4, "WORKPRINT"),
    (5, "DVD"),
    (6, "TV"),
    (7, "WEBDL"),
    (8, "WEBRIP"),
    (9, "BLURAY"),
];

const SONARR_SOURCES: Table = &[
    (0, "Unknown"),
    (1, "Television"),
    (2, "TelevisionRaw"),
    (3, "Web"),
    (4, "WebRip"),
    (5, "DVD"),
    (6, "Bluray"),
    (7, "BlurayRaw"),
];

const RADARR_MODIFIERS: Table = &[
    (0, "None"),
    (1, "Regional"),
    (2, "Screener"),
    (3, "RawHD"),
    (4, "BRDisk"),
    (5, "Remux"),
];

const RESOLUTIONS: Table = &[
    (0, "Unknown"),
    (360, "360p"),
    (480, "480p"),
    (540, "540p"),
    (576, "576p"),
    (720, "720p"),
    (1080, "1080p"),
    (2160, "2160p"),
];

const RADARR_FLAGS: Table = &[
    (1, "Freeleech"),
    (2, "Halfleech"),
    (4, "DoubleUpload"),
    (8, "PTP Golden"),
    (16, "PTP Approved"),
    (32, "Internal"),
    (64, "AHD Internal"),
    (128, "Scene"),
    (256, "Freeleech75"),
    (512, "Freeleech25"),
    (1024, "AHD UserRelease"),
    (2048, "Nuked"),
];

const SONARR_FLAGS: Table = &[
    (1, "Freeleech"),
    (2, "Halfleech"),
    (4, "DoubleUpload"),
    (8, "Internal"),
    (16, "Scene"),
    (32, "Freeleech75"),
    (64, "Freeleech25"),
    (128, "Nuked"),
    (256, "Subtitles"),
];

const SONARR_RELEASE_TYPES: Table = &[
    (0, "Unknown"),
    (1, "SingleEpisode"),
    (2, "MultiEpisode"),
    (3, "SeasonPack"),
    (4, "MultiSeasonPack"),
];

/// The number both managers give the title's original language.
pub const ORIGINAL_LANGUAGE: i64 = -2;

/// The languages both managers number alike.
const LANGUAGES: Table = &[
    (ORIGINAL_LANGUAGE, "Original"),
    (0, "Unknown"),
    (1, "English"),
    (2, "French"),
    (3, "Spanish"),
    (4, "German"),
    (5, "Italian"),
    (6, "Danish"),
    (7, "Dutch"),
    (8, "Japanese"),
    (9, "Icelandic"),
    (10, "Chinese"),
    (11, "Russian"),
    (12, "Polish"),
    (13, "Vietnamese"),
    (14, "Swedish"),
    (15, "Norwegian"),
    (16, "Finnish"),
    (17, "Turkish"),
    (18, "Portuguese"),
    (19, "Flemish"),
    (20, "Greek"),
    (21, "Korean"),
    (22, "Hungarian"),
    (23, "Hebrew"),
    (24, "Lithuanian"),
    (25, "Czech"),
];

/// From 26 on the two managers differ.
const RADARR_LANGUAGES: Table = &[(-1, "Any"), (26, "Hindi"), (27, "Romanian")];
const SONARR_LANGUAGES: Table = &[(26, "Arabic"), (27, "Hindi")];

fn named(table: Table, value: i64) -> Option<&'static str> {
    table
        .iter()
        .find(|(number, _)| *number == value)
        .map(|(_, name)| *name)
}

/// The name of a source number.
pub fn source(app: App, value: i64) -> Option<&'static str> {
    match app {
        App::Radarr => named(RADARR_SOURCES, value),
        App::Sonarr => named(SONARR_SOURCES, value),
    }
}

/// The name of a quality modifier number. Radarr alone has modifiers.
pub fn modifier(value: i64) -> Option<&'static str> {
    named(RADARR_MODIFIERS, value)
}

/// The name of a resolution number: `1080p`.
pub fn resolution(value: i64) -> Option<&'static str> {
    named(RESOLUTIONS, value)
}

/// The name of an indexer flag. A specification names one flag.
pub fn indexer_flag(app: App, value: i64) -> Option<&'static str> {
    named(indexer_flags(app), value)
}

pub fn indexer_flags(app: App) -> &'static [(i64, &'static str)] {
    match app {
        App::Radarr => RADARR_FLAGS,
        App::Sonarr => SONARR_FLAGS,
    }
}

/// The name of a release type number. Sonarr alone has release types.
pub fn release_type(value: i64) -> Option<&'static str> {
    named(SONARR_RELEASE_TYPES, value)
}

/// The name of a language number.
pub fn language(app: App, value: i64) -> Option<&'static str> {
    named(LANGUAGES, value).or_else(|| match app {
        App::Radarr => named(RADARR_LANGUAGES, value),
        App::Sonarr => named(SONARR_LANGUAGES, value),
    })
}

pub fn language_id(app: App, name: &str) -> Option<i64> {
    let own = match app {
        App::Radarr => RADARR_LANGUAGES,
        App::Sonarr => SONARR_LANGUAGES,
    };
    LANGUAGES
        .iter()
        .chain(own)
        .find(|(_, label)| label.eq_ignore_ascii_case(name))
        .map(|(id, _)| *id)
}

/// Every table of an app by a word, for a test that walks them.
#[cfg(test)]
pub(crate) fn all(app: App) -> Vec<(&'static str, Vec<(i64, &'static str)>)> {
    let own = |shared: Table, apart: Table| shared.iter().chain(apart).copied().collect();
    match app {
        App::Radarr => vec![
            ("source", RADARR_SOURCES.to_vec()),
            ("modifier", RADARR_MODIFIERS.to_vec()),
            ("resolution", RESOLUTIONS.to_vec()),
            ("flag", RADARR_FLAGS.to_vec()),
            ("language", own(LANGUAGES, RADARR_LANGUAGES)),
        ],
        App::Sonarr => vec![
            ("source", SONARR_SOURCES.to_vec()),
            ("resolution", RESOLUTIONS.to_vec()),
            ("flag", SONARR_FLAGS.to_vec()),
            ("release type", SONARR_RELEASE_TYPES.to_vec()),
            ("language", own(LANGUAGES, SONARR_LANGUAGES)),
        ],
    }
}
