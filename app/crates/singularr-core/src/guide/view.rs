//! What a catalog answers to a page: the rows of each table and one item in full.
//!
//! Every text of a row is the guide's own, as data. A description is plain text already
//! ([`super::text`]). A link carries whether a page may open it ([`super::text::is_link`]).

use super::catalog::{Catalog, Entry, Via};
use super::item::{self, Item, NameKind, Specification, Test};
use super::{App, Kind, is_control, layout, tables, text};
use crate::convention;
use serde::Serialize;
use std::collections::{BTreeMap, HashSet};

/// What an item is to the person who reads the catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// In the catalog.
    Available,
    /// The file does not read as its kind.
    Refused,
}

/// An item's status. A refused one has its reason in the few words a person sees, then what
/// stands behind those words (a place in the file, a value, a bound).
fn status_of(entry: &Entry) -> (Status, Option<String>, Option<String>) {
    match &entry.item {
        Err(problem) => (
            Status::Refused,
            Some(problem.words().to_owned()),
            problem.detail().map(str::to_owned),
        ),
        Ok(_) => (Status::Available, None, None),
    }
}

// ---- the summary ------------------------------------------------------------------------

/// The catalog of one manager in numbers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSummary {
    pub app: App,
    /// The score sets its formats name: `default` first.
    pub score_sets: Vec<String>,
    /// One count for each table of the page.
    pub kinds: Vec<KindCount>,
}

/// How many rows a table has, by status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KindCount {
    pub kind: Kind,
    pub rows: usize,
    pub available: usize,
    pub refused: usize,
}

/// The kinds a page has a table for.
pub const TABLES: [Kind; 4] = [
    Kind::CustomFormat,
    Kind::QualityProfile,
    Kind::SizeTable,
    Kind::Naming,
];

/// The summary of a catalog. It builds every table to count it: a caller that answers more
/// than one question about a catalog keeps a [`Tables`].
pub fn summary(catalog: &Catalog) -> Vec<AppSummary> {
    Tables::of(catalog).summary
}

/// The rows of every table of a catalog and its summary, computed once. A catalog is the
/// items of one revision: its tables do not change while it is held. The rows of one format
/// look through every group and every profile: a caller computes them once for a revision and
/// answers from them.
#[derive(Debug, Clone, PartialEq)]
pub struct Tables {
    pub summary: Vec<AppSummary>,
    formats: Vec<Vec<FormatRow>>,
    profiles: Vec<Vec<ProfileRow>>,
    sizes: Vec<Vec<SizeRow>>,
    naming: Vec<Vec<NamingRow>>,
}

/// The tables of a catalog that holds nothing: each manager with its tables, no row in any.
impl Default for Tables {
    fn default() -> Tables {
        Tables::of(&Catalog::default())
    }
}

impl Tables {
    pub fn of(catalog: &Catalog) -> Tables {
        let mut tables = Tables {
            summary: Vec::new(),
            formats: Vec::new(),
            profiles: Vec::new(),
            sizes: Vec::new(),
            naming: Vec::new(),
        };
        for app in App::ALL {
            let formats = formats(catalog, app);
            let profiles = profiles(catalog, app);
            let sizes = sizes(catalog, app);
            let naming = naming(catalog, app);
            let count = |kind: Kind, statuses: Vec<Status>| KindCount {
                kind,
                rows: statuses.len(),
                available: statuses.iter().filter(|s| **s == Status::Available).count(),
                refused: statuses.iter().filter(|s| **s == Status::Refused).count(),
            };
            tables.summary.push(AppSummary {
                app,
                score_sets: catalog.score_sets(app),
                kinds: vec![
                    count(
                        Kind::CustomFormat,
                        formats.iter().map(|r| r.status).collect(),
                    ),
                    count(
                        Kind::QualityProfile,
                        profiles.iter().map(|r| r.status).collect(),
                    ),
                    count(Kind::SizeTable, sizes.iter().map(|r| r.status).collect()),
                    count(Kind::Naming, naming.iter().map(|r| r.status).collect()),
                ],
            });
            tables.formats.push(formats);
            tables.profiles.push(profiles);
            tables.sizes.push(sizes);
            tables.naming.push(naming);
        }
        tables
    }

    fn at(app: App) -> usize {
        App::ALL
            .iter()
            .position(|known| *known == app)
            .unwrap_or_default()
    }

    pub fn formats(&self, app: App) -> &[FormatRow] {
        self.formats.get(Tables::at(app)).map_or(&[], Vec::as_slice)
    }

    pub fn profiles(&self, app: App) -> &[ProfileRow] {
        self.profiles
            .get(Tables::at(app))
            .map_or(&[], Vec::as_slice)
    }

    pub fn sizes(&self, app: App) -> &[SizeRow] {
        self.sizes.get(Tables::at(app)).map_or(&[], Vec::as_slice)
    }

    pub fn naming(&self, app: App) -> &[NamingRow] {
        self.naming.get(Tables::at(app)).map_or(&[], Vec::as_slice)
    }

    /// The rows of one table as their route answers them: `items`, their number in `total`
    /// and the revision they are of. None for a kind that has no table.
    ///
    /// `first` cuts `items` to that many rows and leaves `total` as it is: a sample of the
    /// answer keeps the count the route gives.
    pub fn answer(
        &self,
        app: App,
        kind: Kind,
        revision: Option<&str>,
        first: Option<usize>,
    ) -> Option<serde_json::Value> {
        fn page<T: Serialize>(
            rows: &[T],
            revision: Option<&str>,
            first: Option<usize>,
        ) -> serde_json::Value {
            let shown = &rows[..first.map_or(rows.len(), |n| n.min(rows.len()))];
            serde_json::json!({
                "items": shown,
                "total": rows.len(),
                "revision": revision,
            })
        }
        match kind {
            Kind::CustomFormat => Some(page(self.formats(app), revision, first)),
            Kind::QualityProfile => Some(page(self.profiles(app), revision, first)),
            Kind::SizeTable => Some(page(self.sizes(app), revision, first)),
            Kind::Naming => Some(page(self.naming(app), revision, first)),
            _ => None,
        }
    }
}

/// One item in full as its route answers it, the revision it is of in it. The outer None: a
/// kind that has no item to open. The inner None: the catalog has no item of this key.
pub fn answer_item(
    catalog: &Catalog,
    app: App,
    kind: Kind,
    key: &str,
    base: Option<&str>,
    revision: Option<&str>,
) -> Option<Option<serde_json::Value>> {
    fn of<T: Serialize>(item: Option<T>, revision: Option<&str>) -> Option<serde_json::Value> {
        let mut value = serde_json::to_value(item?).ok()?;
        if let Some(fields) = value.as_object_mut() {
            fields.insert("revision".to_owned(), serde_json::json!(revision));
        }
        Some(value)
    }
    match kind {
        Kind::CustomFormat => Some(of(format(catalog, app, key, base), revision)),
        Kind::QualityProfile => Some(of(profile(catalog, app, key, base), revision)),
        Kind::SizeTable => Some(of(size(catalog, app, key, base), revision)),
        _ => None,
    }
}

// ---- custom formats ---------------------------------------------------------------------

/// A custom format as a row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FormatRow {
    /// The file's `trash_id`, else the token of its path: one plain segment of an address.
    pub key: String,
    pub name: String,
    /// The file's path in the guide.
    pub path: String,
    /// The first sentence of the guide's description (`text::summary`).
    pub summary: Option<String>,
    /// The names of the format groups that hold it, by name.
    pub groups: Vec<String>,
    /// The guide's points by score set.
    pub scores: BTreeMap<String, i64>,
    /// How many of the guide's quality profiles use it.
    pub profiles: usize,
    pub specifications: usize,
    pub status: Status,
    /// The reason a refused file does not read, in a few words: `Missing field`.
    pub problem: Option<String>,
    /// What stands behind those words: a place in the file, a value, a bound.
    pub problem_detail: Option<String>,
}

/// The custom formats of an app in the guide's own order: by format group, then by the
/// group's order of its members. A format in several groups is one row, at its first group. A
/// format in no group comes last, by name.
pub fn formats(catalog: &Catalog, app: App) -> Vec<FormatRow> {
    let mut out = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    for group in catalog.groups(app).filter_map(Entry::group) {
        for member in &group.members {
            let Some(entry) = catalog.get(Some(app), Kind::CustomFormat, &member.trash_id) else {
                continue;
            };
            if seen.insert(entry.key.as_str()) {
                out.push(format_row(catalog, app, entry));
            }
        }
    }
    let mut rest: Vec<&Entry> = catalog
        .of(Some(app), Kind::CustomFormat)
        .filter(|entry| !seen.contains(entry.key.as_str()))
        .collect();
    rest.sort_by_cached_key(|entry| (entry.name.to_lowercase(), entry.path.clone()));
    out.extend(
        rest.into_iter()
            .map(|entry| format_row(catalog, app, entry)),
    );
    out
}

fn format_row(catalog: &Catalog, app: App, entry: &Entry) -> FormatRow {
    let (status, problem, problem_detail) = status_of(entry);
    let format = entry.format();
    FormatRow {
        key: entry.key.clone(),
        name: entry.name.clone(),
        path: entry.path.clone(),
        summary: description_of(catalog, entry)
            .map(|(_, body)| text::summary(&body))
            .filter(|sentence| !sentence.is_empty()),
        groups: catalog
            .groups_of(app, &entry.key)
            .into_iter()
            .map(|(group, _)| group.name.clone())
            .collect(),
        scores: format.map(|f| f.scores.clone()).unwrap_or_default(),
        profiles: catalog.profiles_of(app, &entry.key).len(),
        specifications: format.map_or(0, |f| f.specifications.len()),
        status,
        problem,
        problem_detail,
    }
}

/// The description of a custom format as a title and a text: the one its own file carries,
/// else its description file.
fn description_of(catalog: &Catalog, entry: &Entry) -> Option<(Option<String>, String)> {
    if let Some(own) = entry.format().and_then(|f| f.description.as_ref()) {
        return Some((None, own.to_string()));
    }
    catalog
        .description_of(entry)
        .filter(|description| !description.text.is_empty())
        .map(|description| {
            (
                description.title.as_ref().map(ToString::to_string),
                description.text.to_string(),
            )
        })
}

/// One specification of a custom format in words.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpecificationView {
    pub name: String,
    /// `release_title`, `source`, `language`.
    pub kind: &'static str,
    pub required: bool,
    pub negate: bool,
    /// A pattern as written, a control character in it by its escape
    /// ([`text::escaped`]), or the name of the manager's number.
    pub value: String,
}

fn specification_view(app: App, specification: &Specification) -> SpecificationView {
    let named = |name: Option<&'static str>, number: i64| match name {
        Some(name) => name.to_owned(),
        None => number.to_string(),
    };
    let value = match &specification.test {
        Test::ReleaseTitle(pattern) | Test::ReleaseGroup(pattern) | Test::Edition(pattern) => {
            text::escaped(pattern)
        }
        Test::Source(n) => named(tables::source(app, *n), *n),
        Test::Resolution(n) => named(tables::resolution(*n), *n),
        Test::QualityModifier(n) => named(tables::modifier(*n), *n),
        Test::IndexerFlag(n) => named(tables::indexer_flag(app, *n), *n),
        Test::ReleaseType(n) => named(tables::release_type(*n), *n),
        Test::Language { value, except } => {
            let name = named(tables::language(app, *value), *value);
            if *except {
                format!("Any but {name}")
            } else {
                name
            }
        }
        Test::Size { min, max } => format!("{} to {} GB", number(*min), number(*max)),
        Test::Year { min, max } => format!("{min} to {max}"),
    };
    SpecificationView {
        name: specification.name.clone(),
        kind: specification.test.kind(),
        required: specification.required,
        negate: specification.negate,
        value,
    }
}

/// A number without a fraction it does not have: `2`, `9.5`.
fn number(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        format!("{value:.0}")
    } else {
        value.to_string()
    }
}

/// The points of one score set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScoreView {
    pub set: String,
    pub points: i64,
}

/// A format's place in a group that holds it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupView {
    pub key: String,
    pub name: String,
    pub description: Option<String>,
    /// The guide switches the group on for the profiles it names.
    pub default: bool,
    /// The format goes with the group. Unset, it is a choice within the group.
    pub required: bool,
    /// For a choice: whether the guide picks it.
    pub picked: Option<bool>,
    /// How many formats the group holds.
    pub members: usize,
    /// How many profiles the group names.
    pub profiles: usize,
}

/// A profile that uses a format.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileUse {
    pub key: String,
    pub name: String,
    /// `profile`: the profile's own file names the format. `group`: a group that holds the
    /// format names the profile.
    pub via: &'static str,
}

/// An item by its key and name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemRef {
    pub key: String,
    pub name: String,
}

/// An address of the guide.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkView {
    /// `source`: the file at its revision. `guide`: the guide's page. `tests`: the guide's
    /// page of test cases for the patterns.
    pub kind: &'static str,
    pub url: String,
    /// A page may open it: [`text::is_link`]. Any other address is shown as text.
    pub open: bool,
}

fn link(kind: &'static str, url: &str) -> LinkView {
    LinkView {
        kind,
        url: url.to_owned(),
        open: text::is_link(url),
    }
}

/// The link to an item's file: `base` is the address of the revision's folder, ending `/`.
/// Each segment of the path is percent-encoded: a `#`, a `?`, a `%` or a space of a file's
/// name stays part of the name.
///
/// None where no link can be built: a segment that is empty, `.` or `..`; a backslash or a
/// control character (a path shown by its escapes is no longer the file's); a path cut for
/// showing ([`layout::PATH_SHOWN`]); an address [`text::is_link`] refuses.
fn source_link(base: Option<&str>, path: &str) -> Option<LinkView> {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let base = base?;
    if path.chars().count() >= layout::PATH_SHOWN {
        return None;
    }
    let mut url = String::with_capacity(base.len() + path.len());
    url.push_str(base);
    for (n, segment) in path.split('/').enumerate() {
        let plain = !segment.chars().any(|c| c == '\\' || is_control(c));
        if matches!(segment, "" | "." | "..") || !plain {
            return None;
        }
        if n > 0 {
            url.push('/');
        }
        for byte in segment.bytes() {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
                url.push(char::from(byte));
            } else {
                url.push('%');
                url.push(char::from(HEX[usize::from(byte >> 4)]));
                url.push(char::from(HEX[usize::from(byte & 0x0f)]));
            }
        }
    }
    text::is_link(&url).then_some(LinkView {
        kind: "source",
        url,
        open: true,
    })
}

/// A custom format in full.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FormatDetail {
    pub kind: Kind,
    pub key: String,
    pub name: String,
    /// The file's path in the guide and the git blob id of its bytes.
    pub path: String,
    /// The git blob id of the file's bytes. None: no text of the file is held.
    pub blob: Option<String>,
    /// The line the guide's description opens with.
    pub title: Option<String>,
    pub description: Option<String>,
    pub specifications: Vec<SpecificationView>,
    /// `default` first.
    pub scores: Vec<ScoreView>,
    pub groups: Vec<GroupView>,
    pub profiles: Vec<ProfileUse>,
    /// The formats a profile may not score beside this one.
    pub excludes: Vec<ItemRef>,
    /// The manager writes the format's name into file names.
    pub in_file_names: bool,
    pub links: Vec<LinkView>,
    pub status: Status,
    /// The reason a refused file does not read, in a few words: `Missing field`.
    pub problem: Option<String>,
    /// What stands behind those words: a place in the file, a value, a bound.
    pub problem_detail: Option<String>,
}

pub fn format(catalog: &Catalog, app: App, key: &str, base: Option<&str>) -> Option<FormatDetail> {
    let entry = catalog.get(Some(app), Kind::CustomFormat, key)?;
    let (status, problem, problem_detail) = status_of(entry);
    let format = entry.format();
    let (title, description) = match description_of(catalog, entry) {
        Some((title, body)) => (title, Some(body)),
        None => (None, None),
    };
    let mut scores: Vec<ScoreView> = format
        .map(|f| {
            f.scores
                .iter()
                .map(|(set, points)| ScoreView {
                    set: set.clone(),
                    points: *points,
                })
                .collect()
        })
        .unwrap_or_default();
    scores.sort_by_key(|score| (score.set != item::DEFAULT_SCORE_SET, score.set.clone()));
    let mut links: Vec<LinkView> = source_link(base, &entry.path).into_iter().collect();
    if let Some(url) = format.and_then(|f| f.regex_url.as_deref()) {
        links.push(link("tests", url));
    }
    Some(FormatDetail {
        kind: Kind::CustomFormat,
        key: entry.key.clone(),
        name: entry.name.clone(),
        path: entry.path.clone(),
        blob: entry.blob.clone(),
        title,
        description,
        specifications: format
            .map(|f| {
                f.specifications
                    .iter()
                    .map(|s| specification_view(app, s))
                    .collect()
            })
            .unwrap_or_default(),
        scores,
        groups: catalog
            .groups_of(app, key)
            .into_iter()
            .map(|(group, member)| GroupView {
                key: group.trash_id.clone(),
                name: group.name.clone(),
                description: group.description.as_ref().map(ToString::to_string),
                default: group.default,
                required: member.required,
                picked: member.default,
                members: group.members.len(),
                profiles: group.profiles.len(),
            })
            .collect(),
        profiles: catalog
            .profiles_of(app, key)
            .into_iter()
            .map(|(profile, via)| ProfileUse {
                key: profile.trash_id.clone(),
                name: profile.name.clone(),
                via: match via {
                    Via::Profile => "profile",
                    Via::Group => "group",
                },
            })
            .collect(),
        excludes: catalog
            .excluded_by(app, key)
            .into_iter()
            .map(|member| ItemRef {
                key: member.trash_id.clone(),
                name: member.name.clone(),
            })
            .collect(),
        in_file_names: format.is_some_and(|f| f.in_file_names),
        links,
        status,
        problem,
        problem_detail,
    })
}

// ---- quality profiles -------------------------------------------------------------------

/// A quality profile as a row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileRow {
    pub key: String,
    pub name: String,
    /// The file's path in the guide.
    pub path: String,
    /// The guide's group of profiles it is in: `Standard`, `Anime`, `SQP`.
    pub group: Option<String>,
    /// The steps it allows, the best first.
    pub ladder: Vec<String>,
    /// The score set its formats' points come from.
    pub score_set: String,
    /// How many custom formats its own file names.
    pub formats: usize,
    pub status: Status,
    /// The reason a refused file does not read, in a few words: `Missing field`.
    pub problem: Option<String>,
    /// What stands behind those words: a place in the file, a value, a bound.
    pub problem_detail: Option<String>,
}

/// The quality profiles of an app in the guide's own order: by the guide's groups of
/// profiles and their order of members, then the others by the guide's number and name.
pub fn profiles(catalog: &Catalog, app: App) -> Vec<ProfileRow> {
    let mut out = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    let grouped = catalog
        .of(Some(app), Kind::ProfileGroup)
        .filter_map(|entry| match &entry.item {
            Ok(Item::ProfileGroups(file)) => Some(file),
            _ => None,
        })
        .flat_map(|file| file.groups.iter())
        .flat_map(|group| group.profiles.iter());
    for (_, id) in grouped {
        let Some(entry) = catalog.get(Some(app), Kind::QualityProfile, id) else {
            continue;
        };
        if seen.insert(entry.key.as_str()) {
            out.push(profile_row(catalog, app, entry));
        }
    }
    for entry in catalog.profiles(app) {
        if seen.insert(entry.key.as_str()) {
            out.push(profile_row(catalog, app, entry));
        }
    }
    out
}

fn profile_row(catalog: &Catalog, app: App, entry: &Entry) -> ProfileRow {
    let (status, problem, problem_detail) = status_of(entry);
    let profile = entry.profile();
    ProfileRow {
        key: entry.key.clone(),
        name: entry.name.clone(),
        path: entry.path.clone(),
        group: catalog.profile_group(app, &entry.key).map(str::to_owned),
        ladder: profile
            .map(|p| {
                p.items
                    .iter()
                    .filter(|item| item.allowed)
                    .map(|item| item.name.clone())
                    .collect()
            })
            .unwrap_or_default(),
        score_set: profile
            .map_or(item::DEFAULT_SCORE_SET, |p| p.score_set())
            .to_owned(),
        formats: profile.map_or(0, |p| p.formats.len()),
        status,
        problem,
        problem_detail,
    }
}

/// One step of a profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StepView {
    pub name: String,
    pub allowed: bool,
    /// The qualities merged into the step. Empty: the step is the quality of its name.
    pub members: Vec<String>,
}

/// A custom format a profile names. Its points are those of the profile's score set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FormatUse {
    pub key: String,
    /// The name the profile's file writes.
    pub name: String,
    /// None: the catalog has no such format, or the format has no points in the set.
    pub points: Option<i64>,
    /// The catalog has a format of this key.
    pub known: bool,
}

/// A format group that names a profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupUse {
    pub key: String,
    pub name: String,
    pub default: bool,
    pub members: usize,
}

/// The size table a profile suggests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SizeTableUse {
    pub key: String,
    /// The table's name in the catalog. None: the catalog has no such table.
    pub name: Option<String>,
}

/// A quality profile in full.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileDetail {
    pub kind: Kind,
    pub key: String,
    pub name: String,
    pub path: String,
    /// The git blob id of the file's bytes. None: no text of the file is held.
    pub blob: Option<String>,
    pub description: Option<String>,
    pub group: Option<String>,
    pub score_set: String,
    pub upgrade_allowed: bool,
    /// The step at which upgrades stop.
    pub cutoff: String,
    pub min_format_score: i64,
    pub cutoff_format_score: i64,
    pub min_upgrade_format_score: i64,
    /// Radarr: `Original`, `Any` or a language's name.
    pub language: Option<String>,
    /// Every step, the best first.
    pub steps: Vec<StepView>,
    pub formats: Vec<FormatUse>,
    pub groups: Vec<GroupUse>,
    pub size_table: Option<SizeTableUse>,
    pub links: Vec<LinkView>,
    pub status: Status,
    /// The reason a refused file does not read, in a few words: `Missing field`.
    pub problem: Option<String>,
    /// What stands behind those words: a place in the file, a value, a bound.
    pub problem_detail: Option<String>,
}

pub fn profile(
    catalog: &Catalog,
    app: App,
    key: &str,
    base: Option<&str>,
) -> Option<ProfileDetail> {
    let entry = catalog.get(Some(app), Kind::QualityProfile, key)?;
    let (status, problem, problem_detail) = status_of(entry);
    let profile = entry.profile();
    let score_set = profile.map_or(item::DEFAULT_SCORE_SET, |p| p.score_set());
    let mut links: Vec<LinkView> = source_link(base, &entry.path).into_iter().collect();
    if let Some(url) = profile.and_then(|p| p.url.as_deref()) {
        links.push(link("guide", url));
    }
    Some(ProfileDetail {
        kind: Kind::QualityProfile,
        key: entry.key.clone(),
        name: entry.name.clone(),
        path: entry.path.clone(),
        blob: entry.blob.clone(),
        description: profile
            .and_then(|p| p.description.as_ref())
            .map(ToString::to_string),
        group: catalog.profile_group(app, key).map(str::to_owned),
        score_set: score_set.to_owned(),
        upgrade_allowed: profile.is_some_and(|p| p.upgrade_allowed),
        cutoff: profile.map(|p| p.cutoff.clone()).unwrap_or_default(),
        min_format_score: profile.map_or(0, |p| p.min_format_score),
        cutoff_format_score: profile.map_or(0, |p| p.cutoff_format_score),
        min_upgrade_format_score: profile.map_or(0, |p| p.min_upgrade_format_score),
        language: profile.and_then(|p| p.language.clone()),
        steps: profile
            .map(|p| {
                p.items
                    .iter()
                    .map(|item| StepView {
                        name: item.name.clone(),
                        allowed: item.allowed,
                        members: item.members.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default(),
        formats: profile
            .map(|p| {
                p.formats
                    .iter()
                    .map(|(name, id)| {
                        let format = catalog
                            .get(Some(app), Kind::CustomFormat, id)
                            .and_then(Entry::format);
                        FormatUse {
                            key: id.clone(),
                            name: name.clone(),
                            points: format.and_then(|f| f.points(score_set)),
                            known: catalog.get(Some(app), Kind::CustomFormat, id).is_some(),
                        }
                    })
                    .collect()
            })
            .unwrap_or_default(),
        groups: catalog
            .groups_naming(app, key)
            .into_iter()
            .map(|group| GroupUse {
                key: group.trash_id.clone(),
                name: group.name.clone(),
                default: group.default,
                members: group.members.len(),
            })
            .collect(),
        size_table: profile
            .and_then(|p| p.size_table.as_ref())
            .map(|(_, id)| SizeTableUse {
                key: id.clone(),
                name: catalog
                    .get(Some(app), Kind::SizeTable, id)
                    .map(|table| table.name.clone()),
            }),
        links,
        status,
        problem,
        problem_detail,
    })
}

// ---- size tables ------------------------------------------------------------------------

/// A size table as a row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SizeRow {
    pub key: String,
    /// The guide's word for what the table is for: `movie`, `series`, `anime`.
    pub name: String,
    /// The file's path in the guide.
    pub path: String,
    pub qualities: usize,
    pub status: Status,
    /// The reason a refused file does not read, in a few words: `Missing field`.
    pub problem: Option<String>,
    /// What stands behind those words: a place in the file, a value, a bound.
    pub problem_detail: Option<String>,
}

/// The size tables of an app, by name.
pub fn sizes(catalog: &Catalog, app: App) -> Vec<SizeRow> {
    let mut rows: Vec<SizeRow> = catalog
        .of(Some(app), Kind::SizeTable)
        .map(|entry| {
            let (status, problem, problem_detail) = status_of(entry);
            SizeRow {
                key: entry.key.clone(),
                name: entry.name.clone(),
                path: entry.path.clone(),
                qualities: match &entry.item {
                    Ok(Item::SizeTable(table)) => table.qualities.len(),
                    _ => 0,
                },
                status,
                problem,
                problem_detail,
            }
        })
        .collect();
    rows.sort_by_cached_key(|row| (row.name.to_lowercase(), row.key.clone()));
    rows
}

/// The sizes of one quality in megabytes per minute of runtime, as the guide writes them.
/// The two bounds are given in gigabytes per hour too.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QualitySize {
    pub quality: String,
    pub min: f64,
    pub preferred: f64,
    pub max: f64,
    pub min_gb_per_hour: f64,
    pub max_gb_per_hour: f64,
}

/// Megabytes per minute as gigabytes per hour, in binary units, to two decimals.
pub fn gb_per_hour(mb_per_minute: f64) -> f64 {
    (mb_per_minute * 60.0 / 1024.0 * 100.0).round() / 100.0
}

/// A size table in full.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SizeDetail {
    pub kind: Kind,
    pub key: String,
    pub name: String,
    pub path: String,
    /// The git blob id of the file's bytes. None: no text of the file is held.
    pub blob: Option<String>,
    pub qualities: Vec<QualitySize>,
    pub links: Vec<LinkView>,
    pub status: Status,
    /// The reason a refused file does not read, in a few words: `Missing field`.
    pub problem: Option<String>,
    /// What stands behind those words: a place in the file, a value, a bound.
    pub problem_detail: Option<String>,
}

pub fn size(catalog: &Catalog, app: App, key: &str, base: Option<&str>) -> Option<SizeDetail> {
    let entry = catalog.get(Some(app), Kind::SizeTable, key)?;
    let (status, problem, problem_detail) = status_of(entry);
    Some(SizeDetail {
        kind: Kind::SizeTable,
        key: entry.key.clone(),
        name: entry.name.clone(),
        path: entry.path.clone(),
        blob: entry.blob.clone(),
        qualities: match &entry.item {
            Ok(Item::SizeTable(table)) => table
                .qualities
                .iter()
                .map(|row| QualitySize {
                    quality: row.quality.clone(),
                    min: row.min,
                    preferred: row.preferred,
                    max: row.max,
                    min_gb_per_hour: gb_per_hour(row.min),
                    max_gb_per_hour: gb_per_hour(row.max),
                })
                .collect(),
            _ => Vec::new(),
        },
        links: source_link(base, &entry.path).into_iter().collect(),
        status,
        problem,
        problem_detail,
    })
}

// ---- naming -----------------------------------------------------------------------------

/// One naming template as a row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NamingRow {
    /// The key of the naming file the template is in.
    pub key: String,
    /// The naming file's name: what a row of a file that does not read is shown by.
    pub name: String,
    /// The naming file's path in the guide.
    pub path: String,
    /// What the template names: `movie_folder`, `episode_file`. None for a file that does not
    /// read.
    pub name_kind: Option<NameKind>,
    /// The guide's key for the variant: `default`, `plex-imdb`. Empty for a file that does not
    /// read.
    pub scheme: String,
    /// The template in Singularr's tokens.
    pub template: String,
    /// The manager's tokens that have none here.
    pub left_out: Vec<String>,
    /// The template as the guide writes it, in the manager's tokens.
    pub written: String,
    pub status: Status,
    /// The reason a refused file does not read, in a few words: `Missing field`.
    pub problem: Option<String>,
    /// What stands behind those words: a place in the file, a value, a bound.
    pub problem_detail: Option<String>,
}

/// The naming templates of an app in the guide's order. A naming file that does not read is
/// one refused row.
pub fn naming(catalog: &Catalog, app: App) -> Vec<NamingRow> {
    let mut out = Vec::new();
    for entry in catalog.of(Some(app), Kind::Naming) {
        let (status, problem, problem_detail) = status_of(entry);
        match &entry.item {
            Ok(Item::Naming(file)) => {
                for template in &file.templates {
                    let translated = convention::from_manager(&template.template);
                    out.push(NamingRow {
                        key: entry.key.clone(),
                        name: entry.name.clone(),
                        path: entry.path.clone(),
                        name_kind: Some(template.kind),
                        scheme: template.scheme.clone(),
                        template: translated.template,
                        left_out: translated.dropped,
                        written: template.template.clone(),
                        status,
                        problem: None,
                        problem_detail: None,
                    });
                }
            }
            _ => out.push(NamingRow {
                key: entry.key.clone(),
                name: entry.name.clone(),
                path: entry.path.clone(),
                name_kind: None,
                scheme: String::new(),
                template: String::new(),
                left_out: Vec::new(),
                written: String::new(),
                status,
                problem,
                problem_detail,
            }),
        }
    }
    out
}
