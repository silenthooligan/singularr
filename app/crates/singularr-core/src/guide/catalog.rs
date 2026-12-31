//! The items of one revision of a guide together: the groups that hold a format, the profiles
//! that use it, the description that is its own.
//!
//! A catalog is built from the files of one listing, each read as its kind. It answers from
//! memory. It fetches nothing and stores nothing.

use super::item::{
    self, ConflictMember, CustomFormat, FormatGroup, GroupMember, Item, QualityProfile,
};
use super::layout::{self, Role, Unread, Wanted};
use super::text::Description;
use super::{App, Kind, Problem, UnreadKeys, path_key, text_of};
use std::collections::{BTreeSet, HashMap};

/// One file of the catalog, read.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    /// None: the file belongs to no manager (a description).
    pub app: Option<App>,
    pub kind: Kind,
    /// The file's `trash_id`, else the token of its path ([`super::path_key`]). One plain
    /// segment of an address either way.
    pub key: String,
    pub name: String,
    /// The file's path in the guide. Of a file whose name this build does not read: the path
    /// as a page may show it ([`Unread::shown`]).
    pub path: String,
    /// The git blob id of the file's bytes. None: no text of the file is held. Its name was
    /// not read, or its bytes are no text a store can hold.
    pub blob: Option<String>,
    /// The content, or the reason the file does not read as its kind.
    pub item: Result<Item, Problem>,
}

impl Entry {
    /// A file of a listing, read from its bytes. None for a file that is no item:
    /// `metadata.json`, the license.
    pub fn read(file: &Wanted, body: &[u8]) -> Option<Entry> {
        let Role::Item(kind) = file.role else {
            return None;
        };
        let read = item::read(file.app, kind, &file.path, body);
        Some(Entry {
            app: file.app,
            kind,
            key: read.key,
            name: read.name,
            path: file.path.clone(),
            blob: text_of(body).is_ok().then(|| file.blob.clone()),
            item: read.item,
        })
    }

    /// A file of a folder the catalog reads whose name this build does not read: an item
    /// that is refused by that reason. Its key is the token of its whole path: two such files
    /// are two items, whatever their names share. Its name is the file's name as a page may
    /// show it, [`item::NAME_MAX`] characters at most.
    pub fn unread(file: &Unread) -> Entry {
        let path = file.shown();
        let name: String = path
            .rsplit('/')
            .next()
            .unwrap_or(&path)
            .chars()
            .take(item::NAME_MAX)
            .collect();
        Entry::kept(
            file.app,
            file.kind,
            &path_key(&file.path),
            &name,
            &path,
            file.reason.clone(),
        )
    }

    /// A file to read whose bytes are no text: an item that is refused by that reason, under
    /// the token of its path. None for a file that is no item.
    pub fn no_text(file: &Wanted, reason: Problem) -> Option<Entry> {
        let Role::Item(kind) = file.role else {
            return None;
        };
        Some(Entry::kept(
            file.app,
            kind,
            &path_key(&file.path),
            item::stem_of(&file.path),
            &file.path,
            reason,
        ))
    }

    /// An item of which no text is held, as a store kept it: its key, its name, its path and
    /// its reason.
    pub fn kept(
        app: Option<App>,
        kind: Kind,
        key: &str,
        name: &str,
        path: &str,
        reason: Problem,
    ) -> Entry {
        Entry {
            app,
            kind,
            key: key.to_owned(),
            name: name.to_owned(),
            path: path.to_owned(),
            blob: None,
            item: Err(reason),
        }
    }

    pub fn problem(&self) -> Option<&str> {
        self.item.as_ref().err().map(Problem::as_str)
    }

    pub fn format(&self) -> Option<&CustomFormat> {
        match &self.item {
            Ok(Item::CustomFormat(format)) => Some(format),
            _ => None,
        }
    }

    pub fn group(&self) -> Option<&FormatGroup> {
        match &self.item {
            Ok(Item::FormatGroup(group)) => Some(group),
            _ => None,
        }
    }

    pub fn profile(&self) -> Option<&QualityProfile> {
        match &self.item {
            Ok(Item::QualityProfile(profile)) => Some(profile),
            _ => None,
        }
    }
}

/// Two files of one app and kind that carry one key. A pass that finds one fails: an item
/// must be one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Twice {
    pub app: Option<App>,
    pub kind: Kind,
    pub key: String,
    /// The file the catalog keeps: the first by path.
    pub kept: String,
    pub other: String,
}

/// How two revisions differ, by item: an item is an app, a kind and a key.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Difference {
    /// Items the newer revision has and the older lacks.
    pub added: usize,
    /// Items of both whose file changed.
    pub changed: usize,
    /// Items the older revision has and the newer lacks.
    pub removed: usize,
}

impl Difference {
    pub fn any(&self) -> bool {
        self.added + self.changed + self.removed > 0
    }
}

/// How a profile comes to use a format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    /// The profile's own file names the format.
    Profile,
    /// A format group that holds the format names the profile.
    Group,
}

type ItemKey = (Option<App>, Kind, String);

/// The items of one revision, by app, kind and key.
#[derive(Debug, Clone, Default)]
pub struct Catalog {
    /// By app, kind and path.
    entries: Vec<Entry>,
    by_key: HashMap<ItemKey, usize>,
    by_path: HashMap<(Option<App>, Kind, String), usize>,
    twice: Vec<Twice>,
    /// The format groups of each app, by name.
    groups: HashMap<App, Vec<usize>>,
}

impl Catalog {
    /// The catalog of these files. Of two files that carry one key the first by path is kept.
    /// [`Catalog::twice`] names the other.
    pub fn build(mut entries: Vec<Entry>) -> Catalog {
        entries.sort_by(|a, b| (a.app, a.kind, &a.path).cmp(&(b.app, b.kind, &b.path)));
        let mut kept: Vec<Entry> = Vec::with_capacity(entries.len());
        let mut by_key: HashMap<ItemKey, usize> = HashMap::with_capacity(entries.len());
        let mut twice = Vec::new();
        for entry in entries {
            let key = (entry.app, entry.kind, entry.key.clone());
            match by_key.get(&key) {
                Some(at) => twice.push(Twice {
                    app: entry.app,
                    kind: entry.kind,
                    key: entry.key,
                    kept: kept[*at].path.clone(),
                    other: entry.path,
                }),
                None => {
                    by_key.insert(key, kept.len());
                    kept.push(entry);
                }
            }
        }
        let by_path = kept
            .iter()
            .enumerate()
            .map(|(at, entry)| ((entry.app, entry.kind, entry.path.clone()), at))
            .collect();
        let mut groups: HashMap<App, Vec<usize>> = HashMap::new();
        for (at, entry) in kept.iter().enumerate() {
            if let (Some(app), Some(_)) = (entry.app, entry.group()) {
                groups.entry(app).or_default().push(at);
            }
        }
        for list in groups.values_mut() {
            list.sort_by_cached_key(|at| (kept[*at].name.to_lowercase(), kept[*at].path.clone()));
        }
        Catalog {
            entries: kept,
            by_key,
            by_path,
            twice,
            groups,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Every item, by app, kind and path.
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn twice(&self) -> &[Twice] {
        &self.twice
    }

    pub fn get(&self, app: Option<App>, kind: Kind, key: &str) -> Option<&Entry> {
        self.by_key
            .get(&(app, kind, key.to_owned()))
            .map(|at| &self.entries[*at])
    }

    /// The items of one app and kind, by path.
    pub fn of(&self, app: Option<App>, kind: Kind) -> impl Iterator<Item = &Entry> {
        self.entries
            .iter()
            .filter(move |entry| entry.app == app && entry.kind == kind)
    }

    /// How many items do not read as their kind.
    pub fn problems(&self) -> usize {
        self.entries
            .iter()
            .filter(|entry| entry.item.is_err())
            .count()
    }

    /// The keys of the guide's own that this build does not read, each once, by name: the
    /// first [`UnreadKeys::KEPT`], the others counted.
    pub fn unread(&self) -> UnreadKeys {
        let mut names = BTreeSet::new();
        let mut more = 0;
        for entry in &self.entries {
            let unread = match &entry.item {
                Ok(Item::CustomFormat(format)) => &format.unread,
                Ok(Item::FormatGroup(group)) => &group.unread,
                Ok(Item::QualityProfile(profile)) => &profile.unread,
                Ok(Item::SizeTable(table)) => &table.unread,
                Ok(Item::Naming(naming)) => &naming.unread,
                Ok(Item::Conflicts(conflicts)) => &conflicts.unread,
                Ok(Item::ProfileGroups(_) | Item::Description(_)) | Err(_) => continue,
            };
            names.extend(unread.names.iter().cloned());
            more += unread.more;
        }
        let mut out = UnreadKeys {
            names: Vec::new(),
            more,
        };
        for name in names {
            if out.names.len() < UnreadKeys::KEPT {
                out.names.push(name);
            } else {
                out.more += 1;
            }
        }
        out
    }

    /// The kinds this catalog has items of that a newer `metadata.json` names no path for,
    /// by app. A guide that stopped naming a kind, or an app, would empty it without a word:
    /// a pass refuses such a file and keeps the catalog.
    pub fn dropped_by(&self, metadata: &layout::Metadata) -> Vec<(App, Kind)> {
        let mut out = Vec::new();
        for app in App::ALL {
            for kind in Kind::ALL {
                if kind.metadata_key().is_some()
                    && !metadata.names(app, kind)
                    && self.of(Some(app), kind).next().is_some()
                {
                    out.push((app, kind));
                }
            }
        }
        out
    }

    /// How a newer catalog differs from this one.
    pub fn difference(&self, newer: &Catalog) -> Difference {
        let mut difference = Difference::default();
        for (key, at) in &newer.by_key {
            match self.by_key.get(key) {
                None => difference.added += 1,
                Some(old) if self.entries[*old].blob != newer.entries[*at].blob => {
                    difference.changed += 1;
                }
                Some(_) => {}
            }
        }
        difference.removed = self
            .by_key
            .keys()
            .filter(|key| !newer.by_key.contains_key(*key))
            .count();
        difference
    }

    /// The score sets the formats of an app name: `default` first, the others by name.
    pub fn score_sets(&self, app: App) -> Vec<String> {
        let mut sets: BTreeSet<&str> = BTreeSet::new();
        for entry in self.of(Some(app), Kind::CustomFormat) {
            if let Some(format) = entry.format() {
                sets.extend(format.scores.keys().map(String::as_str));
            }
        }
        let default = sets.remove(item::DEFAULT_SCORE_SET);
        default
            .then(|| item::DEFAULT_SCORE_SET.to_owned())
            .into_iter()
            .chain(sets.into_iter().map(str::to_owned))
            .collect()
    }

    /// The format groups of an app, by name.
    pub fn groups(&self, app: App) -> impl Iterator<Item = &Entry> {
        self.groups
            .get(&app)
            .into_iter()
            .flatten()
            .map(|at| &self.entries[*at])
    }

    /// The groups that hold a format, by name, each beside the format's place in it.
    pub fn groups_of(&self, app: App, format: &str) -> Vec<(&FormatGroup, &GroupMember)> {
        self.groups(app)
            .filter_map(Entry::group)
            .filter_map(|group| {
                group
                    .members
                    .iter()
                    .find(|member| member.trash_id == format)
                    .map(|member| (group, member))
            })
            .collect()
    }

    /// The profiles of an app, in the guide's order: by its number for the order of profiles,
    /// then by name.
    pub fn profiles(&self, app: App) -> Vec<&Entry> {
        let mut profiles: Vec<&Entry> = self.of(Some(app), Kind::QualityProfile).collect();
        profiles.sort_by_cached_key(|entry| {
            (
                entry.profile().map_or(i64::MAX, |profile| profile.group),
                entry.name.to_lowercase(),
            )
        });
        profiles
    }

    /// The profiles that use a format: by their own file, or through a group that holds the
    /// format and names the profile. In the guide's order of profiles.
    pub fn profiles_of(&self, app: App, format: &str) -> Vec<(&QualityProfile, Via)> {
        let through: BTreeSet<&str> = self
            .groups_of(app, format)
            .into_iter()
            .flat_map(|(group, _)| group.profiles.iter().map(|(_, id)| id.as_str()))
            .collect();
        self.profiles(app)
            .into_iter()
            .filter_map(Entry::profile)
            .filter_map(|profile| {
                if profile.formats.iter().any(|(_, id)| id == format) {
                    Some((profile, Via::Profile))
                } else if through.contains(profile.trash_id.as_str()) {
                    Some((profile, Via::Group))
                } else {
                    None
                }
            })
            .collect()
    }

    /// The groups that name a profile, by name.
    pub fn groups_naming(&self, app: App, profile: &str) -> Vec<&FormatGroup> {
        self.groups(app)
            .filter_map(Entry::group)
            .filter(|group| group.profiles.iter().any(|(_, id)| id == profile))
            .collect()
    }

    /// The name of the guide's group of profiles that a profile is in.
    pub fn profile_group(&self, app: App, profile: &str) -> Option<&str> {
        self.of(Some(app), Kind::ProfileGroup)
            .filter_map(|entry| match &entry.item {
                Ok(Item::ProfileGroups(file)) => Some(file),
                _ => None,
            })
            .flat_map(|file| file.groups.iter())
            .find(|group| group.profiles.iter().any(|(_, id)| id == profile))
            .map(|group| group.name.as_str())
    }

    /// The description of a custom format: the file of its name for its app, else the file of
    /// its name.
    pub fn description_of(&self, entry: &Entry) -> Option<&Description> {
        let app = entry.app?;
        layout::description_paths(app, &entry.path)
            .iter()
            .find_map(
                |path| match self.by_path.get(&(None, Kind::Description, path.clone())) {
                    Some(at) => match &self.entries[*at].item {
                        Ok(Item::Description(description)) => Some(description),
                        _ => None,
                    },
                    None => None,
                },
            )
    }

    /// The formats a format excludes: the other members of each conflict set it is in.
    pub fn excluded_by(&self, app: App, format: &str) -> Vec<&ConflictMember> {
        self.of(Some(app), Kind::Conflicts)
            .filter_map(|entry| match &entry.item {
                Ok(Item::Conflicts(conflicts)) => Some(conflicts),
                _ => None,
            })
            .flat_map(|conflicts| conflicts.sets.iter())
            .filter(|set| set.iter().any(|member| member.trash_id == format))
            .flat_map(|set| set.iter().filter(|member| member.trash_id != format))
            .collect()
    }
}
