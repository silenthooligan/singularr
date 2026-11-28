use super::catalog::{Catalog, Difference, Entry, Twice, Via};
use super::item::{self, Item, NameKind, Test};
use super::layout::{self, LayoutError, Limits, Listed, Role};
use super::text;
use super::view::{self, Status};
use super::{App, Kind, Problem, blob, is_key, path_key, tables};

// ---- the blob id ------------------------------------------------------------------------

#[test]
fn the_blob_id_is_gits() {
    // `git hash-object` of an empty file, of "hello\n" and of "test content\n".
    assert_eq!(blob::id(b""), "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391");
    assert_eq!(
        blob::id(b"hello\n"),
        "ce013625030ba8dba906f756967f9e9ca394464a"
    );
    assert_eq!(
        blob::id(b"test content\n"),
        "d670460b4b4aece5915caf5c68d12f560a9fe3e4"
    );
    // One byte more is another id.
    assert_ne!(blob::id(b"hello\n"), blob::id(b"hello\n\n"));
}

#[test]
fn a_blob_id_is_forty_lower_case_hex_digits() {
    assert!(blob::is_id("e69de29bb2d1d6434b8b29ae775ad8c2e48c5391"));
    for other in [
        "",
        "master",
        "e69de29bb2d1d6434b8b29ae775ad8c2e48c539",
        "e69de29bb2d1d6434b8b29ae775ad8c2e48c53911",
        "E69DE29BB2D1D6434B8B29AE775AD8C2E48C5391",
        "g69de29bb2d1d6434b8b29ae775ad8c2e48c5391",
        "e69de29bb2d1d6434b8b29ae775ad8c2e48c539/",
    ] {
        assert!(!blob::is_id(other), "{other}");
    }
}

// ---- keys -------------------------------------------------------------------------------

#[test]
fn a_key_is_a_hash_or_a_slug() {
    assert!(is_key("d1d67249d3890e49bc12e275d989a7e9"));
    assert!(is_key("my-format_1.2"));
    assert!(is_key(&"a".repeat(64)));
    for other in ["", "a b", "a/b", "../x", "a%2Fb", "é", &"a".repeat(65)] {
        assert!(!is_key(other), "{other}");
    }
}

// ---- reading: custom formats ------------------------------------------------------------

const PATH: &str = "docs/json/radarr/cf/sample.json";

fn read_cf(app: App, body: &str) -> item::Read {
    item::read(Some(app), Kind::CustomFormat, PATH, body.as_bytes())
}

fn problem_of(read: &item::Read) -> &str {
    match &read.item {
        Err(problem) => problem.as_str(),
        Ok(_) => panic!("the file reads: {}", read.name),
    }
}

const SAMPLE: &str = r#"{
  "trash_id": "b3b3a6ac74ecbd56bcdbefa4799fb9df",
  "trash_scores": { "default": 100, "sqp-1-1080p": -10000 },
  "trash_regex": "https://regex101.com/r/pFDRYM/1",
  "name": "AMZN",
  "includeCustomFormatWhenRenaming": true,
  "specifications": [
    { "name": "Amazon", "implementation": "ReleaseTitleSpecification", "negate": false, "required": true,
      "fields": { "value": "\\b(amzn|amazon(hd)?)\\b" } },
    { "name": "WEBDL", "implementation": "SourceSpecification", "negate": false, "required": false,
      "fields": { "value": 7 } },
    { "name": "Not German", "implementation": "LanguageSpecification", "negate": true, "required": false,
      "fields": { "value": 4, "exceptLanguage": false } }
  ]
}"#;

#[test]
fn a_custom_format_reads() {
    let read = read_cf(App::Radarr, SAMPLE);
    assert_eq!(read.key, "b3b3a6ac74ecbd56bcdbefa4799fb9df");
    assert_eq!(read.name, "AMZN");
    let Ok(Item::CustomFormat(format)) = read.item else {
        panic!("{:?}", read.item);
    };
    assert!(format.in_file_names);
    assert_eq!(format.points("default"), Some(100));
    assert_eq!(format.points("sqp-1-1080p"), Some(-10000));
    // A set the format does not name takes the default set's points.
    assert_eq!(format.points("german"), Some(100));
    assert_eq!(
        format.regex_url.as_deref(),
        Some("https://regex101.com/r/pFDRYM/1")
    );
    assert_eq!(format.specifications.len(), 3);
    assert_eq!(
        format.specifications[0].test,
        Test::ReleaseTitle(r"\b(amzn|amazon(hd)?)\b".into())
    );
    assert!(format.specifications[0].required);
    assert_eq!(format.specifications[1].test, Test::Source(7));
    assert_eq!(
        format.specifications[2].test,
        Test::Language {
            value: 4,
            except: false
        }
    );
    assert!(format.specifications[2].negate);
    assert!(format.unread.is_empty());
}

#[test]
fn a_format_without_scores_has_no_points() {
    let body = SAMPLE.replace(
        r#""trash_scores": { "default": 100, "sqp-1-1080p": -10000 },"#,
        "",
    );
    let Ok(Item::CustomFormat(format)) = read_cf(App::Radarr, &body).item else {
        panic!("reads");
    };
    assert_eq!(format.points("default"), None);
}

#[test]
fn a_file_that_does_not_read_names_its_reason() {
    let cases: &[(&str, String, &str)] = &[
        ("not JSON", "{ nope".into(), "Not JSON: line 1 column 3"),
        ("not an object", "[1, 2]".into(), "Not an object"),
        (
            "no trash_id",
            SAMPLE.replace(r#""trash_id": "b3b3a6ac74ecbd56bcdbefa4799fb9df","#, ""),
            "Missing field: trash_id",
        ),
        (
            "a trash_id that is no key",
            SAMPLE.replace("b3b3a6ac74ecbd56bcdbefa4799fb9df", "../../etc"),
            "Not a key: trash_id",
        ),
        (
            "an unknown specification",
            SAMPLE.replace("SourceSpecification", "MoonPhaseSpecification"),
            "Unknown specification: MoonPhaseSpecification",
        ),
        (
            "a value of the wrong type",
            SAMPLE.replace(r#""value": 7"#, r#""value": "WEBDL""#),
            "Not a whole number: specifications[1].fields.value",
        ),
        (
            "a flag of the wrong type",
            SAMPLE.replace(r#""negate": true"#, r#""negate": "yes""#),
            "Not true or false: specifications[2].negate",
        ),
        (
            "a score that is no whole number",
            SAMPLE.replace(r#""default": 100"#, r#""default": 100.5"#),
            "Not a whole number: trash_scores.default",
        ),
        (
            "a key of the manager's this build does not know",
            SAMPLE.replace(
                r#""name": "AMZN","#,
                r#""name": "AMZN", "minimumScore": 3,"#,
            ),
            "Unknown field: minimumScore",
        ),
        (
            "an unknown key in a specification",
            SAMPLE.replace(r#""required": true,"#, r#""required": true, "weight": 2,"#),
            "Unknown field: specifications[0].weight",
        ),
        (
            "an unknown key among the fields",
            SAMPLE.replace(
                r#""fields": { "value": 7 }"#,
                r#""fields": { "value": 7, "min": 1 }"#,
            ),
            "Unknown field: specifications[1].fields.min",
        ),
        (
            "no specifications",
            r#"{ "trash_id": "a", "name": "A", "specifications": [] }"#.into(),
            "Empty value: specifications",
        ),
        (
            "an empty pattern",
            SAMPLE.replace(r#""\\b(amzn|amazon(hd)?)\\b""#, r#""""#),
            "Empty value: specifications[0].fields.value",
        ),
        (
            "a key written twice",
            SAMPLE.replace(r#""name": "AMZN","#, r#""name": "AMZN", "name": "NF","#),
            "Key written twice: name at line 5 column 24",
        ),
        (
            "a name no table can show",
            SAMPLE.replace("AMZN", &"A".repeat(201)),
            "Too long: name, more than 200 characters",
        ),
    ];
    for (what, body, reason) in cases {
        let read = read_cf(App::Radarr, body);
        assert_eq!(problem_of(&read), *reason, "{what}");
    }
}

#[test]
fn a_file_that_does_not_read_keeps_its_place() {
    // No key in it: the token of the path is the key and the file name the name.
    let read = read_cf(App::Radarr, "{ nope");
    assert_eq!(read.key, path_key(PATH));
    assert_eq!(read.key, "~cba51b0499f82f58c029");
    assert_eq!(read.name, "sample");
    // A key and a name that read stay, whatever else is wrong.
    let body = SAMPLE.replace("SourceSpecification", "MoonPhaseSpecification");
    let read = read_cf(App::Radarr, &body);
    assert_eq!(read.key, "b3b3a6ac74ecbd56bcdbefa4799fb9df");
    assert_eq!(read.name, "AMZN");
    assert!(read.item.is_err());
    // A key that is no key is never the key.
    let body = SAMPLE.replace("b3b3a6ac74ecbd56bcdbefa4799fb9df", "../../etc");
    assert_eq!(read_cf(App::Radarr, &body).key, path_key(PATH));
}

#[test]
fn a_new_note_of_the_guide_is_unread_and_the_file_reads() {
    let body = SAMPLE.replace(
        r#""name": "AMZN","#,
        r#""name": "AMZN", "trash_reviewed": "2026-11-01","#,
    );
    let Ok(Item::CustomFormat(format)) = read_cf(App::Radarr, &body).item else {
        panic!("reads");
    };
    assert_eq!(format.unread.names, ["trash_reviewed"]);
    // Below the top a key that starts so is as unknown as any.
    let body = SAMPLE.replace(
        r#""fields": { "value": 7 }"#,
        r#""fields": { "value": 7, "trash_note": 1 }"#,
    );
    assert_eq!(
        problem_of(&read_cf(App::Radarr, &body)),
        "Unknown field: specifications[1].fields.trash_note"
    );
}

#[test]
fn each_manager_has_its_own_kinds_of_specification() {
    let with = |implementation: &str, fields: &str| {
        format!(
            r#"{{ "trash_id": "a", "name": "A", "specifications": [
                {{ "name": "x", "implementation": "{implementation}", "negate": false, "required": false,
                   "fields": {fields} }} ] }}"#
        )
    };
    let test_of = |app: App, body: &str| match read_cf(app, body).item {
        Ok(Item::CustomFormat(format)) => Ok(format.specifications[0].test.clone()),
        Ok(_) => unreachable!(),
        Err(problem) => Err(problem.as_str().to_owned()),
    };
    let modifier = with("QualityModifierSpecification", r#"{ "value": 5 }"#);
    assert_eq!(
        test_of(App::Radarr, &modifier),
        Ok(Test::QualityModifier(5))
    );
    assert_eq!(
        test_of(App::Sonarr, &modifier),
        Err("Unknown specification: QualityModifierSpecification".into())
    );
    let release_type = with("ReleaseTypeSpecification", r#"{ "value": 3 }"#);
    assert_eq!(
        test_of(App::Sonarr, &release_type),
        Ok(Test::ReleaseType(3))
    );
    assert_eq!(
        test_of(App::Radarr, &release_type),
        Err("Unknown specification: ReleaseTypeSpecification".into())
    );
    let size = with("SizeSpecification", r#"{ "min": 1, "max": 9.5 }"#);
    assert_eq!(
        test_of(App::Sonarr, &size),
        Ok(Test::Size { min: 1.0, max: 9.5 })
    );
    let year = with("YearSpecification", r#"{ "min": 1950, "max": 1979 }"#);
    assert_eq!(
        test_of(App::Radarr, &year),
        Ok(Test::Year {
            min: 1950,
            max: 1979
        })
    );
    let edition = with("EditionSpecification", r#"{ "value": "imax" }"#);
    assert_eq!(
        test_of(App::Radarr, &edition),
        Ok(Test::Edition("imax".into()))
    );
    let group = with("ReleaseGroupSpecification", r#"{ "value": "^(FLUX)$" }"#);
    assert_eq!(
        test_of(App::Sonarr, &group),
        Ok(Test::ReleaseGroup("^(FLUX)$".into()))
    );
    for (kind, implementation, body) in [
        (
            "quality_modifier",
            "QualityModifierSpecification",
            &modifier,
        ),
        ("size", "SizeSpecification", &size),
        ("year", "YearSpecification", &year),
    ] {
        let test = test_of(App::Radarr, body).expect(kind);
        assert_eq!(test.kind(), kind);
        assert_eq!(test.implementation(), implementation);
    }
}

#[test]
fn a_reason_is_never_long() {
    let body = SAMPLE.replace("SourceSpecification", &"X".repeat(600));
    let read = read_cf(App::Radarr, &body);
    assert_eq!(problem_of(&read).len(), Problem::MAX);
    // Cut between characters. No character is cut.
    let body = SAMPLE.replace("SourceSpecification", &"é".repeat(600));
    let read = read_cf(App::Radarr, &body);
    assert!(problem_of(&read).len() <= Problem::MAX);
    assert!(problem_of(&read).ends_with('é'));
}

#[test]
fn a_byte_order_mark_is_skipped() {
    let body = format!("\u{feff}{SAMPLE}");
    assert!(read_cf(App::Radarr, &body).item.is_ok());
}

// ---- reading: the other kinds -----------------------------------------------------------

const GROUP: &str = r#"{
  "name": "[Audio] Audio Formats",
  "trash_id": "9d5acd8f1da78dfbae788182f7605200",
  "trash_description": "Audio formats<br>for <b>movies</b>",
  "default": "true",
  "custom_formats": [
    { "name": "TrueHD ATMOS", "trash_id": "496f355514737f7d83bf7aa4d24f8169", "required": true },
    { "name": "DTS X", "trash_id": "2f22d89048b01681dde8afe203bf2e95", "required": false, "default": true }
  ],
  "quality_profiles": { "include": {
    "Remux + WEB 1080p": "9ca12ea80aa55ef916e3751f4b874151",
    "HD Bluray + WEB": "d1d67249d3890e49bc12e275d989a7e9" } }
}"#;

fn read_as(app: App, kind: Kind, body: &str) -> item::Read {
    item::read(
        Some(app),
        kind,
        "docs/json/x/y/file-name.json",
        body.as_bytes(),
    )
}

#[test]
fn a_format_group_reads() {
    let read = read_as(App::Radarr, Kind::FormatGroup, GROUP);
    assert_eq!(read.key, "9d5acd8f1da78dfbae788182f7605200");
    assert_eq!(read.name, "[Audio] Audio Formats");
    let Ok(Item::FormatGroup(group)) = read.item else {
        panic!("{:?}", read.item);
    };
    assert!(group.default);
    assert_eq!(group.members.len(), 2);
    assert!(group.members[0].required);
    assert_eq!(group.members[0].default, None);
    assert_eq!(group.members[1].default, Some(true));
    // The file's order, whatever the names sort to.
    assert_eq!(group.profiles[0].0, "Remux + WEB 1080p");
    assert_eq!(group.profiles[1].1, "d1d67249d3890e49bc12e275d989a7e9");
}

#[test]
fn a_groups_default_reads_as_text_or_as_a_flag() {
    let default_of = |body: String| match read_as(App::Radarr, Kind::FormatGroup, &body).item {
        Ok(Item::FormatGroup(group)) => Ok(group.default),
        Ok(_) => unreachable!(),
        Err(problem) => Err(problem.as_str().to_owned()),
    };
    assert_eq!(default_of(GROUP.into()), Ok(true));
    assert_eq!(
        default_of(GROUP.replace(r#""true""#, r#""false""#)),
        Ok(false)
    );
    assert_eq!(default_of(GROUP.replace(r#""true""#, "true")), Ok(true));
    assert_eq!(
        default_of(GROUP.replace(r#""default": "true","#, "")),
        Ok(false)
    );
    assert_eq!(
        default_of(GROUP.replace(r#""true""#, r#""yes""#)),
        Err("Not true or false: default".into())
    );
    // A group that names its profiles another way is not read as one that names none.
    assert_eq!(
        default_of(GROUP.replace(r#""include""#, r#""exclude""#)),
        Err("Missing field: quality_profiles.include".into())
    );
    assert_eq!(
        default_of(GROUP.replace("d1d67249d3890e49bc12e275d989a7e9", "not a key")),
        Err("Not a key: quality_profiles.include.HD Bluray + WEB".into())
    );
}

const PROFILE: &str = r#"{
  "trash_id": "d1d67249d3890e49bc12e275d989a7e9",
  "name": "HD Bluray + WEB",
  "trash_description": "Quality Profile that covers:<br>- WEBDL: 1080p",
  "trash_url": "https://trash-guides.info/Radarr/radarr-setup-quality-profiles/#hd-bluray-web",
  "trash_score_set": "sqp-1-1080p",
  "group": 1,
  "upgradeAllowed": true,
  "cutoff": "Bluray-1080p",
  "minFormatScore": 0,
  "cutoffFormatScore": 10000,
  "minUpgradeFormatScore": 1,
  "language": "Original",
  "items": [
    { "name": "Bluray-1080p", "allowed": true },
    { "name": "WEB 1080p", "allowed": true, "items": ["WEBRip-1080p", "WEBDL-1080p"] },
    { "name": "Bluray-720p", "allowed": false }
  ],
  "formatItems": { "Remux Tier 01": "3a3ff47579026e76d6504ebea39390de", "AMZN": "b3b3a6ac74ecbd56bcdbefa4799fb9df" },
  "trash_quality_definition": { "series": "bef99584217af744e404ed44a33af589" }
}"#;

#[test]
fn a_quality_profile_reads() {
    let read = read_as(App::Sonarr, Kind::QualityProfile, PROFILE);
    assert_eq!(read.name, "HD Bluray + WEB");
    let Ok(Item::QualityProfile(profile)) = read.item else {
        panic!("{:?}", read.item);
    };
    assert_eq!(profile.score_set(), "sqp-1-1080p");
    assert_eq!(profile.cutoff, "Bluray-1080p");
    assert_eq!(
        (
            profile.min_format_score,
            profile.cutoff_format_score,
            profile.min_upgrade_format_score
        ),
        (0, 10000, 1)
    );
    assert_eq!(profile.language.as_deref(), Some("Original"));
    assert_eq!(profile.items.len(), 3);
    assert_eq!(profile.items[1].members, ["WEBRip-1080p", "WEBDL-1080p"]);
    assert!(profile.items[0].members.is_empty());
    assert!(!profile.items[2].allowed);
    assert_eq!(profile.formats[0].0, "Remux Tier 01");
    assert_eq!(
        profile.size_table,
        Some(("series".into(), "bef99584217af744e404ed44a33af589".into()))
    );
    assert!(profile.unread.is_empty());
}

#[test]
fn a_quality_profile_that_does_not_read_names_its_reason() {
    let cases = [
        (
            PROFILE.replace(r#""cutoff": "Bluray-1080p""#, r#""cutoff": "Remux-2160p""#),
            "Unknown cutoff: no quality of that name",
        ),
        (
            PROFILE.replace(r#""upgradeAllowed": true,"#, ""),
            "Missing field: upgradeAllowed",
        ),
        (
            PROFILE.replace(r#""minFormatScore": 0"#, r#""minFormatScore": "0""#),
            "Not a whole number: minFormatScore",
        ),
        (
            PROFILE.replace(r#""WEBDL-1080p""#, "7"),
            "Not text: items[1].items[1]",
        ),
        (
            PROFILE.replace(r#""allowed": false"#, r#""allowed": false, "weight": 1"#),
            "Unknown field: items[2].weight",
        ),
        (
            PROFILE.replace(
                r#"{ "series": "bef99584217af744e404ed44a33af589" }"#,
                r#"{ "a": "b", "c": "d" }"#,
            ),
            "Not one size table: trash_quality_definition",
        ),
        (
            PROFILE.replace(
                r#""group": 1,"#,
                r#""group": 1, "minimumCustomFormatScore": 1,"#,
            ),
            "Unknown field: minimumCustomFormatScore",
        ),
    ];
    for (body, reason) in cases {
        let read = read_as(App::Radarr, Kind::QualityProfile, &body);
        assert_eq!(problem_of(&read), reason);
    }
    // No score set: the default one.
    let body = PROFILE.replace(r#""trash_score_set": "sqp-1-1080p","#, "");
    let Ok(Item::QualityProfile(profile)) = read_as(App::Radarr, Kind::QualityProfile, &body).item
    else {
        panic!("reads");
    };
    assert_eq!(profile.score_set(), "default");
}

#[test]
fn profile_groups_read_in_the_files_order() {
    let body = r#"[
      { "name": "Standard", "profiles": { "web-1080p": "72dae194fc92bf828f32cde7744e51a1", "anime": "20e0fc959f1f1704bed501f23bdae76f" } },
      { "name": "SQP", "profiles": { "sqp-1": "0896c29d74de619df168d23b98104b22" } }
    ]"#;
    let read = read_as(App::Sonarr, Kind::ProfileGroup, body);
    // A kind without a trash_id: the token of the path is the key, the file name the name.
    assert_eq!(read.key, path_key("docs/json/x/y/file-name.json"));
    assert_eq!(read.name, "file-name");
    let Ok(Item::ProfileGroups(file)) = read.item else {
        panic!("{:?}", read.item);
    };
    assert_eq!(file.groups.len(), 2);
    assert_eq!(file.groups[0].name, "Standard");
    assert_eq!(file.groups[0].profiles[0].0, "web-1080p");
    assert_eq!(file.groups[0].profiles[1].0, "anime");
    let read = read_as(App::Sonarr, Kind::ProfileGroup, r#"{ "name": "Standard" }"#);
    assert_eq!(problem_of(&read), "Not a list");
    let read = read_as(
        App::Sonarr,
        Kind::ProfileGroup,
        r#"[{ "name": "Standard", "profiles": { "a": 1 } }]"#,
    );
    assert_eq!(problem_of(&read), "Not text: [0].profiles.a");
}

#[test]
fn a_size_table_reads() {
    let body = r#"{ "trash_id": "aed34b9f60ee115dfa7918b742336277", "type": "movie", "qualities": [
        { "quality": "HDTV-720p", "min": 17.1, "preferred": 1999, "max": 2000 },
        { "quality": "Bluray-1080p", "min": 50.8, "preferred": 1999, "max": 2000 } ] }"#;
    let read = read_as(App::Radarr, Kind::SizeTable, body);
    // A size table's name is its type.
    assert_eq!(read.name, "movie");
    let Ok(Item::SizeTable(table)) = read.item else {
        panic!("{:?}", read.item);
    };
    assert_eq!(table.kind, "movie");
    assert_eq!(table.qualities[1].quality, "Bluray-1080p");
    assert_eq!(
        (
            table.qualities[1].min,
            table.qualities[1].preferred,
            table.qualities[1].max
        ),
        (50.8, 1999.0, 2000.0)
    );
    let read = read_as(App::Radarr, Kind::SizeTable, &body.replace("17.1", "-1"));
    assert_eq!(problem_of(&read), "Below zero: qualities[0].min");
    let read = read_as(
        App::Radarr,
        Kind::SizeTable,
        &body.replace("17.1", r#""17.1""#),
    );
    assert_eq!(problem_of(&read), "Not a number: qualities[0].min");
}

#[test]
fn naming_reads_by_manager() {
    let radarr = r#"{ "folder": { "default": "{Movie CleanTitle} ({Release Year})", "plex-imdb": "{Movie CleanTitle} ({Release Year}) {imdb-{ImdbId}}" },
                      "file": { "standard": "{Movie CleanTitle} {(Release Year)}" } }"#;
    let Ok(Item::Naming(naming)) = read_as(App::Radarr, Kind::Naming, radarr).item else {
        panic!("reads");
    };
    let kinds: Vec<(NameKind, &str)> = naming
        .templates
        .iter()
        .map(|t| (t.kind, t.scheme.as_str()))
        .collect();
    assert_eq!(
        kinds,
        [
            (NameKind::MovieFolder, "default"),
            (NameKind::MovieFolder, "plex-imdb"),
            (NameKind::MovieFile, "standard"),
        ]
    );
    assert_eq!(
        naming.templates[2].template,
        "{Movie CleanTitle} {(Release Year)}"
    );

    let sonarr = r#"{ "season": { "default": "Season {season:00}" },
                      "series": { "default": "{Series TitleYear}" },
                      "episodes": { "standard": { "default": "S{season:00}E{episode:00}" },
                                    "daily": { "default": "{Air-Date}" },
                                    "anime": { "default": "{absolute:000}" },
                                    "sports": { "default": "{Event}" } } }"#;
    let Ok(Item::Naming(naming)) = read_as(App::Sonarr, Kind::Naming, sonarr).item else {
        panic!("reads");
    };
    let kinds: Vec<&str> = naming.templates.iter().map(|t| t.kind.key()).collect();
    assert_eq!(
        kinds,
        [
            "series_folder",
            "season_folder",
            "episode_file",
            "daily_episode_file",
            "anime_episode_file"
        ]
    );
    // A kind of episode this build does not know adds templates and changes none: unread.
    assert_eq!(naming.unread.names, ["episodes.sports"]);

    // The other manager's file does not read as this one's.
    let read = read_as(App::Sonarr, Kind::Naming, radarr);
    assert_eq!(problem_of(&read), "Missing field: series");
    let read = read_as(App::Radarr, Kind::Naming, sonarr);
    assert_eq!(problem_of(&read), "Missing field: folder");
    let read = read_as(
        App::Radarr,
        Kind::Naming,
        &radarr.replace(
            r#""standard": "{Movie CleanTitle} {(Release Year)}""#,
            r#""standard": """#,
        ),
    );
    assert_eq!(problem_of(&read), "Empty value: file.standard");
}

#[test]
fn conflicts_read_as_sets() {
    let body = r#"{ "$schema": "../../../schemas/conflicts.schema.json", "custom_formats": [
        { "9c38ebb7384dada637be8899efa68e6f": { "name": "SDR", "desc": "" },
          "25c12f78430a3a23413652cbd1d48d77": { "name": "SDR (no WEBDL)", "desc": "Keeps WEBDL" } } ] }"#;
    let Ok(Item::Conflicts(conflicts)) = read_as(App::Radarr, Kind::Conflicts, body).item else {
        panic!("reads");
    };
    assert_eq!(conflicts.sets.len(), 1);
    assert_eq!(conflicts.sets[0][0].name, "SDR");
    assert_eq!(conflicts.sets[0][0].note, None);
    assert_eq!(conflicts.sets[0][1].note.as_deref(), Some("Keeps WEBDL"));
    assert_eq!(
        conflicts.sets[0][1].trash_id,
        "25c12f78430a3a23413652cbd1d48d77"
    );

    let one =
        r#"{ "custom_formats": [ { "9c38ebb7384dada637be8899efa68e6f": { "name": "SDR" } } ] }"#;
    assert_eq!(
        problem_of(&read_as(App::Radarr, Kind::Conflicts, one)),
        "Fewer than two formats: custom_formats[0]"
    );
    let other = r#"{ "custom_formats": [], "quality_profiles": [] }"#;
    assert_eq!(
        problem_of(&read_as(App::Radarr, Kind::Conflicts, other)),
        "Unknown field: quality_profiles"
    );
    // No sets is a file that reads.
    let none = r#"{ "custom_formats": [] }"#;
    assert!(read_as(App::Radarr, Kind::Conflicts, none).item.is_ok());
}

#[test]
fn a_description_reads_for_no_manager() {
    let read = item::read(
        None,
        Kind::Description,
        "includes/cf-descriptions/amzn.md",
        b"**Amazon**\n\nA streaming service.\n",
    );
    assert_eq!(read.key, path_key("includes/cf-descriptions/amzn.md"));
    assert_eq!(read.name, "amzn");
    let Ok(Item::Description(description)) = read.item else {
        panic!("reads");
    };
    assert_eq!(description.title.as_deref(), Some("Amazon"));
    assert_eq!(description.text, "A streaming service.");
    // Every other kind belongs to a manager.
    let read = item::read(None, Kind::CustomFormat, PATH, SAMPLE.as_bytes());
    assert_eq!(problem_of(&read), "No app");
}

#[test]
fn the_words_of_apps_and_kinds_read_back() {
    for app in App::ALL {
        assert_eq!(App::from_key(app.key()), Some(app));
    }
    assert_eq!(App::from_key("lidarr"), None);
    for kind in Kind::ALL {
        assert_eq!(Kind::from_key(kind.key()), Some(kind));
        if let Some(key) = kind.metadata_key() {
            assert_eq!(Kind::from_metadata_key(key), Some(kind));
        }
    }
    assert_eq!(Kind::Description.metadata_key(), None);
    assert_eq!(Kind::from_metadata_key("media_naming"), None);
}

// ---- the layout -------------------------------------------------------------------------

const METADATA: &str = r#"{
  "$schema": "metadata.schema.json",
  "json_paths": {
    "radarr": {
      "custom_formats": ["docs/json/radarr/cf"],
      "conflicts": ["docs/json/radarr/conflicts.json"]
    },
    "sonarr": { "custom_formats": ["docs/json/sonarr/cf"] }
  }
}"#;

/// `metadata.json` read under the limits a pass uses.
fn metadata(text: &str) -> Result<layout::Metadata, LayoutError> {
    layout::metadata(text.as_bytes(), &Limits::DEFAULT)
}

fn listed(path: &str, bytes: u64) -> Listed {
    Listed {
        path: path.into(),
        blob: blob::id(path.as_bytes()),
        bytes,
    }
}

fn listing() -> Vec<Listed> {
    vec![
        listed("README.md", 9_000),
        listed("LICENSE", 1_000),
        listed("metadata.json", 500),
        listed("docs/json/sonarr/cf/b.json", 200),
        listed("docs/json/radarr/cf/b.json", 200),
        listed("docs/json/radarr/cf/a.json", 100),
        listed("docs/json/radarr/cf/notes.md", 50),
        listed("docs/json/radarr/cf/deeper/c.json", 50),
        listed("docs/json/radarr/conflicts.json", 300),
        listed("docs/json/radarr/dummy-files/d.json", 50),
        listed("docs/json/guide-only/e.json", 50),
        listed("includes/cf-descriptions/a.md", 400),
        listed("includes/cf-descriptions/deeper/f.md", 400),
        listed("includes/cf/g.md", 400),
    ]
}

#[test]
fn metadata_names_folders_and_files_per_app_and_kind() {
    let metadata = metadata(METADATA).expect("reads");
    let named: Vec<(App, Kind, &str)> = metadata
        .paths
        .iter()
        .map(|n| (n.app, n.kind, n.path.as_str()))
        .collect();
    assert_eq!(
        named,
        [
            (App::Radarr, Kind::CustomFormat, "docs/json/radarr/cf"),
            (
                App::Radarr,
                Kind::Conflicts,
                "docs/json/radarr/conflicts.json"
            ),
            (App::Sonarr, Kind::CustomFormat, "docs/json/sonarr/cf"),
        ]
    );
}

#[test]
fn metadata_may_name_no_path_outside_the_layout() {
    for path in [
        "../secrets",
        "docs/json/radarr",
        "docs/json/radarr/cf/deeper",
        "/docs/json/radarr/cf",
        "docs/json/radarr/../../..",
        "docs/json/radarr/.",
        "docs/json//cf",
        "docs/json/radarr/c f",
        "docs/json/radarr/cf?x=1",
        "docs/json/radarr/cf%2F..",
        "docs\\json\\radarr\\cf",
        "docs/jsonx/radarr/cf",
        "https://example.org/docs/json/radarr/cf",
        "includes/cf-descriptions",
        "",
    ] {
        let text = METADATA.replace("docs/json/sonarr/cf", &path.replace('\\', "\\\\"));
        assert_eq!(
            metadata(&text),
            Err(LayoutError::Outside(path.into())),
            "{path}"
        );
    }
}

#[test]
fn metadata_that_does_not_read_fails_by_its_reason() {
    let message = |text: &str| metadata(text).unwrap_err().to_string();
    assert_eq!(
        message("{}"),
        "metadata.json does not read: Missing field: json_paths"
    );
    assert_eq!(
        message("<html>"),
        "metadata.json does not read: Not JSON: line 1 column 1"
    );
    assert_eq!(
        message(&METADATA.replace(r#"["docs/json/sonarr/cf"]"#, r#""docs/json/sonarr/cf""#)),
        "metadata.json does not read: Not a list: json_paths.sonarr.custom_formats"
    );
    assert_eq!(
        message(&METADATA.replace(r#"["docs/json/sonarr/cf"]"#, "[7]")),
        "metadata.json does not read: Not text: json_paths.sonarr.custom_formats[0]"
    );
}

/// `metadata.json` decides which files a catalog has. A key this build does not know is noted
/// and what it names is left unread: an app, a kind, a key beside `json_paths`. The pass reads
/// what it knows.
#[test]
fn metadata_notes_a_key_it_does_not_know_by_name() {
    let unknown = |text: &str| metadata(text).expect("reads").unknown.names;
    let with = |kind: &str, top: &str, more: &str| {
        format!(
            r#"{{ {top} "json_paths": {{ "radarr": {{ "custom_formats": ["docs/json/radarr/cf"], "{kind}": ["docs/json/radarr/x"] }} {more} }} }}"#
        )
    };
    assert!(unknown(&with("naming", "", "")).is_empty());
    assert!(unknown(&with("naming", r#""$schema": "x","#, "")).is_empty());
    // An app this build does not know: another manager, or one written another way.
    assert_eq!(
        unknown(&with("naming", "", r#", "lidarr": {}"#)),
        ["json_paths.lidarr"]
    );
    assert_eq!(
        unknown(&with("naming", "", r#", "Radarr": {}"#)),
        ["json_paths.Radarr"]
    );
    // A kind this build does not know.
    assert_eq!(
        unknown(&with("customFormats", "", "")),
        ["json_paths.radarr.customFormats"]
    );
    assert_eq!(
        unknown(&with("media_naming", "", "")),
        ["json_paths.radarr.media_naming"]
    );
    // A key beside `json_paths`.
    assert_eq!(
        unknown(&with("naming", r#""version": 2,"#, "")),
        ["version"]
    );
    // What an unknown kind names is no path of the catalog.
    let read = metadata(&with("media_naming", "", "")).expect("reads");
    assert_eq!(read.paths.len(), 1);
    assert_eq!(read.paths[0].path, "docs/json/radarr/cf");
}

/// A `metadata.json` that names no path would read as a clean catalog of nothing.
#[test]
fn metadata_that_names_no_path_is_refused() {
    for text in [
        r#"{"json_paths":{}}"#,
        r#"{"json_paths":{"radarr":null,"sonarr":{}}}"#,
        r#"{"json_paths":{"radarr":{"custom_formats":[]}}}"#,
        r#"{"json_paths":{"radarr":{"custom_formats":null,"naming":[]},"sonarr":{"conflicts":[]}}}"#,
    ] {
        assert_eq!(metadata(text), Err(LayoutError::NoPaths), "{text}");
    }
    assert_eq!(
        LayoutError::NoPaths.to_string(),
        "metadata.json names no path"
    );
    // A path named twice for one kind is one path.
    let twice = r#"{"json_paths":{"radarr":{"custom_formats":["docs/json/radarr/cf","docs/json/radarr/cf"]}}}"#;
    assert_eq!(metadata(twice).expect("reads").paths.len(), 1);
}

#[test]
fn the_wanted_files_are_those_the_layout_names() {
    let metadata = metadata(METADATA).expect("reads");
    let selection = layout::wanted(&metadata, &listing(), &Limits::DEFAULT).expect("fits");
    assert_eq!(selection.unread, []);
    let wanted = selection.files;
    let got: Vec<(Option<App>, Role, &str)> = wanted
        .iter()
        .map(|w| (w.app, w.role, w.path.as_str()))
        .collect();
    // metadata.json, the license, the items by app, kind and path, the descriptions last. A
    // file deeper than its folder, a file of another ending and a folder nobody names are
    // left out.
    assert_eq!(
        got,
        [
            (None, Role::Metadata, "metadata.json"),
            (None, Role::License, "LICENSE"),
            (
                Some(App::Radarr),
                Role::Item(Kind::CustomFormat),
                "docs/json/radarr/cf/a.json"
            ),
            (
                Some(App::Radarr),
                Role::Item(Kind::CustomFormat),
                "docs/json/radarr/cf/b.json"
            ),
            (
                Some(App::Radarr),
                Role::Item(Kind::Conflicts),
                "docs/json/radarr/conflicts.json"
            ),
            (
                Some(App::Sonarr),
                Role::Item(Kind::CustomFormat),
                "docs/json/sonarr/cf/b.json"
            ),
            (
                None,
                Role::Item(Kind::Description),
                "includes/cf-descriptions/a.md"
            ),
        ]
    );
    assert_eq!(wanted[2].blob, blob::id(b"docs/json/radarr/cf/a.json"));
    assert_eq!(wanted[2].bytes, 100);
}

#[test]
fn a_listing_without_a_license_reads_and_one_without_a_named_path_does_not() {
    let metadata = metadata(METADATA).expect("reads");
    let mut files = listing();
    files.retain(|file| file.path != "LICENSE");
    let selection = layout::wanted(&metadata, &files, &Limits::DEFAULT).expect("fits");
    assert_eq!(selection.files.len(), 6);
    assert_eq!(
        layout::wanted(&metadata, &[], &Limits::DEFAULT),
        Err(LayoutError::NoMetadata)
    );
    // A folder or a file `metadata.json` names and the listing lacks: the catalog would lose
    // that kind without a word. The listing is refused by the path.
    let mut files = listing();
    files.retain(|file| !file.path.starts_with("docs/json/sonarr/cf/"));
    assert_eq!(
        layout::wanted(&metadata, &files, &Limits::DEFAULT),
        Err(LayoutError::Missing("docs/json/sonarr/cf".into()))
    );
    let mut files = listing();
    files.retain(|file| file.path != "docs/json/radarr/conflicts.json");
    assert_eq!(
        layout::wanted(&metadata, &files, &Limits::DEFAULT),
        Err(LayoutError::Missing(
            "docs/json/radarr/conflicts.json".into()
        ))
    );
    assert_eq!(
        LayoutError::Missing("docs/json/sonarr/cf".into()).to_string(),
        "metadata.json names a path that is no .json file and no folder of the listing: docs/json/sonarr/cf"
    );
}

#[test]
fn a_listing_over_a_limit_is_refused_before_any_file_is_read() {
    let metadata = metadata(METADATA).expect("reads");
    let files = listing();
    // The seven wanted files have 2,700 bytes in all. The largest has 1,000.
    let fits = Limits {
        files: 7,
        file_bytes: 1_000,
        total_bytes: 2_700,
        metadata_bytes: 500,
    };
    assert!(layout::wanted(&metadata, &files, &fits).is_ok());
    assert_eq!(
        layout::wanted(&metadata, &files, &Limits { files: 6, ..fits }),
        Err(LayoutError::TooMany { count: 7, limit: 6 })
    );
    // A file over the limit of one file fails nothing: a license is left out, an item is one
    // unread file.
    let smaller = layout::wanted(
        &metadata,
        &files,
        &Limits {
            file_bytes: 999,
            ..fits
        },
    )
    .expect("the pass goes on");
    assert!(smaller.files.iter().all(|file| file.role != Role::License));
    assert_eq!(smaller.files.len(), 6);
    assert!(smaller.unread.is_empty());
    let smaller = layout::wanted(
        &metadata,
        &files,
        &Limits {
            file_bytes: 150,
            ..fits
        },
    )
    .expect("the pass goes on");
    assert!(
        smaller
            .unread
            .iter()
            .all(|file| file.reason.words() == "Too large"),
        "{:?}",
        smaller.unread
    );
    assert!(!smaller.unread.is_empty());
    assert_eq!(smaller.files.len() + smaller.unread.len(), 6);
    assert_eq!(
        layout::wanted(
            &metadata,
            &files,
            &Limits {
                total_bytes: 2_699,
                ..fits
            }
        ),
        Err(LayoutError::TooMuch {
            bytes: 2_700,
            limit: 2_699
        })
    );
    // The words a failed run shows.
    assert_eq!(
        LayoutError::TooMany { count: 7, limit: 6 }.to_string(),
        "7 files to read, the limit is 6"
    );
    assert_eq!(
        LayoutError::TooLarge {
            path: "LICENSE".into(),
            bytes: 1_000,
            limit: 999
        }
        .to_string(),
        "LICENSE has 1000 bytes, the limit is 999"
    );
    assert_eq!(
        LayoutError::TooMuch {
            bytes: 2_700,
            limit: 2_699
        }
        .to_string(),
        "the files to read have 2700 bytes in all, the limit is 2699"
    );
    // The limits a pass uses.
    assert_eq!(
        Limits::DEFAULT,
        Limits {
            files: 4_000,
            file_bytes: 512 * 1024,
            total_bytes: 32 * 1024 * 1024,
            metadata_bytes: 64 * 1024
        }
    );
}

#[test]
fn a_listing_that_cannot_be_trusted_is_refused() {
    let metadata = metadata(METADATA).expect("reads");
    let mut twice = listing();
    twice.push(listed("docs/json/radarr/cf/a.json", 100));
    assert_eq!(
        layout::wanted(&metadata, &twice, &Limits::DEFAULT),
        Err(LayoutError::Twice("docs/json/radarr/cf/a.json".into()))
    );
    let mut bad_id = listing();
    bad_id[5].blob = "master".into();
    assert_eq!(
        layout::wanted(&metadata, &bad_id, &Limits::DEFAULT),
        Err(LayoutError::BadId("docs/json/radarr/cf/a.json".into()))
    );
    // A file nobody reads may have any name.
    let mut files = listing();
    files.push(listed("docs/Radarr/images/a b.png", 10));
    assert!(layout::wanted(&metadata, &files, &Limits::DEFAULT).is_ok());
}

#[test]
fn a_format_looks_for_its_description_under_two_names() {
    assert_eq!(
        layout::description_paths(App::Sonarr, "docs/json/sonarr/cf/x265-hd.json"),
        [
            "includes/cf-descriptions/x265-hd-sonarr.md",
            "includes/cf-descriptions/x265-hd.md"
        ]
    );
}

#[test]
fn a_path_segment_needs_no_escaping() {
    for ok in ["cf", "amzn.json", "a_b-c.1", "LICENSE"] {
        assert!(layout::is_segment(ok), "{ok}");
    }
    for other in [
        "",
        ".",
        "..",
        "a b",
        "a/b",
        "a\\b",
        "a%20b",
        "a?b",
        "é",
        &"a".repeat(129),
    ] {
        assert!(!layout::is_segment(other), "{other}");
    }
}

#[test]
fn a_tree_of_github_reads_as_files() {
    let text = r#"{ "sha": "7316a2b6b9b81dd228512cfcd2a4de8698c7250a", "url": "https://api.github.com/x",
      "tree": [
        { "path": "docs", "mode": "040000", "type": "tree", "sha": "f6e23c2ea231c19621b010a083f9387b2e9097d8", "url": "u" },
        { "path": "docs/a.json", "mode": "100644", "type": "blob", "sha": "68311aa1ae9165db32afeed68788eabef83d1af0", "size": 182, "url": "u" },
        { "path": "vendor", "mode": "160000", "type": "commit", "sha": "68311aa1ae9165db32afeed68788eabef83d1af0" }
      ], "truncated": false }"#;
    assert_eq!(
        layout::github_tree(text.as_bytes()),
        Ok(vec![Listed {
            path: "docs/a.json".into(),
            blob: "68311aa1ae9165db32afeed68788eabef83d1af0".into(),
            bytes: 182
        }])
    );
    let problem = |text: String| {
        layout::github_tree(text.as_bytes())
            .unwrap_err()
            .as_str()
            .to_owned()
    };
    assert_eq!(
        problem(text.replace(r#""truncated": false"#, r#""truncated": true"#)),
        "The listing is truncated"
    );
    assert_eq!(
        problem(text.replace(r#", "truncated": false"#, "")),
        "No truncated"
    );
    assert_eq!(
        problem(text.replace(r#""size": 182, "#, "")),
        "tree[1].size is not a size"
    );
    assert_eq!(
        problem(text.replace("182", "-1")),
        "tree[1].size is not a size"
    );
    assert_eq!(
        problem(text.replace(r#""tree": ["#, r#""trees": ["#)),
        "No tree"
    );
    assert_eq!(problem("[]".into()), "Not an object");
    assert_eq!(problem("<html>".into()), "Not JSON: line 1 column 1");
}

#[test]
fn a_commit_of_github_gives_its_id_and_its_date() {
    let text = r#"{ "sha": "7316a2b6b9b81dd228512cfcd2a4de8698c7250a",
      "commit": { "author": { "date": "2026-11-26T10:54:57Z" },
                  "committer": { "date": "2026-11-26T10:54:57Z" },
                  "tree": { "sha": "433121f58360e94dd02eecda99c5288a622db2da" } } }"#;
    assert_eq!(
        layout::github_commit(text),
        Ok(layout::Commit {
            id: "7316a2b6b9b81dd228512cfcd2a4de8698c7250a".into(),
            date: Some("2026-11-26T10:54:57Z".into())
        })
    );
    // A commit without a date is a commit all the same.
    let bare = r#"{ "sha": "7316a2b6b9b81dd228512cfcd2a4de8698c7250a" }"#;
    assert_eq!(layout::github_commit(bare).unwrap().date, None);
    let problem = |text: &str| layout::github_commit(text).unwrap_err().0;
    assert_eq!(problem(r#"{ "sha": "master" }"#), "sha is not a commit id");
    assert_eq!(problem(r#"{ "sha": 7 }"#), "sha is not a commit id");
    assert_eq!(problem(r#"{ "message": "Not Found" }"#), "No sha");
    assert_eq!(problem("[]"), "Not an object");
    assert_eq!(problem(""), "Not JSON: line 1 column 0");
}

// ---- the tables -------------------------------------------------------------------------

#[test]
fn every_table_names_a_number_once() {
    for app in App::ALL {
        for (table, rows) in tables::all(app) {
            for (i, (number, name)) in rows.iter().enumerate() {
                assert!(!name.is_empty());
                assert!(
                    !rows[..i].iter().any(|(n, _)| n == number),
                    "{app:?} {table}: {number} twice"
                );
            }
        }
    }
}

#[test]
fn the_managers_numbers_have_their_names() {
    // The sources are numbered apart.
    assert_eq!(tables::source(App::Radarr, 7), Some("WEBDL"));
    assert_eq!(tables::source(App::Radarr, 8), Some("WEBRIP"));
    assert_eq!(tables::source(App::Radarr, 9), Some("BLURAY"));
    assert_eq!(tables::source(App::Radarr, 6), Some("TV"));
    assert_eq!(tables::source(App::Sonarr, 3), Some("Web"));
    assert_eq!(tables::source(App::Sonarr, 4), Some("WebRip"));
    assert_eq!(tables::source(App::Sonarr, 6), Some("Bluray"));
    assert_eq!(tables::source(App::Sonarr, 7), Some("BlurayRaw"));
    assert_eq!(tables::source(App::Sonarr, 8), None);
    assert_eq!(tables::source(App::Radarr, 10), None);
    assert_eq!(tables::modifier(5), Some("Remux"));
    assert_eq!(tables::modifier(4), Some("BRDisk"));
    assert_eq!(tables::modifier(6), None);
    assert_eq!(tables::resolution(2160), Some("2160p"));
    assert_eq!(tables::resolution(1440), None);
    // The flags too: Internal is 32 in Radarr and 8 in Sonarr.
    assert_eq!(tables::indexer_flag(App::Radarr, 32), Some("Internal"));
    assert_eq!(tables::indexer_flag(App::Sonarr, 8), Some("Internal"));
    assert_eq!(tables::indexer_flag(App::Radarr, 8), Some("PTP Golden"));
    assert_eq!(tables::indexer_flag(App::Sonarr, 3), None);
    assert_eq!(tables::release_type(3), Some("SeasonPack"));
    // The languages agree up to 25.
    assert_eq!(
        tables::language(App::Radarr, tables::ORIGINAL_LANGUAGE),
        Some("Original")
    );
    assert_eq!(tables::language(App::Sonarr, -2), Some("Original"));
    assert_eq!(tables::language(App::Radarr, 4), Some("German"));
    assert_eq!(tables::language(App::Sonarr, 21), Some("Korean"));
    assert_eq!(tables::language(App::Radarr, 26), Some("Hindi"));
    assert_eq!(tables::language(App::Sonarr, 26), Some("Arabic"));
    assert_eq!(tables::language(App::Radarr, -1), Some("Any"));
    assert_eq!(tables::language(App::Sonarr, -1), None);
    assert_eq!(tables::language(App::Radarr, 99), None);
}

// ---- description text -------------------------------------------------------------------

#[test]
fn a_description_becomes_plain_text() {
    let source = "<!-- markdownlint-disable MD036 MD041-->\n\
**Amazon Prime Video**<br>\n\
\n\
Amazon Prime Video is a *global* streaming service. It is `included` with **Prime**.\n\
\n\
For more information, visit the [Wikipedia page](https://en.wikipedia.org/wiki/Prime_(service)){:target=\"_blank\" rel=\"noopener noreferrer\"}.\n\
\n\
!!! warning \"Careful\"\n\
\n\
    Keep in mind <b>not</b> all trackers support this.\n\
    - Blame the <a href=\"javascript:alert(1)\">naming</a>.\n\
\n\
--8<-- \"includes/cf-descriptions/apply-10000.md\"\n\
{! include-markdown \"../../includes/support.md\" !}\n\
<sub>*This also boosts DV HDR10+.*</sub>\n\
<!-- markdownlint-enable MD036 MD041-->\n";
    let description = text::description(source);
    assert_eq!(description.title.as_deref(), Some("Amazon Prime Video"));
    assert_eq!(
        description.text,
        "Amazon Prime Video is a global streaming service. It is included with Prime.\n\
\n\
For more information, visit the Wikipedia page.\n\
\n\
Careful\n\
\n\
Keep in mind not all trackers support this.\n\
- Blame the naming.\n\
\n\
This also boosts DV HDR10+."
    );
}

#[test]
fn a_description_loses_the_markup_the_reducer_knows() {
    let cases = [
        ("<script>alert(1)</script>", "alert(1)"),
        ("<img src=x onerror=alert(1)>", ""),
        ("a <!-- hidden --> b", "a b"),
        ("a <!-- never closed", "a"),
        ("![alt text](https://example.org/a.png)", ""),
        ("[text](javascript:alert(1))", "text"),
        ("[text][ref]", "text"),
        ("<https://example.org/a>", "https://example.org/a"),
        (
            "Quality Profile that covers:<br>- WEBDL: 1080p<BR/>- Bluray: 720p",
            "Quality Profile that covers:\n- WEBDL: 1080p\n- Bluray: 720p",
        ),
        ("# Heading\n\ntext", "Heading\n\ntext"),
        ("> quoted\n> more", "quoted\nmore"),
        ("* one\n+ two\n- three", "- one\n- two\n- three"),
        ("a\n\n---\n\nb", "a\n\nb"),
        ("| a | b |\n|---|---|\n| 1 | 2 |", "| a | b |\n| 1 | 2 |"),
        ("```\ncode *kept*\n```", "code kept"),
        ("a `*.mkv` and `*.mp4` b", "a *.mkv and *.mp4 b"),
        ("5 &lt; 6 &amp;&amp; 7 &gt; 6", "5 < 6 && 7 > 6"),
        ("&lt;b&gt;text&lt;/b&gt;", "<b>text</b>"),
        ("1 \\* 2 \\* 3", "1 * 2 * 3"),
        ("a   b\t\tc", "a b c"),
        ("{ .md-button } text {#id}", "text"),
        (
            "the token {Movie Title} stays",
            "the token {Movie Title} stays",
        ),
        ("a\r\n\r\n\r\n\r\nb", "a\n\nb"),
        (
            "snake_case_name and trash_id",
            "snake_case_name and trash_id",
        ),
        (
            "_This Custom Format will only match on_ `DV HLG`",
            "This Custom Format will only match on DV HLG",
        ),
        (
            "!!! Danger \"Score one of them `0`<br>in your profile.\"",
            "Score one of them 0\nin your profile.",
        ),
        ("??? note\n\n    Folded text.", "Note\n\nFolded text."),
        (
            "Added [{{ radarr['cf']['x265-no-hdrdv']['name'] }}](/Radarr/x#y){:target=\"_blank\"} at {{ radarr['cf']['x265-hd']['trash_scores']['default'] }}.",
            "Added x265-no-hdrdv at .",
        ),
        (
            "[!Imax Enhanced Example](/Radarr/images/imax-e/imax-e.1.png)",
            "Imax Enhanced Example",
        ),
        (
            "Score: `{{ radarr['cf']['x265-hd']['trash_scores']['default'] }}`",
            "",
        ),
    ];
    for (source, plain) in cases {
        assert_eq!(text::plain(source), plain, "{source}");
    }
    // A description without a bold first line has no title.
    let description = text::description("Plain first line.\n\n**Bold later**");
    assert_eq!(description.title, None);
    assert_eq!(description.text, "Plain first line.\n\nBold later");
    assert_eq!(text::description(""), text::Description::default());
}

#[test]
fn the_first_sentence_is_the_line_under_a_name() {
    let cases = [
        ("One sentence. A second one.", "One sentence."),
        ("One sentence only", "One sentence only"),
        (
            "Dolby Digital 5.1 audio. Lossy.",
            "Dolby Digital 5.1 audio.",
        ),
        (
            "Groups, e.g. scene groups, are listed. More.",
            "Groups, e.g. scene groups, are listed.",
        ),
        ("Is it lossless? Yes.", "Is it lossless?"),
        (
            "First paragraph\nsecond line. Third.\n\nSecond paragraph.",
            "First paragraph",
        ),
        (
            "- A collection of known low-quality groups. More.",
            "A collection of known low-quality groups.",
        ),
        ("Ends with a mark.", "Ends with a mark."),
        (
            "Version 2.0 (the new one). Next.",
            "Version 2.0 (the new one).",
        ),
        ("", ""),
    ];
    for (text, sentence) in cases {
        assert_eq!(text::first_sentence(text), sentence, "{text}");
    }
}

/// A first line that ends with a colon leads into a list: alone it says nothing.
#[test]
fn a_summary_takes_the_first_item_of_the_list_a_line_leads_into() {
    let cases = [
        (
            "Groups that:\n\n- Have built a strong reputation. And more.\n- Pay attention to detail",
            "Groups that: Have built a strong reputation.",
        ),
        (
            "Covers:\n- WEBDL: 2160p\n- Remux: 2160p",
            "Covers: WEBDL: 2160p",
        ),
        // No list under the colon: the line stands as it is.
        ("Note:\n\nA paragraph follows.", "Note:"),
        ("Ends with a colon:", "Ends with a colon:"),
        // A sentence of its own is the summary, whatever follows.
        ("One sentence. A second one:\n- item", "One sentence."),
        ("Plain text.\n\n- item", "Plain text."),
        ("", ""),
    ];
    for (text, summary) in cases {
        assert_eq!(text::summary(text), summary, "{text}");
    }
}

#[test]
fn a_license_gives_its_name_and_its_copyright_line() {
    let license =
        "MIT License\n\nCopyright (c) 2021 TRaSH\n\nPermission is hereby granted, free of charge\n";
    assert_eq!(
        text::license_lines(license),
        (
            Some("MIT License".into()),
            Some("Copyright (c) 2021 TRaSH".into())
        )
    );
    assert_eq!(text::license_lines("\n\n"), (None, None));
    assert_eq!(
        text::license_lines("Some terms\nno such line"),
        (Some("Some terms".into()), None)
    );
    // A line of any length is cut.
    let long = format!("{}\ncopyright {}", "L".repeat(500), "x".repeat(500));
    let (name, copyright) = text::license_lines(&long);
    assert_eq!(name.map(|n| n.len()), Some(200));
    assert_eq!(copyright.map(|c| c.len()), Some(200));
}

// ---- the catalog ------------------------------------------------------------------------

fn wanted_item(app: Option<App>, kind: Kind, path: &str, body: &str) -> (layout::Wanted, String) {
    (
        layout::Wanted {
            app,
            role: Role::Item(kind),
            path: path.into(),
            blob: blob::id(body.as_bytes()),
            bytes: body.len() as u64,
        },
        body.to_owned(),
    )
}

fn format_file(app: App, stem: &str, id: &str, name: &str) -> (layout::Wanted, String) {
    let body = SAMPLE
        .replace("b3b3a6ac74ecbd56bcdbefa4799fb9df", id)
        .replace(r#""name": "AMZN""#, &format!(r#""name": "{name}""#));
    wanted_item(
        Some(app),
        Kind::CustomFormat,
        &format!("docs/json/{}/cf/{stem}.json", app.key()),
        &body,
    )
}

fn catalog_of(files: &[(layout::Wanted, String)]) -> Catalog {
    Catalog::build(
        files
            .iter()
            .filter_map(|(file, body)| Entry::read(file, body.as_bytes()))
            .collect(),
    )
}

/// Two formats, a group that holds both, a profile that names one, a conflict set, the
/// profile groups, a size table, a naming file and three descriptions.
fn small() -> Vec<(layout::Wanted, String)> {
    let group = GROUP
        .replace("496f355514737f7d83bf7aa4d24f8169", "aa")
        .replace("2f22d89048b01681dde8afe203bf2e95", "bb")
        .replace("9ca12ea80aa55ef916e3751f4b874151", "p1")
        .replace("d1d67249d3890e49bc12e275d989a7e9", "p2");
    let profile = PROFILE
        .replace("d1d67249d3890e49bc12e275d989a7e9", "p1")
        .replace("3a3ff47579026e76d6504ebea39390de", "aa")
        .replace("b3b3a6ac74ecbd56bcdbefa4799fb9df", "zz")
        .replace("bef99584217af744e404ed44a33af589", "s1");
    vec![
        format_file(App::Radarr, "alpha", "aa", "Alpha"),
        format_file(App::Radarr, "beta", "bb", "Beta"),
        format_file(App::Radarr, "gamma", "cc", "Gamma"),
        format_file(App::Sonarr, "alpha", "aa", "Alpha"),
        wanted_item(
            Some(App::Radarr),
            Kind::FormatGroup,
            "docs/json/radarr/cf-groups/g.json",
            &group,
        ),
        wanted_item(
            Some(App::Radarr),
            Kind::QualityProfile,
            "docs/json/radarr/quality-profiles/p.json",
            &profile,
        ),
        wanted_item(
            Some(App::Radarr),
            Kind::ProfileGroup,
            "docs/json/radarr/quality-profile-groups/groups.json",
            r#"[{ "name": "Standard", "profiles": { "one": "p1" } }]"#,
        ),
        wanted_item(
            Some(App::Radarr),
            Kind::Conflicts,
            "docs/json/radarr/conflicts.json",
            r#"{ "custom_formats": [ { "aa": { "name": "Alpha" }, "cc": { "name": "Gamma" } } ] }"#,
        ),
        wanted_item(
            Some(App::Radarr),
            Kind::SizeTable,
            "docs/json/radarr/quality-size/movie.json",
            r#"{ "trash_id": "s1", "type": "movie", "qualities": [ { "quality": "Bluray-1080p", "min": 50.8, "preferred": 1999, "max": 2000 } ] }"#,
        ),
        wanted_item(
            Some(App::Radarr),
            Kind::Naming,
            "docs/json/radarr/naming/radarr-naming.json",
            r#"{ "folder": { "default": "{Movie CleanTitle} ({Release Year})" }, "file": { "standard": "{Movie CleanTitle} {(Release Year)} {MediaInfo 3D}" } }"#,
        ),
        wanted_item(
            None,
            Kind::Description,
            "includes/cf-descriptions/alpha.md",
            "**Alpha in full**\n\nThe first one. More about it.\n",
        ),
        wanted_item(
            None,
            Kind::Description,
            "includes/cf-descriptions/alpha-sonarr.md",
            "**Alpha for shows**\n\nThe one for shows.\n",
        ),
        wanted_item(
            None,
            Kind::Description,
            "includes/cf-descriptions/unused.md",
            "Nobody's.\n",
        ),
    ]
}

#[test]
fn a_catalog_answers_what_holds_what() {
    let catalog = catalog_of(&small());
    assert_eq!(catalog.len(), 13);
    assert!(catalog.twice().is_empty());
    assert_eq!(catalog.problems(), 0);
    // An item is an app, a kind and a key: the same key in the other app is another item.
    let alpha = catalog
        .get(Some(App::Radarr), Kind::CustomFormat, "aa")
        .unwrap();
    assert_eq!(alpha.path, "docs/json/radarr/cf/alpha.json");
    assert!(
        catalog
            .get(Some(App::Sonarr), Kind::CustomFormat, "aa")
            .is_some()
    );
    assert!(
        catalog
            .get(Some(App::Sonarr), Kind::CustomFormat, "bb")
            .is_none()
    );
    assert!(
        catalog
            .get(Some(App::Radarr), Kind::FormatGroup, "aa")
            .is_none()
    );

    let groups: Vec<(&str, bool)> = catalog
        .groups_of(App::Radarr, "bb")
        .into_iter()
        .map(|(group, member)| (group.name.as_str(), member.required))
        .collect();
    assert_eq!(groups, [("[Audio] Audio Formats", false)]);
    assert!(catalog.groups_of(App::Radarr, "cc").is_empty());
    assert!(catalog.groups_of(App::Sonarr, "aa").is_empty());

    // Alpha is in the profile's own file. Beta reaches it through the group alone.
    let uses = |format: &str| -> Vec<(String, Via)> {
        catalog
            .profiles_of(App::Radarr, format)
            .into_iter()
            .map(|(profile, via)| (profile.trash_id.clone(), via))
            .collect()
    };
    assert_eq!(uses("aa"), [("p1".to_owned(), Via::Profile)]);
    assert_eq!(uses("bb"), [("p1".to_owned(), Via::Group)]);
    assert!(uses("cc").is_empty());
    assert_eq!(catalog.profile_group(App::Radarr, "p1"), Some("Standard"));
    assert_eq!(catalog.profile_group(App::Radarr, "p2"), None);
    assert_eq!(catalog.groups_naming(App::Radarr, "p1").len(), 1);

    let excluded: Vec<&str> = catalog
        .excluded_by(App::Radarr, "aa")
        .into_iter()
        .map(|member| member.trash_id.as_str())
        .collect();
    assert_eq!(excluded, ["cc"]);
    assert!(catalog.excluded_by(App::Radarr, "bb").is_empty());

    // The description for the app wins over the one of the name alone.
    let radarr = catalog.description_of(alpha).unwrap();
    assert_eq!(radarr.title.as_deref(), Some("Alpha in full"));
    let sonarr = catalog
        .get(Some(App::Sonarr), Kind::CustomFormat, "aa")
        .unwrap();
    assert_eq!(
        catalog.description_of(sonarr).unwrap().title.as_deref(),
        Some("Alpha for shows")
    );
    let beta = catalog
        .get(Some(App::Radarr), Kind::CustomFormat, "bb")
        .unwrap();
    assert!(catalog.description_of(beta).is_none());
    assert_eq!(catalog.score_sets(App::Radarr), ["default", "sqp-1-1080p"]);
}

#[test]
fn two_files_with_one_key_are_named_and_the_first_by_path_is_kept() {
    let mut files = small();
    files.push(format_file(App::Radarr, "zeta", "aa", "Alpha again"));
    // The same key in another kind or another app is no clash.
    let catalog = catalog_of(&files);
    assert_eq!(
        catalog.twice(),
        [Twice {
            app: Some(App::Radarr),
            kind: Kind::CustomFormat,
            key: "aa".into(),
            kept: "docs/json/radarr/cf/alpha.json".into(),
            other: "docs/json/radarr/cf/zeta.json".into(),
        }]
    );
    assert_eq!(catalog.len(), 13);
    assert_eq!(
        catalog
            .get(Some(App::Radarr), Kind::CustomFormat, "aa")
            .unwrap()
            .name,
        "Alpha"
    );
    // The order the files come in changes nothing.
    files.reverse();
    assert_eq!(
        catalog_of(&files).twice()[0].kept,
        "docs/json/radarr/cf/alpha.json"
    );
}

#[test]
fn two_revisions_differ_by_item() {
    let older = catalog_of(&small());
    let mut files = small();
    // Beta changes, Gamma leaves, Delta is new. A description counts as any item does.
    files[1] = format_file(App::Radarr, "beta", "bb", "Beta, renamed");
    files.remove(2);
    files.push(format_file(App::Radarr, "delta", "dd", "Delta"));
    let newer = catalog_of(&files);
    assert_eq!(
        older.difference(&newer),
        Difference {
            added: 1,
            changed: 1,
            removed: 1
        }
    );
    assert!(older.difference(&newer).any());
    assert!(!older.difference(&older).any());
    // A file that moves and keeps its key and its bytes is the same item.
    let mut moved = small();
    moved[2] = {
        let (mut file, body) = format_file(App::Radarr, "gamma", "cc", "Gamma");
        file.path = "docs/json/radarr/cf/gamma-moved.json".into();
        (file, body)
    };
    assert!(!older.difference(&catalog_of(&moved)).any());
}

#[test]
fn a_file_that_does_not_read_is_a_refused_row_and_hides_no_other() {
    let mut files = small();
    files[1] = wanted_item(
        Some(App::Radarr),
        Kind::CustomFormat,
        "docs/json/radarr/cf/beta.json",
        "{ nope",
    );
    files[5] = wanted_item(
        Some(App::Radarr),
        Kind::QualityProfile,
        "docs/json/radarr/quality-profiles/p.json",
        "[]",
    );
    files[8] = wanted_item(
        Some(App::Radarr),
        Kind::SizeTable,
        "docs/json/radarr/quality-size/movie.json",
        "{}",
    );
    files[9] = wanted_item(
        Some(App::Radarr),
        Kind::Naming,
        "docs/json/radarr/naming/radarr-naming.json",
        "{}",
    );
    let catalog = catalog_of(&files);
    assert_eq!(catalog.problems(), 4);
    let rows = view::formats(&catalog, App::Radarr);
    // A reason is its words. What stands behind them is apart: a place, a value.
    let got: Vec<(&str, Status, Option<&str>, Option<&str>)> = rows
        .iter()
        .map(|row| {
            (
                row.name.as_str(),
                row.status,
                row.problem.as_deref(),
                row.problem_detail.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            ("Alpha", Status::Available, None, None),
            (
                "beta",
                Status::Refused,
                Some("Not JSON"),
                Some("line 1 column 3")
            ),
            ("Gamma", Status::Available, None, None),
        ]
    );
    assert_eq!(rows[1].path, "docs/json/radarr/cf/beta.json");
    // The refused file is keyed by the token of its path. Its item still answers in full.
    let beta = view::format(
        &catalog,
        App::Radarr,
        &path_key("docs/json/radarr/cf/beta.json"),
        None,
    )
    .unwrap();
    assert_eq!(beta.path, "docs/json/radarr/cf/beta.json");
    assert_eq!(
        (beta.status, beta.specifications.len()),
        (Status::Refused, 0)
    );
    assert_eq!(
        (beta.problem.as_deref(), beta.problem_detail.as_deref()),
        (Some("Not JSON"), Some("line 1 column 3"))
    );
    let profiles = view::profiles(&catalog, App::Radarr);
    assert_eq!(
        (
            profiles[0].name.as_str(),
            profiles[0].status,
            profiles[0].problem.as_deref(),
            profiles[0].problem_detail.as_deref()
        ),
        ("p", Status::Refused, Some("Not an object"), None)
    );
    assert!(profiles[0].ladder.is_empty());
    let sizes = view::sizes(&catalog, App::Radarr);
    assert_eq!(
        (
            sizes[0].status,
            sizes[0].problem.as_deref(),
            sizes[0].problem_detail.as_deref()
        ),
        (Status::Refused, Some("Missing field"), Some("trash_id"))
    );
    let naming = view::naming(&catalog, App::Radarr);
    assert_eq!(naming.len(), 1);
    // A naming file that does not read is one row under the file's name.
    assert_eq!(
        (
            naming[0].name_kind,
            naming[0].name.as_str(),
            naming[0].scheme.as_str(),
            naming[0].status,
            naming[0].problem.as_deref(),
            naming[0].problem_detail.as_deref()
        ),
        (
            None,
            "radarr-naming",
            "",
            Status::Refused,
            Some("Missing field"),
            Some("folder")
        )
    );
    // The tables of a catalog are computed once and answer what each function answers.
    let tables = view::Tables::of(&catalog);
    assert_eq!(tables.formats(App::Radarr), rows.as_slice());
    assert_eq!(tables.profiles(App::Radarr), profiles.as_slice());
    assert_eq!(tables.sizes(App::Radarr), sizes.as_slice());
    assert_eq!(tables.naming(App::Radarr), naming.as_slice());
    assert_eq!(
        tables.formats(App::Sonarr),
        view::formats(&catalog, App::Sonarr).as_slice()
    );
    assert_eq!(tables.summary, view::summary(&catalog));
    // A catalog that holds nothing has its tables all the same: each manager, no row.
    let empty = view::Tables::default();
    assert_eq!(empty, view::Tables::of(&Catalog::build(Vec::new())));
    assert_eq!(empty.summary.len(), 2);
    assert_eq!(
        empty.summary[0]
            .kinds
            .iter()
            .map(|count| (count.kind, count.rows))
            .collect::<Vec<_>>(),
        [
            (Kind::CustomFormat, 0),
            (Kind::QualityProfile, 0),
            (Kind::SizeTable, 0),
            (Kind::Naming, 0)
        ]
    );
    assert!(empty.formats(App::Sonarr).is_empty());
    let summary = view::summary(&catalog);
    let counts: Vec<(usize, usize, usize)> = summary[0]
        .kinds
        .iter()
        .map(|c| (c.rows, c.available, c.refused))
        .collect();
    assert_eq!(counts, [(3, 2, 1), (1, 0, 1), (1, 0, 1), (1, 0, 1)]);
}

#[test]
fn the_rows_follow_the_guides_order_and_carry_its_words() {
    let catalog = catalog_of(&small());
    let rows = view::formats(&catalog, App::Radarr);
    // The group's order of members first, then the format no group holds.
    let names: Vec<&str> = rows.iter().map(|row| row.name.as_str()).collect();
    assert_eq!(names, ["Alpha", "Beta", "Gamma"]);
    assert_eq!(rows[0].summary.as_deref(), Some("The first one."));
    assert_eq!(rows[1].summary, None);
    assert_eq!(rows[0].groups, ["[Audio] Audio Formats"]);
    assert_eq!(
        (rows[0].profiles, rows[1].profiles, rows[2].profiles),
        (1, 1, 0)
    );
    assert_eq!(rows[0].scores["default"], 100);
    assert_eq!(rows[0].specifications, 3);

    let alpha = view::format(
        &catalog,
        App::Radarr,
        "aa",
        Some("https://github.com/o/r/blob/abc/"),
    )
    .unwrap();
    assert_eq!(alpha.title.as_deref(), Some("Alpha in full"));
    assert_eq!(
        alpha.description.as_deref(),
        Some("The first one. More about it.")
    );
    let values: Vec<(&str, &str, bool)> = alpha
        .specifications
        .iter()
        .map(|s| (s.kind, s.value.as_str(), s.negate))
        .collect();
    assert_eq!(
        values,
        [
            ("release_title", r"\b(amzn|amazon(hd)?)\b", false),
            ("source", "WEBDL", false),
            ("language", "German", true),
        ]
    );
    assert_eq!(
        alpha.groups[0].description.as_deref(),
        Some("Audio formats\nfor movies")
    );
    assert_eq!(
        (alpha.groups[0].required, alpha.groups[0].picked),
        (true, None)
    );
    assert_eq!((alpha.groups[0].members, alpha.groups[0].profiles), (2, 2));
    assert_eq!(alpha.excludes[0].name, "Gamma");
    let links: Vec<(&str, &str, bool)> = alpha
        .links
        .iter()
        .map(|l| (l.kind, l.url.as_str(), l.open))
        .collect();
    assert_eq!(
        links,
        [
            (
                "source",
                "https://github.com/o/r/blob/abc/docs/json/radarr/cf/alpha.json",
                true
            ),
            ("tests", "https://regex101.com/r/pFDRYM/1", true),
        ]
    );
    // The same numbers read by the other manager's table.
    let sonarr = view::format(&catalog, App::Sonarr, "aa", None).unwrap();
    assert_eq!(sonarr.specifications[1].value, "BlurayRaw");

    let profile = view::profile(&catalog, App::Radarr, "p1", None).unwrap();
    let formats: Vec<(&str, Option<i64>, bool)> = profile
        .formats
        .iter()
        .map(|f| (f.key.as_str(), f.points, f.known))
        .collect();
    // The profile's score set. A format the catalog lacks has no points.
    assert_eq!(formats, [("aa", Some(-10000), true), ("zz", None, false)]);
    assert_eq!(
        profile.size_table.as_ref().unwrap().name.as_deref(),
        Some("movie")
    );
    assert_eq!(profile.groups[0].members, 2);

    let naming = view::naming(&catalog, App::Radarr);
    let rows: Vec<(Option<NameKind>, &str, &str, &[String])> = naming
        .iter()
        .map(|row| {
            (
                row.name_kind,
                row.scheme.as_str(),
                row.template.as_str(),
                row.left_out.as_slice(),
            )
        })
        .collect();
    assert_eq!(
        rows[0],
        (
            Some(NameKind::MovieFolder),
            "default",
            "{Clean Title} ({Year})",
            &[][..]
        )
    );
    assert_eq!(rows[1].0, Some(NameKind::MovieFile));
    assert_eq!(rows[1].3, ["{MediaInfo 3D}"]);
    assert_eq!(
        naming[1].written,
        "{Movie CleanTitle} {(Release Year)} {MediaInfo 3D}"
    );
}

/// An item of which no text is held has no blob: a file whose bytes are no text, a file
/// whose name was not read, an item a store kept by its row.
#[test]
fn an_item_without_text_has_no_blob_and_keeps_its_reason() {
    let file = layout::Wanted {
        app: Some(App::Radarr),
        role: Role::Item(Kind::CustomFormat),
        path: "docs/json/radarr/cf/amzn.json".into(),
        blob: blob::id(b"x"),
        bytes: 4,
    };
    let entry = Entry::read(&file, &[0xff, 0xfe, 0x00, 0x7b]).expect("an item");
    assert_eq!(
        (
            entry.key.as_str(),
            entry.name.as_str(),
            entry.blob.as_deref(),
            entry.problem()
        ),
        (
            path_key(&file.path).as_str(),
            "amzn",
            None,
            Some("Not UTF-8 text")
        )
    );
    assert_eq!(entry.path, file.path);
    // A file that is text and does not read keeps its blob: its text is held.
    let entry = Entry::read(&file, b"{ nope").expect("an item");
    assert_eq!(entry.blob.as_deref(), Some(file.blob.as_str()));
    assert_eq!(entry.problem(), Some("Not JSON: line 1 column 3"));

    let entry = Entry::no_text(&file, Problem::new("Not UTF-8 text")).expect("an item");
    assert_eq!(
        (
            entry.key.as_str(),
            entry.name.as_str(),
            entry.blob.as_deref()
        ),
        (path_key(&file.path).as_str(), "amzn", None)
    );
    let license = layout::Wanted {
        app: None,
        role: Role::License,
        ..file.clone()
    };
    assert_eq!(Entry::no_text(&license, Problem::new("x")), None);

    let unread = layout::Unread {
        app: None,
        kind: Kind::Description,
        path: "includes/cf-descriptions/a b.md".into(),
        reason: Problem::new("File name not read"),
    };
    let entry = Entry::unread(&unread);
    assert_eq!(
        (
            entry.app,
            entry.kind,
            entry.key.as_str(),
            entry.name.as_str(),
            entry.blob.as_deref(),
            entry.problem()
        ),
        (
            None,
            Kind::Description,
            path_key("includes/cf-descriptions/a b.md").as_str(),
            "a b.md",
            None,
            Some("File name not read")
        )
    );
    assert_eq!(entry.path, "includes/cf-descriptions/a b.md");
    // Such items are rows of the catalog as any other: counted, shown, compared.
    let catalog = Catalog::build(vec![
        entry.clone(),
        Entry::no_text(&file, Problem::new("y")).unwrap(),
    ]);
    assert_eq!((catalog.len(), catalog.problems()), (2, 2));
    assert!(!catalog.difference(&catalog).any());
    let rows = view::formats(&catalog, App::Radarr);
    assert_eq!(rows.len(), 1);
    assert_eq!(
        (rows[0].status, rows[0].problem.as_deref()),
        (view::Status::Refused, Some("y"))
    );
    let item = view::format(&catalog, App::Radarr, &path_key(&file.path), None)
        .expect("opens by the token of its path");
    assert_eq!((item.blob, item.status), (None, view::Status::Refused));
    assert_eq!(item.path, file.path);
    // The path itself is no key of any item.
    assert_eq!(view::format(&catalog, App::Radarr, &file.path, None), None);
}

#[test]
fn megabytes_per_minute_are_gigabytes_per_hour() {
    assert_eq!(view::gb_per_hour(0.0), 0.0);
    assert_eq!(view::gb_per_hour(1024.0 / 60.0), 1.0);
    assert_eq!(view::gb_per_hour(50.8), 2.98);
    assert_eq!(view::gb_per_hour(2000.0), 117.19);
}

#[test]
fn a_page_opens_an_address_on_three_hosts_alone() {
    for open in [
        "https://github.com/TRaSH-Guides/Guides/blob/abc/docs/json/radarr/cf/amzn.json",
        "https://trash-guides.info/Radarr/radarr-setup-quality-profiles/#hd-bluray-web",
        "https://regex101.com/r/pFDRYM/1",
        "https://github.com",
    ] {
        assert!(text::is_link(open), "{open}");
    }
    for text_only in [
        "http://github.com/a",
        "javascript:alert(1)",
        "//github.com/a",
        "https://github.com.example.org/a",
        "https://example.org/github.com",
        "https://git@github.com/a",
        "https://github.com:8443/a",
        "https://GitHub.com/a",
        "https://raw.githubusercontent.com/a",
        "https://github.com/a b",
        "https://github.com/a\"onmouseover=\"x",
        "https://github.com/<script>",
        "https://github.com/a\nb",
        " https://github.com/a",
        "",
    ] {
        assert!(!text::is_link(text_only), "{text_only}");
    }
    assert!(!text::is_link(&format!(
        "https://github.com/{}",
        "a".repeat(2048)
    )));
}
