//! One type per kind of guide file. [`read`] reads a file into its type.
//!
//! A reader asks a file for every key it knows and refuses a key it does not know, by name. A
//! key of the managers that this build cannot read may change what the item means. The guide's
//! own notes are the exception: a top-level key that starts `trash_` and is new to this build
//! is listed in `unread`. The file still reads.
//!
//! A file that does not read is kept in the catalog with its reason ([`Read::item`]). One bad
//! file hides no other.
//!
//! Every text that is stored or shown has one rule. A name, a label, the name of a score set
//! or of a naming scheme has 1 to [`NAME_MAX`] characters. A pattern, a template or an address
//! has 1 to [`TEXT_MAX`]. None holds a control character ([`super::is_control`]). A file that
//! breaks the rule is refused by the place of the text. A pattern is the exception: it is
//! kept as written, whatever characters it holds. A page shows it by its escapes
//! ([`text::escaped`]). A description is reduced to plain text as it is read ([`Plain`]).

use super::json::{self, Fields, Json};
use super::text::Plain;
use super::{
    App, Kind, Problem, UnreadKeys, is_control, is_joiner, is_key, is_unseen, path_key, text,
    text_of,
};
use serde::Serialize;
use std::collections::BTreeMap;

/// The longest name or label read, in characters: a format's name, the name of a score set,
/// of a scheme, of a quality. A longer one refuses its file: a name is stored and shown.
pub const NAME_MAX: usize = 200;
/// The longest pattern, template or address read, in characters.
pub const TEXT_MAX: usize = 4096;
/// The one control character a pattern may hold.
pub const BACKSPACE: char = '\u{8}';

/// A file of the catalog, read.
#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    CustomFormat(CustomFormat),
    FormatGroup(FormatGroup),
    QualityProfile(QualityProfile),
    ProfileGroups(ProfileGroups),
    SizeTable(SizeTable),
    Naming(Naming),
    Conflicts(Conflicts),
    /// A description, reduced to plain text.
    Description(text::Description),
}

/// A file as the catalog lists it.
#[derive(Debug, Clone, PartialEq)]
pub struct Read {
    /// The file's `trash_id`. A file of a kind that has none, or whose `trash_id` does not
    /// read: the token of its path ([`path_key`]).
    pub key: String,
    /// The file's own name for itself, else the file name without its ending.
    pub name: String,
    /// The content, or the reason the file does not read as its kind.
    pub item: Result<Item, Problem>,
}

/// Reads one file of the catalog as its kind.
///
/// `app` is none for a description alone. `path` is the file's path in the guide. `body` is
/// the file's bytes: a file that is no UTF-8 text is refused by that name, as a file that
/// holds a NUL is.
pub fn read(app: Option<App>, kind: Kind, path: &str, body: &[u8]) -> Read {
    let stem = stem_of(path);
    let body = match text_of(body) {
        Ok(body) => body,
        Err(problem) => {
            return Read {
                key: path_key(path),
                name: stem.to_owned(),
                item: Err(problem),
            };
        }
    };
    if kind == Kind::Description {
        return Read {
            key: path_key(path),
            name: stem.to_owned(),
            item: Ok(Item::Description(text::description(body))),
        };
    }
    let Some(app) = app else {
        return Read {
            key: path_key(path),
            name: stem.to_owned(),
            item: Err(Problem::new("No app")),
        };
    };
    let value = match json::parse(body) {
        Ok(value) => value,
        Err(problem) => {
            return Read {
                key: path_key(path),
                name: stem.to_owned(),
                item: Err(problem),
            };
        }
    };
    // The key and the name are read apart from the rest: a file with one wrong field still
    // shows under its own key and name. A name that breaks the rule of names is none: the
    // file then shows under its file name.
    let peek = |key: &str| match &value {
        Json::Object(entries) => {
            entries
                .iter()
                .find(|(k, _)| k == key)
                .and_then(|(_, v)| match v {
                    Json::Text(text) if name_rule(text.trim()).is_ok() => Some(text.trim()),
                    _ => None,
                })
        }
        _ => None,
    };
    let key = match peek("trash_id") {
        Some(id) if kind.has_id() && is_key(id) => id.to_owned(),
        _ => path_key(path),
    };
    let name = match kind {
        Kind::SizeTable => peek("type"),
        Kind::CustomFormat | Kind::FormatGroup | Kind::QualityProfile => peek("name"),
        _ => None,
    }
    .unwrap_or(stem)
    .to_owned();
    let item = match kind {
        Kind::CustomFormat => custom_format(app, &value).map(Item::CustomFormat),
        Kind::FormatGroup => format_group(&value).map(Item::FormatGroup),
        Kind::QualityProfile => quality_profile(&value).map(Item::QualityProfile),
        Kind::ProfileGroup => profile_groups(&value).map(Item::ProfileGroups),
        Kind::SizeTable => size_table(&value).map(Item::SizeTable),
        Kind::Naming => naming(app, &value).map(Item::Naming),
        Kind::Conflicts => conflicts(&value).map(Item::Conflicts),
        Kind::Description => unreachable!("answered above"),
    };
    Read { key, name, item }
}

/// The file name of a path without its ending: `amzn` of `docs/json/radarr/cf/amzn.json`.
pub fn stem_of(path: &str) -> &str {
    let file = path.rsplit('/').next().unwrap_or(path);
    match file.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem,
        _ => file,
    }
}

// ---- custom formats ---------------------------------------------------------------------

/// A custom format: the specifications a release must meet and the guide's points for it.
#[derive(Debug, Clone, PartialEq)]
pub struct CustomFormat {
    pub trash_id: String,
    pub name: String,
    /// The manager writes the format's name into the file names it gives.
    pub in_file_names: bool,
    /// The guide's points by score set. A profile that names no set uses `default`.
    pub scores: BTreeMap<String, i64>,
    /// The guide's page of test cases for the format's patterns.
    pub regex_url: Option<String>,
    /// The format's own `trash_description`, reduced as it is read.
    pub description: Option<Plain>,
    pub specifications: Vec<Specification>,
    /// The guide's own keys that this build does not read.
    pub unread: UnreadKeys,
}

impl CustomFormat {
    /// The points in a score set: the set's own, else the `default` set's, else none.
    pub fn points(&self, score_set: &str) -> Option<i64> {
        self.scores
            .get(score_set)
            .or_else(|| self.scores.get(DEFAULT_SCORE_SET))
            .copied()
    }
}

/// The score set of a profile that names none.
pub const DEFAULT_SCORE_SET: &str = "default";

/// One condition of a custom format.
#[derive(Debug, Clone, PartialEq)]
pub struct Specification {
    pub name: String,
    /// The answer of the test is turned around first.
    pub negate: bool,
    /// Among the specifications of one kind every required one must hold.
    pub required: bool,
    pub test: Test,
}

/// What one specification asks of a release. The numbers are the manager's own
/// ([`super::tables`] names them).
#[derive(Debug, Clone, PartialEq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Test {
    /// A pattern found in the release title.
    ReleaseTitle(String),
    /// A pattern found in the release group.
    ReleaseGroup(String),
    /// A pattern found in the edition. Radarr alone.
    Edition(String),
    Source(i64),
    Resolution(i64),
    /// Radarr alone: Remux, BR-DISK, Screener.
    QualityModifier(i64),
    IndexerFlag(i64),
    /// Sonarr alone: a single episode, a season pack.
    ReleaseType(i64),
    /// `except` set: any language but this one.
    Language {
        value: i64,
        except: bool,
    },
    /// A size in gigabytes.
    Size {
        min: f64,
        max: f64,
    },
    /// A year. Radarr alone.
    Year {
        min: i64,
        max: i64,
    },
}

impl Test {
    /// The word of this kind of test for an API: `release_title`, `quality_modifier`.
    pub fn kind(&self) -> &'static str {
        match self {
            Test::ReleaseTitle(_) => "release_title",
            Test::ReleaseGroup(_) => "release_group",
            Test::Edition(_) => "edition",
            Test::Source(_) => "source",
            Test::Resolution(_) => "resolution",
            Test::QualityModifier(_) => "quality_modifier",
            Test::IndexerFlag(_) => "indexer_flag",
            Test::ReleaseType(_) => "release_type",
            Test::Language { .. } => "language",
            Test::Size { .. } => "size",
            Test::Year { .. } => "year",
        }
    }

    /// The name the managers and the guide's files give this kind.
    pub fn implementation(&self) -> &'static str {
        match self {
            Test::ReleaseTitle(_) => "ReleaseTitleSpecification",
            Test::ReleaseGroup(_) => "ReleaseGroupSpecification",
            Test::Edition(_) => "EditionSpecification",
            Test::Source(_) => "SourceSpecification",
            Test::Resolution(_) => "ResolutionSpecification",
            Test::QualityModifier(_) => "QualityModifierSpecification",
            Test::IndexerFlag(_) => "IndexerFlagSpecification",
            Test::ReleaseType(_) => "ReleaseTypeSpecification",
            Test::Language { .. } => "LanguageSpecification",
            Test::Size { .. } => "SizeSpecification",
            Test::Year { .. } => "YearSpecification",
        }
    }
}

fn custom_format(app: App, value: &Json) -> Result<CustomFormat, Problem> {
    let mut top = Fields::top(value)?;
    let trash_id = key_at(&mut top, "trash_id")?;
    let name = name_at(&mut top, "name")?;
    let in_file_names = top
        .flag_opt("includeCustomFormatWhenRenaming")?
        .unwrap_or(false);
    let mut scores = BTreeMap::new();
    for (set, points) in top.ints_opt("trash_scores")?.unwrap_or_default() {
        scores.insert(label(set, "a score set's name in trash_scores")?, points);
    }
    let regex_url = written_opt(top.text_opt("trash_regex")?, "trash_regex")?;
    let description = described(top.text_opt("trash_description")?);
    let mut specifications = Vec::new();
    for (i, entry) in top.list("specifications")?.iter().enumerate() {
        specifications.push(specification(app, entry, format!("specifications[{i}]"))?);
    }
    Ok(CustomFormat {
        trash_id,
        name,
        in_file_names,
        scores,
        regex_url,
        description,
        specifications,
        unread: top.done()?,
    })
}

fn specification(app: App, value: &Json, at: String) -> Result<Specification, Problem> {
    let mut entry = Fields::below(value, at)?;
    let name = name_at(&mut entry, "name")?;
    let implementation = entry.text("implementation")?;
    let negate = entry.flag("negate")?;
    let required = entry.flag("required")?;
    let mut fields = entry.object("fields")?;
    // A pattern is kept as the guide writes it. It may hold a backspace: two files of the
    // pinned copy write one where a word boundary was meant (`"\b"` in JSON). Any other
    // control character refuses the file: a NUL written as a JSON escape would be one. No
    // saved model can hold it. A page shows a pattern through `text::escaped`.
    let pattern = |fields: &mut Fields<'_>| -> Result<String, Problem> {
        let path = fields.path("value");
        let text = fields.text("value")?;
        if text.len() > TEXT_MAX * 4 || text.chars().count() > TEXT_MAX {
            return Err(broken("Too long", &path, TEXT_MAX));
        }
        if text.chars().any(|c| is_control(c) && c != BACKSPACE) {
            return Err(broken("Control character", &path, TEXT_MAX));
        }
        Ok(text.to_owned())
    };
    let test = match (implementation, app) {
        ("ReleaseTitleSpecification", _) => Test::ReleaseTitle(pattern(&mut fields)?),
        ("ReleaseGroupSpecification", _) => Test::ReleaseGroup(pattern(&mut fields)?),
        ("EditionSpecification", App::Radarr) => Test::Edition(pattern(&mut fields)?),
        ("SourceSpecification", _) => Test::Source(fields.int("value")?),
        ("ResolutionSpecification", _) => Test::Resolution(fields.int("value")?),
        ("QualityModifierSpecification", App::Radarr) => {
            Test::QualityModifier(fields.int("value")?)
        }
        ("IndexerFlagSpecification", _) => Test::IndexerFlag(fields.int("value")?),
        ("ReleaseTypeSpecification", App::Sonarr) => Test::ReleaseType(fields.int("value")?),
        ("LanguageSpecification", _) => Test::Language {
            value: fields.int("value")?,
            except: fields.flag_opt("exceptLanguage")?.unwrap_or(false),
        },
        ("SizeSpecification", _) => Test::Size {
            min: fields.number("min")?,
            max: fields.number("max")?,
        },
        ("YearSpecification", App::Radarr) => Test::Year {
            min: fields.int("min")?,
            max: fields.int("max")?,
        },
        (other, _) => return Err(Problem::new(format!("Unknown specification: {other}"))),
    };
    fields.close()?;
    entry.close()?;
    Ok(Specification {
        name,
        negate,
        required,
        test,
    })
}

// ---- format groups ----------------------------------------------------------------------

/// A group of custom formats the guide offers together.
#[derive(Debug, Clone, PartialEq)]
pub struct FormatGroup {
    pub trash_id: String,
    pub name: String,
    /// The group's `trash_description`, reduced as it is read.
    pub description: Option<Plain>,
    /// The guide's sync tools switch the group on for the profiles it names.
    pub default: bool,
    pub members: Vec<GroupMember>,
    /// The quality profiles the group is written for: name and `trash_id`, in the file's order.
    pub profiles: Vec<(String, String)>,
    pub unread: UnreadKeys,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupMember {
    pub trash_id: String,
    pub name: String,
    /// The member goes with the group. A member that is not required is a choice.
    pub required: bool,
    /// For a member that is a choice: whether the guide picks it.
    pub default: Option<bool>,
}

fn format_group(value: &Json) -> Result<FormatGroup, Problem> {
    let mut top = Fields::top(value)?;
    let trash_id = key_at(&mut top, "trash_id")?;
    let name = name_at(&mut top, "name")?;
    let description = described(top.text_opt("trash_description")?);
    // The guide writes this flag as the text "true" or "false".
    let default = match top.any_opt("default") {
        None => false,
        Some(Json::Bool(flag)) => *flag,
        Some(Json::Text(text)) if text == "true" => true,
        Some(Json::Text(text)) if text == "false" => false,
        Some(_) => return Err(Problem::new("Not true or false: default")),
    };
    let mut members = Vec::new();
    for (i, entry) in top.list("custom_formats")?.iter().enumerate() {
        let mut member = Fields::below(entry, format!("custom_formats[{i}]"))?;
        members.push(GroupMember {
            trash_id: key_at(&mut member, "trash_id")?,
            name: name_at(&mut member, "name")?,
            required: member.flag("required")?,
            default: member.flag_opt("default")?,
        });
        member.close()?;
    }
    let mut named = top.object("quality_profiles")?;
    let profiles = keyed(named.pairs("include")?, "quality_profiles.include")?;
    named.close()?;
    Ok(FormatGroup {
        trash_id,
        name,
        description,
        default,
        members,
        profiles,
        unread: top.done()?,
    })
}

// ---- quality profiles -------------------------------------------------------------------

/// A quality profile of the guide: the qualities it allows, its numbers, its custom formats.
#[derive(Debug, Clone, PartialEq)]
pub struct QualityProfile {
    pub trash_id: String,
    pub name: String,
    /// The profile's `trash_description`, reduced as it is read.
    pub description: Option<Plain>,
    /// The guide's page about the profile.
    pub url: Option<String>,
    /// The guide's number for the order of profiles.
    pub group: i64,
    /// The score set the profile takes its custom formats' points from.
    pub score_set: Option<String>,
    pub upgrade_allowed: bool,
    /// The name of the item at which upgrades stop.
    pub cutoff: String,
    pub min_format_score: i64,
    pub cutoff_format_score: i64,
    pub min_upgrade_format_score: i64,
    /// Radarr: `Original`, `Any` or a language's name.
    pub language: Option<String>,
    /// The qualities in the file's order: the best first.
    pub items: Vec<QualityItem>,
    /// The custom formats the profile always holds: name and `trash_id`, in the file's order.
    pub formats: Vec<(String, String)>,
    /// The size table the profile suggests: a label and the table's `trash_id`.
    pub size_table: Option<(String, String)>,
    pub visible: Option<String>,
    pub unread: UnreadKeys,
}

impl QualityProfile {
    /// The score set the profile's points come from.
    pub fn score_set(&self) -> &str {
        self.score_set.as_deref().unwrap_or(DEFAULT_SCORE_SET)
    }
}

/// One step of a profile: a quality, or several merged into one step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QualityItem {
    pub name: String,
    pub allowed: bool,
    /// The qualities merged into this step. Empty: the step is the quality of its name.
    pub members: Vec<String>,
}

fn quality_profile(value: &Json) -> Result<QualityProfile, Problem> {
    let mut top = Fields::top(value)?;
    let trash_id = key_at(&mut top, "trash_id")?;
    let name = name_at(&mut top, "name")?;
    let mut items = Vec::new();
    for (i, entry) in top.list("items")?.iter().enumerate() {
        let at = format!("items[{i}]");
        let mut item = Fields::below(entry, at.clone())?;
        let mut members = Vec::new();
        if let Some(list) = item.list_opt("items")? {
            for (j, member) in list.iter().enumerate() {
                let path = format!("{at}.items[{j}]");
                members.push(label(json::as_text(member, &path)?, &path)?);
            }
        }
        items.push(QualityItem {
            name: name_at(&mut item, "name")?,
            allowed: item.flag("allowed")?,
            members,
        });
        item.close()?;
    }
    let cutoff = name_at(&mut top, "cutoff")?;
    if !items.iter().any(|item| item.name == cutoff) {
        return Err(Problem::new("Unknown cutoff: no quality of that name"));
    }
    let size_table = match top.object_opt("trash_quality_definition")? {
        None => None,
        Some(mut table) => {
            let labels: Vec<String> = table.unasked().map(str::to_owned).collect();
            let [label] = labels.as_slice() else {
                return Err(Problem::new("Not one size table: trash_quality_definition"));
            };
            let id = table.text(label)?;
            if !is_key(id) {
                return Err(Problem::new(format!(
                    "Not a key: trash_quality_definition.{label}"
                )));
            }
            Some((
                self::label(label, "the label in trash_quality_definition")?,
                id.to_owned(),
            ))
        }
    };
    Ok(QualityProfile {
        trash_id,
        name,
        description: described(top.text_opt("trash_description")?),
        url: written_opt(top.text_opt("trash_url")?, "trash_url")?,
        group: top.int("group")?,
        score_set: label_opt(top.text_opt("trash_score_set")?, "trash_score_set")?,
        upgrade_allowed: top.flag("upgradeAllowed")?,
        cutoff,
        min_format_score: top.int("minFormatScore")?,
        cutoff_format_score: top.int("cutoffFormatScore")?,
        min_upgrade_format_score: top.int("minUpgradeFormatScore")?,
        language: label_opt(top.text_opt("language")?, "language")?,
        items,
        formats: keyed(top.pairs("formatItems")?, "formatItems")?,
        size_table,
        visible: label_opt(top.text_opt("visible")?, "visible")?,
        unread: top.done()?,
    })
}

// ---- profile groups ---------------------------------------------------------------------

/// The guide's grouping of its quality profiles: one file, the groups in display order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileGroups {
    pub groups: Vec<ProfileGroup>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileGroup {
    pub name: String,
    /// The profiles of the group: a slug and the profile's `trash_id`, in the file's order.
    pub profiles: Vec<(String, String)>,
}

fn profile_groups(value: &Json) -> Result<ProfileGroups, Problem> {
    let Json::List(entries) = value else {
        return Err(Problem::new("Not a list"));
    };
    let mut groups = Vec::new();
    for (i, entry) in entries.iter().enumerate() {
        let at = format!("[{i}]");
        let mut group = Fields::below(entry, at.clone())?;
        groups.push(ProfileGroup {
            name: name_at(&mut group, "name")?,
            profiles: keyed(group.pairs("profiles")?, &format!("{at}.profiles"))?,
        });
        group.close()?;
    }
    Ok(ProfileGroups { groups })
}

// ---- size tables ------------------------------------------------------------------------

/// A table of sizes by quality, in megabytes per minute of runtime.
#[derive(Debug, Clone, PartialEq)]
pub struct SizeTable {
    pub trash_id: String,
    /// The guide's word for what the table is for: `movie`, `series`, `anime`.
    pub kind: String,
    pub qualities: Vec<SizeRow>,
    pub unread: UnreadKeys,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SizeRow {
    pub quality: String,
    pub min: f64,
    pub preferred: f64,
    pub max: f64,
}

fn size_table(value: &Json) -> Result<SizeTable, Problem> {
    let mut top = Fields::top(value)?;
    let trash_id = key_at(&mut top, "trash_id")?;
    let kind = name_at(&mut top, "type")?;
    let mut qualities = Vec::new();
    for (i, entry) in top.list("qualities")?.iter().enumerate() {
        let at = format!("qualities[{i}]");
        let mut row = Fields::below(entry, at.clone())?;
        let size = |row: &mut Fields<'_>, key: &str| -> Result<f64, Problem> {
            let value = row.number(key)?;
            if value < 0.0 {
                return Err(Problem::new(format!("Below zero: {at}.{key}")));
            }
            Ok(value)
        };
        qualities.push(SizeRow {
            quality: name_at(&mut row, "quality")?,
            min: size(&mut row, "min")?,
            preferred: size(&mut row, "preferred")?,
            max: size(&mut row, "max")?,
        });
        row.close()?;
    }
    Ok(SizeTable {
        trash_id,
        kind,
        qualities,
        unread: top.done()?,
    })
}

// ---- naming -----------------------------------------------------------------------------

/// The guide's naming templates of one manager, in the manager's own tokens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Naming {
    pub templates: Vec<NamingTemplate>,
    /// Kinds of episode this build does not read: `episodes.sports`.
    pub unread: UnreadKeys,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamingTemplate {
    pub kind: NameKind,
    /// The guide's key for the variant: `default`, `plex-imdb`, `p2p-scene`.
    pub scheme: String,
    pub template: String,
}

/// What a naming template names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NameKind {
    MovieFolder,
    MovieFile,
    SeriesFolder,
    SeasonFolder,
    EpisodeFile,
    DailyEpisodeFile,
    AnimeEpisodeFile,
}

impl NameKind {
    pub fn key(self) -> &'static str {
        match self {
            NameKind::MovieFolder => "movie_folder",
            NameKind::MovieFile => "movie_file",
            NameKind::SeriesFolder => "series_folder",
            NameKind::SeasonFolder => "season_folder",
            NameKind::EpisodeFile => "episode_file",
            NameKind::DailyEpisodeFile => "daily_episode_file",
            NameKind::AnimeEpisodeFile => "anime_episode_file",
        }
    }
}

fn naming(app: App, value: &Json) -> Result<Naming, Problem> {
    let mut top = Fields::top(value)?;
    let mut templates = Vec::new();
    let mut unread = UnreadKeys::default();
    // A scheme's name is a label and its template a text as written: both are shown.
    let mut take = |kind: NameKind, fields: &mut Fields<'_>, key: &str| -> Result<(), Problem> {
        let at = fields.path(key);
        for (scheme, template) in fields.pairs(key)? {
            templates.push(NamingTemplate {
                kind,
                scheme: label(&scheme, &format!("a scheme's name in {at}"))?,
                template: written(&template, &format!("a template in {at}"))?,
            });
        }
        Ok(())
    };
    match app {
        App::Radarr => {
            take(NameKind::MovieFolder, &mut top, "folder")?;
            take(NameKind::MovieFile, &mut top, "file")?;
        }
        App::Sonarr => {
            take(NameKind::SeriesFolder, &mut top, "series")?;
            take(NameKind::SeasonFolder, &mut top, "season")?;
            let mut episodes = top.object("episodes")?;
            let kinds = [
                ("standard", NameKind::EpisodeFile),
                ("daily", NameKind::DailyEpisodeFile),
                ("anime", NameKind::AnimeEpisodeFile),
            ];
            for (key, kind) in kinds {
                if episodes.unasked().any(|k| k == key) {
                    take(kind, &mut episodes, key)?;
                }
            }
            // A kind of episode that is new to this build adds templates. It changes none.
            for key in episodes.unasked() {
                unread.note("episodes", key);
            }
        }
    }
    unread.take(top.done()?);
    Ok(Naming { templates, unread })
}

// ---- conflicts --------------------------------------------------------------------------

/// Sets of custom formats that exclude each other: a profile scores one of a set at most.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflicts {
    pub sets: Vec<Vec<ConflictMember>>,
    /// The guide's own keys that this build does not read.
    pub unread: UnreadKeys,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConflictMember {
    pub trash_id: String,
    pub name: String,
    /// The guide's word on the member (`desc`), reduced as it is read.
    pub note: Option<Plain>,
}

fn conflicts(value: &Json) -> Result<Conflicts, Problem> {
    let mut top = Fields::top(value)?;
    let mut sets = Vec::new();
    for (i, entry) in top
        .list_opt("custom_formats")?
        .unwrap_or_default()
        .iter()
        .enumerate()
    {
        let at = format!("custom_formats[{i}]");
        let Json::Object(entries) = entry else {
            return Err(Problem::new(format!("Not an object: {at}")));
        };
        let mut set = Vec::new();
        for (id, member) in entries {
            if !is_key(id) {
                return Err(Problem::new(format!("Not a key: a name in {at}")));
            }
            let mut member = Fields::below(member, format!("{at}.{id}"))?;
            set.push(ConflictMember {
                trash_id: id.clone(),
                name: name_at(&mut member, "name")?,
                note: described(member.text_opt("desc")?),
            });
            member.close()?;
        }
        if set.len() < 2 {
            return Err(Problem::new(format!("Fewer than two formats: {at}")));
        }
        sets.push(set);
    }
    Ok(Conflicts {
        sets,
        unread: top.done()?,
    })
}

// ---- shared -----------------------------------------------------------------------------

/// A key that must be there and read as one.
fn key_at(fields: &mut Fields<'_>, key: &str) -> Result<String, Problem> {
    let path = fields.path(key);
    let text = fields.text(key)?;
    if !is_key(text) {
        return Err(Problem::new(format!("Not a key: {path}")));
    }
    Ok(text.to_owned())
}

/// A name that must be there and keep the rule of names.
fn name_at(fields: &mut Fields<'_>, key: &str) -> Result<String, Problem> {
    let path = fields.path(key);
    label(fields.text(key)?, &path)
}

/// Why a text breaks the rule of what is stored or shown, in the words its reason opens
/// with: it is empty, it has more than `max` characters, or it holds a control character. A
/// character is counted as one, whatever its bytes.
fn rule(text: &str, max: usize) -> Result<(), &'static str> {
    if text.is_empty() {
        return Err("Empty value");
    }
    // No text of more bytes than four a character can be short enough: it is not walked.
    if text.len() > max * 4 || text.chars().count() > max {
        return Err("Too long");
    }
    if text.chars().any(is_control) {
        return Err("Control character");
    }
    Ok(())
}

/// The rule of a name, on a name without its outer spaces: [`rule`] within [`NAME_MAX`]. The
/// name shows something too. It holds no character nobody sees but the two joiners
/// ([`is_unseen`], [`is_joiner`]). At least one of its characters is no space and no joiner.
fn name_rule(text: &str) -> Result<(), &'static str> {
    rule(text, NAME_MAX)?;
    if text.chars().any(|c| is_unseen(c) && !is_joiner(c)) {
        return Err("Unseen character");
    }
    if text.chars().all(|c| c.is_whitespace() || is_joiner(c)) {
        return Err("Empty value");
    }
    Ok(())
}

/// The reason a text at a place breaks a rule: the rule's words, then the place.
fn broken(why: &str, at: &str, max: usize) -> Problem {
    if why == "Too long" {
        Problem::new(format!("{why}: {at}, more than {max} characters"))
    } else {
        Problem::new(format!("{why}: {at}"))
    }
}

/// A name, a label, the name of a score set or of a scheme, without its outer spaces:
/// [`NAME_MAX`] characters at most, something to show ([`name_rule`]). `at` is the place of
/// the text, for the reason.
fn label(text: &str, at: &str) -> Result<String, Problem> {
    let text = text.trim();
    match name_rule(text) {
        Ok(()) => Ok(text.to_owned()),
        Err(why) => Err(broken(why, at, NAME_MAX)),
    }
}

fn label_opt(text: Option<&str>, at: &str) -> Result<Option<String>, Problem> {
    text.map(|text| label(text, at)).transpose()
}

/// A text shown as the guide writes it: a template, an address. [`TEXT_MAX`] characters at
/// most, no control character.
fn written(text: &str, at: &str) -> Result<String, Problem> {
    match rule(text, TEXT_MAX) {
        Ok(()) => Ok(text.to_owned()),
        Err(why) => Err(broken(why, at, TEXT_MAX)),
    }
}

fn written_opt(text: Option<&str>, at: &str) -> Result<Option<String>, Problem> {
    text.map(|text| written(text, at)).transpose()
}

/// A description a file carries, reduced to plain text. One that reduces to nothing is none.
fn described(text: Option<&str>) -> Option<Plain> {
    text.map(text::plain).filter(|plain| !plain.is_empty())
}

/// Pairs of a name and a key: every name must keep the rule of names, every value must read
/// as a key. The names come back without their outer spaces.
fn keyed(pairs: Vec<(String, String)>, at: &str) -> Result<Vec<(String, String)>, Problem> {
    let mut out = Vec::with_capacity(pairs.len());
    for (name, id) in pairs {
        let name = label(&name, &format!("a name in {at}"))?;
        if !is_key(&id) {
            return Err(Problem::new(format!("Not a key: {at}.{name}")));
        }
        out.push((name, id));
    }
    Ok(out)
}
