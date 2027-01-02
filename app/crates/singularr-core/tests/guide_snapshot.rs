//! The pinned copy of TRaSH Guides under `third_party/trash-guides` (its `SOURCE.txt` names the
//! commit), read by the readers of `singularr_core::guide`.
//!
//! Every count here is a count of that copy. A newer copy that adds a field, a kind of
//! specification or a number fails one of these tests by the name of what is new.

use singularr_core::guide::catalog::{Catalog, Entry};
use singularr_core::guide::item::{self, Item, NameKind, Test};
use singularr_core::guide::layout::{self, Limits, Listed, Role, Wanted};
use singularr_core::guide::view::{self, Status};
use singularr_core::guide::{App, Kind, blob, tables};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../third_party/trash-guides")
}

fn bytes_of(path: &str) -> Vec<u8> {
    std::fs::read(root().join(path)).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn text_of(path: &str) -> String {
    String::from_utf8(bytes_of(path)).unwrap_or_else(|_| panic!("{path} is not UTF-8"))
}

fn listing() -> Vec<Listed> {
    layout::github_tree(&bytes_of("listing.json")).expect("listing.json reads")
}

/// The files of the copy that the catalog reads. `metadata.json` is read strictly: a key the
/// readers do not know fails here by its name. Every file of a named folder is read: none is
/// left unread for its name.
fn wanted() -> Vec<Wanted> {
    let limits = Limits::DEFAULT;
    let listing = listing();
    let entry = layout::metadata_file(&listing, &limits).expect("metadata.json is listed");
    let metadata = layout::metadata(&bytes_of(&entry.path), &limits).expect("metadata.json reads");
    let selection = layout::wanted(&metadata, &listing, &limits).expect("the copy fits the limits");
    assert_eq!(selection.unread, [], "files of the copy that are not read");
    selection.files
}

/// Every item of the copy, read. Each must read: the reason is in the failure.
fn items() -> Vec<(Wanted, item::Read)> {
    wanted()
        .into_iter()
        .filter_map(|file| match file.role {
            Role::Item(kind) => {
                let read = item::read(file.app, kind, &file.path, &bytes_of(&file.path));
                if let Err(problem) = &read.item {
                    panic!("{} does not read: {problem}", file.path);
                }
                Some((file, read))
            }
            _ => None,
        })
        .collect()
}

#[test]
fn the_listing_is_the_whole_tree_of_the_commit() {
    let files = listing();
    assert_eq!(files.len(), 1_741);
    assert!(files.iter().all(|file| blob::is_id(&file.blob)));
}

#[test]
fn the_copy_holds_the_files_the_layout_names() {
    let wanted = wanted();
    let mut counts: BTreeMap<(Option<App>, Role), usize> = BTreeMap::new();
    for file in &wanted {
        *counts.entry((file.app, file.role)).or_default() += 1;
    }
    let expected: BTreeMap<(Option<App>, Role), usize> = [
        ((None, Role::Metadata), 1),
        ((None, Role::License), 1),
        ((None, Role::Item(Kind::Description)), 273),
        ((Some(App::Radarr), Role::Item(Kind::CustomFormat)), 242),
        ((Some(App::Radarr), Role::Item(Kind::FormatGroup)), 40),
        ((Some(App::Radarr), Role::Item(Kind::QualityProfile)), 39),
        ((Some(App::Radarr), Role::Item(Kind::ProfileGroup)), 1),
        ((Some(App::Radarr), Role::Item(Kind::SizeTable)), 4),
        ((Some(App::Radarr), Role::Item(Kind::Naming)), 1),
        ((Some(App::Radarr), Role::Item(Kind::Conflicts)), 1),
        ((Some(App::Sonarr), Role::Item(Kind::CustomFormat)), 235),
        ((Some(App::Sonarr), Role::Item(Kind::FormatGroup)), 38),
        ((Some(App::Sonarr), Role::Item(Kind::QualityProfile)), 23),
        ((Some(App::Sonarr), Role::Item(Kind::ProfileGroup)), 1),
        ((Some(App::Sonarr), Role::Item(Kind::SizeTable)), 2),
        ((Some(App::Sonarr), Role::Item(Kind::Naming)), 1),
        ((Some(App::Sonarr), Role::Item(Kind::Conflicts)), 1),
    ]
    .into_iter()
    .collect();
    assert_eq!(counts, expected);
    assert_eq!(wanted.len(), 904);
    assert_eq!(wanted.iter().map(|file| file.bytes).sum::<u64>(), 1_319_896);
    let largest = wanted.iter().max_by_key(|file| file.bytes).expect("files");
    assert_eq!(
        (largest.path.as_str(), largest.bytes),
        ("docs/json/sonarr/cf/anime-lq-groups.json", 28_040)
    );
    // No two files of the copy hold the same bytes.
    let blobs: BTreeSet<&str> = wanted.iter().map(|file| file.blob.as_str()).collect();
    assert_eq!(blobs.len(), 904);
}

#[test]
fn every_file_has_the_blob_id_the_listing_gives_it() {
    let wanted = wanted();
    for file in &wanted {
        let bytes = bytes_of(&file.path);
        assert_eq!(bytes.len() as u64, file.bytes, "{}", file.path);
        assert_eq!(blob::id(&bytes), file.blob, "{}", file.path);
    }
    // The folder holds those files and the two this repository adds, nothing else.
    let mut on_disk = BTreeSet::new();
    let mut folders = vec![root()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).expect("a folder of the copy") {
            let path = entry.expect("an entry").path();
            if path.is_dir() {
                folders.push(path);
            } else {
                let relative = path.strip_prefix(root()).expect("under the copy");
                on_disk.insert(relative.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut expected: BTreeSet<String> = wanted.iter().map(|file| file.path.clone()).collect();
    expected.insert("SOURCE.txt".into());
    expected.insert("listing.json".into());
    assert_eq!(on_disk, expected);
}

#[test]
fn every_file_reads_as_its_kind_with_no_key_unread() {
    let items = items();
    assert_eq!(items.len(), 902);
    let mut keys: BTreeSet<(Option<App>, Kind, String)> = BTreeSet::new();
    for (file, read) in &items {
        let Role::Item(kind) = file.role else {
            unreachable!()
        };
        // A kind with a trash_id is keyed by it, any other by the token of its path.
        assert_eq!(
            read.key != singularr_core::guide::path_key(&file.path),
            kind.has_id(),
            "{}",
            file.path
        );
        assert!(singularr_core::guide::is_catalog_key(&read.key));
        assert!(
            keys.insert((file.app, kind, read.key.clone())),
            "{} carries a key twice: {}",
            file.path,
            read.key
        );
        let none = singularr_core::guide::UnreadKeys::default();
        let unread = match read.item.as_ref().expect("reads") {
            Item::CustomFormat(format) => &format.unread,
            Item::FormatGroup(group) => &group.unread,
            Item::QualityProfile(profile) => &profile.unread,
            Item::SizeTable(table) => &table.unread,
            Item::Naming(naming) => &naming.unread,
            Item::Conflicts(conflicts) => &conflicts.unread,
            Item::ProfileGroups(_) | Item::Description(_) => &none,
        };
        assert!(
            unread.is_empty(),
            "{} holds keys the readers do not know: {unread:?}",
            file.path
        );
    }
}

/// The custom formats of one app.
fn formats(items: &[(Wanted, item::Read)], app: App) -> Vec<&item::CustomFormat> {
    items
        .iter()
        .filter(|(file, _)| file.app == Some(app))
        .filter_map(|(_, read)| match read.item.as_ref() {
            Ok(Item::CustomFormat(format)) => Some(format),
            _ => None,
        })
        .collect()
}

#[test]
fn the_custom_formats_are_those_of_the_copy() {
    let items = items();
    for (app, specifications, without_scores, with_regex, with_description, score_sets) in [
        (App::Radarr, 1_769, 54, 48, 4, 18),
        (App::Sonarr, 1_608, 35, 47, 4, 9),
    ] {
        let formats = formats(&items, app);
        let count = |f: &dyn Fn(&&&item::CustomFormat) -> bool| formats.iter().filter(f).count();
        assert_eq!(
            formats
                .iter()
                .map(|f| f.specifications.len())
                .sum::<usize>(),
            specifications,
            "{app:?}"
        );
        assert_eq!(count(&|f| f.scores.is_empty()), without_scores, "{app:?}");
        assert_eq!(count(&|f| f.regex_url.is_some()), with_regex, "{app:?}");
        assert_eq!(
            count(&|f| f.description.is_some()),
            with_description,
            "{app:?}"
        );
        let sets: BTreeSet<&str> = formats
            .iter()
            .flat_map(|f| f.scores.keys().map(String::as_str))
            .collect();
        assert_eq!(sets.len(), score_sets, "{app:?}: {sets:?}");
        assert!(sets.contains(item::DEFAULT_SCORE_SET));
    }
}

#[test]
fn the_specifications_are_of_eight_kinds_and_every_number_has_a_name() {
    let items = items();
    let mut kinds: BTreeMap<(App, &str), usize> = BTreeMap::new();
    for app in App::ALL {
        for format in formats(&items, app) {
            for specification in &format.specifications {
                *kinds.entry((app, specification.test.kind())).or_default() += 1;
                let named = match &specification.test {
                    Test::Source(value) => tables::source(app, *value),
                    Test::Resolution(value) => tables::resolution(*value),
                    Test::QualityModifier(value) => tables::modifier(*value),
                    Test::IndexerFlag(value) => tables::indexer_flag(app, *value),
                    Test::ReleaseType(value) => tables::release_type(*value),
                    Test::Language { value, except } => {
                        assert!(!except, "{}: exceptLanguage is set", format.name);
                        tables::language(app, *value)
                    }
                    Test::ReleaseTitle(pattern) | Test::ReleaseGroup(pattern) => {
                        assert!(!pattern.is_empty());
                        Some("a pattern")
                    }
                    Test::Edition(_) | Test::Size { .. } | Test::Year { .. } => {
                        panic!("{}: a kind the copy did not hold before", format.name)
                    }
                };
                assert!(
                    named.is_some(),
                    "{app:?} {}: {:?} has no name",
                    format.name,
                    specification.test
                );
            }
        }
    }
    let of = |app: App, kind: &str| kinds.get(&(app, kind)).copied().unwrap_or(0);
    assert_eq!(
        of(App::Radarr, "release_title") + of(App::Radarr, "release_group"),
        1_495
    );
    assert_eq!(
        of(App::Sonarr, "release_title") + of(App::Sonarr, "release_group"),
        1_304
    );
    assert!(of(App::Radarr, "quality_modifier") > 0);
    assert_eq!(of(App::Sonarr, "quality_modifier"), 0);
    assert!(of(App::Sonarr, "release_type") > 0);
    assert_eq!(of(App::Radarr, "release_type"), 0);
    let radarr: BTreeSet<&str> = kinds
        .keys()
        .filter(|k| k.0 == App::Radarr)
        .map(|k| k.1)
        .collect();
    let sonarr: BTreeSet<&str> = kinds
        .keys()
        .filter(|k| k.0 == App::Sonarr)
        .map(|k| k.1)
        .collect();
    assert_eq!(radarr.len(), 7);
    assert_eq!(sonarr.len(), 7);
    assert_eq!(radarr.union(&sonarr).count(), 8);
}

#[test]
fn the_groups_profiles_sizes_naming_and_conflicts_are_those_of_the_copy() {
    let items = items();
    for (app, default_groups, members, profile_groups, profiles_grouped, size_rows, templates) in [
        (App::Radarr, 12, 291, 6, 39, 52, 24),
        (App::Sonarr, 11, 257, 5, 23, 34, 13),
    ] {
        let of_app = items.iter().filter(|(file, _)| file.app == Some(app));
        let (mut groups, mut group_members, mut grouped, mut named_groups) = (0, 0, 0, 0);
        let (mut rows, mut naming_templates, mut sets) = (0, 0, 0);
        let mut profile_ids = BTreeSet::new();
        let mut referenced = BTreeSet::new();
        for (_, read) in of_app {
            match read.item.as_ref().expect("reads") {
                Item::FormatGroup(group) => {
                    groups += usize::from(group.default);
                    group_members += group.members.len();
                    assert!(!group.profiles.is_empty(), "{}", group.name);
                    referenced.extend(group.profiles.iter().map(|(_, id)| id.clone()));
                }
                Item::QualityProfile(profile) => {
                    profile_ids.insert(profile.trash_id.clone());
                    // The best quality first: upgrades stop at the first allowed item.
                    let first = profile.items.iter().find(|item| item.allowed).expect("one");
                    assert_eq!(first.name, profile.cutoff, "{}", profile.name);
                    assert!(profile.upgrade_allowed, "{}", profile.name);
                    assert_eq!(profile.min_upgrade_format_score, 1, "{}", profile.name);
                    assert_eq!(profile.size_table.is_some(), app == App::Sonarr);
                    assert_eq!(profile.language.is_some(), app == App::Radarr);
                }
                Item::ProfileGroups(file) => {
                    named_groups += file.groups.len();
                    grouped += file.groups.iter().map(|g| g.profiles.len()).sum::<usize>();
                    referenced.extend(
                        file.groups
                            .iter()
                            .flat_map(|g| g.profiles.iter().map(|(_, id)| id.clone())),
                    );
                }
                Item::SizeTable(table) => rows += table.qualities.len(),
                Item::Naming(naming) => {
                    naming_templates += naming.templates.len();
                    let kinds: BTreeSet<NameKind> =
                        naming.templates.iter().map(|t| t.kind).collect();
                    assert_eq!(kinds.len(), if app == App::Radarr { 2 } else { 5 });
                }
                Item::Conflicts(conflicts) => {
                    sets += conflicts.sets.len();
                    assert!(conflicts.sets.iter().all(|set| set.len() == 2));
                }
                Item::CustomFormat(_) | Item::Description(_) => {}
            }
        }
        assert_eq!(groups, default_groups, "{app:?}");
        assert_eq!(group_members, members, "{app:?}");
        assert_eq!(named_groups, profile_groups, "{app:?}");
        assert_eq!(grouped, profiles_grouped, "{app:?}");
        assert_eq!(rows, size_rows, "{app:?}");
        assert_eq!(naming_templates, templates, "{app:?}");
        assert_eq!(sets, 2, "{app:?}");
        // Every profile a group or the profile groups name is a profile of the copy.
        assert!(referenced.is_subset(&profile_ids), "{app:?}");
    }
}

#[test]
fn the_descriptions_are_plain_text() {
    let items = items();
    let mut stems = BTreeSet::new();
    let mut titled = 0;
    for (file, read) in &items {
        let Ok(Item::Description(description)) = &read.item else {
            continue;
        };
        stems.insert(read.name.clone());
        titled += usize::from(description.title.is_some());
        let all = format!(
            "{}\n{}",
            description.title.as_deref().unwrap_or(""),
            description.text
        );
        for mark in [
            "<!--", "-->", "--8<--", "{:", "{!", "{{", "!!!", "](", "<br", "<sub", "</", "**",
            "_This",
        ] {
            assert!(!all.contains(mark), "{} keeps {mark}: {all}", file.path);
        }
    }
    assert_eq!(stems.len(), 273);
    assert_eq!(titled, 261);
    // Every description of the copy, whatever carries it: the 273 files, the 8 formats, the
    // 78 groups and the 62 profiles that write their own, the 4 notes of the conflicts.
    let mut carried: Vec<(&str, String)> = Vec::new();
    for (file, read) in &items {
        let texts: Vec<String> = match read.item.as_ref().expect("reads") {
            Item::Description(description) => vec![
                description.text.to_string(),
                description
                    .title
                    .as_ref()
                    .map(ToString::to_string)
                    .unwrap_or_default(),
            ],
            Item::CustomFormat(format) => {
                format.description.iter().map(ToString::to_string).collect()
            }
            Item::FormatGroup(group) => group.description.iter().map(ToString::to_string).collect(),
            Item::QualityProfile(profile) => profile
                .description
                .iter()
                .map(ToString::to_string)
                .collect(),
            Item::Conflicts(conflicts) => conflicts
                .sets
                .iter()
                .flatten()
                .filter_map(|member| member.note.as_ref().map(ToString::to_string))
                .collect(),
            _ => Vec::new(),
        };
        carried.extend(texts.into_iter().map(|text| (file.path.as_str(), text)));
    }
    let own = |kind: fn(&Item) -> bool| {
        items
            .iter()
            .filter(|(_, read)| read.item.as_ref().is_ok_and(kind))
            .count()
    };
    assert_eq!(
        (
            own(|item| matches!(item, Item::CustomFormat(format) if format.description.is_some())),
            own(|item| matches!(item, Item::FormatGroup(group) if group.description.is_some())),
            own(
                |item| matches!(item, Item::QualityProfile(profile) if profile.description.is_some())
            ),
        ),
        (8, 78, 62)
    );
    for (path, text) in &carried {
        // No tag is left in the copy: no text of it holds the sign that opens one. The
        // reducer promises that for no input.
        assert!(!text.contains('<'), "{path}: {text}");
        assert!(
            !text
                .chars()
                .any(|c| c != '\n' && singularr_core::guide::is_control(c)),
            "{path} holds a control character"
        );
        // An image leaves no line of its own.
        assert!(
            !text.lines().any(|line| line.starts_with('!')),
            "{path}: {text}"
        );
        // No sentence ends in the place of a macro.
        assert!(
            !text
                .lines()
                .any(|line| line.ends_with("this Custom Format:")),
            "{path}: {text}"
        );
    }
    // A custom format finds its description by its file's name: a few under the name for
    // the app, the others under the name alone.
    for (app, described, for_the_app) in [(App::Radarr, 221, 3), (App::Sonarr, 223, 4)] {
        let (mut found, mut own) = (0, 0);
        for (file, read) in &items {
            if file.app != Some(app) || !matches!(read.item, Ok(Item::CustomFormat(_))) {
                continue;
            }
            let paths = layout::description_paths(app, &file.path);
            let at = paths
                .iter()
                .position(|path| stems.contains(item::stem_of(path)));
            found += usize::from(at.is_some());
            own += usize::from(at == Some(0));
        }
        assert_eq!((found, own), (described, for_the_app), "{app:?}");
    }
}

#[test]
fn two_patterns_of_the_copy_hold_a_backspace() {
    // In JSON a backslash and `b` is a backspace. The guide meant a word boundary and wrote
    // one backslash where two were needed: the pattern's second half can match no release in
    // the managers. The readers keep the pattern as written. A newer copy that corrects the
    // two files fails this count. No other pattern of the copy holds a character nobody sees.
    let mut held = Vec::new();
    for (file, read) in &items() {
        let Ok(Item::CustomFormat(format)) = &read.item else {
            continue;
        };
        for specification in &format.specifications {
            let (Test::ReleaseTitle(pattern)
            | Test::ReleaseGroup(pattern)
            | Test::Edition(pattern)) = &specification.test
            else {
                continue;
            };
            if pattern.chars().any(singularr_core::guide::is_unseen) {
                held.push((
                    file.path.as_str().to_owned(),
                    specification.name.clone(),
                    pattern.clone(),
                ));
            }
        }
    }
    assert_eq!(held.len(), 2, "{held:?}");
    let backslash = char::from(92);
    let backspace = char::from(8);
    let stored = format!("{backslash}[ZigZag{backslash}]|-ZigZab{backspace}");
    // The pattern as a page shows it: the backspace written out as the escape a .NET pattern
    // reads as a backspace.
    let shown = format!("{backslash}[ZigZag{backslash}]|-ZigZab{backslash}u0008");
    // What the author meant: the edge of a word. The shown text must not read as one.
    let boundary = format!("{backslash}b");
    for (path, name, pattern) in &held {
        assert!(path.ends_with("/cf/anime-web-tier-05.json"), "{path}");
        assert_eq!(
            (name.as_str(), pattern.as_str()),
            ("ZigZag", stored.as_str())
        );
        let escaped = singularr_core::guide::text::escaped(pattern);
        assert_eq!(escaped, shown);
        assert!(!escaped.contains(&boundary), "{escaped}");
        assert!(!escaped.chars().any(singularr_core::guide::is_unseen));
    }
}

#[test]
fn the_license_is_the_guides() {
    let license = text_of(layout::LICENSE);
    assert_eq!(
        singularr_core::guide::text::license_lines(&license),
        (
            Some("MIT License".into()),
            Some("Copyright (c) 2021 TRaSH".into())
        )
    );
}

// ---- the catalog and its rows -----------------------------------------------------------

fn catalog() -> Catalog {
    Catalog::build(
        wanted()
            .iter()
            .filter_map(|file| Entry::read(file, &bytes_of(&file.path)))
            .collect(),
    )
}

const BASE: &str =
    "https://github.com/TRaSH-Guides/Guides/blob/7316a2b6b9b81dd228512cfcd2a4de8698c7250a/";

#[test]
fn the_catalog_holds_every_item_once() {
    let catalog = catalog();
    assert_eq!(catalog.len(), 902);
    assert!(catalog.twice().is_empty(), "{:?}", catalog.twice());
    assert_eq!(catalog.problems(), 0);
    assert!(catalog.unread().is_empty(), "{:?}", catalog.unread());
    for (app, sets) in [(App::Radarr, 18), (App::Sonarr, 9)] {
        let found = catalog.score_sets(app);
        assert_eq!(found.len(), sets, "{app:?}: {found:?}");
        assert_eq!(found[0], "default");
        assert!(found[1..].is_sorted());
    }
    // A catalog does not differ from itself. An empty one lacks every item.
    assert!(!catalog.difference(&catalog).any());
    let none = Catalog::default();
    assert_eq!(none.difference(&catalog).added, 902);
    assert_eq!(catalog.difference(&none).removed, 902);
}

#[test]
fn the_rows_of_the_tables_are_those_of_the_copy() {
    let catalog = catalog();
    for (app, formats, grouped, several, profiles, sizes, templates, lossy) in [
        (App::Radarr, 242, 235, 34, 39, 4, 24, 17),
        (App::Sonarr, 235, 232, 14, 23, 2, 13, 11),
    ] {
        let rows = view::formats(&catalog, app);
        assert_eq!(rows.len(), formats, "{app:?}");
        assert!(rows.iter().all(|row| row.status == Status::Available));
        let keys: BTreeSet<&str> = rows.iter().map(|row| row.key.as_str()).collect();
        assert_eq!(keys.len(), formats, "{app:?}: a format is one row");
        let count = |f: &dyn Fn(&&view::FormatRow) -> bool| rows.iter().filter(f).count();
        assert_eq!(count(&|row| !row.groups.is_empty()), grouped, "{app:?}");
        assert_eq!(count(&|row| row.groups.len() > 1), several, "{app:?}");
        // The grouped formats come first, in the order of their groups. The others by name.
        let first_ungrouped = rows.iter().position(|row| row.groups.is_empty()).unwrap();
        assert_eq!(first_ungrouped, grouped, "{app:?}");
        assert!(rows[..grouped].is_sorted_by_key(|row| row.groups[0].to_lowercase()));
        assert!(rows[grouped..].is_sorted_by_key(|row| row.name.to_lowercase()));
        // Every summary is one sentence of plain text.
        for row in &rows {
            if let Some(summary) = &row.summary {
                assert!(
                    !summary.contains('\n') && !summary.contains('<'),
                    "{summary}"
                );
            }
        }

        let rows = view::profiles(&catalog, app);
        assert_eq!(rows.len(), profiles, "{app:?}");
        for row in &rows {
            assert!(row.group.is_some(), "{}", row.name);
            assert!(!row.ladder.is_empty(), "{}", row.name);
            assert!(
                catalog.score_sets(app).contains(&row.score_set),
                "{}",
                row.name
            );
        }
        assert_eq!(view::sizes(&catalog, app).len(), sizes, "{app:?}");

        let rows = view::naming(&catalog, app);
        assert_eq!(rows.len(), templates, "{app:?}");
        assert_eq!(
            rows.iter().filter(|row| !row.left_out.is_empty()).count(),
            lossy,
            "{app:?}"
        );
        assert!(rows.iter().all(|row| row.name_kind.is_some()));
    }
    let summary = view::summary(&catalog);
    assert_eq!(summary.len(), 2);
    assert_eq!(summary[0].app, App::Radarr);
    let counts: Vec<(Kind, usize, usize, usize)> = summary[0]
        .kinds
        .iter()
        .map(|c| (c.kind, c.rows, c.available, c.refused))
        .collect();
    assert_eq!(
        counts,
        [
            (Kind::CustomFormat, 242, 242, 0),
            (Kind::QualityProfile, 39, 39, 0),
            (Kind::SizeTable, 4, 4, 0),
            (Kind::Naming, 24, 24, 0),
        ]
    );
}

#[test]
fn an_item_reads_in_full() {
    let catalog = catalog();
    // AMZN (Radarr): a required title pattern and two sources.
    let row = view::formats(&catalog, App::Radarr)
        .into_iter()
        .find(|row| row.name == "AMZN")
        .expect("AMZN");
    let amzn = view::format(&catalog, App::Radarr, &row.key, Some(BASE)).expect("AMZN");
    assert_eq!(amzn.title.as_deref(), Some("Amazon Prime Video"));
    assert_eq!(
        row.summary.as_deref(),
        Some(
            "Amazon Prime Video is a global streaming service owned by Amazon, offering a wide range of movies, TV series, and original productions."
        )
    );
    assert!(
        amzn.description
            .as_deref()
            .unwrap()
            .starts_with(row.summary.as_deref().unwrap())
    );
    let specifications: Vec<(&str, bool, &str)> = amzn
        .specifications
        .iter()
        .map(|s| (s.kind, s.required, s.value.as_str()))
        .collect();
    assert_eq!(
        specifications,
        [
            ("release_title", true, r"\b(amzn|amazon(hd)?)\b"),
            ("source", false, "WEBDL"),
            ("source", false, "WEBRIP"),
        ]
    );
    // The guide gives a streaming service no points of its own.
    assert!(amzn.scores.is_empty() && row.scores.is_empty());
    assert_eq!(row.groups, ["[Streaming Services] General"]);
    assert_eq!(amzn.groups[0].name, "[Streaming Services] General");
    assert!(amzn.groups[0].default && amzn.groups[0].required);
    assert_eq!(row.profiles, amzn.profiles.len());
    assert!(amzn.profiles.iter().any(|p| p.via == "group"));
    assert_eq!(amzn.links[0].kind, "source");
    assert_eq!(
        amzn.links[0].url,
        format!("{BASE}docs/json/radarr/cf/amzn.json")
    );
    assert!(amzn.links.iter().all(|link| link.open));
    assert_eq!(amzn.path, "docs/json/radarr/cf/amzn.json");
    assert_eq!(amzn.blob, Some(blob::id(&bytes_of(&amzn.path))));

    // Remux Tier 01 (Radarr): its points by score set, the default set first.
    let row = view::formats(&catalog, App::Radarr)
        .into_iter()
        .find(|row| row.name == "Remux Tier 01")
        .expect("Remux Tier 01");
    let tier = view::format(&catalog, App::Radarr, &row.key, None).expect("it");
    let scores: Vec<(&str, i64)> = tier
        .scores
        .iter()
        .map(|score| (score.set.as_str(), score.points))
        .collect();
    assert_eq!(
        scores,
        [
            ("default", 1950),
            ("anime-radarr", 975),
            ("french-multi-vf", 0)
        ]
    );
    assert_eq!(row.scores["default"], 1950);
    assert_eq!((row.specifications, tier.specifications.len()), (12, 12));
    assert!(tier.links.is_empty());

    // A format of a conflict set names what it excludes.
    let sdr = view::formats(&catalog, App::Radarr)
        .into_iter()
        .find(|row| row.name == "SDR")
        .expect("SDR");
    let sdr = view::format(&catalog, App::Radarr, &sdr.key, None).expect("SDR");
    let excluded: Vec<&str> = sdr.excludes.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(excluded, ["SDR (no WEBDL)"]);
    assert!(sdr.links.iter().all(|link| link.kind != "source"));

    // HD Bluray + WEB (Radarr): the cutoff is its first step.
    let row = view::profiles(&catalog, App::Radarr)
        .into_iter()
        .find(|row| row.name == "HD Bluray + WEB")
        .expect("the profile");
    assert_eq!(row.group.as_deref(), Some("Standard"));
    assert_eq!(row.ladder, ["Bluray-1080p", "WEB 1080p", "Bluray-720p"]);
    assert_eq!(row.score_set, "default");
    let profile = view::profile(&catalog, App::Radarr, &row.key, Some(BASE)).expect("it");
    assert_eq!(profile.cutoff, "Bluray-1080p");
    assert_eq!(profile.steps[1].members, ["WEBRip-1080p", "WEBDL-1080p"]);
    assert_eq!(profile.formats.len(), row.formats);
    assert!(profile.formats.iter().all(|f| f.known));
    assert_eq!(
        (
            profile.min_format_score,
            profile.cutoff_format_score,
            profile.min_upgrade_format_score
        ),
        (0, 10_000, 1)
    );
    assert_eq!(profile.language.as_deref(), Some("Original"));
    assert!(
        profile
            .groups
            .iter()
            .any(|g| g.name == "[Streaming Services] General" && g.default)
    );
    assert_eq!(profile.groups.len(), 12);
    assert_eq!(
        profile.description.as_deref(),
        Some("Quality Profile that covers:\n- WEBDL: 1080p\n- Bluray: 720p, 1080p")
    );
    let kinds: Vec<&str> = profile.links.iter().map(|l| l.kind).collect();
    assert_eq!(kinds, ["source", "guide"]);
    assert!(profile.links.iter().all(|link| link.open));

    // A Sonarr profile names the size table it suggests.
    let row = &view::profiles(&catalog, App::Sonarr)[0];
    let profile = view::profile(&catalog, App::Sonarr, &row.key, None).expect("it");
    assert!(profile.size_table.is_some_and(|t| t.name.is_some()));

    // The movie size table: megabytes per minute. Gigabytes per hour stand beside them.
    let row = view::sizes(&catalog, App::Radarr)
        .into_iter()
        .find(|row| row.name == "movie")
        .expect("movie");
    let table = view::size(&catalog, App::Radarr, &row.key, None).expect("it");
    assert_eq!(table.qualities.len(), row.qualities);
    let bluray = table
        .qualities
        .iter()
        .find(|q| q.quality == "Bluray-1080p")
        .expect("Bluray-1080p");
    assert_eq!((bluray.min, bluray.max), (50.8, 2000.0));
    assert_eq!(
        (bluray.min_gb_per_hour, bluray.max_gb_per_hour),
        (2.98, 117.19)
    );

    // An item is found under its own app and kind alone.
    assert!(view::format(&catalog, App::Radarr, "no-such-key", None).is_none());
    assert!(view::profile(&catalog, App::Radarr, &amzn.key, None).is_none());
    assert!(view::size(&catalog, App::Sonarr, &row.key, None).is_none());
}

/// A route answers a table with its rows, their count and the revision they are of. Cut to
/// its first rows the answer keeps the count of all. An item names its revision too. A kind
/// that has no table, or no item to open, answers none.
#[test]
fn a_table_and_an_item_answer_with_the_revision_they_are_of() {
    let catalog = catalog();
    let tables = view::Tables::of(&catalog);
    let revision = Some("7316a2b");
    for app in App::ALL {
        for kind in view::TABLES {
            let all = tables.answer(app, kind, revision, None).expect("a table");
            let rows = all["items"].as_array().expect("rows");
            assert!(!rows.is_empty());
            assert_eq!(all["total"], rows.len());
            assert_eq!(all["revision"], "7316a2b");
            let few = tables.answer(app, kind, None, Some(2)).expect("a table");
            assert_eq!(
                few["items"].as_array().expect("rows").as_slice(),
                &rows[..2]
            );
            assert_eq!(few["total"], rows.len(), "the count of all rows stays");
            assert!(few["revision"].is_null());
            let key = rows[0]["key"].as_str().expect("a key");
            let opened = view::answer_item(&catalog, app, kind, key, None, revision);
            if kind == Kind::Naming {
                assert_eq!(opened, None, "a template opens no item");
                continue;
            }
            let item = opened.expect("a kind that opens").expect("the item");
            assert_eq!(
                (&item["key"], &item["revision"]),
                (&rows[0]["key"], &all["revision"])
            );
            let missing = view::answer_item(&catalog, app, kind, "no-such-key", None, revision);
            assert_eq!(missing, Some(None));
        }
        assert!(
            tables
                .answer(app, Kind::FormatGroup, revision, None)
                .is_none()
        );
    }
}

#[test]
fn selected_guide_formats_and_profiles_become_executable_saved_policy() {
    use singularr_core::{
        guide::import::apply, policy::EvalContext, profile::Model, release::parse,
    };
    let guide = catalog();
    let app = App::Radarr;
    let keys: Vec<String> = ["AMZN", "ATVP"]
        .into_iter()
        .map(|name| {
            guide
                .of(Some(app), Kind::CustomFormat)
                .find(|e| e.name == name)
                .unwrap()
                .key
                .clone()
        })
        .collect();
    let mut model = Model::default();
    let target = singularr_core::profile::Profile::new("movies", "Movies", Default::default());
    model.profiles.push(target);
    apply(
        &mut model,
        &guide,
        app,
        Kind::CustomFormat,
        &keys,
        Some("movies"),
        "default",
    )
    .unwrap();
    assert_eq!(model.rules.len(), 2);
    let saved = serde_json::to_vec(&model).unwrap();
    let mut model: Model = serde_json::from_slice(&saved).unwrap();
    let rule = model.rules.iter().find(|r| r.name == "AMZN").unwrap();
    assert!(
        rule.when
            .matches(
                &parse("A.Movie.2024.1080p.AMZN.WEB-DL-GROUP"),
                &EvalContext::default()
            )
            .is_some()
    );
    assert!(
        rule.when
            .matches(
                &parse("A.Movie.2024.1080p.NF.WEB-DL-GROUP"),
                &EvalContext::default()
            )
            .is_none()
    );
    assert!(
        apply(
            &mut model,
            &guide,
            app,
            Kind::CustomFormat,
            &keys,
            Some("movies"),
            "default"
        )
        .unwrap()
        .iter()
        .all(|i| !i.changed)
    );
    let profiles = guide.profiles(app);
    let selected = profiles
        .iter()
        .find(|e| e.name == "HD Bluray + WEB")
        .unwrap();
    let out = apply(
        &mut model,
        &guide,
        app,
        Kind::QualityProfile,
        std::slice::from_ref(&selected.key),
        None,
        "default",
    )
    .unwrap();
    // The guide has no format for a sign language version, and its profile still takes none.
    let policy = singularr_core::profile::compile(&model, "1").unwrap();
    let lane = policy.lane(&out[0].id).unwrap();
    let action = |name: &str| {
        let ctx = EvalContext::default();
        singularr_core::policy::decide(&policy, lane, None, &parse(name), &ctx).action
    };
    use singularr_core::policy::Action;
    assert_eq!(
        action("A.Movie.2024.1080p.AMZN.WEB-DL.DDP5.1.H.264-NTb"),
        Action::Grab
    );
    assert_eq!(
        action("A.Movie.2024.with.ASL.1080p.AMZN.WEB-DL.DDP5.1.H.264-NTb"),
        Action::Hold
    );
    assert!(out[0].changed && out[0].formats > 1);
    let added = model.profiles.iter().find(|p| p.id == out[0].id).unwrap();
    assert!(added.scores.ladder.as_ref().unwrap().len() > 1 && added.manager_profiles.is_empty());
    assert!(selected.profile().unwrap().formats.iter().all(|(_, key)| {
        added
            .more
            .rules
            .iter()
            .any(|p| p.key.ends_with(key) && p.points.is_some())
    }));
    let encoded = singularr_core::profile::export(&model, "guide test").unwrap();
    assert!(encoded.contains("TRaSH Guides"));
}

#[test]
fn a_negated_flag_needs_a_report_from_the_indexer() {
    use singularr_core::{guide::scoring::GuideMatch, policy::EvalContext, release::parse};
    let guide = catalog();
    let mut format = guide
        .of(Some(App::Radarr), Kind::CustomFormat)
        .find(|e| e.name == "FreeLeech")
        .unwrap()
        .format()
        .unwrap()
        .clone();
    format.specifications[0].negate = true;
    let rule = GuideMatch::from_format(App::Radarr, &format).unwrap();
    let release = parse("Example.2020.1080p.BluRay-GRP");
    for (flags, matches) in [
        (None, false),
        (Some(vec![]), true),
        (Some(vec!["Freeleech".into()]), false),
    ] {
        assert_eq!(
            rule.matches(
                &release,
                &EvalContext {
                    indexer_flags: flags,
                    ..Default::default()
                }
            ),
            matches
        );
    }
}

#[test]
fn catalog_imports_validate_every_definition_before_offering_a_save() {
    use singularr_core::{
        guide::{import::apply, scoring::GuideMatch},
        profile::Model,
    };
    let guide = catalog();
    for app in [App::Radarr, App::Sonarr] {
        let mut formats = 0;
        for entry in guide.of(Some(app), Kind::CustomFormat) {
            let format = entry.format().unwrap();
            GuideMatch::from_format(app, format).unwrap_or_else(|e| panic!("{}: {e}", format.name));
            formats += 1;
        }
        let mut profiles = 0;
        for entry in guide.profiles(app) {
            match apply(
                &mut Model::default(),
                &guide,
                app,
                Kind::QualityProfile,
                std::slice::from_ref(&entry.key),
                None,
                "default",
            ) {
                Ok(_) => profiles += 1,
                Err(e) => panic!("{}: {e}", entry.name),
            }
        }
        println!(
            "{}: {formats} executable formats and {profiles} quality profiles",
            app.key()
        );
    }
}
