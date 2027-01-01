//! The name: where each file to place would go and the name it would have, under the naming
//! convention in force, checked before anything is recorded. The title's folder when the library
//! has one, else the first destination with room and the folders the convention names; a file
//! name that reads back as the same title, episodes, quality and cut; nothing over a file the
//! decision did not choose to replace.

use super::decide::{self, Found};
use super::matching::Title;
use super::model::{FileRow, ImportRow, Named};
use crate::catalog::defined::LibraryDestination;
use regex::Regex;
use singularr_core::convention::{self, Facts, ManagerFile};
use singularr_core::decision::title_words;
use singularr_core::edition::EditionList;
use singularr_core::naming::parse_library_name;
use singularr_core::profile::{Colon, Convention, NameKind};
use singularr_core::release::ParsedRelease;
use singularr_platform::storage::{folders, tree};
use singularr_sdk::numbers::at_tmdb;
use std::io;
use std::path::Path;
use std::sync::LazyLock;

pub const OCCUPIED: &str = "Name in use";
pub const UNAVAILABLE: &str = "Library folder unavailable";
pub const NO_ROOM: &str = "Not enough space";
pub const TOO_LONG: &str = "Name too long";
pub const NO_QUALITY: &str = "No quality in the file name";

/// The room a destination keeps beyond the file.
const SPARE: u64 = 1 << 30;

/// Required when selecting a destination for a new title folder. A title
/// with an existing folder already has its destination.
pub(crate) fn new_title_bytes(size: u64) -> u64 {
    size.saturating_add(SPARE)
}

/// The title as its record names it, for names.
#[derive(Debug, Clone, Default)]
pub struct Record {
    pub title: String,
    pub year: Option<i32>,
    /// `tt0133093`.
    pub imdb: Option<String>,
    pub tvdb: Option<i64>,
    /// The season's episode titles by number.
    pub episode_titles: Vec<(i32, Option<String>)>,
}

/// What the name step reads.
pub struct Context<'a> {
    pub row: &'a ImportRow,
    pub title: &'a Title,
    pub record: &'a Record,
    pub conventions: &'a [Convention],
    pub editions: &'a EditionList,
    pub destinations: &'a [LibraryDestination],
    pub found: &'a Found,
}

/// What the name step made of one file.
#[derive(Debug, Clone, PartialEq)]
pub enum Naming {
    Named {
        destination: String,
        named: Named,
    },
    /// The file waits: why, as a class and words.
    Wait(&'static str, String),
    /// The file is refused: why.
    Refused(String),
}

/// The template of a kind of name under the conventions in force, with its revision and what
/// it makes of a colon.
fn template(conventions: &[Convention], kind: NameKind) -> (String, u32, Colon) {
    conventions
        .iter()
        .find(|c| c.kind == kind)
        .map(|c| (c.template.clone(), c.rev, c.colon))
        .unwrap_or_else(|| {
            let p = convention::PRESETS[0];
            (p.template(kind).to_string(), 0, Colon::Smart)
        })
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> io::Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(io::Error::other)
}

/// A folder or file name the library can hold: not empty, `.` or `..`, no `/`, no control
/// character, at most 255 bytes, and no space or dot at its end nor space at its start, which
/// SMB and Windows clients cannot keep. No character nobody sees either (an override of
/// direction, a character of no width, the soft hyphen): a name that shows as another is not
/// written. The two joiners that scripts and emoji are written with are kept.
pub(super) fn usable(name: &str) -> Result<(), String> {
    if name.len() > 255 {
        return Err(TOO_LONG.to_string());
    }
    if name.trim().is_empty()
        || !folders::valid_relative(name)
        || name.contains('/')
        || name.ends_with(['.', ' '])
        || name.starts_with(' ')
        || name
            .chars()
            .any(|c| singularr_core::guide::is_unseen(c) && !singularr_core::guide::is_joiner(c))
    {
        return Err("Name not usable".to_string());
    }
    Ok(())
}

/// The facts a name is written from: the title's, the file's own (its name, else the release's
/// where it names no quality) and its probe's where the name says nothing.
fn facts_of(file: &FileRow, parsed: &ParsedRelease, ctx: &Context<'_>) -> Facts {
    let mut facts = Facts::of_release(parsed);
    if let Some(p) = file.probed() {
        let probed = probed(&p);
        if facts.codec.is_none() {
            facts.codec = probed.codec;
        }
        if facts.hdr.is_none() {
            facts.hdr = probed.hdr.filter(|h| !h.trim().is_empty());
        }
        if facts.audio.is_none() {
            facts.audio = probed.audio;
            facts.audio_codec = facts.audio_codec.or(probed.audio_codec);
            facts.audio_channels = facts.audio_channels.or(probed.audio_channels);
        }
    }
    facts.title = Some(ctx.record.title.clone());
    facts.year = ctx.record.year.map(i64::from);
    facts.tmdb_id = at_tmdb(ctx.row.tmdb_id);
    facts.imdb_id = ctx.record.imdb.clone();
    facts.tvdb_id = ctx.record.tvdb;
    if ctx.row.show() {
        let first = file.episodes.first().copied();
        facts.season = file.season.map(i64::from);
        facts.episode = first.map(i64::from);
        facts.last_episode = file.episodes.last().copied().map(i64::from);
        facts.episode_title = ctx
            .record
            .episode_titles
            .iter()
            .find(|(n, _)| Some(*n) == first)
            .and_then(|(_, t)| t.clone());
        facts.edition = None;
    } else {
        let default = ctx.editions.default_edition().key.clone();
        facts.edition = file
            .cut
            .as_deref()
            .filter(|k| *k != default)
            .and_then(|_| file.cut_label.clone());
    }
    facts
}

/// Whether a file name reads back as the same title, year, episodes, quality and cut: else what
/// the convention lacks.
fn reads_back(
    name: &str,
    file: &FileRow,
    parsed: &ParsedRelease,
    facts: &Facts,
    colon: Colon,
    ctx: &Context<'_>,
) -> Result<(), String> {
    let add = |token: &str| format!("Naming convention needs {token}");
    let back = parse_library_name(name).to_release();
    let title = title_words(back.title.as_deref().unwrap_or(""));
    let wanted = &ctx.record.title;
    let cleaned = convention::clean_title(wanted);
    // The title as it stands and as the managers clean it, and each as the convention's colon
    // rule writes it: a colon left out joins what stood around it (`3:10` is named `310`).
    let same = [
        title_words(wanted),
        title_words(&cleaned),
        title_words(&colon.write(wanted)),
        title_words(&colon.write(&cleaned)),
    ]
    .contains(&title);
    if !same {
        return Err(add("{Title}"));
    }
    let row = ctx.row;
    if !row.show() && ctx.record.year.is_some() && back.year.map(i32::from) != ctx.record.year {
        return Err(add("{Year}"));
    }
    if row.show() {
        let mut episodes: Vec<i32> = back.episodes.iter().map(|e| i32::from(*e)).collect();
        episodes.sort_unstable();
        if back.season.map(i32::from) != file.season || episodes != file.episodes {
            return Err(add("{Season} and {Episode}"));
        }
    }
    if parsed.quality().is_none() {
        return Err(NO_QUALITY.to_string());
    }
    if back.quality() != parsed.quality() || facts.quality_title.is_none() {
        return Err(add("{Quality}"));
    }
    if !row.show() {
        let cut = file
            .cut
            .clone()
            .unwrap_or_else(|| ctx.editions.default_edition().key.clone());
        if ctx.editions.read_file(name).key != cut {
            return Err(add("{Edition}"));
        }
    }
    Ok(())
}

/// A file's name under the convention in force, with the convention's template and revision.
struct Written {
    name: String,
    template: String,
    rev: u32,
}

/// The name the convention gives a file, as `parsed` reads it now: one the library can keep, that
/// reads back as the same file. Else why it has none.
fn written(
    file: &FileRow,
    parsed: &ParsedRelease,
    facts: &Facts,
    ctx: &Context<'_>,
) -> Result<Written, String> {
    let kind = if ctx.row.show() {
        NameKind::EpisodeFile
    } else {
        NameKind::MovieFile
    };
    let (template, rev, colon) = template(ctx.conventions, kind);
    let stem = convention::render_as(&template, facts, colon);
    let name = match file.name().rsplit_once('.') {
        Some((_, ext)) if !ext.is_empty() => format!("{stem}.{ext}"),
        _ => stem,
    };
    usable(&name)?;
    reads_back(&name, file, parsed, facts, colon, ctx)?;
    Ok(Written {
        name,
        template,
        rev,
    })
}

/// The facts of a file's own streams.
fn probed(p: &super::model::Probed) -> Facts {
    let info = p.manager_info();
    Facts::default().with_manager(&ManagerFile {
        media_info: Some(&info),
        ..ManagerFile::default()
    })
}

/// The episode's title as a library's file name has it: between the episode and the brackets.
fn own_title(name: &str) -> Option<&str> {
    static AFTER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\bS\d{1,3}E\d{1,3}(?:-?E\d{1,3})*\s+-\s+([^\[\{]+?)\s*(?:[\[\{]|$)")
            .expect("the pattern is fixed")
    });
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    AFTER.captures(stem)?.get(1).map(|m| m.as_str())
}

/// The name the convention gives a file the library holds already, from what its own name and its
/// probe say of it. Where the two disagree on a codec, the file was converted since it was named:
/// its streams are right. A title the episode's name has stays while no source knows one.
pub(super) fn held(file: &FileRow, ctx: &Context<'_>) -> Result<String, String> {
    let parsed = parse_library_name(file.name()).to_release();
    if parsed.quality().is_none() {
        return Err(NO_QUALITY.to_string());
    }
    let mut facts = facts_of(file, &parsed, ctx);
    if let Some(p) = file.probed() {
        facts = facts.corrected_by(&probed(&p));
    }
    let none = |t: Option<&str>| t.is_none_or(convention::is_placeholder_title);
    if ctx.row.show()
        && none(facts.episode_title.as_deref())
        && let Some(own) = own_title(file.name()).filter(|t| !none(Some(t)))
    {
        facts.episode_title = Some(own.to_string());
    }
    written(file, &parsed, &facts, ctx).map(|w| w.name)
}

/// The destination of one file: its folders below a destination's root and its name, checked.
pub async fn name_file(file: &FileRow, ctx: &Context<'_>) -> Naming {
    target(file, ctx, None).await
}

pub(super) async fn target(file: &FileRow, ctx: &Context<'_>, original: Option<&str>) -> Naming {
    let show = ctx.row.show();
    let (parsed, _) = decide::read_name(file, ctx.row);
    let facts = facts_of(file, &parsed, ctx);
    let (folder_kind, file_kind) = if show {
        (NameKind::SeriesFolder, NameKind::EpisodeFile)
    } else {
        (NameKind::MovieFolder, NameKind::MovieFile)
    };
    let title_facts = Facts {
        title: facts.title.clone(),
        year: facts.year,
        tmdb_id: facts.tmdb_id,
        imdb_id: facts.imdb_id.clone(),
        tvdb_id: facts.tvdb_id,
        season: facts.season,
        ..Facts::default()
    };
    // The folder: the title's when the library has one, else the first destination with room.
    let size = file
        .size_bytes
        .and_then(|n| u64::try_from(n).ok())
        .unwrap_or(0);
    let (root, mut path, held_folder) = match ctx.found {
        Found::One(f) => (f.root.clone(), vec![f.below.clone()], true),
        Found::Several => {
            return Naming::Wait("several_folders", decide::SEVERAL.to_string());
        }
        Found::Unread => return Naming::Wait("current_unknown", decide::UNKNOWN.to_string()),
        Found::None => {
            let mut visible = false;
            let mut chosen = None;
            for d in ctx.destinations {
                let (root, relative) = (d.root.clone(), d.relative.trim_matches('/').to_string());
                let page =
                    blocking(move || folders::folder(Path::new(&root), &relative, "", false))
                        .await
                        .ok()
                        .flatten();
                let Some(page) = page.filter(|p| p.facts.visible == Some(true)) else {
                    continue;
                };
                visible = true;
                if page
                    .facts
                    .available_bytes
                    .is_some_and(|n| n >= new_title_bytes(size))
                {
                    chosen = Some(d);
                    break;
                }
            }
            let Some(d) = chosen else {
                return if visible {
                    let need = i64::try_from(new_title_bytes(size)).unwrap_or(i64::MAX);
                    Naming::Wait(
                        "no_room",
                        format!("{NO_ROOM}, {} needed", crate::core::units::size(need)),
                    )
                } else {
                    Naming::Wait("folder_unavailable", UNAVAILABLE.to_string())
                };
            };
            let (folder_template, _, colon) = template(ctx.conventions, folder_kind);
            let name = convention::render_as(&folder_template, &title_facts, colon);
            if let Err(why) = usable(&name) {
                return Naming::Refused(why);
            }
            let below = d.relative.trim_matches('/');
            let mut parts = Vec::new();
            if !below.is_empty() {
                parts.push(below.to_string());
            }
            parts.push(name);
            (d.root.clone(), vec![parts.join("/")], false)
        }
    };
    if show {
        // The season's folder: the one the show's folder has, else the convention's.
        let season = file.season.unwrap_or(0);
        let mut existing = None;
        if held_folder {
            let (r, below) = (root.clone(), path[0].clone());
            match blocking(move || tree::list(Path::new(&r), &below, super::examine::ENTRIES)).await
            {
                Ok(Ok(Some(entries))) => {
                    existing = entries
                        .into_iter()
                        .filter(|e| e.kind == tree::EntryKind::Folder)
                        .find(|e| decide::season_of_folder(&e.relative) == Some(season))
                        .map(|e| e.relative);
                }
                Ok(Ok(None)) => {}
                _ => return Naming::Wait("current_unknown", decide::UNKNOWN.to_string()),
            }
        }
        let name = match existing {
            Some(name) => name,
            None => {
                let (season_template, _, colon) = template(ctx.conventions, NameKind::SeasonFolder);
                let name = convention::render_as(&season_template, &title_facts, colon);
                if let Err(why) = usable(&name) {
                    return Naming::Refused(why);
                }
                name
            }
        };
        path.push(name);
    }
    let Written {
        name,
        template,
        rev,
    } = match written(file, &parsed, &facts, ctx) {
        Ok(w) => w,
        Err(why) => return Naming::Refused(why),
    };
    let below = format!("{}/{name}", path.join("/"));
    // An occupied name: nothing is written over a file the decision did not choose to replace.
    let (r, b) = (root.clone(), below.clone());
    match blocking(move || tree::held::free(Path::new(&r), &b)).await {
        Ok(Ok(true)) => {}
        Ok(Ok(false)) if original == Some(format!("{root}/{below}").as_str()) => {}
        Ok(Ok(false)) => return Naming::Wait("occupied", OCCUPIED.to_string()),
        _ => return Naming::Wait("folder_unavailable", UNAVAILABLE.to_string()),
    }
    Naming::Named {
        destination: format!("{root}/{below}"),
        named: Named {
            root,
            folders: path,
            file: name,
            held_folder,
            kind: file_kind.key().to_string(),
            template,
            rev,
            facts: serde_json::to_value(&facts).unwrap_or_default(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_smb_cannot_keep_is_not_usable() {
        assert!(usable("Fixture Film (1999)").is_ok());
        for name in ["Film...", "Film ", " Film", ".", "..", "", "a/b", "a\u{7}b"] {
            assert!(usable(name).is_err(), "{name:?}");
        }
        assert_eq!(usable(&"x".repeat(256)), Err(TOO_LONG.to_string()));
    }

    #[test]
    fn a_name_with_a_character_nobody_sees_is_not_usable() {
        // An override that turns the order of what follows, a space of no width, a byte order
        // mark, an isolate, a soft hyphen: the name reads otherwise than it is.
        for name in [
            "Film\u{202E}vkm.(2001)",
            "Film\u{200B} (2001)",
            "\u{FEFF}Film (2001)",
            "Film\u{2066} (2001)",
            "Fi\u{00AD}lm (2001)",
        ] {
            assert_eq!(usable(name), Err("Name not usable".to_string()), "{name:?}");
        }
        // The joiners that scripts and emoji are written with stay.
        for name in [
            "\u{0645}\u{06CC}\u{200C}\u{0634}\u{0648}\u{062F} (2001)",
            "Film \u{1F469}\u{200D}\u{1F467} (2001)",
        ] {
            assert_eq!(usable(name), Ok(()), "{name:?}");
        }
    }
}
